//! Carte de couverture calculée par ITM point à point le long de radiales.
//!
//! Pour chaque radiale, le profil complet (émetteur → rayon max) est extrait une seule fois,
//! puis ITM P2P est appelé pour chaque distance avec le sous-profil [0..k]. C'est la méthode
//! de SPLAT!/Signal-Server : chaque pixel reçoit un vrai calcul point à point avec le terrain
//! réel, et non le mode « zone » statistique d'ITM.
//! Les résultats polaires sont ensuite reportés sur une grille lat/lon (EPSG:4326) :
//! - `Interp::Nearest` (défaut) : chaque pixel prend le point (radiale, pas) le plus proche,
//!   et ITM n'est appelé qu'aux points utilisés par au moins un pixel (un appel par pixel
//!   au plus) ;
//! - `Interp::Bilinear` : ITM à tous les pas, puis interpolation bilinéaire en
//!   (azimut, distance).

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::dem::TileSet;
use crate::geo::{radial_profile_approx, radial_profile_with, step_trig, LatLon, EARTH_R};
use crate::radio::TxAntenna;

pub struct CoverageSpec {
    pub tx: LatLon,
    pub radius_m: f64,
    /// 1 = grille native GLO-90 ; 2, 4… = un pixel GLO-90 sur N (aperçu rapide)
    pub downsample: u32,
    pub params: itm::P2pParams,
    /// Sursol uniforme (m), voir `itm::raise_clutter` ; 0 = aucun
    pub clutter_m: f64,
    /// Antenne directive : son atténuation est ajoutée à l'affaiblissement de chaque point
    pub antenna: Option<TxAntenna>,
    pub max_radials: usize,
    pub interp: Interp,
    /// Mode ITM rapide, approché (comme `-fast N` de Signal-Server) : 0 = exact (défaut) ;
    /// N ≥ 1 = horizons accélérés et Δh recalculé tous les N pas, interpolé entre deux et, pour
    /// N ≥ 5, partagé entre radiales voisines ([`SharedDeltaH`]).
    pub fast: u32,
}

/// Évaluation ITM le long d'une radiale, au pas k croissant : exacte ou rapide.
enum RadialItm<'a> {
    Exact {
        params: &'a itm::P2pParams,
        ground: &'a [f64],
        /// Profil avec sursol
        elev: Vec<f64>,
        step: f64,
        hint: itm::DeltaHHint,
    },
    Fast(Box<itm::FastRadial<'a>>),
}

impl<'a> RadialItm<'a> {
    /// `shared` : ancres de Δh communes à la carte, et indice de cette radiale.
    fn new(
        spec: &'a CoverageSpec,
        ground: &'a [f64],
        step: f64,
        shared: Option<(&SharedDeltaH, usize)>,
    ) -> Self {
        if spec.fast > 0 {
            if let Ok(mut f) =
                itm::FastRadial::new(&spec.params, ground, step, spec.fast, spec.clutter_m)
            {
                if let Some((s, j)) = shared {
                    let (a, b, w) = s.around(j);
                    f.set_anchors(a, b, w);
                }
                return RadialItm::Fast(Box::new(f));
            }
        }
        RadialItm::Exact {
            params: &spec.params,
            ground,
            elev: itm::raise_clutter(ground, spec.clutter_m),
            step,
            hint: itm::DeltaHHint::default(),
        }
    }

    /// Affaiblissement aux pas `ks` (croissants), antenne comprise, écrit dans `out[k]` ; NaN
    /// si ITM échoue. Renvoie (appels, erreurs).
    fn losses(
        &mut self,
        ks: impl Iterator<Item = usize>,
        antenna: Option<&TxAntenna>,
        azimuth: f64,
        out: &mut [f32],
    ) -> (u64, u64) {
        let (mut calls, mut errors) = (0, 0);
        let mut store = |k: usize, loss: f64, theta: f64| {
            calls += 1;
            errors += u64::from(loss.is_nan());
            let att = antenna.map_or(0.0, |a| a.attenuation_db(azimuth, theta));
            out[k] = (loss + att) as f32;
        };
        match self {
            RadialItm::Exact {
                params,
                ground,
                elev,
                step,
                hint,
            } => {
                for k in ks {
                    let raised = std::mem::replace(&mut elev[k], ground[k]);
                    let r = itm::p2p_hinted(params, &elev[..=k], *step, hint);
                    elev[k] = raised;
                    match r {
                        Ok(r) => store(k, r.loss_db, r.intermediate.terrain_theta_hzn[0]),
                        Err(_) => store(k, f64::NAN, 0.0),
                    }
                }
            }
            RadialItm::Fast(f) => f.losses(ks, |k, loss, theta| store(k, loss.into(), theta)),
        }
        (calls, errors)
    }
}

