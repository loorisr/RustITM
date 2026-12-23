# ITM fast mode (`fast`)

The `/v1/coverage` request accepts a `fast` field, modelled on Signal-Server's `-fast N`
option. It only affects coverage maps; `/v1/p2p` always runs the exact reference model.

| `fast` | Mode | Result |
|---|---|---|
| absent, `false`, `0` | exact (default) | NTIA ITM v1.3 reference at every point |
| `1` | quasi-exact | fast horizons and prefix sums; Δh still computed at every point |
| `N` ≥ 2 | fast | as above, and Δh recomputed every N steps, interpolated in between |
| `true` | fast | `N = 50` (same default as Signal-Server) |

The code is in `crates/itm/src/fast.rs` (`itm::FastRadial`).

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
   and rebuilt when the curvature drifts by more than 0.1 % (`N = 1`) or 2 % (`N` ≥ 2). The
   climb itself uses the sub-profile's own `a` and the reference formula. For `N` ≥ 2, `a` and
   Ns are only recomputed when the mean height moves by 20 m.
2. **Horizon distances to the bit** (`N = 1`)**.** The reference accumulates distances in floating point
   (`d_tx += xi`, `d_rx -= xi`), and the bounds of the linear fits that follow fall exactly on
   multiples of the step. A distance that is off by 1 ulp can move a fit bound by one point
   and change the loss by 0.5 dB. The TX distances come from a per-radial table. The RX
   distance replays the recurrence `x -= xi` in O(number of binades): within a binade the
   recurrence is an exact arithmetic progression. For `N` ≥ 2 the RX distance is simply
   `(k − i)·xi`: replaying the recurrence took 30 % of the time, for a precision lost in the
   Δh interpolation.
3. **Prefix sums** for the mean path height and the linear fits: O(1) instead of O(n).
4. **Δh every N steps** (N ≥ 2): Δh is exact on the first N steps of each radial, then
   computed only at the anchors `N, 2N, 3N…` (with the reference horizons of the anchor
   sub-profile) and interpolated linearly in between. The last anchor is the end of the
   radial.

5. **Longley-Rice and variability in batches** (`crates/itm/src/batch.rs`): the same
   formulas in branch-free `f32`, on up to 64 points at a time, which the compiler vectorises
   (8 points at once with AVX2). AVX2 is detected at run time; other x86-64 CPUs run the same
   code without it and get the same result to the bit, only slower. Against the `f64`
   reference, on 2.1 M points with random parameters (20 MHz–20 GHz, all climates and
   variability modes), the largest difference is 0.003 dB. The exact mode and
   `/v1/p2p` keep the `f64` reference code.
6. **Approximate geometry** (N ≥ 2, `geo.rs` and `coverage.rs`): positions along a radial are
   exact every 16 points and interpolated in between (less than 1 m off), and the radial and
   step of each pixel come from vectorised approximations (1e-6 rad).

## Measurements

Copernicus GLO-90, transmitter at 45.5° N 6.0° E (French Alps), 30 m mast, receiver 2 m,
145 MHz, radius 100 km, `interp: nearest`: 3081 × 2161 px, 7200 radials, 4.47 M ITM calls.
Reference: the exact mode. Times: best of 3, Intel Core Ultra 7 265K (20 threads), tiles
already loaded. "Contour": pixels that change side of the −120 dBm threshold at 52 dBm EIRP.

| Mode | 20 threads | 1 thread | Speed-up (1 thread) | Mean error | ≤1 dB | ≤3 dB | >6 dB | Max | Contour |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Exact | 0.72 s | 11.56 s | 1.00× | 0 | 100 % | 100 % | 0 % | 0 | 0 % |
| `fast 1` | 0.44 s | 6.76 s | 1.71× | 0.000 dB | 100 % | 100 % | 0 % | 0.0 dB | 0 % |
| `fast 5` | 0.22 s | | | 0.064 dB | 99.706 % | 99.983 % | 0.0036 % | 22.6 dB | 0.080 % |
| `fast 10` | 0.16 s | 2.02 s | 5.71× | 0.081 dB | 99.599 % | 99.980 % | 0.0036 % | 22.5 dB | 0.093 % |
| `fast 20` | 0.12 s | 1.41 s | 8.19× | 0.101 dB | 99.255 % | 99.955 % | 0.0055 % | 22.6 dB | 0.117 % |
| **`fast 50`** | 0.10 s | 1.05 s | **11.05×** | 0.158 dB | 97.875 % | **99.714 %** | 0.0314 % | 22.6 dB | 0.208 % |
| `fast 100` | 0.09 s | | | 0.235 dB | 95.726 % | 99.318 % | 0.1318 % | 22.6 dB | 0.342 % |

The largest errors are isolated pixels: they come from the simplified horizon distance, which
sometimes moves a linear fit bound by one point (before it, `fast 50` peaked at 13.0 dB).

On 4 E-cores of the same CPU, `fast 50` takes 0.48 s, against 0.80 s before steps 1, 2 and 6
were simplified for `N` ≥ 2.

Docker image limited to 4 E-cores (transmitter in Chambéry, `fast 50`, `f32`, HTTP request):
1.67 s before the batch computation, 0.84 s with it.

The Docker figures predate the simplifications for `N` ≥ 2; the two measurements below also
predate the batch computation (step 5).

`interp: bilinear` on the same map: exact 1.09 s, `fast 1` 0.82 s (identical result),
`fast 20` 0.43 s (99.97 % within 3 dB), `fast 50` 0.42 s (99.73 %).

Flatter site (45.9° N 4.7° E, 50 km, `nearest`): `fast 20` is 1.96× faster than exact,
with 99.95 % of pixels within 3 dB.

Reading:

- `fast 1` gives the same map as the exact mode here, to within 0.0001 dB (0.0002 dB at most on
  4 other maps, 40 km, 22 MHz to 5.8 GHz; 0.008 dB with `interp: bilinear`): the difference is the `f32` rounding of step 5.
- The speed-up slows down from N ≈ 20: most of what remains (horizons, batch computation,
  terrain profiles) does not depend on N.
- **Default `N = 50`** for `fast: true`, as in Signal-Server. N = 20 is a little more accurate
  (6× fewer pixels off by more than 6 dB) for about 75–85 % of the speed; ITM's own uncertainty
  is several dB, so either is reasonable.

Signal-Server also vectorises the loss computation (`lrprop`) over batches of 8 pixels
(AVX2 + libmvec).

## Comparison with Signal-Server

[Signal-Server](https://github.com/loorisr/Signal-Server) (commit `06e2d44`) against
itm-api (commit `f4b4225`), on the same GLO-90 tiles and the same machine (Intel Core Ultra 7
265K, 8 P + 12 E cores). The transmitter is at 46.0° N 6.0° E (Alps, Mont Blanc, Lake Geneva):
the tiles cover the whole 100 km disc, so no part of it is treated as sea. 145 MHz, 30 m mast,
receiver 2 m, radius 100 km. Best of 5 runs (Signal-Server) or 3 requests (itm-api).

**These figures predate the batch computation and the simplifications for `N` ≥ 2**; the former
alone makes itm-api's `fast: 50` about twice
as fast; they have not been measured again.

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
