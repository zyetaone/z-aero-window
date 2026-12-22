//! aero-rs: the spike that asks whether a native renderer beats aero-3's Babylon-in-Chromium
//! on a Pi 5. Same tiles, same flight path, same ground sizes; fps, CPU and SoC temperature
//! logged once a second. See README.md for the A/B and the pass rule.
//!
//!   aero-rs [--place hyderabad] [--clock 12] [--alt 6500] [--sec <unix s>] [--windowed]
//!           [--aa 0] [--novsync] [--seconds 600] [--csv out.csv]   window (Mac: Metal, Pi: Vulkan/GL)
//!           [--weather scattered] [--clouds 1]       aero-3's ?weather= and ?clouds= (0: no clouds)
//!           [--buildings 0]                          ablation only: aero-3 has no switch for them
//!           [--wing 0] [--seat behind|over|ahead]   aero-3's ?wing=0 and ?seat=
//!           [--audio 0]                              aero-3's ?audio=0: no cabin sound (needs mpv or ffplay)
//!           [--ride 0]                               aero-3's ?ride=0: no turbulence
//!           [--look aero3]                           aero-3's night exactly (default: more lit rooms, darker fields)
//!           [--role left|center|right] [--yaw deg]  aero-3's ?role= (outer panes ±24°) and ?yaw=
//!           [--wall http://<lead-pi>:<port>]         follow aero-3's wall (/api/wall) on the real clock
//!   aero-rs --shot out.png [--place ..] [--clock ..]  one 2560×1080 frame, no window
//!   aero-rs --watch 600 [--csv out.csv]               meter only: run it beside aero-3

mod audio;
mod cache;
mod ephemeris;
mod flight;
mod flyby;
mod haze;
mod lamps;
mod meter;
mod qr;
mod server;
mod stars;
mod terrain;
mod touch_evdev;
mod trees;
mod buildings;
mod clouds;
mod wall;
mod weather;
mod wifi;
mod wing;

use glam::{DQuat, DVec3, Mat4, Vec3, Vec4};
use std::sync::Arc;
use std::time::Instant;
use wgpu::util::DeviceExt;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const FOV_Y: f32 = 45.0 * std::f32::consts::PI / 180.0; // aero-3 main.ts camera.fov

#[derive(Clone)]
struct Args {
    place: String,
    clock: f64,
    alt: Option<f64>,
    sec: f64,
    vsync: bool,
    windowed: bool,
    msaa: u32,
    seconds: Option<f64>,
    csv: Option<String>,
    shot: Option<String>,
    watch: Option<f64>,
    weather: Option<String>,
    clouds: f64,
    buildings: bool,
    /// The pane's yaw off the centre, rad (plan.ts paneYaw), and 3-window parallax tuning.
    yaw: f64,
    yaw_deg: f64,
    seat_spread: f64,
    triptych: bool,
    wall: Option<String>,
    /// The Lights mix (main.ts `mix`): street, building and far lamp groups, and the haze sheet's gain.
    groups: [f64; 3],
    haze_mix: f64,
    /// The night glow's strength (main.ts GLOW 0.35, or the wall's glow gain 0..1).
    glow: f64,
    /// A wall in blind or standby mode: nothing drawn.
    blank: bool,
    /// --look aero3: aero-3's night exactly (for like-for-like shots); default is the brighter city.
    aero3_look: bool,
    /// aero-3's ?ride=: the airframe's pitch, roll and heave in rough air (--ride 0: a still camera).
    ride: bool,
    /// aero-3's ?wing= and ?seat=: the wing out of the window, and which row (else the visit's own).
    wing: bool,
    seat: Option<String>,
    role: Option<String>,
    /// aero-3's ?audio=: the cabin's sound on this pane; the wall's playlist and volume.
    audio: bool,
    /// --paint-roads 0: the ground's imagery as the satellite saw it, no roads drawn in.
    paint_roads: bool,
    /// --sharp 0: no zoom-13 imagery around the pin.
    sharp: bool,
    /// --bloom 0: no night glow or grade (the post pass never runs).
    bloom: bool,
    /// --facades 0: aero-3's white model city, not a wall and roof colour for each building.
    facades: bool,
    tracks: Vec<String>,
    volume: f64,
    ambience: Option<f64>,
    /// plan.ts: with no place pinned a wall pane follows the day's rotation; with no clock pinned
    /// the sun stands where it really does. `live` is this run's answer for the clock.
    follow_place: bool,
    live_clock: bool,
    live: bool,
    /// The wall's mode is "blind" (not standby), or borderless "projection" surface mode.
    blind_mode: bool,
    projection: bool,
    /// The kiosk server on this machine that takes the pane's fps and errors (loopback only there).
    status: Option<String>,
    /// Broadcast a UDP LAN beacon so outer panes (`--wall auto`) find this lead Pi without fixed IPs.
    beacon: bool,
    /// True when locked to a multi-pane wall (`--wall` or `--role`), disabling local keyboard/blind-drag splits.
    wall_locked: bool,
    /// Render resolution divisor (1.0 native .. 3.0 third-res upscaled), from --scale or wall push.
    scale: f64,
    /// Flight & cloud drift speed multiplier (default 1.15 in aero-rs look, 1.0 under --look aero3), and optional orbit dir ("left"|"right").
    speed: f64,
    dir: Option<String>,
    has_cli_override: bool,
    /// Optional built-in HTTP `/admin` & `/api/wall` server port (auto 3000 on `--role center` without `--wall`), and PIN (default `"1234"`).
    serve: Option<u16>,
    pin: Option<String>,
    /// Fullscreen video clip media id pushed by the wall (played via mpv).
    video: Option<String>,
    /// Photographic colour filter preset & custom look controls (live 0 ms GPU update).
    filter: String,
    exposure: f64,
    contrast: f64,
    saturation: f64,
    warmth: f64,
    clarity: f64,
    vignette: f64,
    /// Altitude-aware cloud sea below aircraft ("auto"|"on"|"off"), activation threshold (m AGL), & live density.
    under_clouds: String,
    cloud_floor: f64,
    cloud_density: f64,
    /// Optional periodic auto-randomisation interval (minutes, 0 = off).
    auto_random_min: f64,
    /// Pushable 3D flying elements (`"auto"|"jet"|"birds"|"meteors"|"balloons"|"off"`) & immediate boost sequence.
    flyby: String,
    flyby_seq: u32,
}

const DEFAULT_SPEED: f64 = 1.0;
const DEFAULT_PIN: &str = "1234";
const DEFAULT_CLOUD_FLOOR_M: f64 = 2_750.0;
/// Sentinel value (`22.5` min) representing automatic 15-to-30-minute randomized space rotation!
const DEFAULT_AUTO_RANDOM_MIN: f64 = 22.5;
const SPLASH_PNG: &[u8] = include_bytes!("../../deploy/pi/branding/aero-splash.png");
const BOOT_MIN_SPLASH_SEC: f64 = 1.15;
const BOOT_DISSOLVE_SEC: f32 = 1.10;

/// Compute the next automatic space-rotation dwell duration in seconds:
/// - `22.5` ("15–30m Auto" default): picks uniformly in `15.0 ..= 30.0` minutes (`900 ..= 1800 s`).
/// - Any other positive minute value `m`: exact `m * 60.0` seconds.
fn pick_auto_dwell_sec(auto_random_min: f64, salt: u64) -> f64 {
    if (auto_random_min - DEFAULT_AUTO_RANDOM_MIN).abs() < 0.2 {
        let u = flight::hash((entropy_seed(salt) & 0x7fff_ffff) as f64 + 509.0);
        (15.0 + u * 15.0) * 60.0
    } else {
        (auto_random_min.max(0.5)) * 60.0
    }
}

/// Global serialization gate around `Scene::load` so even if a superseded background `JoinHandle<Scene>`
/// was detached mid-flight, two concurrent `Scene::load` threads never double-allocate ~400 MB of
/// GeoJSON/PNG decode buffers in RAM at once!
static SCENE_LOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fisher-Yates shuffled destination deck so consecutive flights always visit randomized cities
/// without back-to-back repeats, and let `App` pre-warm the next city in background RAM!
struct ShuffledDeck {
    queue: Vec<&'static str>,
}

impl ShuffledDeck {
    fn new(seed: u64, current_place: &str) -> Self {
        let mut d = Self { queue: Vec::with_capacity(flight::PLACE_IDS.len()) };
        d.refill(seed, current_place);
        d
    }

    fn refill(&mut self, seed: u64, current_place: &str) {
        self.queue.clear();
        self.queue.extend_from_slice(&flight::PLACE_IDS);
        let mut rng = flight::Rng::new((seed & 0x7fff_ffff) as f64 + 313.0);
        for i in (1..self.queue.len()).rev() {
            let j = (rng.next() * (i + 1) as f64).floor() as usize % (i + 1);
            self.queue.swap(i, j);
        }
        // `queue.pop()` draws from the back: ensure the first popped card never repeats `current_place`.
        if self.queue.last().copied() == Some(current_place) && self.queue.len() > 1 {
            let last = self.queue.len() - 1;
            self.queue.swap(0, last);
        }
    }

    fn peek_next(&mut self, current_place: &str, salt: &mut u64) -> &'static str {
        if self.queue.is_empty() {
            *salt = salt.wrapping_add(1);
            self.refill(entropy_seed(*salt), current_place);
        }
        if self.queue.last().copied() == Some(current_place) {
            if self.queue.len() > 1 {
                let last = self.queue.len() - 1;
                self.queue.swap(0, last);
            } else {
                self.queue.pop();
                *salt = salt.wrapping_add(1);
                self.refill(entropy_seed(*salt), current_place);
            }
        }
        self.queue.last().copied().unwrap_or("dubai")
    }

    fn pop_next(&mut self, current_place: &str, salt: &mut u64) -> &'static str {
        let _ = self.peek_next(current_place, salt);
        self.queue.pop().unwrap_or("dubai")
    }
}

fn filter_id(name: &str) -> f32 {
    match name {
        "polarized" => 1.0,
        "cinema" => 2.0,
        "vivid" => 3.0,
        "film" | "vintage" => 4.0,
        "cool" | "moonlit" => 5.0,
        "noir" => 6.0,
        "ambient" => 7.0,
        _ => 0.0,
    }
}

/// Generate a coherent randomised flight experience (place, weather, solar clock, altitude, filter & seat)
/// from an entropy seed so every press of `X` / `"Randomise Experience"` feels fresh and scenic.
struct RandomExperience {
    place: String,
    weather: String,
    clock: f64,
    alt: f64,
    filter: String,
    under_clouds: String,
}

fn pick_random_experience(seed_u64: u64, avoid_place: Option<&str>) -> RandomExperience {
    let mut rng = flight::Rng::new((seed_u64 & 0x7fff_ffff) as f64 + 137.0);
    // Pick a fresh destination (avoid repeating the current city when possible).
    let mut place = flight::PLACE_IDS[(rng.next() * flight::PLACE_IDS.len() as f64).floor() as usize % flight::PLACE_IDS.len()];
    if let Some(prev) = avoid_place
        && place == prev
    {
        let idx = flight::PLACE_IDS.iter().position(|&p| p == prev).unwrap_or(0);
        let step = 1 + (rng.next() * (flight::PLACE_IDS.len() - 1) as f64).floor() as usize;
        place = flight::PLACE_IDS[(idx + step) % flight::PLACE_IDS.len()];
    }
    // Coherent scenic weather mix (weighted toward rich clouds/clear/golden skies, occasional storm).
    const WEATHERS: [&str; 8] = ["fair", "scattered", "clear", "towering", "cirrus", "hazy", "overcast", "storm"];
    let weather = WEATHERS[(rng.next() * WEATHERS.len() as f64).floor() as usize % WEATHERS.len()];
    // Curated scenic solar hour buckets: Dawn, Crisp Morning, Natural Afternoon, Golden Hour, Twilight, Starry Night.
    const HOUR_BUCKETS: [(f64, f64); 6] = [
        (6.1, 7.2),   // Dawn
        (8.5, 11.2),  // Crisp morning
        (13.5, 16.4), // Natural afternoon
        (16.9, 18.1), // Golden hour
        (18.6, 19.6), // Blue-hour twilight
        (21.2, 23.6), // Starry night & city lights
    ];
    let (h0, h1) = HOUR_BUCKETS[(rng.next() * HOUR_BUCKETS.len() as f64).floor() as usize % HOUR_BUCKETS.len()];
    let clock = ((h0 + rng.next() * (h1 - h0)) * 20.0).round() / 20.0;
    // Alternate between low scenic city flybys (~2.1-3.1 km) and high above-cloud-deck flights (~4.6-7.6 km).
    let high_above_clouds = rng.next() < 0.48 || place == "himalayas";
    let alt = if place == "himalayas" {
        5_200.0 + (rng.next() * 2_400.0 / 100.0).round() * 100.0
    } else if high_above_clouds {
        4_500.0 + (rng.next() * 3_100.0 / 100.0).round() * 100.0
    } else {
        2_050.0 + (rng.next() * 1_050.0 / 100.0).round() * 100.0
    };
    const FILTERS: [&str; 6] = ["natural", "polarized", "cinema", "vivid", "film", "cool"];
    let filter = FILTERS[(rng.next() * FILTERS.len() as f64).floor() as usize % FILTERS.len()];
    RandomExperience {
        place: place.to_string(),
        weather: weather.to_string(),
        clock,
        alt,
        filter: filter.to_string(),
        under_clouds: "auto".to_string(),
    }
}

fn entropy_seed(salt: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0u64, |d| d.as_nanos() as u64);
    nanos ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt.wrapping_mul(0xBF58_476D_1CE4_E5B9)
}

/// Minimum safe flight clearance (AGL m) per destination so urban & coastal imagery always frames crisply.
fn city_min_agl(place: &str) -> f64 {
    match place {
        "himalayas" => 2_100.0,
        "mumbai" => 2_150.0,
        _ => 1_650.0,
    }
}

/// Default scenic cruise altitude (AGL m) when `--alt` / `/admin` altitude is on Auto (`None`).
fn default_auto_cruise(place: &str, track_cruise_m: f64) -> f64 {
    match place {
        "himalayas" => track_cruise_m.max(5_600.0),
        "mumbai" => (track_cruise_m * 0.58).max(2_750.0),
        _ => (track_cruise_m * 0.54).max(2_250.0),
    }
}

/// Altitude-coupled speed multiplier: calm & unhurried near the ground (~0.80x at <=1.2 km AGL),
/// 1.00x around 2.6 km AGL, and gently brisker high above the clouds (up to ~1.30x at >=8.5 km AGL).
fn altitude_speed_factor(agl_m: f64) -> f64 {
    if agl_m <= 2_600.0 {
        0.95 + 0.20 * flight::smoothstep(1_100.0, 2_600.0, agl_m)
    } else {
        1.15 + 0.35 * flight::smoothstep(2_600.0, 8_500.0, agl_m)
    }
}

fn args() -> Args {
    let v: Vec<String> = std::env::args().collect();
    let get = |k: &str| v.iter().position(|a| a == k).and_then(|i| v.get(i + 1)).cloned();
    let num = |k: &str| get(k).and_then(|s| s.parse::<f64>().ok());
    let is_bench_cli = get("--shot").is_some() || num("--watch").is_some() || num("--seconds").is_some() || get("--csv").is_some() || get("--look").as_deref() == Some("aero3");
    let persisted_role = (!is_bench_cli && get("--role").is_none())
        .then(server::load_persisted_screen_position)
        .flatten();
    let effective_role = get("--role").or_else(|| persisted_role.clone().filter(|r| r != "solo"));
    let auto_serve = get("--shot").is_none() && num("--watch").is_none() && num("--seconds").is_none();
    let serve = num("--serve").map(|p| p as u16).or_else(|| auto_serve.then_some(3000));
    let on_wall_mode = get("--wall").is_some() || effective_role.is_some() || num("--serve").is_some();
    let wall_arg = get("--wall").or_else(|| match effective_role.as_deref() {
        Some("left" | "right") => Some("auto".into()),
        _ => serve.map(|p| format!("http://127.0.0.1:{p}")),
    });
    let standalone_live = !on_wall_mode && get("--clock").is_none() && get("--shot").is_none() && num("--seconds").is_none();
    let triptych = v.iter().any(|a| a == "--triptych");
    let yaw_deg = num("--yaw").unwrap_or(if triptych { 20.0 } else { 22.0 });
    let has_cli_override = ["--place", "--clock", "--weather", "--alt", "--speed", "--dir", "--projection", "--video", "--random", "--filter", "--flyby"]
        .iter()
        .any(|flag| v.iter().any(|arg| arg == flag));
    let random_boot = v.iter().any(|a| a == "--random");
    let rand_exp = random_boot.then(|| pick_random_experience(entropy_seed(1), None));
    let filter = get("--filter")
        .filter(|s| matches!(s.as_str(), "natural" | "polarized" | "cinema" | "vivid" | "film" | "vintage" | "cool" | "moonlit" | "noir" | "ambient"))
        .or_else(|| rand_exp.as_ref().map(|r| r.filter.clone()))
        .unwrap_or_else(|| "natural".into());
    let flyby = get("--flyby")
        .filter(|s| matches!(s.as_str(), "auto" | "jet" | "birds" | "meteors" | "balloons" | "off"))
        .unwrap_or_else(|| "auto".into());
    let is_live_clock = num("--clock").is_none()
        && !random_boot
        && (on_wall_mode || get("--clock").as_deref() == Some("live") || standalone_live);
    let flyby_seq = u32::from(v.iter().any(|a| a == "--flyby-now"));
    Args {
        place: get("--place")
            .or_else(|| rand_exp.as_ref().map(|r| r.place.clone()))
            .unwrap_or_else(|| "hyderabad".into()),
        clock: num("--clock")
            .or_else(|| rand_exp.as_ref().map(|r| r.clock))
            .unwrap_or(12.0),
        // aero-3's ?alt=: cruise in m over the place's ground. Pin it on both halves of an A/B.
        alt: num("--alt").or_else(|| rand_exp.as_ref().map(|r| r.alt)),
        // A slot start for pinned shots/benches; real wall clock for live interactive flights.
        sec: num("--sec").unwrap_or_else(|| if standalone_live { unix_now() } else { 2_983_333.0 * flight::DWELL_SEC }),
        vsync: !v.iter().any(|a| a == "--novsync"),
        windowed: v.iter().any(|a| a == "--windowed"),
        msaa: match num("--aa") {
            Some(0.0) => 1,
            Some(n) => (n as u32).max(1),
            None => if get("--look").as_deref() == Some("aero3") || !cfg!(all(target_os = "linux", target_arch = "aarch64")) { 4 } else { 1 },
        },
        seconds: num("--seconds"),
        csv: get("--csv"),
        shot: get("--shot"),
        watch: num("--watch"),
        weather: get("--weather").or_else(|| rand_exp.as_ref().map(|r| r.weather.clone())),
        clouds: num("--clouds").unwrap_or(1.0),
        buildings: num("--buildings") != Some(0.0),
        // plan.ts ROLE_YAW: the outer two panes look ±yaw_deg off the centre.
        yaw: (match effective_role.as_deref() {
            Some("left") => -yaw_deg.abs(),
            Some("right") => yaw_deg.abs(),
            _ => num("--yaw").unwrap_or(0.0),
        }) * flight::RAD,
        yaw_deg: yaw_deg.abs(),
        seat_spread: num("--seat-spread").unwrap_or(1.0).clamp(0.0, 2.5),
        triptych,
        wall: wall_arg.clone(),
        groups: [1.0; 3],
        haze_mix: 0.12,
        glow: num("--glow").unwrap_or(GLOW).clamp(0.0, 1.0),
        blank: false,
        blind_mode: false,
        projection: v.iter().any(|a| a == "--projection"),
        aero3_look: get("--look").as_deref() == Some("aero3"),
        ride: num("--ride") != Some(0.0),
        wing: num("--wing") != Some(0.0),
        role: effective_role.clone(),
        audio: num("--audio") != Some(0.0) && !matches!(effective_role.as_deref(), Some("left" | "right")),
        bloom: num("--bloom") != Some(0.0),
        facades: num("--facades") != Some(0.0),
        sharp: num("--sharp") != Some(0.0),
        paint_roads: num("--paint-roads") != Some(0.0),
        tracks: vec![],
        volume: 0.6,
        ambience: None,
        seat: get("--seat").filter(|s| ["behind", "over", "ahead"].contains(&s.as_str())),
        follow_place: on_wall_mode && get("--place").is_none() && !random_boot,
        live_clock: is_live_clock,
        live: is_live_clock,
        // --status, else the wall's own server when that is this machine.
        status: get("--status").or_else(|| wall_arg.clone().filter(|w| w.contains("//localhost") || w.contains("//127.0.0.1"))),
        beacon: v.iter().any(|a| a == "--beacon")
            || (matches!(effective_role.as_deref(), Some("center") | None) && serve.is_some() && !is_bench_cli),
        wall_locked: on_wall_mode,
        scale: num("--scale")
            .unwrap_or(if get("--look").as_deref() == Some("aero3") || !cfg!(all(target_os = "linux", target_arch = "aarch64")) { 1.0 } else { 1.20 })
            .clamp(1.0, 3.0),
        speed: num("--speed").unwrap_or(DEFAULT_SPEED).clamp(0.2, 4.0),
        dir: get("--dir").filter(|s| matches!(s.as_str(), "left" | "right")),
        has_cli_override,
        serve,
        pin: {
            let raw = get("--pin").or_else(|| std::env::var("AERO_PIN").ok()).unwrap_or_else(|| DEFAULT_PIN.into());
            (!raw.is_empty() && !raw.eq_ignore_ascii_case("off") && !raw.eq_ignore_ascii_case("none")).then_some(raw)
        },
        video: get("--video"),
        filter,
        exposure: 1.0,
        contrast: 1.0,
        saturation: 1.0,
        warmth: 0.0,
        clarity: 1.0,
        vignette: 1.0,
        under_clouds: rand_exp.as_ref().map_or_else(|| "auto".into(), |r| r.under_clouds.clone()),
        cloud_floor: num("--cloud-floor").unwrap_or(DEFAULT_CLOUD_FLOOR_M).clamp(1_800.0, 8_500.0),
        cloud_density: 1.0,
        auto_random_min: {
            let bench = get("--look").as_deref() == Some("aero3") || num("--seconds").is_some() || get("--csv").is_some() || get("--shot").is_some();
            num("--auto-random")
                .unwrap_or(if bench { 0.0 } else { DEFAULT_AUTO_RANDOM_MIN })
                .clamp(0.0, 120.0)
        },
        flyby,
        flyby_seq,
    }
}

impl Args {
    /// Serialize current config as a `/api/wall`-compatible JSON object for `/admin` hydration & persistence.
    fn to_wall_json(&self) -> String {
        let mode = if self.blind_mode {
            Some("blind")
        } else if self.blank {
            Some("standby")
        } else if self.projection {
            Some("projection")
        } else {
            None
        };
        serde_json::json!({
            "place": if self.follow_place { None } else { Some(self.place.as_str()) },
            "weather": self.weather,
            "clock": if self.live { None } else { Some(self.clock) },
            "alt": self.alt,
            "speed": Some(self.speed),
            "dir": self.dir,
            "wing": Some(self.wing),
            "ride": Some(self.ride),
            "scale": Some(self.scale),
            "yawDeg": Some(self.yaw_deg),
            "seatSpread": Some(self.seat_spread),
            "mode": mode,
            "gains": {
                "street": Some(self.groups[0]),
                "building": Some(self.groups[1]),
                "far": Some(self.groups[2]),
                "haze": Some(self.haze_mix),
                "glow": Some(self.glow),
                "volume": Some(self.volume),
                "ambience": self.ambience,
            },
            "look": {
                "filter": Some(self.filter.as_str()),
                "exposure": Some(self.exposure),
                "contrast": Some(self.contrast),
                "saturation": Some(self.saturation),
                "warmth": Some(self.warmth),
                "clarity": Some(self.clarity),
                "vignette": Some(self.vignette),
                "underClouds": Some(self.under_clouds.as_str()),
                "cloudFloor": Some(self.cloud_floor),
                "cloudDensity": Some(self.cloud_density),
            },
            "autoRandomMin": Some(self.auto_random_min),
            "flyby": Some(self.flyby.as_str()),
            "flybySeq": if self.flyby_seq > 0 { Some(self.flyby_seq as f64) } else { None },
            "media": {
                "audio": self.tracks,
                "video": self.video,
            }
        })
        .to_string()
    }

    /// Apply a wall push onto `self`. When `w.version > 1.0` (an operator `/admin` push or persisted config),
    /// explicit `null` fields in `w` (`place`, `weather`, `clock`, `alt`, `dir`, `mode`) reset to Auto / Live!
    fn with(&self, w: &wall::Wall) -> Args {
        let pushed = w.version > 1.0;
        let yaw_deg = w.yaw_deg.unwrap_or(self.yaw_deg);
        let yaw = match self.role.as_deref() {
            Some("left") => -yaw_deg * flight::RAD,
            Some("right") => yaw_deg * flight::RAD,
            _ => self.yaw,
        };
        Args {
            place: w.place.clone().unwrap_or_else(|| self.place.clone()),
            follow_place: if pushed { w.place.is_none() } else { self.follow_place && w.place.is_none() },
            weather: if pushed { w.weather.clone() } else { w.weather.clone().or_else(|| self.weather.clone()) },
            clock: w.clock.unwrap_or(self.clock),
            live_clock: if pushed { w.clock.is_none() } else { self.live_clock && w.clock.is_none() },
            live: if pushed { w.clock.is_none() } else { self.live && w.clock.is_none() },
            alt: if pushed { w.alt } else { w.alt.or(self.alt) },
            speed: w.speed.unwrap_or(if pushed { DEFAULT_SPEED } else { self.speed }).clamp(0.2, 4.0),
            dir: if pushed { w.dir.clone() } else { w.dir.clone().or_else(|| self.dir.clone()) },
            wing: w.wing.unwrap_or(if pushed { true } else { self.wing }),
            ride: w.ride.unwrap_or(if pushed { true } else { self.ride }),
            yaw,
            yaw_deg,
            seat_spread: w.seat_spread.unwrap_or(self.seat_spread).clamp(0.0, 2.5),
            groups: [w.street.unwrap_or(1.0), w.building.unwrap_or(1.0), w.far.unwrap_or(1.0)],
            haze_mix: w.haze.unwrap_or(0.12),
            glow: w.glow.unwrap_or(GLOW),
            // Only `"standby"` blacks out the 3D renderer; `"blind"` glides the physical window shade smoothly over the live 3D flight!
            blank: w.mode.as_deref() == Some("standby"),
            blind_mode: w.mode.as_deref() == Some("blind"),
            projection: if pushed {
                w.mode.as_deref() == Some("projection") || (w.mode.as_deref() == Some("blind") && self.projection)
            } else {
                w.mode.as_deref() == Some("projection") || (w.mode.is_none() && self.projection)
            },
            tracks: w.audio.clone(),
            volume: w.volume.unwrap_or(if pushed { 0.65 } else { self.volume }),
            ambience: if pushed { w.ambience } else { w.ambience.or(self.ambience) },
            scale: w.scale.unwrap_or(if pushed {
                if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 1.20 } else { 1.0 }
            } else {
                self.scale
            }).clamp(1.0, 3.0),
            video: w.video.clone(),
            filter: w.filter.clone().unwrap_or_else(|| if pushed { "natural".into() } else { self.filter.clone() }),
            exposure: w.exposure.unwrap_or(if pushed { 1.0 } else { self.exposure }).clamp(0.45, 1.80),
            contrast: w.contrast.unwrap_or(if pushed { 1.0 } else { self.contrast }).clamp(0.0, 2.0),
            saturation: w.saturation.unwrap_or(if pushed { 1.0 } else { self.saturation }).clamp(0.0, 2.0),
            warmth: w.warmth.unwrap_or(if pushed { 0.0 } else { self.warmth }).clamp(-1.0, 1.0),
            clarity: w.clarity.unwrap_or(if pushed { 1.0 } else { self.clarity }).clamp(0.35, 2.0),
            vignette: w.vignette.unwrap_or(if pushed { 1.0 } else { self.vignette }).clamp(0.0, 1.5),
            under_clouds: w.under_clouds.clone().unwrap_or_else(|| if pushed { "auto".into() } else { self.under_clouds.clone() }),
            cloud_floor: w.cloud_floor.unwrap_or(if pushed { DEFAULT_CLOUD_FLOOR_M } else { self.cloud_floor }).clamp(1_800.0, 8_500.0),
            cloud_density: w.cloud_density.unwrap_or(if pushed { 1.0 } else { self.cloud_density }).clamp(0.0, 1.8),
            auto_random_min: w.auto_random_min.unwrap_or(self.auto_random_min).clamp(0.0, 120.0),
            flyby: w.flyby.clone().unwrap_or_else(|| if pushed { "auto".into() } else { self.flyby.clone() }),
            flyby_seq: w.flyby_seq.map_or(if pushed { 0 } else { self.flyby_seq }, |v| v.round().max(0.0) as u32),
            ..self.clone()
        }
    }
}

impl Args {
    /// plan.ts planFlight: this run at wall second `sec` under the wall as it stands (None: no push yet).
    fn plan(&self, w: Option<&wall::Wall>, sec: f64) -> Args {
        let mut a = w.map_or_else(|| self.clone(), |w| self.with(w));
        a.sec = sec;
        if a.follow_place && w.is_none_or(|w| w.place.is_none()) {
            a.place = flight::destination_at(sec).into();
        }
        a.live = a.live_clock && w.is_none_or(|w| w.clock.is_none());
        a
    }
}