/// Δh aux ancres, calculé sur une radiale sur `every` et interpolé en azimut pour les autres.
struct SharedDeltaH {
    every: usize,
    n_rad: usize,
    anchors: Vec<Vec<f64>>,
}

impl SharedDeltaH {
    /// `None` quand le partage ne sert à rien. Le nombre de radiales sautées suit le pas N : la
    /// précision en azimut reste cohérente avec celle le long de la radiale.
    fn new(
        tiles: &TileSet,
        spec: &CoverageSpec,
        g: &GridGeom,
        trig: &[(f64, f64)],
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let every = (spec.fast as usize * 2 / 5).min(8);
        if every < 2 || trig.len() <= spec.fast as usize + 1 {
            return None;
        }
        let anchors = (0..g.n_radials.div_ceil(every))
            .into_par_iter()
            .map(|i| {
                if cancel.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                let brg = TAU * (i * every) as f64 / g.n_radials as f64;
                let elev = profile(tiles, spec, brg, trig);
                itm::FastRadial::new(&spec.params, &elev, g.step_m, spec.fast, spec.clutter_m)
                    .map_or(Vec::new(), |f| f.anchors())
            })
            .collect();
        Some(Self {
            every,
            n_rad: g.n_radials,
            anchors,
        })
    }

    /// Radiales calculées de part et d'autre de `j`, et position de `j` entre les deux.
    fn around(&self, j: usize) -> (&[f64], &[f64], f64) {
        let i = j / self.every;
        let start = i * self.every;
        // Le dernier intervalle, qui revient à la radiale 0, peut être plus court.
        let len = self.every.min(self.n_rad - start);
        let next = (i + 1) % self.anchors.len();
        let w = (j - start) as f64 / len as f64;
        (&self.anchors[i], &self.anchors[next], w)
    }
}

/// Report des résultats polaires sur la grille.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interp {
    /// Point polaire le plus proche ; ITM seulement aux points utilisés (le plus rapide)
    #[default]
    Nearest,
    /// Interpolation bilinéaire en (azimut, distance) ; ITM à tous les pas
    Bilinear,
}

/// 3 secondes d'arc en mètres (pas en latitude de GLO-90).
pub const ARCSEC3_M: f64 = EARTH_R * std::f64::consts::PI / 180.0 / 1200.0;

/// Facteur d'aperçu maximal (`downsample`).
pub const MAX_DOWNSAMPLE: u32 = 8;

/// Taille de pixel GLO-90 (degrés lat, degrés lon) : 3" en latitude ; en longitude 3" sous 50°
/// puis 4,5", 6", 9", 15", 30" vers les pôles (tuiles de 1200, 800, 600, 400, 240, 120 colonnes).
pub fn glo90_pixel_deg(lat: f64) -> (f64, f64) {
    let a = lat.abs();
    let cols = if a < 50.0 {
        1200.0
    } else if a < 60.0 {
        800.0
    } else if a < 70.0 {
        600.0
    } else if a < 80.0 {
        400.0
    } else if a < 85.0 {
        240.0
    } else {
        120.0
    };
    (1.0 / 1200.0, 1.0 / cols)
}

/// Géométrie de la grille de sortie, calée sur les centres de pixels GLO-90.
#[derive(Debug, Clone, Copy)]
pub struct GridGeom {
    pub width: usize,
    pub height: usize,
    pub west: f64,
    pub north: f64,
    pub dlon: f64,
    pub dlat: f64,
    /// Pas radial (m) = taille du pixel en latitude
    pub step_m: f64,
    pub n_radials: usize,
}

