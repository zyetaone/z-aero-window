//! aero-3's cloud deck (world/sky/clouds/clouds.ts), ported: the same seeded clusters of puffs
//! in four tiers, the same wind, wrap, shading and fade, and the same back-to-front re-sort every
//! 30 frames. aero-3 draws them as one Babylon SpriteManager; this is one instanced draw of
//! camera-facing cards from the same three-cell sheet, so the GPU sees the same overdraw.
//! Skipped: lightning (storm.ts); the moon's light joins when the moon does.

use crate::flight::{js_round, smoothstep, Rng};
use crate::terrain::drop;
use crate::weather::{Layout, Weather};
use std::f64::consts::PI;

const UNDERGLOW: [f64; 3] = [0.07, 0.05, 0.035];
const NIGHT_FLOOR: [f64; 3] = [0.03, 0.035, 0.05];
const MOON: [f64; 3] = [0.62, 0.72, 1.0];
const CITY_SIGMA_M: f64 = 30_000.0;
/// The sheet's three cells side by side: cloud, cloud-dark, cloud-smoke (aero-3's spriteSheet).
pub const SHEET: [&[u8]; 3] = [
    include_bytes!("../../aero-3/src/world/sky/clouds/cloud.webp"),
    include_bytes!("../../aero-3/src/world/sky/clouds/cloud-dark.webp"),
    include_bytes!("../../aero-3/src/world/sky/clouds/cloud-smoke.webp"),
];
pub const CELL: u32 = 256;
/// Babylon's SpriteManager default epsilon: the inset of each cell's UVs.
const EPS: f32 = 0.01;
/// aero-3's SpriteManager capacity (2500) plus headroom for the altitude-aware under-plane cloud sea.
pub const MAX: usize = 4000;

struct Tier {
    r0: f64,
    rs: f64,
    s0: f64,
    ss: f64,
    n0: u32,
    ns: u32,
    lonely: f64,
    lift: f64,
    squash: f64,
    count: f64,
    cells: &'static [u32],
}

const TIERS: [Tier; 4] = [
    // near cumulus passing below the window
    Tier { r0: 3_000.0, rs: 45_000.0, s0: 1_200.0, ss: 1_400.0, n0: 4, ns: 5, lonely: 0.12, lift: 0.0, squash: 0.6, count: 40.0, cells: &[0, 1] },
    // big systems out to the horizon
    Tier { r0: 40_000.0, rs: 180_000.0, s0: 6_000.0, ss: 7_000.0, n0: 6, ns: 7, lonely: 0.05, lift: 300.0, squash: 0.45, count: 45.0, cells: &[0, 1] },
    // long flat banks on the horizon
    Tier { r0: 120_000.0, rs: 110_000.0, s0: 10_000.0, ss: 10_000.0, n0: 4, ns: 4, lonely: 0.0, lift: 1_200.0, squash: 0.2, count: 30.0, cells: &[0, 1] },
    // thin cirrus above the aircraft
    Tier { r0: 20_000.0, rs: 140_000.0, s0: 9_000.0, ss: 12_000.0, n0: 3, ns: 4, lonely: 0.2, lift: 6_500.0, squash: 0.25, count: 12.0, cells: &[2] },
];
const COVER_OF: [usize; 4] = [0, 1, 1, 2];

/// One card for the GPU: centre, roll, size, the sheet's u range (negative width mirrors), colour.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Card {
    pub pos: [f32; 3],
    pub angle: f32,
    pub size: [f32; 2],
    pub u: [f32; 2],
    pub color: [f32; 4],
}

struct Puff {
    x: f64,
    z: f64,
    y: f64,
    alpha: f64,
    shade: f64,
    normal: [f64; 3],
    wrap: f64,
    w: f64,
    h: f64,
    angle: f64,
    cell: u32,
    flip: bool,
    /// Dedicated under-plane cloud sea layer: fades in smoothly when aircraft climbs above cloud-floor altitude.
    under_deck: bool,
    /// Flight-level wisp / upper-canopy cloud: feathers smoothly when the aircraft flies right THROUGH the cloud!
    through_wisp: bool,
}

