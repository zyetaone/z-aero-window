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
- **Night:** `maps.ts` nightGround, decoded from display space as Babylon does (before this fix the
  ground term was linear and lit every field amber). By default the city is brighter than aero-3:
  rooms lit 2.5× and in 0.3 of cells instead of 0.12, the VIIRS ground glow at 0.06 and the ground's moonlight at 0.08 (at ~600 m a
  pixel it reads 0.9+ over the whole near patch, fields too), and the walls' moonlight at 0.35. Every change costs
  the GPU nothing extra. `--look aero3` restores aero-3's values exactly, for like-for-like screenshots.
- **Sea:** `maps.ts` seaColour and paintSea: one sea colour across both patches, cloud and no-data
  over the sea floor painted out, the far ring's water pulled 0.85 of the way to it.
- **Weather light and rain:** weather.ts `sun` scales the sunlight per regime (1.05 clear to 0.55
  storm) and greys the shade; `rain` (a shower 0.4, overcast and storm 1) draws beads streaking aft
  on the glass in the cabin overlay (aero-3 draws DOM beads). No rain sound.
- **Blind and glass:** a wall's change (a push, or the slot's rollover) happens under the blind, as
  main.ts: it comes down 2 s ahead of the second, the scenes swap behind it, it lifts. The blind is
  white, and once most of the way down it carries where the wall is going and the solar hour there
  (a 5x5 pixel face in the shader, no font file). The wall's blind mode draws the blind down;
  standby stays black. Past aero-3: the glass darkens into its corners (a full-screen blended pass
  every frame in the default look; unmeasured on the Pi, off under `--look aero3`).
- **On the blind:** a heart in blue, red and yellow bands with a silver rim (drawn from a formula,
  an approximation of the airline's mark: replace it with the official artwork before a brand
  review), and during a change the city being left, a chevron, and the city ahead.
- **Touch guards (lone pane; a wall pane takes no touch):** one finger drives the glass; a second
  finger landing cancels the gesture; a departure is ignored for 30 s after the last one; a hold
  stops running the day after 45 s. The routing is tested (`one_finger_drives_the_glass`).
- **Sky:** the moon as moon.ts draws it (a lit sphere, its phase from the sun, 3.5x size) from
  ephemeris.ts moonAt, and its light on the clouds (lighting.ts moonlightAt at 0.4). Lightning on a
  storm day is flight/storm.ts strikeAt, pinned: it lights the cloud cards around the strike
  (clouds.ts boltTerm) and, past aero-3, the sky. Past aero-3 (off under `--look aero3`): an
  overcast or storm sky is a grey lid with the sun lost in it, and twilight warms the horizon toward
  the sun and deepens the sky overhead. The night's colour grade (darks blued, lights warmed)
  applies in the post pass. The night fill on the ground and the buildings follows the moon as
  lighting.ts moonlightAt does: a clear night's skyglow with no moon, up to four times that under a
  full, high one (trees and the wing keep their own constant night fill). It is
  a flat fill, not a light from the moon's side, and its strength is **not compared with an aero-3
  frame**: under `--look aero3` a bright, high moon visibly lifts the night ground over a moonless
  one (`AERO_SHOT_MOON=1` prints the moon a shot was taken under). Not built: thunder.
- **Manoeuvres (past aero-3; off under `--look aero3`, `--ride 0` or a pinned `--alt`):** over each
  visit the aircraft descends about 2 km through the near cloud layer and climbs back above it, nose
  following the climb (to about 6°), and now and then rolls into a held bank of up to 15°, which tips
  a side window toward the ground or the sky. From the visit seed and the wall second, so panes agree.
- **Ride:** `motion.ts` rideAt, pinned: pitch, roll and heave in rough air on the wall second and
  the visit seed, so three panes bump together. `--ride 0` holds the camera still.
- **Wing:** `wing.ts`, aero-2's 737 wing (`MODELS_DIR`, default `../aero-2/static/models`, as
  server.ts) baked to one mesh and one draw with its material colours, 10× size and distance,
  mirrored on a left window, on the airframe (heading, bank, ride) but not the pane's yaw, so each
  pane of a wall sees it from its own angle. Green or red nav light at the tip and the 1.8 s double
  strobe on the wall clock. The row (behind, over, ahead the wing) is the visit's own, as
  `seatFor`, or `--seat`. Camera and tip are pinned against Babylon (`bun tools/pin-wing.ts`). Lambert,
  not Babylon's PBR: the sun's strength was matched by eye to aero-3's noon shot. `--wing 0` drops it.
  Model CC-BY-4.0, "A Random Modeler" (danielskom111) on Sketchfab, via aero-2.
