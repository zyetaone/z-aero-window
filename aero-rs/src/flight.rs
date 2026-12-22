//! aero-3's flight, ported line for line: places.ts (PLACES), path.ts (pathFor) and the seed
//! from plan.ts. Pure in (seed, second), like the original, so a pinned second is a pinned scene.
//! If aero-3's path changes, this file is the one to re-port.

use std::f64::consts::PI;

pub const RAD: f64 = PI / 180.0;
pub const DWELL_SEC: f64 = 600.0;
const ORBIT_M: f64 = 9000.0;

/// places.ts PLACES' ids, for a blind-drag departure.
pub const PLACE_IDS: [&str; 9] = ["hyderabad", "mumbai", "dubai", "dallas", "phoenix", "las_vegas", "denver", "chicago_midway", "himalayas"];

/// [lat, lon, ground elevation m, orbit radius m] at each place's pin (places.ts).
pub fn place(id: &str) -> Option<(f64, f64, f64, f64)> {
    Some(match id {
        "hyderabad" => (17.4435, 78.3772, 500.0, ORBIT_M),
        "mumbai" => (19.076, 72.8777, 10.0, ORBIT_M),
        "dubai" => (25.15, 55.19, 5.0, 13_000.0),
        "dallas" => (32.7767, -96.797, 150.0, ORBIT_M),
        "phoenix" => (33.4352, -112.0101, 340.0, ORBIT_M),
        "las_vegas" => (36.1699, -115.1398, 620.0, ORBIT_M),
        "denver" => (39.8561, -104.6737, 1600.0, ORBIT_M),
        "chicago_midway" => (41.7868, -87.7522, 190.0, ORBIT_M),
        "himalayas" => (27.9881, 86.925, 5000.0, 24_000.0),
        _ => return None,
    })
}

/// A place's composition (places.ts MOODS): night glow, cloud base shift, cloud count, dust, window pitch.
pub struct Mood {
    pub glow: f64,
    pub deck_m: f64,
    pub cover: f64,
    pub pitch_deg: f64,
    pub dust: f64,
}

pub fn mood(id: &str) -> Mood {
    let (glow, deck_m, cover, pitch_deg, dust) = match id {
        "hyderabad" => (1.0, 0.0, 1.0, -2.0, 0.18),
        "mumbai" => (1.0, -800.0, 1.2, 1.0, 0.28),
        "dubai" => (1.25, -500.0, 0.8, 2.0, 0.22),
        "dallas" => (1.0, 0.0, 1.0, -2.0, 0.15),
        "phoenix" => (0.9, 800.0, 0.6, -1.0, 0.3),
        "las_vegas" => (1.25, 600.0, 0.6, -1.0, 0.2),
        "denver" => (1.0, 1200.0, 0.9, 0.0, 0.05),
        "chicago_midway" => (1.0, -900.0, 1.15, 1.0, 0.08),
        "himalayas" => (0.7, 3000.0, 0.9, -4.0, 0.0),
        _ => (1.0, 0.0, 1.0, 0.0, 0.1),
    };
    Mood { glow, deck_m, cover, pitch_deg, dust }
}

/// JS Math.round: halves go up, also below zero.
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

pub fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// JS ToInt32 bits of a double: what `^` and `Math.imul` see in math.ts.
pub fn bits(x: f64) -> u32 {
    x.trunc().rem_euclid(4_294_967_296.0) as u32
}

/// math.ts `hash` (lowbias32) to [0, 1).
pub fn hash(n: f64) -> f64 {
    let mut n = bits(n);
    n ^= n >> 16;
    n = n.wrapping_mul(0x7feb352d);
    n ^= n >> 15;
    n = n.wrapping_mul(0x846ca68b);
    n ^= n >> 16;
    n as f64 / 4_294_967_296.0
}

/// math.ts `mulberry32`: the seeded stream the clouds (and later the city) are laid out from.
pub struct Rng(u32);
impl Rng {
    pub fn new(seed: f64) -> Rng {
        Rng(bits(seed))
    }
    pub fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b79f5);
        let s = self.0;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        (t ^ (t >> 14)) as f64 / 4_294_967_296.0
    }
}

/// math.ts `noise1`: smooth 1D value noise in [0, 1).
pub fn noise1(seed: f64, x: f64) -> f64 {
    let i = x.floor();
    let t = x - i;
    let lattice = |k: f64| hash((bits(seed) ^ (bits(k) as i32).wrapping_mul(0x27d4eb2d) as u32) as f64);
    let (a, b) = (lattice(i), lattice(i + 1.0));
    a + (b - a) * t * t * (3.0 - 2.0 * t)
}

