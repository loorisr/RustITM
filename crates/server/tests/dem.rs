//! Tests du lecteur MNE.
//! - toujours : aller-retour avec notre écrivain GeoTIFF, interpolation, téléchargement HTTP (serveur local)
//! - si `ITM_TEST_TILES` pointe vers des COG générés par GDAL (scripts/make_tiles.py) : lecture de COG réels

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread;

use itm_server::dem::{Dem, DemConfig, DemError, TileKey};

mod common;
use common::{terrain, write_tile, write_tile_uniform};

fn cfg(local: Option<PathBuf>, cache: &Path, download: bool, base_url: &str) -> DemConfig {
    DemConfig {
        local_dir: local,
        cache_dir: cache.to_path_buf(),
        download,
        base_url: base_url.into(),
        mem_tiles: 8,
        http_timeout: std::time::Duration::from_secs(10),
        io_threads: 2,
    }
}

fn check_points(dem: &Dem, pts: &[(f64, f64)], tol: f64) {
    let ts = dem.tile_set(44.0, 5.0, 45.99, 6.99, 16).unwrap();
    for &(la, lo) in pts {
        let z = ts.elevation(la, lo);
        let t = terrain(la, lo);
        assert!((z - t).abs() < tol, "({la},{lo}) : {z} vs {t}");
    }
}

const PTS: [(f64, f64); 8] = [
    (45.2, 5.75), // sommet du massif
    (45.21, 5.7612),
    (45.0, 5.5),     // limite de tuile en latitude
    (45.00004, 6.0), // coin entre 4 tuiles
    (44.99999, 5.99999),
    (44.5, 6.5),
    (45.9996, 5.0002), // bord nord
    (45.15, 5.85),
];

#[test]
fn roundtrip_own_writer() {
    let tmp = tempfile::tempdir().unwrap();
    for (la, lo) in [(44, 5), (44, 6), (45, 5), (45, 6)] {
        write_tile(tmp.path(), la, lo, 1200);
    }
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(Some(tmp.path().into()), cache.path(), false, "")).unwrap();
    // Erreur d'interpolation bilinéaire attendue : quelques mètres sur le massif (pente forte)
    check_points(&dem, &PTS, 3.0);
    // Tuile absente sans téléchargement : mer (0 m)
    let ts = dem.tile_set(43.5, 5.5, 43.6, 5.6, 4).unwrap();
    assert_eq!(ts.elevation(43.55, 5.55), 0.0);
}

#[test]
fn south_edge_uses_neighbour_tile() {
    // N45 : 100 m ; N44 : 0 m. La ligne de centres 45,0 appartient à N44 (première ligne),
    // pas à N45 (qui va de 45+1/1200 à 46,0).
    let tmp = tempfile::tempdir().unwrap();
    write_tile_uniform(tmp.path(), 45, 5, 1200, 100.0);
    write_tile_uniform(tmp.path(), 44, 5, 1200, 0.0);
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(Some(tmp.path().into()), cache.path(), false, "")).unwrap();
    let ts = dem.tile_set(44.0, 5.0, 45.0, 5.5, 4).unwrap();
    let z = |la: f64| ts.elevation(la, 5.5);
    assert!(z(44.99999).abs() < 1e-6, "{}", z(44.99999));
    assert!(z(45.0).abs() < 1e-6, "{}", z(45.0));
    assert!((z(45.0002) - 24.0).abs() < 0.1, "{}", z(45.0002));
    assert!((z(45.0004) - 48.0).abs() < 0.1, "{}", z(45.0004));
    assert!((z(45.0008) - 96.0).abs() < 0.1, "{}", z(45.0008));
}

#[test]
fn gdal_cog_tiles() {
    let Ok(dir) = std::env::var("ITM_TEST_TILES") else {
        eprintln!("ITM_TEST_TILES non défini : test COG GDAL ignoré");
        return;
    };
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(Some(dir.into()), cache.path(), false, "")).unwrap();
    check_points(&dem, &PTS, 3.0);
    // Bande 50-60° : 800 colonnes
    let ts = dem.tile_set(50.1, 5.1, 50.9, 5.9, 4).unwrap();
    for (la, lo) in [(50.3, 5.3), (50.77, 5.123)] {
        assert!((ts.elevation(la, lo) - terrain(la, lo)).abs() < 3.0);
    }
}

/// Mini serveur HTTP statique (GET uniquement) pour simuler le bucket S3.
fn serve(root: PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut line = String::new();
            let mut r = BufReader::new(s.try_clone().unwrap());
            r.read_line(&mut line).unwrap();
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap() <= 2 {
                    break;
                }
            }
            let path = line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            match std::fs::read(root.join(path)) {
                Ok(b) => {
                    write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b.len()
                    )
                    .unwrap();
                    s.write_all(&b).unwrap();
                }
                Err(_) => {
                    // Comme S3 : 404 NoSuchKey pour une clé inexistante
                    let body = "<Error><Code>NoSuchKey</Code></Error>";
                    write!(
                        s,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nContent-Type: application/xml\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            }
        }
    });
    format!("http://{addr}")
}

