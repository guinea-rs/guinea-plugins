# Incremental line chart cache: before / after

Branch: `chart-incremental-live` (base `36b842b0c879b06a928954dcf1dbee19cdef2422`).
The BEFORE binary was built from commit `3873084` (base plus only build counters and the
benchmark harness, no rendering changes). The AFTER binary was built from the optimized
working tree before committing. Both binaries used the exact same `perf_bench.rs`, local
`Cargo.lock` and temporary `[patch.crates-io]` for `guinea`/`guinea-mark` to git rev
`9efa86d3c29c60b477094a55fde699ee97eaa53d` (matching Uniproc's own patch and its single
`windows-reactor` `cdb96e7fe28ed59414ae756b7f5bd627a6d6f189`). No committed manifest or
lockfile change is included.

Important measurement note: building two worktrees into one shared Cargo `target-dir`
reused one test executable (Cargo unit hash and mtime freshness treated the other
worktree's sources as fresh). A/B runs below instead ran
`cargo clean -p guinea-widgets --release` before each build, copied each resulting test
`.exe` to a separate file and ran those two immutable executables directly interleaved
for 6 pairs. SHA-256 of the executables used for the first 4 pairs:
`5ab6dc9a66b112e7541279dc17f18ce478fd926d7d7e91437c95af80011fe031` (before) and
`0fc7e12bfbe537087cb45193bb5eea55b76557fe813e4d6a844200c5af65ba2a` (after).

Environment: Windows 11 MSVC, rustc 1.99.1, `CARGO_INCREMENTAL=0`, empty
`CARGO_BUILD_RUSTC_WRAPPER`, `RUSTFLAGS="-C link-arg=/DEBUG:NONE"`, `--release`.
Values are microseconds of CPU wall time measured with `std::time::Instant` around
offscreen `RenderTarget::draw` (includes native Begin/EndDraw; not physical presentation).
Table values are medians over 6 runs of per-run medians and medians of per-run p99. Full
mean/median/p99 for both sizes is in `summary.csv`.

`update` is only the chart setters + `publish`/`push`/`set_bands` CPU call (no draw).
`total` is that update plus the offscreen draw in the same iteration. `scroll_only` and
`uniproc_1s_scroll` have no update call and measure pure window-offset draws.

## 800x180 offscreen target

| Adapter | Scenario / phase | n per run | Median us before -> after | Ratio | p99 us before -> after |
|---|---|---:|---:|---:|---:|
| hardware | Pure scroll only, draw | 300 | 516.1 -> 508.6 | 0.99x | 1288.4 -> 1441.8 |
| hardware | 30 FPS Uniproc publish + scroll frame, non-sample total | 200 | 586.9 -> 434.6 | 0.74x | 1050.9 -> 903.3 |
| hardware | ... publish CPU on scroll frames | 200 | 18.6 -> 5.3 | 0.28x | 72.2 -> 31.0 |
| hardware | 30 FPS Uniproc publish + 10 Hz sample frame total | 100 | 592.3 -> 529.4 | 0.89x | 1348.9 -> 1315.5 |
| hardware | ... publish CPU on sample frames | 100 | 16.9 -> 4.2 | 0.25x | 71.8 -> 27.2 |
| hardware | `Chart::push` x2 per sample total | 150 | 565.5 -> 527.9 | 0.93x | 1082.3 -> 1037.5 |
| hardware | ... `push` CPU only | 150 | 12.6 -> 1.3 | 0.10x | 37.7 -> 10.7 |
| hardware | 1 s cadence, 600 retained pts / 60 s window, sample total | 90 | 535.0 -> 147.7 | 0.28x | 1052.8 -> 388.1 |
| hardware | ... publish CPU on sample | 90 | 20.8 -> 3.2 | 0.15x | 68.1 -> 14.6 |
| hardware | 1 s cadence, pure live scroll draw between samples | 180 | 392.0 -> 125.5 | 0.32x | 745.8 -> 362.6 |
| hardware | Line samples + unchanged NaN bands resubmitted, total | 120 | 1176.2 -> 463.1 | 0.39x | 1997.7 -> 979.0 |
| hardware | ... `set_bands` + setters + `publish` CPU | 120 | 79.9 -> 6.9 | 0.09x | 281.4 -> 25.4 |
| warp | Pure scroll only, draw | 300 | 439.6 -> 448.6 | 1.02x | 759.5 -> 802.9 |
| warp | 30 FPS Uniproc publish + scroll frame, non-sample total | 200 | 561.1 -> 462.2 | 0.82x | 1095.5 -> 845.7 |
| warp | ... publish CPU on scroll frames | 200 | 9.1 -> 7.1 | 0.78x | 56.9 -> 26.1 |
| warp | 30 FPS Uniproc publish + 10 Hz sample frame total | 100 | 560.0 -> 550.8 | 0.98x | 1164.8 -> 1156.0 |
| warp | ... publish CPU on sample frames | 100 | 6.8 -> 5.1 | 0.74x | 28.0 -> 27.8 |
| warp | `Chart::push` x2 per sample total | 150 | 589.2 -> 558.2 | 0.95x | 1144.9 -> 924.5 |
| warp | ... `push` CPU only | 150 | 4.2 -> 2.4 | 0.57x | 17.9 -> 11.2 |
| warp | 1 s cadence, 600 retained pts / 60 s window, sample total | 90 | 534.7 -> 251.4 | 0.47x | 1076.2 -> 574.5 |
| warp | ... publish CPU on sample | 90 | 10.7 -> 7.1 | 0.66x | 60.1 -> 19.0 |
| warp | 1 s cadence, pure live scroll draw between samples | 180 | 409.1 -> 227.1 | 0.56x | 835.7 -> 586.1 |
| warp | Line samples + unchanged NaN bands resubmitted, total | 120 | 1808.5 -> 925.4 | 0.51x | 3234.0 -> 1574.7 |
| warp | ... `set_bands` + setters + `publish` CPU | 120 | 133.2 -> 14.6 | 0.11x | 505.8 -> 44.1 |

## Geometry build counters

Cumulative over each measured scenario block, identical in all runs:

| Scenario | cache.builds before -> after | line Path builds before -> after | band Path builds before -> after |
|---|---:|---:|---:|
| Pure scroll only (300 frames) | 0 -> 0 | 0 -> 0 | 0 -> 0 |
| Uniproc publish at 30 FPS with 10 Hz samples (300 frames: 200 scroll, 100 sample) | 300 -> 100 | 900 -> 300 | 0 -> 0 |
| `Chart::push` x2 per sample (150 draws) | 150 -> 150 | 450 -> 450 | 0 -> 0 |
| 1 s cadence (90 sample draws + 180 scroll draws) | 90 -> 90 (all on samples; 0 on scroll) | 270 -> 270 (paths have ~64 knots instead of 600) | 0 -> 0 |
| Line samples + unchanged NaN bands (120 samples) | 120 -> 120 | 240 -> 240 | 720 -> 0 |

Notes on interpretation:

- In the Uniproc 30 FPS scenario, baseline rebuilt all 3 line Paths and all geometry on
  every one of the 200 pure scroll frames (per-render `set_series_stroke` invalidated the
  cache), and rebuilt them again on every 100 ms sample. After, pure scroll frames do zero
  geometry builds and only the 100 sample frames rebuild the changed line Paths while
  reusing brushes, stroke styles and rounded-clip masks.
- `Chart::push` CPU drops sharply because it no longer drops cached `Path`/`Brush` COM
  objects synchronously via `invalidate()`. `push` still appends to its stored `Vec` and
  the affected line's Path is rebuilt on the next draw because D2D PathGeometry is
  immutable after close; in the push scenario both series change on every sample, so
  path build count per draw is unchanged while draw and total medians improve.
- The 1 s scenario matches Uniproc's `History` (600 retained points) against a 60 s
  window: culling far-offscreen left knots plus reusing resources cuts sample draw
  median by ~3.6x and scroll draw median by ~3x on hardware (draw calls still run; the
  cached paths have ~64 knots instead of 600).
- Composition still draws all 6 band fills every frame; band Path builds drop 720 -> 0 and
  no band brushes are recreated on line updates.
- `scroll_only` pure cached-scroll draw is unchanged within noise at 800x180: X-translation
  caching already worked when nothing invalidated the cache. The rebuilds came from
  unconditional invalidation on renders and full-cache invalidation on samples.
- At 220x52 on WARP some `push_sample` / sample draw medians vary upward (~0.1 ms,
  ratios ~1.1-1.4x) while hardware 220x52 and all 1 s / band scenarios improve; full
  numbers are in `summary.csv`. Hardware offscreen targets share the GPU with desktop
  load, which is visible in occasional multi-ms p99 outliers.

Reproduce AFTER:

```powershell
$env:CARGO_INCREMENTAL='0'; $env:CARGO_BUILD_RUSTC_WRAPPER=''; $env:RUSTFLAGS='-C link-arg=/DEBUG:NONE'
$env:UNIPROC_CHART_BENCH_OUT='D:\temp\after.csv'
cargo test --release -p guinea-widgets --lib --config 'build.rustc-wrapper=""' line_chart_incremental_benchmark -- --ignored --nocapture --test-threads=1
```

(The standalone worktree manifest has a stale lockfile at `36b842b` and a crates.io `guinea`
dev-dependency unless patched locally like Uniproc; run without `--locked` and apply the
same local `[patch.crates-io]` noted above so both sides resolve identical dependencies.)

Reproduce BEFORE: `git worktree add --detach ../gp-chart-before 3873084`, apply the exact
same local `[patch.crates-io]` and resolved `Cargo.lock`, build with `cargo clean -p
guinea-widgets --release` first (or a separate `--target-dir`), copy the resulting test
`.exe`, and run the two copied executables directly interleaved. Do not alternate Cargo
invocations from two worktrees on one shared target dir without cleaning the package.
