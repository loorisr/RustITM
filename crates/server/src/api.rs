//! Routes HTTP.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::compression::CompressionLayer;

use crate::coverage::{self, CoverageSpec};
use crate::dem::{keys_near, Dem};
use crate::error::AppError;
use crate::geo::{self, LatLon};
use crate::radio::{field_strength_dbuvm, rx_power_dbm, ItmInput, LinkBudget};
use crate::raster_out;

/// Limite du format JSON, qui matérialise toute la grille en mémoire.
pub const MAX_JSON_PIXELS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_p2p_km: f64,
    pub max_radius_km: f64,
    pub max_grid_side: usize,
    pub max_tiles: usize,
    pub max_radials: usize,
    pub profile_step_m: f64,
    pub max_elevation_points: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_p2p_km: 1000.0,
            max_radius_km: 150.0,
            max_grid_side: 6001,
            max_tiles: 64,
            max_radials: 7200,
            profile_step_m: coverage::ARCSEC3_M,
            max_elevation_points: 10_000,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub dem: Arc<Dem>,
    pub limits: Arc<Limits>,
    pub coverage_slots: Arc<Semaphore>,
    /// Limite les p2p et altitudes bloquants (spawn_blocking).
    pub work_slots: Arc<Semaphore>,
}

pub fn router(state: AppState) -> Router {
    // Pas de gzip sur les cartes brutes (`f32`, `i16`), que le navigateur accepterait : il durait
    // plus longtemps que le calcul, sur un seul cœur, pour un tiers d'octets en moins. Les images
    // sont déjà exclues par défaut.
    let gzip = CompressionLayer::new().compress_when(
        DefaultPredicate::new().and(NotForContentType::const_new("application/octet-stream")),
    );
    Router::new()
        .route("/", get(ui_index))
        .route("/ui/{*path}", get(ui_asset))
        .route("/demo", get(|| async { Redirect::permanent("/") }))
        .route("/health", get(health))
        .route("/v1", get(index))
        .route("/v1/info", get(info))
        .route("/v1/elevation", get(elevation_one).post(elevation_many))
        .route("/v1/p2p", post(p2p))
        .route("/v1/coverage", post(coverage_handler))
        .layer(gzip)
        .with_state(state)
}

async fn index() -> Json<serde_json::Value> {
    Json(json!({
        "service": "itm-api",
        "version": env!("CARGO_PKG_VERSION"),
        "model": "ITM (Longley-Rice) v1.3, portage Rust, mode point à point",
        "dem": "Copernicus GLO-90",
        "endpoints": ["GET /health", "GET /v1/info", "GET /v1/elevation?lat=&lon=", "POST /v1/elevation", "POST /v1/p2p", "POST /v1/coverage", "GET / (interface web)"]
    }))
}

/// Version, limites et configuration MNE (utilisé par l'interface web).
async fn info(State(st): State<AppState>) -> Json<serde_json::Value> {
    let l = &st.limits;
    let c = st.dem.config();
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "limits": {
            "max_p2p_km": l.max_p2p_km,
            "max_radius_km": l.max_radius_km,
            "max_grid_side": l.max_grid_side,
            "max_tiles": l.max_tiles,
            "profile_step_m": l.profile_step_m,
            "max_downsample": coverage::MAX_DOWNSAMPLE,
            "max_radials": l.max_radials,
        },
        "grid": {
            "kind": "GLO-90 native (centres de pixels Copernicus)",
            "dlat_arcsec": 3.0,
            "dlon_arcsec_by_abs_lat": [[0, 3.0], [50, 4.5], [60, 6.0], [70, 9.0], [80, 15.0], [85, 30.0]],
            "arcsec3_m": coverage::ARCSEC3_M,
        },
        "dem": {
            "source": "Copernicus GLO-90",
            "download": c.download,
            "local_dir": c.local_dir.is_some(),
            "mem_tiles": c.mem_tiles,
        }
    }))
}

// ---------- Interface web (fichiers embarqués dans le binaire) ----------

struct Asset {
    path: &'static str,
    mime: &'static str,
    body: &'static [u8],
}

macro_rules! asset {
    ($path:literal, $mime:literal) => {
        Asset {
            path: $path,
            mime: $mime,
            body: include_bytes!(concat!("../web/", $path)),
        }
    };
}

