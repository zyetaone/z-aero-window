//! aero-3's wall (ops/wall.ts), followed & extended: one Pi's server holds what the operator
//! pushed, every pane polls `{origin}/api/wall` every 1 s (with sub-second HTTP Date clock lock
//! and UDP LAN auto-discovery on port 45330), and a new version changes over on its `applyAt`
//! second, so three panes switch together without talking frame by frame.
//!
//! Honours all live cabin controls natively: place, weather, clock, alt, render scale (1..3),
//! street/building/far/haze/glow gains, mode (blind/standby/projection), audio playlist, volume,
//! cabin ambience mix, in-glass 1280×720 video streams, speed, direction, wing, ride, optical
//! filters, custom colour-grade sliders, under-plane cloud sea, 3D fly-bys, and pre-warm hints.
//! A push with any field out of range is ignored whole, as parsePush drops it. LAN only: plain http.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const POLL: Duration = Duration::from_secs(1);
const TIMEOUT: Duration = Duration::from_secs(2);
/// main.ts MAX_WAIT_MS: a push never waits more than LEAD_SEC + 5 s, whatever its applyAt says.
pub const MAX_WAIT_SEC: f64 = 15.0;
/// UDP LAN broadcast port for zero-config 3-panel auto-discovery (`--wall auto`).
pub const BEACON_PORT: u16 = 45330;
const BEACON_MAGIC: &str = "AERO-WALL";
const BEACON_INTERVAL: Duration = Duration::from_secs(3);
const REDISCOVER_AFTER_FAILS: u32 = 3;
const MDNS_FALLBACK: &str = "http://aero-center.local:3000";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wall {
    pub version: f64,
    /// Unix seconds the push takes effect on.
    pub apply_at: f64,
    pub place: Option<String>,
    pub weather: Option<String>,
    pub clock: Option<f64>,
    /// Metres above the place's ground.
    pub alt: Option<f64>,
    pub street: Option<f64>,
    pub building: Option<f64>,
    pub far: Option<f64>,
    pub haze: Option<f64>,
    /// The night glow's strength, 0..1 (main.ts GLOW 0.35 when null).
    pub glow: Option<f64>,
    /// Offscreen render scale (1.0..3.0) and in-glass 1280×720 video stream URL or uploaded store ID.
    pub scale: Option<f64>,
    pub video: Option<String>,
    /// "blind" or "standby": nothing drawn.
    pub mode: Option<String>,
    /// The operator's playlist (media ids or stream URLs) and the cabin's volume, 0..1.
    pub audio: Vec<String>,
    pub volume: Option<f64>,
    /// Optional cabin ambience mix (0..1) underneath operator music (None = default: on when no music, ducked or off with music).
    pub ambience: Option<f64>,
    /// Optional 3-panel parallax tuning: outer pane yaw angle in degrees (0..40) and fuselage row spread (0..2.5).
    pub yaw_deg: Option<f64>,
    pub seat_spread: Option<f64>,
    /// Optional flight speed multiplier (0.2..4.0), orbit direction ("left" | "right"), wing visibility, and ride motion.
    pub speed: Option<f64>,
    pub dir: Option<String>,
    pub wing: Option<bool>,
    pub ride: Option<bool>,
    /// Optical color-grade filter (`"natural"|"cinema"|"vintage"|"polarized"|"moonlit"|"noir"|"ambient"|"vivid"|"film"|"cool"`)
    /// and pushable 3D flying elements (`"auto"|"jet"|"birds"|"meteors"|"balloons"|"off"` + trigger sequence).
    pub filter: Option<String>,
    pub flyby: Option<String>,
    pub flyby_seq: Option<f64>,
    /// Custom live colour-grade knobs (0 ms GPU update).
    pub exposure: Option<f64>,
    pub contrast: Option<f64>,
    pub saturation: Option<f64>,
    pub warmth: Option<f64>,
    pub clarity: Option<f64>,
    pub vignette: Option<f64>,
    /// Altitude-aware cloud sea below aircraft ("auto"|"on"|"off"), activation altitude AGL (m), and live cloud density.
    pub under_clouds: Option<String>,
    pub cloud_floor: Option<f64>,
    pub cloud_density: Option<f64>,
    /// Auto-randomise experience interval in minutes (0 or None = disabled).
    pub auto_random_min: Option<f64>,
    /// Optional lead-Pi hint naming the upcoming city being pre-warmed in RAM so follower Pis (`left`, `right`)
    /// pre-warm the exact same destination for 0.0 s synchronized 3-Pi departures!
    pub prepared_next: Option<String>,
}