#[test]
fn download_and_cache() {
    let bucket = tempfile::tempdir().unwrap();
    write_tile(bucket.path(), 45, 5, 1200);
    let url = serve(bucket.path().into());
    let cache = tempfile::tempdir().unwrap();
    // Contourne un éventuel proxy d'environnement pour 127.0.0.1
    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    std::env::set_var("no_proxy", "127.0.0.1,localhost");
    let dem = Dem::new(cfg(None, cache.path(), true, &url)).unwrap();

    let t = dem
        .tile(TileKey { lat: 45, lon: 5 })
        .unwrap()
        .expect("tuile téléchargée");
    assert_eq!(t.width, 1200);
    let name = TileKey { lat: 45, lon: 5 }.name();
    assert!(
        cache
            .path()
            .join(&name)
            .join(format!("{name}.tif"))
            .is_file(),
        "tuile mise en cache disque"
    );

    // Tuile inexistante côté bucket -> mer + marqueur
    assert!(dem.tile(TileKey { lat: 40, lon: -30 }).unwrap().is_none());
    assert!(cache
        .path()
        .join(format!("{}.missing", TileKey { lat: 40, lon: -30 }.name()))
        .exists());

    // Nouvelle instance sans téléchargement : lit depuis le cache disque
    let dem2 = Dem::new(cfg(None, cache.path(), false, "http://invalid")).unwrap();
    assert!(dem2.tile(TileKey { lat: 45, lon: 5 }).unwrap().is_some());
}

/// Mini serveur HTTP qui renvoie toujours 403, comme un proxy ou un WAF.
fn serve_forbidden() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) <= 2 {
                    break;
                }
            }
            let body = "<html><body>Forbidden</body></html>";
            write!(
                s,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    format!("http://{addr}")
}

#[test]
fn invalid_download_is_not_kept() {
    // Un portail captif qui répond 200 avec du HTML ne doit pas empoisonner le cache.
    let bucket = tempfile::tempdir().unwrap();
    let key = TileKey { lat: 45, lon: 5 };
    let name = key.name();
    let dir = bucket.path().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.tif")),
        b"<html>captive portal</html>",
    )
    .unwrap();
    let url = serve(bucket.path().into());
    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    std::env::set_var("no_proxy", "127.0.0.1,localhost");
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(None, cache.path(), true, &url)).unwrap();
    let err = dem.tile(key).unwrap_err();
    assert!(matches!(err, DemError::Decode { .. }), "{err}");
    assert!(
        !cache
            .path()
            .join(&name)
            .join(format!("{name}.tif"))
            .exists(),
        "le fichier invalide ne doit pas être renommé en .tif"
    );
}

#[test]
fn forbidden_is_not_memorised_as_sea() {
    let url = serve_forbidden();
    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    std::env::set_var("no_proxy", "127.0.0.1,localhost");
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(None, cache.path(), true, &url)).unwrap();
    let key = TileKey { lat: 45, lon: 5 };
    assert!(
        dem.tile(key).is_err(),
        "un 403 de proxy doit être une erreur"
    );
    assert!(
        !cache
            .path()
            .join(format!("{}.missing", key.name()))
            .exists(),
        "un 403 de proxy ne doit pas créer de marqueur .missing"
    );
}

/// Lecture par segments : mêmes altitudes que point par point, y compris entre deux tuiles, au
/// bord d'une tuile absente et sur des pixels aberrants.
#[test]
fn elevation_line_matches_elevation() {
    let tmp = tempfile::tempdir().unwrap();
    for (la, lo) in [(44, 5), (45, 5), (45, 6)] {
        write_tile(tmp.path(), la, lo, 1200);
    }
    write_tile_uniform(tmp.path(), 43, 5, 1200, f32::NAN);
    let cache = tempfile::tempdir().unwrap();
    let dem = Dem::new(cfg(Some(tmp.path().into()), cache.path(), false, "")).unwrap();
    let ts = dem.tile_set(43.1, 5.1, 45.9, 6.9, 16).unwrap();
    let px = 1.0 / 1200.0;
    for (lat, lon) in [
        (45.2, 5.75),
        (45.0 + 3.0 * px, 5.5),
        (45.0, 6.0),
        (44.5, 6.0 - 3.0 * px),
        (44.0 + 3.0 * px, 5.5),
        (43.5, 5.5),
    ] {
        for (dy, dx) in [
            (0.7, 0.3),
            (-0.7, 0.7),
            (-1.0, 0.0),
            (0.0, 1.0),
            (0.4, -0.9),
        ] {
            let (dlat, dlon) = (dy * px, dx * px);
            let mut line = [f64::NAN; 16];
            ts.elevation_line((lat, lon), (dlat, dlon), &mut line, &mut None);
            for (q, z) in line.iter().enumerate() {
                let q = q as f64;
                let want = ts.elevation(lat + q * dlat, lon + q * dlon);
                assert!((z - want).abs() < 1e-3, "({lat},{lon}) {q} : {z} vs {want}");
            }
        }
    }
}