/// math.ts `noise2`: smooth 2D value noise in [0, 1) (untiled: period 0).
pub fn noise2(seed: f64, x: f64, y: f64) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let [u, v] = [x - i, y - j].map(|t| t * t * (3.0 - 2.0 * t));
    let at = |a: f64, b: f64| hash((bits(seed) ^ bits(a).wrapping_mul(0x27d4eb2d) ^ bits(b).wrapping_mul(0x165667b1)) as f64);
    let top = at(i, j) + (at(i + 1.0, j) - at(i, j)) * u;
    let bottom = at(i, j + 1.0) + (at(i + 1.0, j + 1.0) - at(i, j + 1.0)) * u;
    top + (bottom - top) * v
}

/// math.ts `fbm`, four octaves, untiled.
pub fn fbm(seed: f64, x: f64, y: f64) -> f64 {
    let (mut sum, mut total) = (0.0, 0.0);
    for o in 0..4 {
        let (k, w) = (2f64.powi(o), 0.5 / 2f64.powi(o));
        sum += noise2(seed + o as f64, x * k, y * k) * w;
        total += w;
    }
    sum / total
}

const SPEED_M_S: f64 = 230.0;
const CLIMB_M: f64 = 350.0;
const BANDS: [(f64, f64); 3] = [(0.25, 3_500.0), (0.45, 6_500.0), (0.3, 10_000.0)];
const STEP_M: f64 = 2_000.0;
const BANK_GAIN: f64 = 0.25;
pub const SEAT_PITCH: f64 = 7.0 * RAD;

pub struct Pose {
    pub x: f64,
    pub z: f64,
    pub climb_m: f64,
    pub heading: f64,
    pub bank: f64,
    pub look: f64,
}

pub struct Track {
    seed: f64,
    orbit_m: f64,
    natural_dir: f64,
    dir: f64,
    theta_offset: f64,
    phase: f64,
    aspect: f64,
    cos_t: f64,
    sin_t: f64,
    pub cruise_m: f64,
    step: f64,
}

/// A place's name for the blind's 16 letters, centred: codes 1..26 for A..Z, 0 a space
/// (places.ts placeName: 'chicago_midway' reads 'chicago midway').
pub fn label(id: &str) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    let n = id.len().min(16);
    for (i, c) in id.bytes().take(16).enumerate() {
        let k = (16 - n) / 2 + i;
        out[k / 4][k % 4] = if c.is_ascii_alphabetic() { (c.to_ascii_uppercase() - b'A' + 1) as f32 } else { 0.0 };
    }
    out
}

/// places.ts slotAt: which 10-minute visit a wall-clock second is in.
pub fn slot_at(wall_sec: f64) -> f64 {
    (wall_sec.max(0.0) / DWELL_SEC).floor()
}

/// places.ts destinationAt: the city the whole wall is over at `wall_sec`: the day's Fisher-Yates
/// order of the rotation, the same on every pane, another tomorrow.
pub fn destination_at(wall_sec: f64) -> &'static str {
    let mut order = ["hyderabad", "mumbai", "dubai", "dallas", "phoenix", "denver", "las_vegas", "chicago_midway"];
    let mut rng = Rng::new((wall_sec.max(0.0) / 86_400.0).floor() * 7919.0);
    for i in (1..order.len()).rev() {
        order.swap(i, (rng.next() * (i + 1) as f64).floor() as usize);
    }
    order[slot_at(wall_sec) as usize % order.len()]
}

/// plan.ts: the visit's seed from its slot and the place's ground.
pub fn track_at(wall_sec: f64, ground_m: f64, orbit_m: f64) -> Track {
    let slot = (wall_sec / DWELL_SEC).floor();
    let seed = (hash(slot * 0x2545f491u32 as f64 + ground_m) * 2f64.powi(31)).floor();
    path_for(seed, orbit_m)
}