static ASSETS: &[Asset] = &[
    asset!("index.html", "text/html; charset=utf-8"),
    asset!("app.js", "text/javascript; charset=utf-8"),
    asset!("style.css", "text/css; charset=utf-8"),
    asset!(
        "vendor/leaflet/leaflet.js",
        "text/javascript; charset=utf-8"
    ),
    asset!("vendor/leaflet/leaflet.css", "text/css; charset=utf-8"),
    asset!("vendor/leaflet/LICENSE", "text/plain; charset=utf-8"),
    asset!("vendor/leaflet/images/layers.png", "image/png"),
    asset!("vendor/leaflet/images/layers-2x.png", "image/png"),
    asset!("vendor/leaflet/images/marker-icon.png", "image/png"),
    asset!("vendor/leaflet/images/marker-icon-2x.png", "image/png"),
    asset!("vendor/leaflet/images/marker-shadow.png", "image/png"),
];

fn serve_asset(path: &str) -> Response {
    match ASSETS.iter().find(|a| a.path == path) {
        Some(a) => {
            // Nos fichiers changent à chaque version : pas d'ancien script avec une page neuve.
            let cache = if a.path.starts_with("vendor/") {
                "public, max-age=3600"
            } else {
                "no-cache"
            };
            (
                [
                    (header::CONTENT_TYPE, a.mime),
                    (header::CACHE_CONTROL, cache),
                ],
                a.body,
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "introuvable").into_response(),
    }
}

async fn ui_index() -> Response {
    serve_asset("index.html")
}

async fn ui_asset(Path(path): Path<String>) -> Response {
    serve_asset(&path)
}

async fn health() -> &'static str {
    "ok"
}

/// Exécute un travail bloquant (MNE + calcul) hors du runtime async.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::internal(format!("tâche interrompue : {e}")))?
}

/// Jeton du pool de travaux bloquants (p2p, altitude), détenu par la tâche elle-même.
async fn work_slot(st: &AppState) -> Result<OwnedSemaphorePermit, AppError> {
    st.work_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::unavailable("serveur en cours d'arrêt"))
}

fn check_point(p: LatLon, what: &str) -> Result<(), AppError> {
    if !(-90.0..=90.0).contains(&p.lat)
        || !(-180.0..=180.0).contains(&p.lon)
        || !p.lat.is_finite()
        || !p.lon.is_finite()
    {
        return Err(AppError::bad_request(format!(
            "{what} : coordonnées invalides"
        )));
    }
    if p.lat.abs() > 85.0 {
        return Err(AppError::bad_request(format!(
            "{what} : latitude au-delà de ±85° non supportée"
        )));
    }
    Ok(())
}

// ---------- Altitude ----------

#[derive(Deserialize)]
struct PointQuery {
    lat: f64,
    lon: f64,
}

async fn elevation_one(
    State(st): State<AppState>,
    Query(q): Query<PointQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let p = LatLon {
        lat: q.lat,
        lon: q.lon,
    };
    check_point(p, "point")?;
    let slot = work_slot(&st).await?;
    let dem = st.dem.clone();
    let max_tiles = st.limits.max_tiles;
    let (z, missing) = blocking(move || {
        let _slot = slot;
        let ts = dem.tile_set_for_keys(keys_near(p.lat, p.lon), max_tiles)?;
        let missing = ts
            .missing_keys()
            .iter()
            .map(|k| k.name())
            .collect::<Vec<_>>();
        Ok((ts.elevation(p.lat, p.lon), missing))
    })
    .await?;
    Ok(Json(
        json!({ "lat": p.lat, "lon": p.lon, "elevation_m": z, "missing_tiles": missing }),
    ))
}

