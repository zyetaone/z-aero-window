# aero-rs

A spike, not the ship path. One question: **does a native renderer (Rust + wgpu) beat aero-3
(Babylon in Chromium) on a Pi 5, in frame rate or in heat?** Nothing here touches `deploy/` or
the fleet. aero-1 measured 1.9–3.1 fps on a Pi 5, and that cost was CPU-side work each frame,
not fill rate (`docs/PERF-2026-07-27-fps-investigation.md`). That CPU-side work is what a
native renderer removes.

## What it draws

It draws aero-3's ground with the same tiles, grids, sizes and flight:

- **Near patch:** z10 3×3, 256 subdivisions, 3072 px z12 imagery.
- **Far ring:** z8 5×5, 160 subdivisions.
- **Earth curvature:** both patches are bent by it.
- **Flight:** `path.ts`, ported line for line. `cargo test` checks it against aero-3's own numbers.
- **Night:** `maps.ts` nightGround.
- **Filtering:** 4× MSAA, mipmaps, vsync, and anisotropic 4× on the imagery only, as aero-3's
  terrain.ts sets it (lights and water at 1×). The `RUN` line prints `aniso=1` if the GPU cannot.

**It does not draw:** clouds, buildings, trees, wing, stars, moon, the cabin, or the Babylon
atmosphere. **Its number is a ceiling for terrain and sky, not a verdict.** `run.sh aero3`
turns the matching layers off (`clouds=0&trees=0&wing=0&moon=0&glow=0&frame=0`). aero-3 still
draws buildings, lamps, stars, its atmosphere and its post chain, which aero-rs does not.

| file | reason to change |
|---|---|
| `src/flight.rs` | aero-3's flight changed (re-port; the test pins it) |
| `src/terrain.rs` | which tiles and meshes make the ground |
| `src/shader.wgsl` | how it looks |
| `src/meter.rs` | how it is measured (aero-1's fixed meter: 1000 / median period; plus fan and power) |
| `src/main.rs` | wiring: window, GPU, `--shot` |

## Dev loop (Mac)

```sh
cargo test
cargo run --release -- --windowed                       # Metal; Esc quits
cargo run --release -- --shot day.png --clock 12        # one 2560×1080 frame, no window
cargo run --release -- --windowed --place dubai --clock 21
```

The device is requested with the **Pi's limits** (`downlevel_defaults` and 4096 px textures),
so code that only works on Metal fails on the Mac too. Tiles are read from disk with
server.ts's env names (`IMAGERY_DIR`, `TERRAIN_DIR`, `LIGHTS_DIR`) and defaults, so run it
from `aero-rs/` or `aero-3/`.

## The Pi A/B (one site visit)

```sh
bash aero-rs/tools/kit.sh <kiosk-user>@<pi>            # cross-built here, no Rust on the Pi
bun aero-3/tools/bench-kit.ts <kiosk-user>@<pi>        # aero-3's half
bun aero-3/tools/ship-pack.ts <kiosk-user>@<pi>        # the tiles, once
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh aero3full --clock 12   # aero-3 as shipped
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh aero3     --clock 12   # aero-3, same layers as aero-rs
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh rust      --clock 12
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh rust      --clock 12 --uncapped --seconds 360
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh aero3     --clock 12 --uncapped --seconds 360
```

- **Before anything stops:** `run.sh` checks for `libxkbcommon-x11-0` and `libvulkan1` and prints the
  `apt install` line if one is missing. If the run dies or ssh drops, a root timer brings the kiosk
  back 15 minutes after the run's planned end.
- **Password:** `run.sh` asks once for the kiosk user's sudo password, because `aero.sudoers`
  does not allow stopping the kiosk. Fan and power read `n/a` if that user is not in the `video` group.
- **Cool-down:** between runs, wait until `vcgencmd measure_temp` is back to the start temperature.
- **Night:** repeat with `--clock 21`.
- **Run length:** 10 minutes each, except the two 6-minute uncapped runs. They turn vsync off,
  so headroom past the 60 Hz cap shows. Without them, a 2× win is impossible once aero3 reaches 30 fps.
- **Warm-up:** every `SUMMARY` skips the first 180 s (Rust's count starts at its first frame, after the ground loads; aero-3 builds its scene for a minute or more
  on a Pi). The per-second log keeps them. For aero-3's fps, ignore the `/api/status` readings in
  those first 180 s too.
- **Same pixels:** the aero-3 server starts without the kiosk's `wall.json` and thermal state, so a
  pushed render `scale` or a mid-run thermal shed cannot lower its resolution.
- **Heat:** each second logs SoC °C, CPU %, fan rpm (Pi 5 active cooler) and board power in W
  (`vcgencmd pmic_read_adc`, the rail sum). A fan holds the temperature down, so with one, heat
  shows as rpm and watts first.
- **Same flight:** every run pins `--alt 6500` (aero-3's `&alt=`), so both halves fly at the
  same height over the same place. The orbit's direction still differs, because aero-3 seeds
  it from the live slot.
- **Same meter:** temperature and CPU come from one binary on both halves (`--watch` beside aero-3).
- **What rendered:** each Rust run prints a `RUN` line and a `SUMMARY` line naming the GPU,
  backend, surface size and present mode. The run refuses a software adapter.
- **aero-3 fps:** read from its own `/api/status`. That figure is Babylon's
  `engine.getFps()`, a rolling mean, not a median, so compare it with Rust's `fps_mean`, not `fps`
  (a mean drops with stutter; a median barely moves). Take the median of aero-3's readings after warm-up.
- **The `aero3full` number** answers the original gate on its own. At ≥ 20 fps, keep
  aero-3 and stop here.

## Pass rule (written before any Pi number exists)

This visit can **kill** Rust, but it cannot crown it, because aero-rs draws less than aero-3.

- **Rust is dead:** if `rust` is not ≥ 2× `aero3` in fps (uncapped, if aero3 is at 30 fps or
  more), or at equal fps ≥ 10 °C cooler or ≥ 20 % less board power, with the same layers off. Port aero-1's features into aero-3.
- **Rust earns the next step:** if it clears that bar. Port clouds and buildings into aero-rs
  (the expensive layers), then rerun against `aero3full`. Only that rerun can send the feature
  port to Rust.
- **Throttle flags:** a run with `throttled_now` ≠ `0x0` is not a result. Rerun it. The raw value
  keeps since-boot bits (`0x50000` after any earlier hot run), so compare it with the run's `start` line:
  a since-boot bit that was not set at the start also voids the run.

## Not built yet

- The Bun server handing over `planFlight` and the wall. The scene is pinned by `--place`,
  `--clock` and `--sec` for now.
- Clouds, buildings, wing and post passes. Add them before reading a win as a verdict.
- Ephemeris sun and moon. The sun follows a plain arc from `--clock`.