pub fn path_for(seed: f64, orbit_m: f64) -> Track {
    let dir = if hash(seed) < 0.5 { 1.0 } else { -1.0 };
    let tilt = hash(seed + 3.0) * PI;
    let mut band = hash(seed + 4.0);
    let cruise = BANDS.iter().find(|(w, _)| { band -= w; band < 0.0 }).map_or(BANDS[2].1, |b| b.1);
    Track {
        seed,
        orbit_m,
        natural_dir: dir,
        dir,
        theta_offset: 0.0,
        phase: hash(seed + 1.0) * 2.0 * PI,
        aspect: 1.0 + 0.3 * hash(seed + 2.0),
        cos_t: tilt.cos(),
        sin_t: tilt.sin(),
        cruise_m: cruise * (0.85 + 0.3 * hash(seed + 5.0)),
        step: (2.0 * hash(seed + 6.0) - 1.0) * STEP_M,
    }
}

impl Track {
    /// Current orbit direction mode: `"left"` (port window, flying left->right, `dir > 0`) or
    /// `"right"` (starboard window, flying right->left, `dir < 0`).
    pub fn dir_name(&self) -> &'static str {
        if self.dir > 0.0 { "left" } else { "right" }
    }

    /// Smoothly set orbit direction (`None` = natural visit dir, `Some("left")` = +1 port/fly-right,
    /// `Some("right")` = -1 starboard/fly-left) at flight second `at_fsec` without jumping `(x, z)` or `climb_m`.
    pub fn set_dir_mode(&mut self, mode: Option<&str>, at_fsec: f64) {
        let target = match mode {
            Some("left") => 1.0,
            Some("right") => -1.0,
            _ => self.natural_dir,
        };
        if (target - self.dir).abs() > 1e-6 {
            self.theta_offset += (self.dir - target) * at_fsec * SPEED_M_S / self.orbit_m;
            self.dir = target;
        }
    }

    /// Offset from the pin, m (x east, z north).
    fn at(&self, sec: f64) -> (f64, f64) {
        let theta = self.phase + self.theta_offset + self.dir * sec * SPEED_M_S / self.orbit_m;
        let r = self.orbit_m * (1.0 + 0.06 * (3.0 * theta + self.phase).sin());
        let (ex, ez) = (r * self.aspect * theta.cos(), r * theta.sin());
        (ex * self.cos_t - ez * self.sin_t, ex * self.sin_t + ez * self.cos_t)
    }

    /// Scenic S-curving path (used in default `aero-rs` look): weaves smoothly inward toward the
    /// city core and outward toward the horizon so the aircraft executes genuine coordinated inward
    /// AND outward turns while keeping the passenger seated on their fixed window side (`-self.dir`)!
    fn at_scenic(&self, sec: f64, weave_on: bool) -> (f64, f64) {
        let theta = self.phase + self.theta_offset + self.dir * sec * SPEED_M_S / self.orbit_m;
        let r = if weave_on {
            // S-curve radial modulation creates alternating concave (inward turn) and convex (outward turn) arcs!
            let s3 = (3.0 * theta + self.phase).sin();
            let s5 = (5.0 * theta + self.phase * 1.7 + 1.1).sin();
            self.orbit_m * (1.0 + 0.12 * s3 + 0.19 * s5)
        } else {
            self.orbit_m * (1.0 + 0.06 * (3.0 * theta + self.phase).sin())
        };
        let (ex, ez) = (r * self.aspect * theta.cos(), r * theta.sin());
        (ex * self.cos_t - ez * self.sin_t, ex * self.sin_t + ez * self.cos_t)
    }

    pub fn pose(&self, sec: f64) -> Pose {
        let ((x0, z0), (x, z), (x1, z1)) = (self.at(sec - 1.0), self.at(sec), self.at(sec + 1.0));
        let (h0, h1) = ((x - x0).atan2(z - z0), (x1 - x).atan2(z1 - z));
        let turn = (h1 - h0).sin().atan2((h1 - h0).cos());
        let max_bank = 10.0 * RAD;
        let bank = ((SPEED_M_S * turn / 9.81).atan() * BANK_GAIN).clamp(-max_bank, max_bank);
        let t = sec.rem_euclid(DWELL_SEC) / DWELL_SEC;
        let climb_m = self.step * (t * t * (3.0 - 2.0 * t) - 0.5)
            + CLIMB_M * (2.0 * PI * sec / (2.0 * DWELL_SEC) + self.phase).sin()
            + 150.0 * (2.0 * noise1(self.seed, sec / 240.0) - 1.0);
        let sweep = 18.0 * RAD * (2.0 * PI * sec.rem_euclid(DWELL_SEC) / DWELL_SEC).cos();
        let side = if turn != 0.0 { turn.signum() } else { self.dir };
        Pose { x, z, climb_m, heading: (x1 - x0).atan2(z1 - z0), bank, look: side * 90.0 * RAD + sweep }
    }

    /// Aerodynamically coordinated scenic pose:
    /// - Passenger stays on their physical cabin side (`window_side = -self.dir`: port `-1` when `dir > 0`, starboard `+1` when `dir < 0`).
    /// - Coordinated roll angle `bank = atan(V * ω / g) * 0.58` comes directly from true path turn rate `ω`
    ///   (smoothed over ±2.5 s for realistic airliner roll inertia):
    ///   * Turning INWARD toward the window (`window_side * bank > 0`): wing dips down -> window sees MORE GROUND!
    ///   * Turning AWAY from the window (`window_side * bank < 0`): wing rises up -> window sees MORE SKY!
    pub fn pose_scenic(&self, sec: f64, ride_on: bool) -> Pose {
        let dt = 2.5;
        let ((x0, z0), (x, z), (x1, z1)) = (self.at_scenic(sec - dt, ride_on), self.at_scenic(sec, ride_on), self.at_scenic(sec + dt, ride_on));
        let (h0, h1) = ((x - x0).atan2(z - z0), (x1 - x).atan2(z1 - z));
        let turn_rate = (h1 - h0).sin().atan2((h1 - h0).cos()) / dt;
        let max_bank = 21.0 * RAD;
        let bank = if ride_on {
            ((SPEED_M_S * turn_rate / 9.81).atan() * 0.58).clamp(-max_bank, max_bank)
        } else {
            0.0
        };
        let t = sec.rem_euclid(DWELL_SEC) / DWELL_SEC;
        let climb_m = self.step * (t * t * (3.0 - 2.0 * t) - 0.5)
            + CLIMB_M * (2.0 * PI * sec / (2.0 * DWELL_SEC) + self.phase).sin()
            + 150.0 * (2.0 * noise1(self.seed, sec / 240.0) - 1.0);
        let sweep = 14.0 * RAD * (2.0 * PI * sec.rem_euclid(DWELL_SEC) / DWELL_SEC).cos();
        let window_side = -self.dir.signum();
        Pose { x, z, climb_m, heading: (x1 - x0).atan2(z1 - z0), bank, look: window_side * 90.0 * RAD + sweep }
    }
}