fn unix_now() -> f64 {
    server::adjusted_unix_sec()
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    sun: [f32; 4],
    look: [f32; 4],
    /// The camera's right and up, world space: the clouds face the camera along them.
    /// up.w: the moon's share of the night's light on the ground (lighting.ts moonlightAt), 0.25..1.
    right: [f32; 4],
    up: [f32; 4],
    screen: [f32; 4],
    /// x latitude rad, y local sidereal angle rad, z stars' gain, w city haze's gain.
    sky: [f32; 4],
    /// The lamp groups' gains: x street, y building, z far towns; w 1 for a blank (blind, standby) wall.
    groups: [f32; 4],
    /// The wing's mount (wing.ts): model to world.
    wing: [[f32; 4]; 4],
    /// The tip lamps: nav rgb (display values), w 1 while the strobe flashes.
    wing_light: [f32; 4],
    /// The cabin over the glass: x the blind (0 open, 1 down), y the solar hour shown, z 1 while the clock shows.
    ui: [f32; 4],
    /// Today's air: x the sunlight's strength (weather.ts sun), y rain on the glass 0..1, z how
    /// overcast the sky is 0..1, w a lightning flash 0..1.
    air: [f32; 4],
    /// To the moon, and its disc's gain (moon.ts); the sun lights its phase.
    moon: [f32; 4],
    /// The place's name on the blind (flight::label).
    label: [[f32; 4]; 4],
    /// Where the wall is leaving while it changes (the blind shows origin, chevron, destination); zeros otherwise.
    origin: [[f32; 4]; 4],
    /// The sharper imagery's place on the ground (terrain.rs close); w 0 without it.
    close: [f32; 4],
    /// Inner z15 (~3.7 m/px) USGS NAIP downtown ring for US destinations; w 0 without it.
    detail: [f32; 4],
    /// Packed 29×29 ISO QR code for `/admin` (`qr[7][1] == 1` when shown on glass).
    qr: [[u32; 4]; 8],
    /// Colour grade knobs: [exposure, contrast, saturation, warmth].
    grade: [f32; 4],
    /// Filter & atmosphere knobs: [filter_id, clarity, vignette, under_deck_gain].
    fx: [f32; 4],
    /// [meteor_gain, continuous_sec, splash_alpha, reserved].
    extra: [f32; 4],
}

/// The scene this run renders: the place, its ground, its flight, its sun.
struct Scene {
    ground: terrain::Ground,
    track: flight::Track,
    ground_m: f64,
    alt: Option<f64>,
    pitch: f64,
    sun: Vec3,
    night: f32,
    weather: weather::Weather,
    clouds: clouds::Clouds,
    buildings: Option<buildings::Buildings>,
    trees: Vec<trees::Tree>,
    lamps: Vec<lamps::Lamp>,
    cards: Vec<clouds::Card>,
    lat: f64,
    lst: f64,
    stars: Vec<stars::Star>,
    haze: (image::RgbaImage, Vec<haze::Vertex>, Vec<u32>),
    yaw: f64,
    yaw_deg: f64,
    seat_spread: f64,
    role_sign: i32,
    on_wall_role: bool,
    baked_seat_z: f64,
    triptych: bool,
    groups: [f64; 3],
    haze_mix: f64,
    glow: f64,
    blank: bool,
    aero3_look: bool,
    ride: bool,
    wing: Option<(Vec<wing::Vertex>, Vec<u32>)>,
    /// The solar hour the sun stands at; a held finger runs it through the day.
    clock: f64,
    /// The clock follows the real sun (no hour pinned); the place and the run's day, for the ephemeris.
    live: bool,
    /// The wall's blind mode: the blind stays down over a black pane, or borderless projection surface mode.
    blind_mode: bool,
    projection: bool,
    show_wing: bool,
    bloom: bool,
    scale: f64,
    speed: f64,
    /// `(anchor_wall_sec, anchor_flight_sec)` so live speed adjustments never teleport the aircraft.
    speed_anchor: (f64, f64),
    /// Damped aircraft altitude (metres in scene space) for seamless ridge & manual altitude transitions.
    smooth_y: std::cell::Cell<Option<f64>>,
    last_sec: std::cell::Cell<Option<f64>>,
    facades: bool,
    place: String,
    lat_deg: f64,
    lon_deg: f64,
    day_ms: f64,
    filter: String,
    exposure: f64,
    contrast: f64,
    saturation: f64,
    warmth: f64,
    clarity: f64,
    vignette: f64,
    under_clouds: String,
    cloud_floor: f64,
    cloud_density: f64,
    flyby: String,
    flyby_seq: u32,
    seen_flyby_seq: std::cell::Cell<u32>,
    flyby_boost_at: std::cell::Cell<Option<f64>>,
    flybys: Vec<flyby::Sprite3D>,
    near_sectors: Vec<SectorSpan>,
    far_sectors: Vec<SectorSpan>,
    bldg_sectors: Vec<SectorSpan>,
    tree_sectors: Vec<SectorSpan>,
    lamp_sectors: Vec<SectorSpan>,
}

impl Scene {
    fn load(a: &Args) -> Scene {
        Self::load_with_mode(a, false)
    }

    fn load_background(a: &Args) -> Scene {
        Self::load_with_mode(a, true)
    }

    fn load_with_mode(a: &Args, background: bool) -> Scene {
        let _load_guard = SCENE_LOAD_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (lat, lon, ground_m, orbit_m) = if a.aero3_look {
            flight::place(&a.place)
        } else {
            flight::scenic_place(&a.place)
        }
        .unwrap_or_else(|| panic!("unknown --place {}", a.place));
        let t = Instant::now();
        let dirs = terrain::Dirs::from_env();
        let is_usa = !a.aero3_look && flight::is_usa_place(&a.place);
        let road_path = {
            let usa_p = dirs.usa_roads.join(format!("{}.geojson", a.place));
            if is_usa && usa_p.exists() {
                usa_p
            } else {
                dirs.roads.join(format!("{}.geojson", a.place))
            }
        };
        let roads = lamps::read_roads(&road_path).unwrap_or_default();
        let focus_off = if a.aero3_look { (0.0, 0.0) } else { flight::scenic_focus_offset(&a.place) };
        let cache_place = (!a.aero3_look && a.sharp).then_some(a.place.as_str());
        let mut ground = terrain::Ground::load_cached(
            &dirs,
            cache_place,
            lat,
            lon,
            focus_off,
            if a.paint_roads { &roads } else { &[] },
            a.sharp && !a.aero3_look,
            !a.aero3_look,
            is_usa,
            background,
        );
        eprintln!("aero-rs: {} ground loaded in {:.2}s{}", a.place, t.elapsed().as_secs_f64(), if background { " (bg)" } else { "" });
        // main.ts: the sky's moment is now, or today at the pinned solar hour.
        let clock = if a.live { ephemeris::solar_hour(a.sec * 1000.0, lon) } else { a.clock };
        let (sun, night) = sun_at(a.sec * 1000.0, lat, lon, clock);
        // plan.ts: today's weather is keyed on the visit's slot start.
        let slot_origin = (a.sec / flight::DWELL_SEC).floor() * flight::DWELL_SEC;
        let slot_ms = slot_origin * 1000.0;
        let weather = weather::weather_for(&a.place, slot_ms, a.weather.as_deref());
        let deck = ground_m + weather.deck_m;
        // Past aero-3: 1.6x the puffs, so the deck reads as a deck under the wing (--look aero3: aero-3's count).
        let mut track = flight::track_at(a.sec, ground_m, orbit_m);
        let init_speed = if a.aero3_look { 1.0 } else { a.speed.clamp(0.2, 4.0) };
        if !a.aero3_look {
            // Anchor initial orbit direction at `slot_origin` so 3 wall Pis booting seconds apart stay 100% phase-locked.
            track.set_dir_mode(a.dir.as_deref(), slot_origin);
        }
        // Over cities, fly lower (~1.6-2.9 km AGL) so 40k 3D buildings & lit streets read clearly;
        // over the Himalayas (8,849 m peaks above a 5,000 m base), fly high (~5.2-6.8 km AGL = 10-11.8 km ASL)!
        let default_cruise = if a.aero3_look {
            track.cruise_m
        } else {
            default_auto_cruise(&a.place, track.cruise_m)
        };
        let cruise = ground_m + a.alt.unwrap_or(default_cruise);
        let clear_sky = !a.aero3_look && weather.name == "clear";
        let cloud_scale = if a.aero3_look { 1.0 } else if clear_sky { 0.60 } else { 1.6 };
        let cloud_under = (!a.aero3_look && !clear_sky).then_some(cruise);
        let cloud_center = (ground.pin.0 + focus_off.0, ground.pin.1 + focus_off.1);
        // Parallel 4-Core Scene Construction (`std::thread::scope` across Pi 5's 4 Cortex-A76 cores!):
        // Core 0: 3D Buildings + Street/Roof/Window Lamps (with out-of-corridor > 52 km lamp pruning!)
        // Core 1: NAIP/Sentinel Vegetation Billboard Trees
        // Core 2: Volumetric Multi-Tier Cumulus & Under-Plane Cloud Deck
        // Core 3: 9,000-Star Celestial Dome + City Night Haze Sheet + 737 Wing glTF
        let bldg_path = {
            let usa_b = dirs.usa_buildings.join(format!("{}.geojson", a.place));
            if is_usa && usa_b.exists() {
                usa_b
            } else {
                dirs.buildings.join(format!("{}.geojson", a.place))
            }
        };
        let slot = (a.sec / flight::DWELL_SEC).floor();
        let side = flight::track_at(a.sec, ground_m, orbit_m).pose(a.sec).look.sin();
        let by_role = match (a.role.as_deref(), side < 0.0) {
            (Some("center"), _) => Some("behind"),
            (Some("left"), _) | (Some("right"), _) => Some("behind"),
            _ => None,
        };
        let seat = if a.triptych {
            "behind".to_string()
        } else {
            a.seat
                .clone()
                .or(by_role.map(String::from))
                .unwrap_or_else(|| {
                    let u = flight::hash(slot * 0x9e3779b1u32 as f64 + 7.0);
                    if a.aero3_look {
                        wing::seat_for(u).into()
                    } else if u < 0.55 {
                        "over".into()
                    } else {
                        "behind".into()
                    }
                })
        };
        let baked_seat_z = wing::seat_z(&seat);
        let role_sign = match a.role.as_deref() {
            Some("left") => -1,
            Some("right") => 1,
            _ => 0,
        };
        let ground_ref = &ground;
        let weather_ref = &weather;
        let roads_ref = &roads;
        let seat_ref = &seat;
        let dirs_ref = &dirs;
        let build_city = || {
            let bldgs = a
                .buildings
                .then(|| buildings::read(&bldg_path))
                .flatten()
                .map(|f| {
                    if a.aero3_look {
                        buildings::build(&f, |lo, la| ground_ref.project(lo, la), |x, z| ground_ref.ground_at(x, z))
                    } else {
                        buildings::build_detailed(&f, |lo, la| ground_ref.project(lo, la), |x, z| ground_ref.ground_at(x, z))
                    }
                });
            let (roofs, windows) = bldgs.as_ref().map_or((&[][..], &[][..]), |b| (&b.roof_lights[..], &b.windows[..]));
            let mut lmp = lamps::build(roads_ref, |lo, la| ground_ref.project(lo, la), |x, z| ground_ref.ground_at(x, z), roofs, &ground_ref.sites(), windows);
            if !a.aero3_look {
                lmp = lamps::coalesce_distant(lmp, (cloud_center.0 as f32, cloud_center.1 as f32));
                lmp.shrink_to_fit();
            }
            (bldgs, lmp)
        };
        let build_trees = || if !a.aero3_look { trees::build(ground_ref, cloud_center) } else { vec![] };
        let build_clouds = || {
            clouds::Clouds::new(weather_ref, cloud_center, deck, a.clouds * cloud_scale, cloud_under, !a.aero3_look, |x, z| ground_ref.ground_at(x, z))
        };
        let build_sky_wing = || {
            let st = if a.aero3_look { stars::build() } else { stars::build_rich() };
            let hz = {
                let (v, i) = haze::sheet(ground_ref.near_size_m(), ground_m);
                (haze::dome(&ground_ref.near.lights), v, i)
            };
            let wg = a.wing.then(|| wing::load(&dirs_ref.models.join("wing.glb"), seat_ref)).flatten();
            (st, hz, wg)
        };

        let ((mut buildings, mut lamps), mut trees, clouds, (stars, haze, wing)) = if background {
            // Single-core gentle pre-warm so active flight never experiences CPU/LPDDR4X contention stutter!
            let cl = build_city();
            std::thread::yield_now();
            let tr = build_trees();
            std::thread::yield_now();
            let cd = build_clouds();
            std::thread::yield_now();
            let sw = build_sky_wing();
            (cl, tr, cd, sw)
        } else {
            std::thread::scope(|s| {
                let h_city = s.spawn(build_city);
                let h_trees = s.spawn(build_trees);
                let h_clouds = s.spawn(build_clouds);
                let h_sky_wing = s.spawn(build_sky_wing);
                (
                    h_city.join().expect("city_lamps"),
                    h_trees.join().expect("trees"),
                    h_clouds.join().expect("clouds"),
                    h_sky_wing.join().expect("sky_wing"),
                )
            })
        };
        // Pre-partition world geometry into 4×4 spatial XZ sectors in parallel so per-frame frustum culling
        // skips ~72% of out-of-view terrain, buildings, trees, and lamps before touching V3D!
        let (near_sectors, far_sectors, bldg_sectors, tree_sectors, lamp_sectors) = if a.aero3_look {
            (vec![], vec![], vec![], vec![], vec![])
        } else {
            let near_v = &ground.near.vertices;
            let near_i = &mut ground.near.indices;
            let far_v = &ground.far.vertices;
            let far_i = &mut ground.far.indices;
            let ns = partition_indexed_sectors(near_v, near_i, |v| v.pos);
            let fs = partition_indexed_sectors(far_v, far_i, |v| v.pos);
            let bs = buildings
                .as_mut()
                .map(|b| partition_indexed_sectors(&b.vertices, &mut b.indices, |v| v.pos))
                .unwrap_or_default();
            let ts = partition_instance_sectors(&mut trees, |t| t.pos, 26.0);
            let ls = partition_instance_sectors(&mut lamps, |l| l.pos, 14.0);
            (ns, fs, bs, ts, ls)
        };
        eprintln!("aero-rs: weather {} ({:?}), {} cloud puffs", weather.name, weather.layout, clouds.len());
        if let Some(b) = &buildings {
            eprintln!("aero-rs: {} buildings, {} vertices, {} lit windows, {} roof lights", b.count, b.vertices.len(), b.windows.len(), b.roof_lights.len());
        }
        if !trees.is_empty() {
            eprintln!("aero-rs: {} trees", trees.len());
        }
        eprintln!("aero-rs: {} roads, {} lamps in all", roads.len(), lamps.len());
        let sky_ms = ephemeris::at_solar_hour(a.sec * 1000.0, lon, clock);
        let lst = stars::sidereal_deg(sky_ms, lon) * flight::RAD;
        match &wing {
            Some((v, _)) => eprintln!("aero-rs: wing, {} seat, {} vertices", seat, v.len()),
            None if a.wing && a.aero3_look => panic!("no wing: {} unreadable (MODELS_DIR, or --wing 0 to run without)", dirs.models.join("wing.glb").display()),
            None if a.wing => eprintln!("aero-rs: warning: wing model {} not found; continuing wingless", dirs.models.join("wing.glb").display()),
            None => {}
        }
        Scene {
            ground,
            track,
            ground_m,
            alt: a.alt,
            pitch: flight::SEAT_PITCH + flight::mood(&a.place).pitch_deg * flight::RAD,
            sun,
            night,
            weather,
            clouds,
            buildings,
            trees,
            lamps,
            cards: Vec::with_capacity(clouds::MAX),
            lat: lat * flight::RAD,
            lst,
            stars,
            haze,
            yaw: a.yaw,
            yaw_deg: a.yaw_deg,
            seat_spread: a.seat_spread,
            role_sign,
            on_wall_role: a.role.is_some(),
            baked_seat_z,
            triptych: a.triptych,
            groups: a.groups,
            haze_mix: a.haze_mix,
            glow: a.glow,
            blank: a.blank,
            aero3_look: a.aero3_look,
            ride: a.ride,
            wing,
            clock,
            live: a.live,
            blind_mode: a.blind_mode,
            projection: a.projection,
            show_wing: a.wing,
            bloom: a.bloom && !a.aero3_look,
            scale: if a.aero3_look { 1.0 } else { a.scale.clamp(1.0, 3.0) },
            speed: init_speed,
            speed_anchor: (slot_origin, slot_origin),
            smooth_y: std::cell::Cell::new(None),
            last_sec: std::cell::Cell::new(None),
            facades: a.facades && !a.aero3_look,
            place: a.place.clone(),
            lat_deg: lat,
            lon_deg: lon,
            day_ms: a.sec * 1000.0,
            filter: a.filter.clone(),
            exposure: a.exposure,
            contrast: a.contrast,
            saturation: a.saturation,
            warmth: a.warmth,
            clarity: a.clarity,
            vignette: a.vignette,
            under_clouds: a.under_clouds.clone(),
            cloud_floor: a.cloud_floor,
            cloud_density: a.cloud_density,
            flyby: a.flyby.clone(),
            flyby_seq: a.flyby_seq,
            seen_flyby_seq: std::cell::Cell::new(0),
            flyby_boost_at: std::cell::Cell::new(None),
            flybys: Vec::with_capacity(flyby::MAX_FLYBY),
            near_sectors,
            far_sectors,
            bldg_sectors,
            tree_sectors,
            lamp_sectors,
        }
    }

    /// Release CPU-side textures and mesh buffers that have already been uploaded to the GPU.
    /// Saves ~200 MB of steady-state RAM per scene on a Raspberry Pi 5.
    fn release_uploaded(&mut self) {
        self.ground.release_uploaded();
        self.buildings = None;
        self.trees.clear();
        self.trees.shrink_to_fit();
        self.lamps.clear();
        self.lamps.shrink_to_fit();
        self.stars.clear();
        self.stars.shrink_to_fit();
        self.haze = (image::RgbaImage::new(0, 0), Vec::new(), Vec::new());
        self.wing = None;
        self.near_sectors = Vec::new();
        self.far_sectors = Vec::new();
        self.bldg_sectors = Vec::new();
        self.tree_sectors = Vec::new();
        self.lamp_sectors = Vec::new();
    }

    /// The moon now (ephemeris.ts moonAt at the sky's moment): to the disc and its gain (moon.ts), and
    /// its light (lighting.ts moonlightAt).
    ///
    /// In default `aero-rs` look, each night is indexed Noon-to-Noon (12:00 -> 00:00 -> 12:00 next day)
    /// so nothing ever flips or re-seeds at `00:00` midnight. If tonight's astronomical moon does not
    /// enter the window's sky band, we place ONE fixed `(ra, dec)` moon on the celestial sphere rotated
    /// by `self.lst` (identical to the stars), so it rises once, arcs smoothly once, and sets once.
    fn moon(&self) -> ([f32; 4], [f64; 3], f64, f64) {
        let now_ms = ephemeris::at_solar_hour(self.day_ms, self.lon_deg, self.clock);
        let m = ephemeris::moon_at(now_ms, self.lat_deg, self.lon_deg);
        let dark = self.dark();

        // Noon-to-Noon local solar night index: constant from 12:00 PM through 00:00 midnight to 12:00 PM next day!
        let local_solar_ms = now_ms + (self.lon_deg / 15.0) * 3_600_000.0;
        let night_index = ((local_solar_ms - 12.0 * 3_600_000.0) / 86_400_000.0).floor();
        // Midnight of THIS Noon-to-Noon night in UTC ms:
        let mid_ms = (night_index + 1.0) * 86_400_000.0 - (self.lon_deg / 15.0) * 3_600_000.0;
        let m_mid = ephemeris::moon_at(mid_ms, self.lat_deg, self.lon_deg);
        let real_ok = (4.0..=21.0).contains(&m_mid.elevation_deg) && m_mid.illumination >= 0.25;

        let (dir, elev_deg, illum) = if self.aero3_look || real_ok {
            (m.dir, m.elevation_deg, m.illumination)
        } else {
            // Peak culmination between -2.0h and +1.5h around tonight's solar midnight (22:00 .. 01:30).
            let peak_offset_h = -2.0 + 3.5 * flight::hash(night_index + 19.0);
            let peak_ms = mid_ms + peak_offset_h * 3_600_000.0;
            let moon_ra = stars::sidereal_deg(peak_ms, self.lon_deg) * flight::RAD;
            // Declination chosen so peak culmination altitude `90° - |lat - dec|` lands at 13.5°..17.0°.
            let peak_el_deg = 13.5 + 3.5 * flight::hash(night_index + 23.0);
            let lat_rad = self.lat;
            let sign = if self.lat_deg >= 0.0 { -1.0 } else { 1.0 };
            let moon_dec = (lat_rad + sign * (90.0 - peak_el_deg) * flight::RAD).clamp(-80.0 * flight::RAD, 80.0 * flight::RAD);
            // Continuous sidereal angle from `now_ms` -> exact same equatorial-to-horizontal transform as `star_vs`:
            let lst = stars::sidereal_deg(now_ms, self.lon_deg) * flight::RAD;
            let h = lst - moon_ra;
            let east = -moon_dec.cos() * h.sin();
            let north = moon_dec.sin() * lat_rad.cos() - moon_dec.cos() * h.cos() * lat_rad.sin();
            let up = moon_dec.sin() * lat_rad.sin() + moon_dec.cos() * h.cos() * lat_rad.cos();
            let d = [east, up, north];
            let el_deg = up.clamp(-1.0, 1.0).asin().to_degrees();
            let dot_sun = (d[0] * self.sun.x as f64 + d[1] * self.sun.y as f64 + d[2] * self.sun.z as f64).clamp(-1.0, 1.0);
            let phase_illum = (0.5 * (1.0 - dot_sun)).clamp(0.35, 0.99);
            (d, el_deg, phase_illum)
        };
        let disc_vis = if self.aero3_look {
            0.25 + 0.75 * dark
        } else {
            (0.22 + 0.78 * dark) * (1.0 - smoothstep(4.0, 18.0, self.elevation_deg()) * 0.65) as f64
        };
        let disc = disc_vis * flight::smoothstep(-1.0, 5.0, elev_deg);
        if std::env::var("AERO_SHOT_MOON").is_ok() {
            eprintln!("aero-rs: moon {:.0} deg up, bearing {:.0} deg, {:.0}% lit", elev_deg, dir[0].atan2(dir[2]).to_degrees(), illum * 100.0);
        }
        let up = illum * flight::smoothstep(-1.0, 12.0, elev_deg);
        let to = DVec3::new(dir[0] * up, dir[1].max(0.0) * up + (1.0 - up), dir[2] * up).normalize_or_zero();
        let share = 0.25 + 0.75 * up;
        ([dir[0] as f32, dir[1] as f32, dir[2] as f32, disc as f32], to.to_array(), 0.4 * dark * share, share)
    }

    /// A storm day's strike at `sec`, if one is lighting the sky.
    fn bolt(&self, sec: f64) -> Option<(f64, f64, f64)> {
        (self.weather.name == "storm").then(|| weather::strike_at(self.weather.seed, sec)).flatten()
    }

    fn set_clock(&mut self, hour: f64) {
        // Advance or rewind `self.day_ms` across `00:00` midnight so scrubbing `23:59 -> 00:01`
        // moves +2 minutes forward into tomorrow instead of jumping -24 hours backward!
        let day_shift = (hour / 24.0).floor();
        if day_shift != 0.0 {
            self.day_ms += day_shift * 86_400_000.0;
        }
        self.clock = hour.rem_euclid(24.0);
        (self.sun, self.night) = sun_at(self.day_ms, self.lat_deg, self.lon_deg, self.clock);
        let sky_ms = ephemeris::at_solar_hour(self.day_ms, self.lon_deg, self.clock);
        self.lst = stars::sidereal_deg(sky_ms, self.lon_deg) * flight::RAD;
    }

    fn base_agl(&self) -> f64 {
        self.alt.unwrap_or_else(|| default_auto_cruise(&self.place, self.track.cruise_m))
    }

    fn effective_speed(&self) -> f64 {
        if self.aero3_look {
            1.0
        } else {
            self.speed * altitude_speed_factor(self.base_agl())
        }
    }

    /// Continuous flight clock anchored to `self.speed_anchor`, coupled to altitude (slower near the ground,
    /// faster high in the sky) without ever jumping on live speed/altitude edits or drifting across 3 wall Pis.
    fn flight_sec(&self, sec: f64) -> f64 {
        if self.aero3_look {
            return sec;
        }
        let base = self.speed_anchor.1 + (sec - self.speed_anchor.0) * self.effective_speed();
        if self.alt.is_none() && self.ride {
            // Analytical integral of the visit's sinusoidal climb wave so auto-flights also slow down in
            // the low-altitude valley and accelerate at the top of the high-sky climb!
            let omega = 2.0 * std::f64::consts::PI / flight::DWELL_SEC;
            let ph = flight::hash(self.weather.seed + 42.0) * 2.0 * std::f64::consts::PI;
            let wave = |t: f64| -(0.14 * self.speed / omega) * (omega * t + ph).cos();
            base + (wave(sec) - wave(self.speed_anchor.0))
        } else {
            base
        }
    }

    fn reanchor_flight(&mut self, anchor_sec: f64) {
        if !self.aero3_look {
            let cur_fsec = self.flight_sec(anchor_sec);
            self.speed_anchor = (anchor_sec, cur_fsec);
        }
    }

    fn set_speed(&mut self, next_speed: f64, anchor_sec: f64) {
        if self.aero3_look {
            return;
        }
        let clamped = next_speed.clamp(0.2, 4.0);
        if (clamped - self.speed).abs() > 1e-4 {
            self.reanchor_flight(anchor_sec);
            self.speed = clamped;
        }
    }

    fn set_alt(&mut self, next_alt: Option<f64>, anchor_sec: f64) {
        if self.alt != next_alt {
            self.reanchor_flight(anchor_sec);
            self.alt = next_alt;
        }
    }

    /// Compute altitude-coupled visibility (0..1) for the cloud sea underneath the aircraft.
    fn under_deck_gain(&self, eye_y: f64) -> f64 {
        if self.aero3_look {
            return 0.0;
        }
        match self.under_clouds.as_str() {
            "off" => 0.0,
            "on" => 1.0,
            _ => {
                // Smoothly bloom the under-plane cloud blanket as the aircraft climbs past `cloud_floor` AGL
                // (default 3,800 m AGL: starts fading in at 3,200 m, lush full cloud sea by 4,700 m).
                let agl = (eye_y - self.ground_m).max(0.0);
                let floor = self.cloud_floor.clamp(1_800.0, 8_500.0);
                flight::smoothstep(floor - 650.0, floor + 950.0, agl)
            }
        }
    }

    /// This frame's cloud cards, lit as aero-3 lights them, back to front, with camera-cone culling.
    fn cards(&mut self, sec: f64, frame: &FrameUniform) -> &[clouds::Card] {
        let fsec = self.flight_sec(sec);
        let (sun, dark) = (self.sun.as_dvec3(), self.night as f64);
        // ponytail: the ground shader's sun tint and a flat sky ambient stand in for the atmosphere's
        // transmitted sun and ambient, which aero-rs does not compute.
        let (_, to_moon, moon_gain, _) = self.moon();
        let warm = (1.0 - sun.y.max(0.0)).powi(5);
        // weather.ts sun: under an overcast or a storm the deck is lit at about half, so it goes grey and heavy.
        let dim = self.weather.sun;
        let sun_color = [1.0, 0.96 + (0.58 - 0.96) * warm, 0.91 + (0.34 - 0.91) * warm].map(|c| c * (1.0 - dark) * dim * dim);
        let eye = frame.eye;
        let eye_y = eye[1] as f64;
        let under_gain = self.under_deck_gain(eye_y);
        let cull_cone = if self.aero3_look {
            None
        } else {
            let right = Vec3::new(frame.right[0], frame.right[1], frame.right[2]);
            let up = Vec3::new(frame.up[0], frame.up[1], frame.up[2]);
            let base_fwd = right.cross(up).normalize_or_zero();
            if self.triptych {
                // 3-pane side-by-side preview renders all 3 windows from one shared cloud deck.
                (base_fwd.length_squared() > 0.5).then_some(([base_fwd.x as f64, base_fwd.y as f64, base_fwd.z as f64], -0.18))
            } else {
                // Single physical display (including `--role left|center|right` on each Pi 5!):
                // steer the culling cone along THIS window's off-axis frustum center ray (`0.46` -> ~62° half-angle)
                // so each Pi culls ~75% of off-screen cloud puffs!
                let slice_shift = if self.on_wall_role { (self.role_sign as f32) * 0.72 } else { 0.0 };
                let pane_ray = (base_fwd + right * slice_shift).normalize_or_zero();
                (pane_ray.length_squared() > 0.5).then_some(([pane_ray.x as f64, pane_ray.y as f64, pane_ray.z as f64], 0.46))
            }
        };
        let light = clouds::Light {
            sec: fsec,
            eye: [eye[0] as f64, eye_y, eye[2] as f64],
            to_sun: sun.to_array(),
            dark,
            sun_color,
            // Raised from 0.3..0.4: the deck read grey beside aero-3's white noon cumulus (smoke shot).
            ambient: [0.55, 0.6, 0.68].map(|c| c * (1.0 - dark) * (0.3 + 0.7 * dim)),
            to_moon,
            moon_gain,
            city_glow: dark * self.weather.lights,
            bolt: self.bolt(sec),
            under_deck_gain: under_gain,
            under_deck_y_max: (eye_y - 520.0).max(self.ground_m + 550.0),
            cloud_density: if self.aero3_look { 1.0 } else { self.cloud_density },
            cull_cone,
        };
        self.clouds.cards(&light, &mut self.cards);
        &self.cards
    }

    fn boost_age(&self, sec: f64) -> f64 {
        if self.flyby_seq != self.seen_flyby_seq.get() {
            self.seen_flyby_seq.set(self.flyby_seq);
            if self.flyby_seq > 0 {
                self.flyby_boost_at.set(Some(sec));
            }
        }
        self.flyby_boost_at.get().map_or(999.0, |t0| (sec - t0).max(0.0))
    }

