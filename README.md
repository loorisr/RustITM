# itm-api

> **⚠️ 100% vibe coded by Claude Opus 5.5, for testing.**
> Every line of this project (code, tests, web UI, Docker and CI setup, this README) was written by Claude Opus 5.5, an AI model, as an experiment. No human wrote or reviewed it. Treat it as a test project, not as validated engineering software: verify the results before relying on them for real-world radio planning.
>
> What has been checked:
> - the ITM port reproduces the 5 official NTIA test cases, and the full test suite passes;
> - it runs on real Copernicus GLO-90 tiles (French Alps, 100 km coverage maps and point-to-point links);
> - its results were compared with [Signal-Server](https://github.com/loorisr/Signal-Server) on the same tiles. On a 100 km map at 145 MHz the median difference is −0.3 dB, but only about 65 % of pixels are within 3 dB. With the same NTIA ITM v1.3 in both tools, the gap comes from how each one reads the DEM (bilinear here, nearest pixel in Signal-Server), not from the model; see [How the terrain profile is built](#how-the-terrain-profile-is-built-interpolation);
> - the Docker image (amd64) was built and run locally: health check, web UI, point-to-point and coverage requests all work;
> - the web UI ran in a headless browser with no JavaScript errors.
>
> What has **not** been checked: results against field measurements.

A Rust HTTP API for radio propagation calculations, using the **ITM (Longley-Rice)** model and the **Copernicus GLO-90** digital elevation model (DEM).

- **ITM in pure Rust** (`crates/itm`): a faithful port of the NTIA v1.3 reference implementation, point-to-point mode. The 5 official NTIA test cases are reproduced to 0.01 dB; they cover line-of-sight, diffraction and troposcatter.
- **Copernicus GLO-90**: COG tiles are read in pure Rust, without GDAL. Tiles come from a local folder and/or are downloaded automatically from the public AWS bucket, with a disk cache and an in-memory LRU cache.
- **Coverage maps built from point-to-point radials**: ITM's statistical "area" mode is not used. Every pixel gets a real P2P calculation over the actual terrain, as in SPLAT!/Signal-Server. The output grid is **the native GLO-90 grid**: each coverage pixel is one DEM pixel. Output as PNG, GeoTIFF, JSON or raw float32.
- **Web UI embedded in the binary**, at `http://localhost:8080/`: site management, links with a terrain profile and Fresnel zone, and stackable coverage layers.
- **Static Docker image** (amd64), published to GHCR by GitHub Actions.

Note: the web UI, API error messages, log lines and code comments are in French.

![Web UI: 100 km VHF coverage (145 MHz, 30 m mast) around 45.5° N 6° E, received power from −120 to −40 dBm, on an OpenStreetMap background](docs/screenshot.jpg)

*Web UI: 100 km coverage of a 145 MHz transmitter (30 m mast, 52 dBm EIRP) in the French Alps, computed on the native GLO-90 grid (3081 × 2161 px, 4.5 M ITM calls). Map © OpenStreetMap contributors; DEM Copernicus GLO-90 © DLR / Airbus, ESA / EU.*

## Getting started

### Docker (recommended)

```bash
docker compose up -d                       # builds the image locally
# or use the published image:
ITM_IMAGE=ghcr.io/<owner>/itm-api:latest docker compose up -d
# UI: http://localhost:8080/
```

Without compose:

```bash
docker run -d -p 8080:8080 -v itm-dem:/data/dem-cache ghcr.io/<owner>/itm-api:latest
# with a read-only folder of local tiles:
docker run -d -p 8080:8080 -v /path/to/glo90:/dem:ro -e DEM_LOCAL_DIR=/dem ghcr.io/<owner>/itm-api:latest
```

The image is built `FROM scratch`. It contains only the static (musl) binary, which embeds the web UI and the TLS root certificates. It runs as user 10001 (non-root), and its `HEALTHCHECK` uses `itm-server healthcheck`. The tile cache lives in the `/data/dem-cache` volume. If you mount a host folder instead of a named volume, it must be writable by UID 10001 (`chown 10001 ./dem-cache`).

**Offline use.** First pre-download the tiles for a region:

```bash
docker compose run --rm itm-api prefetch --bbox 44,5,46.5,7.5          # south,west,north,east
docker compose run --rm itm-api prefetch --center 45.19,5.72 --radius-km 150
```

Then run the service with `DEM_DOWNLOAD=false`. The OpenStreetMap background map in the UI still needs internet access.

### Without Docker

```bash
cargo build --release
./target/release/itm-server              # same as `itm-server serve`; listens on 0.0.0.0:8080
./target/release/itm-server prefetch --bbox 44,5,46.5,7.5
./target/release/itm-server --help
```

### Configuration (CLI option or environment variable)

| Variable | Default | Purpose |
|---|---|---|
| `ITM_BIND` | `0.0.0.0:8080` | Listen address |
| `DEM_LOCAL_DIR` | — | Read-only tile folder (checked first) |
| `DEM_CACHE_DIR` | `./dem-cache` | Cache for downloaded tiles |
| `DEM_DOWNLOAD` | `true` | Download missing tiles automatically |
| `DEM_BASE_URL` | `https://copernicus-dem-90m.s3.amazonaws.com` | Tile source |
| `DEM_MEM_TILES` | `64` | Tiles kept in memory (~5.8 MB each) |
| `DEM_IO_THREADS` | `4` | Threads dedicated to DEM I/O (downloads/decodes) |
| `MAX_P2P_KM` | `1000` | Max point-to-point distance |
| `MAX_RADIUS_KM` | `150` | Max coverage radius |
| `MAX_GRID_SIDE` | `6001` | Max grid side (pixels) |
| `MAX_TILES` | `64` | Max tiles actually loaded per request |
| `MAX_RADIALS` | `7200` | Max radials per coverage (raise it for cleaner edges at large radii) |
| `MAX_ELEVATION_POINTS` | `10000` | Max points per `POST /v1/elevation` |
| `PROFILE_STEP_M` | `92.66` (3″) | Point-to-point profile step |
| `COVERAGE_CONCURRENCY` | `2` | Simultaneous coverage jobs (beyond that: HTTP 503) |
| `BLOCKING_CONCURRENCY` | `32` | Simultaneous blocking p2p/elevation jobs |
| `REQUEST_TIMEOUT_S` | `600` | HTTP request timeout, coverage computation included (beyond that: HTTP 503, and the job is cancelled) |
| `RUST_LOG` | `info` | Log level |

Local tiles are looked up as both `DIR/<name>.tif` and `DIR/<name>/<name>.tif` (the AWS bucket layout), using the official name, e.g. `Copernicus_DSM_COG_30_N45_00_E005_00_DEM`. A tile that doesn't exist in the Copernicus dataset (open ocean) is treated as 0 m. This is remembered with a `.missing` file in the cache, so the tile isn't requested again; only a 404 (or a 403 explicitly carrying S3's `NoSuchKey`) creates it, never a generic proxy/WAF 403. `HTTPS_PROXY` and `NO_PROXY` are honoured.

To pre-fill a local folder with the AWS CLI: `aws s3 sync --no-sign-request s3://copernicus-dem-90m/ ./glo90 --exclude "*" --include "*N4[4-6]*E00[4-7]*"`.

## API

### Common ITM parameters

| Field | Default | |
|---|---|---|
| `frequency_mhz` | *required* | 20–20,000 MHz (warning outside 40–10,000) |
| `polarization` | `vertical` | `horizontal` / `vertical` |
| `climate` | `continental_temperate` | name or code 1–7: `equatorial`, `continental_subtropical`, `maritime_subtropical`, `desert`, `continental_temperate`, `maritime_temperate_over_land`, `maritime_temperate_over_sea` |
| `n0` | `301` | Surface refractivity (250–400 N-units) |
| `epsilon` | `15` | Ground relative permittivity |
| `sigma` | `0.005` | Ground conductivity (S/m) |
| `mdvar` | `12` | Mode of variability: 0 single message, 1 accidental, 2 mobile, 3 broadcast; +10 removes location variability, +20 removes situation variability |
| `time`, `location`, `situation` | `50` | Percentages (strictly between 0 and 100) |
| `clutter_height_m` | `0` | Uniform ground clutter height (0–100 m) added to the terrain between the antennas; see [Things to know](#things-to-know) |
| `eirp_dbm` | — | EIRP, needed for received power and field strength |
| `rx_gain_dbi` | `0` | Receive antenna gain |
| `tx_antenna` | — | Directional transmit antenna, see below. Absent = omnidirectional |

`tx_antenna` is an object, e.g. `{"azimuth_deg": 120, "h_beamwidth_deg": 65, "downtilt_deg": 3}`:

| Field | Default | |
|---|---|---|
| `azimuth_deg` | *required* | Main-lobe bearing, degrees from north (0–360); no effect with `omni` |
| `pattern` | `directional` | `directional` (one lobe), `bidirectional` (two opposite lobes, e.g. a horizontal dipole) or `omni` (all azimuths, only the vertical beamwidth counts, e.g. a vertical) |
| `h_beamwidth_deg`, `v_beamwidth_deg` | `65` | −3 dB beamwidths (1–180°) |
| `front_back_db` | `30` | Front-to-back ratio, i.e. maximum attenuation in any direction (0–60 dB) |
| `downtilt_deg` | `0` | Tilt, positive downwards (−90 to 90°) |

The pattern is the 3GPP TR 38.901 formula, `min(12·(Δaz/h)² + 12·(Δel/v)², front_back)`, with each term capped at `front_back_db`. `eirp_dbm` is then the EIRP on the main axis. The attenuation is applied to received power and field strength, never to `path_loss`. The elevation angle is the path's real departure angle: towards the receiver in line of sight, otherwise towards the obstacle on the horizon.

### `POST /v1/p2p`: point-to-point link

```bash
curl -X POST localhost:8080/v1/p2p -H 'content-type: application/json' -d '{
  "tx": {"lat": 45.05, "lon": 5.50, "height_m": 30},
  "rx": {"lat": 45.35, "lon": 6.10, "height_m": 2},
  "frequency_mhz": 446, "eirp_dbm": 37, "include_profile": false
}'
```

The response contains `path_loss_db` (basic transmission loss), `free_space_loss_db`, `excess_loss_db`, `rx_power_dbm`, `field_strength_dbuvm`, `distance_km`, `bearing_deg`, `departure_angle_deg`, `tx_antenna_attenuation_db` (with `tx_antenna` only) and `tx_ground_m` / `rx_ground_m`, plus `missing_tiles` (DEM tiles read as 0 m, if any), and:

- `mode`: the region of ITM's reference curve (`line_of_sight`, `diffraction`, `troposcatter`), exactly as in the NTIA reference;
- `path_geometry`: the actual path geometry over the terrain (`line_of_sight`, `single_horizon`, `double_horizon`). The two can differ: ITM can stay in its "LOS" region on an obstructed path;
- `warnings`: NTIA warning flags and descriptions;
- `intermediate`: Δh, effective heights, horizons, Ns;
- `profile`, optional: `step_m`, `elevations_m` (DEM) and `obstacles_m` (the profile used by ITM, clutter included).

Out-of-range input returns HTTP 422 with the NTIA error code (`itm_code`).

### `POST /v1/coverage`: coverage map

```bash
curl -X POST localhost:8080/v1/coverage -H 'content-type: application/json' -o cov.png -D - -d '{
  "tx": {"lat": 45.12, "lon": 5.62, "height_m": 30},
  "rx_height_m": 2, "radius_km": 30,
  "frequency_mhz": 446, "eirp_dbm": 37,
  "output": "rx_power", "format": "png"
}'
```

| Field | Default | |
|---|---|---|
| `radius_km` | *required* | ≤ `MAX_RADIUS_KM` |
| `downsample` | `1` | 1 = native GLO-90 grid; 2, 4… (max 8) = one GLO-90 pixel out of N, for a quick preview |
| `interp` | `nearest` | `nearest` = one ITM call per pixel, at the nearest (radial, step) point (fastest); `bilinear` = ITM at every step of every radial, then bilinear interpolation (smoother, ~1.7× more ITM calls) |
| `fast` | off | ITM fast mode, approximate (like Signal-Server's `-fast N`): `false`/`0` = exact; `1` = Δh still computed at every point (within 0.01 dB of exact, except on ITM's own discontinuities; ~4× faster); `N` ≥ 2 = Δh recomputed every N steps and interpolated in between, also between neighbouring radials; `true` = `20` (~20× faster; 99.9 % of pixels within 3 dB on most test maps, 98.5 % on the worst one: flat country at 868 MHz with clutter). See [docs/FAST_MODE.md](docs/FAST_MODE.md) |
| `rx_height_m` | `2` | |
| `output` | `path_loss` | `path_loss` (dB), `rx_power` (dBm), `field_strength` (dBµV/m). The last two need `eirp_dbm` |
| `format` | `png` | `png` (8-bit palette, transparent below `color_weak`), `geotiff` (float32, EPSG:4326, nodata −9999), `json` (limited to 1,000,000 pixels), `f32` (raw little-endian float32, rows north to south, NaN = no data; dimensions in the `x-width`/`x-height` headers), `i16` (same layout, little-endian int16 in hundredths of the unit, −32768 = no data; half the size of `f32`, values beyond ±327.67 are clamped) |
| `color_weak`, `color_strong` | depends on `output` | PNG palette bounds |
| `png_alpha` | `200` | PNG opacity |

`f32` and `i16` are never gzipped: compressing them on the fly took longer than computing the map. Response headers give `x-bounds` (`west,south,east,north`, ready for a Leaflet `L.imageOverlay`), `x-unit` and `x-coverage-stats` (radials, ITM calls, duration, and `missing_tiles` when the DEM lacked some of them). If the client disconnects, the blocking coverage job notices at the next radial and stops; its concurrency slot is only released when the job (including PNG/GeoTIFF encoding) has really finished.

**Grid.** The output grid is the GLO-90 grid: 3″ in latitude (≈ 93 m). In longitude the step is 3″ below 50° latitude, then 4.5″, 6″, 9″, 15″ and 30″ towards the poles, matching the Copernicus tiles. Coverage pixel centres coincide with DEM pixel centres (checked with GDAL). The radial step is 3″ (≈ 93 m).

**Method.** There are about 2πR / (smallest pixel side) radials, capped at `MAX_RADIALS` (default 7200). At 150 km on the native grid the ideal count is about 14,400, so the default cap doubles the angular spacing at the outer edge; raise `MAX_RADIALS` if that matters for `interp: nearest`. Each radial's terrain profile is extracted once, then ITM P2P is called with the sub-profile `[0..k]` for step `k`.

- `interp: "nearest"` (default): each pixel takes the value of the nearest (radial, step) point, and ITM is only called at the points that at least one pixel uses. That is at most one ITM call per pixel, as in Signal-Server, where each pixel belongs to a single ray. Near the transmitter many radials cross the same pixel, so this skips most of the calls there.
- `interp: "bilinear"`: ITM is called at every step of every radial, and the polar result is resampled onto the lat/lon grid by bilinear interpolation in (azimuth, distance).

Compared with a direct `/v1/p2p` call to the pixel centre (400 random pixels, Alps, 100 km, 145 MHz), the mean absolute difference is 1.0 dB with `nearest` and 0.8 dB with `bilinear`; about 92–94 % of pixels are within 3 dB. The differences come from the profile: the coverage uses a radial that passes within half a pixel of the centre, not the exact path to it, and ITM is sensitive to that near shadow edges.

**Measured performance** (20 threads, real GLO-90 tiles): at 45.5° N on the native grid, a 100 km radius gives a 3081 × 2161 px grid (5.2 M pixels in the disk). `nearest` makes 4.5 M ITM calls in 0.75 s; `bilinear` makes 7.8 M in 1.07 s (Intel Core Ultra 7 265K, 8 P + 12 E cores). On one thread: 12.2 s and 17.8 s, about 2.3–2.7 µs per ITM call. Along each radial, the terrain irregularity Δh is computed with a hint carried from one distance to the next (the 10 % / 90 % quantiles move little between neighbouring points); results are bit-identical to the reference algorithm. The work is parallelised per radial with rayon, so time scales roughly with the number of cores.

With `fast: true` (N = 20) the same `nearest` map took 0.08 s on 20 threads and 0.71 s on one thread; the calculation has since become about 1.5× faster (24× faster than exact, measured on another machine), with 99.94 % of pixels within 3 dB of the exact result. This mode uses AVX2 when the CPU has it. See [docs/FAST_MODE.md](docs/FAST_MODE.md), including an older [comparison with Signal-Server](docs/FAST_MODE.md#comparison-with-signal-server). Further speed-up ideas, with measurements: [docs/IDEES_PERF.md](docs/IDEES_PERF.md) (in French).

### Elevation

- `GET /v1/elevation?lat=45.2&lon=5.75`
- `POST /v1/elevation` with `{"points":[{"lat":..,"lon":..}, ...]}` (up to `MAX_ELEVATION_POINTS`, default 10,000).

Both responses list `missing_tiles` when the DEM lacked some tiles.

### Other

`GET /health`, `GET /v1` (index), `GET /v1/info` (version, limits, grid).

## Web UI

The UI is served at `/`. It is plain JavaScript with no build step, and Leaflet 1.9.4 is embedded in the binary (BSD-2 licence, `web/vendor/leaflet/LICENSE`).

- **Sites**: add by clicking on the map, move by drag-and-drop. Each site has a name, height, power, colour and optional antenna, whose beam is drawn on the map. The antenna is picked from a list (dipole, verticals, HB9CV, 3 to 15-element Yagis, log-periodic, patch, sector panels, dish) or customised. The models use typical free-space beamwidths, not manufacturer data; dipole, HB9CV, Yagi and log-periodic shapes follow the chosen polarization. The UI sends EIRP = power + antenna gain (typical value, editable; 0 dBi without an antenna), so cable losses must be deducted from the power. With the API, `eirp_dbm` must already include the gain. Sites are saved in the browser, with JSON import/export.
- **Link**: a transmitter to a point on the map or to another site; shortcut: <kbd>Shift</kbd> + click. Results show received power, field strength, losses, path geometry, ITM mode and warnings. A **terrain profile** shows the curved earth (k = 4/3), the line of sight, the first Fresnel zone, and obstacles that intrude into 60% of F1. Hovering over the profile moves a cursor along the path on the map.
- **Coverage**: native grid or ×2/×4 preview, fast (default), quasi-exact or exact ITM, with a cost estimate before you run it. Layers can be stacked. Each layer has its own opacity and colour range (changed without recalculating, since colouring happens in the browser), and exports to GeoTIFF or PNG.
- **Radio**: band presets (PMR446, LoRa, marine VHF, GSM, Wi-Fi…), ground types, climate and advanced ITM parameters.
- The status bar shows the cursor position, DEM elevation and the value of the coverage layer under the cursor.

The UI fetches coverage in the `i16` format and reprojects it row by row to Web Mercator in the browser, so it lines up exactly under Leaflet. The PNG export button writes a separate EPSG:4326 image (rows linear in latitude) plus a `.pgw` world file; GeoTIFF files are also EPSG:4326.

## Publishing

- `.github/workflows/release.yml`: builds a `linux/amd64` image and pushes it to `ghcr.io/<owner>/<repo>`. Pushes to `main` and tags `vX.Y.Z` both update `latest`; tags also produce `X.Y.Z` and `X.Y`.

To publish: push the repository to GitHub, then `git tag v0.2.0 && git push --tags`. The GHCR package is private by default; make it public in its *Package settings* if needed.

## How the terrain profile is built (interpolation)

- **Elevation of a point** (`/v1/elevation`, profiles): **bilinear interpolation** between the 4 nearest GLO-90 pixel centres, also across tile edges. The error is a few metres on steep slopes (see `crates/server/tests/dem.rs`).
- **Point-to-point profile** (`/v1/p2p`): samples along the great circle (sphere, R = 6371 km) at a constant step `d / n` with `n = ceil(d / PROFILE_STEP_M)`, so at most 92.66 m (3″), whatever the bearing. Both ends are exactly the TX and RX points.
- **Coverage map** (`/v1/coverage`): one radial profile per azimuth, at a 92.66 m step from the TX, interpolated as above. With `interp: "nearest"` (default), each pixel takes the ITM result at the nearest (radial, step) point, which is less than half a step from the pixel centre in distance and less than half the radial spacing across. With `interp: "bilinear"`, the losses (not the elevations) of the 4 surrounding (radial, step) points are interpolated.

Signal-Server reads the same DEM differently: **nearest pixel**, no interpolation, and one sample per pixel crossed, so a step of about 65 to 93 m depending on the bearing. On 40 random links in the Alps (145 MHz, the same NTIA ITM v1.3 in both tools: Signal-Server `-pm 13`), the ground elevation at the same RX point differs by about 14 m on average and up to about 55 m, and the path loss differs by 2.8 dB on average (72 % within 3 dB, up to about 13 dB on paths with two horizons). On a 100 km coverage map the median difference is −0.3 dB, but only about 65 % of pixels are within 3 dB. Neither is more correct: ITM is very sensitive to a few metres at the top of an obstacle, and these are two ways of reading a 90 m DEM.

## Things to know

- **GLO-90 is a surface model (DSM)**: it includes buildings and tree canopy. In towns or forests, a receive antenna "on the ground" is actually sitting on the rooftops or treetops. Antenna heights are relative to that surface.
- **Clutter** (`clutter_height_m`) is one height for the whole map, not land-cover data. It raises every profile point except the foot of both antennas and water (seas and lakes, which Copernicus flattens: neighbouring points within 1 mm); antenna heights stay relative to the DEM. Links with clutter always use the 3″ (93 m) step of the coverage grid and ignore `profile_step_m` and `PROFILE_STEP_M`: the clear space around an antenna is one step, so the loss would otherwise depend on the step. Because GLO-90 already includes part of the buildings and trees, a full canopy height counts them twice: use it for what the DEM misses. An antenna lower than the clutter is strongly obstructed. Keep the clutter less than about 18 m above the lower antenna: beyond that the horizon angle exceeds ITM's 200 mrad limit at the 93 m step (the margin grows with `downsample`), and the map shows artefacts (rings, absurd losses). The web UI warns about it.
- **Directional antennas** use an idealised pattern (one lobe, two opposite lobes or omnidirectional in azimuth): no side lobes or nulls, and no manufacturer files. Only the transmitter can be directional; for a multi-sector site, create one site per sector. In coverage maps, the first 2 steps (about 185 m) use the departure angle of step 2.
- Elevations are relative to the EGM2008 geoid, which suits ITM.
- The output grid follows the transmitter's latitude band. A coverage area that crosses 50°, 60°… latitude keeps the longitude step of the transmitter's band.
- ITM's validity range: 20 MHz–20 GHz, 1–2000 km, antennas from 0.5 to 3000 m. Below 1 km ITM raises a warning and results are unreliable. In coverage maps, the first 2 steps reuse the value of the 3rd.
- Geometry is spherical (great circle, R = 6371 km), and latitude is limited to ±85°.

## Tests

```bash
cargo test                                   # NTIA cases, geometry, DEM, simulated HTTP download
# read real GDAL COGs (Deflate + floating-point predictor, tiled like Copernicus):
pip install rasterio && python3 scripts/make_tiles.py /tmp/tiles
ITM_TEST_TILES=/tmp/tiles cargo test
cargo run --release -p itm --example bench   # cost of one ITM call
# response times of running itm-api and splat-API servers (100 km map, fast mode):
python3 scripts/bench_http.py http://localhost:8080 http://localhost:8000
```

## Licences

- The code in this repository is licensed under the **GNU Affero General Public License v3.0** (AGPL-3.0, see [LICENSE](LICENSE)). If you run a modified version as a network service, you must offer its source code to its users.
- `crates/itm` is derived from the NTIA/ITS ITM software (https://github.com/NTIA/itm), a work of the US government that is not subject to copyright in the United States. The C++ → Rust port was done in 2026.
- Copernicus DEM GLO-90 data is free to reuse. Its licence requires crediting the source (DLR / Airbus / the EU and ESA Copernicus programme) in derived products.