/// The flying on top of the path (past aero-3): over each visit the aircraft comes down through the
/// near cloud layer and climbs back above it, nose following the climb, and now and then rolls into
/// a held bank, which tips a side window toward the ground or the sky. From the visit seed and the
/// wall second, so three panes fly it together. Pitch positive is nose down, as the ride's.
pub struct Manoeuvre {
    pub bank: f64,
    pub pitch: f64,
    pub climb_m: f64,
}

pub fn manoeuvre(seed: f64, sec: f64) -> Manoeuvre {
    // One descent and climb a visit (the near cumulus sit 0.3 to 1.7 km under cruise), plus a wander.
    let alt = |s: f64| 2_200.0 * (2.0 * PI * s / DWELL_SEC + hash(seed + 42.0) * 2.0 * PI).sin() + 400.0 * (2.0 * noise1(seed + 41.0, s / 120.0) - 1.0);
    let vz = (alt(sec + 1.0) - alt(sec - 1.0)) / 2.0;
    // Level most of the time; past the knee it rolls in and holds, to 15 degrees.
    let n = 2.0 * noise1(seed + 31.0, sec / 40.0) - 1.0;
    Manoeuvre { bank: n.signum() * smoothstep(0.2, 0.7, n.abs()) * 15.0 * RAD, pitch: -(vz / SPEED_M_S).atan(), climb_m: alt(sec) }
}

/// The airframe under the seat (flight/motion.ts rideAt): pitch and roll in rad, heave in m, all
/// zero-mean. Hashed off the visit seed and the wall second, so three panes bump together.
pub struct Ride {
    pub pitch: f64,
    pub roll: f64,
    pub heave_m: f64,
}