/// A number in [min, max], None for null or missing, Err for anything else (parseGain).
fn num(v: Option<&Value>, min: f64, max: f64) -> Result<Option<f64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && (min..=max).contains(x)).map(Some).ok_or(()),
        _ => Err(()),
    }
}

/// A media reference in `media.audio` or `media.video`:
/// - Either a safe bare store filename (`^[A-Za-z0-9][A-Za-z0-9._%-]{0,95}$`, never containing `..`),
/// - Or a direct internet / LAN stream URL (`http://...` or `https://...`, up to 512 printable chars).
fn media_id(v: Option<&Value>) -> Result<Option<String>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.starts_with("http://") || s.starts_with("https://") {
                let host_part = s.split("://").nth(1).unwrap_or("");
                let ok = (10..=2048).contains(&s.len())
                    && !host_part.is_empty()
                    && !host_part.starts_with('/')
                    && s.bytes().all(|c| (0x21..=0x7e).contains(&c) && !b"\"<>\\".contains(&c));
                return ok.then(|| Some(s.clone())).ok_or(());
            }
            let b = s.as_bytes();
            let ok = (1..=96).contains(&b.len())
                && !s.contains("..")
                && b[0].is_ascii_alphanumeric()
                && b.iter().all(|c| c.is_ascii_alphanumeric() || b"._%-".contains(c));
            ok.then(|| Some(s.clone())).ok_or(())
        }
        _ => Err(()),
    }
}

/// A sub-object that may be null or missing, but never an array or a scalar.
fn obj(v: Option<&Value>) -> Result<Option<&serde_json::Map<String, Value>>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m)),
        _ => Err(()),
    }
}

fn boolean(v: Option<&Value>) -> Result<Option<bool>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err(()),
    }
}

fn name(v: Option<&Value>, known: impl Fn(&str) -> bool) -> Result<Option<String>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if known(s) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