    /// World-space 3D flying elements (passing airliner + twin contrail + strobes, V-flock birds, scenic balloons)
    /// synchronized across all 3 windows!
    fn flybys(&mut self, sec: f64, center_frame: &FrameUniform) -> &[flyby::Sprite3D] {
        self.flybys.clear();
        if self.aero3_look {
            return &self.flybys;
        }
        let boost_age_s = self.boost_age(sec);
        let right = Vec3::new(center_frame.right[0], center_frame.right[1], center_frame.right[2]);
        let up = Vec3::new(center_frame.up[0], center_frame.up[1], center_frame.up[2]);
        let out_dir = right.cross(up).normalize_or_zero();
        let eye = Vec3::new(center_frame.eye[0], center_frame.eye[1], center_frame.eye[2]);
        let ctx = flyby::Context {
            seed: self.weather.seed,
            sec,
            eye,
            out_dir,
            across_dir: right,
            sun: self.sun,
            night: self.night,
            agl_m: (eye.y - self.ground_m as f32).max(100.0),
            boost_seq: self.flyby_seq,
            boost_age_s,
        };
        flyby::build(Some(self.flyby.as_str()), &ctx, &mut self.flybys);
        &self.flybys
    }

    /// The camera at a wall second for a single pane (`pane`: `None` uses `self.role_sign` & `self.yaw`;
    /// `Some(-1|0|1)` renders Left / Center / Right in `--triptych` side-by-side mode).
    fn frame(&self, sec: f64, w: u32, h: u32) -> FrameUniform {
        self.frame_pane(sec, w, h, None)
    }

    fn frame_pane(&self, sec: f64, w: u32, h: u32, triptych_pane: Option<i32>) -> FrameUniform {
        let aspect = w as f32 / h as f32;
        let fsec = self.flight_sec(sec);
        let p = if self.aero3_look {
            self.track.pose(fsec)
        } else {
            self.track.pose_scenic(fsec, self.ride)
        };
        let (fx, fz) = if self.aero3_look { (0.0, 0.0) } else { flight::scenic_focus_offset(&self.place) };
        let (x, z) = (self.ground.pin.0 + fx + p.x, self.ground.pin.1 + fz + p.z);
        let is_mountain = self.place == "himalayas";
        let fly = self.ride && !self.aero3_look;
        let m = if fly { flight::manoeuvre(self.weather.seed, fsec) } else { flight::Manoeuvre { bank: 0.0, pitch: 0.0, climb_m: 0.0 } };
        let y = if self.aero3_look {
            let floor = self.ground.ground_at(x, z) + 2000.0;
            (self.ground_m + self.alt.unwrap_or(self.track.cruise_m + p.climb_m)).max(floor)
        } else {
            let radar_r = if is_mountain { 2_800.0 } else { 1_100.0 };
            let min_agl = city_min_agl(&self.place);
            let floor = self.ground.safe_ground_around(x, z, radar_r) + min_agl;
            // Smooth multi-layer vertical journey when on Auto Altitude:
            // glides between ~1.77 km (clouds ABOVE + sharp 3D buildings below), climbs gently THROUGH
            // the ~2.5 km cloud-wisp layer, and cruises at ~3.53 km (clouds BELOW + broken canopy above)!
            let layer_wave = 880.0 * (2.0 * std::f64::consts::PI * fsec / 660.0 + self.weather.seed * 0.01).sin();
            let base_cruise = if is_mountain {
                default_auto_cruise(&self.place, self.track.cruise_m)
            } else {
                2_650.0
            };
            let auto_agl = if is_mountain {
                base_cruise + layer_wave * 0.45 + m.climb_m * 0.25
            } else {
                (base_cruise + layer_wave).max(min_agl)
            };
            let target_y = (self.ground_m + self.alt.unwrap_or(auto_agl)).max(floor);
            // Update damper only on the primary/first pane per frame.
            let dt = if triptych_pane.is_none_or(|idx| idx == -1) {
                self.last_sec.replace(Some(sec)).map_or(0.0, |prev| (sec - prev).clamp(0.0, 0.25))
            } else {
                0.0
            };
            let rate = if self.alt.is_some() { 3.2 } else { 1.4 };
            let y_now = match self.smooth_y.get() {
                Some(prev_y) if dt > 0.0 => prev_y + (target_y - prev_y) * (1.0 - (-dt * rate).exp()),
                Some(prev_y) if triptych_pane.is_some() => prev_y,
                _ => target_y,
            };
            self.smooth_y.set(Some(y_now));
            y_now
        };
        let ride = if self.ride { flight::ride_at(self.weather.seed, sec, self.weather.turbulence, y - self.ground_m) } else { flight::Ride { pitch: 0.0, roll: 0.0, heave_m: 0.0 } };
        let y = y + ride.heave_m;
        let level = if self.alt.is_some() { 0.0 } else { m.pitch };
        let side = if p.look.sin() < 0.0 { -1.0 } else { 1.0 };
        // In scenic `aero-rs` mode, roll angle comes directly from coordinated S-curve path curvature (`p.bank`)!
        let bank_cmd = if self.aero3_look { p.bank + m.bank } else { p.bank * 1.12 };
        let aircraft = flight::aircraft(p.heading, bank_cmd, ride.pitch + level, ride.roll);
        let gaze_pitch = if self.aero3_look {
            self.pitch
        } else {
            // Consistent natural passenger-window horizon (~40% sky & upper clouds, ~60% sharp 3D city & 737 wing)
            // across all 8 cities during the 80%+ straight normal flight. Since `aircraft` already rolls the side
            // window by `bank_cmd`, add only a gentle `0.22` head-follow so inward turns show more ground without
            // ever pushing the sky/horizon off the top window bezel!
            let base_normal_pitch = if is_mountain { 2.4 * flight::RAD } else { (4.4 - 1.1 * self.dark()) * flight::RAD };
            let inward_bank = side * (bank_cmd - ride.roll);
            let bank_gaze = inward_bank * 0.22;
            (base_normal_pitch + bank_gaze).clamp(-5.0 * flight::RAD, 15.5 * flight::RAD)
        };
        // Physical 3-window cabin wall optics (off-axis window-wall frustum slicing):
        // One viewer inside the room looks out through 3 side-by-side cabin windows separated by dark
        // mullions. All 3 windows share one camera plane (`fwd`, `right`, `cam_up`) and one cabin eye,
        // eliminating horizon kinks during banking, eliminating duplicated moons/skyscrapers/winglets,
        // and making the 737 wing + horizon + clouds flow in ONE unbroken line across both mullions!
        // `seat_spread` (default 1.0 -> row z = +1.1 m) slides the 3-window suite fore/aft along the fuselage.
        let wall_idx: Option<i32> = triptych_pane.or_else(|| (self.on_wall_role && !self.aero3_look).then_some(self.role_sign));
        // On tall portrait cabin displays (`aspect < 1.0`, e.g. 1080×1920), pull the default passenger seat
        // ~1.15 m aft so the entire swept 737 wing, flaps, and upturned winglet + strobe sit in natural
        // architectural proportion instead of cropping into the wing root!
        let portrait_aft = if !self.aero3_look && aspect < 0.98 {
            -1.35 * (((1.0 - aspect as f64) * 1.95).clamp(0.0, 1.0))
        } else {
            0.0
        };
        let (pane_yaw, extra_seat_m) = if wall_idx.is_some() {
            let row_z = 1.1 + portrait_aft + (self.seat_spread - 1.0) * 4.0;
            (0.0, row_z - self.baked_seat_z)
        } else {
            (self.yaw, portrait_aft)
        };
        let q = aircraft * DQuat::from_rotation_y(p.look + pane_yaw) * DQuat::from_rotation_x(gaze_pitch);
        let (fwd, up) = ((q * DVec3::Z).as_vec3(), (q * DVec3::Y).as_vec3());
        let eye_world = DVec3::new(x, y, z);
        let eye = eye_world.as_vec3();
        let wing = wing::mount_shifted(eye_world, aircraft, side, extra_seat_m).as_mat4();
        let right = up.cross(fwd).normalize();
        let cam_up = fwd.cross(right);
        let proj = if let Some(idx) = wall_idx {
            // Scale wall FOV cleanly for both landscape monitors and tall 1080×1920 portrait cabin windows:
            // on portrait windows (`aspect < 1.0`), preserve a natural ~45° horizontal window aperture (`u_half`)
            // and open vertical floor-to-sky FOV (`v_half = u_half / aspect`) instead of 2.3× telephoto-zooming!
            let base_fov_deg = (20.0 + self.yaw_deg).clamp(24.0, 58.0) as f32;
            let (u_half, v_half) = if aspect < 0.98 {
                let u_h = ((base_fov_deg * 0.56).to_radians()).tan();
                let v_h = (u_h / aspect.max(0.45)).min(0.84);
                (v_h * aspect, v_h)
            } else {
                let aspect_norm = (1.35 / aspect).clamp(0.72, 1.15);
                let v_h = ((base_fov_deg * aspect_norm * 0.5).to_radians()).tan();
                (v_h * aspect, v_h)
            };
            let mullion_gap = if triptych_pane.is_some() { 0.026 } else { 0.035 };
            let step_u = 2.0 * u_half * (1.0 + mullion_gap);
            let center_u = (idx as f32) * step_u;
            proj_slice_reverse_lh(center_u - u_half, center_u + u_half, v_half, 10.0)
        } else if !self.aero3_look && aspect < 0.98 {
            // Hor+ FOV scaling for standalone portrait cabin windows (keeps horizontal FOV natural instead of zooming in).
            let fov_y_portrait = 2.0 * ((FOV_Y * 0.5).tan() / aspect.max(0.54)).atan();
            proj_reverse_lh(fov_y_portrait, aspect, 10.0)
        } else {
            proj_reverse_lh(FOV_Y, aspect, 10.0)
        };
        let vp = proj * view_lh(eye, fwd, up);
        let (moon, _, _, moon_share) = self.moon();
        let pane_slice = match wall_idx {
            Some(-1) => 1u32,
            Some(0) => 2u32,
            Some(1) => 3u32,
            _ => 0u32,
        };
        let mut qr_meta = [[0u32; 4]; 8];
        qr_meta[7][2] = u32::from(self.projection);
        qr_meta[7][3] = u32::from(!self.show_wing) | (pane_slice << 1);
        FrameUniform {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, if self.facades { 1.0 } else { 0.0 }],
            sun: [self.sun.x, self.sun.y, self.sun.z, self.night],
            // z: the night ground's and windows' emissive, lighting.ts emissive/carpet: it follows
            // dark (the sun's elevation, -8..2 deg) as aero-3's does, not the sky's night.
            // x: calibrated natural daylight exposure (1.16 by day -> 1.52 at night) so 500-nit cabin panels
            // show rich architectural contrast without white-hot glare (`--look aero3` keeps 1.6 untouched).
            look: [
                if self.aero3_look { 1.6 } else { 1.16 + 0.36 * self.night },
                60_000.0,
                0.45 * self.dark() as f32,
                if self.aero3_look { 0.0 } else { 1.0 },
            ],
            right: right.extend((self.glow / GLOW) as f32).to_array(),
            up: cam_up.extend(moon_share as f32).to_array(),
            screen: [w as f32, h as f32, sec.rem_euclid(86_400.0) as f32, self.lamp_gain()],
            sky: [self.lat as f32, self.lst as f32, self.stars_gain(), self.haze_gain()],
            groups: [self.groups[0] as f32, self.groups[1] as f32, self.groups[2] as f32, if self.blank { 1.0 } else { 0.0 }],
            wing: wing.to_cols_array_2d(),
            wing_light: wing::lights(side, self.dark(), sec),
            air: [self.weather.sun as f32, self.weather.rain as f32, ((0.95 - self.weather.sun) / 0.4).clamp(0.0, 1.0) as f32, self.bolt(sec).map_or(0.0, |b| b.0 as f32)],
            moon,
            label: flight::label(&self.place),
            origin: [[0.0; 4]; 4],
            close: self.ground.close_bounds,
            detail: self.ground.detail_bounds,
            qr: qr_meta,
            grade: [self.exposure as f32, self.contrast as f32, self.saturation as f32, self.warmth as f32],
            fx: [filter_id(&self.filter), self.clarity as f32, self.vignette as f32, self.under_deck_gain(y) as f32],
            extra: [
                if self.aero3_look { 0.0 } else { flyby::meteor_gain(Some(&self.flyby), self.night, self.boost_age(sec)) },
                sec.rem_euclid(86_400.0) as f32,
                0.0,
                0.0,
            ],
            // w: the sky's own high cloud: whole part its cover in hundredths (the day's cirrus tier), fraction its kind.
            ui: [0.0, self.clock as f32, 0.0, (self.weather.cover[2] * 40.0).min(99.0).floor() as f32 + (flight::hash(self.weather.seed + 21.0) * 0.98) as f32],
        }
    }

    fn current_agl(&self) -> f64 {
        if let Some(a) = self.alt {
            a
        } else if let Some(y) = self.smooth_y.get() {
            (y - self.ground_m).max(city_min_agl(&self.place))
        } else {
            default_auto_cruise(&self.place, self.track.cruise_m)
        }
    }

    fn step_alt(&mut self, delta_m: f64, anchor_sec: f64) {
        let min_agl = city_min_agl(&self.place).min(1_100.0);
        let next = (self.current_agl() + delta_m).clamp(min_agl, 12_000.0);
        self.set_alt(Some(next), anchor_sec);
        eprintln!("aero-rs: altitude {next:.0} m AGL (effective speed {:.2}x)", self.effective_speed());
    }

    /// Live flight telemetry snapshot `(alt_agl_m, bank_rad, turbulence, rain, bolt)` for the 24 kHz cabin audio synth.
    fn cabin_telemetry(&self, sec: f64) -> (f32, f32, f32, f32, f32) {
        let fsec = self.flight_sec(sec);
        let p = if self.aero3_look { self.track.pose(fsec) } else { self.track.pose_scenic(fsec, self.ride) };
        let agl = (self.smooth_y.get().unwrap_or(self.ground_m + 1_800.0) - self.ground_m).max(200.0);
        let ride = if self.ride { flight::ride_at(self.weather.seed, sec, self.weather.turbulence, agl) } else { flight::Ride { pitch: 0.0, roll: 0.0, heave_m: 0.0 } };
        let bank_cmd = if self.aero3_look {
            let m = if self.ride { flight::manoeuvre(self.weather.seed, fsec).bank } else { 0.0 };
            p.bank + m
        } else {
            p.bank * 1.12
        };
        let bank = (bank_cmd + ride.roll) as f32;
        let bolt = self.bolt(sec).map_or(0.0, |b| b.0 as f32);
        (agl as f32, bank, self.weather.turbulence as f32, self.weather.rain as f32, bolt)
    }

    fn elevation_deg(&self) -> f32 {
        self.sun.y.clamp(-1.0, 1.0).asin().to_degrees()
    }

    /// lighting.ts dark: lamps, glow and haze follow the sun, not the hour.
    fn dark(&self) -> f64 {
        1.0 - smoothstep(-8.0, 2.0, self.elevation_deg()) as f64
    }

    /// lighting.ts stars: out later than the lamps, once the sky itself is dark. Under 0.01 aero-3 disables them.
    fn stars_gain(&self) -> f32 {
        if self.aero3_look {
            1.0 - smoothstep(-14.0, -4.0, self.elevation_deg())
        } else {
            1.0 - smoothstep(-12.5, -1.5, self.elevation_deg())
        }
    }

    /// lighting.ts haze: mix.haze (0.12, or the wall's) x the day's haze x dark. Under 0.002 aero-3 disables the sheet.
    /// ponytail: aero-3 divides by its exposure, which multiplies the frame back; aero-rs has no exposure.
    fn haze_gain(&self) -> f32 {
        (self.haze_mix * self.weather.haze * self.dark()) as f32
    }

    /// lighting.ts lampAlpha: the lamps follow the sun's elevation (dark), scaled by today's lights.
    /// Under 0.002 aero-3 disables the mesh; the draw is skipped then, so by day lamps cost nothing.
    fn lamp_gain(&self) -> f32 {
        (0.22 * self.weather.lights * self.dark()).min(0.999) as f32
    }
}

/// The sun's direction over the place (ephemeris.ts sunAt) at solar hour `clock` on the day of
/// `day_ms`, and the sky's night (0..1).
fn sun_at(day_ms: f64, lat: f64, lon: f64, clock: f64) -> (Vec3, f32) {
    let s = ephemeris::sun_at(ephemeris::at_solar_hour(day_ms, lon, clock), lat, lon).dir;
    let sun = Vec3::new(s[0] as f32, s[1] as f32, s[2] as f32);
    (sun, smoothstep(0.12, -0.12, sun.y))
}

/// Left-handed view (x right, y up, z forward), as Babylon's frame: z north, x east.
fn view_lh(eye: Vec3, fwd: Vec3, up: Vec3) -> Mat4 {
    let f = fwd.normalize();
    let s = up.cross(f).normalize();
    let u = f.cross(s);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, f.x, 0.0),
        Vec4::new(s.y, u.y, f.y, 0.0),
        Vec4::new(s.z, u.z, f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), -f.dot(eye), 1.0),
    )
}

/// Infinite far plane, reversed Z (depth 1 at `near`, 0 at infinity): 10 m to the horizon in f32.
fn proj_reverse_lh(fov_y: f32, aspect: f32, near: f32) -> Mat4 {
    let f = 1.0 / (fov_y / 2.0).tan();
    Mat4::from_cols(Vec4::new(f / aspect, 0.0, 0.0, 0.0), Vec4::new(0.0, f, 0.0, 0.0), Vec4::new(0.0, 0.0, 0.0, 1.0), Vec4::new(0.0, 0.0, near, 0.0))
}

/// Off-axis window-wall sub-frustum slice (`x/z in [u_min, u_max]`, `y/z in [-v_half, +v_half]`),
/// reversed Z, infinite far plane. Keeps one flat wall plane across all 3 cabin displays.
fn proj_slice_reverse_lh(u_min: f32, u_max: f32, v_half: f32, near: f32) -> Mat4 {
    let sx = 2.0 / (u_max - u_min);
    let cx = -(u_max + u_min) / (u_max - u_min);
    let sy = 1.0 / v_half;
    Mat4::from_cols(Vec4::new(sx, 0.0, 0.0, 0.0), Vec4::new(0.0, sy, 0.0, 0.0), Vec4::new(cx, 0.0, 0.0, 1.0), Vec4::new(0.0, 0.0, near, 0.0))
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Clone, Copy)]
struct Aabb {
    min: [f32; 3],
    max: [f32; 3],
}

type SectorSpan = (Aabb, std::ops::Range<u32>);

/// Partition an indexed triangle mesh into a `4×4` spatial XZ grid, reordering `indices` in-place
/// by cell and returning 3D `Aabb`s (+120 m margin) + index `Range<u32>` spans for frustum culling!
fn partition_indexed_sectors<V>(vertices: &[V], indices: &mut [u32], pos: impl Fn(&V) -> [f32; 3]) -> Vec<SectorSpan> {
    if vertices.is_empty() || indices.len() < 3 {
        return vec![];
    }
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    for v in vertices {
        let p = pos(v);
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_z = min_z.min(p[2]);
        max_z = max_z.max(p[2]);
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_z = (max_z - min_z).max(1.0);
    let mut buckets: [Vec<[u32; 3]>; 16] = std::array::from_fn(|_| Vec::new());
    let mut bounds: [Option<Aabb>; 16] = [None; 16];
    for tri in indices.chunks_exact(3) {
        let (p0, p1, p2) = (pos(&vertices[tri[0] as usize]), pos(&vertices[tri[1] as usize]), pos(&vertices[tri[2] as usize]));
        let cx = (p0[0] + p1[0] + p2[0]) * (1.0 / 3.0);
        let cz = (p0[2] + p1[2] + p2[2]) * (1.0 / 3.0);
        let gx = (((cx - min_x) / span_x) * 4.0).floor().clamp(0.0, 3.0) as usize;
        let gz = (((cz - min_z) / span_z) * 4.0).floor().clamp(0.0, 3.0) as usize;
        let cell = gz * 4 + gx;
        buckets[cell].push([tri[0], tri[1], tri[2]]);
        let b = bounds[cell].get_or_insert(Aabb { min: p0, max: p0 });
        for p in [p0, p1, p2] {
            for (k, &pv) in p.iter().enumerate() {
                b.min[k] = b.min[k].min(pv);
                b.max[k] = b.max[k].max(pv);
            }
        }
    }
    let mut out = Vec::with_capacity(16);
    let mut write_at: usize = 0;
    for (cell, tris) in buckets.into_iter().enumerate() {
        if tris.is_empty() {
            continue;
        }
        let start = write_at as u32;
        for t in tris {
            indices[write_at] = t[0];
            indices[write_at + 1] = t[1];
            indices[write_at + 2] = t[2];
            write_at += 3;
        }
        let end = write_at as u32;
        if let Some(mut b) = bounds[cell] {
            for k in 0..3 {
                b.min[k] -= 120.0;
                b.max[k] += 120.0;
            }
            out.push((b, start..end));
        }
    }
    out
}

/// Partition an instanced quad/point buffer into a `4×4` spatial XZ grid in-place for fast frustum culling!
fn partition_instance_sectors<T: Copy>(items: &mut [T], pos: impl Fn(&T) -> [f32; 3], pad_m: f32) -> Vec<SectorSpan> {
    if items.is_empty() {
        return vec![];
    }
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    for it in items.iter() {
        let p = pos(it);
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_z = min_z.min(p[2]);
        max_z = max_z.max(p[2]);
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_z = (max_z - min_z).max(1.0);
    let cell_of = |p: [f32; 3]| -> usize {
        let gx = (((p[0] - min_x) / span_x) * 4.0).floor().clamp(0.0, 3.0) as usize;
        let gz = (((p[2] - min_z) / span_z) * 4.0).floor().clamp(0.0, 3.0) as usize;
        gz * 4 + gx
    };
    items.sort_unstable_by_key(|it| cell_of(pos(it)));
    let mut out = Vec::with_capacity(16);
    let mut i = 0usize;
    while i < items.len() {
        let c = cell_of(pos(&items[i]));
        let start = i;
        let p0 = pos(&items[i]);
        let mut b = Aabb { min: p0, max: p0 };
        while i < items.len() && cell_of(pos(&items[i])) == c {
            let p = pos(&items[i]);
            for (k, &pv) in p.iter().enumerate() {
                b.min[k] = b.min[k].min(pv);
                b.max[k] = b.max[k].max(pv);
            }
            i += 1;
        }
        let pad = pad_m + 80.0;
        for k in 0..3 {
            b.min[k] -= pad;
            b.max[k] += pad;
        }
        out.push((b, (start as u32)..(i as u32)));
    }
    out
}

/// Extract the 5 wgpu Reverse-Z frustum planes (`x,y ∈ [-w,w]`, `z >= 0`) from `view_proj`.
fn frustum_planes(vp_cols: &[[f32; 4]; 4]) -> [Vec4; 5] {
    let m = Mat4::from_cols_array_2d(vp_cols);
    let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2]
}

#[inline]
fn aabb_in_frustum(planes: &[Vec4; 5], b: &Aabb) -> bool {
    for p in planes {
        let vx = if p.x >= 0.0 { b.max[0] } else { b.min[0] };
        let vy = if p.y >= 0.0 { b.max[1] } else { b.min[1] };
        let vz = if p.z >= 0.0 { b.max[2] } else { b.min[2] };
        if p.x * vx + p.y * vy + p.z * vz + p.w < 0.0 {
            return false;
        }
    }
    true
}

/// Iterate visible index/instance ranges, coalescing contiguous visible sectors into single GPU draw calls!
fn for_each_visible_span(sectors: &[SectorSpan], total: u32, planes: &[Vec4; 5], mut draw_fn: impl FnMut(std::ops::Range<u32>)) {
    if total == 0 {
        return;
    }
    if sectors.is_empty() {
        draw_fn(0..total);
        return;
    }
    let mut cur: Option<std::ops::Range<u32>> = None;
    for (aabb, range) in sectors {
        if !aabb_in_frustum(planes, aabb) {
            continue;
        }
        match cur.as_mut() {
            Some(r) if r.end == range.start => r.end = range.end,
            Some(r) => {
                draw_fn(r.clone());
                *r = range.clone();
            }
            None => cur = Some(range.clone()),
        }
    }
    if let Some(r) = cur {
        draw_fn(r);
    }
}

struct PatchGpu {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    count: u32,
    sectors: Vec<SectorSpan>,
    bind: wgpu::BindGroup,
}

/// Everything on the GPU: pipelines, the ground, and the targets for one output size.
struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    msaa: u32,
    uniform: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    patch_layout: wgpu::BindGroupLayout,
    close_layout: wgpu::BindGroupLayout,
    city_layout: wgpu::BindGroupLayout,
    haze_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    aniso: wgpu::Sampler,
    sky: wgpu::RenderPipeline,
    sky_fast: wgpu::RenderPipeline,
    sky_lut_pipe: wgpu::RenderPipeline,
    sky_lut_view: wgpu::TextureView,
    sky_lut_bind: wgpu::BindGroup,
    sky_lut_stamp: std::cell::Cell<([i32; 6], u32)>,
    ground: wgpu::RenderPipeline,
    patches: Vec<PatchGpu>,
    cloud: wgpu::RenderPipeline,
    cloud_bind: wgpu::BindGroup,
    building: wgpu::RenderPipeline,
    city: Option<PatchGpu>,
    lamp: wgpu::RenderPipeline,
    lamps: Option<(wgpu::Buffer, u32, Vec<SectorSpan>)>,
    star: wgpu::RenderPipeline,
    stars: (wgpu::Buffer, u32),
    tree: wgpu::RenderPipeline,
    trees: Option<(wgpu::Buffer, u32, Vec<SectorSpan>)>,
    haze_pipe: wgpu::RenderPipeline,
    haze: PatchGpu,
    cabin: wgpu::RenderPipeline,
    wing_pipe: wgpu::RenderPipeline,
    wing: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    flyby_pipe: wgpu::RenderPipeline,
    flybys: wgpu::Buffer,
    cards: wgpu::Buffer,
    color: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    close_bind: wgpu::BindGroup,
    /// Night glow (bloom) and/or render-scale upscale pass.
    post: Option<Post>,
    bloom: bool,
    scale: f64,
    /// Optional 3-window side-by-side compositor (`--triptych`) and in-glass 1280×720 video streamer.
    triptych: Option<TriptychGpu>,
    video_gpu: VideoGpu,
}

/// Lightweight instant-on GPU pipeline for the `AERO WINDOW · ZYETA × SWA` startup boot screen
/// (`deploy/pi/branding/aero-splash.png`), rendered at 60 FPS while the first 3D city loads and
/// smoothly dissolved (`1.1 s`) into the live cabin window!
struct BootSplashGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    uniform: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    tex_bind: wgpu::BindGroup,
    pipe: wgpu::RenderPipeline,
}

impl BootSplashGpu {
    fn new(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("boot-splash-wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("boot-splash-uniform"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let patch_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        let splash_rgba = image::load_from_memory(SPLASH_PNG)
            .map(|i| i.to_rgba8())
            .unwrap_or_else(|_| image::RgbaImage::new(16, 9));
        let view = texture(&device, &queue, &splash_rgba, true, false);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let tex_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &patch_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout), Some(&patch_layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("boot-splash-pipe"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("sky_vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("splash_fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { device, queue, uniform, frame_bind, tex_bind, pipe }
    }

    fn draw(&self, out: &wgpu::TextureView, dims: (u32, u32), sec: f32, alpha: f32, clear: bool, show_wordmark: bool) {
        let (w, h) = dims;
        let mut f = bytemuck::Zeroable::zeroed();
        let fu: &mut FrameUniform = &mut f;
        fu.screen = [w as f32, h as f32, sec, 0.0];
        fu.extra = [0.0, sec, alpha.clamp(0.0, 1.0), if show_wordmark { 1.0 } else { 0.0 }];
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(fu));
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: out,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load },
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_bind_group(0, &self.frame_bind, &[]);
        pass.set_bind_group(1, &self.tex_bind, &[]);
        pass.set_pipeline(&self.pipe);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.queue.submit([enc.finish()]);
    }
}

struct VideoGpu {
    tex: wgpu::Texture,
    bind: wgpu::BindGroup,
    pipe: wgpu::RenderPipeline,
    cabin: wgpu::RenderPipeline,
    seq: std::cell::Cell<u64>,
}

struct TriptychGpu {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blit: wgpu::RenderPipeline,
    pane_view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    pane_w: u32,
    pane_h: u32,
}

/// Compute `(pane_w, pane_h, pad, gap)` for 3 side-by-side aircraft cabin windows inside `(total_w, total_h)`.
fn triptych_metrics(total_w: u32, total_h: u32) -> (u32, u32, u32, u32) {
    let pad = (total_w / 95).clamp(12, 28);
    let gap = (total_w / 80).clamp(14, 34);
    let pane_w = ((total_w.saturating_sub(pad * 2 + gap * 2)) / 3).max(64);
    let pane_h = total_h.saturating_sub(pad * 2).max(64);
    (pane_w, pane_h, pad, gap)
}

fn triptych_targets(device: &wgpu::Device, format: wgpu::TextureFormat, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, pane_w: u32, pane_h: u32) -> (wgpu::TextureView, wgpu::BindGroup) {
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: pane_w.max(1), height: pane_h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    (view, bind)
}

/// The post pass: at night (or when `scale > 1.0`) the 3D scene renders into `scene`, optionally
/// blurs brights into (a, b), and `out` receives the full-res compose/blit + crisp cabin overlay.
struct Post {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bright: wgpu::RenderPipeline,
    blur_h: wgpu::RenderPipeline,
    blur_v: wgpu::RenderPipeline,
    compose: wgpu::RenderPipeline,
    compose_cabin: wgpu::RenderPipeline,
    blit: wgpu::RenderPipeline,
    blit_cabin: wgpu::RenderPipeline,
    cabin: wgpu::RenderPipeline,
    t: PostTargets,
}

fn scaled_size(w: u32, h: u32, scale: f64) -> (u32, u32) {
    if scale <= 1.01 {
        (w.max(1), h.max(1))
    } else {
        (((w as f64 / scale).round() as u32).max(1), ((h as f64 / scale).round() as u32).max(1))
    }
}

struct PostTargets {
    scene: wgpu::TextureView,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    /// Bind groups reading: the scene, a, b, and scene + a (the compose).
    binds: [wgpu::BindGroup; 4],
}

fn post_targets(device: &wgpu::Device, format: wgpu::TextureFormat, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, w: u32, h: u32) -> PostTargets {
    let make = |w: u32, h: u32| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let b_div = if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 6 } else { 4 };
    let (scene, a, b) = (make(w, h), make(w / b_div, h / b_div), make(w / b_div, h / b_div));
    // ponytail: the ground's layout (three textures, two samplers) reused; the third slot is unused.
    let bind = |x: &wgpu::TextureView, y: &wgpu::TextureView| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(x) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(y) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(y) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    };
    let binds = [bind(&scene, &scene), bind(&a, &a), bind(&b, &b), bind(&scene, &a)];
    PostTargets { scene, a, b, binds }
}

