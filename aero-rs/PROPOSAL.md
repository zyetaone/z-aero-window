# Wall, admin, touch and ops: proposal (2026-12-04)

**Status: a proposal. Nothing here is built.** Every finding comes from reading code in this
session. Nothing was tested on a Pi, on a touchscreen or in a browser.

## Scope

- **In:** aero-3's server, admin page, wall protocol, kiosk ops and gestures; the same surfaces on
  the Rust pane (aero-rs); where a Rust pane would plug into `deploy/pi`; packages.
- **Out:** aero-1 and aero-2 (a peer session has work in progress there), and the look of the picture.

## Findings

1. **There is no web framework to remove.** `aero-3/server.ts` is one Bun file with no framework,
   two HTML pages and four runtime dependencies. The duplication is in the contracts, not the stack.
2. **The wall contract is written twice and has drifted.** `aero-3/src/ops/wall.ts` defines the
   push: place, weather, clock, alt, scale, six gains, audio list, video, mode.
   `aero-rs/src/wall.rs` reads all of it except **scale, the glow gain and video**, and drops those
   silently. An operator who pushes a video to a Rust pane gets no picture and no error.
3. **A Rust pane has no ops path.** No file under `deploy/` or `.github/` names aero-rs. The units
   are `aero-app`, `aero-kiosk`, `aero-xserver` and `aero-updater`. `aero-3/src/ops/kiosk.ts` gives
   the browser pane a reload budget, a wedge check, an fps report and thermal shedding. aero-rs
   reports fps and panics; `meter.rs` reads the temperature but nothing sheds on it.
   Not read: whether `aero-updater.sh` or `health-check.sh` could restart a pane that is not Chromium.
4. **Touch is off on wall panes in both renderers, on purpose** (one pane's slider would split the
   wall). What exists:
   - aero-3, lone pane: a HUD (`cabin/hud.ts`: time slider, light gains, place picker), drag the
     blind down for a new city, tap for the clock.
   - aero-3, any pane: hold the glass 15 s for a QR code to `/admin` (`cabin/cabin.ts`).
   - aero-rs, lone pane: blind drag, tap, hold to run the day. No HUD and no QR. Its finger router
     is unit-tested but has never met a touchscreen.
5. **Settings live in four places:** about thirty URL parameters (`aero-3/src/flight/params.ts`),
   the Rust pane's command-line flags, the wall push, and the data directory names in the
   environment. Only the push is validated. The shared names mostly agree, but nothing checks that.
6. **The admin page is one flat form.** Six gains are number inputs, the playlist is typed text and
   the fleet table is read-only. The token is typed per push and never stored, which is right.
7. **Packages.** Every open Dependabot alert is on the aero-1 and aero-2 manifests; none is on
   aero-3 or aero-rs. aero-3 leaves `@types/bun` at `latest`. The apps are coupled through data:
   aero-3 and aero-rs read tiles and models from `../aero-2/`, and aero-rs compiles in
   `aero-3/src/world/sky/star-catalogue.ts`. Deleting either older app breaks the newer ones.

## Direction

Add no web technology. Hold both panes and the admin page to the one contract that already works
(the versioned wall push), and give the Rust pane the browser pane's ops floor before it goes near
a wall.

## Top three changes

1. **One wall-push fixture, two test suites.** A checked-in JSON file of valid and invalid pushes,
   read by `bun test` (parsePush) and `cargo test` (wall.rs). Then the Rust pane honours scale and
   glow, and either plays or visibly refuses video.
   *Done when* a push with every field set either changes the Rust pane or shows in its status note.
2. **An ops floor for the Rust pane.** Read `/run/aero/thermal.json` and shed bloom, haze and
   resolution as kiosk.ts does; exit when wedged so systemd restarts it; a unit and
   `install.sh --app aero-rs`; a fleet heartbeat.
   *Done when* one Pi rides out forced heat and a pulled network cable.
3. **The same admin form with native controls.** `<input type="range">` for the gains, a checklist
   built from the media library in place of the typed playlist, three `<fieldset>`s (scene, light,
   media), and the fields each pane ignored shown in the fleet table. No framework, no new packages.
   *Done when* a push from a phone changes a pane and the token is still never stored.
   These ideas come from reading the page's code, not from using it.

## Not proposed

- **A framework, a socket layer or a settings store.** Panes poll one versioned JSON document with
  a lead time. That is why a reloaded pane rejoins the wall.
- **Touch on wall panes.** The phone, reached through the QR code, is the wall's remote. The only
  touch change proposed is the QR hold on the Rust pane.
- **One schema for URL parameters and flags.** A table of matching names in the README is enough
  until a third renderer exists.

## Open questions

1. **Which renderer survives?** The Pi bench has not run. Changes 1 and 2 matter only if the Rust
   pane goes on a wall. Change 3 is worth doing either way.
2. **What does the fleet run today?** `origin/release` is at the aero-3 cutover fix and
   `deploy/README.md` describes cutting over one Pi at a time; the project `CLAUDE.md` still says
   aero-1. No Pi was checked.
3. **Does a Rust pane need video?** It is the only dropped field that is real work (decoding).
4. **Admin token and thermal shed on a fresh install.** Older session notes record both as broken.
   Neither was re-tested.
5. **Moonlight strength and the daylight contrast curve.** Neither was compared with an aero-3
   frame. Both are for your eye.

## Milestones (each waits for a go-ahead)

| # | Milestone | Check |
|---|---|---|
| 1 | Pi bench, on site | fps for both renderers under `--look aero3`; decides 2 and 4 |
| 2 | Wall fixture; Rust pane honours or reports every field | both test suites pass on the one file |
| 3 | Admin page with native controls | a phone push changes a pane |
| 4 | Rust pane ops floor and deploy unit | one Pi, forced heat and a pulled cable |
| 5 | Packages: pin `@types/bun`, fix or archive aero-1 and aero-2, move shared data out of `aero-2/` | frozen-lockfile install; the Dependabot list |