pub fn grid_geometry(tx: LatLon, radius_m: f64, downsample: u32, max_radials: usize) -> GridGeom {
    let ds = downsample.max(1) as f64;
    let (dlat0, dlon0) = glo90_pixel_deg(tx.lat);
    let (dlat, dlon) = (dlat0 * ds, dlon0 * ds);
    let m_per_deg = EARTH_R * std::f64::consts::PI / 180.0;
    let coslat = tx.lat.to_radians().cos().max(0.01);
    let step_m = dlat * m_per_deg;
    let dx_m = dlon * m_per_deg * coslat;
    // Centres de pixels GLO-90 : multiples entiers du pas, en lat comme en lon.
    let lat_c = (tx.lat / dlat).round() * dlat;
    let lon_c = (tx.lon / dlon).round() * dlon;
    let n_lat = (radius_m / step_m).ceil() as usize;
    let n_lon = (radius_m / dx_m).ceil() as usize;
    let n_radials =
        ((TAU * radius_m / step_m.min(dx_m)).ceil() as usize).clamp(8, max_radials.max(8));
    GridGeom {
        width: 2 * n_lon + 1,
        height: 2 * n_lat + 1,
        west: lon_c - (n_lon as f64 + 0.5) * dlon,
        north: lat_c + (n_lat as f64 + 0.5) * dlat,
        dlon,
        dlat,
        step_m,
        n_radials,
    }
}

/// Grille géoréférencée (EPSG:4326). `west`/`north` = bords extérieurs du pixel (0,0).
pub struct Grid {
    pub width: usize,
    pub height: usize,
    pub west: f64,
    pub north: f64,
    pub dlon: f64,
    pub dlat: f64,
    /// Valeurs ligne par ligne du nord au sud ; NaN = pas de donnée
    pub data: Vec<f32>,
}