/// Pi 5 limits on every machine: the Mac must not accept what V3D refuses.
fn pi_limits() -> wgpu::Limits {
    wgpu::Limits { max_texture_dimension_2d: 4096, ..wgpu::Limits::downlevel_defaults() }
}

async fn adapter_device(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> (wgpu::Adapter, wgpu::Device, wgpu::Queue) {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .expect("no GPU adapter");
    let info = adapter.get_info();
    eprintln!("aero-rs: {} ({:?}) via {:?}", info.name, info.device_type, info.backend);
    // lavapipe or llvmpipe would bench the CPU, not the V3D: refuse rather than report it.
    if info.device_type == wgpu::DeviceType::Cpu && std::env::var("AERO_ALLOW_CPU").is_err() {
        panic!("software adapter {}: not a GPU result (AERO_ALLOW_CPU=1 to run anyway)", info.name);
    }
    // No V3D Vulkan driver (mesa-vulkan-drivers) and wgpu falls back to GL quietly: a different
    // renderer from the one the A/B is about, so refuse it on Linux rather than report it.
    if cfg!(target_os = "linux") && info.backend == wgpu::Backend::Gl && std::env::var("AERO_ALLOW_GL").is_err() {
        panic!("GL backend on {}: install mesa-vulkan-drivers (AERO_ALLOW_GL=1 to run anyway)", info.name);
    }
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor { label: Some("aero-rs"), required_limits: pi_limits(), ..Default::default() })
        .await
        .expect("device: the Pi limits were refused");
    (adapter, device, queue)
}

/// Vulkan or GL on the Pi, Metal on the Mac. GL on Linux needs the display handle.
fn instance(display: Option<winit::event_loop::OwnedDisplayHandle>) -> wgpu::Instance {
    let mut d = match display {
        Some(h) => wgpu::InstanceDescriptor::new_with_display_handle(Box::new(h)),
        None => wgpu::InstanceDescriptor::new_without_display_handle(),
    };
    d.backends = wgpu::Backends::PRIMARY | wgpu::Backends::GL;
    wgpu::Instance::new(d.with_env())
}

/// Upload a precomputed `terrain::MipChain` directly to GPU VRAM without any render-thread resizing!
fn texture_from_mips(device: &wgpu::Device, queue: &wgpu::Queue, chain: &terrain::MipChain) -> wgpu::TextureView {
    let levels = chain.levels.len().max(1) as u32;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: chain.width, height: chain.height, depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: if chain.srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip, (w, h, bytes)) in chain.levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: mip as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * *w), rows_per_image: Some(*h) },
            wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
        );
    }
    tex.create_view(&Default::default())
}

/// Upload an `RgbaImage` using precomputed `MipChain` when present, or fast `MipChain::from_rgba` fallback.
fn texture(device: &wgpu::Device, queue: &wgpu::Queue, img: &image::RgbaImage, srgb: bool, mips: bool) -> wgpu::TextureView {
    let chain = terrain::MipChain::from_rgba(img.clone(), srgb, mips, false);
    texture_from_mips(device, queue, &chain)
}

fn texture_opt_mips(device: &wgpu::Device, queue: &wgpu::Queue, opt_mips: Option<&terrain::MipChain>, fallback: &image::RgbaImage, srgb: bool, mips: bool) -> wgpu::TextureView {
    match opt_mips {
        Some(chain) => texture_from_mips(device, queue, chain),
        None => texture(device, queue, fallback, srgb, mips),
    }
}

impl Renderer {
    fn new(device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat, msaa: u32, scene: &Scene, w: u32, h: u32) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()) });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vis = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: vis,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let patch_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // aero-3 terrain.ts: imagery keeps Babylon's default anisotropy 4, lights and water drop to 1.
        // Without it aero-rs would skip filtering work aero-3 pays for. wgpu clamps it to 1 where
        // the adapter lacks ANISOTROPIC_FILTERING; the RUN line says which.
        // 16x anisotropic filtering in `aero-rs` scenic look (4x in `--look aero3` benchmark parity)
        // keeps oblique aerial streets, coastlines, and urban blocks razor-sharp out to the horizon!
        let aniso_level = if scene.aero3_look {
            4
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            8
        } else {
            16
        };
        let aniso = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: aniso_level,
            ..Default::default()
        });
        let patches = [(&scene.ground.near, &scene.near_sectors), (&scene.ground.far, &scene.far_sectors)]
            .iter()
            .map(|(p, sectors)| {
                let img = texture_opt_mips(&device, &queue, p.imagery_mips.as_ref(), &p.imagery, true, true);
                let lights = texture_opt_mips(&device, &queue, p.lights_mips.as_ref(), &p.lights, false, true);
                let water = texture_opt_mips(&device, &queue, p.water_mips.as_ref(), &p.water, false, true);
                PatchGpu {
                    vb: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&p.vertices), usage: wgpu::BufferUsages::VERTEX }),
                    ib: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&p.indices), usage: wgpu::BufferUsages::INDEX }),
                    count: p.indices.len() as u32,
                    sectors: (*sectors).clone(),
                    bind: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: &patch_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&img) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&lights) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&water) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
                            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&aniso) },
                        ],
                    }),
                }
            })
            .collect();

        let sky_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout)], ..Default::default() });
        let ground_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout), Some(&patch_layout)], ..Default::default() });
        let pipeline = |layout: &wgpu::PipelineLayout, vs: &str, fs: &str, buffers: &[wgpu::VertexBufferLayout], depth_write: bool, compare: wgpu::CompareFunction, blend: Option<wgpu::BlendState>, topology: wgpu::PrimitiveTopology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some(vs), buffers: &buffers.iter().cloned().map(Some).collect::<Vec<_>>(), compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState { topology, cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: msaa, ..Default::default() },
                multiview_mask: None,
                cache: None,
            })
        };
        let vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<terrain::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        // Sky drawn AFTER opaque geometry with `CompareFunction::Equal` against cleared Reverse-Z `0.0`
        // so Early-Z skips `sky_fs` on the ~65% of pixels covered by the 737 wing, 3D buildings, and ground!
        let sky = pipeline(&sky_layout, "sky_vs", "sky_fs", &[], false, wgpu::CompareFunction::Equal, None, tri);
        let sky_fast = pipeline(&ground_layout, "sky_vs", "sky_fast_fs", &[], false, wgpu::CompareFunction::Equal, None, tri);
        let sky_lut_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky-lut-256x128"),
            layout: Some(&sky_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("sky_vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("sky_lut_fs"),
                targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sky_lut_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("sky-lut-tex"),
                size: wgpu::Extent3d { width: 256, height: 128, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let sky_lut_samp = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sky_lut_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky-lut-bind"),
            layout: &patch_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&sky_lut_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&sky_lut_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&sky_lut_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sky_lut_samp) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sky_lut_samp) },
            ],
        });
        // Reversed Z: cleared to 0, nearer is greater.
        // The ground & buildings take group 2: close (z14 metro) and detail (z15 USGS NAIP downtown; 1 px stand-in without it).
        let close_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[tex_entry(0), tex_entry(1)] });
        let dummy_1px = image::RgbaImage::new(1, 1);
        let close_view = match (&scene.ground.close_mips, &scene.ground.close) {
            (Some(mips), _) => texture_from_mips(&device, &queue, mips),
            (None, Some((img, _))) => texture(&device, &queue, img, true, true),
            (None, None) => texture(&device, &queue, &dummy_1px, true, false),
        };
        let detail_view = match (&scene.ground.detail_mips, &scene.ground.detail) {
            (Some(mips), _) => texture_from_mips(&device, &queue, mips),
            (None, Some((img, _))) => texture(&device, &queue, img, true, true),
            (None, None) => texture(&device, &queue, &dummy_1px, true, false),
        };
        let close_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &close_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&close_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&detail_view) },
            ],
        });
        let ground_layout3 = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout), Some(&patch_layout), Some(&close_layout)], ..Default::default() });
        let ground = pipeline(&ground_layout3, "ground_vs", "ground_fs", &[vertex], true, wgpu::CompareFunction::Greater, None, tri);

        // Clouds: aero-3's SpriteManager in rendering group 1 — after the ground, tested against its
        // depth, never writing it, alpha-blended (ALPHA_COMBINE), one draw for the deck.
        let mut sheet = image::RgbaImage::new(clouds::CELL * 3, clouds::CELL);
        for (i, bytes) in clouds::SHEET.iter().enumerate() {
            let cell = image::load_from_memory(bytes).expect("cloud webp").resize_exact(clouds::CELL, clouds::CELL, image::imageops::FilterType::Triangle);
            // replace, not overlay: blending onto the empty canvas would darken every soft edge.
            image::imageops::replace(&mut sheet, &cell.to_rgba8(), (i as u32 * clouds::CELL) as i64, 0);
        }
        let cloud_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                tex_entry(5),
                wgpu::BindGroupLayoutEntry { binding: 6, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        // Babylon's SpriteManager: Texture(url, noMipmap = true, TRILINEAR), clamped, default anisotropy 4.
        let sheet_view = texture(&device, &queue, &sheet, false, false);
        let sheet_samp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 4,
            ..Default::default()
        });
        let cloud_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &cloud_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&sheet_view) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&sheet_samp) },
            ],
        });
        let cloud_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout), Some(&cloud_layout)], ..Default::default() });
        let card = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<clouds::Card>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4],
        };
        let cloud = pipeline(&cloud_pl, "cloud_vs", "cloud_fs", &[card], false, wgpu::CompareFunction::Greater, Some(wgpu::BlendState::ALPHA_BLENDING), wgpu::PrimitiveTopology::TriangleStrip);
        let cards = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (clouds::MAX * std::mem::size_of::<clouds::Card>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (base_w, base_h) = if scene.triptych {
            let (pw, ph, _, _) = triptych_metrics(w, h);
            (pw, ph)
        } else {
            (w, h)
        };
        let (rw, rh) = scaled_size(base_w, base_h, scene.scale);
        let (color, depth) = targets(&device, format, msaa, rw, rh);
        // Helper for full-screen post/blit pipelines (no depth, 1 sample).
        let fs_pipe = |layout: &wgpu::PipelineLayout, fs: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some("sky_vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some(fs), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })], compilation_options: Default::default() }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // Always create `post` so live `/settings` render-scale changes (`1.0×` <-> `1.20×` <-> `1.50×`) switch in 0 ms!
        let post = Some(Post {
            bright: fs_pipe(&ground_layout, "bright_fs", None),
            blur_h: fs_pipe(&ground_layout, "blur_h_fs", None),
            blur_v: fs_pipe(&ground_layout, "blur_v_fs", None),
            compose: fs_pipe(&ground_layout, "compose_fs", None),
            compose_cabin: fs_pipe(&ground_layout, "compose_cabin_fs", None),
            blit: fs_pipe(&ground_layout, "blit_fs", None),
            blit_cabin: fs_pipe(&ground_layout, "blit_cabin_fs", None),
            cabin: fs_pipe(&sky_layout, "cabin_fs", Some(wgpu::BlendState::ALPHA_BLENDING)),
            t: post_targets(&device, format, &patch_layout, &sampler, rw, rh),
            layout: patch_layout.clone(),
            sampler: sampler.clone(),
        });
        let triptych = scene.triptych.then(|| {
            let (pane_view, bind) = triptych_targets(&device, format, &patch_layout, &sampler, base_w, base_h);
            TriptychGpu {
                blit: fs_pipe(&ground_layout, "blit_fs", None),
                pane_view,
                bind,
                pane_w: base_w,
                pane_h: base_h,
                layout: patch_layout.clone(),
                sampler: sampler.clone(),
            }
        });
        let video_gpu = {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("video-1280x720"),
                size: wgpu::Extent3d { width: audio::VIDEO_W, height: audio::VIDEO_H, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &patch_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler) },
                ],
            });
            VideoGpu {
                tex,
                bind,
                pipe: fs_pipe(&ground_layout, "video_fs", None),
                cabin: fs_pipe(&sky_layout, "cabin_fs", Some(wgpu::BlendState::ALPHA_BLENDING)),
                seq: std::cell::Cell::new(0),
            }
        };
        // Buildings: one mesh, one draw (aero-3's single Mesh), both faces (backFaceCulling false),
        // in the opaque pass after the ground. Babylon's textures keep their default anisotropy 4:
        // lit rooms and relief mipped and repeating, the occlusion ramp unmipped and clamped.
        let city_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                tex_entry(7),
                tex_entry(8),
                tex_entry(9),
                wgpu::BindGroupLayoutEntry { binding: 10, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 11, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let city_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout), Some(&city_layout), Some(&close_layout)], ..Default::default() });
        let building_vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<buildings::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4],
        };
        let building = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("buildings"),
            layout: Some(&city_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("building_vs"),
                buffers: &[Some(building_vertex)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("building_fs"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: tri,
                front_face: wgpu::FrontFace::Ccw,
                // Enable hardware backface culling on normalized `build_detailed` prisms (`!aero3_look`),
                // cutting shaded building faces in HALF (`--look aero3` keeps `None` parity).
                cull_mode: (!scene.aero3_look).then_some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: msaa, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let city = scene.buildings.as_ref().filter(|b| !b.indices.is_empty()).map(|b| {
            let wrap = device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 4,
                ..Default::default()
            });
            let clamp = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, anisotropy_clamp: 1, ..Default::default() });
            let (rooms, relief, ao) = (
                texture(&device, &queue, &buildings::lit_rooms(if scene.aero3_look { buildings::ROOMS_AERO3 } else { buildings::ROOMS_CITY }), true, true),
                texture(&device, &queue, &buildings::facade_relief(), false, true),
                texture(&device, &queue, &buildings::occlusion(), false, false),
            );
            PatchGpu {
                vb: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&b.vertices), usage: wgpu::BufferUsages::VERTEX }),
                ib: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&b.indices), usage: wgpu::BufferUsages::INDEX }),
                count: b.indices.len() as u32,
                sectors: scene.bldg_sectors.clone(),
                bind: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &city_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&rooms) },
                        wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&relief) },
                        wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&ao) },
                        wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::Sampler(&wrap) },
                        wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::Sampler(&clamp) },
                    ],
                }),
            }
        });
        // Lamps: one cloud, additive (ALPHA_ONEONE), depth-tested, never writing depth, both faces.
        let lamp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout)], ..Default::default() });
        let lamp_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<lamps::Lamp>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
        };
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let lamp = pipeline(&lamp_pl, "lamp_vs", "lamp_fs", &[lamp_layout], false, wgpu::CompareFunction::Greater, Some(wgpu::BlendState { color: add, alpha: add }), wgpu::PrimitiveTopology::TriangleStrip);
        let lamps = (!scene.lamps.is_empty()).then(|| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.lamps), usage: wgpu::BufferUsages::VERTEX }),
                scene.lamps.len() as u32,
                scene.lamp_sectors.clone(),
            )
        });
        // Stars: PointsCloudSystem (2 px points), additive, behind the terrain's depth, never writing it.
        let star_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<stars::Star>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x3],
        };
        let star = pipeline(&lamp_pl, "star_vs", "star_fs", &[star_layout], false, wgpu::CompareFunction::Greater, Some(wgpu::BlendState { color: add, alpha: add }), wgpu::PrimitiveTopology::TriangleStrip);
        let stars = (device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.stars), usage: wgpu::BufferUsages::VERTEX }), scene.stars.len() as u32);
        // Trees: billboard quads where the imagery says vegetation, opaque, depth-tested and written.
        let tree_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<trees::Tree>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4],
        };
        let tree = pipeline(&lamp_pl, "tree_vs", "tree_fs", &[tree_layout], true, wgpu::CompareFunction::Greater, None, wgpu::PrimitiveTopology::TriangleStrip);
        let trees = (!scene.trees.is_empty()).then(|| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.trees), usage: wgpu::BufferUsages::VERTEX }),
                scene.trees.len() as u32,
                scene.tree_sectors.clone(),
            )
        });
        // Haze: StandardMaterial emissive texture (mipped, trilinear, clamped, anisotropy 4), ALPHA_ONEONE, no depth write.
        let haze_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                tex_entry(12),
                wgpu::BindGroupLayoutEntry { binding: 13, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let haze_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&frame_layout), Some(&haze_layout)], ..Default::default() });
        let haze_vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<haze::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
        };
        let haze_pipe = pipeline(&haze_pl, "haze_vs", "haze_fs", &[haze_vertex], false, wgpu::CompareFunction::Greater, Some(wgpu::BlendState { color: add, alpha: add }), tri);
        let haze = {
            let (img, v, i) = &scene.haze;
            let view = texture(&device, &queue, img, false, true);
            let samp = device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 4,
                ..Default::default()
            });
            PatchGpu {
                vb: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(v), usage: wgpu::BufferUsages::VERTEX }),
                ib: device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(i), usage: wgpu::BufferUsages::INDEX }),
                count: i.len() as u32,
                sectors: vec![],
                bind: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &haze_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 12, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::Sampler(&samp) },
                    ],
                }),
            }
        };
        // Wing: opaque, in group 0 like aero-3's (the clouds keep its depth), drawn first as the nearest.
        let wing_vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<wing::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4],
        };
        let wing_pipe = pipeline(&lamp_pl, "wing_vs", "wing_fs", &[wing_vertex], true, wgpu::CompareFunction::Greater, None, tri);
        let wing = scene.wing.as_ref().map(|(v, i)| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(v), usage: wgpu::BufferUsages::VERTEX }),
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(i), usage: wgpu::BufferUsages::INDEX }),
                i.len() as u32,
            )
        });
        // 3D Sky Traffic & Fly-Bys: depth-tested against 737 wing & 3D buildings, alpha-blended before clouds.
        let flyby_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<flyby::Sprite3D>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4],
        };
        let flyby_pipe = pipeline(&lamp_pl, "flyby_vs", "flyby_fs", &[flyby_layout], false, wgpu::CompareFunction::Greater, Some(wgpu::BlendState::ALPHA_BLENDING), wgpu::PrimitiveTopology::TriangleStrip);
        let flybys = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flyby-3d-sprites"),
            size: (flyby::MAX_FLYBY * std::mem::size_of::<flyby::Sprite3D>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The cabin: the blind and the tap clock, one triangle over everything, drawn only while either shows.
        let cabin = pipeline(&lamp_pl, "sky_vs", "cabin_fs", &[], false, wgpu::CompareFunction::Always, Some(wgpu::BlendState::ALPHA_BLENDING), tri);
        Renderer {
            device,
            queue,
            format,
            msaa,
            uniform,
            frame_bind,
            patch_layout,
            close_layout,
            city_layout,
            haze_layout,
            sampler,
            aniso,
            sky,
            sky_fast,
            sky_lut_pipe,
            sky_lut_view,
            sky_lut_bind,
            sky_lut_stamp: std::cell::Cell::new(([i32::MIN; 6], 0)),
            ground,
            patches,
            cloud,
            cloud_bind,
            building,
            city,
            lamp,
            lamps,
            star,
            stars,
            tree,
            trees,
            haze_pipe,
            haze,
            cabin,
            wing_pipe,
            wing,
            flyby_pipe,
            flybys,
            cards,
            color,
            depth,
            post,
            bloom: scene.bloom,
            scale: scene.scale,
            close_bind,
            triptych,
            video_gpu,
        }
    }

    /// Update render scale (`1.0× .. 3.0×`) live in < 1 ms without reloading the 3D city!
    fn set_scale(&mut self, next_scale: f64, w: u32, h: u32) {
        let clamped = next_scale.clamp(1.0, 3.0);
        if (clamped - self.scale).abs() < 0.01 {
            return;
        }
        self.scale = clamped;
        self.resize(w, h);
    }

    /// Swap city geometry and pre-mipped textures in-place WITHOUT recompiling `shader.wgsl` or
    /// recreating any of the 17 GPU pipelines — eliminating the 1.5–4.0 s city-changeover stutter!
    fn replace_scene(&mut self, scene: &Scene, w: u32, h: u32) {
        // Drop old city GPU allocations first and poll so unified VRAM never double-spikes!
        self.patches.clear();
        self.city = None;
        self.lamps = None;
        self.trees = None;
        self.wing = None;
        let _ = self.device.poll(wgpu::PollType::Poll);

        self.patches = [(&scene.ground.near, &scene.near_sectors), (&scene.ground.far, &scene.far_sectors)]
            .iter()
            .map(|(p, sectors)| {
                let img = texture_opt_mips(&self.device, &self.queue, p.imagery_mips.as_ref(), &p.imagery, true, true);
                let lights = texture_opt_mips(&self.device, &self.queue, p.lights_mips.as_ref(), &p.lights, false, true);
                let water = texture_opt_mips(&self.device, &self.queue, p.water_mips.as_ref(), &p.water, false, true);
                PatchGpu {
                    vb: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&p.vertices), usage: wgpu::BufferUsages::VERTEX }),
                    ib: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&p.indices), usage: wgpu::BufferUsages::INDEX }),
                    count: p.indices.len() as u32,
                    sectors: (*sectors).clone(),
                    bind: self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: &self.patch_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&img) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&lights) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&water) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.aniso) },
                        ],
                    }),
                }
            })
            .collect();

        let dummy_1px = image::RgbaImage::new(1, 1);
        let close_view = match (&scene.ground.close_mips, &scene.ground.close) {
            (Some(mips), _) => texture_from_mips(&self.device, &self.queue, mips),
            (None, Some((img, _))) => texture(&self.device, &self.queue, img, true, true),
            (None, None) => texture(&self.device, &self.queue, &dummy_1px, true, false),
        };
        let detail_view = match (&scene.ground.detail_mips, &scene.ground.detail) {
            (Some(mips), _) => texture_from_mips(&self.device, &self.queue, mips),
            (None, Some((img, _))) => texture(&self.device, &self.queue, img, true, true),
            (None, None) => texture(&self.device, &self.queue, &dummy_1px, true, false),
        };
        self.close_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.close_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&close_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&detail_view) },
            ],
        });

        self.city = scene.buildings.as_ref().filter(|b| !b.indices.is_empty()).map(|b| {
            let wrap = self.device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 4,
                ..Default::default()
            });
            let clamp = self.device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, anisotropy_clamp: 1, ..Default::default() });
            let (rooms, relief, ao) = (
                texture(&self.device, &self.queue, &buildings::lit_rooms(if scene.aero3_look { buildings::ROOMS_AERO3 } else { buildings::ROOMS_CITY }), true, true),
                texture(&self.device, &self.queue, &buildings::facade_relief(), false, true),
                texture(&self.device, &self.queue, &buildings::occlusion(), false, false),
            );
            PatchGpu {
                vb: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&b.vertices), usage: wgpu::BufferUsages::VERTEX }),
                ib: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&b.indices), usage: wgpu::BufferUsages::INDEX }),
                count: b.indices.len() as u32,
                sectors: scene.bldg_sectors.clone(),
                bind: self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.city_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&rooms) },
                        wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&relief) },
                        wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&ao) },
                        wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::Sampler(&wrap) },
                        wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::Sampler(&clamp) },
                    ],
                }),
            }
        });

        self.lamps = (!scene.lamps.is_empty()).then(|| {
            (
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.lamps), usage: wgpu::BufferUsages::VERTEX }),
                scene.lamps.len() as u32,
                scene.lamp_sectors.clone(),
            )
        });
        self.stars = (
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.stars), usage: wgpu::BufferUsages::VERTEX }),
            scene.stars.len() as u32,
        );
        self.trees = (!scene.trees.is_empty()).then(|| {
            (
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&scene.trees), usage: wgpu::BufferUsages::VERTEX }),
                scene.trees.len() as u32,
                scene.tree_sectors.clone(),
            )
        });
        self.haze = {
            let (img, v, i) = &scene.haze;
            let view = texture(&self.device, &self.queue, img, false, true);
            let samp = self.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: 4,
                ..Default::default()
            });
            PatchGpu {
                vb: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(v), usage: wgpu::BufferUsages::VERTEX }),
                ib: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(i), usage: wgpu::BufferUsages::INDEX }),
                count: i.len() as u32,
                sectors: vec![],
                bind: self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.haze_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 12, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::Sampler(&samp) },
                    ],
                }),
            }
        };
        self.wing = scene.wing.as_ref().map(|(v, i)| {
            (
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(v), usage: wgpu::BufferUsages::VERTEX }),
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(i), usage: wgpu::BufferUsages::INDEX }),
                i.len() as u32,
            )
        });
        self.bloom = scene.bloom;
        self.sky_lut_stamp.set(([i32::MIN; 6], 0));
        if (self.scale - scene.scale).abs() > 0.01 {
            self.scale = scene.scale;
            self.resize(w, h);
        }
    }

    fn resize(&mut self, w: u32, h: u32) {
        let (base_w, base_h) = if let Some(t) = self.triptych.as_mut() {
            let (pw, ph, _, _) = triptych_metrics(w, h);
            (t.pane_view, t.bind) = triptych_targets(&self.device, self.format, &t.layout, &t.sampler, pw, ph);
            (t.pane_w, t.pane_h) = (pw, ph);
            (pw, ph)
        } else {
            (w, h)
        };
        let (rw, rh) = scaled_size(base_w, base_h, self.scale);
        (self.color, self.depth) = targets(&self.device, self.format, self.msaa, rw, rh);
        if let Some(p) = self.post.as_mut() {
            p.t = post_targets(&self.device, self.format, &p.layout, &p.sampler, rw, rh);
        }
    }

    fn pane_dims(&self, total_w: u32, total_h: u32) -> (u32, u32) {
        self.triptych.as_ref().map_or((total_w, total_h), |t| (t.pane_w, t.pane_h))
    }

    /// Upload any newly decoded 1280×720 RGBA frame from `stream`; returns true when in-glass video is active.
    fn sync_video(&self, stream: Option<&audio::VideoStream>) -> bool {
        let Some(s) = stream else { return false };
        if !s.has_frame() {
            return false;
        }
        if let Some((seq, rgba)) = s.take_newer(self.video_gpu.seq.get()) {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.video_gpu.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &rgba,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * audio::VIDEO_W), rows_per_image: Some(audio::VIDEO_H) },
                wgpu::Extent3d { width: audio::VIDEO_W, height: audio::VIDEO_H, depth_or_array_layers: 1 },
            );
            self.video_gpu.seq.set(seq);
        }
        true
    }

    fn draw_video(&self, out: &wgpu::TextureView, frame: &FrameUniform) {
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(frame));
        let cabin_on = frame.ui[0] > 0.001 || frame.ui[2] > 0.5 || frame.look[3] > 0.0 || frame.qr[7][1] != 0;
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: out,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        if frame.groups[3] < 0.5 {
            pass.set_bind_group(0, &self.frame_bind, &[]);
            pass.set_bind_group(1, &self.video_gpu.bind, &[]);
            pass.set_pipeline(&self.video_gpu.pipe);
            pass.draw(0..3, 0..1);
            if cabin_on {
                pass.set_pipeline(&self.video_gpu.cabin);
                pass.draw(0..3, 0..1);
            }
        } else if frame.ui[0] > 0.5 {
            pass.set_bind_group(0, &self.frame_bind, &[]);
            pass.set_pipeline(&self.video_gpu.cabin);
            pass.draw(0..3, 0..1);
        }
        drop(pass);
        self.queue.submit([enc.finish()]);
    }

    fn draw_triptych_video(&self, out: &wgpu::TextureView, total_w: u32, total_h: u32, frames: &[FrameUniform; 3]) {
        let Some(t) = self.triptych.as_ref() else { return };
        let (pw, ph, pad, gap) = triptych_metrics(total_w, total_h);
        {
            let mut enc = self.device.create_command_encoder(&Default::default());
            let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.004, g: 0.005, b: 0.008, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            drop(_pass);
            self.queue.submit([enc.finish()]);
        }
        for (idx, frame) in frames.iter().enumerate() {
            self.draw_video(&t.pane_view, frame);
            let mut enc = self.device.create_command_encoder(&Default::default());
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            let x = pad + (idx as u32) * (pw + gap);
            pass.set_viewport(x as f32, pad as f32, pw as f32, ph as f32, 0.0, 1.0);
            pass.set_bind_group(0, &self.frame_bind, &[]);
            pass.set_bind_group(1, &t.bind, &[]);
            pass.set_pipeline(&t.blit);
            pass.draw(0..3, 0..1);
            drop(pass);
            self.queue.submit([enc.finish()]);
        }
    }

    /// Render all 3 cabin windows (`Left | Center | Right`) side-by-side onto `out` separated by dark cabin mullions.
    #[allow(clippy::too_many_arguments)]
    fn draw_triptych(&self, out: &wgpu::TextureView, total_w: u32, total_h: u32, frames: &[FrameUniform; 3], cards: &[clouds::Card], flybys: &[flyby::Sprite3D], allow_bloom: bool) {
        let Some(t) = self.triptych.as_ref() else { return };
        let (pw, ph, pad, gap) = triptych_metrics(total_w, total_h);
        // Clear the cabin bulkhead background once.
        {
            let mut enc = self.device.create_command_encoder(&Default::default());
            let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.004, g: 0.005, b: 0.008, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            drop(_pass);
            self.queue.submit([enc.finish()]);
        }
        for (idx, frame) in frames.iter().enumerate() {
            self.draw(&t.pane_view, frame, cards, flybys, allow_bloom);
            let mut enc = self.device.create_command_encoder(&Default::default());
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            let x = pad + (idx as u32) * (pw + gap);
            pass.set_viewport(x as f32, pad as f32, pw as f32, ph as f32, 0.0, 1.0);
            pass.set_bind_group(0, &self.frame_bind, &[]);
            pass.set_bind_group(1, &t.bind, &[]);
            pass.set_pipeline(&t.blit);
            pass.draw(0..3, 0..1);
            drop(pass);
            self.queue.submit([enc.finish()]);
        }
    }

    fn draw(&self, out: &wgpu::TextureView, frame: &FrameUniform, cards: &[clouds::Card], flybys: &[flyby::Sprite3D], allow_bloom: bool) {
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(frame));
        if !cards.is_empty() {
            self.queue.write_buffer(&self.cards, 0, bytemuck::cast_slice(cards));
        }
        if !flybys.is_empty() {
            self.queue.write_buffer(&self.flybys, 0, bytemuck::cast_slice(flybys));
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        // Standby blackout (`groups.w > 0.5`) or 100% fully-closed blind (`ui.x >= 0.999`):
        // render directly onto `out` at full native resolution (skipping 3D & bloom passes, and safe at any `--scale`)!
        // While the blind is gliding down or up (`ui.x < 0.999`), the full 3D flight renders smoothly underneath!
        if frame.groups[3] > 0.5 || frame.ui[0] >= 0.999 {
            let (b_view, b_resolve, cabin_pipe) = if let Some(p) = &self.post {
                (out, None, &p.cabin)
            } else {
                match &self.color {
                    Some(ms) => (ms, Some(out), &self.cabin),
                    None => (out, None, &self.cabin),
                }
            };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: b_view,
                    depth_slice: None,
                    resolve_target: b_resolve,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: if b_resolve.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    },
                })],
                ..Default::default()
            });
            if frame.groups[3] <= 0.5 {
                pass.set_bind_group(0, &self.frame_bind, &[]);
                pass.set_pipeline(cabin_pipe);
                pass.draw(0..3, 0..1);
            }
            drop(pass);
            self.queue.submit([enc.finish()]);
            return;
        }
        // Refresh the precomputed 256×128 panoramic sky + high-cirrus LUT only when sun/weather/filter/lightning
        // changes or once every 24 frames (~0.04 ms amortized), saving ~1M per-pixel atmospheric evaluations!
        let use_sky_lut = frame.look[3] > 0.5;
        if use_sky_lut {
            let key = [
                (frame.sun[0] * 1000.0) as i32,
                (frame.sun[1] * 1000.0) as i32,
                (frame.sun[2] * 1000.0) as i32,
                (frame.air[2] * 500.0) as i32,
                (frame.air[3] * 200.0) as i32,
                (frame.fx[0] * 10.0) as i32 ^ ((frame.ui[3] * 100.0) as i32),
            ];
            let (prev_key, age) = self.sky_lut_stamp.get();
            if key != prev_key || age >= 24 {
                self.sky_lut_stamp.set((key, 0));
                let mut lut_pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("sky-lut-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.sky_lut_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                lut_pass.set_bind_group(0, &self.frame_bind, &[]);
                lut_pass.set_pipeline(&self.sky_lut_pipe);
                lut_pass.draw(0..3, 0..1);
            } else {
                self.sky_lut_stamp.set((prev_key, age + 1));
            }
        }
        // The glow fades in with the night (shader: smoothstep from 0.02); when render_scale > 1.0
        // the 3D scene always draws to the scaled `p.t.scene` and upscales cleanly to `out`.
        let bloom_on = self.bloom && allow_bloom && frame.sun[3] > 0.02;
        let scaled = self.scale > 1.01;
        let post = self.post.as_ref().filter(|_| bloom_on || scaled);
        let cabin_on = frame.ui[0] > 0.001 || frame.ui[2] > 0.5 || frame.air[1] > 0.0 || frame.look[3] > 0.0 || frame.qr[7][1] != 0;
        {
            let target = post.map_or(out, |p| &p.t.scene);
            let (view, resolve) = match &self.color {
                Some(ms) => (ms, Some(target)),
                None => (target, None),
            };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: resolve,
                    // The MSAA buffer is resolved into `out` and can go; without MSAA it IS `out`.
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: if resolve.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frame_bind, &[]);
            let planes = frustum_planes(&frame.view_proj);
            // Early-Z front-to-back opaque order (737 wing -> 16-sector frustum-culled 3D buildings -> trees -> ground -> sky):
            // skips ~72% of out-of-view geometry on CPU AND skips ground_fs/sky_fs under covered pixels via Early-Z!
            if let Some((vb, ib, n)) = self.wing.as_ref().filter(|_| (frame.qr[7][3] & 1) == 0) {
                pass.set_pipeline(&self.wing_pipe);
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..*n, 0, 0..1);
            }
            if let Some(c) = &self.city {
                pass.set_pipeline(&self.building);
                pass.set_bind_group(1, &c.bind, &[]);
                pass.set_bind_group(2, &self.close_bind, &[]);
                pass.set_vertex_buffer(0, c.vb.slice(..));
                pass.set_index_buffer(c.ib.slice(..), wgpu::IndexFormat::Uint32);
                for_each_visible_span(&c.sectors, c.count, &planes, |span| {
                    pass.draw_indexed(span, 0, 0..1);
                });
            }
            if let Some((buf, n, sectors)) = self.trees.as_ref() {
                pass.set_pipeline(&self.tree);
                pass.set_vertex_buffer(0, buf.slice(..));
                for_each_visible_span(sectors, *n, &planes, |span| {
                    pass.draw(0..4, span);
                });
            }
            pass.set_pipeline(&self.ground);
            pass.set_bind_group(2, &self.close_bind, &[]);
            for p in &self.patches {
                pass.set_bind_group(1, &p.bind, &[]);
                pass.set_vertex_buffer(0, p.vb.slice(..));
                pass.set_index_buffer(p.ib.slice(..), wgpu::IndexFormat::Uint32);
                for_each_visible_span(&p.sectors, p.count, &planes, |span| {
                    pass.draw_indexed(span, 0, 0..1);
                });
            }
            if use_sky_lut {
                pass.set_bind_group(1, &self.sky_lut_bind, &[]);
                pass.set_pipeline(&self.sky_fast);
            } else {
                pass.set_pipeline(&self.sky);
            }
            pass.draw(0..3, 0..1);
            // stars.ts: the mesh is disabled while its gain is at or under 0.01.
            if frame.sky[2] > 0.01 {
                pass.set_pipeline(&self.star);
                pass.set_vertex_buffer(0, self.stars.0.slice(..));
                pass.draw(0..4, 0..self.stars.1);
            }
            // haze.ts: the sheet is disabled while its gain is at or under 0.002.
            if frame.sky[3] > 0.002 {
                pass.set_pipeline(&self.haze_pipe);
                pass.set_bind_group(1, &self.haze.bind, &[]);
                pass.set_vertex_buffer(0, self.haze.vb.slice(..));
                pass.set_index_buffer(self.haze.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.haze.count, 0, 0..1);
            }
            // main.ts: the lamps mesh is disabled while lampAlpha is at or under 0.002.
            if let Some((buf, n, sectors)) = self.lamps.as_ref().filter(|_| frame.screen[3] > 0.002) {
                pass.set_pipeline(&self.lamp);
                pass.set_vertex_buffer(0, buf.slice(..));
                for_each_visible_span(sectors, *n, &planes, |span| {
                    pass.draw(0..4, span);
                });
            }
            if !flybys.is_empty() {
                pass.set_pipeline(&self.flyby_pipe);
                pass.set_vertex_buffer(0, self.flybys.slice(..));
                pass.draw(0..4, 0..flybys.len() as u32);
            }
            if !cards.is_empty() {
                pass.set_pipeline(&self.cloud);
                pass.set_bind_group(1, &self.cloud_bind, &[]);
                pass.set_vertex_buffer(0, self.cards.slice(..));
                pass.draw(0..4, 0..cards.len() as u32);
            }
            // Under the post pass the cabin (a white blind) is drawn after the glow, not into it.
            if cabin_on && post.is_none() {
                pass.set_pipeline(&self.cabin);
                pass.draw(0..3, 0..1);
            }
        }
        if let Some(p) = post {
            let mut full = |to: &wgpu::TextureView, pipe: &wgpu::RenderPipeline, from: usize| {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: to, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                    ..Default::default()
                });
                pass.set_bind_group(0, &self.frame_bind, &[]);
                pass.set_bind_group(1, &p.t.binds[from], &[]);
                pass.set_pipeline(pipe);
                pass.draw(0..3, 0..1);
            };
            if bloom_on {
                full(&p.t.a, &p.bright, 0);
                full(&p.t.b, &p.blur_h, 1);
                full(&p.t.a, &p.blur_v, 2);
                full(out, if cabin_on { &p.compose_cabin } else { &p.compose }, 3);
            } else {
                full(out, if cabin_on { &p.blit_cabin } else { &p.blit }, 0);
            }
        }
        self.queue.submit([enc.finish()]);
    }
}