- **Wall rows (past aero-3):** with `--role`, each pane sits in its own row, as the windows of one
  cabin do: the pane toward the nose ahead of the wing, the centre over it, the aft one behind
  (`--seat` overrides). aero-3 gives all three panes the visit's one row. The wing also takes a sun
  glint and a small wash from its tip lamps; `--look aero3` turns those two off.
- **Cabin gestures (a lone pane only, as cabin.ts loneGestures; never with `--wall`):** drag down
  and the blind follows the finger; past 120 px it comes down, a different city loads behind it,
  and it lifts. A tap shows the solar clock (seven segments, no font). A finger held still runs
  the sun at two hours a second (not in aero-3). Touch or mouse. Not yet tried on a touchscreen.
- **Sky, water and air past aero-3 (all off under `--look aero3`):** a sheet of high cloud drawn
  in the sky shader, no cards: its amount is the day's cirrus cover and its kind (wind-combed
  streaks or a mackerel ripple) comes from the day's seed, drifting on the wall clock; water takes
  the sky at a glance (Schlick) and a wide glint; the air is 1.7× clearer. The high cloud costs
  three noise lookups on every sky pixel: not measured on a Pi, so `rust`/`rustfull` numbers taken
  with it are not like-for-like with aero-3 (bench with `--look aero3` for that).
- **Daylight contrast past aero-3 (off under `--look aero3`, and fading out with the night):** an
  S-curve and a little saturation in the tone map (`CONTRAST`, `COLOUR` in shader.wgsl). Judged on
  stills only; in hazy frames it also whitens the horizon. It is its own commit, to keep or revert.
- **Night ground past aero-3 (off under `--look aero3`):** a lit district shows its real ground
  warm under the lamps, over a faint sodium wash (`DISTRICT_REVEAL`, `DISTRICT_WASH` in
  shader.wgsl). The districts come from a street-density map baked from the roads at load (the
  lights image's green; VIIRS is too coarse to show them). Mac: the scene loads about 2 s slower.
  Judged on stills; not measured on a Pi.
- **Cloud cards past aero-3 (off under `--look aero3`):** 1.6× the puffs, a lit crown over a
  shaded bluer base on each card, and the air's fade on far cards. The near cumulus ride a kilometre
  under the aircraft's own cruise height (aero-3 keeps them 1.3–2.5 km over the ground, 4 km down
  from cruise), twice as many and more solid, so they pass at and below the window. Where they
  fall still follows the day's layout, so some views have none close by.
- **Sound:** as main.ts: the centre pane (or a lone one) plays a cabin drone, or the wall's audio
  playlist at the wall's volume when /admin has pushed one (`{origin}/media/<id>`, the tracks
  uploaded there). No audio library: the drone is a generated WAV and the system's `mpv` or
  `ffplay` plays it and the playlist, so one of them must be installed (the Pi image is not checked).
  No thunder, no rain on the drone, no video clip. `--audio 0` is silence; `run.sh` passes it.
- **Clouds:** `clouds.ts` and `weather.ts`, ported line for line: the same seeded puffs in four
  tiers (823 for Hyderabad on a scattered day), wind, wrap, shading and 30-frame back-to-front
  sort, as one instanced alpha-blended draw from the same sprite sheet, sampled as Babylon's
  SpriteManager samples it (no mips, clamped, 4× anisotropic). `cargo test` pins the weather
  and the deck against aero-3 under Bun; `bun tools/pin-aero3.ts` prints those numbers again.
  `--clouds 0` turns them off, as `?clouds=0` does.
- **Buildings:** `buildings.ts`, ported line for line from the same OSM pack (`BUILDINGS_DIR`,
  default `../aero-3/data/buildings`): one mesh, one draw, both faces, Babylon's vertex layout
  and its three textures (lit rooms, facade relief, street occlusion). Hyderabad is 40,000
  buildings, 943,820 vertices and 1,458,876 indices, pinned exactly against aero-3. The shading
  is lambert, not Babylon's PBR, so per pixel aero-rs does less here. On in every run, because
  aero-3 has no switch for them; `--buildings 0` is for ablation only.