impl Grid {
    pub fn bounds(&self) -> Bounds {
        Bounds {
            west: self.west,
            south: self.north - self.height as f64 * self.dlat,
            east: self.west + self.width as f64 * self.dlon,
            north: self.north,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Bounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CoverageStats {
    pub radials: usize,
    pub steps_per_radial: usize,
    pub step_m: f64,
    pub pixel_arcsec: [f64; 2],
    pub interp: Interp,
    /// 0 = ITM exact ; N = mode rapide, Δh tous les N pas
    pub fast: u32,
    pub itm_calls: u64,
    pub itm_errors: u64,
    pub width: usize,
    pub height: usize,
    /// Tuiles absentes (mer ou téléchargement désactivé) ; vide si tout est présent.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_tiles: Vec<String>,
    pub elapsed_ms: u128,
}

/// Position polaire des pixels de la grille vus de l'émetteur : mêmes formules que
/// [`crate::geo::distance`] et [`crate::geo::bearing`], sinus et cosinus calculés une fois par
/// ligne et par colonne.
struct PolarMap<'a> {
    g: &'a GridGeom,
    radius_m: f64,
    n_steps: usize,
    p1: f64,
    sin_p1: f64,
    cos_p1: f64,
    /// Par colonne : (sin²(Δλ/2), sin Δλ, cos Δλ)
    cols: Vec<(f64, f64, f64)>,
}

impl<'a> PolarMap<'a> {
    fn new(spec: &CoverageSpec, g: &'a GridGeom, n_steps: usize) -> Self {
        let p1 = spec.tx.lat.to_radians();
        let (sin_p1, cos_p1) = p1.sin_cos();
        let cols = (0..g.width)
            .map(|c| {
                let lon = g.west + (c as f64 + 0.5) * g.dlon;
                let dl = (lon - spec.tx.lon).to_radians();
                ((dl / 2.0).sin().powi(2), dl.sin(), dl.cos())
            })
            .collect();
        Self {
            g,
            radius_m: spec.radius_m,
            n_steps,
            p1,
            sin_p1,
            cos_p1,
            cols,
        }
    }

    /// Pour chaque pixel de la ligne `r` : position fractionnaire (indice de radiale, indice
    /// de pas), ou `None` au-delà du rayon.
    fn row(&self, r: usize) -> impl Iterator<Item = Option<(f64, f64)>> + '_ {
        let g = self.g;
        let p2 = (g.north - (r as f64 + 0.5) * g.dlat).to_radians();
        let (sin_p2, cos_p2) = p2.sin_cos();
        let hav_lat = ((p2 - self.p1) / 2.0).sin().powi(2);
        self.cols.iter().map(move |&(hav_lon, sin_dl, cos_dl)| {
            let h = hav_lat + self.cos_p1 * cos_p2 * hav_lon;
            let d = 2.0 * EARTH_R * h.sqrt().min(1.0).asin();
            if d > self.radius_m {
                return None;
            }
            let fk = (d / g.step_m).min(self.n_steps as f64);
            let fj = if d < 1e-6 {
                0.0
            } else {
                let y = sin_dl * cos_p2;
                let x = self.cos_p1 * sin_p2 - self.sin_p1 * cos_p2 * cos_dl;
                y.atan2(x).rem_euclid(TAU) / TAU * g.n_radials as f64
            };
            Some((fj, fk))
        })
    }
}

/// Pixel hors du rayon, dans la table des points polaires de [`compute_nearest`].
const OUTSIDE: u32 = u32::MAX;

/// atan2 dans [0, 2π], à 1e-6 rad près et sans branche (vectorisable) ; NaN en (0, 0).
#[inline(always)]
fn atan2_approx(y: f64, x: f64) -> f64 {
    let (ax, ay) = (x.abs(), y.abs());
    let steep = ay > ax;
    let t = if steep { ax / ay } else { ay / ax };
    let z = t * t;
    let p = 0.0028662257 * z - 0.0161657367;
    let p = p * z + 0.0429096138;
    let p = p * z - 0.0752896400;
    let p = p * z + 0.1065626393;
    let p = p * z - 0.1420889944;
    let p = p * z + 0.1999355085;
    let p = p * z - 0.3333314528;
    let r = t + t * z * p;
    let r = if steep { TAU / 4.0 - r } else { r };
    let r = if x < 0.0 { TAU / 2.0 - r } else { r };
    if y < 0.0 {
        TAU - r
    } else {
        r
    }
}

/// Point polaire `j·nk + k` le plus proche de chaque pixel de la ligne `r`, comme avec
/// [`PolarMap::row`] mais par formules approchées et vectorisées (mode rapide).
fn row_keys_approx(m: &PolarMap, r: usize, nk: usize, row: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        #[target_feature(enable = "avx2")]
        unsafe fn avx2(m: &PolarMap, r: usize, nk: usize, row: &mut [u32]) {
            row_keys_impl(m, r, nk, row)
        }
        // SAFETY : AVX2 vient d'être détecté.
        return unsafe { avx2(m, r, nk, row) };
    }
    row_keys_impl(m, r, nk, row)
}

#[inline(always)]
fn row_keys_impl(m: &PolarMap, r: usize, nk: usize, row: &mut [u32]) {
    let g = m.g;
    let p2 = (g.north - (r as f64 + 0.5) * g.dlat).to_radians();
    let (sin_p2, cos_p2) = p2.sin_cos();
    let hav_lat = ((p2 - m.p1) / 2.0).sin().powi(2);
    let (cc, cs, sc) = (m.cos_p1 * cos_p2, m.cos_p1 * sin_p2, m.sin_p1 * cos_p2);
    let per_rad = g.n_radials as f64 / TAU;
    let (n_rad, nk) = (g.n_radials as i32, nk as u32);
    let k_max = m.n_steps as f64;
    for (key, &(hav_lon, sin_dl, cos_dl)) in row.iter_mut().zip(&m.cols) {
        let h = hav_lat + cc * hav_lon;
        // asin(√h) développé en série : h < 0,01 jusqu'à 1000 km
        let d = 2.0 * EARTH_R * h.sqrt() * (1.0 + h * (1.0 / 6.0 + h * 0.075));
        let fj = atan2_approx(sin_dl * cos_p2, cs - sc * cos_dl) * per_rad;
        // Conversions : NaN → 0 (pixel de l'émetteur).
        let j = (fj + 0.5) as i32;
        let j = if j >= n_rad { j - n_rad } else { j };
        let k = (d / g.step_m + 0.5).clamp(2.0, k_max) as i32;
        let v = (j as u32).wrapping_mul(nk).wrapping_add(k as u32);
        *key = if d > m.radius_m { OUTSIDE } else { v };
    }
}

