//! Accès au MNE Copernicus GLO-90 (tuiles COG de 1°x1°).
//!
//! Recherche d'une tuile, dans l'ordre :
//!   1. dossier local (lecture seule) `local_dir`
//!   2. dossier de cache `cache_dir` (tuiles téléchargées précédemment)
//!   3. téléchargement depuis le bucket AWS public (si `download` est actif), puis stockage dans le cache
//!
//! Les tuiles absentes du jeu Copernicus (océan ouvert) sont traitées comme altitude 0 m.
//! Les altitudes sont des hauteurs orthométriques (géoïde EGM2008) du modèle de *surface*
//! (bâtiments et végétation inclus).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use lru::LruCache;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

/// Identifiant d'une tuile : coin sud-ouest en degrés entiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    pub lat: i32,
    pub lon: i32,
}

impl TileKey {
    pub fn containing(lat: f64, lon: f64) -> Self {
        // Arithmétique entière : `rem_euclid` en flottant arrondit −1e-20 à 360,0 (tuile E000
        // au lieu de W001). `as i64` sature pour les valeurs énormes et vaut 0 pour NaN.
        let mut lon_i = (lon.floor() as i64).rem_euclid(360) as i32;
        if lon_i >= 180 {
            lon_i -= 360;
        }
        Self {
            lat: (lat.floor() as i32).clamp(-90, 89),
            lon: lon_i,
        }
    }

    /// Nom officiel Copernicus, ex. `Copernicus_DSM_COG_30_N45_00_E005_00_DEM`.
    pub fn name(&self) -> String {
        let ns = if self.lat >= 0 { 'N' } else { 'S' };
        let ew = if self.lon >= 0 { 'E' } else { 'W' };
        format!(
            "Copernicus_DSM_COG_30_{}{:02}_00_{}{:03}_00_DEM",
            ns,
            self.lat.abs(),
            ew,
            self.lon.abs()
        )
    }
}

/// Erreurs du MNE, classées à la source pour que l'API choisisse le bon code HTTP.
#[derive(Debug, thiserror::Error)]
pub enum DemError {
    #[error("zone trop grande : {needed} tuiles nécessaires (max {max})")]
    TooManyTiles { needed: usize, max: usize },
    #[error("téléchargement MNE {url} : {message}")]
    Download { url: String, message: String },
    #[error("données MNE invalides ({path}) : {message}")]
    Decode { path: PathBuf, message: String },
    #[error("erreur d'E/S MNE ({path}) : {message}")]
    Io { path: PathBuf, message: String },
}

/// Tuile décodée en mémoire.
#[derive(Debug)]
pub struct Tile {
    pub width: usize,
    pub height: usize,
    /// Longitude du centre du pixel (0,0)
    pub lon0: f64,
    /// Latitude du centre du pixel (0,0)
    pub lat0: f64,
    pub dlon: f64,
    pub dlat: f64,
    /// Altitudes (m), valeurs aberrantes ramenées à 0
    pub data: Vec<f32>,
}

impl Tile {
    #[inline]
    fn px(&self, row: usize, col: usize) -> f32 {
        self.data[row * self.width + col]
    }

    /// Plus proche voisin (utilisé aux bords pour aller chercher dans la tuile voisine).
    #[inline]
    fn nearest(&self, lat: f64, lon: f64) -> f32 {
        let c = ((lon - self.lon0) / self.dlon)
            .round()
            .clamp(0.0, (self.width - 1) as f64) as usize;
        let r = ((self.lat0 - lat) / self.dlat)
            .round()
            .clamp(0.0, (self.height - 1) as f64) as usize;
        self.px(r, c)
    }
}

fn clean(v: f32) -> f32 {
    // Copernicus n'a pas de nodata officiel ; on protège quand même contre les valeurs aberrantes.
    if v.is_finite() && v > -1000.0 && v < 9000.0 {
        v
    } else {
        0.0
    }
}