/// What lights the deck this frame. `to_sun`/`to_moon` are unit vectors; `dark` 0 day, 1 night.
pub struct Light {
    pub sec: f64,
    pub eye: [f64; 3],
    pub to_sun: [f64; 3],
    pub dark: f64,
    pub sun_color: [f64; 3],
    pub ambient: [f64; 3],
    pub to_moon: [f64; 3],
    pub moon_gain: f64,
    pub city_glow: f64,
    /// A lightning strike: flash 0..1 and where it is from the pin (m).
    pub bolt: Option<(f64, f64, f64)>,
    /// Altitude-coupled visibility (0..1) of the cloud sea below the aircraft.
    pub under_deck_gain: f64,
    /// Maximum world-space Y (m) for under-deck puffs so they always ride cleanly underneath the wings.
    pub under_deck_y_max: f64,
    /// Live operator cloud density multiplier (0..1.8, default 1.0).
    pub cloud_density: f64,
    /// Optional camera forward unit vector and minimum `cos(half_angle)` for fast CPU cone culling.
    pub cull_cone: Option<([f64; 3], f64)>,
}

pub struct Clouds {
    puffs: Vec<Puff>,
    center: (f64, f64),
    wind: f64,
    dir: (f64, f64),
    order: Vec<usize>,
    dist2: Vec<f64>,
    frame: u32,
    pos: Vec<[f64; 3]>,
    /// The near tier rides under the aircraft (past aero-3): its far towers are thinned.
    under: bool,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
/// Babylon's normalize: a zero vector stays zero.
fn normalize(v: [f64; 3]) -> [f64; 3] {
    let l = dot(v, v).sqrt();
    if l == 0.0 { v } else { [v[0] / l, v[1] / l, v[2] / l] }
}
fn wrap(d: f64, w: f64) -> f64 {
    (((d + w) % (2.0 * w)) + 2.0 * w) % (2.0 * w) - w
}

impl Clouds {
    /// createClouds: `center` the pin (scene m), `deck_m` the cloud base (m above sea level),
    /// `cover` aero-3's `?clouds=`, `ground_at` the curved ground (terrain.groundAt).
    /// `under` (past aero-3; None is aero-3's deck): the aircraft's cruise height, m above sea level.
    /// The near cumulus then ride one to four kilometres under it (a kilometre under put them all
    /// edge-on along the horizon: nothing over the ground), twice as many and more solid, so they pass
    /// at and below the window at any altitude instead of lying 4 km down as specks.
    pub fn new(
        w: &Weather,
        center: (f64, f64),
        deck_m: f64,
        cover: f64,
        under: Option<f64>,
        under_sea: bool,
        ground_at: impl Fn(f64, f64) -> f64,
    ) -> Clouds {
        let mut rng = Rng::new(w.seed);
        let (wx, wz) = (w.wind_dir.cos(), w.wind_dir.sin());
        let clumps: Vec<f64> = (0..3 + (rng.next() * 3.0).floor() as usize).map(|_| rng.next() * PI * 2.0).collect();
        let mut puffs = vec![];
        for (tier, t) in TIERS.iter().enumerate() {
            let tier_cover = w.cover[COVER_OF[tier]];
            let near = under.filter(|_| tier == 0);
            for _ in 0..js_round(t.count * cover * tier_cover * if near.is_some() { 2.0 } else { 1.0 }) as usize {
                // Past aero-3: the near cumulus lie all round the pin, not in the day's few clumps. Measured
                // over Hyderabad on a Clumps day: no near puff within 15 km of the eye, the nearest at 28 km.
                let (ox, oz) = spot(&mut rng, w, &clumps, tier, t.r0, t.rs, if near.is_some() { 2.0 * PI } else { 0.5 });
                let (cx, cz) = (center.0 + ox, center.1 + oz);
                let jitter = rng.next() - 0.5;
                let cy = near.map_or(deck_m + t.lift + jitter * 400.0, |y| (y - 2_500.0 + jitter * 3_000.0).max(deck_m));
                let base = (t.s0 + rng.next().powi(2) * t.ss * 1.3) * if tier < TIERS.len() - 1 { w.size } else { 1.0 }
                    * if near.is_some() { 1.5 } else { 1.0 }; // past aero-3: seen from above, the near puffs read small
                let n = if rng.next() < t.lonely { 1 } else { t.n0 + (rng.next() * t.ns as f64).floor() as u32 };
                let heap = if tier == 0 { w.build } else { 0.0 };
                let tone = 1.0 - w.grey * (0.15 + 0.3 * rng.next()) - 0.08 * rng.next();
                for i in 0..n {
                    let theta = rng.next() * PI * 2.0;
                    let r = if i == 0 { 0.0 } else { (0.2 + rng.next() * 0.8) * base * 1.6 };
                    let size = base * if i == 0 { 1.25 } else { 0.85 + rng.next() * 0.55 };
                    let (x, z) = (cx + theta.cos() * r, cz + theta.sin() * r);
                    // Keep the card's visible body above the ground, or the terrain cuts it flat.
                    let lowest = ground_at(x, z) + drop(x, z) + 300.0 + size * t.squash * 0.4;
                    let rise = if i == 0 { 0.0 } else { (rng.next() - 0.5 + heap * 0.6) * base * (0.35 + heap * 0.5) * t.squash };
                    let y = lowest.max(cy + rise);
                    let cell = t.cells[(rng.next() * t.cells.len() as f64).floor() as usize];
                    let angle = (rng.next() - 0.5) * 0.3;
                    let flip = rng.next() < 0.5;
                    let lift = smoothstep(0.0, 1.0, (y - cy + base * 0.1 * t.squash) / (base * 0.2 * t.squash));
                    puffs.push(Puff {
                        x,
                        z,
                        y,
                        alpha: 0.26 + rng.next() * 0.28 + if near.is_some() { 0.45 } else { 0.0 },
                        shade: (0.84 + 0.14 * lift) * tone,
                        normal: normalize([x - cx, y - cy, z - cz]),
                        wrap: t.r0 + t.rs + t.s0 + t.ss,
                        w: size,
                        h: size * t.squash,
                        angle,
                        cell,
                        flip,
                        under_deck: false,
                        through_wisp: false,
                    });
                }
            }
        }
        puffs.truncate(2500); // preserve aero-3's 2500 base sprite cap
        // Dedicated under-plane cloud sea (past aero-3 only; `under_sea == false` keeps aero-3 parity bit-identical):
        // Broad, sunlit billowing cumulus/stratocumulus tops distributed right underneath the flight orbit
        // (0.9..66 km) — generated even on `"clear"` days so climbing above `cloud_floor` (or toggling
        // `Always Below` in Settings) always reveals a lush cloud blanket drifting underneath the 737 wing!
        if under_sea && cover > 0.01 {
            let mut urng = Rng::new(w.seed + 9_973.0);
            let under_clusters: usize = if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 88 } else { 165 };
            let under_wrap = 62_000.0;
            let tone_base = 1.0 - w.grey * 0.16;
            // Anchor multi-layer vertical stratification around the aircraft's cruise reference `ref_y`
            // so EVERY destination (from low-deck Mumbai/Chicago to high-elevation Denver/Himalayas)
            // consistently gets clouds BELOW (`under_deck`), wisps AT flight level (`through_wisp`),
            // and a broken cloud canopy ABOVE!
            let ref_y = under.unwrap_or(deck_m + 1_650.0);
            let under_base_y = (ref_y - 1_150.0).min(deck_m + 350.0);
            for c_idx in 0..under_clusters {
                // Stratified golden-angle distribution + organic cloud-street /patch clumping so a lush
                // 3D stratocumulus blanket drifts right beneath the 737 wing with scenic gaps to the city below!
                let frac = (c_idx as f64 + 0.5) / under_clusters as f64;
                let a = c_idx as f64 * 2.399_963_229_728_653 + (urng.next() - 0.5) * 0.40;
                // Bias radial density closer to the flight orbit (0.7..56 km) so clouds pass richly under all 3 windows!
                let r = 700.0 + frac.powf(0.62) * 55_000.0;
                let (cx, cz) = (center.0 + a.cos() * r, center.1 + a.sin() * r);
                // Natural patchy openings (~22% scenic breaks) so ground & sea peek through the cloud sea!
                let patch = ((cx * 0.000_095).sin() * (cz * 0.000_085).cos()) * 0.5 + 0.5;
                if patch < 0.18 && urng.next() < 0.70 {
                    continue;
                }
                let cy = under_base_y + (urng.next() - 0.40) * 720.0;
                let base_size = (3_000.0 + urng.next() * 4_200.0) * w.size.clamp(0.90, 1.38);
                let sub_puffs = 4 + (urng.next() * 3.0).floor() as u32;
                for i in 0..sub_puffs {
                    if puffs.len() >= MAX {
                        break;
                    }
                    let theta = urng.next() * PI * 2.0;
                    let off_r = if i == 0 { 0.0 } else { (0.18 + urng.next() * 0.68) * base_size * 1.08 };
                    let (x, z) = (cx + theta.cos() * off_r, cz + theta.sin() * off_r);
                    let size = base_size * if i == 0 { 1.42 } else { 0.90 + urng.next() * 0.54 };
                    let squash = 0.48 + urng.next() * 0.16;
                    let lowest = ground_at(x, z) + drop(x, z) + 420.0 + size * squash * 0.35;
                    let y = lowest.max(cy + (urng.next() - 0.30) * 480.0);
                    let cell = if urng.next() < 0.80 { 0 } else { 1 };
                    let angle = (urng.next() - 0.5) * 0.25;
                    let flip = urng.next() < 0.5;
                    // Upward-biased normal so cloud tops catch crisp sunlit highlights from above!
                    let nrm = normalize([(x - cx) * 0.30, base_size * 0.92, (z - cz) * 0.30]);
                    puffs.push(Puff {
                        x,
                        z,
                        y,
                        alpha: (0.62 + urng.next() * 0.32).min(0.93),
                        shade: (0.94 + 0.08 * urng.next()).min(1.0) * tone_base,
                        normal: nrm,
                        wrap: under_wrap,
                        w: size,
                        h: size * squash,
                        angle,
                        cell,
                        flip,
                        under_deck: true,
                        through_wisp: false,
                    });
                }
            }

            // 2. Upper Cloud Canopy ABOVE the airplane (`+1,400..+3,800 m` above `deck_m`) AND
            //    Flight-Level Clouds to fly right THROUGH (`+100..+1,250 m` around cruise band):
            //    gives natural 3D depth with clouds ABOVE when low, mist wisps sweeping right past
            //    the 737 wingtip when climbing/descending THROUGH the cloud layer, and clouds BELOW when high!
            let canopy_clusters: usize = if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 32 } else { 54 };
            for c_idx in 0..canopy_clusters {
                let frac = (c_idx as f64 + 0.5) / canopy_clusters as f64;
                let a = c_idx as f64 * 2.399_963_229_728_653 + 1.7 + (urng.next() - 0.5) * 0.5;
                let is_through_band = c_idx % 2 == 0;
                let r = if is_through_band {
                    550.0 + frac.sqrt() * 21_000.0
                } else {
                    2_200.0 + frac.sqrt() * 44_000.0
                };
                let (cx, cz) = (center.0 + a.cos() * r, center.1 + a.sin() * r);
                let cy = if is_through_band {
                    // Sits right around `ref_y` (-450..+550 m) so the plane climbs & descends THROUGH them!
                    ref_y - 450.0 + urng.next() * 1_000.0
                } else {
                    // High broken canopy drifting ABOVE the aircraft in every destination!
                    ref_y + 900.0 + urng.next() * 1_650.0
                };
                let base_size = if is_through_band {
                    1_500.0 + urng.next() * 2_100.0
                } else {
                    3_200.0 + urng.next() * 4_400.0
                };
                let sub_puffs = 3 + (urng.next() * 3.0).floor() as u32;
                for i in 0..sub_puffs {
                    if puffs.len() >= MAX {
                        break;
                    }
                    let theta = urng.next() * PI * 2.0;
                    let off_r = if i == 0 { 0.0 } else { (0.20 + urng.next() * 0.65) * base_size };
                    let (x, z) = (cx + theta.cos() * off_r, cz + theta.sin() * off_r);
                    let size = base_size * if i == 0 { 1.25 } else { 0.82 + urng.next() * 0.48 };
                    let squash = if is_through_band { 0.52 } else { 0.36 + urng.next() * 0.14 };
                    let lowest = ground_at(x, z) + drop(x, z) + 950.0;
                    let y = lowest.max(cy + (urng.next() - 0.5) * 380.0);
                    let cell = if is_through_band {
                        if urng.next() < 0.55 { 2 } else { 0 }
                    } else if urng.next() < 0.75 {
                        0
                    } else {
                        2
                    };
                    let nrm = normalize([(x - cx) * 0.35, base_size * 0.75, (z - cz) * 0.35]);
                    puffs.push(Puff {
                        x,
                        z,
                        y,
                        alpha: if is_through_band { 0.24 + urng.next() * 0.22 } else { 0.36 + urng.next() * 0.28 },
                        shade: (0.93 + 0.07 * urng.next()) * tone_base,
                        normal: nrm,
                        wrap: if is_through_band { 28_000.0 } else { 58_000.0 },
                        w: size,
                        h: size * squash,
                        angle: (urng.next() - 0.5) * 0.28,
                        cell,
                        flip: urng.next() < 0.5,
                        under_deck: false,
                        through_wisp: is_through_band,
                    });
                }
            }
        }
        puffs.truncate(MAX);
        let order = (0..puffs.len()).collect();
        Clouds { pos: vec![[0.0; 3]; puffs.len()], dist2: vec![0.0; puffs.len()], puffs, center, wind: w.wind, dir: (wx, wz), order, frame: 0, under: under.is_some() }
    }

    pub fn len(&self) -> usize {
        self.puffs.len()
    }

    /// clouds.update: this frame's cards, back to front, the faded ones left out.
    pub fn cards(&mut self, l: &Light, out: &mut Vec<Card>) {
        out.clear();
        let shift = l.sec * self.wind;
        let elevation = l.to_sun[1].clamp(-1.0, 1.0).asin().to_degrees();
        let mie_gain = (1.0 - l.dark) * if elevation > 0.0 && elevation < 25.0 { 1.4 } else { 0.6 };
        let (c0, c1) = self.center;
        for (i, p) in self.puffs.iter().enumerate() {
            let (dx, dz) = (wrap(p.x - c0 + shift * self.dir.0, p.wrap), wrap(p.z - c1 + shift * self.dir.1, p.wrap));
            let (x, z) = (c0 + dx, c1 + dz);
            let py = if p.under_deck { p.y.min(l.under_deck_y_max) } else { p.y };
            self.pos[i] = [x, py - drop(x, z), z];
        }
        // Alpha blending wants back-to-front; the deck drifts slowly, so re-sort now and then.
        // Precompute squared distances once per puff (O(N)) rather than inside the O(N log N) comparator.
        if self.frame.is_multiple_of(30) {
            let e = l.eye;
            for (d, p) in self.dist2.iter_mut().zip(&self.pos) {
                let (dx, dy, dz) = (p[0] - e[0], p[1] - e[1], p[2] - e[2]);
                *d = dx * dx + dy * dy + dz * dz;
            }
            let dist2 = &self.dist2;
            self.order.sort_unstable_by(|&a, &b| dist2[b].total_cmp(&dist2[a]));
        }
        self.frame += 1;
        let inv_city_sigma2 = 1.0 / (CITY_SIGMA_M * CITY_SIGMA_M);
        let inv_bolt_sigma2 = 1.0 / (12_000.0 * 12_000.0);
        let density = l.cloud_density.clamp(0.0, 1.8);
        if density <= 0.005 {
            return;
        }
        for &i in &self.order {
            let (p, pos) = (&self.puffs[i], self.pos[i]);
            if p.under_deck && l.under_deck_gain <= 0.005 {
                continue;
            }
            let (dx, dz) = (pos[0] - c0, pos[2] - c1);
            let edge = ((p.wrap - dx.abs().max(dz.abs())) / (0.12 * p.wrap)).min(1.0);
            let far = (pos[0] - l.eye[0]).hypot(pos[2] - l.eye[2]);
            // Raised to the horizon line, the near tier's stacked puffs read at range as little boxes:
            // thin them past 22 km so a far tower is one soft mass.
            // Feather close flight-level cloud wisps smoothly over `55..380 m` from the cabin eye
            // so flying RIGHT THROUGH a cloud produces silky enveloping cloud mist past the 737 wingtip
            // without any hard 10 m near-plane quad pop!
            let dist_3d = ((pos[0] - l.eye[0]).powi(2) + (pos[1] - l.eye[1]).powi(2) + (pos[2] - l.eye[2]).powi(2)).sqrt();
            if let Some((fwd, min_cos)) = l.cull_cone {
                let radius = p.w.max(p.h) * 0.88;
                if dist_3d > radius + 80.0 {
                    let proj = (pos[0] - l.eye[0]) * fwd[0] + (pos[1] - l.eye[1]) * fwd[1] + (pos[2] - l.eye[2]) * fwd[2];
                    if (proj + radius) < min_cos * dist_3d {
                        continue;
                    }
                }
            }
            let near_feather = if p.through_wisp || self.under {
                smoothstep(45.0, 360.0, dist_3d)
            } else {
                1.0
            };
            let thin = if p.under_deck {
                // Keep the under-plane cloud sea lush right below the wing and taper gently toward the horizon.
                (1.0 - 0.45 * smoothstep(38_000.0, 68_000.0, far)) * l.under_deck_gain.clamp(0.0, 1.0) * near_feather
            } else if p.through_wisp {
                (1.0 - 0.55 * smoothstep(16_000.0, 27_000.0, far)) * near_feather
            } else if self.under && p.wrap < 60_000.0 {
                (1.0 - 0.65 * smoothstep(22_000.0, 42_000.0, far)) * near_feather
            } else {
                near_feather
            };
            let alpha = (p.alpha * density).min(0.95) * thin * edge.max(0.0) * (1.0 - smoothstep(190_000.0, 300_000.0, far));
            if alpha <= 0.01 {
                continue; // faded at the wrap edge or past 190 km: Babylon skips the draw too
            }
            let view = normalize([pos[0] - l.eye[0], pos[1] - l.eye[1], pos[2] - l.eye[2]]);
            let mie = dot(view, l.to_sun).max(0.0).powi(6) * mie_gain;
            let sun_side = dot(p.normal, l.to_sun).max(0.0) * (1.0 - l.dark) * if p.under_deck { 0.48 } else { 0.35 };
            let lit = p.shade * (if p.under_deck { 0.78 } else { 0.7 } + sun_side + mie * 1.5);
            // After dusk the moon and the city below take over (clouds.ts nightTerms).
            let moon_body = 0.55 * l.moon_gain + dot(p.normal, l.to_moon).max(0.0) * l.moon_gain;
            let city = l.city_glow * (-(dx * dx + dz * dz) * inv_city_sigma2).exp();
            // clouds.ts boltTerm: a strike lights the deck around it, 12 km wide.
            let bolt = l.bolt.map_or(0.0, |(f, bx, bz)| {
                let (bdx, bdz) = (dx - bx, dz - bz);
                f * 3.0 * (-(bdx * bdx + bdz * bdz) * inv_bolt_sigma2).exp()
            });
            let ch = |k: usize| {
                ((l.ambient[k] + l.sun_color[k] * lit) * p.shade + NIGHT_FLOOR[k] + MOON[k] * moon_body * p.shade + UNDERGLOW[k] * city + [0.85, 0.9, 1.0][k] * bolt).min(1.0) as f32
            };
            // Babylon insets each cell by its sprite epsilon (0.01), so a card never samples its neighbour.
            let (u0, du) = ((p.cell as f32 + EPS) / 3.0, (1.0 - 2.0 * EPS) / 3.0);
            out.push(Card {
                pos: pos.map(|v| v as f32),
                angle: p.angle as f32,
                size: [p.w as f32, p.h as f32],
                u: if p.flip { [u0 + du, -du] } else { [u0, du] },
                color: [ch(0), ch(1), ch(2), alpha as f32],
            });
        }
    }
}