/// Profil d'une radiale : positions approchées en mode rapide (`fast` ≥ 2).
fn profile(tiles: &TileSet, spec: &CoverageSpec, brg: f64, trig: &[(f64, f64)]) -> Vec<f64> {
    if spec.fast > 1 {
        radial_profile_approx(tiles, spec.tx, brg, trig)
    } else {
        radial_profile_with(tiles, spec.tx, brg, trig)
    }
}

/// Calcule l'affaiblissement de base (dB) sur la grille, plus l'atténuation de l'antenne.
pub fn compute(tiles: &TileSet, spec: &CoverageSpec) -> (Grid, CoverageStats) {
    compute_cancellable(tiles, spec, &AtomicBool::new(false))
}

/// Comme `compute`, mais s'arrête au prochain début de radiale si `cancel` est levé.
pub fn compute_cancellable(
    tiles: &TileSet,
    spec: &CoverageSpec,
    cancel: &AtomicBool,
) -> (Grid, CoverageStats) {
    let t0 = Instant::now();
    let g = grid_geometry(spec.tx, spec.radius_m, spec.downsample, spec.max_radials);
    // Au moins 2 pas : ITM n'est appelé qu'à partir du pas 2.
    let n_steps = ((spec.radius_m / g.step_m).ceil() as usize).max(2);
    let (data, itm_calls, itm_errors) = match spec.interp {
        Interp::Nearest => compute_nearest(tiles, spec, &g, n_steps, cancel),
        Interp::Bilinear => compute_bilinear(tiles, spec, &g, n_steps, cancel),
    };
    let stats = CoverageStats {
        radials: g.n_radials,
        steps_per_radial: n_steps,
        step_m: g.step_m,
        pixel_arcsec: [g.dlat * 3600.0, g.dlon * 3600.0],
        interp: spec.interp,
        fast: spec.fast,
        itm_calls,
        itm_errors,
        width: g.width,
        height: g.height,
        missing_tiles: tiles.missing_keys().iter().map(|k| k.name()).collect(),
        elapsed_ms: t0.elapsed().as_millis(),
    };
    (
        Grid {
            width: g.width,
            height: g.height,
            west: g.west,
            north: g.north,
            dlon: g.dlon,
            dlat: g.dlat,
            data,
        },
        stats,
    )
}