/// Décode une tuile GeoTIFF (COG ou non) en mémoire.
pub fn read_geotiff(path: &Path) -> Result<Tile> {
    let f = File::open(path).with_context(|| format!("ouverture {}", path.display()))?;
    let mut dec = Decoder::new(BufReader::new(f)).context("décodage TIFF")?;
    let (w, h) = dec.dimensions()?;
    let scale = dec
        .get_tag_f64_vec(Tag::ModelPixelScaleTag)
        .context("ModelPixelScale manquant")?;
    let tie = dec
        .get_tag_f64_vec(Tag::ModelTiepointTag)
        .context("ModelTiepoint manquant")?;
    if scale.len() < 2 || tie.len() < 6 {
        bail!("géoréférencement GeoTIFF invalide");
    }
    // GTRasterTypeGeoKey (1025) : 1 = PixelIsArea (défaut), 2 = PixelIsPoint
    let mut pixel_is_point = false;
    if let Ok(keys) = dec.get_tag_u16_vec(Tag::GeoKeyDirectoryTag) {
        for k in keys.chunks(4).skip(1) {
            if k.len() == 4 && k[0] == 1025 && k[1] == 0 {
                pixel_is_point = k[3] == 2;
            }
        }
    }
    let nodata: Option<f32> = dec
        .get_tag_ascii_string(Tag::GdalNodata)
        .ok()
        .and_then(|s| s.trim_matches(char::from(0)).trim().parse().ok());

    let (dlon, dlat) = (scale[0], scale[1]);
    let (i, j, x, y) = (tie[0], tie[1], tie[3], tie[4]);
    let mut lon0 = x - i * dlon;
    let mut lat0 = y + j * dlat;
    if !pixel_is_point {
        lon0 += dlon / 2.0;
        lat0 -= dlat / 2.0;
    }

    let mut data: Vec<f32> = match dec.read_image().context("lecture des pixels")? {
        DecodingResult::F32(v) => v,
        DecodingResult::F64(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I16(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::U16(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I32(v) => v.into_iter().map(|x| x as f32).collect(),
        _ => bail!("type de pixel non supporté"),
    };
    if data.len() != (w as usize) * (h as usize) {
        bail!("taille de données inattendue (bandes multiples ?)");
    }
    for v in data.iter_mut() {
        *v = if Some(*v) == nodata { 0.0 } else { clean(*v) };
    }
    Ok(Tile {
        width: w as usize,
        height: h as usize,
        lon0,
        lat0,
        dlon,
        dlat,
        data,
    })
}

#[derive(Debug, Clone)]
pub struct DemConfig {
    pub local_dir: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub download: bool,
    pub base_url: String,
    pub mem_tiles: usize,
    pub http_timeout: Duration,
    /// Threads du pool dédié aux E/S (chargement et téléchargement des tuiles).
    pub io_threads: usize,
}

impl Default for DemConfig {
    fn default() -> Self {
        Self {
            local_dir: None,
            cache_dir: PathBuf::from("./dem-cache"),
            download: true,
            base_url: "https://copernicus-dem-90m.s3.amazonaws.com".into(),
            mem_tiles: 64,
            http_timeout: Duration::from_secs(120),
            io_threads: 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskStatus {
    /// Déjà présente (dossier local ou cache)
    Present,
    /// Téléchargée à l'instant
    Downloaded,
    /// N'existe pas dans le jeu Copernicus (mer)
    Sea,
    /// Absente et téléchargement désactivé
    Absent,
}

/// Source de tuiles avec cache LRU en mémoire.
pub struct Dem {
    cfg: DemConfig,
    cache: Mutex<LruCache<TileKey, Option<Arc<Tile>>>>,
    key_locks: Mutex<HashMap<TileKey, Arc<Mutex<()>>>>,
    agent: ureq::Agent,
    /// Pool dédié aux E/S : les téléchargements ne prennent pas les threads rayon du calcul.
    io_pool: rayon::ThreadPool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Dem {
    pub fn new(cfg: DemConfig) -> Result<Self> {
        std::fs::create_dir_all(&cfg.cache_dir)
            .with_context(|| format!("création du cache {}", cfg.cache_dir.display()))?;
        // La config par défaut de ureq 3 lit le proxy depuis l'environnement :
        // on le désactive explicitement si l'hôte est exclu par NO_PROXY.
        let proxy = if no_proxy_matches(&cfg.base_url) {
            None
        } else {
            ureq::Proxy::try_from_env()
        };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(cfg.http_timeout))
            .http_status_as_error(false)
            .proxy(proxy)
            .build()
            .into();
        let io_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(cfg.io_threads.max(1))
            .thread_name(|i| format!("dem-io-{i}"))
            .build()
            .context("pool de threads MNE")?;
        let n = NonZeroUsize::new(cfg.mem_tiles.max(1)).unwrap();
        Ok(Self {
            cfg,
            cache: Mutex::new(LruCache::new(n)),
            key_locks: Mutex::new(HashMap::new()),
            agent,
            io_pool,
        })
    }

    pub fn config(&self) -> &DemConfig {
        &self.cfg
    }

    fn candidates(&self, key: TileKey) -> Vec<PathBuf> {
        let name = key.name();
        let mut v = Vec::new();
        for dir in self
            .cfg
            .local_dir
            .iter()
            .chain(std::iter::once(&self.cfg.cache_dir))
        {
            v.push(dir.join(format!("{name}.tif")));
            v.push(dir.join(&name).join(format!("{name}.tif")));
        }
        v
    }

    fn missing_marker(&self, key: TileKey) -> PathBuf {
        self.cfg.cache_dir.join(format!("{}.missing", key.name()))
    }

    /// Charge une tuile (mémoire → disque → téléchargement). `None` = pas de tuile (océan).
    pub fn tile(&self, key: TileKey) -> Result<Option<Arc<Tile>>, DemError> {
        if let Some(t) = lock(&self.cache).get(&key) {
            return Ok(t.clone());
        }
        // Verrou par tuile pour éviter les téléchargements/décodages concurrents en double.
        let key_lock = {
            let mut m = lock(&self.key_locks);
            m.entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let result = (|| {
            let _g = key_lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = lock(&self.cache).get(&key) {
                return Ok(t.clone());
            }
            let loaded = self.load(key)?;
            lock(&self.cache).put(key, loaded.clone());
            Ok(loaded)
        })();
        // Nettoyage (succès, erreur ou tuile chargée entre-temps) : ne retire le verrou que si
        // personne d'autre ne le détient (une référence dans la table, une ici).
        let mut m = lock(&self.key_locks);
        if Arc::strong_count(&key_lock) == 2
            && m.get(&key).is_some_and(|l| Arc::ptr_eq(l, &key_lock))
        {
            m.remove(&key);
        }
        result
    }

    fn load(&self, key: TileKey) -> Result<Option<Arc<Tile>>, DemError> {
        for p in self.candidates(key) {
            if !p.is_file() {
                continue;
            }
            match read_geotiff(&p) {
                Ok(t) => {
                    tracing::debug!(tile = %key.name(), path = %p.display(), "tuile locale");
                    return Ok(Some(Arc::new(t)));
                }
                Err(e) => {
                    let message = format!("{e:#}");
                    if self.cfg.download && self.is_cache_path(&p) {
                        // Tuile de cache corrompue : on la supprime pour la retélécharger (sans
                        // téléchargement, on la garde et on signale l'erreur).
                        tracing::warn!(
                            tile = %key.name(),
                            path = %p.display(),
                            error = %message,
                            "tuile en cache illisible : suppression et nouvel essai"
                        );
                        let _ = std::fs::remove_file(&p);
                        let _ = std::fs::remove_file(self.missing_marker(key));
                    } else {
                        return Err(DemError::Decode { path: p, message });
                    }
                }
            }
        }
        if self.missing_marker(key).exists() {
            return Ok(None);
        }
        if !self.cfg.download {
            // Sans téléchargement, une tuile absente est considérée comme de la mer.
            tracing::warn!(tile = %key.name(), "tuile absente localement et téléchargement désactivé : altitude 0 m");
            return Ok(None);
        }
        match self.download(key)? {
            Some(t) => Ok(Some(Arc::new(t))),
            None => {
                let _ = File::create(self.missing_marker(key));
                Ok(None)
            }
        }
    }

    fn is_cache_path(&self, p: &Path) -> bool {
        p.starts_with(&self.cfg.cache_dir)
            && !self
                .cfg
                .local_dir
                .as_ref()
                .is_some_and(|d| p.starts_with(d))
    }

    /// Garantit la présence de la tuile sur disque (sans la décoder). Utilisé par `prefetch`.
    pub fn ensure_on_disk(&self, key: TileKey) -> Result<DiskStatus, DemError> {
        if self.candidates(key).iter().any(|p| p.is_file()) {
            return Ok(DiskStatus::Present);
        }
        if self.missing_marker(key).exists() {
            return Ok(DiskStatus::Sea);
        }
        if !self.cfg.download {
            return Ok(DiskStatus::Absent);
        }
        match self.download(key)? {
            Some(_) => Ok(DiskStatus::Downloaded),
            None => {
                let _ = File::create(self.missing_marker(key));
                Ok(DiskStatus::Sea)
            }
        }
    }

    /// Télécharge, valide (décodage complet) et met en cache une tuile. Renvoie la tuile
    /// décodée pour éviter de la relire ; `None` si elle n'existe pas (mer).
    fn download(&self, key: TileKey) -> Result<Option<Tile>, DemError> {
        let name = key.name();
        let url = format!(
            "{}/{name}/{name}.tif",
            self.cfg.base_url.trim_end_matches('/')
        );
        tracing::info!(%url, "téléchargement de tuile");
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| DemError::Download {
                url: url.clone(),
                message: e.to_string(),
            })?;
        let status = resp.status().as_u16();
        if status == 404 || status == 403 {
            // Le bucket S3 renvoie 404 NoSuchKey (et parfois 403 NoSuchKey) pour une tuile
            // absente. Un 403 sans ce code peut venir d'un proxy, d'un WAF ou d'une politique
            // d'accès : il ne doit pas être mémorisé comme « mer ».
            let body = if status == 403 {
                let mut s = String::new();
                let _ = resp
                    .into_body()
                    .into_reader()
                    .take(64 * 1024)
                    .read_to_string(&mut s);
                s
            } else {
                String::new()
            };
            if status == 404 || body.contains("<Code>NoSuchKey</Code>") {
                tracing::info!(tile = %name, "tuile inexistante (mer)");
                return Ok(None);
            }
            return Err(DemError::Download {
                url,
                message: "HTTP 403 sans NoSuchKey (proxy, WAF ou droits d'accès ?)".into(),
            });
        }
        if !(200..=299).contains(&status) {
            return Err(DemError::Download {
                url,
                message: format!("HTTP {status}"),
            });
        }
        let expected = resp.body().content_length();
        let dir = self.cfg.cache_dir.join(&name);
        std::fs::create_dir_all(&dir).map_err(|e| DemError::Io {
            path: dir.clone(),
            message: e.to_string(),
        })?;
        let dest = dir.join(format!("{name}.tif"));
        let tmp = dir.join(format!("{name}.tif.part"));
        let written = {
            let mut out = File::create(&tmp).map_err(|e| DemError::Io {
                path: tmp.clone(),
                message: e.to_string(),
            })?;
            let mut reader = resp.into_body().into_reader();
            let mut buf = vec![0u8; 1 << 16];
            let mut written = 0u64;
            loop {
                let n = reader.read(&mut buf).map_err(|e| DemError::Download {
                    url: url.clone(),
                    message: format!("lecture du corps : {e}"),
                })?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(|e| DemError::Io {
                    path: tmp.clone(),
                    message: e.to_string(),
                })?;
                written += n as u64;
            }
            out.sync_all().map_err(|e| DemError::Io {
                path: tmp.clone(),
                message: e.to_string(),
            })?;
            written
        };
        if let Some(expected) = expected {
            if expected != written {
                let _ = std::fs::remove_file(&tmp);
                return Err(DemError::Download {
                    url,
                    message: format!("taille reçue {written} octets, Content-Length {expected}"),
                });
            }
        }
        // Valide le fichier avant de l'exposer au cache : un portail captif qui renvoie
        // une page HTML en 200 ne doit pas bloquer la zone jusqu'à intervention manuelle.
        let tile = match read_geotiff(&tmp) {
            Ok(t) => t,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(DemError::Decode {
                    path: tmp,
                    message: format!("téléchargement invalide : {e:#}"),
                });
            }
        };
        std::fs::rename(&tmp, &dest).map_err(|e| DemError::Io {
            path: dest.clone(),
            message: e.to_string(),
        })?;
        Ok(Some(tile))
    }

    /// Charge (en parallèle) toutes les tuiles couvrant une emprise et renvoie un instantané
    /// utilisable sans verrou pendant les calculs.
    pub fn tile_set(
        &self,
        south: f64,
        west: f64,
        north: f64,
        east: f64,
        max_tiles: usize,
    ) -> Result<TileSet, DemError> {
        self.tile_set_for_keys(keys_for_bbox(south, west, north, east), max_tiles)
    }

    /// Variante de `tile_set` pour un ensemble de clés déjà calculé (trajet, points isolés).
    pub fn tile_set_for_keys<I>(&self, keys: I, max_tiles: usize) -> Result<TileSet, DemError>
    where
        I: IntoIterator<Item = TileKey>,
    {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for k in keys {
            if seen.insert(k) {
                unique.push(k);
            }
        }
        if unique.len() > max_tiles {
            return Err(DemError::TooManyTiles {
                needed: unique.len(),
                max: max_tiles,
            });
        }
        use rayon::prelude::*;
        let loaded = self.io_pool.install(|| {
            unique
                .par_iter()
                .with_max_len(1)
                .map(|k| (*k, self.tile(*k)))
                .collect::<Vec<_>>()
        });
        let mut tiles = HashMap::with_capacity(loaded.len());
        for (k, r) in loaded {
            tiles.insert(k, r?);
        }
        Ok(TileSet { tiles })
    }
}

/// Vrai si l'hôte de `url` est exclu du proxy par NO_PROXY / no_proxy.
fn no_proxy_matches(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let list = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    list.split(',')
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .any(|p| !p.is_empty() && (p == "*" || host == p || host.ends_with(&format!(".{p}"))))
}

/// Nombre maximal de tuiles d'une emprise, sans les construire (garde-fou `prefetch`).
pub fn bbox_key_count(south: f64, west: f64, north: f64, east: f64) -> usize {
    let lat_a = south.floor().max(-90.0) as i32;
    let lat_b = north.floor().min(89.0) as i32;
    let lon_a = west.floor() as i32;
    let lon_b = east.floor() as i32;
    if lat_b < lat_a || lon_b < lon_a {
        return 0;
    }
    let n_lat = (lat_b as i64 - lat_a as i64 + 1) as usize;
    // 180° et −180° désignent la même tuile.
    let n_lon = ((lon_b as i64 - lon_a as i64 + 1).max(0) as usize).min(360);
    n_lat.saturating_mul(n_lon)
}

/// Tuiles utiles pour lire l'altitude dans un rayon d'environ 1 km autour d'un point,
/// interpolation aux bords de tuile comprise : une seule en général, quelques-unes près d'un
/// bord. Contrairement aux huit voisines systématiques, cela évite de télécharger des tuiles
/// qui ne servent pas.
pub fn keys_near(lat: f64, lon: f64) -> Vec<TileKey> {
    const MARGIN_DEG: f64 = 0.01;
    let coslat = lat.to_radians().cos().max(0.01);
    let dlon = (MARGIN_DEG / coslat).min(1.0);
    keys_for_bbox(lat - MARGIN_DEG, lon - dlon, lat + MARGIN_DEG, lon + dlon)
}

pub fn keys_for_bbox(south: f64, west: f64, north: f64, east: f64) -> Vec<TileKey> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    let lat_a = south.floor() as i32;
    let lat_b = north.floor() as i32;
    let lon_a = west.floor() as i32;
    let lon_b = east.floor() as i32;
    for lat in lat_a.max(-90)..=lat_b.min(89) {
        for lon in lon_a..=lon_b {
            let k = TileKey::containing(lat as f64 + 0.5, lon as f64 + 0.5);
            if seen.insert(k) {
                keys.push(k);
            }
        }
    }
    keys
}

/// Dernière tuile utilisée (`None` : absente), pour ne pas la rechercher à chaque point.
type LastTile<'a> = Option<(TileKey, Option<&'a Tile>)>;

/// Ensemble de tuiles figé pour un calcul.
pub struct TileSet {
    tiles: HashMap<TileKey, Option<Arc<Tile>>>,
}

impl TileSet {
    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Tuiles absentes (mer ou téléchargement désactivé), triées.
    pub fn missing_keys(&self) -> Vec<TileKey> {
        let mut keys: Vec<TileKey> = self
            .tiles
            .iter()
            .filter(|(_, t)| t.is_none())
            .map(|(k, _)| *k)
            .collect();
        keys.sort();
        keys
    }

    fn nearest_global(&self, lat: f64, lon: f64, dlat: f64) -> f64 {
        // Les centres de pixels sont sur `k/1200` : à une latitude entière (46,0 par
        // exemple), c'est la première ligne de la tuile du dessous (N45), pas N46.
        let key = TileKey::containing(lat - 0.5 * dlat, lon);
        match self.tiles.get(&key) {
            Some(Some(t)) => f64::from(t.nearest(lat, lon)),
            _ => 0.0,
        }
    }

    /// Altitude (m) par interpolation bilinéaire ; 0 m pour la mer ou hors emprise chargée.
    pub fn elevation(&self, lat: f64, lon: f64) -> f64 {
        self.elevation_near(lat, lon, &mut None)
    }

    /// Comme [`TileSet::elevation`], pour une suite de points voisins : `last` garde la
    /// dernière tuile utilisée et évite de la rechercher à chaque point.
    pub fn elevation_near<'a>(&'a self, lat: f64, lon: f64, last: &mut LastTile<'a>) -> f64 {
        let lon = normalize_lon(lon);
        let Some(t) = self.tile_near(TileKey::containing(lat, lon), last) else {
            return 0.0;
        };
        let fc = (lon - t.lon0) / t.dlon;
        let fr = (t.lat0 - lat) / t.dlat;
        let c0 = fc.floor();
        let r0 = fr.floor();
        let (wx, wy) = (fc - c0, fr - r0);
        let (c0, r0) = (c0 as i64, r0 as i64);
        let get = |r: i64, c: i64| -> f64 {
            if r >= 0 && c >= 0 && (r as usize) < t.height && (c as usize) < t.width {
                f64::from(t.px(r as usize, c as usize))
            } else {
                // Pixel dans une tuile voisine
                let la = t.lat0 - r as f64 * t.dlat;
                let lo = normalize_lon(t.lon0 + c as f64 * t.dlon);
                self.nearest_global(la, lo, t.dlat)
            }
        };
        let v00 = get(r0, c0);
        let v01 = get(r0, c0 + 1);
        let v10 = get(r0 + 1, c0);
        let v11 = get(r0 + 1, c0 + 1);
        let top = v00 * (1.0 - wx) + v01 * wx;
        let bot = v10 * (1.0 - wx) + v11 * wx;
        top * (1.0 - wy) + bot * wy
    }

    fn tile_near<'a>(&'a self, key: TileKey, last: &mut LastTile<'a>) -> Option<&'a Tile> {
        match *last {
            Some((k, t)) if k == key => t,
            _ => {
                let t = self.tiles.get(&key).and_then(|t| t.as_deref());
                *last = Some((key, t));
                t
            }
        }
    }

    /// Altitudes des points `lat + q·dlat, lon + q·dlon`, comme [`TileSet::elevation_near`] à
    /// l'arrondi `f32` près. Plus rapide : un segment qui tient dans une tuile n'est testé
    /// qu'une fois.
    pub fn elevation_line<'a>(
        &'a self,
        (lat, lon): (f64, f64),
        (dlat, dlon): (f64, f64),
        out: &mut [f64],
        last: &mut LastTile<'a>,
    ) {
        if let Some(t) = self.tile_near(TileKey::containing(lat, lon), last) {
            let (c0, r0) = ((lon - t.lon0) / t.dlon, (t.lat0 - lat) / t.dlat);
            let (dc, dr) = (dlon / t.dlon, -dlat / t.dlat);
            let at = |q: usize| (c0 + q as f64 * dc, r0 + q as f64 * dr);
            // Positions monotones : les deux bouts suffisent à garantir les points intermédiaires.
            let inside = |(c, r): (f64, f64)| {
                c >= 0.0 && r >= 0.0 && c < (t.width - 1) as f64 && r < (t.height - 1) as f64
            };
            if inside(at(0)) && inside(at(out.len().saturating_sub(1))) {
                for (q, o) in out.iter_mut().enumerate() {
                    let (c, r) = at(q);
                    let (ci, ri) = (c as i32, r as i32);
                    let (wx, wy) = ((c - f64::from(ci)) as f32, (r - f64::from(ri)) as f32);
                    let i = ri as usize * t.width + ci as usize;
                    let (a, b) = (&t.data[i..i + 2], &t.data[i + t.width..i + t.width + 2]);
                    let top = a[0] + (a[1] - a[0]) * wx;
                    let bot = b[0] + (b[1] - b[0]) * wx;
                    *o = f64::from(top + (bot - top) * wy);
                }
                return;
            }
        }
        for (q, o) in out.iter_mut().enumerate() {
            let q = q as f64;
            *o = self.elevation_near(lat + q * dlat, lon + q * dlon, last);
        }
    }
}

pub fn normalize_lon(lon: f64) -> f64 {
    if (-180.0..180.0).contains(&lon) {
        return lon;
    }
    let l = lon.rem_euclid(360.0);
    if l >= 180.0 {
        l - 360.0
    } else {
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_names() {
        assert_eq!(
            TileKey::containing(45.5, 5.2).name(),
            "Copernicus_DSM_COG_30_N45_00_E005_00_DEM"
        );
        assert_eq!(
            TileKey::containing(-0.5, -0.5).name(),
            "Copernicus_DSM_COG_30_S01_00_W001_00_DEM"
        );
        assert_eq!(
            TileKey::containing(48.85, 2.35).name(),
            "Copernicus_DSM_COG_30_N48_00_E002_00_DEM"
        );
        assert_eq!(
            TileKey::containing(-33.9, 151.2).name(),
            "Copernicus_DSM_COG_30_S34_00_E151_00_DEM"
        );
        assert!((-180..180).contains(&TileKey::containing(0.0, 1e300).lon));
        assert_eq!(TileKey::containing(0.0, 360.5).lon, 0);
    }

    #[test]
    fn bbox_keys() {
        let k = keys_for_bbox(45.2, 5.8, 46.1, 6.3);
        assert_eq!(k.len(), 4);
        assert_eq!(bbox_key_count(45.2, 5.8, 46.1, 6.3), 4);
    }

    #[test]
    fn keys_near_wraps_and_stays_local() {
        assert_eq!(keys_near(45.5, 5.5), vec![TileKey { lat: 45, lon: 5 }]);
        let k = keys_near(0.5, 179.999);
        assert!(k.contains(&TileKey { lat: 0, lon: 179 }));
        assert!(k.contains(&TileKey { lat: 0, lon: -180 }));
        let k = keys_near(0.5, -179.999);
        assert!(k.contains(&TileKey { lat: 0, lon: 179 }));
        assert!(keys_near(89.999, 0.0).iter().all(|k| k.lat <= 89));
        assert_eq!(TileKey::containing(0.0, -1e-20).lon, -1);
    }

    #[test]
    fn normalize_longitudes() {
        assert_eq!(normalize_lon(180.0), -180.0);
        assert_eq!(normalize_lon(-180.0), -180.0);
        assert_eq!(normalize_lon(181.0), -179.0);
        assert_eq!(normalize_lon(-181.0), 179.0);
        assert!(normalize_lon(1e300).is_finite());
    }
}