/// fetchWall's check: parsePush field by field, then a finite version and applyAt. None drops it.
pub fn parse(body: &str) -> Option<Wall> {
    let v: Value = serde_json::from_str(body).ok()?;
    let o = v.as_object()?;
    let f = |k: &str| o.get(k);
    let gains = obj(f("gains")).ok()?;
    let g = |k: &str| gains.and_then(|m| m.get(k));
    let look = obj(f("look")).ok()?;
    let lk = |k: &str| look.and_then(|m| m.get(k));
    let media = obj(f("media")).ok()?;
    let audio = match media.and_then(|m| m.get("audio")) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) if a.len() <= 8 => {
            a.iter().try_for_each(|t| if t.is_null() { Err(()) } else { media_id(Some(t)).map(drop) }).ok()?;
            a.iter().filter_map(|t| t.as_str().map(String::from)).collect()
        }
        _ => return None,
    };
    Some(Wall {
        version: f("version")?.as_f64().filter(|x| x.is_finite())?,
        apply_at: f("applyAt")?.as_f64().filter(|x| x.is_finite())?,
        place: name(f("place"), |s| crate::flight::place(s).is_some()).ok()?,
        weather: name(f("weather"), crate::weather::is_regime).ok()?,
        clock: num(f("clock"), 0.0, 24.0).ok()?,
        alt: num(f("alt"), 500.0, 15_000.0).ok()?,
        street: num(g("street"), 0.0, 2.0).ok()?,
        building: num(g("building"), 0.0, 2.0).ok()?,
        far: num(g("far"), 0.0, 2.0).ok()?,
        haze: num(g("haze"), 0.0, 1.0).ok()?,
        glow: num(g("glow"), 0.0, 1.0).ok()?,
        scale: num(f("scale"), 1.0, 3.0).ok()?,
        video: media_id(media.and_then(|m| m.get("video"))).ok()?,
        mode: name(f("mode"), |s| matches!(s, "blind" | "standby" | "projection")).ok()?,
        audio,
        volume: num(g("volume"), 0.0, 1.0).ok()?,
        ambience: num(g("ambience"), 0.0, 1.0).ok()?,
        yaw_deg: num(f("yawDeg"), 0.0, 40.0).ok()?,
        seat_spread: num(f("seatSpread"), 0.0, 2.5).ok()?,
        speed: num(f("speed"), 0.2, 4.0).ok()?,
        dir: name(f("dir"), |s| matches!(s, "left" | "right")).ok()?,
        wing: boolean(f("wing")).ok()?,
        ride: boolean(f("ride")).ok()?,
        filter: name(lk("filter").or_else(|| f("filter")), |s| {
            matches!(s, "natural" | "cinema" | "vintage" | "polarized" | "moonlit" | "noir" | "ambient" | "vivid" | "film" | "cool")
        })
        .ok()?,
        flyby: name(f("flyby"), |s| matches!(s, "auto" | "jet" | "birds" | "meteors" | "balloons" | "off")).ok()?,
        flyby_seq: num(f("flybySeq"), 0.0, 1_000_000.0).ok()?,
        exposure: num(lk("exposure"), 0.45, 1.80).ok()?,
        contrast: num(lk("contrast"), 0.0, 2.0).ok()?,
        saturation: num(lk("saturation"), 0.0, 2.0).ok()?,
        warmth: num(lk("warmth"), -1.0, 1.0).ok()?,
        clarity: num(lk("clarity"), 0.35, 2.0).ok()?,
        vignette: num(lk("vignette"), 0.0, 1.5).ok()?,
        under_clouds: name(lk("underClouds").or_else(|| f("underClouds")), |s| matches!(s, "auto" | "on" | "off")).ok()?,
        cloud_floor: num(lk("cloudFloor").or_else(|| f("cloudFloor")), 1_800.0, 8_500.0).ok()?,
        cloud_density: num(lk("cloudDensity").or_else(|| f("cloudDensity")), 0.0, 1.8).ok()?,
        auto_random_min: num(f("autoRandomMin"), 0.0, 120.0).ok()?,
        prepared_next: name(f("preparedNext"), |s| crate::flight::place(s).is_some()).ok()?,
    })
}

impl Wall {
    /// Fields in a push that this pane cannot honour. Both `scale` (offscreen render scaling)
    /// and `video` (fullscreen `mpv` playback) are now supported natively.
    pub fn unmet(&self) -> Vec<&'static str> {
        vec![]
    }
}

fn local_unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Parse an RFC 7231 IMF-fixdate header (`Tue, 22 Dec 2026 04:36:12 GMT`) into Unix seconds.
/// Used to lock follower panes to the lead Pi's clock even on air-gapped WiFi without NTP.
fn parse_http_date(val: &str) -> Option<f64> {
    let parts: Vec<&str> = val.split_whitespace().collect();
    // Format: "Tue,", "22", "Dec", "2026", "04:36:12", "GMT"
    if parts.len() < 6 {
        return None;
    }
    let day: i64 = parts[1].parse().ok()?;
    let month: i64 = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[3].parse().ok()?;
    let mut hms = parts[4].split(':');
    let h: i64 = hms.next()?.parse().ok()?;
    let m: i64 = hms.next()?.parse().ok()?;
    let s: i64 = hms.next()?.parse().ok()?;
    if !(1..=31).contains(&day) || !(0..=23).contains(&h) || !(0..=59).contains(&m) || !(0..=60).contains(&s) {
        return None;
    }
    // Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3_600 + m * 60 + s) as f64)
}

/// Extract the `Date:` header timestamp (Unix seconds) from an HTTP response header block.
fn header_date_sec(head: &str) -> Option<f64> {
    head.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("date").then(|| parse_http_date(v.trim())).flatten()
    })
}

/// Parse a UDP LAN beacon payload (`AERO-WALL <port>`) into `http://<sender>:<port>`.
pub fn parse_beacon(payload: &str, sender: IpAddr) -> Option<String> {
    let mut parts = payload.split_whitespace();
    if parts.next()? != BEACON_MAGIC {
        return None;
    }
    let port: u16 = parts.next()?.parse().ok().filter(|&p| p > 0)?;
    Some(match sender {
        IpAddr::V4(ip) => format!("http://{ip}:{port}"),
        IpAddr::V6(ip) => format!("http://[{ip}]:{port}"),
    })
}