/// Without MSAA the colour is written straight to the output, so it must be stored.
fn targets(device: &wgpu::Device, format: wgpu::TextureFormat, msaa: u32, w: u32, h: u32) -> (Option<wgpu::TextureView>, wgpu::TextureView) {
    let make = |format, usage| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: msaa,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let color = (msaa > 1).then(|| make(format, wgpu::TextureUsages::RENDER_ATTACHMENT));
    (color, make(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT))
}

/// --shot: one 2560×1080 frame (the wall's mode) to a PNG, no window.
fn shot(a: &Args, path: &str) {
    let mut scene = Scene::load(a);
    let inst = instance(None);
    let (_adapter, device, queue) = pollster::block_on(adapter_device(&inst, None));
    let (w, h) = if a.triptych { (3200u32, 960u32) } else { (2560u32, 1080u32) };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let r = Renderer::new(device, queue, format, a.msaa, &scene, w, h);
    let out = r.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    // AERO_SHOT_STRIKE=1: the shot is taken at the storm's next strike, for checking the flash.
    let sec = if std::env::var("AERO_SHOT_STRIKE").is_ok() { (0..40_000).map(|i| a.sec + i as f64 * 0.02).find(|&t| scene.bolt(t).is_some_and(|b| b.0 > 0.9)).unwrap_or(a.sec) } else { a.sec };
    let (pw, ph) = r.pane_dims(w, h);
    let decorate = |mut f: FrameUniform, show_qr: bool| {
        if let Some(v) = std::env::var("AERO_SHOT_UI").ok().and_then(|v| v.split(',').map(|x| x.parse::<f32>().ok()).collect::<Option<Vec<_>>>()).filter(|v| v.len() == 2) {
            f.ui = [v[0], f.ui[1], v[1], f.ui[3]];
        }
        if let Ok(from) = std::env::var("AERO_SHOT_FROM") {
            f.origin = flight::label(&from);
        }
        if show_qr
            && let Ok(url) = std::env::var("AERO_SHOT_QR")
            && let Some(mut q) = qr::encode_uniform(&url, true)
        {
            q[7][2] = f.qr[7][2];
            q[7][3] = f.qr[7][3];
            f.qr = q;
        }
        f
    };
    let vid_stream = a.video.as_deref().and_then(|id| audio::VideoStream::start(a.wall.as_deref(), id, 0.0, true));
    if let Some(ref vs) = vid_stream {
        let t0 = Instant::now();
        while !vs.has_frame() && t0.elapsed().as_secs_f64() < 4.5 {
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }
    let video_ready = r.sync_video(vid_stream.as_ref());
    let out_view = out.create_view(&Default::default());
    if a.triptych {
        let f_l = decorate(scene.frame_pane(sec, pw, ph, Some(-1)), false);
        let f_c = decorate(scene.frame_pane(sec, pw, ph, Some(0)), true);
        let f_r = decorate(scene.frame_pane(sec, pw, ph, Some(1)), false);
        if video_ready {
            r.draw_triptych_video(&out_view, w, h, &[f_l, f_c, f_r]);
        } else {
            let cards = scene.cards(sec, &f_c).to_vec();
            let flybys = scene.flybys(sec, &f_c);
            r.draw_triptych(&out_view, w, h, &[f_l, f_c, f_r], &cards, flybys, true);
        }
    } else {
        let f = decorate(scene.frame(sec, w, h), true);
        if video_ready {
            r.draw_video(&out_view, &f);
        } else {
            let cards = scene.cards(sec, &f).to_vec();
            let flybys = scene.flybys(sec, &f);
            r.draw(&out_view, &f, &cards, flybys, true);
        }
    }
    if let Ok(alpha_s) = std::env::var("AERO_SHOT_SPLASH")
        && let Ok(alpha) = alpha_s.parse::<f32>()
    {
        let splash = BootSplashGpu::new(r.device.clone(), r.queue.clone(), format);
        splash.draw(&out_view, (w, h), 0.8, alpha, alpha >= 0.999, true);
    }
    let buf = r.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (w * h * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut enc = r.device.create_command_encoder(&Default::default());
    // 2560 × 4 bytes is a multiple of 256, so rows need no padding.
    enc.copy_texture_to_buffer(
        out.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    r.queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |res| res.expect("map"));
    r.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    let data = buf.slice(..).get_mapped_range().expect("mapped").to_vec();
    image::RgbaImage::from_raw(w, h, data).expect("frame").save(path).expect("write png");
    eprintln!("aero-rs: wrote {path}");
}

/// The windowed run: the kiosk on a Pi, a window on the Mac.
struct App {
    args: Args,
    scene: Option<Scene>,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    config: Option<wgpu::SurfaceConfiguration>,
    renderer: Option<Renderer>,
    meter: Option<meter::Meter>,
    start: Instant,
    /// The wall's live sync handle (pushes + lead clock offset + auto-discovery), and a pending changeover.
    wall: Option<wall::WallSync>,
    next: Option<(f64, std::thread::JoinHandle<Scene>)>,
    pending_scene_load: Option<(f64, Args)>,
    /// Frames in a row with no surface texture: X restarted or the device was lost.
    lost: u32,
    /// The visit slot flying (or being built), and the wall as last pushed: the slot rollover's plan.
    slot: f64,
    last_wall: Option<wall::Wall>,
    /// Where the scene being built is, for the blind's label.
    next_place: Option<String>,
    /// Frames presented, blank state, and occluded state, for the watchdog / heartbeat thread.
    frames: std::sync::Arc<std::sync::atomic::AtomicU32>,
    blank_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    occluded_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    notified_ready: bool,
    touch: Touch,
    cabin_ctrl: audio::CabinControl,
    cabin_sound: Option<audio::Sound>,
    music: Option<audio::Sound>,
    video: Option<audio::VideoStream>,
    chime_seq: u32,
    prev_agl: Option<(Instant, f32)>,
    thermal: meter::ThermalGuard,
    ///Pre-encoded 29×29 `/admin` QR matrix (slot [7][1] toggled when shown), hide deadline, and local browser URL.
    qr_bits: Option<[[u32; 4]; 8]>,
    qr_until: Option<Instant>,
    qr_lead_port: Option<u16>,
    qr_refresh_at: Instant,
    local_admin_url: String,
    server_handle: Option<server::ServerHandle>,
    local_pushed_ver: f64,
    last_applied_ver: f64,
    wall_covering: bool,
    wall_hold_triggered: bool,
    auto_random_at: Instant,
    next_auto_dwell_sec: f64,
    random_salt: u64,
    /// Authentic `AERO WINDOW · ZYETA × SWA` startup boot screen + async cold-boot scene loader.
    splash_gpu: Option<BootSplashGpu>,
    boot_loader: Option<(Instant, String, std::thread::JoinHandle<Scene>)>,
    boot_dissolve: f32,
    boot_dissolve_last: Option<Instant>,
    /// Shuffled destination deck + background pre-warmed standby `Scene` for 0.0 s instant departures!
    deck: ShuffledDeck,
    prewarm: Option<(Args, std::thread::JoinHandle<Scene>)>,
    arrived_at: Instant,
    /// Dedicated parallel Linux `evdev` hardware touch thread (`ILITEK ILITEK-TP`, < 0.5 ms latency).
    parallel_touch: touch_evdev::ParallelTouchReader,
    touch_buf: Vec<touch_evdev::ParallelTouchEvent>,
}

impl Drop for App {
    fn drop(&mut self) {
        self.cabin_sound = None;
        self.music = None;
        self.video = None;
        audio::kill_all_children();
    }
}

/// A lone pane's gestures (cabin.ts loneGestures, and a hold): drag the blind down or up, pull past
/// the bottom lip to depart for another city, tap for the clock, hold to run the day.
#[derive(Default)]
struct Touch {
    at: (f64, f64),
    press: Option<(Instant, (f64, f64))>,
    press_blind: f32,
    dragging: bool,
    /// The blind: 0 open, 1 down; it eases to `target` when no finger holds it.
    blind: f32,
    target: f32,
    departing: bool,
    clock_on: bool,
    last: Option<Instant>,
    /// The one finger that counts, and when the last departure was (its cooldown).
    finger: Option<(u64, f64)>,
    departed: Option<Instant>,
    /// Recent tap timestamps for triple-click / triple-tap reset, and when manual clock override began.
    taps: Vec<Instant>,
    manual_clock_at: Option<Instant>,
    /// Counts manual departures so consecutive fly-bys walk cleanly through all 9 destinations
    /// and alternate wing rows ("over" / "behind") without ever getting stuck or repeating.
    flyby_index: usize,
    /// Timestamp when the blind first reached full close (for a calm 0.35s changeover dwell).
    blind_closed_at: Option<Instant>,
}

/// What a touch event does, given the finger already down. One finger drives the glass: a second
/// one landing cancels the gesture (a palm, a child's other hand), and stray fingers are ignored.
#[derive(Debug, PartialEq)]
enum Act {
    Press,
    Move,
    Release,
    Cancel,
    Ignore,
}

/// `now` is seconds on any steady clock. The slot holds the finger and its last event's second: an
/// owner silent for HOLD_MAX_SEC is a lift the panel never sent, and the next finger takes over.
fn route(finger: &mut Option<(u64, f64)>, id: u64, phase: winit::event::TouchPhase, now: f64) -> Act {
    use winit::event::TouchPhase::*;
    match (phase, *finger) {
        (Started, Some((_, seen))) if now - seen <= HOLD_MAX_SEC => Act::Cancel,
        (Started, _) => {
            *finger = Some((id, now));
            Act::Press
        }
        (Moved, Some((f, _))) if f == id => {
            *finger = Some((id, now));
            Act::Move
        }
        (Ended, Some((f, _))) if f == id => {
            *finger = None;
            Act::Release
        }
        (Cancelled, Some((f, _))) if f == id => {
            *finger = None;
            Act::Cancel
        }
        _ => Act::Ignore,
    }
}

/// Brief anti-bounce guard after a blind-drag departure so consecutive fly-bys work right away
/// without accidental double-triggers while lifting a finger.
const DEPART_COOLDOWN_SEC: f64 = 1.5;
/// A hold stops running the day after this long: something leaning on the glass, not a finger.
const HOLD_MAX_SEC: f64 = 45.0;
/// Three clicks/taps within this window toggle the on-glass `/admin` QR remote.
const TRIPLE_TAP_WINDOW_SEC: f64 = 0.90;
/// Seconds of idle after a manual time scrub before automatically gliding back to real live solar time.
const AUTO_LIVE_RESET_SEC: f64 = 90.0;

impl App {
    /// True only on follower outer panes (`--role left` / `--role right` without a local `/admin` server).
    /// The Center Lead Pi (`server_handle.is_some()`) and standalone / `--triptych` windows can initiate
    /// coordinated departures & auto-randomisation across all 3 displays!
    fn is_follower_only(&self) -> bool {
        self.args.wall_locked && self.server_handle.is_none()
    }

    /// True if this display should render the centered `AERO WINDOW · ZYETA × SWA` wordmark on cold boot
    /// (solo, `--triptych`, or `--role center`). Outer physical Pis (`left`, `right`) render matching
    /// black glass + breathing indigo horizon glow so the 3-display wall boots as one unified installation!
    fn splash_shows_wordmark(&self) -> bool {
        !matches!(self.args.role.as_deref(), Some("left" | "right"))
    }

    fn qr_visible(&self) -> bool {
        self.qr_bits.is_some() && self.qr_until.is_some_and(|u| Instant::now() < u)
    }

    fn toggle_qr(&mut self, secs: u64) {
        self.refresh_qr_payload(true);
        if self.qr_bits.is_none() {
            return;
        }
        if self.qr_visible() {
            self.qr_until = None;
        } else {
            self.qr_until = Some(Instant::now() + std::time::Duration::from_secs(secs));
        }
    }

    /// Refresh the on-glass 29×29 QR payload when WiFi Assist transitions between Venue LAN,
    /// `Aero-Window` Hotspot Auto-Join QR (`WIFI:T:WPA;S:Aero-Window;P:aerowindow;;`), and `http://10.42.0.1:3000`.
    fn refresh_qr_payload(&mut self, force: bool) {
        if !force && (!self.qr_visible() || self.qr_refresh_at.elapsed().as_secs_f64() < 2.0) {
            return;
        }
        self.qr_refresh_at = Instant::now();
        let target = if let Some(port) = self.qr_lead_port {
            wifi::smart_qr_target(port, self.start.elapsed().as_secs())
        } else if let Some(origin) = self.wall.as_ref().and_then(wall::WallSync::current_origin) {
            origin
        } else {
            return;
        };
        if let Some(bits) = qr::encode_uniform(&target, true) {
            self.qr_bits = Some(bits);
        }
    }

    fn open_admin_browser(&self) {
        let url = self.local_admin_url.clone();
        eprintln!("aero-rs: opening {url}");
        let bin = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = std::process::Command::new(bin)
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    /// True if physical window coordinates `(x, y)` fall inside the bottom-right QR / Settings corner zone.
    fn hit_qr_corner(&self, x: f64, y: f64) -> bool {
        let Some(cfg) = self.config.as_ref() else { return false };
        let (pane_x, pw, ph) = if self.args.triptych {
            let (pw, ph, pad, gap) = triptych_metrics(cfg.width, cfg.height);
            // QR is displayed on the Center window (idx 1) in triptych mode.
            ((pad + pw + gap) as f64, pw as f64, ph as f64)
        } else {
            (0.0, cfg.width as f64, cfg.height as f64)
        };
        let (lx, ly) = (x - pane_x, if self.args.triptych { y - triptych_metrics(cfg.width, cfg.height).2 as f64 } else { y });
        let side = (ph * 0.23).clamp(168.0, 276.0);
        let margin = ph * 0.065;
        let (min_x, min_y) = (pw - side - margin, ph - side - margin);
        lx >= min_x && lx <= min_x + side && ly >= min_y && ly <= min_y + side
    }

    fn press(&mut self) {
        self.press_at(Instant::now());
    }

    fn press_at(&mut self, at: Instant) {
        self.wall_hold_triggered = false;
        if self.scene.is_none() || self.boot_loader.is_some() {
            return;
        }
        if !self.touch.departing {
            self.touch.press = Some((at, self.touch.at));
            self.touch.press_blind = self.touch.blind;
            self.touch.dragging = false;
        }
    }

    /// Drain all hardware touch events captured in parallel on the Linux `evdev` thread!
    fn drain_parallel_touch(&mut self) {
        let Some((w, h)) = self.config.as_ref().map(|c| (c.width.max(1) as f64, c.height.max(1) as f64)) else {
            return;
        };
        let mut buf = std::mem::take(&mut self.touch_buf);
        self.parallel_touch.drain(&mut buf);
        for ev in &buf {
            let phase = match ev.phase {
                touch_evdev::ParallelPhase::Started => winit::event::TouchPhase::Started,
                touch_evdev::ParallelPhase::Moved => winit::event::TouchPhase::Moved,
                touch_evdev::ParallelPhase::Ended => winit::event::TouchPhase::Ended,
                touch_evdev::ParallelPhase::Cancelled => winit::event::TouchPhase::Cancelled,
            };
            let now_s = ev.at.saturating_duration_since(self.start).as_secs_f64();
            let (px, py) = (ev.norm_x * w, ev.norm_y * h);
            match route(&mut self.touch.finger, ev.id, phase, now_s) {
                Act::Press => {
                    self.moved(px, py);
                    self.press_at(ev.at);
                }
                Act::Move => self.moved(px, py),
                Act::Release => {
                    self.moved(px, py);
                    self.release();
                }
                Act::Cancel => self.cancel(),
                Act::Ignore => {}
            }
        }
        buf.clear();
        self.touch_buf = buf;
    }

    fn moved(&mut self, x: f64, y: f64) {
        self.touch.at = (x, y);
        if self.is_follower_only() || self.scene.is_none() || self.boot_loader.is_some() {
            return;
        }
        let (Some((_, (x0, y0))), Some(cfg)) = (self.touch.press, self.config.as_ref()) else { return };
        // 24 physical px of travel makes it a drag (generous on 2x Retina trackpads so triple-taps never misfire).
        if (x - x0).hypot(y - y0) > 24.0 {
            self.touch.dragging = true;
        }
        if self.touch.dragging {
            let ph = if self.args.triptych {
                triptych_metrics(cfg.width, cfg.height).1.max(64) as f64
            } else {
                cfg.height.max(64) as f64
            };
            self.touch.blind = (self.touch.press_blind + ((y - y0) / ph) as f32).clamp(0.0, 1.0);
        }
    }

    fn set_blind_closed(&mut self, closed: bool) {
        self.args.blind_mode = closed;
        if closed {
            self.args.blank = false;
        }
        if let Some(s) = self.scene.as_mut() {
            s.blind_mode = closed;
            if closed {
                s.blank = false;
            }
        }
        self.touch.target = if closed { 1.0 } else { 0.0 };
        eprintln!("aero-rs: window blind -> {}", if closed { "down (closed)" } else { "up (open)" });
        self.sync_local_to_server();
    }

    fn toggle_blind(&mut self) {
        let next_closed = !(self.args.blind_mode || self.touch.target > 0.5);
        self.set_blind_closed(next_closed);
    }

    fn current_flight_sec(&self) -> f64 {
        self.wall.as_ref().map_or_else(|| self.args.sec + self.start.elapsed().as_secs_f64(), wall::WallSync::wall_now)
    }

    /// Push local keyboard/scroll changes into the built-in `/admin` server so browsers & follower Pis stay synced.
    fn sync_local_to_server(&mut self) {
        if let Some(ref srv) = self.server_handle {
            let json = self.args.to_wall_json();
            if let Some(v) = srv.sync_local(&json) {
                self.local_pushed_ver = v as f64;
            }
        }
    }

    /// Broadcast a coordinated wall push across all 3 physical Raspberry Pis when this instance is the
    /// Center Lead Pi (`wall_locked && server_handle.is_some()`). Returns `true` if handled via wall broadcast.
    fn broadcast_if_wall_lead(&mut self) -> bool {
        if self.args.wall_locked
            && let Some(ref srv) = self.server_handle
        {
            let json = self.args.to_wall_json();
            let _ = srv.broadcast_push(&json);
            return true;
        }
        false
    }

    /// Reset standalone overrides back to live real-world solar time, natural altitude/speed/dir, and open blind.
    fn reset_live(&mut self) {
        self.touch.manual_clock_at = None;
        self.touch.target = 0.0;
        self.touch.taps.clear();
        let now_sec = self.current_flight_sec();
        self.args.live = true;
        self.args.live_clock = true;
        self.args.alt = None;
        self.args.speed = DEFAULT_SPEED;
        self.args.dir = None;
        self.args.blind_mode = false;
        self.args.blank = false;
        if let Some(s) = self.scene.as_mut() {
            s.live = true;
            s.blind_mode = false;
            s.blank = false;
            s.set_alt(None, now_sec);
            s.set_speed(DEFAULT_SPEED, now_sec);
            let fsec = s.flight_sec(now_sec);
            s.track.set_dir_mode(None, fsec);
            eprintln!("aero-rs: reset to live solar time & natural flight");
        }
        self.sync_local_to_server();
    }

    /// Depart smoothly under the blind to a freshly randomised flight experience (place, weather,
    /// solar hour, altitude—including high above-clouds flights—and photographic filter).
    /// Reuses the pre-warmed standby `Scene` when ready for a 0.0 s instant city swap!
    fn depart_random(&mut self) {
        if self.is_follower_only() || self.touch.departing {
            return;
        }
        self.random_salt = self.random_salt.wrapping_add(1);
        let mut r = pick_random_experience(entropy_seed(self.random_salt), Some(&self.args.place));
        self.auto_random_at = Instant::now();
        self.next_auto_dwell_sec = pick_auto_dwell_sec(self.args.auto_random_min, self.random_salt);
        // On a 3-Pi physical wall Lead (`--role center`), broadcast via `ServerHandle::broadcast_push`
        // (`3.5 s` lead) so Left, Center, and Right Pis ALL lower their blinds and swap in unison!
        if self.args.wall_locked && self.server_handle.is_some() {
            if let Some((ref pa, _)) = self.prewarm
                && pa.place != self.args.place
            {
                r.place = pa.place.clone();
            }
            self.args.place = r.place.clone();
            self.args.follow_place = false;
            self.args.weather = Some(r.weather.clone());
            self.args.clock = r.clock;
            self.args.live = false;
            self.args.live_clock = false;
            self.args.alt = Some(r.alt);
            self.args.filter = r.filter.clone();
            self.args.under_clouds = r.under_clouds;
            self.args.blind_mode = false;
            self.args.blank = false;
            self.args.video = None;
            eprintln!(
                "aero-rs: 3-Pi wall random experience -> {} ({}, {:.1}h, {:.0}m AGL, filter={})",
                r.place, r.weather, r.clock, r.alt, r.filter
            );
            self.wall_covering = true;
            self.touch.target = 1.0;
            let _ = self.broadcast_if_wall_lead();
            return;
        }
        // Prefer the already pre-warmed city in RAM when ready so Randomise swaps in 0.0 s!
        let prewarmed = if self.prewarm.as_ref().is_some_and(|(pa, h)| pa.place != self.args.place && h.is_finished())
            && let Some((pa, h)) = self.prewarm.take()
        {
            r.place = pa.place;
            r.weather = pa.weather.unwrap_or(r.weather);
            Some(h)
        } else {
            self.prewarm = None;
            None
        };
        self.auto_random_at = Instant::now();
        self.args.place = r.place.clone();
        self.args.follow_place = false;
        self.args.weather = Some(r.weather.clone());
        self.args.clock = r.clock;
        self.args.live = false;
        self.args.live_clock = false;
        self.args.alt = Some(r.alt);
        self.args.filter = r.filter.clone();
        self.args.under_clouds = r.under_clouds.clone();
        self.args.blind_mode = false;
        self.args.blank = false;
        self.args.video = None;
        self.video = None;
        let mut a = self.args.clone();
        a.sec = unix_now();
        if a.seat.is_none() && !a.aero3_look {
            a.seat = Some(if self.random_salt.is_multiple_of(2) { "over".into() } else { "behind".into() });
        }
        let fast_tag = if prewarmed.is_some() { " [0.0s pre-warmed]" } else { "" };
        eprintln!(
            "aero-rs: random experience -> {} ({}, {:.1}h, {:.0}m AGL, filter={}){fast_tag}",
            r.place, r.weather, r.clock, r.alt, r.filter
        );
        self.touch.manual_clock_at = None;
        self.next_place = Some(a.place.clone());
        let handle = if let Some(h) = prewarmed {
            let (clk, alt, flt, ucld) = (r.clock, r.alt, r.filter, r.under_clouds);
            std::thread::spawn(move || {
                let mut s = h.join().unwrap_or_else(|_| Scene::load(&a));
                s.live = false;
                s.set_clock(clk);
                s.alt = Some(alt);
                s.filter = flt;
                s.under_clouds = ucld;
                s
            })
        } else {
            std::thread::spawn(move || Scene::load(&a))
        };
        self.next = Some((0.0, handle));
        (self.touch.target, self.touch.departing) = (1.0, true);
        self.sync_local_to_server();
    }

    /// Cycle through the curated photographic colour filters live (0 ms GPU update, `F` key).
    fn cycle_filter(&mut self) {
        const ORDER: [&str; 8] = ["natural", "polarized", "cinema", "vivid", "film", "cool", "noir", "ambient"];
        let idx = ORDER.iter().position(|&n| n == self.args.filter).unwrap_or(0);
        let next = ORDER[(idx + 1) % ORDER.len()];
        self.args.filter = next.into();
        if let Some(s) = self.scene.as_mut() {
            s.filter = next.into();
        }
        eprintln!("aero-rs: filter -> {next}");
        self.sync_local_to_server();
    }

    /// Trigger an immediate 3D sky fly-by across all 3 cabin windows (`T` key or `/admin` button).
    fn trigger_flyby_now(&mut self) {
        if self.args.flyby == "off" {
            self.args.flyby = "auto".into();
        }
        self.args.flyby_seq = self.args.flyby_seq.wrapping_add(1).max(1);
        if let Some(s) = self.scene.as_mut() {
            s.flyby = self.args.flyby.clone();
            s.flyby_seq = self.args.flyby_seq;
        }
        eprintln!("aero-rs: triggered 3D fly-by ({}, seq #{})", self.args.flyby, self.args.flyby_seq);
        self.sync_local_to_server();
    }

    /// Cycle 3D Sky Traffic mode (`Y` key: `auto` -> `jet` -> `birds` -> `balloons` -> `meteors` -> `off`).
    fn cycle_flyby_mode(&mut self) {
        const MODES: [&str; 6] = ["auto", "jet", "birds", "balloons", "meteors", "off"];
        let idx = MODES.iter().position(|&m| m == self.args.flyby).unwrap_or(0);
        let next = MODES[(idx + 1) % MODES.len()];
        self.args.flyby = next.into();
        if next != "off" {
            self.args.flyby_seq = self.args.flyby_seq.wrapping_add(1).max(1);
        }
        if let Some(s) = self.scene.as_mut() {
            s.flyby = self.args.flyby.clone();
            s.flyby_seq = self.args.flyby_seq;
        }
        eprintln!("aero-rs: 3D sky traffic -> {next}");
        self.sync_local_to_server();
    }

    /// Launch a curated Experience preset (keys `1`..`8` in standalone preview) under the blind.
    fn depart_preset(&mut self, name: &str, place: &str, weather: &str, clock: f64, alt: f64) {
        if self.args.wall_locked || self.touch.departing {
            return;
        }
        self.args.place = place.into();
        self.args.follow_place = false;
        self.args.weather = Some(weather.into());
        self.args.clock = clock;
        self.args.live = false;
        self.args.live_clock = false;
        self.args.alt = Some(alt);
        self.args.blind_mode = false;
        self.args.blank = false;
        let mut a = self.args.clone();
        a.sec = unix_now();
        eprintln!("aero-rs: experience '{name}' -> {place} ({weather}, {clock:.1}h, {alt:.0}m)");
        self.touch.manual_clock_at = Some(Instant::now());
        self.next_place = Some(a.place.clone());
        self.next = Some((0.0, std::thread::spawn(move || Scene::load(&a))));
        (self.touch.target, self.touch.departing) = (1.0, true);
        self.sync_local_to_server();
    }

    /// Build `Args` for the next randomized city in `self.deck` so pre-warming and `depart_next` match 1:1.
    fn plan_next_deck_args(&self, place: &str, next_flyby_idx: usize) -> Args {
        let mut a = self.args.clone();
        a.place = place.into();
        a.weather = None;
        a.alt = None;
        a.blind_mode = false;
        a.blank = false;
        a.sec = unix_now();
        if a.seat.is_none() && !a.aero3_look {
            a.seat = Some(if next_flyby_idx.is_multiple_of(2) { "over".into() } else { "behind".into() });
        }
        a.clock = self.scene.as_ref().map_or(a.clock, |s| s.clock);
        a.live = self.scene.as_ref().is_some_and(|s| s.live);
        a
    }

    /// Keep the next randomized city pre-warmed in background RAM (~2.2 s after arrival) so blind-drag,
    /// `N`, `X`, and `/admin` `"Fly Next City"` swap to 40k buildings & HD tiles in 0.0 s!
    fn poll_prewarm(&mut self) {
        if let Some(ref srv) = self.server_handle
            && let Some((ref pa, ref h)) = self.prewarm
        {
            srv.set_prepared_next(Some((pa.place.as_str(), h.is_finished())));
        }
        if self.scene.is_none()
            || self.boot_loader.is_some()
            || self.next.is_some()
            || self.pending_scene_load.is_some()
            || self.touch.departing
            || self.args.blank
            || self.args.aero3_look
            || self.args.seconds.is_some()
            || self.args.csv.is_some()
            || self.arrived_at.elapsed().as_secs_f64() < 2.2
        {
            return;
        }
        // On 3-Pi follower panes (`--role left` / `--role right`), pre-warm the EXACT upcoming city
        // hinted by the Center Lead Pi (`preparedNext` in `/api/wall`) so all 3 Pis swap in 0.0 s!
        if self.is_follower_only() {
            let Some(hinted) = self.wall.as_ref().and_then(wall::WallSync::prepared_next) else { return };
            if hinted == self.args.place || self.prewarm.as_ref().is_some_and(|(pa, _)| pa.place == hinted) {
                return;
            }
            if self.prewarm.as_ref().is_some_and(|(_, h)| !h.is_finished()) {
                return;
            }
            let prep_args = self.plan_next_deck_args(&hinted, self.touch.flyby_index.wrapping_add(1));
            let spawn_args = prep_args.clone();
            eprintln!("aero-rs: follower pre-warming lead's next city '{hinted}' in background RAM…");
            self.prewarm = Some((prep_args, std::thread::spawn(move || Scene::load_background(&spawn_args))));
            return;
        }
        if self.prewarm.is_some() {
            return;
        }
        let next_city = self.deck.peek_next(&self.args.place, &mut self.random_salt);
        let prep_args = self.plan_next_deck_args(next_city, self.touch.flyby_index.wrapping_add(1));
        let spawn_args = prep_args.clone();
        eprintln!("aero-rs: pre-warming next randomized city '{next_city}' in background RAM…");
        if let Some(ref srv) = self.server_handle {
            srv.set_prepared_next(Some((next_city, false)));
        }
        self.prewarm = Some((prep_args, std::thread::spawn(move || Scene::load_background(&spawn_args))));
    }

    /// Trigger a blind-down departure to the next randomized city in `self.deck` (used by blind-down drag, `b`/`n` keys, & Center Lead Pi).
    /// Adopts `self.prewarm` directly for a 0.0 s instant city swap!
    fn depart_next(&mut self) {
        if self.is_follower_only() || self.touch.departing {
            return;
        }
        self.touch.departed = Some(Instant::now());
        self.auto_random_at = Instant::now();
        self.next_auto_dwell_sec = pick_auto_dwell_sec(self.args.auto_random_min, self.random_salt.wrapping_add(17));
        self.touch.flyby_index = self.touch.flyby_index.wrapping_add(1);
        let place = self.deck.pop_next(&self.args.place, &mut self.random_salt);
        // On a physical 3-Pi Center Lead (`--role center`), broadcast via `/api/wall` (`3.5 s` lead)
        // so Left, Center, and Right Pis all lower their blinds together and adopt their pre-warmed scenes!
        if self.args.wall_locked && self.server_handle.is_some() {
            self.args.place = place.into();
            self.args.follow_place = false;
            self.args.weather = None;
            self.args.alt = None;
            self.args.blind_mode = false;
            self.args.blank = false;
            self.args.video = None;
            eprintln!("aero-rs: 3-Pi blind down, broadcasting coordinated departure for {place}");
            self.wall_covering = true;
            self.touch.target = 1.0;
            let _ = self.broadcast_if_wall_lead();
            return;
        }
        let a = self.plan_next_deck_args(place, self.touch.flyby_index);
        let handle = match self.prewarm.take() {
            Some((pa, h)) if pa.place == place => {
                eprintln!("aero-rs: blind down, departing for {place} [pre-warmed ready!]");
                h
            }
            _ => {
                eprintln!("aero-rs: blind down, departing for {place}");
                let spawn_a = a.clone();
                std::thread::spawn(move || Scene::load(&spawn_a))
            }
        };
        if let Some(ref srv) = self.server_handle {
            srv.set_prepared_next(None);
        }
        self.args.place = a.place.clone();
        self.args.follow_place = false;
        self.args.weather = None;
        self.args.alt = None;
        self.args.blind_mode = false;
        self.args.blank = false;
        self.next_place = Some(a.place);
        self.next = Some((0.0, handle));
        (self.touch.target, self.touch.departing) = (1.0, true);
        self.sync_local_to_server();
    }

    fn release(&mut self) {
        let Some((t0, (x0, y0))) = self.touch.press.take() else { return };
        let (dx, dy, dt) = (self.touch.at.0 - x0, self.touch.at.1 - y0, t0.elapsed().as_secs_f64());
        // Clicking the QR card (or the bottom-right QR corner in `--windowed` preview even after QR auto-hides)
        // opens `/settings` immediately in the browser and reveals the QR card!
        if self.args.windowed && !self.touch.dragging && dx.hypot(dy) <= 32.0 && dt < 0.55 && self.hit_qr_corner(self.touch.at.0, self.touch.at.1) {
            if !self.qr_visible() {
                self.qr_until = Some(Instant::now() + std::time::Duration::from_secs(45));
            }
            self.open_admin_browser();
            self.touch.dragging = false;
            return;
        }
        // Triple-click / triple-tap toggles the `/admin` QR code on ALL panes (standalone and wall-locked).
        if !self.touch.dragging && dx.hypot(dy) <= 32.0 && dt < 0.55 {
            let now = Instant::now();
            self.touch.taps.retain(|t| now.duration_since(*t).as_secs_f64() <= TRIPLE_TAP_WINDOW_SEC);
            self.touch.taps.push(now);
            if self.touch.taps.len() >= 3 {
                self.touch.taps.clear();
                self.toggle_qr(90);
                self.touch.dragging = false;
                return;
            }
            if !self.is_follower_only() {
                self.touch.clock_on = !self.touch.clock_on;
            }
            self.touch.dragging = false;
            return;
        }
        if self.is_follower_only() {
            self.touch.dragging = false;
            return;
        }
        if self.touch.dragging {
            let ph = self
                .config
                .as_ref()
                .map_or(720.0, |c| if self.args.triptych { triptych_metrics(c.width, c.height).1.max(64) as f64 } else { c.height.max(64) as f64 });
            if self.touch.press_blind >= 0.5 {
                // Blind started closed: dragging upward opens it smoothly; slight nudge eases back down.
                if self.touch.blind < 0.80 || dy < -40.0 {
                    self.set_blind_closed(false);
                } else {
                    self.touch.target = 1.0;
                }
            } else if (self.touch.blind >= 0.34 || dy >= ph * 0.24)
                && self.touch.departed.is_none_or(|t| t.elapsed().as_secs_f64() > DEPART_COOLDOWN_SEC)
            {
                // Pulling the blind down smoothly glides it closed (`ORIGIN ⌄ DESTINATION`),
                // swaps in 0.0 s to the pre-warmed new randomized destination, chimes, and glides open!
                self.depart_next();
            } else {
                self.touch.target = 0.0;
            }
        }
        self.touch.dragging = false;
    }

    /// A gesture abandoned: restore blind to its resting state (`blind_mode` or open).
    fn cancel(&mut self) {
        (self.touch.press, self.touch.dragging) = (None, false);
        if !self.touch.departing && !self.wall_covering {
            self.touch.target = if self.args.blind_mode { 1.0 } else { 0.0 };
        }
    }

    /// Once a frame: ease the blind, run the day under a held finger. Returns the uniform's ui.
    fn cabin(&mut self) -> [f32; 3] {
        let now = Instant::now();
        let is_follower = self.is_follower_only();
        let dt = self.touch.last.replace(now).map_or(0.0, |t| (now - t).as_secs_f32());
        if !self.touch.dragging {
            // Smooth critically-cushioned blind travel with soft ease-out near open/closed stops.
            let diff = self.touch.target - self.touch.blind;
            let step = (diff * (7.5 * dt).min(1.0)).clamp(-2.2 * dt, 2.2 * dt);
            self.touch.blind = (self.touch.blind + if diff.abs() < 0.002 { diff } else { step }).clamp(0.0, 1.0);
        }
        if self.touch.blind > 0.995 {
            self.touch.blind_closed_at.get_or_insert(now);
        } else {
            self.touch.blind_closed_at = None;
        }
        // Snappy 1.25s long-touch anywhere on glass summons/hides the Smart `/settings` QR & solar `HH:MM` clock
        // (forgiving up to 38 px of natural finger tremor so touchscreens trigger reliably!).
        const LONG_TOUCH_QR_SEC: f64 = 1.25;
        let held_long = self.touch.press.is_some_and(|(t0, (x0, y0))| {
            !self.touch.dragging && (self.touch.at.0 - x0).hypot(self.touch.at.1 - y0) <= 38.0 && t0.elapsed().as_secs_f64() >= LONG_TOUCH_QR_SEC
        });
        if !self.wall_hold_triggered && held_long {
            self.wall_hold_triggered = true;
            self.touch.clock_on = true;
            self.toggle_qr(60);
        }
        let show_tap_clock = !is_follower && self.touch.clock_on;
        if self.args.wall_locked {
            let cur_blind = self.touch.blind;
            let Some(scene) = self.scene.as_ref() else { return [0.0; 3] };
            return [cur_blind, scene.clock as f32, if show_tap_clock { 1.0 } else { 0.0 }];
        }
        let t = &mut self.touch;
        // A finger held still for 0.6 s runs the sun at two hours a second, with the clock up.
        let held = t.press.is_some_and(|(t0, _)| !t.dragging && (0.6..HOLD_MAX_SEC).contains(&t0.elapsed().as_secs_f64()));
        let Some(scene) = self.scene.as_mut() else { return [0.0; 3] };
        if held {
            scene.live = false;
            t.manual_clock_at = Some(now);
            scene.set_clock(scene.clock + 2.0 * dt as f64);
        } else if t.manual_clock_at.is_some_and(|m| now.duration_since(m).as_secs_f64() >= AUTO_LIVE_RESET_SEC) {
            t.manual_clock_at = None;
            scene.live = true;
            eprintln!("aero-rs: auto-returning to live solar time after {AUTO_LIVE_RESET_SEC:.0}s idle");
        }
        [t.blind, scene.clock as f32, if t.clock_on || held { 1.0 } else { 0.0 }]
    }
}

/// The change's two decisions this frame, from the pending scene's (due second, built): whether a
/// wall pane's blind should be coming down (from 2 s before the second), and whether to swap now.
/// A change under a blind (a wall's, or a departure's) waits for the blind to be fully down.
fn change_step(now: f64, next: Option<(f64, bool)>, on_wall: bool, departing: bool, blind: f32) -> (bool, bool) {
    let covering = on_wall && next.is_some_and(|(due, _)| now >= due - 2.0);
    let ready = next.is_some_and(|(due, built)| now >= due && built) && (!(departing || covering) || blind > 0.999);
    (covering, ready)
}

impl App {
    /// Lead-locked wall time when synced to a wall, or local Unix time when flying solo.
    fn wall_now(&self) -> f64 {
        self.wall.as_ref().map_or_else(unix_now, wall::WallSync::wall_now)
    }

    /// Live hot-switch of this display's Screen Position (`"left"` | `"center"` | `"right"` | `"solo"`)
    /// triggered from `/settings`: updates camera frustum slice, audio speaker mute, and Central auto-discovery!
    fn apply_screen_position(&mut self, pos: &str) {
        let new_role = match pos {
            "left" | "center" | "right" => Some(pos.to_string()),
            _ => None,
        };
        let role_sign = match pos {
            "left" => -1,
            "right" => 1,
            _ => 0,
        };
        let yaw = match pos {
            "left" => -self.args.yaw_deg.abs() * flight::RAD,
            "right" => self.args.yaw_deg.abs() * flight::RAD,
            _ => 0.0,
        };
        self.args.role = new_role.clone();
        self.args.yaw = yaw;
        self.args.wall_locked = new_role.is_some();
        self.args.audio = !matches!(pos, "left" | "right");
        if let Some(s) = self.scene.as_mut() {
            s.role_sign = role_sign;
            s.on_wall_role = new_role.is_some();
            s.yaw = yaw;
        }
        if matches!(pos, "left" | "right") {
            self.music = None;
            // Switch wall follower to auto-find Central Server (`10.42.0.1:3000` / UDP beacon / mDNS)!
            self.wall = Some(wall::follow(None, true, 0.0, 0));
        } else if pos == "center"
            && let Some(ref srv) = self.server_handle
        {
            let local = format!("http://127.0.0.1:{}", srv.port);
            self.args.wall = Some(local.clone());
            self.wall = Some(wall::follow(Some(local), false, self.last_applied_ver, 0));
            wall::broadcast_beacon(srv.port);
        }
        eprintln!("aero-rs: live screen position -> {pos} (role_sign={role_sign})");
    }

    /// A wall push: build its scene off the render thread now; swap it in on applyAt (main.ts
    /// reloads then, under its blind). In-process `/admin` pushes arrive in 0 ms via `server_handle`.
    fn changeover(&mut self) {
        if let Some(ref srv) = self.server_handle {
            srv.poll_schedule();
        }
        if let Some(pos) = self.server_handle.as_ref().and_then(server::ServerHandle::take_screen_position) {
            self.apply_screen_position(&pos);
        }
        let now = self.wall_now();
        let in_proc = self.server_handle.as_ref().and_then(server::ServerHandle::take_live_push);
        let net_push = self.wall.as_ref().and_then(|ws| ws.rx.try_iter().last());
        let incoming = match (in_proc, net_push) {
            (Some(a), Some(b)) => Some(if a.version >= b.version { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(w) = incoming
            && w.version > self.last_applied_ver
            && (w.version - self.local_pushed_ver).abs() > 1e-6
        {
            self.last_applied_ver = w.version;
            let due = w.apply_at.min(now + wall::MAX_WAIT_SEC);
            let mut a = self.args.plan(Some(&w), due);
            if let Some(live_origin) = self.wall.as_ref().and_then(wall::WallSync::current_origin) {
                a.wall = Some(live_origin);
            }
            // If an operator pushes an in-glass video stream, raise any closed shade/standby automatically so the video is visible!
            if a.video.is_some() && a.video != self.args.video {
                a.blind_mode = false;
                a.blank = false;
            }
            if (a.auto_random_min - self.args.auto_random_min).abs() > 0.05 {
                self.auto_random_at = Instant::now();
                self.next_auto_dwell_sec = pick_auto_dwell_sec(a.auto_random_min, self.random_salt.wrapping_add(31));
            }
            (self.slot, self.last_wall) = (flight::slot_at(due), Some(w.clone()));
            // Start or stop in-glass video stream and music playlist; dynamic cabin synth stays warm & live!
            let prev_tracks = self.args.tracks.clone();
            let prev_video = self.args.video.clone();
            let prev_vol = self.args.volume;
            let prev_blank = self.args.blank;
            let video_changed = a.video != prev_video || ((a.volume - prev_vol).abs() > 0.02 && a.video.is_some());
            let music_changed = a.tracks != prev_tracks || (a.volume - prev_vol).abs() > 0.02 || a.blank != prev_blank || a.video.is_some() != prev_video.is_some();
            if video_changed {
                self.video = None;
                self.video = video_for(&a);
            }
            if music_changed {
                self.music = None;
                if self.video.is_none() {
                    self.music = music_for(&a);
                }
            }
            let live_sec = self.current_flight_sec();
            // Keep `self.args` 100% synced with the pushed config so future departures keep every setting,
            // while preserving standalone `self.args.sec` and resolved `self.args.wall` origin.
            let prev_wall_origin = self.args.wall.clone();
            let prev_sec = self.args.sec;
            self.args = a.clone();
            self.args.sec = prev_sec;
            if self.args.wall.is_none() {
                self.args.wall = prev_wall_origin;
            }
            self.blank_flag.store(a.blank, std::sync::atomic::Ordering::Relaxed);
            if let Some(o) = &a.wall {
                report_unmet(&w, o);
            }
            // Always apply all live properties immediately to the active scene (even while a new city builds)!
            let anchor_sec = if self.args.wall_locked && w.apply_at > 0.0 { w.apply_at } else { live_sec };
            let needs_reload = self.scene.as_ref().is_none_or(|s| {
                let target_weather = a.weather.as_deref().unwrap_or(s.weather.name);
                s.place != a.place || s.weather.name != target_weather
            });
            if let (Some(r), Some(cfg)) = (self.renderer.as_mut(), self.config.as_ref()) {
                r.set_scale(a.scale, cfg.width, cfg.height);
            }
            if let Some(s) = self.scene.as_mut() {
                s.scale = if s.aero3_look { 1.0 } else { a.scale.clamp(1.0, 3.0) };
                s.live = a.live;
                if !a.live {
                    s.set_clock(a.clock);
                    self.touch.manual_clock_at = None;
                }
                if !needs_reload {
                    s.set_alt(a.alt, anchor_sec);
                }
                s.set_speed(a.speed, anchor_sec);
                let fsec = s.flight_sec(anchor_sec);
                s.track.set_dir_mode(a.dir.as_deref(), fsec);
                s.show_wing = a.wing;
                s.ride = a.ride;
                s.yaw = a.yaw;
                s.yaw_deg = a.yaw_deg;
                s.seat_spread = a.seat_spread;
                s.groups = a.groups;
                s.haze_mix = a.haze_mix;
                s.glow = a.glow;
                s.blank = a.blank;
                s.blind_mode = a.blind_mode;
                s.projection = a.projection;
                s.filter = a.filter.clone();
                s.exposure = a.exposure;
                s.contrast = a.contrast;
                s.saturation = a.saturation;
                s.warmth = a.warmth;
                s.clarity = a.clarity;
                s.vignette = a.vignette;
                s.under_clouds = a.under_clouds.clone();
                s.cloud_floor = a.cloud_floor;
                s.cloud_density = a.cloud_density;
                s.flyby = a.flyby.clone();
                s.flyby_seq = a.flyby_seq;
                if !self.touch.departing && !self.wall_covering {
                    self.touch.target = if a.blind_mode { 1.0 } else { 0.0 };
                }
            }
            if !needs_reload {
                // Cancel any superseded background scene build if the operator switched back to the already-active scene!
                self.next = None;
                self.pending_scene_load = None;
                self.next_place = None;
                self.wall_covering = false;
                if !self.touch.departing {
                    self.touch.target = if a.blind_mode { 1.0 } else { 0.0 };
                }
                eprintln!("aero-rs: wall v{} applied live in-place ({})", w.version, a.place);
            } else {
                // Adopt pre-warmed standby scene immediately when `/admin` pushes that prepared city!
                let prewarmed_match = match self.prewarm.take() {
                    Some((pa, h)) if pa.place == a.place && (a.weather.is_none() || pa.weather == a.weather) => Some(h),
                    other => {
                        self.prewarm = other;
                        None
                    }
                };
                if prewarmed_match.is_some()
                    && let Some(ref srv) = self.server_handle
                {
                    srv.set_prepared_next(None);
                }
                eprintln!(
                    "aero-rs: wall v{} ({}) due in {:.1}s{}",
                    w.version,
                    a.place,
                    due - now,
                    if prewarmed_match.is_some() { " [pre-warmed ready!]" } else { "" }
                );
                self.next_place = Some(a.place.clone());
                if let Some(h) = prewarmed_match {
                    self.pending_scene_load = None;
                    let live = a.live;
                    let clk = a.clock;
                    let alt = a.alt;
                    let flt = a.filter.clone();
                    let fby = a.flyby.clone();
                    let fseq = a.flyby_seq;
                    self.next = Some((
                        due,
                        std::thread::spawn(move || {
                            let mut s = h.join().unwrap_or_else(|_| Scene::load(&a));
                            s.live = live;
                            if !live {
                                s.set_clock(clk);
                            }
                            s.alt = alt;
                            s.filter = flt;
                            s.flyby = fby;
                            s.flyby_seq = fseq;
                            s
                        }),
                    ));
                } else if self.next.as_ref().is_some_and(|(_, h)| !h.is_finished()) {
                    // Coalesce rapid preset taps so at most ONE heavy background `Scene::load` runs at a time.
                    self.pending_scene_load = Some((due, a));
                } else {
                    self.pending_scene_load = None;
                    self.next = Some((due, std::thread::spawn(move || Scene::load_background(&a))));
                }
            }
        }
        if let Some((due, a)) = self.pending_scene_load.take() {
            if self.next.as_ref().is_some_and(|(_, h)| !h.is_finished()) {
                self.pending_scene_load = Some((due, a));
            } else {
                self.next_place = Some(a.place.clone());
                self.next = Some((due, std::thread::spawn(move || Scene::load_background(&a))));
            }
        }
        // main.ts: every 10-minute slot is a fresh flight (a new city when following the rotation, new
        // weather, a new track). The next visit is built ahead and swapped in on the slot's second, the
        // same second on every pane.
        else if self.wall.is_some() && self.next.is_none() && self.last_wall.as_ref().is_none_or(|w| w.mode.is_none()) {
            let ahead = flight::slot_at(now + ROLLOVER_LEAD_SEC);
            // `!=`: a clock stepped back (NTP) re-plans for the slot it is now in, not the one it left.
            if ahead != self.slot {
                let due = ahead * flight::DWELL_SEC;
                let a = self.args.plan(self.last_wall.as_ref(), due);
                eprintln!("aero-rs: slot {ahead} ({}) due in {:.1}s", a.place, due - now);
                self.slot = ahead;
                self.next_place = Some(a.place.clone());
                self.next = Some((due, std::thread::spawn(move || Scene::load_background(&a))));
            }
        }
        // Periodic auto-randomise experience timer (default: every 15 to 30 minutes -> moves to a new space!).
        // Pauses automatically while an in-glass video is streaming, while in standby, or when set to `0` ("Hold Space").
        if self.args.auto_random_min >= 0.5
            && !self.is_follower_only()
            && self.video.is_none()
            && !self.touch.departing
            && !self.wall_covering
            && !self.args.blank
            && !self.args.blind_mode
            && self.next.is_none()
            && self.auto_random_at.elapsed().as_secs_f64() >= self.next_auto_dwell_sec
        {
            self.depart_random();
        }
        // Lower the blind smoothly on ALL panes (standalone and wall-locked!) when a wall scene changeover is due!
        let lead_depart_pending = self.args.wall_locked
            && self.server_handle.is_some()
            && self.touch.departed.is_some_and(|t| t.elapsed().as_secs_f64() < 4.2);
        let (covering, ready) = change_step(now, self.next.as_ref().map(|(due, h)| (*due, h.is_finished())), self.wall.is_some(), self.touch.departing, self.touch.blind);
        if covering || lead_depart_pending {
            self.wall_covering = true;
            self.touch.target = 1.0;
        } else if self.wall_covering {
            self.wall_covering = false;
            if !self.touch.departing {
                self.touch.target = if self.args.blind_mode { 1.0 } else { 0.0 };
            }
        } else if self.args.wall_locked && !self.touch.dragging {
            self.touch.target = if self.args.blind_mode { 1.0 } else { 0.0 };
        }
        let (Some(_r), Some(cfg)) = (self.renderer.as_ref(), self.config.as_ref()) else { return };
        // Hold the closed blind briefly (0.35s) on departure/changeover so the city swap feels calm & seamless.
        let dwell_ok = !(self.touch.departing || covering)
            || self.touch.blind_closed_at.is_some_and(|t| t.elapsed().as_secs_f64() >= 0.35);
        if !ready || !dwell_ok {
            return;
        }
        let Some((due, h)) = self.next.take() else { return };
        self.wall_covering = false;
        let Ok(mut scene) = h.join() else {
            let end_target = if self.args.blind_mode { 1.0 } else { 0.0 };
            (self.touch.target, self.touch.departing, self.next_place) = (end_target, false, None);
            return eprintln!("aero-rs: the next scene failed to load; staying put");
        };
        if due > 0.0 {
            eprintln!("aero-rs: changed over {:+.2}s from the wall's second ({})", self.wall_now() - due, scene.place);
        } else {
            eprintln!("aero-rs: arrived at {}", scene.place);
        }
        let end_target = if scene.blind_mode { 1.0 } else { 0.0 };
        let (w, h) = (cfg.width, cfg.height);
        self.scene = None;
        if let Some(r_mut) = self.renderer.as_mut() {
            // In-place GPU buffer & pre-mipped texture swap: reuses all 17 compiled pipelines (< 20 ms, zero stutter!).
            r_mut.replace_scene(&scene, w, h);
        }
        scene.release_uploaded();
        self.scene = Some(scene);
        self.arrived_at = Instant::now();
        if self.prewarm.as_ref().is_some_and(|(pa, _)| pa.place == self.args.place) {
            self.prewarm = None;
        }
        self.chime_seq = self.chime_seq.wrapping_add(1);
        (self.touch.target, self.touch.departing, self.next_place) = (end_target, false, None);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = if self.args.triptych {
            Window::default_attributes()
                .with_title(format!("Aero Window · 3-Pane Wall — [S] Settings ({}) · [X] Randomise · [F] Filter · [T] Fly-By · [B] Blind", self.local_admin_url))
                .with_inner_size(winit::dpi::LogicalSize::new(1720.0, 560.0))
        } else {
            Window::default_attributes()
                .with_title(format!("Aero Window — [S] Settings ({}) · [X] Randomise · [F] Filter · [T] Fly-By · [B] Blind", self.local_admin_url))
        };
        if !self.args.windowed {
            // The Pi's X has no window manager (aero-xserver.service: xinit, sleep infinity), so
            // fullscreen is not honoured there: size the window to the monitor ourselves.
            let monitor = el.primary_monitor().or_else(|| el.available_monitors().next());
            if let Some(m) = &monitor {
                attrs = attrs.with_inner_size(m.size()).with_position(m.position()).with_decorations(false);
            }
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(monitor)));
        }
        let window = Arc::new(el.create_window(attrs).expect("window"));
        window.set_cursor_visible(self.args.windowed);
        if self.args.windowed {
            window.focus_window();
        }
        let inst = instance(Some(el.owned_display_handle()));
        let surface = inst.create_surface(window.clone()).expect("surface");
        let (adapter, device, queue) = pollster::block_on(adapter_device(&inst, Some(&surface)));
        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        // On Linux Wayland (`cage` KMS direct scanout), prefer tear-free triple-buffered `Mailbox` when
        // available so Broadcom V3D never stalls on quantized 16.7ms FIFO boundaries (`60 -> 30 -> 20 -> 15`).
        let present_mode = if !self.args.vsync {
            wgpu::PresentMode::AutoNoVsync
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64"))
            && !self.args.aero3_look
            && caps.present_modes.contains(&wgpu::PresentMode::Mailbox)
        {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 3 } else { 2 },
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: Default::default(),
        };
        surface.configure(&device, &config);
        let info = adapter.get_info();
        let aniso = if adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING) {
            if self.args.aero3_look {
                4
            } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
                8
            } else {
                16
            }
        } else {
            1
        };
        let bench_mode = self.args.aero3_look || self.args.seconds.is_some() || self.args.csv.is_some();
        if bench_mode {
            let mut scene = Scene::load(&self.args);
            let label = format!(
                "gpu=\"{}\" type={:?} backend={:?} size={}x{} present={:?} msaa={} aniso={} place={} clock={} alt={} weather={} clouds={}({} puffs) buildings={} lamps={}",
                info.name, info.device_type, info.backend, config.width, config.height, config.present_mode, self.args.msaa, aniso,
                self.args.place, self.args.clock, self.args.alt.map_or("visit".into(), |a| a.to_string()),
                scene.weather.name, self.args.clouds, scene.clouds.len(), scene.buildings.as_ref().map_or(0, |b| b.count), scene.lamps.len()
            );
            println!("RUN {label}");
            self.renderer = Some(Renderer::new(device, queue, format, self.args.msaa, &scene, config.width, config.height));
            scene.release_uploaded();
            let keep_all_samples = self.args.seconds.is_some() || self.args.csv.is_some();
            let mut meter = meter::Meter::new_with_mode(self.args.csv.as_deref(), keep_all_samples);
            meter.label = label;
            self.scene = Some(scene);
            self.meter = Some(meter);
            self.arrived_at = Instant::now();
        } else {
            // Instant-on appliance boot (< 40 ms): present the official `AERO WINDOW · ZYETA × SWA`
            // startup screen (`deploy/pi/branding/aero-splash.png`) at 60 FPS while the first city builds!
            let label_prefix = format!(
                "gpu=\"{}\" type={:?} backend={:?} size={}x{} present={:?} msaa={} aniso={}",
                info.name, info.device_type, info.backend, config.width, config.height, config.present_mode, self.args.msaa, aniso
            );
            let boot_args = self.args.clone();
            self.splash_gpu = Some(BootSplashGpu::new(device, queue, format));
            self.boot_loader = Some((Instant::now(), label_prefix, std::thread::spawn(move || Scene::load(&boot_args))));
            self.boot_dissolve = 1.0;
        }
        self.surface = Some(surface);
        self.config = Some(config);
        self.window = Some(window.clone());
        self.start = Instant::now();
        window.request_redraw();
    }

    /// Woken immediately by the parallel Linux `evdev` touch thread (< 0.5 ms from finger contact).
    fn user_event(&mut self, _el: &ActiveEventLoop, _: ()) {
        self.drain_parallel_touch();
        if let Some(ref w) = self.window {
            w.request_redraw();
        }
    }

    /// The loop is ending (on macOS the process exits without dropping the app): stop the players.
    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.cabin_sound = None;
        self.music = None;
        self.video = None;
        audio::kill_all_children();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested
            | WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Named(NamedKey::Escape), state: ElementState::Pressed, .. }, .. } => {
                // Stop audio/video subprocesses IMMEDIATELY before tearing down the event loop so
                // closing the window on macOS/Linux never leaves orphaned ffplay/mpv sound playing!
                self.cabin_sound = None;
                self.music = None;
                self.video = None;
                audio::kill_all_children();
                if let Some(m) = self.meter.as_mut() {
                    m.summary();
                }
                el.exit();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("q") => {
                self.toggle_qr(90);
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. }
                if ch.eq_ignore_ascii_case("o") || ch.eq_ignore_ascii_case("a") || ch.eq_ignore_ascii_case("s") =>
            {
                self.open_admin_browser();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("x") && !self.is_follower_only() => {
                self.depart_random();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("f") && !self.is_follower_only() => {
                self.cycle_filter();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("t") && !self.is_follower_only() => {
                self.trigger_flyby_now();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("y") && !self.is_follower_only() => {
                self.cycle_flyby_mode();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("p") => {
                if let Some(s) = self.scene.as_mut() {
                    s.projection = !s.projection;
                    self.args.projection = s.projection;
                    eprintln!("aero-rs: display mode -> {}", if s.projection { "Projection Surface (borderless)" } else { "Cabin Window (bezel)" });
                }
                self.sync_local_to_server();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("w") => {
                if let Some(s) = self.scene.as_mut() {
                    s.show_wing = !s.show_wing;
                    self.args.wing = s.show_wing;
                    eprintln!("aero-rs: wing visible={}", s.show_wing);
                }
                self.sync_local_to_server();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("d") && !self.args.wall_locked => {
                let now_sec = self.current_flight_sec();
                if let Some(s) = self.scene.as_mut() {
                    let next_dir = if s.track.dir_name() == "left" { "right" } else { "left" };
                    let fsec = s.flight_sec(now_sec);
                    s.track.set_dir_mode(Some(next_dir), fsec);
                    self.args.dir = Some(next_dir.into());
                    eprintln!("aero-rs: flight direction -> {next_dir} window ({})", if next_dir == "right" { "← Fly Left" } else { "Fly Right →" });
                }
                self.sync_local_to_server();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("m") && !self.args.wall_locked => {
                if let Some(s) = self.scene.as_mut() {
                    s.ride = !s.ride;
                    self.args.ride = s.ride;
                    eprintln!("aero-rs: banking & turbulence motion={}", s.ride);
                }
                self.sync_local_to_server();
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. } if ch.eq_ignore_ascii_case("g") => {
                self.chime_seq = self.chime_seq.wrapping_add(1);
                eprintln!("aero-rs: cabin chime");
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key: Key::Character(ref ch), state: ElementState::Pressed, .. }, .. }
                if ch.eq_ignore_ascii_case("v") && self.video.is_some() =>
            {
                self.video = None;
                self.args.video = None;
                eprintln!("aero-rs: stopped in-glass video -> returning to 3D flight");
            }
            // Standalone/windowed preview shortcuts (disabled on wall-synced kiosk panes).
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key, state: ElementState::Pressed, .. }, .. } if !self.args.wall_locked => match logical_key {
                Key::Named(NamedKey::Space) if !self.touch.departing => {
                    if self.args.blind_mode || self.touch.target > 0.5 {
                        self.set_blind_closed(false);
                    } else {
                        self.depart_next();
                    }
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    if let Some(s) = self.scene.as_mut() {
                        s.live = false;
                        self.touch.manual_clock_at = Some(Instant::now());
                        s.set_clock(s.clock - 1.0);
                        (self.args.live, self.args.live_clock, self.args.clock) = (false, false, s.clock);
                    }
                    self.sync_local_to_server();
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if let Some(s) = self.scene.as_mut() {
                        s.live = false;
                        self.touch.manual_clock_at = Some(Instant::now());
                        s.set_clock(s.clock + 1.0);
                        (self.args.live, self.args.live_clock, self.args.clock) = (false, false, s.clock);
                    }
                    self.sync_local_to_server();
                }
                Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::PageUp) => {
                    let now_sec = self.current_flight_sec();
                    if let Some(s) = self.scene.as_mut() {
                        s.step_alt(400.0, now_sec);
                        self.args.alt = s.alt;
                    }
                    self.sync_local_to_server();
                }
                Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::PageDown) => {
                    let now_sec = self.current_flight_sec();
                    if let Some(s) = self.scene.as_mut() {
                        s.step_alt(-400.0, now_sec);
                        self.args.alt = s.alt;
                    }
                    self.sync_local_to_server();
                }
                Key::Character(ref ch) => match ch.as_str() {
                    "b" if !self.touch.departing => {
                        if self.args.blind_mode || self.touch.target > 0.5 {
                            self.set_blind_closed(false);
                        } else {
                            self.depart_next();
                        }
                    }
                    "B" if !self.touch.departing => {
                        self.toggle_blind();
                    }
                    "c" | "C" => self.touch.clock_on = !self.touch.clock_on,
                    "n" | "N" => self.depart_next(),
                    "r" | "R" => self.reset_live(),
                    "+" | "=" => {
                        let now_sec = self.current_flight_sec();
                        if let Some(s) = self.scene.as_mut() {
                            s.set_speed(s.speed + 0.25, now_sec);
                            self.args.speed = s.speed;
                            eprintln!("aero-rs: speed {:.2}x", s.speed);
                        }
                        self.sync_local_to_server();
                    }
                    "-" | "_" => {
                        let now_sec = self.current_flight_sec();
                        if let Some(s) = self.scene.as_mut() {
                            s.set_speed(s.speed - 0.25, now_sec);
                            self.args.speed = s.speed;
                            eprintln!("aero-rs: speed {:.2}x", s.speed);
                        }
                        self.sync_local_to_server();
                    }
                    "," | "<" => {
                        if let Some(s) = self.scene.as_mut() {
                            s.yaw_deg = (s.yaw_deg - 2.0).clamp(0.0, 36.0);
                            self.args.yaw_deg = s.yaw_deg;
                            eprintln!("aero-rs: 3-window outer yaw {:.0}°", s.yaw_deg);
                        }
                        self.sync_local_to_server();
                    }
                    "." | ">" => {
                        if let Some(s) = self.scene.as_mut() {
                            s.yaw_deg = (s.yaw_deg + 2.0).clamp(0.0, 36.0);
                            self.args.yaw_deg = s.yaw_deg;
                            eprintln!("aero-rs: 3-window outer yaw {:.0}°", s.yaw_deg);
                        }
                        self.sync_local_to_server();
                    }
                    "[" | "{" => {
                        if let Some(s) = self.scene.as_mut() {
                            s.seat_spread = (s.seat_spread - 0.15).clamp(0.0, 2.4);
                            self.args.seat_spread = s.seat_spread;
                            eprintln!("aero-rs: 3-window row spacing {:.2}x", s.seat_spread);
                        }
                        self.sync_local_to_server();
                    }
                    "]" | "}" => {
                        if let Some(s) = self.scene.as_mut() {
                            s.seat_spread = (s.seat_spread + 0.15).clamp(0.0, 2.4);
                            self.args.seat_spread = s.seat_spread;
                            eprintln!("aero-rs: 3-window row spacing {:.2}x", s.seat_spread);
                        }
                        self.sync_local_to_server();
                    }
                    "0" => {
                        if let Some(s) = self.scene.as_mut() {
                            (s.yaw_deg, s.seat_spread) = (12.0, 1.0);
                            (self.args.yaw_deg, self.args.seat_spread) = (12.0, 1.0);
                            eprintln!("aero-rs: parallax -> Tight Cabin Wall (12° yaw, 0.9m window pitch)");
                        }
                        self.sync_local_to_server();
                    }
                    "9" => {
                        if let Some(s) = self.scene.as_mut() {
                            (s.yaw_deg, s.seat_spread) = (22.0, 1.0);
                            (self.args.yaw_deg, self.args.seat_spread) = (22.0, 1.0);
                            eprintln!("aero-rs: parallax -> Continuous 3-Window Panorama (22° yaw, 0.9m window pitch)");
                        }
                        self.sync_local_to_server();
                    }
                    "1" => self.depart_preset("City Lights", "hyderabad", "scattered", 21.5, 2300.0),
                    "2" => self.depart_preset("Golden Hour", "dubai", "fair", 17.65, 2400.0),
                    "3" => self.depart_preset("Monsoon Storm", "mumbai", "storm", 15.5, 2850.0),
                    "4" => self.depart_preset("Alpine Dawn", "himalayas", "clear", 6.4, 5600.0),
                    "5" => self.depart_preset("Neon Midnight", "las_vegas", "clear", 23.0, 2300.0),
                    "6" => self.depart_preset("Lakefront Clouds", "chicago_midway", "towering", 16.5, 2350.0),
                    "7" => self.depart_preset("Front Range Dusk", "denver", "cirrus", 18.8, 2500.0),
                    "8" => self.depart_preset("Sonoran Sunset", "phoenix", "hazy", 18.15, 2300.0),
                    _ => {}
                },
                _ => {}
            },
            WindowEvent::Resized(s) if s.width > 0 && s.height > 0 => {
                let (Some(cfg), Some(surface)) = (self.config.as_mut(), self.surface.as_ref()) else { return };
                (cfg.width, cfg.height) = (s.width, s.height);
                if let Some(r) = self.renderer.as_mut() {
                    surface.configure(&r.device, cfg);
                    r.resize(s.width, s.height);
                } else if let Some(sp) = self.splash_gpu.as_ref() {
                    surface.configure(&sp.device, cfg);
                }
            }
            WindowEvent::RedrawRequested => {
                // Complete cold-boot background load once both `Scene::load` finished AND the startup
                // `AERO WINDOW · ZYETA × SWA` lockup has shone cleanly for at least `BOOT_MIN_SPLASH_SEC`.
                if self.boot_loader.as_ref().is_some_and(|(t0, _, h)| h.is_finished() && t0.elapsed().as_secs_f64() >= BOOT_MIN_SPLASH_SEC)
                    && let (Some((_, prefix, h)), Some(sp), Some(cfg)) = (self.boot_loader.take(), self.splash_gpu.as_ref(), self.config.as_ref())
                    && let Ok(mut scene) = h.join()
                {
                    let label = format!(
                        "{prefix} place={} clock={} alt={} weather={} clouds={}({} puffs) buildings={} lamps={}",
                        self.args.place,
                        self.args.clock,
                        self.args.alt.map_or("visit".into(), |a| a.to_string()),
                        scene.weather.name,
                        self.args.clouds,
                        scene.clouds.len(),
                        scene.buildings.as_ref().map_or(0, |b| b.count),
                        scene.lamps.len()
                    );
                    println!("RUN {label}");
                    self.renderer = Some(Renderer::new(sp.device.clone(), sp.queue.clone(), cfg.format, self.args.msaa, &scene, cfg.width, cfg.height));
                    scene.release_uploaded();
                    let mut meter = meter::Meter::new_with_mode(self.args.csv.as_deref(), false);
                    meter.label = label;
                    self.scene = Some(scene);
                    self.meter = Some(meter);
                    self.start = Instant::now();
                    self.arrived_at = Instant::now();
                    self.boot_dissolve = 1.0;
                    self.boot_dissolve_last = Some(Instant::now());
                    self.chime_seq = self.chime_seq.wrapping_add(1);
                }

                // While the first city is still loading, render the `AERO WINDOW · ZYETA × SWA` startup screen at 60 FPS!
                if self.renderer.is_none() {
                    let show_wm = self.splash_shows_wordmark();
                    let (Some(surface), Some(sp), Some(cfg), Some(window)) = (&self.surface, &self.splash_gpu, &self.config, &self.window) else { return };
                    match surface.get_current_texture() {
                        wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                            let out_view = frame.texture.create_view(&Default::default());
                            sp.draw(&out_view, (cfg.width, cfg.height), self.start.elapsed().as_secs_f32(), 1.0, true, show_wm);
                            window.pre_present_notify();
                            sp.queue.present(frame);
                            self.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if !self.notified_ready {
                                self.notified_ready = true;
                                notify_systemd("READY=1");
                            }
                        }
                        wgpu::CurrentSurfaceTexture::Occluded => {
                            self.occluded_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                            std::thread::sleep(std::time::Duration::from_millis(80));
                        }
                        _ => {
                            surface.configure(&sp.device, cfg);
                        }
                    }
                    window.request_redraw();
                    return;
                }

                self.drain_parallel_touch();
                self.changeover();
                self.poll_prewarm();
                self.refresh_qr_payload(false);
                let ui = self.cabin();
                let (Some(surface), Some(r), Some(scene), Some(cfg), Some(window)) = (&self.surface, &self.renderer, self.scene.as_mut(), &self.config, &self.window) else { return };
                let frame = match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                    wgpu::CurrentSurfaceTexture::Occluded => {
                        // Window is behind another app or minimized (common at launch on macOS):
                        // flag occluded so the watchdog never mistakes this for a wedged GPU!
                        self.occluded_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        window.request_redraw();
                        return;
                    }
                    other => {
                        // ponytail: reconfigure and retry; ~5 s of nothing (the surface is gone for
                        // good) ends the run with its summary, and run.sh brings the kiosk back.
                        self.lost += 1;
                        if self.lost > 300 {
                            eprintln!("aero-rs: no surface for 300 frames ({other:?}): giving up");
                            if let Some(m) = self.meter.as_mut() {
                                m.summary();
                            }
                            return el.exit();
                        }
                        surface.configure(&r.device, cfg);
                        window.request_redraw();
                        return;
                    }
                };
                self.lost = 0;
                self.occluded_flag.store(false, std::sync::atomic::Ordering::Relaxed);
                // CPU ms: from a free swapchain image to submitted work, vsync wait excluded.
                let cpu = Instant::now();
                // A wall pane flies on the lead-locked clock so all 3 panes stay synced even without NTP.
                let sec = self.wall.as_ref().map_or_else(|| self.args.sec + self.start.elapsed().as_secs_f64(), wall::WallSync::wall_now);
                if scene.live {
                    // The day follows the real moment too, so the sun and moon do not jump a day
                    // when the solar hour wraps at midnight (half a day's margin for the floor).
                    let real_sec = self.wall.as_ref().map_or_else(unix_now, wall::WallSync::wall_now);
                    let target_h = ephemeris::solar_hour(real_sec * 1000.0, scene.lon_deg);
                    // Smoothly glide along shortest 24h arc when returning from a manual override.
                    let diff = (target_h - scene.clock + 12.0).rem_euclid(24.0) - 12.0;
                    let next_clock = if diff.abs() < 0.08 {
                        target_h
                    } else {
                        (scene.clock + diff.clamp(-0.12, 0.12)).rem_euclid(24.0)
                    };
                    scene.day_ms = real_sec * 1000.0 - (next_clock - scene.lon_deg / 15.0) * 3_600_000.0 + 43_200_000.0;
                    scene.set_clock(next_clock);
                }
                let (pw, ph) = r.pane_dims(cfg.width, cfg.height);
                let allow_bloom = self.args.aero3_look || self.thermal.allow_bloom();
                let allow_haze = self.args.aero3_look || self.thermal.allow_haze();
                if !self.args.aero3_look
                    && let Some((lvl, temp)) = self.thermal.poll()
                {
                    eprintln!("aero-rs: thermal {lvl:?} ({temp:.1}°C) — bloom={} haze={}", self.thermal.allow_bloom(), self.thermal.allow_haze());
                }
                let apply_overlays = |mut f: FrameUniform, show_qr: bool| {
                    f.ui = [ui[0], ui[1], ui[2], f.ui[3]];
                    let proj_flag = f.qr[7][2];
                    let wing_flag = f.qr[7][3];
                    if show_qr
                        && let Some(mut q) = self.qr_bits
                        && self.qr_until.is_some_and(|u| Instant::now() < u)
                    {
                        q[7][1] = 1;
                        q[7][2] = proj_flag;
                        q[7][3] = wing_flag;
                        f.qr = q;
                    }
                    if let Some(p) = self.next_place.as_ref().filter(|p| **p != scene.place) {
                        (f.origin, f.label) = (f.label, flight::label(p));
                    }
                    if !allow_haze {
                        f.sky[3] = 0.0;
                    }
                    f
                };
                let out_view = frame.texture.create_view(&Default::default());
                let video_live = r.sync_video(self.video.as_ref());
                if self.args.triptych {
                    let f_l = apply_overlays(scene.frame_pane(sec, pw, ph, Some(-1)), false);
                    let f_c = apply_overlays(scene.frame_pane(sec, pw, ph, Some(0)), true);
                    let f_r = apply_overlays(scene.frame_pane(sec, pw, ph, Some(1)), false);
                    if video_live {
                        r.draw_triptych_video(&out_view, cfg.width, cfg.height, &[f_l, f_c, f_r]);
                    } else {
                        let (cards_ptr, cards_len) = {
                            let c = scene.cards(sec, &f_c);
                            (c.as_ptr(), c.len())
                        };
                        let flybys_slice = {
                            let fb = scene.flybys(sec, &f_c);
                            (fb.as_ptr(), fb.len())
                        };
                        // SAFETY: `scene.cards` and `scene.flybys` live in disjoint `Vec` fields of `scene`,
                        // neither is mutated during `r.draw_triptych`, avoiding per-frame heap `.to_vec()` clones!
                        let (cards_ref, fb_ref) = unsafe {
                            (
                                std::slice::from_raw_parts(cards_ptr, cards_len),
                                std::slice::from_raw_parts(flybys_slice.0, flybys_slice.1),
                            )
                        };
                        r.draw_triptych(&out_view, cfg.width, cfg.height, &[f_l, f_c, f_r], cards_ref, fb_ref, allow_bloom);
                    }
                } else {
                    let f = apply_overlays(scene.frame(sec, pw, ph), true);
                    if video_live {
                        r.draw_video(&out_view, &f);
                    } else {
                        let (cards_ptr, cards_len) = {
                            let c = scene.cards(sec, &f);
                            (c.as_ptr(), c.len())
                        };
                        let flybys_slice = {
                            let fb = scene.flybys(sec, &f);
                            (fb.as_ptr(), fb.len())
                        };
                        let (cards_ref, fb_ref) = unsafe {
                            (
                                std::slice::from_raw_parts(cards_ptr, cards_len),
                                std::slice::from_raw_parts(flybys_slice.0, flybys_slice.1),
                            )
                        };
                        r.draw(&out_view, &f, cards_ref, fb_ref, allow_bloom);
                    }
                }
                // Smoothly dissolve the `AERO WINDOW · ZYETA × SWA` startup screen into the live 3D cabin window
                // over `BOOT_DISSOLVE_SEC` (`1.1 s`, matching `BootLockup.svelte`), then drop its GPU resources!
                if self.boot_dissolve > 0.002 {
                    let show_wm = !matches!(self.args.role.as_deref(), Some("left" | "right"));
                    let now_d = Instant::now();
                    let dt_d = self.boot_dissolve_last.replace(now_d).map_or(0.016, |p| now_d.duration_since(p).as_secs_f32().clamp(0.0, 0.1));
                    self.boot_dissolve = (self.boot_dissolve - dt_d / BOOT_DISSOLVE_SEC).max(0.0);
                    let smooth_a = self.boot_dissolve * self.boot_dissolve * (3.0 - 2.0 * self.boot_dissolve);
                    if let Some(ref sp) = self.splash_gpu {
                        sp.draw(&out_view, (cfg.width, cfg.height), self.start.elapsed().as_secs_f32(), smooth_a, false, show_wm);
                    }
                    if self.boot_dissolve <= 0.002 {
                        self.splash_gpu = None;
                        let _ = r.device.poll(wgpu::PollType::Poll);
                    }
                }
                // Feed live flight, weather, lightning, blind & volume state into the 24 kHz cabin DSP synthesizer!
                let (agl, bank_rad, turbulence, rain, bolt) = scene.cabin_telemetry(sec);
                let now_i = Instant::now();
                let climb_mps = match self.prev_agl {
                    Some((t_prev, y_prev)) => {
                        let dt = now_i.duration_since(t_prev).as_secs_f32();
                        if dt > 0.004 { ((agl - y_prev) / dt).clamp(-25.0, 25.0) } else { 0.0 }
                    }
                    None => 0.0,
                };
                self.prev_agl = Some((now_i, agl));
                let cabin_vol = if video_live || self.args.blank || !self.args.audio {
                    0.0
                } else if !self.args.tracks.is_empty() {
                    (self.args.ambience.unwrap_or(0.24) * self.args.volume) as f32
                } else {
                    (self.args.ambience.unwrap_or(1.0) * self.args.volume) as f32
                };
                self.cabin_ctrl.update(audio::CabinParams {
                    alt_agl_m: agl,
                    climb_mps,
                    bank_rad,
                    turbulence,
                    rain,
                    bolt,
                    blind: ui[0],
                    volume: cabin_vol,
                    chime_seq: self.chime_seq,
                });
                let cpu_ms = cpu.elapsed().as_secs_f64() * 1000.0;
                window.pre_present_notify();
                r.queue.present(frame);
                self.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if !self.notified_ready {
                    self.notified_ready = true;
                    notify_systemd("READY=1");
                }
                let Some(m) = self.meter.as_mut() else { return };
                m.frame(cpu_ms);
                if self.args.seconds.is_some_and(|s| self.start.elapsed().as_secs_f64() >= s) {
                    m.summary();
                    el.exit();
                    return;
                }
                window.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } if !self.args.wall_locked => {
                let dy = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y as f64 * 220.0,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y * 2.5,
                };
                if dy.abs() > 1.0 {
                    let now_sec = self.current_flight_sec();
                    if let Some(s) = self.scene.as_mut() {
                        s.step_alt(dy.clamp(-600.0, 600.0), now_sec);
                        self.args.alt = s.alt;
                    }
                    self.sync_local_to_server();
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.moved(position.x, position.y),
            WindowEvent::MouseInput { state, button: winit::event::MouseButton::Left, .. } => match state {
                ElementState::Pressed => self.press(),
                ElementState::Released => self.release(),
            },
            WindowEvent::Touch(t) if !self.parallel_touch.is_active() => {
                match route(&mut self.touch.finger, t.id, t.phase, self.start.elapsed().as_secs_f64()) {
                    Act::Press => {
                        self.moved(t.location.x, t.location.y);
                        self.press();
                    }
                    Act::Move => self.moved(t.location.x, t.location.y),
                    Act::Release => {
                        self.moved(t.location.x, t.location.y);
                        self.release();
                    }
                    Act::Cancel => self.cancel(),
                    Act::Ignore => {}
                }
            }
            _ => {}
        }
    }
}

/// Operator music / radio stream on the centre (or solo) speaker.
fn music_for(a: &Args) -> Option<audio::Sound> {
    (a.audio && !a.blank && a.video.is_none() && !a.tracks.is_empty() && a.role.as_deref().is_none_or(|r| r == "center"))
        .then(|| audio::start_music(a.wall.as_deref(), &a.tracks, a.volume))
        .flatten()
}

/// In-glass `ffmpeg` -> `wgpu` video decoder + synced centre-speaker audio when the wall pushes `media.video`.
fn video_for(a: &Args) -> Option<audio::VideoStream> {
    let id = a.video.as_deref()?;
    let muted = !a.audio || a.role.as_deref().is_some_and(|r| r != "center");
    let v = audio::VideoStream::start(a.wall.as_deref(), id, a.volume, muted);
    if v.is_none()
        && let Some(origin) = a.wall.as_deref()
    {
        let o = origin.to_string();
        let msg = format!("aero-rs: in-glass video '{id}' requires ffmpeg");
        std::thread::spawn(move || wall::post(&o, "/api/error", &msg));
    }
    v
}

/// The slot's next visit starts building this long before its second.
const ROLLOVER_LEAD_SEC: f64 = 45.0;
/// main.ts GLOW: the night glow's strength with nothing pushed. The compose's 0.9 is tuned at this.
const GLOW: f64 = 0.35;

/// A push that asks for what this pane cannot do (wall.rs unmet) is never dropped silently: it is
/// said here and as the pane's last error, which /admin shows.
fn report_unmet(w: &wall::Wall, origin: &str) {
    let unmet = w.unmet();
    if unmet.is_empty() {
        return;
    }
    let note = format!("aero-rs: wall v{} asks for {}, which this pane cannot do", w.version, unmet.join(" and "));
    eprintln!("{note}");
    let o = origin.to_string();
    std::thread::spawn(move || wall::post(&o, "/api/error", &note));
}

/// Send a systemd sd_notify datagram (e.g. `READY=1` or `WATCHDOG=1`) on Linux when `NOTIFY_SOCKET` is set.
#[cfg(target_os = "linux")]
fn notify_systemd(msg: &str) {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    if let Ok(path) = std::env::var("NOTIFY_SOCKET")
        && let Ok(sock) = UnixDatagram::unbound()
    {
        if let Some(abstract_name) = path.strip_prefix('@') {
            if let Ok(addr) = SocketAddr::from_abstract_name(abstract_name.as_bytes()) {
                let _ = sock.send_to_addr(msg.as_bytes(), &addr);
            }
        } else {
            let _ = sock.send_to(msg.as_bytes(), &path);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn notify_systemd(_msg: &str) {}

/// Watchdog & fleet heartbeat thread:
/// - Pets systemd `WATCHDOG=1` every 15 s while frames are advancing (or in standby).
/// - Posts `/api/fps` every 30 s when `--status` is set, and hooks panics to `/api/error`.
/// - Exits with code 1 if the renderer is wedged (0 frames for 60 s while active) so systemd restarts it.
fn watchdog_and_heartbeat(
    status_origin: Option<String>,
    role_label: String,
    frames: std::sync::Arc<std::sync::atomic::AtomicU32>,
    blank: std::sync::Arc<std::sync::atomic::AtomicBool>,
    occluded: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let under_systemd = std::env::var_os("NOTIFY_SOCKET").is_some() || cfg!(target_os = "linux");
    let host = qr::local_mdns_host().unwrap_or_else(|| "aero-pi".into());
    if let Some(o) = status_origin.clone() {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = wall::post(&o, "/api/error", &format!("aero-rs: {info}").chars().take(180).collect::<String>());
            hook(info);
        }));
    }
    std::thread::spawn(move || {
        let mut t = Instant::now();
        let mut accum_frames: u32 = 0;
        let mut stalled_ticks: u32 = 0;
        let mut tick: u32 = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(15));
            tick += 1;
            let n = frames.swap(0, std::sync::atomic::Ordering::Relaxed);
            accum_frames = accum_frames.saturating_add(n);
            let is_blank = blank.load(std::sync::atomic::Ordering::Relaxed);
            let is_occluded = occluded.load(std::sync::atomic::Ordering::Relaxed);
            if n > 0 || is_blank || is_occluded {
                stalled_ticks = 0;
                notify_systemd("WATCHDOG=1");
            } else if under_systemd {
                stalled_ticks += 1;
                if stalled_ticks >= 4 {
                    let msg = "aero-rs: renderer wedged (0 frames for 60s), exiting for systemd restart";
                    eprintln!("{msg}");
                    if let Some(ref o) = status_origin {
                        let _ = wall::post(o, "/api/error", msg);
                    }
                    audio::kill_all_children();
                    std::process::exit(1);
                }
            }
            if tick.is_multiple_of(2) {
                let elapsed = std::mem::replace(&mut t, Instant::now()).elapsed().as_secs_f64();
                let fps = accum_frames as f64 / elapsed.max(0.001);
                accum_frames = 0;
                if let Some(ref o) = status_origin {
                    let payload = format!(r#"{{"fps":{fps:.1},"role":"{role_label}","host":"{host}"}}"#);
                    let _ = wall::post(o, "/api/fps", &payload);
                }
            }
        }
    });
}