- **Lamps:** `lights.ts` and `maps.ts` lightSites, ported line for line: a lamp every 32-55 m
  along each lit road in the pack (`ROADS_DIR`, default `../data/roads`), the buildings' roof
  lights and lit windows, and the far ring's VIIRS towns, as one cloud of additive 3 px soft
  discs with the same fade, reddening and twinkle. Hyderabad is about 170,000 lamps; its 64,619
  street lamps are pinned exactly against aero-3 (the far towns are not pinned: aero-3 reads
  them off a canvas Bun cannot decode). wgpu points are 1 px, so each is a 3 px instanced quad.
  Skipped by day, as aero-3 disables the mesh under a lamp gain of 0.002. Always on, as in aero-3.
- **Stars:** `stars.ts`: the Yale Bright Star Catalog (read from aero-3's own copy) and 9,000
  Milky Way grains, 17,404 additive 2 px squares 800 km out, turned by sidereal time for the
  `--clock` on the `--sec` date, held for the run. Position and colour are pinned against aero-3.
  Out from a sun of -4° down, skipped above it, as aero-3 disables them under a gain of 0.01.
- **Trees (past aero-3; off under `--look aero3`):** `trees.ts`, ported: low-poly billboard quads
  where the near imagery reads as vegetation (green > red × 1.04 and green > blue × 1.2 and
  r+g+b < 330). Clusters of 1–6 trees at each green pixel within 9 km of the pin, up to 30,000,
  tinted by the pixel's colour. From cruise altitude they are green dots. ponytail: one shape
  (a billboard), not three; real 3D trees if the flight ever comes in low.
- **City haze:** `haze.ts` with `maps.ts` lightDome: one additive 48×48 sheet 450 m over the
  near patch, its VIIRS blurred into a dome and broken by fbm, at aero-3's gain (0.12 × the
  day's haze × dark). The blur is bilinear resizes, not a canvas's, so the dome is not pinned.
  Skipped by day, as aero-3 disables it under 0.002. Neither has a switch in aero-3.
- **Filtering:** 4× MSAA, mipmaps, vsync, and anisotropic 4× on the imagery only, as aero-3's
  terrain.ts sets it (lights and water at 1×). The `RUN` line prints `aniso=1` if the GPU cannot.

**It does not draw:** the cabin, or the Babylon atmosphere. **Its number is a ceiling, not a verdict.** `run.sh rust` and `run.sh aero3` turn
the same layers off (clouds and wing included); `run.sh rustfull` turns aero-rs's clouds on and pairs with
`run.sh aero3ported`, which turns off only what aero-rs has not ported. aero-3 still draws its atmosphere and its post chain,
which aero-rs does not. Both halves draw buildings, lamps, stars, the city haze, the night ground's road glow and the ground's
detail grain. aero-rs's grain is two noise lookups a ground pixel, aero-3's one texture fetch: unmeasured on a Pi, either way.

| file | reason to change |
|---|---|
| `src/flight.rs` | aero-3's flight or place moods changed (re-port; the test pins it) |
| `src/weather.rs` | aero-3's weather.ts changed (the test pins it) |
| `src/clouds.rs` | aero-3's clouds.ts changed (the test pins the deck) |
| `src/buildings.rs` | aero-3's buildings.ts changed (the test pins the mesh) |
| `src/trees.rs` | aero-3's trees.ts changed |
| `src/lamps.rs` | aero-3's lights.ts changed (the test pins the street lamps) |
| `src/stars.rs` | aero-3's stars.ts or its catalogue changed (the test pins the sky) |
| `src/haze.rs` | aero-3's haze.ts or lightDome changed |
| `src/terrain.rs` | which tiles and meshes make the ground |
| `src/shader.wgsl` | how it looks |
| `src/wall.rs` | aero-3's ops/wall.ts changed (the test pins parsePush's rules) |
| `src/meter.rs` | how it is measured (aero-1's fixed meter: 1000 / median period; plus fan and power) |
| `src/main.rs` | wiring: window, GPU, `--shot` |

## Dev loop (Mac)

```sh
cargo test                                              # also parses and validates shader.wgsl: `cargo check` cannot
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
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh aero3ported --clock 12               # aero-3, only aero-rs's layers
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh rustfull  --clock 12                 # clouds on: pairs with aero3ported
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh rust      --clock 12 --uncapped --seconds 360
ssh -t <kiosk-user>@<pi> bash aero-bench-rs/run.sh aero3     --clock 12 --uncapped --seconds 360
```

- **Before anything stops:** `run.sh` checks for `libxkbcommon-x11-0` and `libvulkan1` and prints the
  `apt install` line if one is missing. If the run dies, a root timer brings the kiosk
  back 15 minutes after the run's planned end. A dropped ssh no longer ends the run (`run.sh`
  ignores the hangup and `tee -p` keeps the log), and sudo is kept fresh so the kiosk comes back
  at the end, not 15 minutes later.