/// Extract the TCP port from an `http://host[:port]` origin (defaults to 80).
pub fn origin_port(origin: &str) -> u16 {
    let host = origin.strip_prefix("http://").unwrap_or(origin).trim_end_matches('/');
    host.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()).unwrap_or(80)
}

/// Lead Pi beacon: broadcasts `AERO-WALL <port>` on both LAN (`255.255.255.255`) and Central's
/// `Aero-Window` Cabin WiFi subnet (`10.42.0.255`) every 3 s so Left & Right Pis (`--wall auto`)
/// find Central automatically!
pub fn broadcast_beacon(port: u16) {
    std::thread::spawn(move || {
        let payload = format!("{BEACON_MAGIC} {port}\n");
        let targets = [format!("255.255.255.255:{BEACON_PORT}"), format!("10.42.0.255:{BEACON_PORT}")];
        loop {
            if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
                let _ = sock.set_broadcast(true);
                for t in &targets {
                    let _ = sock.send_to(payload.as_bytes(), t);
                }
            }
            std::thread::sleep(BEACON_INTERVAL);
        }
    });
}

/// Fast 350 ms HTTP probe testing whether `origin` is a live Central `aero-rs` wall server.
fn probe_wall_origin(origin: &str) -> bool {
    let Some(host) = origin.strip_prefix("http://").map(|s| s.trim_end_matches('/')) else {
        return false;
    };
    let addr_str = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let Ok(mut addrs) = addr_str.to_socket_addrs() else { return false };
    let Some(sock_addr) = addrs.next() else { return false };
    let fast = Duration::from_millis(380);
    let Ok(mut s) = TcpStream::connect_timeout(&sock_addr, fast) else { return false };
    let _ = s.set_read_timeout(Some(fast));
    let _ = s.set_write_timeout(Some(fast));
    if write!(s, "GET /api/wall HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").is_err() {
        return false;
    }
    let mut buf = String::new();
    if s.take(8 * 1024).read_to_string(&mut buf).is_err() {
        return false;
    }
    buf.split_once("\r\n\r\n").is_some_and(|(h, b)| h.contains(" 200 ") && parse(b).is_some())
}

/// Multi-path Central Server Auto-Discovery for Left & Right Pis:
/// 1. Direct probe of Central's `Aero-Window` pseudo-WiFi server gateway (`http://10.42.0.1:3000`) — < 15 ms when joined!
/// 2. UDP LAN/WiFi broadcast beacon on `BEACON_PORT` (`udp/43809`).
/// 3. mDNS hostnames (`http://aero-center.local:3000`, `http://aero-display-00.local:3000`).
pub fn discover(timeout: Duration) -> Option<String> {
    let my_ip = crate::qr::local_lan_ip();
    // 1. Instant check of Central's `Aero-Window` pseudo-WiFi gateway (`10.42.0.1:3000`) if we aren't 10.42.0.1 ourselves!
    if my_ip != "10.42.0.1" && probe_wall_origin("http://10.42.0.1:3000") {
        return Some("http://10.42.0.1:3000".into());
    }
    // 2. Listen for Central's UDP broadcast beacon (`AERO-WALL <port>`).
    if let Ok(sock) = UdpSocket::bind(("0.0.0.0", BEACON_PORT)) {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(450)));
        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 128];
        while Instant::now() < deadline {
            if let Ok((n, addr)) = sock.recv_from(&mut buf)
                && let Ok(text) = std::str::from_utf8(&buf[..n])
                && let Some(origin) = parse_beacon(text, addr.ip())
            {
                return Some(origin);
            }
        }
    }
    // 3. Fallback probe of Central mDNS names & common subnet gateways.
    for cand in ["http://10.42.0.1:3000", "http://aero-center.local:3000", "http://aero-display-00.local:3000"] {
        if !cand.contains(&my_ip) && probe_wall_origin(cand) {
            return Some(cand.to_string());
        }
    }
    None
}