fn main() {
    audio::install_signal_handlers();
    audio::cleanup_stale_drone_wavs();
    let mut a = args();
    if let Some(path) = a.shot.clone() {
        return shot(&a, &path);
    }
    if let Some(secs) = a.watch {
        return meter::watch(secs, a.csv.as_deref());
    }
    // Non-blocking native WiFi Assist & 3-Pi Auto-Mesh:
    // - Central Pi (`center`): creates `Aero-Window` (`10.42.0.1:3000`) WiFi server on `wlan0` after 8 s if free!
    // - Left / Right Pis (`left`, `right`): auto-finds & joins Central's `Aero-Window` WiFi server!
    let boot_role = a.role.as_deref().unwrap_or("solo").to_string();
    wifi::spawn_boot_assist(&boot_role);
    // Built-in WiFi `/settings` & Audio/Video Player HTTP server.
    let mut bound_port = None;
    let mut server_handle = None;
    if let Some(pref_port) = a.serve
        && let Some(srv) = server::start(pref_port, Some(a.to_wall_json()), !a.has_cli_override, a.pin.clone())
    {
        srv.set_active_screen_position(&boot_role);
        bound_port = Some(srv.port);
        let local = format!("http://127.0.0.1:{}", srv.port);
        if a.wall.as_deref().is_some_and(|w| w.starts_with("http://127.0.0.1:")) {
            a.wall = Some(local.clone());
        }
        if a.status.as_deref().is_some_and(|w| w.starts_with("http://127.0.0.1:")) {
            a.status = Some(local);
        }
        server_handle = Some(srv);
    }
    // Lead Pi UDP LAN beacon so outer panes (`--wall auto`) find us automatically.
    if a.beacon {
        let port = bound_port.unwrap_or_else(|| a.wall.as_deref().map_or(3000, wall::origin_port));
        eprintln!("aero-rs: broadcasting LAN wall beacon on udp/{} (port {port})", wall::BEACON_PORT);
        wall::broadcast_beacon(port);
    }
    // main.ts: the wall as it stands at boot (three tries), then a poll every 5 s.
    let (a, wall, last_wall) = match a.wall.clone() {
        Some(spec) => {
            let auto = spec.eq_ignore_ascii_case("auto");
            let (resolved, boot, offset_ms) = wall::connect_boot(&spec);
            eprintln!(
                "aero-rs: wall {}: {} (clock offset {:+.2}s)",
                resolved.as_deref().unwrap_or("auto"),
                boot.as_ref().map_or("unreachable, flying the flags".into(), |w| format!("v{}", w.version)),
                offset_ms as f64 / 1000.0
            );
            if let (Some(w), Some(o)) = (&boot, &resolved) {
                report_unmet(w, o);
            }
            let now = unix_now() + offset_ms as f64 / 1000.0;
            // Only let boot wall v1 override explicit CLI flags (`--place`, `--clock`) when on a wall-locked pane.
            let mut run = if a.wall_locked || boot.as_ref().is_some_and(|w| w.version > 1.0) {
                a.plan(boot.as_ref(), now)
            } else {
                a.clone()
            };
            if let Some(ref o) = resolved {
                cache::register_mesh_peer(o);
                run.wall = Some(o.clone());
            }
            let sync = wall::follow(resolved, auto, boot.as_ref().map_or(0.0, |w| w.version), offset_ms);
            (run, Some(sync), boot)
        }
        None => (a, None, None),
    };
    // Build the scannable LAN QR code (`/` serves `/admin` directly -> shorter 24-byte crisp QR!).
    let lan_ip = qr::local_lan_ip();
    let (admin_url, local_admin_url) = if let Some(port) = bound_port {
        (format!("http://{lan_ip}:{port}"), format!("http://127.0.0.1:{port}/settings"))
    } else if let Some(ref w) = a.wall {
        let port = wall::origin_port(w);
        let host = w.strip_prefix("http://").unwrap_or(w).split(':').next().unwrap_or(&lan_ip);
        let real_host = if host == "127.0.0.1" || host == "localhost" { lan_ip.as_str() } else { host };
        (format!("http://{real_host}:{port}"), format!("http://{host}:{port}/settings"))
    } else {
        (format!("http://{lan_ip}:3000"), "http://127.0.0.1:3000/settings".into())
    };
    let mdns_note = qr::local_mdns_host().map_or_else(String::new, |h| {
        let p = bound_port.unwrap_or(3000);
        format!(" (or http://{h}:{p})")
    });
    eprintln!("aero-rs: Settings -> {local_admin_url} | LAN QR -> {admin_url}{mdns_note} | press S/O (open Settings), X (randomise), F (filter), Q (toggle QR)");
    let qr_target = if let Some(port) = bound_port {
        wifi::smart_qr_target(port, 0)
    } else {
        admin_url.clone()
    };
    let qr_bits = qr::encode_uniform(&qr_target, true);
    // Show QR for 45s on launch on Solo & Center Lead Pis (covering both instant LAN join and the 25s
    // WiFi Assist `Aero-Window` hotspot fallback on headless TVs); triple-click, hold 4s, or press Q anytime.
    let show_boot_qr = !matches!(a.role.as_deref(), Some("left" | "right"))
        && !a.aero3_look
        && a.shot.is_none()
        && a.seconds.is_none()
        && qr_bits.is_some();
    let qr_until = show_boot_qr.then(|| Instant::now() + std::time::Duration::from_secs(45));

    let video = video_for(&a);
    let frames = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let blank_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(a.blank));
    let occluded_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hb_origin = a.status.clone().or_else(|| {
        matches!(a.role.as_deref(), Some("left" | "right")).then(|| a.wall.clone()).flatten()
    });
    let hb_role = a.role.clone().unwrap_or_else(|| "solo".into());
    if hb_origin.is_some() || std::env::var("NOTIFY_SOCKET").is_ok() || cfg!(target_os = "linux") {
        watchdog_and_heartbeat(hb_origin, hb_role, frames.clone(), blank_flag.clone(), occluded_flag.clone());
    }
    let slot_now = wall.as_ref().map_or_else(unix_now, wall::WallSync::wall_now);
    // On Linux X11 cold boot, wait up to 3 s for `/tmp/.X11-unix/X0` if DISPLAY is set without WAYLAND_DISPLAY
    // so `aero-rs` never logs a first-start `XOpenDisplayFailed` race against `Xorg`.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_none()
        && let Ok(disp) = std::env::var("DISPLAY")
        && let Some(num_s) = disp.strip_prefix(':').and_then(|s| s.split('.').next())
    {
        let sock = format!("/tmp/.X11-unix/X{num_s}");
        for _ in 0..30 {
            if std::path::Path::new(&sock).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let el = EventLoop::new().expect("event loop");
    let parallel_touch = touch_evdev::ParallelTouchReader::start(el.create_proxy());
    // Cooperative 3-Pi Distributed Precompute Mesh Baker:
    // Center (shard 0/3), Left (shard 1/3), and Right (shard 2/3) each gently pre-bake their 1/3
    // slice of the 9 destinations on ONE idle background core into `/var/cache/aero-rs/` and share
    // ready-to-upload `AEROGND2` packs peer-to-peer over `/api/mesh/cache/<key>`!
    if !a.aero3_look && a.shot.is_none() && a.seconds.is_none() && a.csv.is_none() {
        let shard_role = a.role.clone();
        let sharp_flag = a.sharp;
        let roads_flag = a.paint_roads;
        let _ = std::thread::Builder::new().name("aero-mesh-bake".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(16));
            let (shard_idx, shard_cnt) = cache::shard_for_role(shard_role.as_deref());
            let dirs = terrain::Dirs::from_env();
            for (idx, &place) in flight::PLACE_IDS.iter().enumerate() {
                if idx % shard_cnt != shard_idx {
                    continue;
                }
                let is_usa = flight::is_usa_place(place);
                let road_path = {
                    let usa_p = dirs.usa_roads.join(format!("{place}.geojson"));
                    if is_usa && usa_p.exists() { usa_p } else { dirs.roads.join(format!("{place}.geojson")) }
                };
                let has_roads = roads_flag && road_path.exists();
                let key = cache::cache_key(place, sharp_flag, true, is_usa, has_roads);
                if cache::read_raw_pack(&key).is_some() {
                    continue;
                }
                // Acquire `SCENE_LOAD_LOCK` so we never overlap with an active departure or pre-warm!
                let guard = SCENE_LOAD_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if cache::read_raw_pack(&key).is_none()
                    && let Some((lat, lon, _, _)) = flight::scenic_place(place)
                {
                    let roads = if has_roads { lamps::read_roads(&road_path).unwrap_or_default() } else { vec![] };
                    let focus_off = flight::scenic_focus_offset(place);
                    let _ = terrain::Ground::load_cached(&dirs, Some(place), lat, lon, focus_off, &roads, sharp_flag, true, is_usa, true);
                }
                drop(guard);
                std::thread::sleep(std::time::Duration::from_secs(6));
            }
        });
    }
    let is_audio_pane = a.audio && a.role.as_deref().is_none_or(|r| r == "center");
    let cabin_ctrl = audio::CabinControl::new(if is_audio_pane && video.is_none() { a.volume as f32 } else { 0.0 });
    let cabin_sound = is_audio_pane.then(|| audio::start_cabin(cabin_ctrl.clone())).flatten();
    let music = if video.is_some() { None } else { music_for(&a) };
    let init_blind = if a.blind_mode { 1.0 } else { 0.0 };
    let init_ver = last_wall.as_ref().map_or(0.0, |w| w.version);
    let init_place = a.place.clone();
    let init_dwell_sec = pick_auto_dwell_sec(a.auto_random_min, 1);
    let mut app = App {
        args: a,
        scene: None,
        window: None,
        surface: None,
        config: None,
        renderer: None,
        meter: None,
        start: Instant::now(),
        wall,
        next: None,
        pending_scene_load: None,
        lost: 0,
        slot: flight::slot_at(slot_now),
        last_wall,
        next_place: None,
        frames,
        blank_flag,
        occluded_flag,
        notified_ready: false,
        touch: Touch { blind: init_blind, target: init_blind, ..Touch::default() },
        cabin_ctrl,
        cabin_sound,
        music,
        video,
        chime_seq: 0,
        prev_agl: None,
        thermal: meter::ThermalGuard::new(),
        qr_bits,
        qr_until,
        qr_lead_port: bound_port,
        qr_refresh_at: Instant::now(),
        local_admin_url,
        server_handle,
        local_pushed_ver: 0.0,
        last_applied_ver: init_ver,
        wall_covering: false,
        wall_hold_triggered: false,
        auto_random_at: Instant::now(),
        next_auto_dwell_sec: init_dwell_sec,
        random_salt: 1,
        splash_gpu: None,
        boot_loader: None,
        boot_dissolve: 0.0,
        boot_dissolve_last: None,
        deck: ShuffledDeck::new(entropy_seed(77), &init_place),
        prewarm: None,
        arrived_at: Instant::now(),
        parallel_touch,
        touch_buf: Vec::with_capacity(32),
    };
    el.run_app(&mut app).expect("run");
}