pub fn ride_at(seed: f64, sec: f64, turbulence: f64, alt_m: f64) -> Ride {
    const BREATH: f64 = 0.08 * RAD;
    const WINDOW: f64 = 12.0;
    const RATE: f64 = 0.3;
    const BUMP: f64 = 0.9 * RAD;
    const BUMP_SEC: f64 = 1.5;
    const HEAVE_M: f64 = 4.0;
    // Rough air thins to a fifth above 12 km.
    let g = turbulence * (1.0 - 0.8 * smoothstep(8_000.0, 12_000.0, alt_m));
    let n = |k: f64, hz: f64| 2.0 * noise1(seed + k, sec * hz) - 1.0;
    let pitch = 0.35 * RAD * g * (0.6 * n(1.0, 0.12) + 0.3 * n(2.0, 0.37) + 0.1 * n(3.0, 1.1));
    let roll = 0.5 * RAD * g * (0.6 * n(4.0, 0.09) + 0.3 * n(5.0, 0.31) + 0.1 * n(6.0, 0.9));
    let heave_m = HEAVE_M * g * (0.7 * n(7.0, 0.15) + 0.3 * n(8.0, 0.5));
    // A bump: in some 12 s windows, from somewhere inside it, a sharp onset ringing down.
    let w = (sec / WINDOW).floor();
    let draw = hash(((bits(seed) ^ (bits(w) as i32).wrapping_mul(0x27d4eb2d) as u32) as i32) as f64);
    let t = sec - w * WINDOW - hash(seed + w) * (WINDOW - BUMP_SEC);
    let bump = if draw < RATE * g && (0.0..BUMP_SEC).contains(&t) {
        let sign = if draw < RATE * g * 0.5 { 1.0 } else { -1.0 };
        sign * BUMP * g * (-3.0 * t).exp() * (14.0 * t).sin() * (1.0 - (-8.0 * t).exp())
    } else {
        0.0
    };
    Ride {
        pitch: pitch + bump + BREATH * (2.0 * std::f64::consts::PI * sec / 22.0).sin(),
        roll: roll + 0.4 * bump,
        heave_m: heave_m + bump / BUMP * HEAVE_M,
    }
}

/// main.ts's aircraft: heading, then the ride's pitch, then bank less the ride's roll
/// (Babylon's RotationYawPitchRoll is yaw × pitch × roll).
pub fn aircraft(heading: f64, bank: f64, ride_pitch: f64, ride_roll: f64) -> glam::DQuat {
    glam::DQuat::from_rotation_y(heading) * glam::DQuat::from_rotation_x(ride_pitch) * glam::DQuat::from_rotation_z(-bank + ride_roll)
}

#[cfg(test)]
mod tests {
    #[test]
    fn manoeuvre_crosses_the_cloud_layer_smoothly() {
        let m: Vec<_> = (0..6000).map(|i| super::manoeuvre(1234.0, 5e8 + i as f64 * 0.1)).collect();
        assert!(m.iter().any(|m| m.climb_m < -1_700.0) && m.iter().any(|m| m.climb_m > 300.0));
        assert!(m.iter().all(|m| m.bank.abs() <= 15.01 * super::RAD && m.pitch.abs() < 8.0 * super::RAD));
        assert!(m.iter().any(|m| m.bank.abs() > 8.0 * super::RAD) && m.iter().any(|m| m.bank == 0.0));
        // No jumps: a roll rate under 5 deg/s (an airliner's) and under 40 m/s of climb, frames 0.1 s apart.
        assert!(m.windows(2).all(|w| (w[1].bank - w[0].bank).abs() < 0.5 * super::RAD && (w[1].climb_m - w[0].climb_m).abs() < 4.0));
    }

    // tools/pin-time.ts: aero-3's slotAt and destinationAt over 60 wall seconds.
    #[test]
    fn label_spells_every_place() {
        for id in super::PLACE_IDS {
            let l = super::label(id);
            let text: String = l.iter().flatten().map(|&c| if c == 0.0 { ' ' } else { (b'a' + c as u8 - 1) as char }).collect();
            assert_eq!(text.trim(), id.replace('_', " "));
        }
        assert_eq!(super::label("dubai")[1], [0.0, 4.0, 21.0, 2.0]); // centred: 5 spaces, then D U B
    }

    #[test]
    fn rotation_matches_aero3() {
        let ids = ["hyderabad", "mumbai", "dubai", "dallas", "phoenix", "denver", "las_vegas", "chicago_midway"];
        let rows: &[[f64; 3]] = &include!("../tools/pin-time.slot.in");
        for r in rows {
            assert_eq!(super::slot_at(r[0]), r[1]);
            assert_eq!(super::destination_at(r[0]), ids[r[2] as usize], "at {}", r[0]);
        }
    }

    use super::*;