/// Un appel ITM par pixel : chaque pixel prend la valeur du point (radiale, pas) le plus
/// proche, et ITM n'est calculé qu'aux points ainsi utilisés (comme Signal-Server, où chaque
/// pixel appartient à un seul rayon). Près de l'émetteur, où de nombreuses radiales passent
/// dans le même pixel, cela évite la plupart des appels.
fn compute_nearest(
    tiles: &TileSet,
    spec: &CoverageSpec,
    g: &GridGeom,
    n_steps: usize,
    cancel: &AtomicBool,
) -> (Vec<f32>, u64, u64) {
    let (w, h) = (g.width, g.height);
    let (step, n_rad) = (g.step_m, g.n_radials);
    let nk = n_steps + 1;
    assert!(n_rad * nk < OUTSIDE as usize);

    // Les grands tableaux partent de zéro (pages allouées par le noyau à la première écriture)
    // et sont remplis en parallèle.

    // 1) Point polaire (j·nk + k) associé à chaque pixel, et points réellement utilisés.
    let polar_map = PolarMap::new(spec, g, n_steps);
    let mut keys = vec![0u32; w * h];
    let needed: Vec<AtomicBool> = std::iter::repeat_with(AtomicBool::default)
        .take(n_rad * nk)
        .collect();
    keys.par_chunks_mut(w).enumerate().for_each(|(r, row)| {
        if spec.fast > 1 {
            row_keys_approx(&polar_map, r, nk, row);
        } else {
            for (key, pos) in row.iter_mut().zip(polar_map.row(r)) {
                *key = pos.map_or(OUTSIDE, |(fj, fk)| {
                    let j = (fj.round() as usize) % n_rad;
                    // Les deux premiers pas (< 2 pas de l'émetteur) reprennent la valeur du pas 2.
                    let k = (fk.round() as usize).clamp(2, n_steps);
                    (j * nk + k) as u32
                });
            }
        }
        for &key in row.iter() {
            if key != OUTSIDE {
                needed[key as usize].store(true, Ordering::Relaxed);
            }
        }
    });

    // 2) ITM uniquement aux points utilisés ; profil extrait jusqu'au dernier d'entre eux.
    let trig = step_trig(step, n_steps);
    let shared = SharedDeltaH::new(tiles, spec, g, &trig, cancel);
    let mut polar = vec![0.0f32; n_rad * nk];
    let (itm_calls, itm_errors) = polar
        .par_chunks_mut(nk)
        .enumerate()
        .map(|(j, out)| {
            out.fill(f32::NAN);
            if cancel.load(Ordering::Relaxed) {
                return (0, 0);
            }
            let need = |k: usize| needed[j * nk + k].load(Ordering::Relaxed);
            let Some(k_max) = (2..nk).rev().find(|&k| need(k)) else {
                return (0, 0);
            };
            let brg = TAU * j as f64 / n_rad as f64;
            // Les ancres partagées valent pour la radiale entière.
            let end = if shared.is_some() { n_steps } else { k_max };
            let elev = profile(tiles, spec, brg, &trig[..=end]);
            let mut radial = RadialItm::new(spec, &elev, step, shared.as_ref().map(|s| (s, j)));
            radial.losses(
                (2..=k_max).filter(|&k| need(k)),
                spec.antenna.as_ref(),
                brg,
                out,
            )
        })
        .reduce(|| (0, 0), |a, b| (a.0 + b.0, a.1 + b.1));

    // 3) Lecture directe de la valeur polaire de chaque pixel.
    let mut data = vec![0.0f32; w * h];
    data.par_iter_mut()
        .zip(keys.par_iter())
        .with_min_len(w)
        .for_each(|(cell, &key)| *cell = polar.get(key as usize).copied().unwrap_or(f32::NAN));
    (data, itm_calls, itm_errors)
}