/// GET {origin}/api/wall over plain HTTP/1.0, returning (body, optional lead Unix seconds).
fn get_with_time(origin: &str) -> Option<(String, Option<f64>)> {
    let host = origin.strip_prefix("http://")?.trim_end_matches('/');
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect_timeout(&addr.to_socket_addrs().ok()?.next()?, TIMEOUT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    let t0 = local_unix_now();
    write!(s, "GET /api/wall HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.take(64 * 1024).read_to_string(&mut buf).ok()?;
    let t1 = local_unix_now();
    let (head, body) = buf.split_once("\r\n\r\n")?;
    // HTTP/1.0 gets a plain body; a chunked one would not parse, and is dropped as a failed poll.
    if head.split(' ').nth(1) != Some("200") || head.to_ascii_lowercase().contains("chunked") {
        return None;
    }
    // Adjust server Date by half RTT for sub-second clock lock against the lead Pi.
    let lead_sec = header_date_sec(head).map(|d| d + (t1 - t0) * 0.5);
    Some((body.to_string(), lead_sec))
}

fn update_offset(offset_ms: &AtomicI64, lead_sec: f64) {
    let sample_ms = ((lead_sec - local_unix_now()) * 1000.0).round() as i64;
    // Ignore absurd offsets (> 10 years, e.g. uninitialized 1970 RTC on lead).
    if sample_ms.abs() > 315_360_000_000 {
        return;
    }
    let prev = offset_ms.load(Ordering::Relaxed);
    let next = if prev == 0 || (sample_ms - prev).abs() > 2_000 {
        sample_ms
    } else {
        (prev * 3 + sample_ms) / 4
    };
    offset_ms.store(next, Ordering::Relaxed);
}

/// GET an arbitrary small JSON/text route on `{origin}{path}` over plain HTTP/1.1.
fn get_path(origin: &str, path: &str) -> Option<String> {
    let host = origin.strip_prefix("http://")?.trim_end_matches('/');
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect_timeout(&addr.to_socket_addrs().ok()?.next()?, TIMEOUT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.take(16 * 1024).read_to_string(&mut buf).ok()?;
    let (head, body) = buf.split_once("\r\n\r\n")?;
    if head.split(' ').nth(1) != Some("200") || head.to_ascii_lowercase().contains("chunked") {
        return None;
    }
    Some(body.to_string())
}

/// POST a short text body to a local server's route (the kiosk's /api/fps and /api/error). Best effort.
pub fn post(origin: &str, path: &str, body: &str) -> Option<()> {
    let host = origin.strip_prefix("http://")?.trim_end_matches('/');
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect_timeout(&addr.to_socket_addrs().ok()?.next()?, TIMEOUT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    write!(s, "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok()?;
    let mut buf = [0u8; 64];
    s.read(&mut buf).ok().map(|_| ())
}

/// Live wall synchronization handle: receives new wall pushes, exposes the lead-locked clock,
/// and tracks the active lead origin (including automatic LAN re-discovery for `--wall auto`).
pub struct WallSync {
    pub rx: Receiver<Wall>,
    offset_ms: Arc<AtomicI64>,
    origin: Arc<Mutex<Option<String>>>,
    prepared_next: Arc<Mutex<Option<String>>>,
}

impl WallSync {
    /// Current wall Unix seconds, adjusted by the smoothed clock offset to the lead Pi.
    pub fn wall_now(&self) -> f64 {
        local_unix_now() + self.offset_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn current_origin(&self) -> Option<String> {
        self.origin.lock().ok().and_then(|g| g.clone())
    }

    /// Upcoming destination hinted by the Lead Pi so follower Pis pre-warm the exact same city in RAM.
    pub fn prepared_next(&self) -> Option<String> {
        self.prepared_next.lock().ok().and_then(|g| g.clone())
    }
}

/// Boot-time resolution: if `arg == "auto"`, listen on LAN UDP for the lead Pi (fallback mDNS),
/// then fetch the standing wall push (three tries). Returns (resolved_origin, boot_wall, initial_offset_ms).
pub fn connect_boot(arg: &str) -> (Option<String>, Option<Wall>, i64) {
    let origin = if arg.eq_ignore_ascii_case("auto") {
        let found = discover(Duration::from_secs(5));
        if let Some(ref o) = found {
            eprintln!("aero-rs: auto-discovered lead wall at {o}");
        } else {
            eprintln!("aero-rs: no LAN beacon yet; trying {MDNS_FALLBACK}");
        }
        found.or_else(|| Some(MDNS_FALLBACK.to_string()))
    } else {
        Some(arg.to_string())
    };
    let offset = AtomicI64::new(0);
    let boot = origin.as_deref().and_then(|o| {
        (0..3).find_map(|_| {
            let (body, lead_sec) = get_with_time(o)?;
            if let Some(ls) = lead_sec {
                update_offset(&offset, ls);
            }
            parse(&body)
        })
    });
    (origin, boot, offset.load(Ordering::Relaxed))
}

/// Follow the wall in a background thread. When `auto_discover` is true, 3 consecutive failed polls
/// trigger a fresh UDP LAN beacon listen so DHCP IP changes or lead reboots self-heal automatically.
pub fn follow(initial_origin: Option<String>, auto_discover: bool, mut seen: f64, initial_offset_ms: i64) -> WallSync {
    let (tx, rx) = channel();
    let offset_ms = Arc::new(AtomicI64::new(initial_offset_ms));
    let shared_origin = Arc::new(Mutex::new(initial_origin.clone()));
    let shared_prep = Arc::new(Mutex::new(None));
    let bg_offset = Arc::clone(&offset_ms);
    let bg_origin = Arc::clone(&shared_origin);
    let bg_prep = Arc::clone(&shared_prep);
    std::thread::spawn(move || {
        let mut current = initial_origin;
        let mut fails: u32 = 0;
        let mut wifi_tick: u32 = 0;
        let mut seen_wifi_seq: u64 = 0;
        loop {
            std::thread::sleep(POLL);
            if current.is_none() && auto_discover {
                if let Some(found) = discover(Duration::from_secs(4)) {
                    eprintln!("aero-rs: auto-discovered lead wall at {found}");
                    if let Ok(mut g) = bg_origin.lock() {
                        *g = Some(found.clone());
                    }
                    current = Some(found);
                    fails = 0;
                } else {
                    continue;
                }
            }
            let Some(ref o) = current else { continue };
            // 3-Pi WiFi Assist Handover: on Linux follower Pis (`--wall auto`), poll `/api/wifi/pending`
            // every 2 s so Left & Right switch networks right before Center hops!
            wifi_tick = wifi_tick.wrapping_add(1);
            if cfg!(target_os = "linux") && auto_discover && wifi_tick.is_multiple_of(2)
                && let Some(raw) = get_path(o, "/api/wifi/pending")
                && let Ok(v) = serde_json::from_str::<Value>(&raw)
                && let Some(seq) = v.get("seq").and_then(Value::as_u64).filter(|&s| s > seen_wifi_seq)
                && let Some(ssid) = v.get("ssid").and_then(Value::as_str).map(str::to_owned)
            {
                seen_wifi_seq = seq;
                let psk = v.get("psk").and_then(Value::as_str).map(str::to_owned);
                eprintln!("aero-rs: follower received WiFi handover #{seq} -> '{ssid}'");
                std::thread::spawn(move || {
                    crate::wifi::ensure_follower_mesh_fallback();
                    let _ = crate::wifi::connect_venue_wifi(&ssid, psk.as_deref(), false);
                });
            }
            match get_with_time(o) {
                Some((body, lead_sec)) => {
                    fails = 0;
                    if let Some(ls) = lead_sec {
                        update_offset(&bg_offset, ls);
                    }
                    if let Some(w) = parse(&body) {
                        if let Ok(mut pg) = bg_prep.lock() {
                            *pg = w.prepared_next.clone();
                        }
                        if w.version != seen {
                            seen = w.version;
                            if tx.send(w).is_err() {
                                return;
                            }
                        }
                    }
                }
                None => {
                    fails = fails.saturating_add(1);
                    if auto_discover && fails >= REDISCOVER_AFTER_FAILS {
                        eprintln!("aero-rs: lead wall {o} unreachable ({fails}×); listening for LAN beacon…");
                        current = None;
                        fails = 0;
                    }
                }
            }
        }
    });
    WallSync { rx, offset_ms, origin: shared_origin, prepared_next: shared_prep }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_as_parse_push() {
        let w = parse(r#"{"version":3,"applyAt":1790000010,"place":"dubai","weather":"storm","clock":17.6,"alt":null,"scale":2,
            "gains":{"street":1.5,"building":null,"far":0,"haze":0.3,"glow":0.5,"volume":0.6},"media":{"audio":["a.mp3"],"video":null},"mode":null}"#)
        .unwrap();
        assert_eq!((w.place.as_deref(), w.weather.as_deref(), w.clock, w.street, w.building, w.far, w.haze), (Some("dubai"), Some("storm"), Some(17.6), Some(1.5), None, Some(0.0), Some(0.3)));
        assert_eq!((w.glow, w.scale, w.video.as_deref(), w.unmet()), (Some(0.5), Some(2.0), None, vec![]));
        let v = parse(r#"{"version":4,"applyAt":0,"scale":1,"media":{"audio":[],"video":"clip.mp4"}}"#).unwrap();
        assert_eq!((v.glow, v.video.as_deref(), v.unmet()), (None, Some("clip.mp4"), vec![]));
        let stream = parse(r#"{"version":5,"applyAt":0,"speed":1.75,"dir":"right","wing":false,"ride":true,"media":{"audio":["https://ice1.somafm.com/dronezone-128-mp3"],"video":"https://example.com/live.m3u8"}}"#).unwrap();
        assert_eq!(stream.audio, vec!["https://ice1.somafm.com/dronezone-128-mp3"]);
        assert_eq!(stream.video.as_deref(), Some("https://example.com/live.m3u8"));
        assert_eq!((stream.speed, stream.dir.as_deref(), stream.wing, stream.ride), (Some(1.75), Some("right"), Some(false), Some(true)));
        assert!(parse(r#"{"version":1,"applyAt":0}"#).unwrap().unmet().is_empty());
        // A wall stored before gains and media existed still parses (main.ts's `?.`).
        assert_eq!(parse(r#"{"version":1,"applyAt":0}"#).unwrap().place, None);
        // Any field out of range drops the whole push, as parsePush does.
        for bad in [
            r#"{"version":1,"applyAt":0,"place":"atlantis"}"#,
            r#"{"version":1,"applyAt":0,"weather":"snow"}"#,
            r#"{"version":1,"applyAt":0,"clock":25}"#,
            r#"{"version":1,"applyAt":0,"alt":100}"#,
            r#"{"version":1,"applyAt":0,"scale":4}"#,
            r#"{"version":1,"applyAt":0,"speed":0.05}"#,
            r#"{"version":1,"applyAt":0,"speed":5.0}"#,
            r#"{"version":1,"applyAt":0,"dir":"upwards"}"#,
            r#"{"version":1,"applyAt":0,"wing":"yes"}"#,
            r#"{"version":1,"applyAt":0,"gains":{"street":3}}"#,
            r#"{"version":1,"applyAt":0,"gains":[]}"#,
            r#"{"version":1,"applyAt":0,"media":{"audio":["../etc"]}}"#,
            r#"{"version":1,"applyAt":0,"gains":{"glow":1.5}}"#,
            r#"{"version":1,"applyAt":0,"media":{"video":"../x.mp4"}}"#,
            r#"{"version":1,"applyAt":0,"mode":"party"}"#,
            r#"{"applyAt":0}"#,
            r#"[1]"#,
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_beacon_payload() {
        let ip: IpAddr = "192.168.1.42".parse().unwrap();
        assert_eq!(parse_beacon("AERO-WALL 3000\n", ip), Some("http://192.168.1.42:3000".into()));
        assert_eq!(parse_beacon("AERO-WALL 0", ip), None);
        assert_eq!(parse_beacon("OTHER 3000", ip), None);
        assert_eq!(origin_port("http://127.0.0.1:3300"), 3300);
        assert_eq!(origin_port("http://aero-center.local"), 80);
    }

    #[test]
    fn parses_http_date_rfc7231() {
        // 2024-02-29T12:34:56Z (leap day) = 1709210096
        assert_eq!(parse_http_date("Thu, 29 Feb 2024 12:34:56 GMT"), Some(1_709_210_096.0));
        // 1970-01-01T00:00:00Z = 0
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0.0));
        assert_eq!(parse_http_date("not a date"), None);
        assert_eq!(header_date_sec("HTTP/1.0 200 OK\r\nDate: Thu, 29 Feb 2024 12:34:56 GMT\r\n"), Some(1_709_210_096.0));
    }
}