    // Values from aero-3's math.ts under Bun, so the port cannot drift silently.
    #[test]
    fn hash_matches_js() {
        assert_eq!(hash(0.0), 0.0);
        assert!((hash(1.0) - 0.40834908187389374).abs() < 1e-15, "{}", hash(1.0));
    }

    // `bun -e` on aero-3: pathFor(12345, 9000).cruiseM and .pose(100).
    #[test]
    fn path_matches_aero3() {
        let t = path_for(12345.0, ORBIT_M);
        let p = t.pose(100.0);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} vs {b}");
        close(t.cruise_m, 6821.872100967449);
        close(p.x, 140.29738386177542);
        close(p.z, -9232.6864029901);
        close(p.climb_m, -633.4465754687104);
        close(p.heading, -1.7159780913673652);
        close(p.bank, 0.0676113436777164);
        close(p.look, 1.7278759594743862);
    }

    // rideAt under Bun (aero-3 src/flight/motion.ts): calm, rough, thinned at 11 km, and mid-bump.
    #[test]
    fn ride_matches_aero3() {
        for [seed, sec, g, alt, pitch, roll, heave] in [
            [123456789.0, 1790000000.25, 1.0, 6500.0, 0.004954123759968692, -0.004489510928158641, 1.8546548050663563],
            [987654321.0, 1790000437.6, 2.0, 6500.0, 0.01623832390465966, 0.009835101264768033, 3.452270295992271],
            [5.0, 12.3, 0.6, 11000.0, -0.00045054907499147615, 0.0008650526234411659, -0.023080404607170337],
            [424242.0, 1790000011.2999892, 2.0, 6500.0, -0.00491996968080488, -0.0023031123681055126, -5.486834490247408],
        ] {
            let r = ride_at(seed, sec, g, alt);
            for (got, want) in [(r.pitch, pitch), (r.roll, roll), (r.heave_m, heave)] {
                assert!((got - want).abs() < 1e-9, "{seed} {sec}: {got} vs {want}");
            }
        }
    }

    #[test]
    fn set_dir_mode_flips_direction_without_position_jump() {
        let mut t = path_for(12345.0, ORBIT_M);
        let at_sec = 1_790_000_123.45;
        let p0 = t.pose(at_sec);
        let orig_dir = t.dir_name();
        let flipped = if orig_dir == "left" { "right" } else { "left" };
        t.set_dir_mode(Some(flipped), at_sec);
        assert_eq!(t.dir_name(), flipped);
        let p1 = t.pose(at_sec);
        assert!((p1.x - p0.x).abs() < 1e-5, "x jumped: {} vs {}", p1.x, p0.x);
        assert!((p1.z - p0.z).abs() < 1e-5, "z jumped: {} vs {}", p1.z, p0.z);
        assert!((p1.climb_m - p0.climb_m).abs() < 1e-9);
        // Window side (sign of sin(look)) flips between port (-1) and starboard (+1):
        assert_ne!(p0.look.sin() < 0.0, p1.look.sin() < 0.0);
        // Flipping back to Auto (`None`) at a later second also preserves exact `(x, z)` continuity!
        let later = at_sec + 42.0;
        let p2 = t.pose(later);
        t.set_dir_mode(None, later);
        assert_eq!(t.dir_name(), orig_dir);
        let p3 = t.pose(later);
        assert!((p3.x - p2.x).abs() < 1e-5 && (p3.z - p2.z).abs() < 1e-5);
    }

    #[test]
    fn scenic_pose_banks_both_inward_to_ground_and_outward_to_sky() {
        let t = path_for(12345.0, ORBIT_M);
        let mut max_inward = 0.0f64;
        let mut min_outward = 0.0f64;
        for i in 0..600 {
            let p = t.pose_scenic(i as f64 * 1.5, true);
            let win_side = if p.look.sin() < 0.0 { -1.0 } else { 1.0 };
            // Positive `inward_dip` means wing dips toward ground; negative means wing lifts toward sky!
            let inward_dip = win_side * p.bank;
            max_inward = max_inward.max(inward_dip);
            min_outward = min_outward.min(inward_dip);
        }
        assert!(max_inward > 10.0 * RAD, "must bank inward toward ground (>10°): {:.1}°", max_inward.to_degrees());
        assert!(min_outward < -6.0 * RAD, "must also turn & bank outward toward sky (<-6°): {:.1}°", min_outward.to_degrees());
    }
}
