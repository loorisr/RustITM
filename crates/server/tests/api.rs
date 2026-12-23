//! Tests HTTP de `/v1/p2p` et des fichiers de l'interface, sur une tuile synthétique.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use itm_server::api::{router, AppState, Limits};
use itm_server::dem::{Dem, DemConfig};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

mod common;
use common::write_tile;

/// Lance l'API sur un port libre et passe son URL à `f`.
fn with_server(f: impl FnOnce(&str)) {
    let tiles = tempfile::tempdir().unwrap();
    write_tile(tiles.path(), 45, 5, 1200);
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(DemConfig {
        local_dir: Some(tiles.path().into()),
        cache_dir: cache.path().into(),
        download: false,
        ..Default::default()
    })
    .unwrap();
    let state = AppState {
        dem: Arc::new(dem),
        limits: Arc::new(Limits::default()),
        coverage_slots: Arc::new(Semaphore::new(1)),
        work_slots: Arc::new(Semaphore::new(1)),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async { axum::serve(listener, router(state)).await });
    f(&url);
}

/// Liaison plein nord de 10 km, avec les champs de `extra` en plus.
fn p2p(url: &str, extra: Value) -> Value {
    let mut body = json!({
        "tx": {"lat": 45.5, "lon": 5.3, "height_m": 20},
        "rx": {"lat": 45.59, "lon": 5.3, "height_m": 2},
        "frequency_mhz": 446, "eirp_dbm": 50, "include_profile": true,
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let text = ureq::post(format!("{url}/v1/p2p"))
        .header("content-type", "application/json")
        .send(body.to_string())
        .unwrap()
        .body_mut()
        .read_to_string()
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn link_antenna_and_clutter() {
    with_server(|url| {
        let num = |v: &Value, k: &str| v[k].as_f64().unwrap();
        let bare = p2p(url, json!({}));

        // Antenne à l'opposé : 30 dB de moins en puissance et en champ, affaiblissement inchangé.
        let back = p2p(url, json!({"tx_antenna": {"azimuth_deg": 180}}));
        assert_eq!(num(&back, "path_loss_db"), num(&bare, "path_loss_db"));
        for k in ["rx_power_dbm", "field_strength_dbuvm"] {
            assert!((num(&bare, k) - num(&back, k) - 30.0).abs() < 1e-9, "{k}");
        }

        // Sursol : pas au pied des antennes, et même résultat quel que soit le pas demandé.
        let clutter = p2p(url, json!({"clutter_height_m": 15}));
        assert!(num(&clutter, "path_loss_db") > num(&bare, "path_loss_db") + 3.0);
        let get = |k: &str| -> Vec<f64> {
            serde_json::from_value(clutter["profile"][k].clone()).unwrap()
        };
        let (ground, top) = (get("elevations_m"), get("obstacles_m"));
        let n = ground.len() - 1;
        assert_eq!((top[0], top[n]), (ground[0], ground[n]));
        assert_eq!(top[n / 2], ground[n / 2] + 15.0);
        for step in [10, 1000] {
            let other = p2p(url, json!({"clutter_height_m": 15, "profile_step_m": step}));
            assert_eq!(num(&other, "path_loss_db"), num(&clutter, "path_loss_db"));
        }
    });
}

#[test]
fn own_ui_files_are_revalidated() {
    with_server(|url| {
        for (path, want) in [
            ("/", "no-cache"),
            ("/ui/app.js", "no-cache"),
            ("/ui/style.css", "no-cache"),
            ("/ui/vendor/leaflet/leaflet.js", "public, max-age=3600"),
        ] {
            let r = ureq::get(format!("{url}{path}")).call().unwrap();
            assert_eq!(r.headers()["cache-control"], want, "{path}");
        }
    });
}

/// Requête HTTP brute qui accepte le gzip : (en-têtes, corps). `ureq` décompresse la réponse et
/// retire l'en-tête `content-encoding`, justement à vérifier ici.
fn raw_request(url: &str, request: &str, body: &str) -> (String, Vec<u8>) {
    let mut s = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
    write!(
        s,
        "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\naccept-encoding: gzip\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let head = String::from_utf8(all[..end].to_vec()).unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    (head, all[end..].to_vec())
}

/// Une carte brute n'est pas recompressée, même si le client l'accepte (le gzip durait plus que
/// le calcul) ; `i16` donne les mêmes valeurs que `f32`, en centièmes. Le reste est compressé.
#[test]
fn raw_maps_are_not_gzipped() {
    with_server(|url| {
        let map = |format: &str| {
            let body = json!({
                "tx": {"lat": 45.5, "lon": 5.5, "height_m": 20}, "radius_km": 5, "fast": true,
                "frequency_mhz": 446, "eirp_dbm": 50, "output": "rx_power", "format": format,
            });
            let (head, bytes) = raw_request(url, "POST /v1/coverage", &body.to_string());
            assert!(!head.contains("content-encoding"), "{format} : {head}");
            bytes
        };
        let f32s: Vec<f32> = map("f32")
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let i16s: Vec<i16> = map("i16")
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(f32s.len(), i16s.len());
        assert!(f32s.iter().any(|v| v.is_finite()));
        for (a, b) in f32s.iter().zip(i16s) {
            if a.is_nan() {
                assert_eq!(b, i16::MIN);
            } else {
                assert!((a - f32::from(b) / 100.0).abs() < 0.0051, "{a} {b}");
            }
        }
        let (head, _) = raw_request(url, "GET /ui/app.js", "");
        assert!(head.contains("content-encoding: gzip"), "{head}");
    });
}