#[derive(Deserialize)]
struct ElevationBody {
    points: Vec<Point>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
struct Point {
    lat: f64,
    lon: f64,
}

async fn elevation_many(
    State(st): State<AppState>,
    Json(b): Json<ElevationBody>,
) -> Result<Json<serde_json::Value>, AppError> {
    if b.points.is_empty() || b.points.len() > st.limits.max_elevation_points {
        return Err(AppError::bad_request(format!(
            "1 à {} points",
            st.limits.max_elevation_points
        )));
    }
    for p in &b.points {
        check_point(
            LatLon {
                lat: p.lat,
                lon: p.lon,
            },
            "point",
        )?;
    }
    let slot = work_slot(&st).await?;
    let dem = st.dem.clone();
    let max_tiles = st.limits.max_tiles;
    let (out, missing) = blocking(move || {
        let _slot = slot;
        // Tuiles autour de chaque point, pas le rectangle englobant : deux points éloignés
        // ou de part et d'autre de l'antiméridien ne chargent plus la planète.
        let keys = b.points.iter().flat_map(|p| keys_near(p.lat, p.lon));
        let ts = dem.tile_set_for_keys(keys, max_tiles)?;
        let out = b
            .points
            .iter()
            .map(|p| json!({"lat": p.lat, "lon": p.lon, "elevation_m": ts.elevation(p.lat, p.lon)}))
            .collect::<Vec<_>>();
        let missing = ts
            .missing_keys()
            .iter()
            .map(|k| k.name())
            .collect::<Vec<_>>();
        Ok((out, missing))
    })
    .await?;
    Ok(Json(json!({ "results": out, "missing_tiles": missing })))
}

// ---------- Point à point ----------

#[derive(Deserialize, Clone, Copy)]
struct Terminal {
    lat: f64,
    lon: f64,
    /// Hauteur d'antenne au-dessus du sol (m)
    height_m: f64,
}

#[derive(Deserialize)]
struct P2pRequest {
    tx: Terminal,
    rx: Terminal,
    #[serde(flatten)]
    itm: ItmInput,
    #[serde(flatten)]
    budget: LinkBudget,
    #[serde(default)]
    include_profile: bool,
    profile_step_m: Option<f64>,
}

#[derive(Serialize)]
struct P2pResponse {
    path_loss_db: f64,
    free_space_loss_db: f64,
    excess_loss_db: f64,
    /// Mode de la courbe de référence ITM (los / diffraction / troposcatter)
    mode: &'static str,
    /// Géométrie réelle du trajet sur le terrain
    path_geometry: &'static str,
    distance_km: f64,
    bearing_deg: f64,
    /// Élévation du trajet au départ : vers le récepteur, ou vers l'horizon s'il est masqué
    departure_angle_deg: f64,
    /// Atténuation de l'antenne directive dans cette direction, déjà comptée dans la puissance
    /// et le champ mais pas dans `path_loss_db`
    #[serde(skip_serializing_if = "Option::is_none")]
    tx_antenna_attenuation_db: Option<f64>,
    tx_ground_m: f64,
    rx_ground_m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    rx_power_dbm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    field_strength_dbuvm: Option<f64>,
    warnings: WarningsOut,
    intermediate: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<ProfileOut>,
    /// Tuiles MNE absentes (mer ou téléchargement désactivé), donc lues à 0 m.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_tiles: Vec<String>,
}

#[derive(Serialize)]
struct WarningsOut {
    flags: u32,
    messages: Vec<&'static str>,
}

#[derive(Serialize)]
struct ProfileOut {
    step_m: f64,
    /// Altitudes du MNE, sans le sursol
    elevations_m: Vec<f64>,
    /// Profil utilisé par le calcul, sursol compris
    obstacles_m: Vec<f64>,
}

async fn p2p(
    State(st): State<AppState>,
    Json(req): Json<P2pRequest>,
) -> Result<Json<P2pResponse>, AppError> {
    let a = LatLon {
        lat: req.tx.lat,
        lon: req.tx.lon,
    };
    let b = LatLon {
        lat: req.rx.lat,
        lon: req.rx.lon,
    };
    check_point(a, "tx")?;
    check_point(b, "rx")?;
    let params = req.itm.to_params(req.tx.height_m, req.rx.height_m)?;
    if let Some(ant) = &req.budget.tx_antenna {
        ant.validate()?;
    }
    let d = geo::distance(a, b);
    if d < 100.0 {
        return Err(AppError::bad_request(
            "distance tx-rx trop courte (< 100 m)",
        ));
    }
    if d > st.limits.max_p2p_km * 1000.0 {
        return Err(AppError::bad_request(format!(
            "distance > {} km",
            st.limits.max_p2p_km
        )));
    }
    // Avec du sursol, toujours le pas de la carte : le dégagement au pied des antennes fait un
    // pas, donc la perte dépendrait du pas demandé (30 dB de plus à 10 m qu'à 93 m).
    let step = if req.itm.clutter_height_m > 0.0 {
        coverage::ARCSEC3_M
    } else {
        req.profile_step_m
            .unwrap_or(st.limits.profile_step_m)
            .clamp(10.0, 1000.0)
    };
    let slot = work_slot(&st).await?;
    let dem = st.dem.clone();
    let max_tiles = st.limits.max_tiles;

    let resp = blocking(move || {
        let _slot = slot;
        let ts = dem.tile_set_for_keys(geo::path_tile_keys(a, b), max_tiles)?;
        let (elev, real_step, dist) = geo::path_profile(&ts, a, b, step);
        let mut raised = itm::raise_clutter(&elev, req.itm.clutter_height_m);
        raised[elev.len() - 1] = elev[elev.len() - 1];
        let r = itm::p2p(&params, &raised, real_step)?;
        let iv = r.intermediate;
        let brg = geo::bearing(a, b);
        let departure = iv.terrain_theta_hzn[0];
        let att = req
            .budget
            .tx_antenna
            .map(|ant| ant.attenuation_db(brg, departure));
        let link_loss = r.loss_db + att.unwrap_or(0.0);
        let rx_power = req
            .budget
            .eirp_dbm
            .map(|p| rx_power_dbm(p, req.budget.rx_gain_dbi, link_loss));
        let field = req
            .budget
            .eirp_dbm
            .map(|p| field_strength_dbuvm(p, link_loss, params.f_mhz));
        Ok(P2pResponse {
            path_loss_db: r.loss_db,
            free_space_loss_db: iv.a_fs_db,
            excess_loss_db: r.loss_db - iv.a_fs_db,
            mode: iv.mode.as_str(),
            path_geometry: iv.path_geometry.as_str(),
            distance_km: dist / 1000.0,
            bearing_deg: brg.to_degrees(),
            departure_angle_deg: departure.to_degrees(),
            tx_antenna_attenuation_db: att,
            tx_ground_m: elev[0],
            rx_ground_m: *elev.last().unwrap(),
            rx_power_dbm: rx_power,
            field_strength_dbuvm: field,
            warnings: WarningsOut {
                flags: r.warnings.0,
                messages: r.warnings.descriptions(),
            },
            intermediate: json!({
                "reference_attenuation_db": iv.a_ref_db,
                "delta_h_m": iv.delta_h_m,
                "horizon_distance_m": iv.d_hzn_m,
                "terrain_horizon_distance_m": iv.terrain_d_hzn_m,
                "effective_height_m": iv.h_e_m,
                "horizon_angle_rad": iv.theta_hzn,
                "surface_refractivity": iv.n_s,
            }),
            profile: req.include_profile.then_some(ProfileOut {
                step_m: real_step,
                elevations_m: elev,
                obstacles_m: raised,
            }),
            missing_tiles: ts.missing_keys().iter().map(|k| k.name()).collect(),
        })
    })
    .await?;
    Ok(Json(resp))
}

// ---------- Couverture ----------

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
enum Quantity {
    #[default]
    PathLoss,
    RxPower,
    FieldStrength,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Format {
    #[default]
    Png,
    Geotiff,
    Json,
    /// float32 little-endian brut, ligne par ligne nord → sud (NaN = pas de donnée)
    F32,
    /// Comme `f32`, en centièmes dans un int16 (−32768 = pas de donnée) : deux fois plus court
    I16,
}

fn d_rx_h() -> f64 {
    2.0
}
fn d_ds() -> u32 {
    1
}
fn d_alpha() -> u8 {
    200
}

#[derive(Deserialize)]
struct CoverageRequest {
    tx: Terminal,
    #[serde(default = "d_rx_h")]
    rx_height_m: f64,
    radius_km: f64,
    /// 1 = grille native GLO-90 (défaut) ; N = un pixel GLO-90 sur N (aperçu)
    #[serde(default = "d_ds")]
    downsample: u32,
    /// `nearest` (défaut, un appel ITM par pixel) ou `bilinear` (ancien rendu lissé)
    #[serde(default)]
    interp: coverage::Interp,
    /// ITM rapide, approché : absent / `false` / 0 = exact (défaut) ; `true` = N=20 ;
    /// entier N ≥ 1 = Δh recalculé tous les N pas (1 : quasi exact)
    #[serde(default)]
    fast: FastOpt,
    #[serde(flatten)]
    itm: ItmInput,
    #[serde(flatten)]
    budget: LinkBudget,
    #[serde(default)]
    output: Quantity,
    #[serde(default)]
    format: Format,
    /// Valeur affichée en bas de palette (signal faible) ; en dessous : transparent
    color_weak: Option<f32>,
    /// Valeur affichée en haut de palette (signal fort)
    color_strong: Option<f32>,
    #[serde(default = "d_alpha")]
    png_alpha: u8,
}

/// Option `fast` : booléen ou pas N.
#[derive(Deserialize, Default, Clone, Copy)]
#[serde(untagged)]
enum FastOpt {
    #[default]
    Off,
    Flag(bool),
    Stride(u32),
}

impl FastOpt {
    fn stride(self) -> u32 {
        match self {
            FastOpt::Off | FastOpt::Flag(false) => 0,
            FastOpt::Flag(true) => itm::FAST_DEFAULT_STRIDE,
            FastOpt::Stride(n) => n,
        }
    }
}

/// Lève le drapeau d'annulation si le client abandonne la requête.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn coverage_handler(
    State(st): State<AppState>,
    Json(req): Json<CoverageRequest>,
) -> Result<Response, AppError> {
    let tx = LatLon {
        lat: req.tx.lat,
        lon: req.tx.lon,
    };
    check_point(tx, "tx")?;
    let lim = st.limits.clone();
    if !(req.radius_km > 0.0 && req.radius_km <= lim.max_radius_km) {
        return Err(AppError::bad_request(format!(
            "radius_km doit être dans ]0, {}]",
            lim.max_radius_km
        )));
    }
    if !(1..=coverage::MAX_DOWNSAMPLE).contains(&req.downsample) {
        return Err(AppError::bad_request(format!(
            "downsample doit être entre 1 (natif GLO-90) et {}",
            coverage::MAX_DOWNSAMPLE
        )));
    }
    let g = coverage::grid_geometry(tx, req.radius_km * 1000.0, req.downsample, lim.max_radials);
    if g.width.max(g.height) > lim.max_grid_side {
        return Err(AppError::bad_request(format!(
            "grille trop grande ({}x{}, max {2}x{2}) : réduire radius_km ou utiliser downsample",
            g.width, g.height, lim.max_grid_side
        )));
    }
    if req.format == Format::Json && g.width.saturating_mul(g.height) > MAX_JSON_PIXELS {
        return Err(AppError::bad_request(format!(
            "format json limité à {MAX_JSON_PIXELS} pixels (grille {}x{}) : réduire radius_km, \
             utiliser downsample ou un autre format",
            g.width, g.height
        )));
    }
    if req.output != Quantity::PathLoss && req.budget.eirp_dbm.is_none() {
        return Err(AppError::bad_request(
            "eirp_dbm est requis pour rx_power et field_strength",
        ));
    }
    let params = req.itm.to_params(req.tx.height_m, req.rx_height_m)?;
    if let Some(ant) = &req.budget.tx_antenna {
        ant.validate()?;
    }
    let fast = req.fast.stride();
    if fast > 100_000 {
        return Err(AppError::bad_request(
            "fast doit être un booléen ou un entier entre 0 et 100000",
        ));
    }
    let (unit, weak, strong) = match req.output {
        Quantity::PathLoss => ("dB", 180.0, 80.0),
        Quantity::RxPower => ("dBm", -120.0, -40.0),
        Quantity::FieldStrength => ("dBuV/m", 20.0, 100.0),
    };
    let weak = req.color_weak.unwrap_or(weak);
    let strong = req.color_strong.unwrap_or(strong);
    if req.format == Format::Png && (!weak.is_finite() || !strong.is_finite() || weak == strong) {
        return Err(AppError::bad_request(
            "color_weak et color_strong doivent être finis et différents",
        ));
    }

    let permit = st.coverage_slots.clone().try_acquire_owned().map_err(|_| {
        AppError::unavailable("trop de calculs de couverture en cours, réessayer plus tard")
    })?;
    // Si le client se déconnecte, le futur du handler est abandonné : ce garde annule le
    // calcul bloquant au lieu de le laisser tourner sans limite.
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel_guard = CancelOnDrop(cancel.clone());

    let dem = st.dem.clone();
    let radius_m = req.radius_km * 1000.0;
    let f_mhz = params.f_mhz;
    let (headers, body) = blocking(move || {
        // Le jeton reste dans la tâche bloquante : une déconnexion ne libère pas le slot
        // tant que le calcul (ou l'encodage) n'est pas réellement terminé.
        let _permit = permit;
        let (s, w, n, e) = geo::circle_bbox(tx, radius_m);
        let ts = dem.tile_set(s, w, n, e, lim.max_tiles)?;
        let spec = CoverageSpec {
            tx,
            radius_m,
            downsample: req.downsample,
            params,
            clutter_m: req.itm.clutter_height_m,
            // `path_loss` reste la perte de propagation seule.
            antenna: req
                .budget
                .tx_antenna
                .filter(|_| req.output != Quantity::PathLoss),
            max_radials: lim.max_radials,
            interp: req.interp,
            fast,
        };
        let (mut grid, stats) = coverage::compute_cancellable(&ts, &spec, &cancel);
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::unavailable("calcul de couverture annulé"));
        }
        tracing::info!(?stats.radials, stats.elapsed_ms, "couverture calculée");

        // Conversion de grandeur.
        match req.output {
            Quantity::PathLoss => {}
            Quantity::RxPower => {
                let (p, gr) = (req.budget.eirp_dbm.unwrap(), req.budget.rx_gain_dbi);
                grid.data
                    .par_iter_mut()
                    .for_each(|v| *v = rx_power_dbm(p, gr, *v as f64) as f32);
            }
            Quantity::FieldStrength => {
                let p = req.budget.eirp_dbm.unwrap();
                grid.data
                    .par_iter_mut()
                    .for_each(|v| *v = field_strength_dbuvm(p, *v as f64, f_mhz) as f32);
            }
        }
        let bounds = grid.bounds();

        let mut headers = HeaderMap::new();
        let b = format!(
            "{},{},{},{}",
            bounds.west, bounds.south, bounds.east, bounds.north
        );
        headers.insert(
            "x-bounds",
            HeaderValue::from_str(&b)
                .map_err(|e| AppError::internal(format!("en-tête x-bounds : {e}")))?,
        );
        headers.insert("x-unit", HeaderValue::from_static(unit));
        let stats_json = serde_json::to_string(&stats)
            .map_err(|e| AppError::internal(format!("statistiques : {e}")))?;
        headers.insert(
            "x-coverage-stats",
            HeaderValue::from_str(&stats_json)
                .map_err(|e| AppError::internal(format!("en-tête x-coverage-stats : {e}")))?,
        );

        let body = match req.format {
            Format::Png => {
                headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("x-bounds, x-unit, x-coverage-stats"),
                );
                raster_out::grid_png(&grid, weak, strong, req.png_alpha)?
            }
            Format::Geotiff => {
                headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/tiff"));
                headers.insert(
                    header::CONTENT_DISPOSITION,
                    HeaderValue::from_static("attachment; filename=\"coverage.tif\""),
                );
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("x-bounds, x-unit, x-coverage-stats"),
                );
                raster_out::grid_geotiff(&grid)?
            }
            Format::F32 | Format::I16 => {
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                );
                headers.insert("x-width", HeaderValue::from(grid.width));
                headers.insert("x-height", HeaderValue::from(grid.height));
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static(
                        "x-bounds, x-unit, x-coverage-stats, x-width, x-height",
                    ),
                );
                if req.format == Format::I16 {
                    raster_out::grid_i16(&grid)
                } else {
                    raster_out::grid_f32(&grid)
                }
            }
            Format::Json => {
                let values: Vec<Option<f32>> = grid
                    .data
                    .iter()
                    .map(|v| v.is_finite().then(|| (v * 100.0).round() / 100.0))
                    .collect();
                let body = json!({
                    "quantity": req.output,
                    "unit": unit,
                    "bounds": bounds,
                    "width": grid.width,
                    "height": grid.height,
                    "crs": "EPSG:4326",
                    "order": "row-major, nord -> sud, ouest -> est",
                    "stats": stats,
                    "values": values,
                });
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                headers.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("x-bounds, x-unit, x-coverage-stats"),
                );
                serde_json::to_vec(&body)
                    .map_err(|e| AppError::internal(format!("sérialisation JSON : {e}")))?
            }
        };
        Ok((headers, body))
    })
    .await?;
    Ok((headers, body).into_response())
}