#[cfg(test)]
mod tests {
    use super::{route, Act};
    use winit::event::TouchPhase::*;

    /// The shader is text until a GPU device parses it, so `cargo check` passes a broken one: this
    /// is the only check that runs without a GPU. naga is what wgpu parses it with.
    #[test]
    fn the_shader_is_valid_wgsl() {
        use wgpu::naga::{front::wgsl, valid};
        let src = include_str!("shader.wgsl");
        let module = wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty()).validate(&module).unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn a_change_waits_for_its_blind() {
        let step = super::change_step;
        // A wall: blind up until 2 s before the second, no swap before the second or the build.
        assert_eq!(step(100.0, Some((110.0, true)), true, false, 0.0), (false, false));
        assert_eq!(step(108.5, Some((110.0, true)), true, false, 0.3), (true, false));
        assert_eq!(step(110.0, Some((110.0, true)), true, false, 0.9), (true, false));
        assert_eq!(step(110.5, Some((110.0, false)), true, false, 1.0), (true, false));
        assert_eq!(step(110.5, Some((110.0, true)), true, false, 1.0), (true, true));
        // A push that moves the second later lets the blind up again; so does nothing pending
        // (a swap done, or a load that failed).
        assert!(!step(109.0, Some((130.0, false)), true, false, 1.0).0);
        assert_eq!(step(111.0, None, true, false, 1.0), (false, false));
        // A lone pane: a departure waits for its blind; a plain swap does not need one.
        assert_eq!(step(5.0, Some((0.0, true)), false, true, 0.5), (false, false));
        assert_eq!(step(5.0, Some((0.0, true)), false, true, 1.0), (false, true));
        assert_eq!(step(5.0, Some((0.0, true)), false, false, 0.0), (false, true));
    }