- **Vulkan or nothing:** on Linux aero-rs refuses wgpu's quiet fall back to GL (no
  `mesa-vulkan-drivers`): that would bench a different renderer. `AERO_ALLOW_GL=1` runs it anyway.
  A surface that stays lost for 300 frames ends the run with its summary instead of spinning.
- **Password:** `run.sh` asks once for the kiosk user's sudo password, because `aero.sudoers`
  does not allow stopping the kiosk. Fan and power read `n/a` if that user is not in the `video` group.
- **Cool-down:** between runs, wait until `vcgencmd measure_temp` is back to the start temperature.
- **Night:** repeat with `--clock 21` (fps is the same with or without `--look aero3`; shots for the look comparison use it).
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
- **Same flight, same sky:** every run pins `--alt 6500` and `--weather scattered` (aero-3's
  `&alt=` and `&weather=`; unpinned, aero-3 fetches the live sky). The Rust run takes the Pi's
  clock as `--sec`, so it seeds the visit and the day's clouds as aero-3 would at that minute;
  two runs 20 minutes apart still fly different visits.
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

## On the wall (not for the bench)

`--wall http://<lead-pi>:<port>` follows aero-3's wall (`src/wall.rs`, ops/wall.ts): the push
standing at boot (three tries), then a poll every 5 s; a new version's scene is built on a
background thread and swapped in on its `applyAt` second (at most 15 s after it is seen, as
main.ts). Checked on a Mac against aero-3's own server: the change landed +0.00 s from the
wall's second. A wall pane flies on the real clock (aero-3's `Date.now()`), so panes agree.
`--role left|right` turns the pane 24° off the centre (plan.ts ROLE_YAW); `--yaw` sets it exactly.
Each pane is about 89° wide, so 24° apart the panes overlap by about 65°: three views of one
scene, not one wide window stitched edge to edge.
- **Time and rotation (plan.ts, places.ts, ephemeris.ts), pinned by `tools/pin-time.ts`:** with no
  place pushed (and no `--place`) a wall pane follows the day's rotation (`destinationAt`); with no
  clock pushed (and no `--clock`) the sun stands where it really does over the place today. Every
  10-minute slot is a fresh flight: the next visit is built 45 s ahead and swapped in on the slot's
  second. Checked on a Mac against aero-3's server: Chicago to Mumbai +0.01 s from the second.
  The swap is under the blind; two scenes are in memory for the 45 s.
- **Heartbeat:** `--status http://127.0.0.1:<port>` (default: the wall's server when it is this
  machine) gets the pane's fps every 30 s on `/api/fps` and a panic's message on `/api/error`, as
  aero-3's page does, so health-check.sh carries a Rust pane to /admin unchanged. Checked on a Mac.
- `--clock live` gives a lone pane the real sun too. A lone pane's sun is now the ephemeris's at
  `--clock` on the run's day, not the old plain arc.
  The strobe is a 54 ms pulse on each Pi's own clock: the Pis' clocks must agree (check on site).