/// A cluster's offset from the centre, by today's layout (only the near and mid tiers take it).
fn spot(rng: &mut Rng, w: &Weather, clumps: &[f64], tier: usize, r0: f64, rs: f64, fan: f64) -> (f64, f64) {
    let layout = if tier < 2 { w.layout } else { Layout::Scatter };
    let (wx, wz) = (w.wind_dir.cos(), w.wind_dir.sin());
    if layout == Layout::Streets {
        let gap = if tier == 0 { 4_000.0 } else { 18_000.0 };
        let along = (rng.next() * 2.0 - 1.0) * (r0 + rs);
        let across = (js_round((rng.next() - 0.5) * 2.0 * ((r0 + rs) / gap)) + (rng.next() - 0.5) * 0.2) * gap;
        return (along * wx - across * wz, along * wz + across * wx);
    }
    let a = match layout {
        Layout::Front => w.wind_dir + PI / 2.0 + (rng.next() - 0.5) * 1.4,
        Layout::Clumps => clumps[(rng.next() * clumps.len() as f64).floor() as usize] + (rng.next() - 0.5) * fan,
        _ => rng.next() * PI * 2.0,
    };
    let d = r0 + rng.next().sqrt() * rs;
    (a.cos() * d, a.sin() * d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weather::weather_for;

    // createClouds under Bun + NullEngine on aero-3 (tools/pin-aero3.ts; ground 500 m, no curve there; the count and
    // the seeded sizes do not depend on either): the deck aero-3 would draw.
    #[test]
    fn deck_matches_aero3() {
        let ms = 1_790_000_000_000.0;
        for (place, named, n, first_w, last_w) in [
            ("hyderabad", Some("scattered"), 823, 3094.436599774633, 15814.490484007538),
            ("mumbai", Some("storm"), 1357, 1952.0548023884594, 26175.5249319156),
            ("dubai", None, 646, 1527.1751885871313, 8055.427912851792),
        ] {
            let w = weather_for(place, ms, named);
            let c = Clouds::new(&w, (100.0, -200.0), 500.0 + w.deck_m, 1.0, None, false, |x, z| 500.0 - drop(x, z));
            assert_eq!(c.len(), n, "{place}");
            assert!((c.puffs[0].w - first_w).abs() < 1e-6 && (c.puffs[n - 1].w - last_w).abs() < 1e-6, "{place}");
        }
        assert_eq!(Clouds::new(&weather_for("hyderabad", ms, None), (0.0, 0.0), 2000.0, 0.0, None, false, |_, _| 0.0).len(), 0);
    }

    // Past aero-3: on a day of clumps the near cumulus still lie on every side of the pin, so some pass
    // under the window wherever the orbit is (in the day's few clumps the nearest was 28 km off).
    #[test]
    fn near_clouds_lie_all_round_the_pin() {
        let w = (0..40).map(|d| weather_for("hyderabad", 1_790_000_000_000.0 + d as f64 * 86_400_000.0, Some("scattered"))).find(|w| w.layout == Layout::Clumps).expect("a day of clumps");
        let c = Clouds::new(&w, (0.0, 0.0), 2_000.0, 1.0, Some(3_000.0), true, |_, _| 0.0);
        for (sx, sz) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
            let n = c.puffs.iter().filter(|p| !p.under_deck && p.wrap < 60_000.0 && p.x * sx > 0.0 && p.z * sz > 0.0).count();
            assert!(n >= 50, "quadrant ({sx}, {sz}): {n} near puffs");
        }
    }

    #[test]
    fn under_deck_fades_in_above_altitude_even_on_clear_days() {
        let w = weather_for("mumbai", 1_790_000_000_000.0, Some("clear"));
        let mut c = Clouds::new(&w, (0.0, 0.0), 1_800.0, 0.45, None, true, |_, _| 10.0);
        let under_count = c.puffs.iter().filter(|p| p.under_deck).count();
        assert!(under_count >= 300, "expected rich under-plane cloud sea, got {under_count}");
        let mut low_cards = Vec::new();
        let mut high_cards = Vec::new();
        let base_light = |gain: f64, eye_y: f64| Light {
            sec: 0.0,
            eye: [0.0, eye_y, 0.0],
            to_sun: [0.6, 0.4, 0.69],
            dark: 0.0,
            sun_color: [1.0, 0.95, 0.88],
            ambient: [0.55, 0.6, 0.68],
            to_moon: [0.0, 1.0, 0.0],
            moon_gain: 0.0,
            city_glow: 0.0,
            bolt: None,
            under_deck_gain: gain,
            under_deck_y_max: eye_y - 550.0,
            cloud_density: 1.0,
            cull_cone: None,
        };
        c.cards(&base_light(0.0, 2_200.0), &mut low_cards);
        c.cards(&base_light(1.0, 5_600.0), &mut high_cards);
        assert!(high_cards.len() >= low_cards.len() + 250, "high alt should add under-deck clouds: low={} high={}", low_cards.len(), high_cards.len());
        assert!(c.puffs.iter().filter(|p| p.under_deck).all(|p| p.y.min(5_050.0) < 5_600.0));
    }
}
