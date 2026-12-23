# ITM fast mode (`fast`)

The `/v1/coverage` request accepts a `fast` field, modelled on Signal-Server's `-fast N`
option. It only affects coverage maps; `/v1/p2p` always runs the exact reference model.

| `fast` | Mode | Result |
|---|---|---|
| absent, `false`, `0` | exact (default) | NTIA ITM v1.3 reference at every point |
| `1` | quasi-exact | fast horizons and prefix sums; Δh still computed at every point |
| `N` ≥ 2 | fast | as above, and Δh recomputed every N steps, interpolated in between; from `N` = 5, also shared between neighbouring radials |
| `true` | fast | `N = 20` (Signal-Server's default is 50) |

The code is in `crates/itm/src/fast.rs` (`itm::FastRadial`), `walk.rs` (terrain analysis for
`N` ≥ 2), `delta_h.rs` (Δh) and `batch.rs` (loss).

## What changes

The coverage calls ITM for every step `k` of a radial, on the sub-profile `[0..=k]`. Without
`fast`, each call is O(k): horizon search, mean path height, Δh and the linear fits all scan
the profile. In fast mode, one `FastRadial` per radial keeps what can be reused from one
distance to the next:

1. **Horizons from the previous one.** Seen from either terminal, the horizon is the point of tangency
   with the upper convex hull of the points `(xᵢ, zᵢ − xᵢ²/2a)`, where `a` is the effective
   earth radius. The hull is built incrementally along the radial (amortised O(1) per point),
   and each query climbs along it from the previous horizon, which rarely moves far. `a`
   depends on the mean height of each sub-profile, so the hull is built for a reference `a`
   and rebuilt when the curvature drifts by more than 0.1 %. The climb itself uses the
   sub-profile's own `a` and the reference formula.

   For `N` ≥ 2 (`walk.rs`) this is simpler still. The transmitter's horizon is a running
   maximum of the slope. The receiver's horizon point is read off the end of a hull that may
   be 2 % off in curvature, then its angle is computed with the true one. `a` and Ns are only
   recomputed when the mean height moves by 20 m.
2. **Horizon distances to the bit** (`N = 1`)**.** The reference accumulates distances in floating point
   (`d_tx += xi`, `d_rx -= xi`), and the bounds of the linear fits that follow fall exactly on
   multiples of the step. A distance that is off by 1 ulp can move a fit bound by one point
   and change the loss by 0.5 dB. The TX distances come from a per-radial table. The RX
   distance replays the recurrence `x -= xi` in O(number of binades): within a binade the
   recurrence is an exact arithmetic progression. For `N` ≥ 2 distances and fit bounds are
   plain step counts: a bound can be one point off from the reference, a precision already
   lost in the Δh interpolation.
3. **Prefix sums** for the mean path height and the linear fits: O(1) instead of O(n).
4. **Δh every N steps** (N ≥ 2): Δh is exact on the first N steps of each radial, then
   computed only at the anchors `N, 2N, 3N…` and interpolated linearly in between. The last
   anchor is the end of the radial. At an anchor, the horizons only serve to leave out the
   surroundings of the antennas (at most 15 antenna heights or 10 % of the horizon distance):
   the transmitter's is tracked from one anchor to the next, and the receiver's is replaced by
   the path length.

   **Anchors shared between radials** (N ≥ 5): Δh changes much less from one radial to the next
   than between two anchors. A first pass computes the anchors on one radial out of `2N/5`
   (at most 8), and the others interpolate them in azimuth.

   **Vectorised Δh** (all fast modes, `delta_h.rs`): the profile resampled at 35 to 245 points,
   the linear fit and the 10 % and 90 % quantiles are computed in `f32`, 8 points at a time with
   AVX2. Each quantile is searched for in a narrow band around the previous one, and the band is
   moved when it misses. The quantiles are the reference's, to within the `f32` rounding of the
   elevations and positions: less than 2 cm on Δh. The exact mode and `/v1/p2p` keep the `f64`
   code, identical to the reference to the bit.

5. **Longley-Rice and variability in batches** (`crates/itm/src/batch.rs`): the same
   formulas in branch-free `f32`, on up to 64 points at a time, which the compiler vectorises
   (8 points at once with AVX2). For `N` ≥ 2 the divisions, roots and exponentials of the
   terrain analysis are done here too, and points with and without a blocked line of sight go
   to separate batches, so that each formula only runs where it is needed. Troposcatter is
   skipped when a lower bound already shows that diffraction wins, and the variability curves
   when all three quantiles are 50 % (they are zero). AVX2 is detected at run time; other
   x86-64 CPUs run the same code without it and get the same result to the bit, only slower.
   Against the `f64` reference, on 2.2 M points with random parameters (20 MHz–20 GHz, all
   climates and variability modes), the largest difference is 0.004 dB, Δh included. ITM itself
   is discontinuous in places: there, a rounding error can land on the other side of a jump (2
   points out of 7.8 M on the Beauce map, 0.6 dB at worst, where the reference jumps just as much
   when the antenna is raised by 10 µm). The exact mode and `/v1/p2p` keep the `f64` reference
   code.
6. **Approximate geometry** (N ≥ 2, `geo.rs` and `coverage.rs`): positions along a radial are
   exact every 16 points and interpolated in between (less than 1 m off). Each of these
   16-point segments is read from the DEM in one direct loop when it lies inside one tile. The
   radial and step of each pixel come from vectorised approximations (1e-6 rad).

## Measurements

### Current version

Same map as in the next section. Measured on 4 virtual cores of a server Xeon: **keep the
ratios, not the milliseconds**. The mode has not been timed on a real N100 since these changes.

| Mode | 4 threads | Speed-up | Mean error | ≤1 dB | ≤3 dB | >6 dB | Max | Contour |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Exact | 7.79 s | 1.0× | 0 | 100 % | 100 % | 0 % | 0 | 0 % |
| `fast 1` | 1.86 s | 4.2× | 0.000 dB | 100 % | 100 % | 0 % | 0.0 dB | 0.000 % |
| `fast 5` | 0.44 s | 17.8× | 0.074 dB | 99.644 % | 99.970 % | 0.0098 % | 26.1 dB | 0.106 % |
| `fast 10` | 0.31 s | 25.1× | 0.092 dB | 99.536 % | 99.968 % | 0.0099 % | 26.1 dB | 0.120 % |
| **`fast 20`** | 0.28 s | **27.9×** | 0.121 dB | 99.190 % | **99.944 %** | 0.0116 % | 26.1 dB | 0.154 % |
| `fast 50` | 0.28 s | 27.6× | 0.173 dB | 97.807 % | 99.700 % | 0.0373 % | 26.2 dB | 0.239 % |
| `fast 100` | 0.29 s | 27.1× | 0.247 dB | 95.646 % | 99.303 % | 0.1393 % | 24.3 dB | 0.365 % |

Vectorising Δh changed the times and nothing else: `fast 1` became 2 to 2.4 times faster, `fast 5`
1.7 times, and `fast 20` takes 6 to 8 % less.

`fast 20` before and after `walk.rs` and the split batches, on the same machine (median,
computation only, Δh not yet vectorised):

| Map | Time before | Time now | Mean error | ≤3 dB | >6 dB |
|---|---:|---:|---:|---:|---:|
| Alps, 145 MHz, 100 km | 473 ms | 312 ms | 0.114 → 0.121 dB | 99.955 → 99.944 % | 0.0056 → 0.0116 % |
| Beauce (flat), 145 MHz, 100 km | 446 ms | 297 ms | 0.150 → 0.151 dB | 99.951 → 99.949 % | 0.0049 → 0.0052 % |
| Toulouse, 145 MHz, 100 km | 434 ms | 292 ms | 0.150 → 0.152 dB | 99.964 → 99.958 % | 0.0029 → 0.0045 % |
| Alps, bilinear, 60 km | 326 ms | 239 ms | 0.117 → 0.127 dB | 99.923 → 99.921 % | 0.0059 → 0.0061 % |
| Alps, 868 MHz, 15 m clutter, 60 km | 188 ms | 134 ms | 0.070 dB | 99.930 → 99.929 % | 0.0388 → 0.0396 % |
| Beauce, 868 MHz, 15 m clutter, 60 km | 194 ms | 132 ms | 0.603 dB | 98.502 % | 0.0675 % |
| Alps, 2.4 GHz, 40 km | 85 ms | 60 ms | 0.076 → 0.080 dB | 99.911 → 99.910 % | 0.0329 → 0.0332 % |

The weak spot is flat country at 868 MHz with clutter: only 79 % of pixels are within 1 dB there,
before and after. It comes from interpolating Δh, not from the terrain analysis. A smaller `N`
helps, and costs little now that Δh is vectorised:

| Map | `fast 20`: time, ≤3 dB | `fast 10`: time, ≤3 dB | `fast 1`: time |
|---|---:|---:|---:|
| Beauce, 868 MHz, 15 m clutter | 130 ms, 98.50 % | 143 ms, 99.54 % | 0.76 s |
| Beauce, 145 MHz | 293 ms, 99.949 % | 315 ms, 99.961 % | 1.86 s |
| Alps, 145 MHz | 293 ms, 99.944 % | 327 ms, 99.968 % | 1.92 s |
| Alps, 2.4 GHz | 59 ms, 99.910 % | 65 ms, 99.979 % | 0.33 s |

The whole HTTP request, with the statically linked binary of the Docker image (Alps, 100 km,
`fast 20`, Δh not yet vectorised):

| Format, `accept-encoding: gzip` | Before | Now | Size before | Size now |
|---|---:|---:|---:|---:|
| `f32` | 1.80 s | 0.35 s | 15.9 MB | 26.6 MB |
| `i16` (used by the web UI) | – | 0.34 s | – | 13.3 MB |
| `png` | 0.72 s | 0.32 s | 3.2 MB | 0.85 MB |
| `geotiff` | 0.73 s | 0.36 s | 13.9 MB | 13.9 MB |

Raw maps used to be gzipped for browsers, on one thread: 1.1 s, more than the computation. They
no longer are. The rest of the gain in the Docker image comes from the memory allocator: musl's
takes a global lock, so the image now uses mimalloc.

### Previous version

These figures predate `walk.rs` and the split batches.

Copernicus GLO-90, transmitter at 45.5° N 6.0° E (French Alps), 30 m mast, receiver 2 m,
145 MHz, radius 100 km, `interp: nearest`: 3081 × 2161 px, 7200 radials, 4.47 M ITM calls.
Reference: the exact mode. Times: best of 3, Intel Core Ultra 7 265K (20 threads), tiles
already loaded. "Contour": pixels that change side of the −120 dBm threshold at 52 dBm EIRP.

| Mode | 20 threads | 1 thread | Speed-up (1 thread) | Mean error | ≤1 dB | ≤3 dB | >6 dB | Max | Contour |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Exact | 0.73 s | 11.56 s | 1.0× | 0 | 100 % | 100 % | 0 % | 0 | 0 % |
| `fast 1` | 0.45 s | 6.76 s | 1.7× | 0.000 dB | 100 % | 100 % | 0 % | 0.0 dB | 0 % |
| `fast 5` | 0.13 s | | | 0.067 dB | 99.707 % | 99.983 % | 0.0036 % | 22.6 dB | 0.082 % |
| `fast 10` | 0.09 s | 0.86 s | 13.4× | 0.084 dB | 99.604 % | 99.980 % | 0.0037 % | 22.5 dB | 0.096 % |
| **`fast 20`** | 0.08 s | 0.71 s | **16.2×** | 0.114 dB | 99.264 % | **99.955 %** | 0.0056 % | 22.5 dB | 0.131 % |
| `fast 50` | 0.08 s | 0.68 s | 17.0× | 0.167 dB | 97.884 % | 99.715 % | 0.0314 % | 22.7 dB | 0.217 % |
| `fast 100` | 0.08 s | | | 0.241 dB | 95.714 % | 99.322 % | 0.1309 % | 22.6 dB | 0.345 % |

(One thread, exact and `fast 1`: measured just before the anchors were shared, which does not
change these two modes.)

The largest errors are isolated pixels, and can be worse elsewhere: 50 dB with 15 m of clutter
at 868 MHz, 35 dB at 2.4 GHz. No single simplification explains them. Making steps 1, 2 and 6
as precise as in `fast 1` (Δh still interpolated) only brings these two maxima down to 37 and
32 dB; `fast 1` does not have them.

On 4 E-cores of the same CPU, `fast 20` takes 0.30 s, where the previous default (`fast 50`
without shared anchors) took 0.42 s. In flat country (48.2° N 1.7° E, same settings): 0.29 s
instead of 0.43 s, 99.951 % of pixels within 3 dB instead of 99.906 %.

Docker image limited to 4 E-cores (transmitter in Chambéry, `fast 50`, `f32`, HTTP request):
1.67 s before the batch computation, 0.84 s with it.

The Docker figures predate the simplifications for `N` ≥ 2.

`interp: bilinear` on the same map: exact 1.03 s, `fast 1` 0.62 s, `fast 20` 0.09 s (99.97 %
within 3 dB), `fast 50` 0.09 s (99.73 %).

Older measurement, before the batch computation (step 5), on a flatter site (45.9° N 4.7° E,
50 km, `nearest`): `fast 20` was 1.96× faster than exact,
with 99.95 % of pixels within 3 dB.

Reading:

- `fast 1` gives the same map as the exact mode here, to within 0.0001 dB (0.0002 dB at most on
  4 other maps, 40 km, 22 MHz to 5.8 GHz; 0.008 dB with `interp: bilinear`): the difference is the `f32` rounding of step 5.
- Beyond N = 20 there is almost nothing left to gain: sharing the anchors between radials makes
  Δh cheap, and the rest (horizons, batch computation, terrain profiles) does not depend on N.
- **Default `N = 20`** for `fast: true`. Signal-Server uses 50, but here N = 20 costs about 3 %
  more time and leaves 6× fewer pixels off by more than 6 dB.
- For the same N, sharing the anchors raises the mean error slightly (0.101 to 0.114 dB for
  `fast 20`). It hardly changes the share of pixels within 3 dB. The coarser the grid, the
  further apart the radials: with `downsample: 4` the mean error goes from 0.23 to 0.28 dB.

Signal-Server also vectorises the loss computation (`lrprop`) over batches of 8 pixels
(AVX2 + libmvec).

## Comparison with Signal-Server

[Signal-Server](https://github.com/loorisr/Signal-Server) (commit `06e2d44`) against
itm-api (commit `f4b4225`), on the same GLO-90 tiles and the same machine (Intel Core Ultra 7
265K, 8 P + 12 E cores). The transmitter is at 46.0° N 6.0° E (Alps, Mont Blanc, Lake Geneva):
the tiles cover the whole 100 km disc, so no part of it is treated as sea. 145 MHz, 30 m mast,
receiver 2 m, radius 100 km. Best of 5 runs (Signal-Server) or 3 requests (itm-api).

**These figures predate the batch computation, the simplifications for `N` ≥ 2 and the shared
anchors**, which together make itm-api's `fast: 50` several times faster; they have not been
measured again.

Signal-Server's `-fast` only works with its own ITM (`-pm 1`). Its NTIA ITM v1.3 (`-pm 13`),
the model itm-api uses, has no fast mode.

| Tool, mode | ITM | 20 threads | 1 thread |
|---|---|---:|---:|
| Signal-Server `-pm 1` | Signal-Server's ITM | 0.69 s | 9.39 s |
| Signal-Server `-pm 1 -fast 50` | Signal-Server's ITM | **0.26 s** | **2.36 s** |
| Signal-Server `-pm 13` | NTIA v1.3 | 1.32 s | 21.23 s |
| itm-api, exact | NTIA v1.3 | 0.79 s | 12.40 s |
| itm-api, `fast: 50` | NTIA v1.3 | 0.33 s | 4.38 s |

- Signal-Server: wall time of the whole process (`-dbm -rt -120`, DEM read from `-demcache`,
  image written), `-number_threads 20` or `1`.
- itm-api: time of the HTTP request (`curl`), `format: f32`, `interp: nearest`, with
  `RAYON_NUM_THREADS=20` or `1`. Tiles are local. Once they are in memory, a request takes
  0.02–0.05 s less than the first one. The computation alone (`examples/fast_compare.rs`)
  takes 0.75 s / 12.34 s exact and 0.29 s / 4.33 s with `fast 50`. `format: png` adds about
  0.3 s.
- Both compute a similar amount: 5.13 M pixels in the Signal-Server disc, 4.49 M ITM calls
  for itm-api (3109 × 2161 px grid).

Accuracy of each fast mode against the same tool's exact mode, on this map:

| | Mean error | ≤1 dB | ≤3 dB | >6 dB | Max | Contour −120 dBm |
|---|---:|---:|---:|---:|---:|---:|
| Signal-Server `-fast 50` | 0.12 dB | 99.51 % | 99.93 % | 0.012 % | 21 dB | 0.18 % |
| itm-api `fast: 50` | 0.13 dB | 98.79 % | 99.88 % | 0.012 % | 10.4 dB | 0.18 % |

Signal-Server stores whole dBm, which hides part of the small errors in the ≤1 dB column.

Reading:

- With the same model (NTIA v1.3), itm-api is 1.7× faster than Signal-Server in exact mode
  (1.32 s → 0.79 s on 20 threads, 21.2 s → 12.4 s on one), and 4.8× faster with `fast: 50`
  (21.2 s → 4.4 s on one thread).
- Against Signal-Server's own ITM (`-pm 1`), Signal-Server is faster: 1.15× in exact mode and
  1.3× (20 threads) to 1.9× (one thread) in fast mode. Its `-pm 1` fast path computes the loss
  (`lrprop`) on 8 pixels at a time (AVX2 + libmvec); itm-api does not, and at N = 50 that loss
  computation is most of what remains (about 1 µs per call).
- Both fast modes lose about the same accuracy: 0.12–0.13 dB on average, 0.18 % of pixels on
  the other side of the −120 dBm contour.
- The two tools do not give the same map, fast or not: they read the DEM differently (see the
  README, "How the terrain profile is built").

To reproduce the Signal-Server side:

```bash
signalserver -dem /path/to/glo90 -demcache /tmp/demcache -lat 46.0 -lon 6.0 -txh 30 -rxh 2 \
  -f 145 -erp 96.6 -dbm -rt -120 -R 100 -pm 1 -fast 50 -number_threads 20 -o /tmp/map
SS_RAW_DUMP=/tmp/map.raw signalserver ...   # int32 grid, to compare two runs pixel by pixel
```

## Reproduce

```bash
cargo run --release -p itm-server --example fast_compare -- /path/to/glo90 45.5 6.0 100 1,10,20,50
RAYON_NUM_THREADS=1 cargo run --release -p itm-server --example fast_compare -- /path/to/glo90
INTERP=bilinear cargo run --release -p itm-server --example fast_compare -- /path/to/glo90
```