    #[test]
    fn one_finger_drives_the_glass() {
        let mut f = None;
        assert_eq!(route(&mut f, 1, Started, 0.0), Act::Press);
        assert_eq!(route(&mut f, 1, Moved, 0.1), Act::Move);
        // A second finger cancels the gesture; its own moves and lift do nothing. A third and a
        // fourth (a palm, a lean) cancel too: the first finger still owns the glass.
        assert_eq!(route(&mut f, 2, Started, 0.2), Act::Cancel);
        assert_eq!(route(&mut f, 3, Started, 0.2), Act::Cancel);
        assert_eq!(route(&mut f, 4, Started, 0.3), Act::Cancel);
        assert_eq!(route(&mut f, 2, Moved, 0.3), Act::Ignore);
        assert_eq!(route(&mut f, 2, Ended, 0.4), Act::Ignore);
        assert_eq!(route(&mut f, 1, Ended, 0.5), Act::Release);
        // A lift the panel never sent: touch is refused until the owner has been silent for the
        // hold cap, then the next finger takes over.
        assert_eq!(route(&mut f, 7, Started, 10.0), Act::Press);
        assert_eq!(route(&mut f, 8, Started, 30.0), Act::Cancel);
        assert_eq!(route(&mut f, 8, Started, 10.0 + super::HOLD_MAX_SEC + 1.0), Act::Press);
        assert_eq!(route(&mut f, 8, Ended, 60.0), Act::Release);
        // Lifts with nothing down (a lost Started) are ignored, and the next finger starts clean.
        assert_eq!(route(&mut f, 3, Ended, 61.0), Act::Ignore);
        assert_eq!(route(&mut f, 3, Started, 61.0), Act::Press);
        assert_eq!(route(&mut f, 3, Cancelled, 61.0), Act::Cancel);
        assert_eq!(f, None);
    }

    #[test]
    fn moon_rises_once_per_night_without_midnight_jump() {
        let mut a = super::args();
        a.place = "las_vegas".into();
        a.buildings = false;
        a.wing = false;
        a.sharp = false;
        a.paint_roads = false;
        a.clouds = 0.0;
        a.clock = 16.0;
        let mut scene = super::Scene::load(&a);

        // Sweep continuously through an entire 18-hour night: 16:00 -> 24:00 midnight -> 10:00 next morning
        // across 10 different calendar days (covering both real-moon and scenic-moon nights).
        for day_offset in 0..10 {
            scene.day_ms = 1_790_000_000_000.0 + day_offset as f64 * 86_400_000.0;
            scene.set_clock(16.0);
            let mut prev_dir: Option<glam::Vec3> = None;
            let mut was_above = false;
            let mut rises = 0;
            for _ in 0..72 {
                scene.set_clock(scene.clock + 0.25);
                let (m, _, _, _) = scene.moon();
                let dir = glam::Vec3::new(m[0], m[1], m[2]).normalize();
                if let Some(p) = prev_dir {
                    // Every 15-minute step (~3.75° of sky rotation) must be smooth (< 6.5°), never jumping at 00:00!
                    let angle_deg = p.dot(dir).clamp(-1.0, 1.0).acos().to_degrees();
                    assert!(angle_deg < 6.5, "day {day_offset} clock {:.2}: moon jumped {angle_deg:.2}°", scene.clock);
                }
                let above = dir.y > 0.0;
                if above && !was_above && prev_dir.is_some() {
                    rises += 1;
                }
                was_above = above;
                prev_dir = Some(dir);
            }
            assert!(rises <= 1, "day {day_offset}: moon rose {rises} times in one night!");
        }
    }

    #[test]
    fn config_push_and_live_speed_direction_roundtrip() {
        let mut boot = super::args();
        boot.place = "dubai".into();
        boot.follow_place = false;
        boot.clock = 17.65;
        boot.live = false;
        boot.live_clock = false;
        boot.alt = Some(1900.0);
        boot.speed = 1.6;
        boot.dir = Some("right".into());
        boot.wing = false;
        boot.ride = false;
        boot.projection = true;

        // 1. Serialize boot CLI config -> `/api/wall` JSON and parse back via `wall::parse`.
        let raw = serde_json::to_value(serde_json::from_str::<serde_json::Value>(&boot.to_wall_json()).unwrap()).unwrap();
        let mut obj = raw.as_object().unwrap().clone();
        obj.insert("version".into(), serde_json::json!(2));
        obj.insert("applyAt".into(), serde_json::json!(1_790_000_100.0));
        let w = crate::wall::parse(&serde_json::to_string(&obj).unwrap()).expect("valid wall json");
        assert_eq!(w.place.as_deref(), Some("dubai"));
        assert_eq!(w.alt, Some(1900.0));
        assert_eq!(w.speed, Some(1.6));
        assert_eq!(w.dir.as_deref(), Some("right"));
        assert_eq!(w.wing, Some(false));
        assert_eq!(w.ride, Some(false));
        assert_eq!(w.mode.as_deref(), Some("projection"));

        let applied = boot.plan(Some(&w), 1_790_000_100.0);
        assert!(!applied.live && !applied.follow_place && applied.projection && !applied.wing && !applied.ride);
        assert_eq!((applied.speed, applied.dir.as_deref(), applied.alt), (1.6, Some("right"), Some(1900.0)));

        // 2. Pushing `null` fields in `v > 1` (`Live Solar Time`, `Auto Rotate`, `Auto Altitude`, `Auto Direction`, `Cabin Window`)
        // MUST reset CLI overrides cleanly instead of getting stuck on boot flags!
        let reset_w = crate::wall::parse(
            r#"{"version":3,"applyAt":1790000200,"place":null,"weather":null,"clock":null,"alt":null,"speed":null,"dir":null,"wing":null,"ride":null,"mode":null}"#,
        )
        .unwrap();
        let reset = applied.plan(Some(&reset_w), 1_790_000_200.0);
        assert!(reset.live && reset.live_clock && reset.follow_place);
        assert_eq!(reset.alt, None);
        assert_eq!(reset.dir, None);
        assert!((reset.speed - super::DEFAULT_SPEED).abs() < 1e-9);
        assert!(reset.wing && reset.ride && !reset.projection && !reset.blank);

        // 3. `Scene::set_speed` & `Scene::set_alt` anchor smoothly with zero flight-clock jump,
        // and altitude-coupled speed flies slower near the ground and faster high in the sky!
        let mut quick = super::args();
        quick.buildings = false;
        quick.wing = false;
        quick.sharp = false;
        quick.paint_roads = false;
        quick.clouds = 0.0;
        let mut scene = super::Scene::load(&quick);
        let t_anchor = scene.speed_anchor.0 + 240.0;
        let before = scene.flight_sec(t_anchor);
        scene.set_speed(2.0, t_anchor);
        scene.set_alt(Some(1_150.0), t_anchor); // Low near ground -> slower
        let after_low = scene.flight_sec(t_anchor);
        assert!((after_low - before).abs() < 1e-9, "flight_sec jumped on speed/alt change: {before} -> {after_low}");
        let low_advance = scene.flight_sec(t_anchor + 10.0) - after_low;

        let t_anchor2 = t_anchor + 10.0;
        let before_high = scene.flight_sec(t_anchor2);
        scene.set_alt(Some(8_600.0), t_anchor2); // High in sky -> faster!
        let after_high = scene.flight_sec(t_anchor2);
        assert!((after_high - before_high).abs() < 1e-9, "flight_sec jumped on climb: {before_high} -> {after_high}");
        let high_advance = scene.flight_sec(t_anchor2 + 10.0) - after_high;
        assert!(high_advance > low_advance * 1.45, "high-sky speed ({high_advance:.2}) must exceed low-ground speed ({low_advance:.2})");

        // 4. Blind mode (`mode: "blind"`) keeps `blank == false` so the 3D scene renders behind the moving shade,
        // while `"standby"` sets `blank == true`.
        let blind_w = crate::wall::parse(r#"{"version":4,"applyAt":1790000300,"mode":"blind"}"#).unwrap();
        let blind_a = reset.plan(Some(&blind_w), 1_790_000_300.0);
        assert!(blind_a.blind_mode && !blind_a.blank);
        let stby_w = crate::wall::parse(r#"{"version":5,"applyAt":1790000310,"mode":"standby"}"#).unwrap();
        let stby_a = reset.plan(Some(&stby_w), 1_790_000_310.0);
        assert!(stby_a.blank && !stby_a.blind_mode);
    }

    #[test]
    fn inward_bank_looks_more_at_ground_and_outward_bank_looks_more_at_sky() {
        let mut a = super::args();
        a.place = "mumbai".into();
        a.buildings = false;
        a.wing = false;
        a.sharp = false;
        a.paint_roads = false;
        a.clouds = 0.0;
        a.ride = true;
        let mut scene = super::Scene::load(&a);

        // Compare level flight (`ride = false`) vs coordinated S-curve banking (`ride = true`) across one full calm airliner loop (~2,250 s).
        scene.ride = false;
        let mut level_min_y = 1.0f32;
        let mut level_max_y = -1.0f32;
        for i in 0..480 {
            let t = 1_790_000_000.0 + i as f64 * 5.0;
            let f = scene.frame(t, 1920, 1080);
            let right = glam::Vec3::new(f.right[0], f.right[1], f.right[2]);
            let up = glam::Vec3::new(f.up[0], f.up[1], f.up[2]);
            let fwd = right.cross(up).normalize();
            level_min_y = level_min_y.min(fwd.y);
            level_max_y = level_max_y.max(fwd.y);
        }

        scene.ride = true;
        let mut banked_min_y = 1.0f32;
        let mut banked_max_y = -1.0f32;
        for i in 0..480 {
            let t = 1_790_000_000.0 + i as f64 * 5.0;
            let f = scene.frame(t, 1920, 1080);
            let right = glam::Vec3::new(f.right[0], f.right[1], f.right[2]);
            let up = glam::Vec3::new(f.up[0], f.up[1], f.up[2]);
            let fwd = right.cross(up).normalize();
            banked_min_y = banked_min_y.min(fwd.y);
            banked_max_y = banked_max_y.max(fwd.y);
        }
        // Inward turns dip gaze deeper into the ground (`banked_min_y` substantially below `level_min_y`),
        // and outward turns lift gaze higher into the sky (`banked_max_y` substantially above `level_max_y`)!
        assert!(banked_min_y < level_min_y - 0.14, "inward turn did not dip toward ground: {banked_min_y} vs {level_min_y}");
        assert!(banked_max_y > level_max_y + 0.09, "outward turn did not lift toward sky: {banked_max_y} vs {level_max_y}");

        // ShuffledDeck never repeats any city back-to-back across 40 consecutive departures.
        let mut salt = 7u64;
        let mut cur = "mumbai";
        let mut deck = super::ShuffledDeck::new(1234567, cur);
        for _ in 0..40 {
            let peeked = deck.peek_next(cur, &mut salt);
            let popped = deck.pop_next(cur, &mut salt);
            assert_eq!(peeked, popped);
            assert_ne!(popped, cur, "ShuffledDeck repeated {cur} back-to-back!");
            cur = popped;
        }

        // Pushable 3D fly-bys emit sprites immediately when boosted (`flyby_seq > 0`).
        scene.flyby = "jet".into();
        scene.flyby_seq = 1;
        let f0 = scene.frame(1_790_000_050.0, 1920, 1080);
        let sprites = scene.flybys(1_790_000_050.0, &f0);
        assert!(sprites.len() >= 10, "expected jet + contrails + beacons, got {}", sprites.len());
    }

    #[test]
    fn spatial_frustum_culler_keeps_front_and_culls_behind() {
        let eye = glam::Vec3::new(0.0, 2000.0, 0.0);
        let fwd = glam::Vec3::new(0.0, -0.1, 1.0).normalize();
        let up = glam::Vec3::Y;
        let vp = (super::proj_reverse_lh(super::FOV_Y, 16.0 / 9.0, 10.0) * super::view_lh(eye, fwd, up)).to_cols_array_2d();
        let planes = super::frustum_planes(&vp);

        // Box 4 km directly ahead in +Z: must be kept!
        let front = super::Aabb { min: [-200.0, 0.0, 3800.0], max: [200.0, 3000.0, 4200.0] };
        assert!(super::aabb_in_frustum(&planes, &front), "front sector should be visible");

        // Box 4 km directly behind in -Z: must be culled!
        let behind = super::Aabb { min: [-500.0, 0.0, -4500.0], max: [500.0, 3000.0, -3500.0] };
        assert!(!super::aabb_in_frustum(&planes, &behind), "behind sector should be culled");

        // Box 8 km far off to the side (+X) outside 65° horizontal FOV at z=1000: must be culled!
        let far_side = super::Aabb { min: [7500.0, 0.0, 800.0], max: [8500.0, 3000.0, 1200.0] };
        assert!(!super::aabb_in_frustum(&planes, &far_side), "far side sector should be culled");
    }
}