- **Used:** place, weather, clock, alt, the street/building/far lamp gains and the haze gain
  (they replace the defaults, as main.ts's `mix`), and `mode` (blind and standby draw black).
- **Checked but ignored:** scale, glow (no bloom) and the video clip. A push with any
  field out of range is ignored whole, as parsePush drops it.
- **Not the same as aero-3:** with no place pushed, aero-rs stays on `--place` (aero-3 follows
  the wall-clock rotation), and with no clock pushed it stays on `--clock` (aero-3 follows the
  real sun). No blind comes down over a changeover: the frame changes on the second.

## Not built yet

The plan, in order (each lands with its `run.sh aero3ported` switch dropped and a shot or test):

- **A. Airframe (parity, on by default):** ride (done: `motion.ts`, pinned), wing with nav light
  and strobe and seat rows (done: `wing.rs`, camera and tip pinned by `tools/pin-wing.ts`), moon. Done when a pane shows aero-3's wing from its own
  angle and the camera and wing tip are pinned against aero-3 for one second.
- **B. Time and sync:** built (see On the wall). Left: three panes together on Pis, whose clocks
  must agree, and the cost of building a scene there.
- **C. Water, trees, instancing:** `waterMask`, `seaColour`, `paintSea` (done); trees as instanced
  billboard quads (done); lamps as instanced quads (the 4× vertex cost). Done with shots at Dubai and Mumbai.
- **D. Bloom and night grade:** built (`--bloom 0` turns both off; never under `--look aero3`).
  At night the scene is drawn to a texture, its bright parts are shrunk to a quarter and blurred
  (three small passes), and one full-screen pass adds the glow and a blue-shadow, warm-light
  grade. By day and on a blank wall none of it runs: the frame is byte-identical to before
  (checked with `cmp` on a day shot). Not benched: the cost at night on a Pi is unmeasured.
  The wall's `glow` gain (0..1, aero-3's 0.35 with nothing pushed) scales the glow, as does
  `--glow` on a lone pane; at 0.35 the frame is byte-identical to before the gain existed. ponytail: the vignette is still its own
  full-screen draw; fold it into the compose if the Pi minds.
- **E. Past aero-3 (flags, off by default):** off-axis pane frusta, water glint, and the like.

Built since this list was first written (checked against the code 2026-12-07): the wall-clock
rotation (`flight::destination_at`), the real-sun clock (`ephemeris::solar_hour`), the ephemeris
sun and moon, lightning in a storm deck (`weather::strike_at`) and the moon's light on the clouds.

What is still missing today:

- From a wall push: `scale` and the video clip. The pane cannot do either, and says so: on
  stderr and as its last error on `/admin` (`wall.rs` `unmet`). The post to `/api/error` was
  not tried against a real aero-3 server. No thunder.
- On a lone pane: aero-3's HUD and the 15 s hold for the admin QR code.
- Operations: nothing sheds on heat, no deploy unit, no fleet heartbeat (see `PROPOSAL.md`).
- The clouds' sun and ambient are stand-ins for the atmosphere's, so their look is close, not tuned.

Notes on what is built:

- **The ground's detail map:** built, as aero-3's (maps.ts groundDetail at terrain.ts's blend):
  grain in cells of 44 m and 22 m, each fading out as it nears two pixels, as the texture's mips
  do. On in both looks. From cruise it is barely there, as aero-3's is (a few levels of 255 against
  the frame without it, nearest the aircraft): it is for the low passes. Two octaves of the
  shader's noise, not aero-3's four from a texture, and no normal or roughness part.
- **Building colours (past aero-3):** built (`--facades 0` for aero-3's white model; never under
  `--look aero3`). Inside the sharper imagery's square a roof takes the satellite's own colour
  for its plot, and the walls take it half mixed with one of five wall colours picked from the
  shade the mesh already carries. Outside the square, or with `--sharp 0`, a building takes a
  wall colour and one of four roof colours. The mesh and the lamps are unchanged.
  No window grid by day: a 3 m window is under a pixel from the orbit.
- **Sharper ground (past aero-3):** built (`--sharp 0` turns it off; never under `--look aero3`).
  One 4096 px image of zoom-13 imagery, about 78 km square around the pin at 19 m a pixel (the
  near patch is 38 m), with the sea and the roads painted in. The ground's shader uses it inside
  that square, faded at the rim, and fetches it only there. The load time is not stated: the
  last timing (2026-12-07) ran on a Mac under heavy load from other work and read 3 to 6 s in
  the default look; the other looks were not timed (the flags did not reach the runs). Unmeasured on a Pi: the load time,
  the 85 MB of texture, and the frame cost.
- **Roads in the day ground:** built (maps.ts paintRoads; `--paint-roads 0` for the bare
  imagery). OSM roads are stroked into the near imagery at load, so they cost nothing per
  frame. The road mask's sodium glow (nightGround's ROAD_GLOW) is built: the same strokes in
  white are the near lights texture's alpha, 0 wherever no road runs, so the far ring and
  `--paint-roads 0` glow nowhere; the shader adds the sodium where NASA's radiance is lit, in
  patches of about 430 m. The patches' noise is the shader's, not maps.ts noise2: not pinned.