/// Ancienne méthode : ITM à chaque pas de chaque radiale, puis interpolation bilinéaire en
/// (azimut, distance). Rendu plus lisse, mais environ 1,5 fois plus d'appels ITM.
fn compute_bilinear(
    tiles: &TileSet,
    spec: &CoverageSpec,
    g: &GridGeom,
    n_steps: usize,
    cancel: &AtomicBool,
) -> (Vec<f32>, u64, u64) {
    let (step, n_rad) = (g.step_m, g.n_radials);

    // 1) Calcul polaire : une radiale par tâche rayon.
    let trig = step_trig(step, n_steps);
    let shared = SharedDeltaH::new(tiles, spec, g, &trig, cancel);
    let radials: Vec<(Vec<f32>, u64)> = (0..n_rad)
        .into_par_iter()
        .map(|j| {
            if cancel.load(Ordering::Relaxed) {
                return (vec![f32::NAN; n_steps + 1], 0);
            }
            let brg = TAU * j as f64 / n_rad as f64;
            let elev = profile(tiles, spec, brg, &trig);
            let mut out = vec![f32::NAN; n_steps + 1];
            let mut radial = RadialItm::new(spec, &elev, step, shared.as_ref().map(|s| (s, j)));
            let (_, errors) = radial.losses(2..=n_steps, spec.antenna.as_ref(), brg, &mut out);
            // Les deux premiers pas (< 2 pas de l'émetteur) reprennent la valeur du pas 2.
            out[0] = out[2];
            out[1] = out[2];
            (out, errors)
        })
        .collect();
    let itm_errors: u64 = radials.iter().map(|r| r.1).sum();
    let polar: Vec<Vec<f32>> = radials.into_iter().map(|r| r.0).collect();

    // 2) Rééchantillonnage sur grille lat/lon.
    let w = g.width;
    let polar_map = PolarMap::new(spec, g, n_steps);
    let mut data = vec![f32::NAN; w * g.height];
    data.par_chunks_mut(w).enumerate().for_each(|(r, row)| {
        for (cell, pos) in row.iter_mut().zip(polar_map.row(r)) {
            let Some((fj, fk)) = pos else {
                continue;
            };
            let k0 = (fk.floor() as usize).min(n_steps);
            let k1 = (k0 + 1).min(n_steps);
            let wk = fk - k0 as f64;
            let j0 = (fj.floor() as usize) % n_rad;
            let j1 = (j0 + 1) % n_rad;
            let wj = fj - fj.floor();
            let samples = [
                (polar[j0][k0], (1.0 - wj) * (1.0 - wk)),
                (polar[j0][k1], (1.0 - wj) * wk),
                (polar[j1][k0], wj * (1.0 - wk)),
                (polar[j1][k1], wj * wk),
            ];
            let (mut acc, mut wsum) = (0.0f64, 0.0f64);
            for (v, w) in samples {
                if v.is_finite() && w > 0.0 {
                    acc += v as f64 * w;
                    wsum += w;
                }
            }
            if wsum > 0.0 {
                *cell = (acc / wsum) as f32;
            } else if let Some(v) = samples.iter().map(|s| s.0).find(|v| v.is_finite()) {
                *cell = v;
            }
        }
    });
    let itm_calls = (n_rad * (n_steps - 1)) as u64;
    (data, itm_calls, itm_errors)
}

/// Point utile aux tests : position d'un pixel.
#[allow(dead_code)]
pub fn pixel_center(g: &Grid, r: usize, c: usize) -> LatLon {
    LatLon {
        lat: g.north - (r as f64 + 0.5) * g.dlat,
        lon: g.west + (c as f64 + 0.5) * g.dlon,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atan2_approx_matches() {
        for i in 0..100_000 {
            let a = TAU * i as f64 / 100_000.0;
            let e = atan2_approx(a.sin(), a.cos()) - a;
            // 2π au lieu de 0 : même radiale.
            let e = e.abs().min((e.abs() - TAU).abs());
            assert!(e < 1e-6, "{a} : {e}");
        }
        // Pixel de l'émetteur : NaN, lu comme la radiale 0.
        assert_eq!(atan2_approx(0.0, 0.0) as i32, 0);
    }

    #[test]
    fn grid_aligned_on_glo90_pixels() {
        let tx = LatLon {
            lat: 45.123456,
            lon: 5.654321,
        };
        let g = grid_geometry(tx, 10_000.0, 1, 7200);
        // Centre du pixel (0,0) sur la grille des centres Copernicus (multiples de 1/1200°)
        let lat0 = g.north - g.dlat / 2.0;
        let lon0 = g.west + g.dlon / 2.0;
        assert!(((lat0 * 1200.0) - (lat0 * 1200.0).round()).abs() < 1e-6);
        assert!(((lon0 * 1200.0) - (lon0 * 1200.0).round()).abs() < 1e-6);
        assert!((g.step_m - 92.66).abs() < 0.05, "{}", g.step_m);
        // 10 km / 92,7 m -> 108 pixels de part et d'autre en latitude
        assert_eq!(g.height, 2 * 108 + 1);
        // Au nord de 50° : 800 colonnes par degré
        let g2 = grid_geometry(
            LatLon {
                lat: 55.3,
                lon: 10.1,
            },
            5_000.0,
            1,
            7200,
        );
        assert!((g2.dlon - 1.0 / 800.0).abs() < 1e-12);
        // Aperçu x4
        let g4 = grid_geometry(tx, 10_000.0, 4, 7200);
        assert!((g4.dlat - 4.0 / 1200.0).abs() < 1e-12);
    }
}
