//! Built-in zero-dependency HTTP Wall, Media Streamer, 4-Tab `/admin` Console & Post-Handover
//! Firmware / USB / Fleet Updater (`--serve <port>`).
//!
//! Runs on the `center` Raspberry Pi (or standalone Pi/Mac) so scanning the on-glass QR code opens
//! `http://<lan-ip>:<port>/admin` (protected by 4-digit Settings PIN, default `1234`) to control:
//! - Tab 1 (`Cabin & Flight`): Window Blind Up/Down, Next City, 9 Experiences, 9 Cities, 8 Weathers,
//!   Orbit Direction, Altitude-Coupled Speed, Altitude, Solar Clock, 737 Wing & Turbulence.
//! - Tab 2 (`Sound & Video`): Live 24 kHz Cabin Synth, Internet Radio, Stream URLs, Phone Uploads,
//!   USB Pendrive Media Import, and In-Glass / 3-Window HD Video Wall.
//! - Tab 3 (`Wall & Schedule`): 3-Window FOV & Fuselage Seat Framing, Render Scale, Night City
//!   Lighting Gains, and Automatic Daily Sleep / Wake Operating Schedule.
//! - Tab 4 (`System & Updates`): Live Pi 5 Hardware Vitals (°C, Fan RPM, Power W, PSU Undervoltage),
//!   3-Panel Fleet Health, Remote OTA Update, Air-Gapped Phone/Laptop Firmware Upload, Zero-Touch
//!   USB Pendrive Update, 3-Pi LAN Firmware Cascade, A/B Rollback, Phone Clock Sync, PIN Change,
//!   and Config JSON Backup/Restore.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SCENE_APPLY_SEC: f64 = 3.5;
const LIVE_APPLY_SEC: f64 = 0.0;
const MAX_UPLOAD_BYTES: usize = 150 * 1024 * 1024; // 150 MB media
const MAX_FIRMWARE_BYTES: usize = 40 * 1024 * 1024; // 40 MB ELF binary
const MAX_CONNS: usize = 32;

/// Global clock correction (seconds) applied when an air-gapped Pi without NTP/RTC syncs time from an `/admin` phone.
static CLOCK_OFFSET_SEC: AtomicI64 = AtomicI64::new(0);

fn boot_instant() -> Instant {
    static BOOT: OnceLock<Instant> = OnceLock::new();
    *BOOT.get_or_init(Instant::now)
}

pub fn adjusted_unix_sec() -> f64 {
    let raw = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    (raw + CLOCK_OFFSET_SEC.load(Ordering::Relaxed) as f64).max(0.0)
}

fn unix_sec() -> f64 {
    adjusted_unix_sec()
}

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Default)]
struct PaneHealth {
    fps: f64,
    role: Option<String>,
    host: Option<String>,
    last_seen: u64,
    last_error: Option<String>,
}

#[derive(Clone)]
struct ApplianceSettings {
    pin: Option<String>,
    update_url: String,
    /// Optional persisted screen position override (`"left"` | `"center"` | `"right"` | `"solo"`).
    screen_position: Option<String>,
    touch_rotate: u32,
    touch_flip_x: bool,
    touch_flip_y: bool,
    schedule_enabled: bool,
    sleep_hour: f64,
    wake_hour: f64,
    sleep_mode: String, // "blind" or "standby"
    tz_offset_hours: f64,
    clock_offset_sec: i64,
}

impl Default for ApplianceSettings {
    fn default() -> Self {
        Self {
            pin: Some("1234".into()),
            update_url: std::env::var("AERO_UPDATE_URL").unwrap_or_default(),
            screen_position: None,
            touch_rotate: 0,
            touch_flip_x: false,
            touch_flip_y: false,
            schedule_enabled: false,
            sleep_hour: 22.5,
            wake_hour: 6.5,
            sleep_mode: "blind".into(),
            tz_offset_hours: detect_local_tz_hours(),
            clock_offset_sec: 0,
        }
    }
}

impl ApplianceSettings {
    fn to_json(&self) -> Value {
        json!({
            "pin": self.pin,
            "updateUrl": self.update_url,
            "screenPosition": self.screen_position,
            "touchRotate": self.touch_rotate,
            "touchFlipX": self.touch_flip_x,
            "touchFlipY": self.touch_flip_y,
            "schedule": {
                "enabled": self.schedule_enabled,
                "sleepHour": self.sleep_hour,
                "wakeHour": self.wake_hour,
                "mode": self.sleep_mode,
                "tzOffsetHours": self.tz_offset_hours,
            },
            "clockOffsetSec": self.clock_offset_sec,
        })
    }

    fn load(path: &Path, default_pin: Option<String>) -> Self {
        let mut s = Self { pin: default_pin, ..Self::default() };
        let Ok(raw) = std::fs::read_to_string(path) else { return s };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else { return s };
        if let Some(p) = v.get("pin") {
            s.pin = p.as_str().filter(|x| !x.is_empty()).map(str::to_owned);
        }
        if let Some(u) = v.get("updateUrl").and_then(Value::as_str).filter(|u| !u.is_empty()) {
            s.update_url = u.to_string();
        }
        if let Some(pos) = v.get("screenPosition").and_then(Value::as_str).filter(|p| matches!(*p, "left" | "center" | "right" | "solo")) {
            s.screen_position = Some(pos.to_string());
        }
        if let Some(tr) = v.get("touchRotate").and_then(Value::as_u64) {
            s.touch_rotate = (tr as u32) % 360;
        }
        if let Some(fx) = v.get("touchFlipX").and_then(Value::as_bool) {
            s.touch_flip_x = fx;
        }
        if let Some(fy) = v.get("touchFlipY").and_then(Value::as_bool) {
            s.touch_flip_y = fy;
        }
        if let Some(sc) = v.get("schedule").and_then(Value::as_object) {
            if let Some(en) = sc.get("enabled").and_then(Value::as_bool) {
                s.schedule_enabled = en;
            }
            if let Some(sh) = sc.get("sleepHour").and_then(Value::as_f64) {
                s.sleep_hour = sh.clamp(0.0, 23.95);
            }
            if let Some(wh) = sc.get("wakeHour").and_then(Value::as_f64) {
                s.wake_hour = wh.clamp(0.0, 23.95);
            }
            if let Some(m) = sc.get("mode").and_then(Value::as_str).filter(|m| matches!(*m, "blind" | "standby")) {
                s.sleep_mode = m.to_string();
            }
            if let Some(tz) = sc.get("tzOffsetHours").and_then(Value::as_f64).filter(|x| (-14.0..=14.0).contains(x)) {
                s.tz_offset_hours = tz;
            }
        }
        if let Some(co) = v.get("clockOffsetSec").and_then(Value::as_i64) {
            s.clock_offset_sec = co;
        }
        s
    }
}

fn detect_local_tz_hours() -> f64 {
    std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.len() >= 5 {
                let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
                let hh: f64 = s[1..3].parse().ok()?;
                let mm: f64 = s[3..5].parse().ok()?;
                Some(sign * (hh + mm / 60.0))
            } else {
                None
            }
        })
        .unwrap_or(5.5)
}

/// Pure function testing whether `local_hour` (`0.0..24.0`) falls inside `[sleep_hour, wake_hour)`.
pub fn is_in_sleep_window(local_hour: f64, sleep_hour: f64, wake_hour: f64) -> bool {
    if (sleep_hour - wake_hour).abs() < 0.01 {
        return false;
    }
    let h = local_hour.rem_euclid(24.0);
    if sleep_hour < wake_hour {
        h >= sleep_hour && h < wake_hour
    } else {
        h >= sleep_hour || h < wake_hour
    }
}

#[derive(Clone)]
struct CachedFirmware {
    path: PathBuf,
    size: u64,
    mtime_sec: u64,
    sha256: String,
    version: String,
}

struct State {
    wall_json: String,
    version: u64,
    live_push: Option<crate::wall::Wall>,
    appliance: ApplianceSettings,
    appliance_path: PathBuf,
    last_sched_asleep: Option<bool>,
    pre_sleep_mode: Option<String>,
    update_status: String,
    firmware_cache: Option<CachedFirmware>,
    panes: BTreeMap<String, PaneHealth>,
    media_dir: PathBuf,
    config_path: PathBuf,
    port: u16,
    mdns_host: Option<String>,
    prepared_next: Option<(String, bool)>,
    /// Transient RAM-only WiFi handover staging `(seq, ssid, psk, expires_at)` so Left & Right
    /// follower Pis hop networks ~3 s before Center switches — never persisted to disk!
    pending_wifi: Option<(u64, String, Option<String>, Instant)>,
    wifi_seq: u64,
    active_screen_pos: String,
    pending_screen_pos: Option<String>,
}

/// Handle to the in-process HTTP `/admin` & `/api/wall` server so local keyboard/mouse controls,
/// `/admin` pushes, and daily operating schedules stay synchronized in < 16 ms.
#[derive(Clone)]
pub struct ServerHandle {
    pub port: u16,
    state: Arc<Mutex<State>>,
}

impl ServerHandle {
    /// Publish local standalone window state into the wall server & persist to disk, returning the new version.
    pub fn sync_local(&self, body_json: &str) -> Option<u64> {
        let mut g = self.state.lock().ok()?;
        let next_v = g.version + 1;
        let stamped = stamp_push(body_json, next_v, unix_sec().ceil())?;
        g.version = next_v;
        g.wall_json = stamped.clone();
        let path = g.config_path.clone();
        drop(g);
        save_persisted_config(&path, &stamped);
        Some(next_v)
    }

    /// Broadcast a coordinated wall push from the Center Lead Pi (`SCENE_APPLY_SEC` lead for city/weather changes,
    /// `LIVE_APPLY_SEC` for live grade/filter changes) so Center, Left, and Right Pis transition in lockstep!
    pub fn broadcast_push(&self, body_json: &str) -> Option<u64> {
        let mut g = self.state.lock().ok()?;
        let next_v = g.version + 1;
        let probe = stamp_push(body_json, next_v, unix_sec())?;
        let lead = if requires_scene_reload(&g.wall_json, &probe) { SCENE_APPLY_SEC } else { LIVE_APPLY_SEC };
        let apply_at = (unix_sec() + lead).ceil();
        let stamped = stamp_push(body_json, next_v, apply_at)?;
        g.version = next_v;
        g.wall_json = stamped.clone();
        g.live_push = crate::wall::parse(&stamped);
        let path = g.config_path.clone();
        drop(g);
        save_persisted_config(&path, &stamped);
        Some(next_v)
    }

    /// Pop the latest `/admin` or schedule push directly in-process so the host renderer applies it on the very next frame.
    pub fn take_live_push(&self) -> Option<crate::wall::Wall> {
        self.state.lock().ok()?.live_push.take()
    }

    /// Record which next randomized destination is currently pre-warming (or ready!) in background RAM.
    pub fn set_prepared_next(&self, next: Option<(&str, bool)>) {
        if let Ok(mut g) = self.state.lock() {
            g.prepared_next = next.map(|(p, r)| (p.to_string(), r));
        }
    }

    /// Pop a newly configured Screen Position (`"left"` | `"center"` | `"right"` | `"solo"`) chosen in `/settings`.
    pub fn take_screen_position(&self) -> Option<String> {
        self.state.lock().ok()?.pending_screen_pos.take()
    }

    /// Record the currently running Screen Position so `/settings` highlights this screen's slot.
    pub fn set_active_screen_position(&self, pos: &str) {
        if let Ok(mut g) = self.state.lock() {
            g.active_screen_pos = pos.to_string();
        }
    }

    /// Evaluate the automatic daily Sleep/Wake schedule and persist any on-glass 1-swipe touch auto-calibration.
    pub fn poll_schedule(&self) {
        let Ok(mut g) = self.state.lock() else { return };
        let live_rot = crate::touch_evdev::touch_rotation_deg();
        let (live_fx, live_fy) = crate::touch_evdev::touch_flips();
        if g.appliance.touch_rotate != live_rot || g.appliance.touch_flip_x != live_fx || g.appliance.touch_flip_y != live_fy {
            g.appliance.touch_rotate = live_rot;
            g.appliance.touch_flip_x = live_fx;
            g.appliance.touch_flip_y = live_fy;
            let apath = g.appliance_path.clone();
            let adata = g.appliance.to_json().to_string();
            save_persisted_config(&apath, &adata);
        }
        if !g.appliance.schedule_enabled {
            g.last_sched_asleep = None;
            return;
        }
        let local_h = ((unix_sec() / 3600.0) + g.appliance.tz_offset_hours).rem_euclid(24.0);
        let asleep = is_in_sleep_window(local_h, g.appliance.sleep_hour, g.appliance.wake_hour);
        if g.last_sched_asleep == Some(asleep) {
            return;
        }
        let was_some = g.last_sched_asleep.is_some();
        g.last_sched_asleep = Some(asleep);
        // Apply immediately when entering sleep, or when waking from a scheduled sleep!
        let Ok(mut v) = serde_json::from_str::<Value>(&g.wall_json) else { return };
        let Some(obj) = v.as_object_mut() else { return };
        let cur_mode = obj.get("mode").and_then(Value::as_str).map(str::to_owned);
        if asleep {
            if !matches!(cur_mode.as_deref(), Some("blind" | "standby")) {
                g.pre_sleep_mode = cur_mode;
            }
            let target_mode = g.appliance.sleep_mode.clone();
            obj.insert("mode".into(), json!(target_mode));
        } else if was_some && matches!(cur_mode.as_deref(), Some("blind" | "standby")) {
            let restore = g.pre_sleep_mode.take();
            obj.insert("mode".into(), restore.map_or(Value::Null, |m| json!(m)));
        } else {
            return;
        }
        let next_v = g.version + 1;
        if let Ok(raw) = serde_json::to_string(&v)
            && let Some(stamped) = stamp_push(&raw, next_v, unix_sec().ceil())
        {
            g.version = next_v;
            g.wall_json = stamped.clone();
            g.live_push = crate::wall::parse(&stamped);
            let cfg_path = g.config_path.clone();
            drop(g);
            save_persisted_config(&cfg_path, &stamped);
            eprintln!("aero-rs: schedule transition -> {} (v{next_v})", if asleep { "night sleep" } else { "morning wake" });
        }
    }
}

fn check_pin(head: &str, expected: Option<&str>) -> bool {
    let Some(exp) = expected else { return true };
    let got = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("x-aero-pin").then(|| v.trim())
    });
    got == Some(exp)
}

/// Crash-safe atomic write (`create .tmp -> write_all -> fsync -> rename`) so sudden building power cuts
/// never leave a 0-byte or truncated config file on flash/SSD.
fn atomic_write_fsync(path: &Path, bytes: &[u8]) -> bool {
    let tmp = path.with_extension("tmp");
    let Ok(mut f) = std::fs::File::create(&tmp) else { return false };
    if f.write_all(bytes).is_err() || f.sync_all().is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    drop(f);
    std::fs::rename(&tmp, path).is_ok()
}

fn save_persisted_config(path: &Path, json_str: &str) {
    let _ = atomic_write_fsync(path, json_str.as_bytes());
}

/// Zero-dependency FIPS 180-4 SHA-256 implementation for firmware OTA / USB / LAN cascade verification.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let rem = (data.len() + 9) % 64;
    let pad_zeros = if rem == 0 { 0 } else { 64 - rem };
    let total = data.len() + 1 + pad_zeros + 8;
    let byte_at = |idx: usize| -> u8 {
        if idx < data.len() {
            data[idx]
        } else if idx == data.len() {
            0x80
        } else if idx >= total - 8 {
            bit_len.to_be_bytes()[idx - (total - 8)]
        } else {
            0
        }
    };
    let mut w = [0u32; 64];
    for chunk_start in (0..total).step_by(64) {
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let b = chunk_start + i * 4;
            *slot = u32::from_be_bytes([byte_at(b), byte_at(b + 1), byte_at(b + 2), byte_at(b + 3)]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

/// Validate that a firmware image is a genuine 64-bit little-endian Linux `aarch64` (`EM_AARCH64 = 0xB7`) ELF binary.
pub fn verify_aarch64_elf(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.len() < 512 * 1024 {
        return Err("file too small (< 512 KB) to be an aero-rs binary");
    }
    if bytes.get(0..4) != Some(b"\x7fELF") {
        return Err("not an ELF binary (missing \\x7fELF header)");
    }
    if bytes.get(4) != Some(&2) || bytes.get(5) != Some(&1) {
        return Err("not a 64-bit little-endian ELF binary");
    }
    let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    if machine != 0x00B7 {
        return Err("ELF binary is not Raspberry Pi 5 aarch64 (EM_AARCH64)");
    }
    Ok(())
}

fn current_firmware_version() -> String {
    for p in ["/var/lib/aero-rs/version", "dist/VERSION"] {
        if let Ok(s) = std::fs::read_to_string(p) {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

fn locate_aarch64_firmware() -> Option<PathBuf> {
    for candidate in ["/usr/local/bin/aero-rs", "dist/aero-rs"] {
        let p = PathBuf::from(candidate);
        if let Ok(mut f) = std::fs::File::open(&p) {
            let mut hdr = [0u8; 24];
            if f.read_exact(&mut hdr).is_ok() && hdr[0..4] == *b"\x7fELF" && hdr[18] == 0xB7 && hdr[19] == 0x00 {
                return Some(p);
            }
        }
    }
    None
}

fn cached_firmware_info(cache: &mut Option<CachedFirmware>) -> Option<CachedFirmware> {
    let path = locate_aarch64_firmware()?;
    let meta = std::fs::metadata(&path).ok()?;
    let size = meta.len();
    let mtime_sec = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    if let Some(c) = cache.as_ref()
        && c.path == path
        && c.size == size
        && c.mtime_sec == mtime_sec
    {
        return Some(c.clone());
    }
    let bytes = std::fs::read(&path).ok()?;
    verify_aarch64_elf(&bytes).ok()?;
    let sha256 = sha256_hex(&bytes);
    let ver_file = current_firmware_version();
    let version = if ver_file.starts_with("v0.") { format!("{ver_file}-{}", &sha256[..8]) } else { ver_file };
    let info = CachedFirmware { path, size, mtime_sec, sha256, version };
    *cache = Some(info.clone());
    Some(info)
}

fn disk_free_gb(dir: &Path) -> Option<f64> {
    let out = std::process::Command::new("df").arg("-Pk").arg(dir).output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout).lines().nth(1)?.to_string();
    let avail_kb: f64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kb / (1024.0 * 1024.0))
}

/// Current `aero-rs` process resident RAM (RSS) in MB (`/proc/self/statm` on Linux, `ps` on macOS).
fn process_ram_mb() -> Option<f64> {
    if cfg!(target_os = "linux")
        && let Ok(s) = std::fs::read_to_string("/proc/self/statm")
        && let Some(rss_pages) = s.split_whitespace().nth(1).and_then(|x| x.parse::<u64>().ok())
    {
        return Some((rss_pages as f64 * 4096.0) / 1_048_576.0);
    }
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid]).output().ok()?;
    let rss_kb: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(rss_kb / 1024.0)
}

/// Total physical RAM in GB (`/proc/meminfo` on Linux, `sysctl hw.memsize` on macOS).
fn total_ram_gb() -> Option<f64> {
    if cfg!(target_os = "linux")
        && let Ok(s) = std::fs::read_to_string("/proc/meminfo")
    {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:")
                && let Some(kb) = rest.split_whitespace().next().and_then(|x| x.parse::<f64>().ok())
            {
                return Some(kb / (1024.0 * 1024.0));
            }
        }
    }
    if cfg!(target_os = "macos")
        && let Ok(out) = std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output()
        && let Ok(bytes) = String::from_utf8_lossy(&out.stdout).trim().parse::<f64>()
    {
        return Some(bytes / (1024.0 * 1024.0 * 1024.0));
    }
    None
}

fn hostname_str() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(crate::qr::local_mdns_host)
        .unwrap_or_else(|| "aero-window".into())
}

/// Discover mounted USB pendrive roots (`/media/aero`, `/run/media/*/*`, `/mnt/usb`, or macOS `/Volumes/*`).
fn find_usb_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for fixed in ["/media/aero", "/mnt/usb"] {
        let p = PathBuf::from(fixed);
        if p.is_dir() && std::fs::read_dir(&p).is_ok_and(|mut r| r.next().is_some()) {
            roots.push(p);
        }
    }
    for parent in ["/media", "/run/media"] {
        if let Ok(rd) = std::fs::read_dir(parent) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && p != Path::new("/media/aero") {
                    if p.join("aero-update").is_dir() {
                        roots.push(p);
                    } else if let Ok(sub) = std::fs::read_dir(&p) {
                        for s in sub.flatten() {
                            if s.path().is_dir() {
                                roots.push(s.path());
                            }
                        }
                    }
                }
            }
        }
    }
    if cfg!(target_os = "macos")
        && let Ok(rd) = std::fs::read_dir("/Volumes")
    {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() && !name.starts_with("Macintosh") && !name.starts_with('.') && p.join("aero-update").is_dir() {
                roots.push(p);
            }
        }
    }
    roots
}

fn inspect_usb() -> Value {
    if let Some(root) = find_usb_roots().into_iter().next() {
        let upd = if root.join("aero-update").is_dir() { root.join("aero-update") } else { root.clone() };
        let has_fw = upd.join("aero-rs").is_file();
        let has_cfg = upd.join("wall-config.json").is_file();
        let has_wifi = upd.join("wifi.json").is_file();
        let media_folder = if upd.join("media").is_dir() { upd.join("media") } else { upd.clone() };
        let media_files: Vec<String> = std::fs::read_dir(&media_folder)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let l = n.to_ascii_lowercase();
                let is_av = [".mp3", ".m4a", ".aac", ".wav", ".flac", ".ogg", ".mp4", ".mov", ".m4v", ".webm"]
                    .iter()
                    .any(|ext| l.ends_with(ext));
                (!n.starts_with('.') && is_av).then_some(n)
            })
            .collect();
        let ver = std::fs::read_to_string(upd.join("VERSION")).ok().map(|s| s.trim().to_string());
        return json!({
            "mounted": true,
            "path": root.display().to_string(),
            "hasFirmware": has_fw,
            "firmwareVersion": ver,
            "hasConfig": has_cfg,
            "hasWifi": has_wifi,
            "mediaCount": media_files.len(),
            "mediaFiles": media_files,
        });
    }
    json!({ "mounted": false })
}

fn default_media_dir() -> PathBuf {
    if let Ok(d) = std::env::var("AERO_MEDIA_DIR") {
        let p = PathBuf::from(d);
        let _ = std::fs::create_dir_all(&p);
        return p;
    }
    let persistent = PathBuf::from("/var/lib/aero-rs/media");
    if std::fs::create_dir_all(&persistent).is_ok() {
        return persistent;
    }
    let tmp = std::env::temp_dir().join("aero-rs-media");
    let _ = std::fs::create_dir_all(&tmp);
    tmp
}

/// Sanitize an uploaded filename to a safe `wall.rs`-compatible store ID (`[A-Za-z0-9._-]`).
fn sanitize_media_name(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let mut out = String::with_capacity(base.len().min(80));
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else if c == ' ' {
            out.push('_');
        }
    }
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    let mut out = out.trim_matches(['.', '_', '-']).to_string();
    if out.is_empty() || !out.as_bytes()[0].is_ascii_alphanumeric() {
        return None;
    }
    out.truncate(80);
    Some(out)
}

fn content_type_for(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".m4a") || lower.ends_with(".aac") {
        "audio/mp4"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".ogg") || lower.ends_with(".opus") {
        "audio/ogg"
    } else if lower.ends_with(".flac") {
        "audio/flac"
    } else if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".mov") {
        "video/quicktime"
    } else {
        "application/octet-stream"
    }
}

fn is_video_ext(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".mp4") || l.ends_with(".m4v") || l.ends_with(".webm") || l.ends_with(".mov") || l.ends_with(".mkv")
}

/// Format Unix seconds as an RFC 7231 IMF-fixdate (`Tue, 22 Dec 2026 06:00:00 GMT`)
/// so outer panes polling `/api/wall` lock their clocks to this lead Pi even without NTP.
pub fn format_http_date(sec: u64) -> String {
    let days = (sec / 86_400) as i64;
    let rem = sec % 86_400;
    let (h, m, s) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let wday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if mo <= 2 { 1 } else { 0 };
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo - 1) as usize];
    format!("{wday}, {d:02} {mon} {year:04} {h:02}:{m:02}:{s:02} GMT")
}

/// Validate a client push JSON object and stamp `version` + `applyAt`, using `wall::parse` as the single source of truth.
fn stamp_push(body: &str, next_version: u64, apply_at: f64) -> Option<String> {
    let mut v: Value = serde_json::from_str(body).ok()?;
    let obj = v.as_object_mut()?;
    obj.insert("version".into(), json!(next_version));
    obj.insert("applyAt".into(), json!(apply_at));
    let candidate = serde_json::to_string(&v).ok()?;
    crate::wall::parse(&candidate)?;
    Some(candidate)
}

pub fn default_wall_json(version: u64) -> String {
    json!({
        "version": version,
        "applyAt": 0,
        "place": null,
        "weather": null,
        "clock": null,
        "alt": null,
        "speed": null,
        "dir": null,
        "wing": null,
        "ride": null,
        "scale": null,
        "yawDeg": null,
        "seatSpread": null,
        "gains": { "street": null, "building": null, "far": null, "haze": null, "glow": null, "volume": null, "ambience": null },
        "look": { "filter": "natural", "exposure": 1.0, "contrast": 1.0, "saturation": 1.0, "warmth": 0.0, "clarity": 1.0, "vignette": 1.0, "underClouds": "auto", "cloudFloor": 3300, "cloudDensity": 1.0 },
        "autoRandomMin": 22.5,
        "media": { "audio": [], "video": null },
        "mode": null
    })
    .to_string()
}

/// Read any persisted `screenPosition` (`"left"` | `"center"` | `"right"` | `"solo"`) saved from `/settings`.
pub fn load_persisted_screen_position() -> Option<String> {
    let path = default_media_dir().join(".appliance.json");
    ApplianceSettings::load(&path, None).screen_position
}

/// Start the HTTP controller on `preferred_port` (probing up to +10 ports if busy).
/// Loads persisted `wall-config.json` & `appliance.json` when present.
pub fn start(preferred_port: u16, boot_seed_json: Option<String>, load_persisted: bool, pin: Option<String>) -> Option<ServerHandle> {
    let _ = boot_instant();
    let (port, listener) = (preferred_port..=preferred_port.saturating_add(10)).find_map(|p| {
        TcpListener::bind(("0.0.0.0", p)).ok().map(|l| (p, l))
    })?;
    let media_dir = default_media_dir();
    let config_path = media_dir.join("wall-config.json");
    let appliance_path = media_dir.join(".appliance.json");
    let appliance = ApplianceSettings::load(&appliance_path, pin);
    CLOCK_OFFSET_SEC.store(appliance.clock_offset_sec, Ordering::Relaxed);
    crate::touch_evdev::set_touch_rotation_deg(appliance.touch_rotate);
    crate::touch_evdev::set_touch_flips(appliance.touch_flip_x, appliance.touch_flip_y);
    let (initial, init_ver) = if load_persisted
        && let Ok(saved) = std::fs::read_to_string(&config_path)
        && let Some(stamped) = stamp_push(&saved, 2, 0.0)
    {
        eprintln!("aero-rs: loaded saved wall config from {}", config_path.display());
        (stamped, 2u64)
    } else if let Some(seed) = boot_seed_json.and_then(|b| stamp_push(&b, 1, 0.0)) {
        (seed, 1u64)
    } else {
        (default_wall_json(1), 1u64)
    };
    let mdns_host = crate::qr::local_mdns_host();
        let init_screen_pos = appliance.screen_position.clone().unwrap_or_else(|| "solo".into());
        let state = Arc::new(Mutex::new(State {
        wall_json: initial,
        version: init_ver,
        live_push: None,
        appliance,
        appliance_path,
        last_sched_asleep: None,
        pre_sleep_mode: None,
        update_status: "Ready".into(),
        firmware_cache: None,
        panes: BTreeMap::new(),
        media_dir,
        config_path,
        port,
        mdns_host,
        prepared_next: None,
        pending_wifi: None,
        wifi_seq: 0,
        active_screen_pos: init_screen_pos,
        pending_screen_pos: None,
    }));
    let active_conns = Arc::new(AtomicUsize::new(0));
    let bg_state = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if active_conns.load(Ordering::Relaxed) >= MAX_CONNS {
                continue;
            }
            active_conns.fetch_add(1, Ordering::Relaxed);
            let guard = ConnGuard(Arc::clone(&active_conns));
            let st = Arc::clone(&bg_state);
            std::thread::spawn(move || {
                let _g = guard;
                handle(stream, &st);
            });
        }
    });
    Some(ServerHandle { port, state })
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| url_decode(v))
    })
}

fn url_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        } else if b[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn list_media(dir: &Path) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut items: Vec<Value> = rd
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "wall-config.json" || name.starts_with("staged-aero-rs") {
                return None;
            }
            Some(json!({
                "name": name,
                "size": meta.len(),
                "kind": if is_video_ext(&name) { "video" } else { "audio" }
            }))
        })
        .collect();
    items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    items
}

fn parse_byte_range(head: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let range_val = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("range").then(|| v.trim())
    })?;
    let spec = range_val.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split(',').next()?.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        let start = total.saturating_sub(suffix.max(1));
        Some((start, total - 1))
    } else {
        let start: u64 = start_s.parse().ok()?;
        let end: u64 = if end_s.is_empty() { total - 1 } else { end_s.parse().ok()? };
        (start < total && start <= end).then_some((start, end.min(total - 1)))
    }
}

fn finish_stream(s: &mut TcpStream) {
    let _ = s.flush();
    let _ = s.shutdown(Shutdown::Write);
}

/// Returns true only when `place` or `weather` changed (requiring a 3D scene rebuild; `scale` now resizes live in 0 ms!).
fn requires_scene_reload(prev_json: &str, next_json: &str) -> bool {
    let (Some(a), Some(b)) = (crate::wall::parse(prev_json), crate::wall::parse(next_json)) else {
        return true;
    };
    a.place != b.place || a.weather != b.weather
}

fn spawn_updater_command(state: Arc<Mutex<State>>, args: Vec<String>, env_url: Option<String>) {
    std::thread::spawn(move || {
        if let Ok(mut g) = state.lock() {
            g.update_status = format!("Running updater ({})…", args.join(" "));
        }
        let script = if Path::new("/usr/local/bin/aero-rs-updater.sh").exists() {
            "/usr/local/bin/aero-rs-updater.sh"
        } else {
            "tools/aero-rs-updater.sh"
        };
        let mut cmd = if cfg!(target_os = "linux") {
            let mut c = std::process::Command::new("sudo");
            c.arg("-n").arg(script);
            c
        } else {
            std::process::Command::new("bash")
        };
        if !cfg!(target_os = "linux") {
            cmd.arg(script);
        }
        for a in &args {
            cmd.arg(a);
        }
        if let Some(u) = env_url {
            cmd.env("AERO_UPDATE_URL", u);
        }
        let msg = match cmd.output() {
            Ok(out) => {
                let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                let last_line = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("finished");
                if out.status.success() {
                    format!("✅ {last_line}")
                } else {
                    format!("⚠️ {last_line}")
                }
            }
            Err(e) => format!("⚠️ Updater unavailable ({e})"),
        };
        if let Ok(mut g) = state.lock() {
            g.firmware_cache = None;
            g.update_status = msg;
        }
    });
}

fn read_exact_body(s: &mut TcpStream, initial: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(len);
    let first = initial.len().min(len);
    buf.extend_from_slice(&initial[..first]);
    let mut chunk = [0u8; 32 * 1024];
    while buf.len() < len {
        let want = chunk.len().min(len - buf.len());
        match s.read(&mut chunk[..want]) {
            Ok(0) | Err(_) => return None,
            Ok(k) => buf.extend_from_slice(&chunk[..k]),
        }
    }
    Some(buf)
}

fn handle(mut s: TcpStream, state: &Arc<Mutex<State>>) {
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(45)));
    let peer_ip = s.peer_addr().map_or_else(|_| "unknown".into(), |a| a.ip().to_string());

    // Read headers first up to \r\n\r\n
    let mut head_buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let Ok(n) = s.read(&mut tmp) else { return };
        if n == 0 {
            return;
        }
        head_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = head_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if head_buf.len() > 16_384 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&head_buf[..header_end]).into_owned();
    let initial_body = &head_buf[header_end + 4..];

    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, full_path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let (path, query) = full_path.split_once('?').unwrap_or((full_path, ""));
    let content_len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
        })
        .unwrap_or(0);

    if method == "OPTIONS" {
        let date = format_http_date(unix_sec() as u64);
        let _ = write!(
            s,
            "HTTP/1.1 204 No Content\r\nDate: {date}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Range, X-Aero-Pin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        finish_stream(&mut s);
        return;
    }

    let expected_pin = state.lock().ok().and_then(|g| g.appliance.pin.clone());

    // Air-gapped Firmware Binary Upload from Phone / Laptop Browser (up to 40 MB, PIN protected)
    if method == "POST" && path == "/api/system/upload-firmware" {
        if !check_pin(&head, expected_pin.as_deref()) {
            return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
        }
        if content_len == 0 || content_len > MAX_FIRMWARE_BYTES {
            return respond(&mut s, "413 Payload Too Large", "application/json", br#"{"error":"firmware must be 0.5..40 MB"}"#);
        }
        let Some(fw_bytes) = read_exact_body(&mut s, initial_body, content_len) else {
            return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"incomplete upload"}"#);
        };
        if let Err(reason) = verify_aarch64_elf(&fw_bytes) {
            let err = json!({ "ok": false, "error": reason }).to_string();
            return respond(&mut s, "400 Bad Request", "application/json", err.as_bytes());
        }
        let sha = sha256_hex(&fw_bytes);
        let short_ver = format!("ota-{}", &sha[..8]);
        let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
        let staged = media_dir.join("staged-aero-rs");
        if !atomic_write_fsync(&staged, &fw_bytes) {
            return respond(&mut s, "500 Internal Server Error", "application/json", br#"{"error":"failed to stage binary"}"#);
        }
        if cfg!(target_os = "linux") {
            let staged_str = staged.display().to_string();
            spawn_updater_command(Arc::clone(state), vec!["--local".into(), staged_str, short_ver.clone()], None);
            let resp = json!({ "ok": true, "version": short_ver, "sha256": sha, "action": "installing_and_restarting" }).to_string();
            return respond(&mut s, "200 OK", "application/json", resp.as_bytes());
        } else {
            if let Ok(mut g) = state.lock() {
                g.update_status = format!("✅ Verified Pi 5 aarch64 ELF ({:.1} MB, sha256 {}…) — staged", fw_bytes.len() as f64 / 1_048_576.0, &sha[..12]);
            }
            let resp = json!({ "ok": true, "version": short_ver, "sha256": sha, "action": "verified_and_staged_preview" }).to_string();
            return respond(&mut s, "200 OK", "application/json", resp.as_bytes());
        }
    }

    // 3-Pi Distributed Precompute Mesh Cache: stream pre-baked `AEROGND2` calibrated ground packs to sibling Pis
    // (or proxy-fetch from whichever sibling Pi in `panes` pre-baked that shard!).
    if method == "GET" && let Some(raw_key) = path.strip_prefix("/api/mesh/cache/") {
        let Some(safe_key) = crate::cache::sanitize_key(raw_key) else {
            return respond(&mut s, "400 Bad Request", "text/plain", b"invalid cache key");
        };
        let local_only = query_param(query, "local").as_deref() == Some("1");
        let mut pack = crate::cache::read_raw_pack(&safe_key);
        if pack.is_none() && !local_only {
            let peer_ips: Vec<(String, u16)> = state
                .lock()
                .map(|g| {
                    let p = g.port;
                    g.panes
                        .keys()
                        .filter(|ip| *ip != &peer_ip && *ip != "127.0.0.1")
                        .map(|ip| (ip.clone(), p))
                        .collect()
                })
                .unwrap_or_default();
            for (ip, port) in peer_ips {
                let origin = format!("http://{ip}:{port}");
                if let Some(bytes) = crate::cache::fetch_peer_pack(&origin, &format!("{safe_key}?local=1"))
                    .or_else(|| crate::cache::fetch_peer_pack(&origin, &safe_key))
                {
                    let _ = crate::cache::write_raw_pack(&safe_key, &bytes);
                    pack = Some(bytes);
                    break;
                }
            }
        }
        if let Some(bytes) = pack {
            let date = format_http_date(unix_sec() as u64);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nDate: {date}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nCache-Control: public, max-age=86400\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            let _ = s.write_all(&bytes);
            finish_stream(&mut s);
            return;
        }
        return respond(&mut s, "404 Not Found", "text/plain", b"cache miss");
    }

    // 3-Pi Fleet Cascade: stream this Lead Pi's verified `aarch64` binary over LAN to `left` and `right` follower Pis!
    if method == "GET" && path == "/api/firmware/aero-rs" {
        let Some(fw_path) = locate_aarch64_firmware() else {
            return respond(&mut s, "404 Not Found", "text/plain", b"no aarch64 firmware image on this host");
        };
        let Ok(mut file) = std::fs::File::open(&fw_path) else {
            return respond(&mut s, "404 Not Found", "text/plain", b"unreadable firmware");
        };
        let Ok(meta) = file.metadata() else { return };
        let date = format_http_date(unix_sec() as u64);
        let _ = write!(
            s,
            "HTTP/1.1 200 OK\r\nDate: {date}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            meta.len()
        );
        let _ = std::io::copy(&mut file, &mut s);
        finish_stream(&mut s);
        return;
    }

    // Media file upload streams directly to disk up to 150 MB (PIN protected)
    if method == "POST" && path == "/api/media" {
        if !check_pin(&head, expected_pin.as_deref()) {
            return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
        }
        if content_len == 0 || content_len > MAX_UPLOAD_BYTES {
            return respond(&mut s, "413 Payload Too Large", "text/plain", b"file empty or > 150 MB");
        }
        let Some(raw_name) = query_param(query, "name") else {
            return respond(&mut s, "400 Bad Request", "text/plain", b"missing ?name=");
        };
        let Some(safe_name) = sanitize_media_name(&raw_name) else {
            return respond(&mut s, "400 Bad Request", "text/plain", b"invalid filename");
        };
        let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
        let _ = std::fs::create_dir_all(&media_dir);
        let dest = media_dir.join(&safe_name);
        let Ok(mut file) = std::fs::File::create(&dest) else {
            return respond(&mut s, "500 Internal Server Error", "text/plain", b"cannot write file");
        };
        let first_chunk = initial_body.len().min(content_len);
        if file.write_all(&initial_body[..first_chunk]).is_err() {
            return;
        }
        let mut remaining = content_len - first_chunk;
        let mut chunk = [0u8; 32 * 1024];
        while remaining > 0 {
            let to_read = chunk.len().min(remaining);
            match s.read(&mut chunk[..to_read]) {
                Ok(0) | Err(_) => {
                    let _ = std::fs::remove_file(&dest);
                    return;
                }
                Ok(k) => {
                    if file.write_all(&chunk[..k]).is_err() {
                        let _ = std::fs::remove_file(&dest);
                        return;
                    }
                    remaining -= k;
                }
            }
        }
        let _ = file.sync_all();
        eprintln!("aero-rs: uploaded media '{safe_name}' ({:.1} MB)", content_len as f64 / 1_048_576.0);
        let resp = json!({ "name": safe_name, "kind": if is_video_ext(&safe_name) { "video" } else { "audio" } }).to_string();
        return respond(&mut s, "200 OK", "application/json", resp.as_bytes());
    }

    // Serve uploaded media files to local/LAN mpv, ffplay & mobile Safari/Chrome (with HTTP 206 Byte-Range streaming)
    if method == "GET" && let Some(raw_id) = path.strip_prefix("/media/") {
        let decoded = url_decode(raw_id);
        let Some(safe_name) = sanitize_media_name(&decoded) else {
            return respond(&mut s, "400 Bad Request", "text/plain", b"invalid media id");
        };
        let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
        let file_path = media_dir.join(&safe_name);
        let Ok(mut file) = std::fs::File::open(&file_path) else {
            return respond(&mut s, "404 Not Found", "text/plain", b"media not found");
        };
        let Ok(meta) = file.metadata() else { return };
        let total = meta.len();
        let date = format_http_date(unix_sec() as u64);
        let ctype = content_type_for(&safe_name);
        if let Some((start, end)) = parse_byte_range(&head, total) {
            if file.seek(SeekFrom::Start(start)).is_err() {
                return;
            }
            let len = end - start + 1;
            let _ = write!(
                s,
                "HTTP/1.1 206 Partial Content\r\nDate: {date}\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\nContent-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            );
            let _ = std::io::copy(&mut file.take(len), &mut s);
        } else {
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nDate: {date}\r\nContent-Type: {ctype}\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            );
            let _ = std::io::copy(&mut file, &mut s);
        }
        finish_stream(&mut s);
        return;
    }

    // Small JSON/text routes (cap body at 16 KB)
    let small_len = content_len.min(16_384);
    let mut body = initial_body[..initial_body.len().min(small_len)].to_vec();
    while body.len() < small_len {
        let mut more = [0u8; 1024];
        match s.read(&mut more) {
            Ok(0) | Err(_) => break,
            Ok(k) => body.extend_from_slice(&more[..k]),
        }
    }
    body.truncate(small_len);
    let body_str = String::from_utf8_lossy(&body);
    let now_u = unix_sec() as u64;

    match (method, path) {
        ("GET", "/") | ("GET", "/admin") | ("GET", "/admin/") | ("GET", "/settings") | ("GET", "/settings/") => {
            crate::wifi::mark_browser_seen();
            respond(&mut s, "200 OK", "text/html; charset=utf-8", ADMIN_HTML.as_bytes())
        }
        ("HEAD", "/") | ("HEAD", "/admin") | ("HEAD", "/admin/") | ("HEAD", "/settings") | ("HEAD", "/settings/") => {
            respond_head(&mut s, "200 OK", "text/html; charset=utf-8", ADMIN_HTML.len())
        }
        ("POST", "/api/auth") => {
            let body_pin = serde_json::from_str::<Value>(&body_str)
                .ok()
                .and_then(|v| v.get("pin").and_then(Value::as_str).map(str::to_owned));
            let ok = match expected_pin.as_deref() {
                None => true,
                Some(exp) => check_pin(&head, Some(exp)) || body_pin.as_deref() == Some(exp),
            };
            if ok {
                respond(&mut s, "200 OK", "application/json", br#"{"ok":true}"#)
            } else {
                respond(&mut s, "401 Unauthorized", "application/json", br#"{"ok":false,"error":"invalid_pin"}"#)
            }
        }
        ("GET", "/api/firmware/manifest.json") => {
            let lan_ip = crate::qr::local_lan_ip();
            let resp = if let Ok(mut g) = state.lock() {
                let port = g.port;
                cached_firmware_info(&mut g.firmware_cache).map(|fw| {
                    json!({
                        "version": fw.version,
                        "url": format!("http://{lan_ip}:{port}/api/firmware/aero-rs"),
                        "sha256": fw.sha256,
                        "size": fw.size,
                    })
                    .to_string()
                })
            } else {
                None
            };
            match resp {
                Some(j) => respond(&mut s, "200 OK", "application/json", j.as_bytes()),
                None => respond(&mut s, "404 Not Found", "application/json", br#"{"error":"no_aarch64_firmware"}"#),
            }
        }
        ("GET", "/api/wall") => {
            let json = state
                .lock()
                .map(|g| {
                    if let Some((ref next_p, _)) = g.prepared_next
                        && let Ok(mut v) = serde_json::from_str::<Value>(&g.wall_json)
                        && let Some(obj) = v.as_object_mut()
                    {
                        obj.insert("preparedNext".into(), json!(next_p));
                        serde_json::to_string(&v).unwrap_or_else(|_| g.wall_json.clone())
                    } else {
                        g.wall_json.clone()
                    }
                })
                .unwrap_or_else(|_| "{}".into());
            respond(&mut s, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/wall") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return respond(&mut s, "500 Internal Server Error", "text/plain", b"lock error"),
            };
            let next_v = guard.version + 1;
            let probe = stamp_push(&body_str, next_v, unix_sec());
            let Some(probe_json) = probe else {
                return respond(&mut s, "400 Bad Request", "text/plain", b"invalid wall push");
            };
            let lead = if requires_scene_reload(&guard.wall_json, &probe_json) { SCENE_APPLY_SEC } else { LIVE_APPLY_SEC };
            let apply_at = (unix_sec() + lead).ceil();
            match stamp_push(&body_str, next_v, apply_at) {
                Some(stamped) => {
                    guard.version = next_v;
                    guard.wall_json = stamped.clone();
                    guard.live_push = crate::wall::parse(&stamped);
                    let cfg_path = guard.config_path.clone();
                    drop(guard);
                    save_persisted_config(&cfg_path, &stamped);
                    eprintln!("aero-rs: /admin pushed & saved wall v{next_v} (lead {lead:.1}s)");
                    respond(&mut s, "200 OK", "application/json", stamped.as_bytes());
                }
                None => respond(&mut s, "400 Bad Request", "text/plain", b"invalid wall push"),
            }
        }
        ("POST", "/api/wall/reset") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return respond(&mut s, "500 Internal Server Error", "text/plain", b"lock error"),
            };
            let next_v = guard.version + 1;
            let reset = stamp_push(&default_wall_json(next_v), next_v, unix_sec().ceil()).unwrap_or_else(|| default_wall_json(next_v));
            guard.version = next_v;
            guard.wall_json = reset.clone();
            guard.live_push = crate::wall::parse(&reset);
            let cfg_path = guard.config_path.clone();
            drop(guard);
            let _ = std::fs::remove_file(&cfg_path);
            eprintln!("aero-rs: /admin reset config to factory live auto (v{next_v})");
            respond(&mut s, "200 OK", "application/json", reset.as_bytes());
        }
        ("GET", "/api/system") => {
            let vitals = crate::meter::vitals_snapshot();
            let usb = inspect_usb();
            let has_prev = Path::new("/usr/local/bin/aero-rs.prev").is_file();
            let uptime_sec = boot_instant().elapsed().as_secs();
            let payload = if let Ok(mut g) = state.lock() {
                let fw_info = cached_firmware_info(&mut g.firmware_cache);
                let free_gb = disk_free_gb(&g.media_dir);
                let proc_ram_mb = process_ram_mb().map(|x| (x * 10.0).round() / 10.0);
                let sys_ram_gb = total_ram_gb().map(|x| (x * 10.0).round() / 10.0);
                json!({
                    "version": current_firmware_version(),
                    "firmwareSha256": fw_info.as_ref().map(|f| &f.sha256[..12]),
                    "firmwareSizeMb": fw_info.as_ref().map(|f| (f.size as f64 / 1_048_576.0 * 10.0).round() / 10.0),
                    "hasRollback": has_prev,
                    "hostname": hostname_str(),
                    "os": std::env::consts::OS,
                    "arch": std::env::consts::ARCH,
                    "uptimeSec": uptime_sec,
                    "wallUnixSec": unix_sec().round() as u64,
                    "diskFreeGb": free_gb.map(|x| (x * 10.0).round() / 10.0),
                    "processRamMb": proc_ram_mb,
                    "totalRamGb": sys_ram_gb,
                    "vitals": {
                        "tempC": vitals.temp_c,
                        "fanRpm": vitals.fan_rpm,
                        "powerW": vitals.power_w,
                        "gpuPct": vitals.gpu_pct.map(|x| (x * 10.0).round() / 10.0),
                        "throttled": vitals.throttled,
                        "undervoltNow": vitals.undervolt_now,
                        "throttledNow": vitals.throttled_now,
                        "thermalShed": vitals.external_shed,
                    },
                    "appliance": {
                        "pinEnabled": g.appliance.pin.is_some(),
                        "updateUrl": g.appliance.update_url,
                        "screenPosition": g.active_screen_pos,
                        "touchRotate": crate::touch_evdev::touch_rotation_deg(),
                        "schedule": {
                            "enabled": g.appliance.schedule_enabled,
                            "sleepHour": g.appliance.sleep_hour,
                            "wakeHour": g.appliance.wake_hour,
                            "mode": g.appliance.sleep_mode,
                            "tzOffsetHours": g.appliance.tz_offset_hours,
                        },
                        "clockOffsetSec": g.appliance.clock_offset_sec,
                    },
                    "touch": {
                        "device": crate::touch_evdev::touch_device_summary(),
                        "rotateDeg": crate::touch_evdev::touch_rotation_deg(),
                        "flipX": crate::touch_evdev::touch_flips().0,
                        "flipY": crate::touch_evdev::touch_flips().1,
                        "calArmed": crate::touch_evdev::is_auto_calibrate_armed(),
                        "calNote": crate::touch_evdev::auto_calibrate_note(),
                    },
                    "meshCache": {
                        "cachedCount": crate::cache::list_cached_keys().len(),
                        "peers": crate::cache::mesh_peers(),
                    },
                    "updateStatus": g.update_status,
                    "usb": usb,
                    "wifi": crate::wifi::status_json(),
                })
                .to_string()
            } else {
                "{}".into()
            };
            respond(&mut s, "200 OK", "application/json", payload.as_bytes());
        }
        ("POST", "/api/system/schedule") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Ok(v) = serde_json::from_str::<Value>(&body_str) else {
                return respond(&mut s, "400 Bad Request", "text/plain", b"bad json");
            };
            if let Ok(mut g) = state.lock() {
                if let Some(en) = v.get("enabled").and_then(Value::as_bool) {
                    g.appliance.schedule_enabled = en;
                }
                if let Some(sh) = v.get("sleepHour").and_then(Value::as_f64) {
                    g.appliance.sleep_hour = sh.clamp(0.0, 23.95);
                }
                if let Some(wh) = v.get("wakeHour").and_then(Value::as_f64) {
                    g.appliance.wake_hour = wh.clamp(0.0, 23.95);
                }
                if let Some(m) = v.get("mode").and_then(Value::as_str).filter(|m| matches!(*m, "blind" | "standby")) {
                    g.appliance.sleep_mode = m.to_string();
                }
                if let Some(tz) = v.get("tzOffsetHours").and_then(Value::as_f64).filter(|x| (-14.0..=14.0).contains(x)) {
                    g.appliance.tz_offset_hours = tz;
                }
                g.last_sched_asleep = None; // Force immediate re-evaluation on next tick
                let path = g.appliance_path.clone();
                let data = g.appliance.to_json().to_string();
                drop(g);
                save_persisted_config(&path, &data);
            }
            respond(&mut s, "200 OK", "application/json", br#"{"ok":true}"#)
        }
        ("POST", "/api/system/pin") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Ok(v) = serde_json::from_str::<Value>(&body_str) else {
                return respond(&mut s, "400 Bad Request", "text/plain", b"bad json");
            };
            let Some(new_pin_raw) = v.get("newPin").and_then(Value::as_str) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"missing newPin"}"#);
            };
            let trimmed = new_pin_raw.trim();
            let valid = trimmed.eq_ignore_ascii_case("off") || (trimmed.len() == 4 && trimmed.bytes().all(|c| c.is_ascii_digit()));
            if !valid {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"PIN must be 4 digits (e.g. 1234) or 'off'"}"#);
            }
            let next_pin = (!trimmed.eq_ignore_ascii_case("off")).then(|| trimmed.to_string());
            if let Ok(mut g) = state.lock() {
                g.appliance.pin = next_pin.clone();
                let path = g.appliance_path.clone();
                let data = g.appliance.to_json().to_string();
                drop(g);
                save_persisted_config(&path, &data);
            }
            let resp = json!({ "ok": true, "pinEnabled": next_pin.is_some() }).to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/system/clock-sync") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Ok(v) = serde_json::from_str::<Value>(&body_str) else {
                return respond(&mut s, "400 Bad Request", "text/plain", b"bad json");
            };
            let Some(phone_sec) = v.get("unixSec").and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 1_700_000_000.0) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"invalid unixSec"}"#);
            };
            let raw_now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            let offset = (phone_sec - raw_now).round() as i64;
            CLOCK_OFFSET_SEC.store(offset, Ordering::Relaxed);
            if cfg!(target_os = "linux") && offset.abs() > 5 {
                let ts = format!("@{}", phone_sec.round() as u64);
                let _ = std::process::Command::new("sudo").args(["-n", "date", "-u", "-s", &ts]).status();
            }
            if let Ok(mut g) = state.lock() {
                g.appliance.clock_offset_sec = offset;
                if let Some(tz) = v.get("tzOffsetHours").and_then(Value::as_f64).filter(|x| (-14.0..=14.0).contains(x)) {
                    g.appliance.tz_offset_hours = tz;
                }
                let path = g.appliance_path.clone();
                let data = g.appliance.to_json().to_string();
                drop(g);
                save_persisted_config(&path, &data);
            }
            eprintln!("aero-rs: synced wall clock from /admin phone (offset {offset:+}s)");
            let resp = json!({ "ok": true, "clockOffsetSec": offset }).to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/system/ota") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let url_override = serde_json::from_str::<Value>(&body_str)
                .ok()
                .and_then(|v| v.get("updateUrl").and_then(Value::as_str).map(|s| s.trim().to_string()));
            let active_url = if let Ok(mut g) = state.lock() {
                if let Some(ref u) = url_override {
                    g.appliance.update_url = u.clone();
                    let path = g.appliance_path.clone();
                    let data = g.appliance.to_json().to_string();
                    save_persisted_config(&path, &data);
                }
                g.appliance.update_url.clone()
            } else {
                String::new()
            };
            if active_url.is_empty() {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"Set an OTA Manifest URL first"}"#);
            }
            spawn_updater_command(Arc::clone(state), vec![], Some(active_url));
            respond(&mut s, "200 OK", "application/json", br#"{"ok":true,"status":"started"}"#)
        }
        ("POST", "/api/system/rollback") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            spawn_updater_command(Arc::clone(state), vec!["--rollback".into()], None);
            respond(&mut s, "200 OK", "application/json", br#"{"ok":true,"status":"rolling_back"}"#)
        }
        ("POST", "/api/system/usb-apply") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Some(root) = find_usb_roots().into_iter().next() else {
                return respond(&mut s, "404 Not Found", "application/json", br#"{"error":"No USB pendrive detected"}"#);
            };
            let upd = if root.join("aero-update").is_dir() { root.join("aero-update") } else { root.clone() };
            let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
            let mut imported_media = 0usize;
            let media_src = if upd.join("media").is_dir() { upd.join("media") } else { upd.clone() };
            if let Ok(rd) = std::fs::read_dir(&media_src) {
                for e in rd.flatten() {
                    let p = e.path();
                    if !p.is_file() {
                        continue;
                    }
                    let raw_n = e.file_name().to_string_lossy().into_owned();
                    let l = raw_n.to_ascii_lowercase();
                    let is_av = [".mp3", ".m4a", ".aac", ".wav", ".flac", ".ogg", ".mp4", ".mov", ".m4v", ".webm"]
                        .iter()
                        .any(|ext| l.ends_with(ext));
                    if !raw_n.starts_with('.')
                        && is_av
                        && let Some(safe) = sanitize_media_name(&raw_n)
                        && std::fs::copy(&p, media_dir.join(&safe)).is_ok()
                    {
                        imported_media += 1;
                    }
                }
            }
            let mut applied_cfg = false;
            if let Ok(cfg_raw) = std::fs::read_to_string(upd.join("wall-config.json"))
                && let Ok(mut g) = state.lock()
            {
                let next_v = g.version + 1;
                if let Some(stamped) = stamp_push(&cfg_raw, next_v, unix_sec().ceil()) {
                    g.version = next_v;
                    g.wall_json = stamped.clone();
                    g.live_push = crate::wall::parse(&stamped);
                    save_persisted_config(&g.config_path, &stamped);
                    applied_cfg = true;
                }
            }
            let mut fw_note = None;
            let fw_file = upd.join("aero-rs");
            if fw_file.is_file() {
                match std::fs::read(&fw_file) {
                    Ok(bytes) => match verify_aarch64_elf(&bytes) {
                        Ok(()) => {
                            let got_sha = sha256_hex(&bytes);
                            let expected_sha = std::fs::read_to_string(upd.join("aero-rs.sha256"))
                                .ok()
                                .and_then(|s| s.split_whitespace().next().map(|h| h.to_ascii_lowercase()));
                            if expected_sha.as_ref().is_some_and(|exp| *exp != got_sha) {
                                fw_note = Some("SHA-256 mismatch against aero-rs.sha256 — rejected".to_string());
                            } else {
                                let staged = media_dir.join("staged-aero-rs");
                                let _ = atomic_write_fsync(&staged, &bytes);
                                let ver = std::fs::read_to_string(upd.join("VERSION"))
                                    .ok()
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| format!("usb-{}", &got_sha[..8]));
                                if cfg!(target_os = "linux") {
                                    spawn_updater_command(Arc::clone(state), vec!["--local".into(), staged.display().to_string(), ver.clone()], None);
                                    fw_note = Some(format!("Installing USB firmware {ver}…"));
                                } else {
                                    fw_note = Some(format!("Verified USB Pi 5 firmware {ver} (staged)"));
                                }
                            }
                        }
                        Err(e) => fw_note = Some(format!("Skipped invalid firmware: {e}")),
                    },
                    Err(e) => fw_note = Some(format!("Cannot read USB firmware: {e}")),
                }
            }
            if let Ok(mut g) = state.lock() {
                g.update_status = format!(
                    "USB applied: {imported_media} media, config={}, fw={}",
                    if applied_cfg { "yes" } else { "no" },
                    fw_note.as_deref().unwrap_or("none")
                );
            }
            let resp = json!({ "ok": true, "importedMedia": imported_media, "appliedConfig": applied_cfg, "firmware": fw_note }).to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("GET", "/api/system/backup") => {
            if !check_pin(&head, expected_pin.as_deref()) && query_param(query, "pin").as_deref() != expected_pin.as_deref() {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let payload = if let Ok(g) = state.lock() {
                let wall_val: Value = serde_json::from_str(&g.wall_json).unwrap_or(Value::Null);
                json!({ "wall": wall_val, "schedule": {
                    "enabled": g.appliance.schedule_enabled,
                    "sleepHour": g.appliance.sleep_hour,
                    "wakeHour": g.appliance.wake_hour,
                    "mode": g.appliance.sleep_mode,
                    "tzOffsetHours": g.appliance.tz_offset_hours,
                }})
                .to_string()
            } else {
                "{}".into()
            };
            respond(&mut s, "200 OK", "application/json", payload.as_bytes())
        }
        ("POST", "/api/system/restore") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Ok(v) = serde_json::from_str::<Value>(&body_str) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"invalid JSON backup"}"#);
            };
            let wall_obj = v.get("wall").unwrap_or(&v);
            let wall_raw = serde_json::to_string(wall_obj).unwrap_or_default();
            let mut g = match state.lock() {
                Ok(g) => g,
                Err(_) => return respond(&mut s, "500 Internal Server Error", "text/plain", b"lock"),
            };
            let next_v = g.version + 1;
            let Some(stamped) = stamp_push(&wall_raw, next_v, unix_sec().ceil()) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"invalid wall fields in backup"}"#);
            };
            g.version = next_v;
            g.wall_json = stamped.clone();
            g.live_push = crate::wall::parse(&stamped);
            if let Some(sc) = v.get("schedule").and_then(Value::as_object) {
                if let Some(en) = sc.get("enabled").and_then(Value::as_bool) {
                    g.appliance.schedule_enabled = en;
                }
                if let Some(sh) = sc.get("sleepHour").and_then(Value::as_f64) {
                    g.appliance.sleep_hour = sh.clamp(0.0, 23.95);
                }
                if let Some(wh) = sc.get("wakeHour").and_then(Value::as_f64) {
                    g.appliance.wake_hour = wh.clamp(0.0, 23.95);
                }
            }
            let (cpath, apath, adata) = (g.config_path.clone(), g.appliance_path.clone(), g.appliance.to_json().to_string());
            drop(g);
            save_persisted_config(&cpath, &stamped);
            save_persisted_config(&apath, &adata);
            respond(&mut s, "200 OK", "application/json", stamped.as_bytes())
        }
        ("GET", "/api/wifi/status") => {
            let payload = crate::wifi::status_json().to_string();
            respond(&mut s, "200 OK", "application/json", payload.as_bytes())
        }
        ("GET", "/api/wifi/scan") => {
            match crate::wifi::scan_networks() {
                Ok(list) => {
                    let items: Vec<Value> = list
                        .into_iter()
                        .map(|n| json!({ "ssid": n.ssid, "signal": n.signal, "security": n.security, "inUse": n.in_use }))
                        .collect();
                    let payload = json!({ "ok": true, "nmcli": crate::wifi::current_status().nmcli_available, "networks": items }).to_string();
                    respond(&mut s, "200 OK", "application/json", payload.as_bytes())
                }
                Err(e) => {
                    let payload = json!({ "ok": false, "error": e, "networks": [] }).to_string();
                    respond(&mut s, "200 OK", "application/json", payload.as_bytes())
                }
            }
        }
        ("GET", "/api/wifi/pending") => {
            // Only disclose transient WiFi handover payloads to private LAN / cabin hotspot peers (`10.*`, `192.168.*`, `172.16-31.*`, `127.*`).
            let is_private_peer = peer_ip.starts_with("10.")
                || peer_ip.starts_with("192.168.")
                || peer_ip.starts_with("127.")
                || peer_ip.starts_with("172.");
            let payload = if is_private_peer
                && let Ok(mut g) = state.lock()
            {
                if let Some((seq, ref ssid, ref psk, exp)) = g.pending_wifi {
                    if Instant::now() < exp {
                        json!({ "seq": seq, "ssid": ssid, "psk": psk }).to_string()
                    } else {
                        g.pending_wifi = None;
                        r#"{"seq":0}"#.into()
                    }
                } else {
                    r#"{"seq":0}"#.into()
                }
            } else {
                r#"{"seq":0}"#.into()
            };
            respond(&mut s, "200 OK", "application/json", payload.as_bytes())
        }
        ("POST", "/api/wifi/connect") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let Ok(v) = serde_json::from_str::<Value>(&body_str) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"invalid JSON"}"#);
            };
            let Some(ssid) = v.get("ssid").and_then(Value::as_str).and_then(crate::wifi::validate_ssid) else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"Enter a valid WiFi name (1-32 chars)"}"#);
            };
            let raw_psk = v.get("psk").and_then(Value::as_str).unwrap_or("");
            let psk = match crate::wifi::validate_psk(raw_psk) {
                Ok(p) => p,
                Err(msg) => {
                    let err = json!({ "ok": false, "error": msg }).to_string();
                    return respond(&mut s, "400 Bad Request", "application/json", err.as_bytes());
                }
            };
            if !crate::wifi::current_status().nmcli_available {
                let note = format!("Preview host (macOS): on Raspberry Pi 5, all 3 panels cascade onto '{ssid}' via NetworkManager");
                return respond(&mut s, "200 OK", "application/json", json!({ "ok": true, "preview": true, "note": note }).to_string().as_bytes());
            }
            let seq = if let Ok(mut g) = state.lock() {
                g.wifi_seq = g.wifi_seq.wrapping_add(1).max(1);
                let seq = g.wifi_seq;
                g.pending_wifi = Some((seq, ssid.clone(), psk.clone(), Instant::now() + Duration::from_secs(10)));
                g.update_status = format!("📡 Cascading WiFi '{ssid}' to Left/Right Pis (3s), then switching Center…");
                seq
            } else {
                1
            };
            let bg = Arc::clone(state);
            let ssid_bg = ssid.clone();
            std::thread::spawn(move || {
                // Give Left & Right follower Pis (polling every 2 s) 3.2 s to pull `/api/wifi/pending` before Center drops AP/LAN.
                std::thread::sleep(Duration::from_millis(3200));
                if let Ok(mut g) = bg.lock()
                    && g.pending_wifi.as_ref().is_some_and(|(s, ..)| *s == seq)
                {
                    g.pending_wifi = None;
                }
                let msg = match crate::wifi::connect_venue_wifi(&ssid_bg, psk.as_deref(), true) {
                    Ok(ok) => format!("✅ {ok}"),
                    Err(err) => format!("⚠️ {err}"),
                };
                if let Ok(mut g) = bg.lock() {
                    g.update_status = msg;
                }
            });
            let resp = json!({
                "ok": true,
                "ssid": ssid,
                "note": format!("Switching wall to '{}' in 3 s (reconnect your phone to '{}' or Aero-Window fallback)", ssid, ssid)
            })
            .to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/wifi/hotspot") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            if !crate::wifi::current_status().nmcli_available {
                let note = format!(
                    "Preview host (macOS): on Raspberry Pi 5, Center hosts '{}' (password '{}') at http://{}:3000",
                    crate::wifi::HOTSPOT_SSID,
                    crate::wifi::HOTSPOT_PASS,
                    crate::wifi::HOTSPOT_IP
                );
                return respond(&mut s, "200 OK", "application/json", json!({ "ok": true, "preview": true, "note": note }).to_string().as_bytes());
            }
            let seq = if let Ok(mut g) = state.lock() {
                g.wifi_seq = g.wifi_seq.wrapping_add(1).max(1);
                let seq = g.wifi_seq;
                g.pending_wifi = Some((
                    seq,
                    crate::wifi::HOTSPOT_SSID.to_string(),
                    Some(crate::wifi::HOTSPOT_PASS.to_string()),
                    Instant::now() + Duration::from_secs(10),
                ));
                g.update_status = format!("📡 Starting '{}' cabin network ({})…", crate::wifi::HOTSPOT_SSID, crate::wifi::HOTSPOT_IP);
                seq
            } else {
                1
            };
            let bg = Arc::clone(state);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(2600));
                if let Ok(mut g) = bg.lock()
                    && g.pending_wifi.as_ref().is_some_and(|(s, ..)| *s == seq)
                {
                    g.pending_wifi = None;
                }
                let msg = match crate::wifi::start_own_hotspot() {
                    Ok(ok) => format!("✅ {ok}"),
                    Err(err) => format!("⚠️ {err}"),
                };
                if let Ok(mut g) = bg.lock() {
                    g.update_status = msg;
                }
            });
            let resp = json!({
                "ok": true,
                "ssid": crate::wifi::HOTSPOT_SSID,
                "pass": crate::wifi::HOTSPOT_PASS,
                "url": format!("http://{}:3000", crate::wifi::HOTSPOT_IP),
                "note": format!("Activating '{}' (password '{}') -> open http://{}:3000", crate::wifi::HOTSPOT_SSID, crate::wifi::HOTSPOT_PASS, crate::wifi::HOTSPOT_IP)
            })
            .to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/system/screen-position") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let pos = serde_json::from_str::<Value>(&body_str)
                .ok()
                .and_then(|v| v.get("position").and_then(Value::as_str).map(str::to_owned))
                .filter(|p| matches!(p.as_str(), "left" | "center" | "right" | "solo"));
            let Some(pos) = pos else {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"position must be left, center, right, or solo"}"#);
            };
            if let Ok(mut g) = state.lock() {
                g.appliance.screen_position = Some(pos.clone());
                g.active_screen_pos = pos.clone();
                g.pending_screen_pos = Some(pos.clone());
                let path = g.appliance_path.clone();
                let data = g.appliance.to_json().to_string();
                drop(g);
                save_persisted_config(&path, &data);
            }
            crate::wifi::apply_role_network(&pos);
            let resp = json!({
                "ok": true,
                "position": pos,
                "note": match pos.as_str() {
                    "center" => "Set to Center Window (Central Server · hosts Aero-Window 10.42.0.1 mesh & audio)",
                    "left" => "Set to Left Window (auto-finds & syncs with Central Server)",
                    "right" => "Set to Right Window (auto-finds & syncs with Central Server)",
                    _ => "Set to Solo Single Cabin Window",
                }
            })
            .to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/system/touch-rotate") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let parsed = serde_json::from_str::<Value>(&body_str).ok();
            if parsed.as_ref().and_then(|v| v.get("autoCalibrate")).and_then(Value::as_bool) == Some(true) {
                crate::touch_evdev::arm_auto_calibrate();
                return respond(&mut s, "200 OK", "application/json", br#"{"ok":true,"armed":true,"note":"Swipe straight DOWN (top -> bottom) on the glass now"}"#);
            }
            let cur_rot = crate::touch_evdev::touch_rotation_deg();
            let (cur_fx, cur_fy) = crate::touch_evdev::touch_flips();
            let deg = parsed
                .as_ref()
                .and_then(|v| v.get("rotateDeg").and_then(Value::as_u64))
                .map_or(cur_rot, |d| (d as u32) % 360);
            let fx = parsed.as_ref().and_then(|v| v.get("flipX").and_then(Value::as_bool)).unwrap_or(cur_fx);
            let fy = parsed.as_ref().and_then(|v| v.get("flipY").and_then(Value::as_bool)).unwrap_or(cur_fy);
            crate::touch_evdev::set_touch_rotation_deg(deg);
            crate::touch_evdev::set_touch_flips(fx, fy);
            let snapped = crate::touch_evdev::touch_rotation_deg();
            if let Ok(mut g) = state.lock() {
                g.appliance.touch_rotate = snapped;
                g.appliance.touch_flip_x = fx;
                g.appliance.touch_flip_y = fy;
                let path = g.appliance_path.clone();
                let data = g.appliance.to_json().to_string();
                drop(g);
                save_persisted_config(&path, &data);
            }
            let resp = json!({ "ok": true, "rotateDeg": snapped, "flipX": fx, "flipY": fy }).to_string();
            respond(&mut s, "200 OK", "application/json", resp.as_bytes())
        }
        ("POST", "/api/system/service") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            let act = serde_json::from_str::<Value>(&body_str)
                .ok()
                .and_then(|v| v.get("action").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            if !cfg!(target_os = "linux") {
                return respond(&mut s, "200 OK", "application/json", br#"{"ok":true,"note":"systemd action available on Raspberry Pi 5 Linux"}"#);
            }
            match act.as_str() {
                "restart" => {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(400));
                        let _ = std::process::Command::new("sudo").args(["-n", "systemctl", "restart", "aero-rs.service"]).status();
                    });
                    respond(&mut s, "200 OK", "application/json", br#"{"ok":true}"#)
                }
                "reboot" => {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(600));
                        let _ = std::process::Command::new("sudo").args(["-n", "systemctl", "reboot"]).status();
                    });
                    respond(&mut s, "200 OK", "application/json", br#"{"ok":true}"#)
                }
                _ => respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"unknown action"}"#),
            }
        }
        ("GET", "/api/media") => {
            let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
            let list = serde_json::to_string(&list_media(&media_dir)).unwrap_or_else(|_| "[]".into());
            respond(&mut s, "200 OK", "application/json", list.as_bytes());
        }
        ("DELETE", "/api/media") => {
            if !check_pin(&head, expected_pin.as_deref()) {
                return respond(&mut s, "401 Unauthorized", "application/json", br#"{"error":"pin_required"}"#);
            }
            if let Some(name) = query_param(query, "name").and_then(|n| sanitize_media_name(&n)) {
                let media_dir = state.lock().map(|g| g.media_dir.clone()).unwrap_or_else(|_| default_media_dir());
                let _ = std::fs::remove_file(media_dir.join(name));
            }
            respond(&mut s, "200 OK", "text/plain", b"ok");
        }
        ("POST", "/api/fps") => {
            let trimmed = body_str.trim();
            let parsed: Option<(f64, Option<String>, Option<String>)> = if trimmed.starts_with('{') {
                serde_json::from_str::<Value>(trimmed).ok().and_then(|v| {
                    let fps = v.get("fps")?.as_f64()?;
                    let role = v.get("role").and_then(Value::as_str).map(str::to_owned);
                    let host = v.get("host").and_then(Value::as_str).map(str::to_owned);
                    Some((fps, role, host))
                })
            } else {
                trimmed.parse::<f64>().ok().map(|fps| (fps, None, None))
            };
            if let (Some((fps, role, host)), Ok(mut g)) = (parsed, state.lock()) {
                let peer_port = g.port;
                if peer_ip != "127.0.0.1" && peer_ip != "unknown" {
                    crate::cache::register_mesh_peer(&format!("http://{peer_ip}:{peer_port}"));
                }
                if !g.panes.contains_key(&peer_ip) && g.panes.len() >= 16
                    && let Some(oldest_key) = g.panes.iter().min_by_key(|(_, v)| v.last_seen).map(|(k, _)| k.clone())
                {
                    g.panes.remove(&oldest_key);
                }
                let entry = g.panes.entry(peer_ip).or_default();
                entry.fps = fps;
                if role.is_some() {
                    entry.role = role;
                }
                if host.is_some() {
                    entry.host = host;
                }
                entry.last_seen = now_u;
            }
            respond(&mut s, "200 OK", "text/plain", b"ok");
        }
        ("POST", "/api/error") => {
            if let Ok(mut g) = state.lock() {
                if !g.panes.contains_key(&peer_ip) && g.panes.len() >= 16
                    && let Some(oldest_key) = g.panes.iter().min_by_key(|(_, v)| v.last_seen).map(|(k, _)| k.clone())
                {
                    g.panes.remove(&oldest_key);
                }
                let entry = g.panes.entry(peer_ip).or_default();
                entry.last_error = Some(body_str.trim().chars().take(180).collect());
                entry.last_seen = now_u;
            }
            respond(&mut s, "200 OK", "text/plain", b"ok");
        }
        ("GET", "/api/status") => {
            let lan_ip = crate::qr::local_lan_ip();
            let payload = if let Ok(g) = state.lock() {
                let wall_val: Value = serde_json::from_str(&g.wall_json).unwrap_or(Value::Null);
                let panes: Vec<Value> = g
                    .panes
                    .iter()
                    .map(|(ip, p)| {
                        json!({
                            "ip": ip,
                            "fps": p.fps,
                            "role": p.role,
                            "host": p.host,
                            "ageSec": now_u.saturating_sub(p.last_seen),
                            "error": p.last_error,
                        })
                    })
                    .collect();
                let lan_url = format!("http://{lan_ip}:{}", g.port);
                let mdns_url = g.mdns_host.as_ref().map(|h| format!("http://{h}:{}", g.port));
                let pin_req = g.appliance.pin.is_some();
                let prep = g.prepared_next.as_ref().map(|(p, r)| json!({ "place": p, "ready": r }));
                let screen_pos = g.active_screen_pos.clone();
                json!({
                    "wall": wall_val,
                    "panes": panes,
                    "screenPosition": screen_pos,
                    "lanUrl": lan_url,
                    "mdnsUrl": mdns_url,
                    "pinRequired": pin_req,
                    "wallUnixSec": now_u,
                    "preparedNext": prep,
                })
                .to_string()
            } else {
                "{}".into()
            };
            respond(&mut s, "200 OK", "application/json", payload.as_bytes());
        }
        _ => respond(&mut s, "404 Not Found", "text/plain", b"not found"),
    }
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let date = format_http_date(unix_sec() as u64);
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nDate: {date}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(body);
    finish_stream(s);
}

fn respond_head(s: &mut TcpStream, status: &str, ctype: &str, len: usize) {
    let date = format_http_date(unix_sec() as u64);
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nDate: {date}\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
    );
    finish_stream(s);
}

const ADMIN_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Aero Window · Settings</title>
<style>
  :root {
    color-scheme: dark;
    --bg: #070a10;
    --card: #101520;
    --card2: #161d2b;
    --line: rgba(148, 163, 184, 0.16);
    --line-hi: rgba(96, 165, 250, 0.55);
    --txt: #f1f5f9;
    --sub: #94a3b8;
    --acc: #4da3ff;
    --ok: #34d399;
    --warn: #fb923c;
    --err: #f87171;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    font: 14px/1.45 -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", Roboto, sans-serif;
    background: radial-gradient(900px 420px at 50% -120px, rgba(56, 128, 255, 0.14), transparent 70%), var(--bg);
    color: var(--txt);
    padding: 16px 14px 72px;
    max-width: 780px;
    margin-inline: auto;
  }
  header { display: flex; justify-content: space-between; align-items: center; gap: 10px; margin-bottom: 12px; flex-wrap: wrap; }
  .brand { display: flex; align-items: center; gap: 9px; }
  .brand-dot { width: 9px; height: 9px; border-radius: 50%; background: var(--ok); box-shadow: 0 0 12px var(--ok); }
  h1 { font-size: 16.5px; margin: 0; font-weight: 650; letter-spacing: -0.015em; }
  .hdr-right { display: flex; align-items: center; gap: 8px; }
  .badge { font-size: 11.5px; color: var(--ok); background: rgba(52,211,153,.11); border: 1px solid rgba(52,211,153,.28); padding: 4px 10px; border-radius: 99px; font-weight: 550; }
  .lock-btn { font-size: 12px; padding: 5px 11px; border-radius: 99px; background: var(--card2); border: 1px solid var(--line); color: var(--sub); cursor: pointer; }
  .lock-btn:hover { color: var(--txt); border-color: #3e4d69; }

  /* Hero Live Cabin Card */
  .hero {
    background: linear-gradient(180deg, rgba(23, 32, 48, 0.92), rgba(14, 20, 31, 0.95));
    border: 1px solid rgba(148, 163, 184, 0.22);
    border-radius: 18px;
    padding: 14px;
    margin-bottom: 12px;
    box-shadow: 0 14px 34px rgba(0, 0, 0, 0.32);
  }
  .hero-top { display: flex; justify-content: space-between; align-items: baseline; gap: 10px; flex-wrap: wrap; margin-bottom: 11px; }
  .now-title { font-size: 18px; font-weight: 680; letter-spacing: -0.02em; color: #fff; }
  .now-meta { font-size: 12.5px; color: var(--sub); font-variant-numeric: tabular-nums; }
  .prep-pill { font-size: 11.5px; color: #93c5fd; background: rgba(59, 130, 246, 0.13); border: 1px solid rgba(59, 130, 246, 0.3); padding: 3px 10px; border-radius: 99px; }

  .vid-banner {
    display: none;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    background: rgba(251, 146, 60, 0.13);
    border: 1px solid rgba(251, 146, 60, 0.42);
    border-radius: 12px;
    padding: 9px 12px;
    margin-bottom: 11px;
    font-size: 12.5px;
    color: #fed7aa;
  }
  .vid-banner.on { display: flex; flex-wrap: wrap; }

  .hero-actions { display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr)); gap: 9px; margin-bottom: 11px; }
  .hero-btn {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 12px 14px;
    border-radius: 13px;
    background: linear-gradient(180deg, rgba(77,163,255,.24), rgba(77,163,255,.13));
    border: 1px solid rgba(77,163,255,.52);
    color: #fff;
    font-weight: 650;
    font-size: 14px;
  }
  .hero-btn:hover { background: linear-gradient(180deg, rgba(77,163,255,.32), rgba(77,163,255,.18)); }
  .hero-btn.alt { background: var(--card2); border-color: rgba(148,163,184,.28); }
  .hero-btn.alt:hover { border-color: var(--acc); }
  .hero-btn span { font-size: 11.5px; color: #cbd5e1; font-weight: 400; }

  .hero-strip { display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap; padding-top: 9px; border-top: 1px solid var(--line); }
  .strip-group { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
  .strip-lbl { font-size: 11.5px; color: var(--sub); margin-right: 2px; }

  /* Navigation Tabs */
  .tabs { display: grid; grid-template-columns: repeat(4, 1fr); gap: 5px; background: #0c1018; border: 1px solid var(--line); padding: 4px; border-radius: 13px; margin-bottom: 12px; position: sticky; top: 8px; z-index: 20; backdrop-filter: blur(12px); -webkit-backdrop-filter: blur(12px); }
  .tab-btn { text-align: center; padding: 9px 6px; font-size: 12.5px; font-weight: 600; border-radius: 9px; border: 1px solid transparent; background: transparent; color: var(--sub); cursor: pointer; }
  .tab-btn.active { background: rgba(77,163,255,.18); border-color: rgba(77,163,255,.45); color: #fff; }
  .tab-pane { display: none; }
  .tab-pane.active { display: block; }

  section { background: var(--card); border: 1px solid var(--line); border-radius: 15px; padding: 14px; margin-bottom: 11px; }
  h2 { font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.07em; color: var(--sub); margin: 0 0 10px; display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap; font-weight: 650; }
  .hint { font-size: 11.5px; color: var(--sub); font-weight: 400; text-transform: none; letter-spacing: 0; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(156px, 1fr)); gap: 8px; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; }
  button, .file-btn { appearance: none; border: 1px solid var(--line); background: var(--card2); color: var(--txt); padding: 8px 12px; border-radius: 10px; font: inherit; font-size: 13px; cursor: pointer; text-align: left; transition: .12s; display: inline-block; user-select: none; }
  button.sm { padding: 6px 10px; font-size: 12px; border-radius: 8px; }
  button:hover, .file-btn:hover { border-color: #41516e; }
  button.active { background: rgba(77,163,255,.20); border-color: var(--acc); color: #fff; box-shadow: 0 0 0 1px rgba(77,163,255,.22) inset; }
  button.primary { background: rgba(77,163,255,.22); border-color: var(--acc); color: #fff; font-weight: 600; }
  button.stop { background: rgba(251,146,60,.2); border-color: rgba(251,146,60,.55); color: #ffedd5; font-weight: 600; }
  button.danger { border-color: rgba(248,113,113,.35); color: #fecaca; }
  button small { display: block; font-size: 11px; color: var(--sub); margin-top: 2px; font-weight: 400; }

  details.drawer { background: var(--card); border: 1px solid var(--line); border-radius: 15px; margin-bottom: 11px; overflow: hidden; }
  details.drawer > summary { list-style: none; cursor: pointer; padding: 13px 15px; font-size: 13px; font-weight: 600; color: #dbeafe; display: flex; justify-content: space-between; align-items: center; user-select: none; }
  details.drawer > summary::-webkit-details-marker { display: none; }
  details.drawer > summary::after { content: "▾"; color: var(--sub); transition: transform .15s; }
  details.drawer[open] > summary::after { transform: rotate(180deg); }
  details.drawer .drawer-body { padding: 2px 14px 14px; border-top: 1px solid var(--line); }
  .sub-h { font-size: 11px; text-transform: uppercase; letter-spacing: .06em; color: var(--sub); margin: 12px 0 7px; font-weight: 650; }

  .url-row { display: flex; gap: 7px; margin-top: 8px; flex-wrap: wrap; }
  input[type=url], input[type=text], input[type=password], select { flex: 1; background: #0a0e16; border: 1px solid var(--line); color: var(--txt); padding: 9px 11px; border-radius: 10px; font: inherit; font-size: 13px; min-width: 150px; }
  input:focus { outline: none; border-color: var(--acc); }
  .row { display: flex; align-items: center; gap: 10px; margin: 8px 0; }
  .row label { width: 114px; font-size: 12.5px; color: var(--sub); flex-shrink: 0; }
  .row input[type=range] { flex: 1; accent-color: var(--acc); }
  .row span { width: 72px; text-align: right; font-variant-numeric: tabular-nums; font-size: 12.5px; }
  .lib { display: flex; flex-direction: column; gap: 6px; margin-top: 9px; }
  .lib-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; background: #0c1018; border: 1px solid var(--line); border-radius: 10px; padding: 7px 10px; font-size: 12.5px; }
  .lib-item span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .panes { display: flex; gap: 8px; flex-wrap: wrap; font-size: 12px; color: var(--sub); }
  .pane { background: #0c1018; border: 1px solid var(--line); border-radius: 9px; padding: 6px 10px; }
  .kv-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 8px; margin-bottom: 10px; }
  .kv { background: #0c1018; border: 1px solid var(--line); border-radius: 10px; padding: 8px 10px; }
  .kv small { display: block; font-size: 10.5px; color: var(--sub); text-transform: uppercase; letter-spacing: .05em; }
  .kv strong { font-size: 13.5px; font-variant-numeric: tabular-nums; }
  .wall-diagram { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; margin: 10px 0 12px; }
  .win-slot {
    background: linear-gradient(180deg, #121a28, #0b1019);
    border: 1.5px solid #26334a;
    border-radius: 22px;
    padding: 12px 10px;
    text-align: center;
    cursor: pointer;
    transition: .16s;
    position: relative;
  }
  .win-slot:hover { border-color: #4b6289; transform: translateY(-1px); }
  .win-slot.active {
    background: linear-gradient(180deg, rgba(77,163,255,.22), rgba(18,28,46,.92));
    border-color: var(--acc);
    box-shadow: 0 0 0 1px rgba(77,163,255,.3) inset, 0 8px 22px rgba(0,0,0,.35);
  }
  .win-slot .win-title { font-size: 13px; font-weight: 680; color: #fff; margin-bottom: 3px; }
  .win-slot .win-role { font-size: 10.5px; text-transform: uppercase; letter-spacing: .06em; color: #93c5fd; }
  .win-slot .win-live { font-size: 11px; color: var(--sub); margin-top: 6px; font-variant-numeric: tabular-nums; }
  .win-dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: #475569; margin-right: 4px; vertical-align: middle; }
  .win-dot.ok { background: #34d399; box-shadow: 0 0 8px #34d399; }
  .status-box { background: #0a0e16; border: 1px solid var(--line); border-radius: 10px; padding: 9px 11px; font-size: 12.5px; color: #cbd5e1; margin-top: 8px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
  .toast { position: fixed; bottom: 18px; left: 50%; transform: translateX(-50%); background: #eef6ff; color: #06101e; font-weight: 650; padding: 9px 18px; border-radius: 99px; font-size: 13px; opacity: 0; pointer-events: none; transition: opacity .2s; z-index: 40; box-shadow: 0 10px 28px rgba(0,0,0,.55); }
  .toast.on { opacity: 1; }
  .pin-overlay { position: fixed; inset: 0; background: rgba(6,9,15,.84); backdrop-filter: blur(12px); -webkit-backdrop-filter: blur(12px); display: none; align-items: center; justify-content: center; z-index: 50; padding: 16px; }
  .pin-overlay.open { display: flex; }
  .pin-card { background: #131926; border: 1px solid #2a354b; border-radius: 20px; padding: 22px 20px; width: 100%; max-width: 320px; text-align: center; box-shadow: 0 20px 50px rgba(0,0,0,.6); }
  .pin-card h3 { margin: 0 0 4px; font-size: 17px; font-weight: 650; }
  .pin-card p { margin: 0 0 16px; font-size: 12.5px; color: var(--sub); }
  .pin-dots { display: flex; justify-content: center; gap: 14px; margin-bottom: 18px; }
  .pin-dot { width: 14px; height: 14px; border-radius: 50%; border: 2px solid #3c4a66; background: transparent; transition: .12s; }
  .pin-dot.filled { background: var(--acc); border-color: var(--acc); transform: scale(1.08); }
  .pin-dot.err { background: var(--err); border-color: var(--err); }
  .pin-pad { display: grid; grid-template-columns: repeat(3, 1fr); gap: 9px; }
  .pin-pad button { text-align: center; font-size: 19px; font-weight: 600; padding: 13px 0; border-radius: 12px; background: #1b2334; border: 1px solid #2a354b; }
  .pin-pad button:active { background: rgba(77,163,255,.25); border-color: var(--acc); }
  .pin-msg { min-height: 18px; margin-top: 11px; font-size: 12px; color: var(--err); }
  @media (max-width: 520px) {
    .tabs { grid-template-columns: repeat(2, 1fr); }
  }
</style>
</head>
<body>
<header>
  <div class="brand">
    <span class="brand-dot"></span>
    <h1>Aero Window · Cabin Console</h1>
  </div>
  <div class="hdr-right">
    <span class="badge" id="hdr-pos" onclick="switchTab('wall',document.querySelectorAll('.tab-btn')[2])" style="cursor:pointer" title="Configure Screen Position">🪟 Center</span>
    <span class="badge" id="ver">Connecting…</span>
    <button class="lock-btn" id="btn-lock" onclick="lockPin()" style="display:none">🔒 Lock</button>
  </div>
</header>

<div class="hero">
  <div class="hero-top">
    <div>
      <div class="now-title" id="t-place">Loading…</div>
      <div class="now-meta"><span id="t-weather">—</span> · <span id="t-clock">—</span> · Alt <span id="t-alt">—</span> · Speed <span id="t-speed">—</span> · Shade <span id="t-blind">Open</span></div>
    </div>
    <span class="prep-pill" id="prep-note">Preparing next space…</span>
  </div>

  <div class="vid-banner" id="hero-vid-banner">
    <span id="hero-vid-label">🎬 In-Glass Video Streaming Active</span>
    <button class="stop sm" onclick="stopVideo()">⏹ Stop Video · Return to 3D Flight</button>
  </div>

  <div class="hero-actions">
    <button class="hero-btn" onclick="blindDownNewPlace()" id="btn-next-city">
      ⬇ Blind Down → New Space
      <span>Lowers shade, arrives at next prepared space &amp; opens</span>
    </button>
    <button class="hero-btn alt" onclick="randomiseExperience()">
      🎲 Surprise Me (Randomise)
      <span>Fresh space, sky mood, altitude &amp; optical glass</span>
    </button>
  </div>

  <div class="hero-strip">
    <div class="strip-group">
      <span class="strip-lbl">Auto New Space:</span>
      <button class="sm" onclick="setAutoRandom(22.5)" id="ar-auto">15–30m Auto</button>
      <button class="sm" onclick="setAutoRandom(15)" id="ar-15">15m</button>
      <button class="sm" onclick="setAutoRandom(30)" id="ar-30">30m</button>
      <button class="sm" onclick="setAutoRandom(5)" id="ar-5">5m</button>
      <button class="sm" onclick="setAutoRandom(0)" id="ar-off">Hold Space</button>
    </div>
    <div class="strip-group">
      <span class="strip-lbl">Shade:</span>
      <button class="sm" onclick="setBlind(false)" id="blind-up">⬆ Open</button>
      <button class="sm" onclick="setBlind(true)" id="blind-down">🔒 Hold Closed</button>
    </div>
  </div>
  <div class="hero-strip" style="margin-top:8px">
    <div class="strip-group" id="radios-quick"></div>
  </div>
</div>

<nav class="tabs">
  <button class="tab-btn active" onclick="switchTab('flight',this)">✈ Flight &amp; Look</button>
  <button class="tab-btn" onclick="switchTab('media',this)">🎬 Video &amp; Sound</button>
  <button class="tab-btn" onclick="switchTab('wall',this)">🪟 Wall &amp; Schedule</button>
  <button class="tab-btn" onclick="switchTab('sys',this)">⚙️ System</button>
</nav>

<!-- TAB 1: FLIGHT & LOOK -->
<div class="tab-pane active" id="tab-flight">
  <section>
    <h2>Spaces &amp; Weather</h2>
    <div class="chips" id="places" style="margin-bottom:9px"></div>
    <div class="chips" id="weathers"></div>
  </section>

  <section>
    <h2>Time of Day</h2>
    <div class="chips" style="margin-bottom:9px">
      <button onclick="setClock(null)" id="clk-live">Live Solar Time</button>
      <button onclick="setClock(6.4)">🌅 Dawn</button>
      <button onclick="setClock(15.4)">☀️ Afternoon</button>
      <button onclick="setClock(17.7)">🌇 Sunset</button>
      <button onclick="setClock(22.5)">✨ Starry Night</button>
    </div>
    <div class="row">
      <label>Solar Hour</label>
      <input type="range" id="clock" min="0" max="23.9" step="0.1" value="15.4" oninput="onClockSlide(this.value)">
      <span id="clock-val">Live</span>
    </div>
  </section>

  <section>
    <h2>Optical Glass Filter &amp; Cloud Sea <span class="hint">Instant 0 ms GPU grade</span></h2>
    <div class="chips" id="filters" style="margin-bottom:10px"></div>
    <div class="chips" style="margin-bottom:10px">
      <span class="strip-lbl" style="align-self:center">Clouds Below Plane:</span>
      <button class="sm" onclick="setUnderClouds('auto')" id="uc-auto">☁️ Auto (Above 3.3 km)</button>
      <button class="sm" onclick="setUnderClouds('on')" id="uc-on">Always Below</button>
      <button class="sm" onclick="setUnderClouds('off')" id="uc-off">Off</button>
    </div>
    <div class="chips">
      <span class="strip-lbl" style="align-self:center">3D Sky Traffic:</span>
      <button class="sm primary" onclick="triggerFlyby()">✨ Send Fly-By Now</button>
      <div class="chips" id="flybys"></div>
    </div>
  </section>

  <section>
    <h2>Curated Flight Scenes</h2>
    <div class="grid" id="presets"></div>
  </section>

  <details class="drawer">
    <summary>🎛 Fine-Tune Altitude, Speed, Colour Grade &amp; Randomise Scope</summary>
    <div class="drawer-body">
      <div class="sub-h">Altitude &amp; Cruise Speed <span class="hint" id="alt-spd-note" style="float:right"></span></div>
      <div class="chips" style="margin-bottom:8px">
        <button class="sm" onclick="setAlt(null)" id="alt-auto">Auto Band</button>
        <button class="sm" onclick="stepAlt(-350)">⬇ -350 m</button>
        <button class="sm" onclick="stepAlt(350)">⬆ +350 m</button>
        <button class="sm" onclick="setAlt(2100)">City 2.1 km</button>
        <button class="sm" onclick="setAlt(4600)">Above Clouds 4.6 km</button>
        <button class="sm" onclick="setAlt(7800)">High Jet 7.8 km</button>
      </div>
      <div class="row">
        <label>Altitude AGL</label>
        <input type="range" id="alt-range" min="1100" max="9800" step="100" value="2600" oninput="onAltSlide(this.value)">
        <span id="alt-val">Auto</span>
      </div>
      <div class="chips" style="margin:8px 0">
        <button class="sm" onclick="setSpeed(0.65)" id="sp-065">0.65× Slow</button>
        <button class="sm" onclick="setSpeed(1.00)" id="sp-115">1.00× Airliner Cruise</button>
        <button class="sm" onclick="setSpeed(1.45)" id="sp-165">1.45× Brisk</button>
        <button class="sm" onclick="setSpeed(2.00)" id="sp-230">2.00× Fast</button>
      </div>
      <div class="row">
        <label>Cruise Speed</label>
        <input type="range" id="speed-range" min="0.3" max="2.5" step="0.05" value="1.00" oninput="onSpeedSlide(this.value)">
        <span id="speed-val">1.00×</span>
      </div>
      <div class="chips" style="margin-top:8px">
        <button class="sm" onclick="setDir(null)" id="dir-auto">Auto Orbit</button>
        <button class="sm" onclick="setDir('right')" id="dir-right">← Fly Left</button>
        <button class="sm" onclick="setDir('left')" id="dir-left">Fly Right →</button>
        <button class="sm" onclick="toggleWing()" id="btn-wing">✈ 737 Wing: ON</button>
        <button class="sm" onclick="toggleRide()" id="btn-ride">〰 Banking: ON</button>
      </div>

      <div class="sub-h">Custom Colour &amp; Cloud Deck Sliders</div>
      <div class="row"><label>Exposure</label><input type="range" id="lk-exp" min="0.55" max="1.65" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-exp-v">1.00×</span></div>
      <div class="row"><label>Contrast</label><input type="range" id="lk-con" min="0.3" max="1.8" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-con-v">1.00×</span></div>
      <div class="row"><label>Saturation</label><input type="range" id="lk-sat" min="0.0" max="1.8" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-sat-v">1.00×</span></div>
      <div class="row"><label>Warmth / Cool</label><input type="range" id="lk-warm" min="-1.0" max="1.0" step="0.05" value="0.0" oninput="onLookSlide()"><span id="lk-warm-v">0.00</span></div>
      <div class="row"><label>Air Clarity</label><input type="range" id="lk-clar" min="0.4" max="1.8" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-clar-v">1.00×</span></div>
      <div class="row"><label>Glass Vignette</label><input type="range" id="lk-vig" min="0.0" max="1.5" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-vig-v">100%</span></div>
      <div class="row"><label>Cloud Deck Alt</label><input type="range" id="lk-floor" min="2000" max="7500" step="100" value="3300" oninput="onLookSlide()"><span id="lk-floor-v">3.3 km</span></div>
      <div class="row"><label>Cloud Density</label><input type="range" id="lk-cden" min="0.0" max="1.8" step="0.05" value="1.0" oninput="onLookSlide()"><span id="lk-cden-v">100%</span></div>
      <div class="chips" style="margin-top:8px">
        <button class="sm" onclick="resetLook()">↺ Reset Look &amp; Clouds</button>
      </div>

      <div class="sub-h">What "Surprise Me" Randomises</div>
      <div class="chips">
        <button class="sm active" onclick="toggleRandOpt('time')" id="ro-time">✓ Time of Day</button>
        <button class="sm active" onclick="toggleRandOpt('weather')" id="ro-weather">✓ Weather</button>
        <button class="sm active" onclick="toggleRandOpt('alt')" id="ro-alt">✓ Alt &amp; Cloud Sea</button>
        <button class="sm active" onclick="toggleRandOpt('filter')" id="ro-filter">✓ Optical Filter</button>
      </div>
    </div>
  </details>
</div>

<!-- TAB 2: VIDEO & SOUND -->
<div class="tab-pane" id="tab-media">
  <section>
    <h2>🎬 In-Glass &amp; 3-Window HD Video Streamer <span class="hint">Plays across all cabin windows</span></h2>
    <div class="chips" style="margin-bottom:9px">
      <button class="stop" onclick="stopVideo()" id="btn-stop-vid" style="display:none">⏹ Stop Video · Return to 3D Flight</button>
      <button onclick="playVideoRef('https://demo.unified-streaming.com/k8s/features/stable/video/tears-of-steel/tears-of-steel.ism/.m3u8')">▶ Cinema Sci-Fi HD</button>
      <button onclick="playVideoRef('https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8')">▶ Big Buck Bunny HD</button>
      <button onclick="playVideoRef('https://interactive-examples.mdn.mozilla.net/media/cc0-videos/flower.mp4')">▶ Nature Bloom MP4</button>
      <button onclick="playVideoRef('builtin-cabin-test')">▶ Offline 3-Window Test</button>
    </div>
    <div class="url-row">
      <input type="url" id="video-url" placeholder="Paste .mp4 / Live .m3u8 / YouTube URL and press Enter…" onkeydown="if(event.key==='Enter'){event.preventDefault();playVideoUrl();}">
      <button class="primary" onclick="playVideoUrl()">Stream In-Glass</button>
    </div>
    <div style="margin-top:10px;display:flex;align-items:center;gap:10px;flex-wrap:wrap">
      <label class="file-btn">📤 Upload Video from Phone / Mac<input type="file" accept="video/*" hidden onchange="uploadFile(this,'video')"></label>
      <span id="up-video-st" style="font-size:12px;color:var(--sub)">MP4, MOV, WebM (up to 150 MB)</span>
    </div>
    <div class="lib" id="video-lib"></div>
  </section>

  <section>
    <h2>🎵 24 kHz Cabin Soundscape &amp; Radio Streamer</h2>
    <div class="chips" id="radios" style="margin-bottom:8px"></div>
    <div class="url-row">
      <input type="url" id="audio-url" placeholder="Paste MP3 / Radio / HLS .m3u8 / YouTube URL…" onkeydown="if(event.key==='Enter'){event.preventDefault();playAudioUrl();}">
      <button onclick="playAudioUrl()">Stream Audio</button>
    </div>
    <div class="row" style="margin-top:10px">
      <label>Master Volume</label>
      <input type="range" id="volume" min="0" max="1" step="0.05" value="0.65" oninput="pushGains()">
      <span id="volume-v">65%</span>
    </div>
    <div class="row">
      <label>Cabin Engine Mix</label>
      <input type="range" id="ambience" min="0" max="1" step="0.05" value="0.25" oninput="pushGains()">
      <span id="ambience-v">25%</span>
    </div>
    <div style="margin-top:8px;display:flex;align-items:center;gap:10px;flex-wrap:wrap">
      <label class="file-btn">📤 Upload Audio File<input type="file" accept="audio/*" hidden onchange="uploadFile(this,'audio')"></label>
      <button onclick="applyUsbUpdate()">🔌 Import from USB</button>
      <span id="up-audio-st" style="font-size:12px;color:var(--sub)">MP3, M4A, WAV, FLAC, OGG</span>
    </div>
    <div class="lib" id="audio-lib"></div>
  </section>
</div>

<!-- TAB 3: WALL FRAMING, LIGHTING & SCHEDULE -->
<div class="tab-pane" id="tab-wall">
  <section>
    <h2>🪟 3-Pi Cabin Wall Topology &amp; This Display's Screen Position <span class="hint" id="pos-note">Saved in config</span></h2>
    <div style="font-size:12px;color:var(--sub);margin-bottom:8px">
      <strong>Zero-Router 3-Pi Auto-Connect:</strong> Set the middle Pi to <strong>Center (Central Server)</strong> first — it creates the <code>Aero-Window</code> (<code>10.42.0.1:3000</code>) WiFi server &amp; UDP beacon. Set outer Pis to <strong>Left</strong> and <strong>Right</strong> — they auto-find &amp; sync with Central automatically!
    </div>
    <div class="wall-diagram">
      <div class="win-slot" id="pos-left" onclick="setScreenPosition('left')">
        <div class="win-role">Port / Outer</div>
        <div class="win-title">◀ Left Window</div>
        <div class="win-live" id="slot-left-st"><span class="win-dot"></span>Auto-Find Central</div>
      </div>
      <div class="win-slot" id="pos-center" onclick="setScreenPosition('center')">
        <div class="win-role">Central Server</div>
        <div class="win-title">● Center Window</div>
        <div class="win-live" id="slot-center-st"><span class="win-dot ok"></span>10.42.0.1 · Audio</div>
      </div>
      <div class="win-slot" id="pos-right" onclick="setScreenPosition('right')">
        <div class="win-role">Starboard / Outer</div>
        <div class="win-title">Right Window ▶</div>
        <div class="win-live" id="slot-right-st"><span class="win-dot"></span>Auto-Find Central</div>
      </div>
    </div>
    <div class="chips" style="justify-content:space-between;align-items:center">
      <button class="sm" id="pos-solo" onclick="setScreenPosition('solo')">▢ Solo Single Window Mode</button>
      <button class="sm primary" onclick="startOwnHotspot()">📡 Host Central WiFi Server (Aero-Window)</button>
    </div>
  </section>

  <section>
    <h2>Display Surface, 3-Window Parallax &amp; GPU Render Scale</h2>
    <div class="chips" style="margin-bottom:10px">
      <button onclick="setDisplaySurface(null)" id="mode-fly">✈ Cabin Window (Bezel)</button>
      <button onclick="setDisplaySurface('projection')" id="mode-proj">📽 Projection Surface (Borderless)</button>
      <button onclick="setMode('standby')" id="mode-standby">🌙 Standby Blackout</button>
    </div>
    <div class="chips" style="margin-bottom:10px">
      <button class="sm" onclick="setParallax(20,1.0)">Full 3-Window Wing (20°)</button>
      <button class="sm" onclick="setParallax(18,0.45)">Aft Wing &amp; Engine</button>
      <button class="sm" onclick="setParallax(22,1.65)">Forward Clear Sky</button>
    </div>
    <div class="row">
      <label>Wall FOV Span</label>
      <input type="range" id="yaw-deg" min="0" max="36" step="1" value="20" oninput="onParallaxSlide()">
      <span id="yaw-v">20°</span>
    </div>
    <div class="row">
      <label>Fuselage Seat</label>
      <input type="range" id="seat-sp" min="0" max="2.2" step="0.05" value="1.0" oninput="onParallaxSlide()">
      <span id="seat-v">1.00×</span>
    </div>
    <div class="chips" style="margin-top:10px">
      <button class="sm" onclick="setScale(1.0)" id="sc-1">1.0× Native 1080p</button>
      <button class="sm" onclick="setScale(1.2)" id="sc-15">1.20× Sharp CAS Optimal</button>
      <button class="sm" onclick="setScale(1.5)" id="sc-2">1.50× High-FPS CAS</button>
    </div>
    <div style="margin-top:10px;padding-top:9px;border-top:1px solid rgba(255,255,255,.07)">
      <div style="font-size:12px;color:var(--sub);margin-bottom:6px">👆 Parallel Hardware Touch (<span id="touch-dev">Detecting…</span>)</div>
      <div class="chips" style="margin-bottom:6px">
        <button class="sm primary" onclick="armTouchAutoCal()">🎯 Auto-Calibrate (Swipe Down on Glass)</button>
        <button class="sm" id="tf-y" onclick="toggleTouchFlip('y')">⇅ Invert Y (Up↔Down)</button>
        <button class="sm" id="tf-x" onclick="toggleTouchFlip('x')">⇄ Invert X (Left↔Right)</button>
      </div>
      <div class="chips">
        <button class="sm" id="tr-0" onclick="setTouchRotate(0)">0° Portrait</button>
        <button class="sm" id="tr-90" onclick="setTouchRotate(90)">90° Landscape→Portrait</button>
        <button class="sm" id="tr-180" onclick="setTouchRotate(180)">180° Upside-Down</button>
        <button class="sm" id="tr-270" onclick="setTouchRotate(270)">270° Landscape→Portrait</button>
      </div>
      <div id="touch-cal-note" style="font-size:11.5px;color:#34d399;margin-top:5px"></div>
    </div>
  </section>

  <section>
    <h2>Automatic Daily Sleep &amp; Wake Schedule <span class="hint">Saves display backlight life</span></h2>
    <div class="chips" style="margin-bottom:10px">
      <button onclick="toggleSchedule()" id="btn-sched">⏰ Auto Schedule: OFF</button>
      <button onclick="setSchedMode('blind')" id="sch-blind">Night: Close Window Blind</button>
      <button onclick="setSchedMode('standby')" id="sch-standby">Night: Standby Blackout</button>
    </div>
    <div class="row">
      <label>Sleep At</label>
      <input type="range" id="sch-sleep" min="0" max="23.5" step="0.5" value="22.5" oninput="onSchedSlide()">
      <span id="sch-sleep-v">22:30</span>
    </div>
    <div class="row">
      <label>Wake At</label>
      <input type="range" id="sch-wake" min="0" max="23.5" step="0.5" value="6.5" oninput="onSchedSlide()">
      <span id="sch-wake-v">06:30</span>
    </div>
  </section>

  <details class="drawer">
    <summary>🌃 Night City Lighting, Haze &amp; Bloom Gains</summary>
    <div class="drawer-body">
      <div class="row"><label>Street Lamps</label><input type="range" id="g-street" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-street-v">1.00×</span></div>
      <div class="row"><label>Lit Windows</label><input type="range" id="g-building" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-building-v">1.00×</span></div>
      <div class="row"><label>Far Towns</label><input type="range" id="g-far" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-far-v">1.00×</span></div>
      <div class="row"><label>City Haze</label><input type="range" id="g-haze" min="0" max="0.6" step="0.02" value="0.12" oninput="onLightGain()"><span id="g-haze-v">0.12</span></div>
      <div class="row"><label>Night Bloom</label><input type="range" id="g-glow" min="0" max="1" step="0.05" value="0.35" oninput="onLightGain()"><span id="g-glow-v">0.35</span></div>
      <button class="sm" onclick="resetLightGains()" style="margin-top:6px">↺ Reset Night Gains</button>
    </div>
  </details>
</div>

<!-- TAB 4: SYSTEM, WIFI ASSIST, FIRMWARE UPDATES & APPLIANCE MAINTENANCE -->
<div class="tab-pane" id="tab-sys">
  <section>
    <h2>📶 WiFi Assist (Join Venue WiFi · Own Cabin Network) <span class="hint" id="wifi-badge">Checking…</span></h2>
    <div style="font-size:12px;color:var(--sub);margin-bottom:9px">
      Zero-daemon native <code>NetworkManager</code> assist: connect all 3 cabin panels to your building WiFi, or host Aero Window's own self-contained cabin network (<code>Aero-Window</code> / password <code>aerowindow</code> / <code>http://10.42.0.1:3000</code>) with automatic fallback if a venue password ever changes.
    </div>
    <div class="chips" style="margin-bottom:9px">
      <button onclick="scanWifi()" id="btn-wifi-scan">🔍 Scan Nearby WiFi</button>
      <button onclick="startOwnHotspot()" id="btn-wifi-ap">📡 Create Own Network (Aero-Window)</button>
    </div>
    <div class="chips" id="wifi-list" style="margin-bottom:9px"></div>
    <div class="url-row">
      <input type="text" id="wifi-ssid" maxlength="32" placeholder="WiFi Network Name (SSID)">
      <input type="password" id="wifi-psk" maxlength="63" placeholder="Password (empty if open)" onkeydown="if(event.key==='Enter'){event.preventDefault();connectVenueWifi();}">
      <button class="primary" onclick="connectVenueWifi()">🔗 Connect Wall</button>
    </div>
    <div id="wifi-note" style="font-size:11.5px;color:var(--sub);margin-top:7px"></div>
  </section>

  <section>
    <h2>Live Raspberry Pi 5 Hardware Vitals &amp; Fleet Health <button onclick="loadSystem()" style="padding:4px 9px;font-size:11.5px">↻ Refresh</button></h2>
    <div class="kv-grid">
      <div class="kv"><small>Firmware Version</small><strong id="sys-ver">—</strong></div>
      <div class="kv"><small>Broadcom V3D GPU</small><strong id="sys-gpu">—</strong></div>
      <div class="kv"><small>SoC Temperature</small><strong id="sys-temp">—</strong></div>
      <div class="kv"><small>Cooler Fan &amp; Power</small><strong id="sys-fan">—</strong></div>
      <div class="kv"><small>PSU / Power Rail</small><strong id="sys-psu">—</strong></div>
      <div class="kv"><small>Process RAM Usage</small><strong id="sys-ram">—</strong></div>
      <div class="kv"><small>Free Storage</small><strong id="sys-disk">—</strong></div>
      <div class="kv"><small>Wall Clock &amp; Uptime</small><strong id="sys-clock">—</strong></div>
    </div>
    <div id="conn-urls" style="font-size:12px;color:var(--sub);margin-bottom:8px"></div>
    <div class="panes" id="panes">Listening for panel heartbeats…</div>
    <div class="chips" style="margin-top:10px">
      <button onclick="syncPhoneClock()">🕒 Sync Wall Clock from This Phone</button>
    </div>
  </section>

  <section>
    <h2>Software &amp; Firmware Updates (Remote OTA · Phone Upload · USB Pendrive)</h2>
    <div style="font-size:12px;color:var(--sub);margin-bottom:9px">
      Atomic A/B swap with SHA-256 + Pi 5 <code>aarch64</code> ELF verification and 15 s watchdog auto-rollback. Updating the Center Pi automatically serves firmware over LAN to Left &amp; Right Pis!
    </div>

    <div style="font-size:12px;font-weight:600;margin-bottom:4px">1. Remote Internet / Local Server OTA</div>
    <div class="url-row" style="margin-bottom:11px">
      <input type="url" id="ota-url" placeholder="https://releases.example.com/aero-rs/manifest.json">
      <button class="primary" onclick="triggerOta()">☁️ Check &amp; Update OTA</button>
    </div>

    <div style="font-size:12px;font-weight:600;margin-bottom:6px">2. Air-Gapped Update from Phone / Laptop (No Internet Needed)</div>
    <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:12px">
      <label class="file-btn">📦 Upload Pi 5 Firmware Binary (<code>aero-rs</code>)<input type="file" hidden onchange="uploadFirmware(this)"></label>
      <button onclick="rollbackFirmware()" id="btn-rollback" style="display:none">⏪ Rollback to Previous Firmware</button>
    </div>

    <div style="font-size:12px;font-weight:600;margin-bottom:6px">3. USB Pendrive Plug-and-Update (<code>/media/aero/aero-update/</code>)</div>
    <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap">
      <button onclick="applyUsbUpdate()" id="btn-usb">🔌 Scan &amp; Apply USB Pendrive</button>
      <span id="usb-summary" style="font-size:12px;color:var(--sub)">Checking USB port…</span>
    </div>

    <div class="status-box" id="upd-status">Updater status: Ready</div>
  </section>

  <section>
    <h2>Security PIN, Config Backup &amp; Appliance Power</h2>
    <div class="url-row" style="margin-bottom:12px">
      <input type="password" id="new-pin" maxlength="4" inputmode="numeric" placeholder="New 4-digit PIN (default 1234)">
      <button onclick="changePin()">🔑 Update Settings PIN</button>
    </div>
    <div class="chips">
      <button onclick="downloadBackup()">⬇ Export Config Backup (.json)</button>
      <label class="file-btn">⬆ Restore Config Backup<input type="file" accept=".json,application/json" hidden onchange="restoreBackup(this)"></label>
      <button onclick="serviceAction('restart')">↻ Restart Renderer</button>
      <button class="danger" onclick="serviceAction('reboot')">⚡ Safe Reboot Wall</button>
      <button class="danger" onclick="resetAll()">↺ Factory Reset Settings</button>
    </div>
  </section>
</div>

<div class="pin-overlay" id="pin-modal">
  <div class="pin-card">
    <h3>🔒 Cabin Settings Locked</h3>
    <p>Enter 4-digit Settings PIN (default <code>1234</code>)</p>
    <div class="pin-dots" id="pin-dots">
      <span class="pin-dot"></span><span class="pin-dot"></span><span class="pin-dot"></span><span class="pin-dot"></span>
    </div>
    <div class="pin-pad">
      <button onclick="pinKey('1')">1</button><button onclick="pinKey('2')">2</button><button onclick="pinKey('3')">3</button>
      <button onclick="pinKey('4')">4</button><button onclick="pinKey('5')">5</button><button onclick="pinKey('6')">6</button>
      <button onclick="pinKey('7')">7</button><button onclick="pinKey('8')">8</button><button onclick="pinKey('9')">9</button>
      <button onclick="pinClear()">C</button><button onclick="pinKey('0')">0</button><button onclick="pinBack()">⌫</button>
    </div>
    <div class="pin-msg" id="pin-msg"></div>
  </div>
</div>

<div class="toast" id="toast">Sent to Aero Window</div>

<script>
const RADIOS = [
  [null, "✈ Cabin Engine"],
  ["https://ice1.somafm.com/groovesalad-128-mp3", "📻 Groove Salad FM"],
  ["https://ice1.somafm.com/lush-128-mp3", "📻 Lush Lounge FM"],
  ["https://ice1.somafm.com/secretagent-128-mp3", "📻 Secret Agent Jazz FM"],
  ["https://ice1.somafm.com/dronezone-128-mp3", "📻 Drone Zone FM"],
  ["https://ice1.somafm.com/deepspaceone-128-mp3", "📻 Deep Space FM"],
  ["https://stream.nightride.fm/chillsynth.mp3", "📻 ChillSynth FM"]
];
const PRESETS = [
  { name: "City Lights", sub: "Hyderabad · 21:30 · 2.3 km", p: { place:"hyderabad", weather:"scattered", clock:21.5, alt:2300, mode:null } },
  { name: "Golden Hour", sub: "Dubai · 17:40 · 2.4 km", p: { place:"dubai", weather:"fair", clock:17.65, alt:2400, mode:null } },
  { name: "Monsoon Storm", sub: "Mumbai · 2.85 km · HD Coast", p: { place:"mumbai", weather:"storm", clock:15.5, alt:2850, mode:null } },
  { name: "Alpine Dawn", sub: "Himalayas · 06:25 · 5.6 km", p: { place:"himalayas", weather:"clear", clock:6.4, alt:5600, mode:null } },
  { name: "Neon Midnight", sub: "Las Vegas · Stars & Moon", p: { place:"las_vegas", weather:"clear", clock:23.0, alt:2300, mode:null } },
  { name: "Lakefront Clouds", sub: "Chicago Midway · Towering", p: { place:"chicago_midway", weather:"towering", clock:16.5, alt:2350, mode:null } },
  { name: "Front Range Dusk", sub: "Denver · Cirrus · 2.5 km", p: { place:"denver", weather:"cirrus", clock:18.8, alt:2500, mode:null } },
  { name: "Prairie Twilight", sub: "Dallas · Fair · 2.3 km", p: { place:"dallas", weather:"fair", clock:19.25, alt:2300, mode:null } },
  { name: "Sonoran Sunset", sub: "Phoenix · Hazy Gold · 2.3 km", p: { place:"phoenix", weather:"hazy", clock:18.15, alt:2300, mode:null } }
];
const PLACES = [[null,"Auto Rotate"],["hyderabad","Hyderabad"],["dubai","Dubai"],["mumbai","Mumbai"],["chicago_midway","Chicago"],["las_vegas","Las Vegas"],["dallas","Dallas"],["phoenix","Phoenix"],["denver","Denver"],["himalayas","Himalayas"]];
const CITY_ROTATION = ["hyderabad","mumbai","dubai","dallas","phoenix","las_vegas","denver","chicago_midway","himalayas"];
const WEATHERS = [[null,"Live Weather"],["clear","Clear"],["fair","Fair"],["scattered","Scattered"],["towering","Towering"],["cirrus","Cirrus"],["hazy","Hazy"],["overcast","Overcast"],["storm","Storm ⚡"]];
const FILTERS = [
  ["natural","Natural Daylight"],
  ["polarized","Polarized Glass"],
  ["cinema","Golden Cinema"],
  ["vivid","Crisp Vivid"],
  ["film","Soft Film"],
  ["cool","High-Alt Cool"],
  ["noir","Noir B&W"],
  ["ambient","Ambient Lounge"]
];
const FLYBYS = [
  ["auto","✨ Auto Scenic"],
  ["jet","✈ Passing Jet + Contrail"],
  ["birds","🦅 Bird V-Flock"],
  ["balloons","🎈 Hot-Air Balloons"],
  ["meteors","🌠 Shooting Stars"],
  ["off","Off"]
];

let state = { place:null, weather:null, clock:null, alt:null, speed:null, dir:null, wing:null, ride:null, scale:null, yawDeg:null, seatSpread:null, mode:null, autoRandomMin:22.5, flyby:"auto", flybySeq:null, gains:{street:null,building:null,far:null,haze:null,glow:null,volume:null,ambience:null}, look:{filter:"natural",exposure:1.0,contrast:1.0,saturation:1.0,warmth:0.0,clarity:1.0,vignette:1.0,underClouds:"auto",cloudFloor:3300,cloudDensity:1.0}, media:{audio:[],video:null} };
let preparedNext = null;
let sched = { enabled:false, sleepHour:22.5, wakeHour:6.5, mode:"blind" };
let mediaLib = [];
let syncedVer = 0;
let lastEditMs = 0;
let hydrated = false;
let lastSurfaceMode = null;
let pinRequired = true;
let authPin = localStorage.getItem("aero_pin") || "";
let pinBuf = "";
let autoClockChecked = false;

function switchTab(id, btn) {
  document.querySelectorAll(".tab-pane").forEach(p => p.classList.remove("active"));
  document.querySelectorAll(".tab-btn").forEach(b => b.classList.remove("active"));
  document.getElementById("tab-" + id).classList.add("active");
  btn.classList.add("active");
  if (id === "sys" || id === "wall") loadSystem();
}

function smoothstep(a, b, x) {
  const t = Math.max(0, Math.min(1, (x - a) / (b - a)));
  return t * t * (3 - 2 * t);
}
function altSpeedFactor(agl) {
  return agl <= 2800 ? (0.58 + 0.42 * smoothstep(1000, 2800, agl)) : (1.0 + 0.62 * smoothstep(2800, 9000, agl));
}
function estAgl() {
  if (state.alt !== null) return state.alt;
  if (state.place === "himalayas") return 5600;
  if (state.place === "mumbai") return 2850;
  return 2450;
}

function renderPinDots(isErr) {
  const dots = document.querySelectorAll("#pin-dots .pin-dot");
  dots.forEach((d, idx) => {
    d.className = "pin-dot" + (idx < pinBuf.length ? " filled" : "") + (isErr ? " err" : "");
  });
}
function showPinModal(msg) {
  pinBuf = "";
  renderPinDots(false);
  document.getElementById("pin-msg").textContent = msg || "";
  document.getElementById("pin-modal").classList.add("open");
}
function hidePinModal() {
  document.getElementById("pin-modal").classList.remove("open");
  document.getElementById("btn-lock").style.display = pinRequired ? "inline-block" : "none";
}
function lockPin() {
  authPin = "";
  localStorage.removeItem("aero_pin");
  showPinModal("Locked");
}
function pinClear() { pinBuf = ""; renderPinDots(false); document.getElementById("pin-msg").textContent = ""; }
function pinBack() { pinBuf = pinBuf.slice(0, -1); renderPinDots(false); }
async function pinKey(ch) {
  if (pinBuf.length >= 4) return;
  pinBuf += ch;
  renderPinDots(false);
  if (pinBuf.length === 4) {
    const candidate = pinBuf;
    try {
      const r = await fetch("/api/auth", { method:"POST", headers:{"Content-Type":"application/json"}, body: JSON.stringify({ pin: candidate }) });
      if (r.ok) {
        authPin = candidate;
        localStorage.setItem("aero_pin", authPin);
        hidePinModal();
        toast("🔓 Settings unlocked");
        maybeAutoSyncUnsyncedClock();
      } else {
        renderPinDots(true);
        document.getElementById("pin-msg").textContent = "Incorrect PIN";
        setTimeout(() => { pinBuf = ""; renderPinDots(false); }, 420);
      }
    } catch {
      document.getElementById("pin-msg").textContent = "Connection error";
      pinBuf = "";
      renderPinDots(false);
    }
  }
}
window.addEventListener("keydown", (e) => {
  if (!document.getElementById("pin-modal").classList.contains("open")) return;
  if (e.key >= "0" && e.key <= "9") { e.preventDefault(); pinKey(e.key); }
  else if (e.key === "Backspace") { e.preventDefault(); pinBack(); }
  else if (e.key === "Escape") { e.preventDefault(); pinClear(); }
});

async function checkInitialAuth() {
  if (!pinRequired) { hidePinModal(); return; }
  const isLocal = location.hostname === "127.0.0.1" || location.hostname === "localhost" || location.hostname === "::1";
  if (!authPin && isLocal) {
    try {
      const r = await fetch("/api/auth", { method:"POST", headers:{"Content-Type":"application/json"}, body: JSON.stringify({ pin: "1234" }) });
      if (r.ok) {
        authPin = "1234";
        localStorage.setItem("aero_pin", authPin);
        hidePinModal();
        maybeAutoSyncUnsyncedClock();
        return;
      }
    } catch {}
  }
  if (!authPin) { showPinModal(""); return; }
  try {
    const r = await fetch("/api/auth", { method:"POST", headers:{"X-Aero-Pin": authPin} });
    if (r.ok) {
      hidePinModal();
      maybeAutoSyncUnsyncedClock();
    } else {
      authPin = "";
      localStorage.removeItem("aero_pin");
      showPinModal("");
    }
  } catch {}
}

function markEdit() { lastEditMs = Date.now(); }

function hydrateFromWall(w) {
  if (!w || typeof w !== "object") return;
  state.place = w.place ?? null;
  state.weather = w.weather ?? null;
  state.clock = (w.clock === null || w.clock === undefined) ? null : w.clock;
  state.alt = (w.alt === null || w.alt === undefined) ? null : w.alt;
  state.speed = (w.speed === null || w.speed === undefined) ? null : w.speed;
  state.dir = w.dir ?? null;
  state.wing = (w.wing === null || w.wing === undefined) ? null : Boolean(w.wing);
  state.ride = (w.ride === null || w.ride === undefined) ? null : Boolean(w.ride);
  state.scale = (w.scale === null || w.scale === undefined) ? null : w.scale;
  state.yawDeg = (w.yawDeg === null || w.yawDeg === undefined) ? null : w.yawDeg;
  state.seatSpread = (w.seatSpread === null || w.seatSpread === undefined) ? null : w.seatSpread;
  state.mode = w.mode ?? null;
  if (state.mode === "projection" || state.mode === null) lastSurfaceMode = state.mode;
  const g = w.gains || {};
  state.gains = {
    street: g.street ?? null, building: g.building ?? null, far: g.far ?? null,
    haze: g.haze ?? null, glow: g.glow ?? null, volume: g.volume ?? null, ambience: g.ambience ?? null
  };
  const lk = w.look || {};
  state.look = {
    filter: lk.filter ?? w.filter ?? "natural",
    exposure: lk.exposure ?? 1.0,
    contrast: lk.contrast ?? 1.0,
    saturation: lk.saturation ?? 1.0,
    warmth: lk.warmth ?? 0.0,
    clarity: lk.clarity ?? 1.0,
    vignette: lk.vignette ?? 1.0,
    underClouds: lk.underClouds ?? w.underClouds ?? "auto",
    cloudFloor: lk.cloudFloor ?? w.cloudFloor ?? 3300,
    cloudDensity: lk.cloudDensity ?? w.cloudDensity ?? 1.0
  };
  state.autoRandomMin = (w.autoRandomMin === null || w.autoRandomMin === undefined) ? 22.5 : w.autoRandomMin;
  state.flyby = w.flyby || "auto";
  state.flybySeq = (w.flybySeq === null || w.flybySeq === undefined) ? null : w.flybySeq;
  const m = w.media || {};
  state.media = { audio: Array.isArray(m.audio) ? m.audio.slice() : [], video: m.video ?? null };
  syncedVer = w.version || syncedVer;
  hydrated = true;
  renderUI();
}

function toast(msg) {
  const t = document.getElementById("toast");
  t.textContent = msg;
  t.classList.add("on");
  clearTimeout(window._tt);
  window._tt = setTimeout(() => t.classList.remove("on"), 2200);
}

function fmtClock(h) {
  if (h === null || h === undefined) return "Live Solar";
  const hh = Math.floor(h) % 24, mm = Math.round((h % 1) * 60) % 60;
  return String(hh).padStart(2,'0') + ":" + String(mm).padStart(2,'0');
}

function renderSchedUI() {
  const btn = document.getElementById("btn-sched");
  btn.textContent = "⏰ Auto Schedule: " + (sched.enabled ? "ON" : "OFF");
  btn.className = sched.enabled ? "active" : "";
  document.getElementById("sch-blind").className = sched.mode === "blind" ? "active" : "";
  document.getElementById("sch-standby").className = sched.mode === "standby" ? "active" : "";
  document.getElementById("sch-sleep").value = sched.sleepHour;
  document.getElementById("sch-wake").value = sched.wakeHour;
  document.getElementById("sch-sleep-v").textContent = fmtClock(sched.sleepHour);
  document.getElementById("sch-wake-v").textContent = fmtClock(sched.wakeHour);
}

function renderUI() {
  const curAudio = state.media.audio[0] || null;
  document.getElementById("radios").innerHTML = RADIOS.map(([url,label]) =>
    `<button class="${curAudio===url?'active':''}" onclick="setAudio(${url===null?'null':`'${url}'`})">${label}</button>`
  ).join("");
  const rq = document.getElementById("radios-quick");
  if (rq) {
    rq.innerHTML = `<span class="strip-lbl">📻 FM / Sound:</span>` + RADIOS.slice(0, 5).map(([url,label]) =>
      `<button class="sm ${curAudio===url?'active':''}" onclick="setAudio(${url===null?'null':`'${url}'`})">${label}</button>`
    ).join("");
  }
  const hasVid = !!state.media.video;
  document.getElementById("btn-stop-vid").style.display = hasVid ? "inline-block" : "none";
  const heroVid = document.getElementById("hero-vid-banner");
  heroVid.classList.toggle("on", hasVid);
  if (hasVid) {
    const shortV = state.media.video.length > 48 ? state.media.video.slice(0, 45) + "…" : state.media.video;
    document.getElementById("hero-vid-label").textContent = "🎬 In-Glass Video Active: " + shortV;
  }
  document.getElementById("presets").innerHTML = PRESETS.map((x,i) =>
    `<button onclick="applyPreset(${i})"><strong>${x.name}</strong><small>${x.sub}</small></button>`
  ).join("");
  document.getElementById("places").innerHTML = PLACES.map(([id,label]) =>
    `<button class="${state.place===id?'active':''}" onclick="setField('place',${id===null?'null':`'${id}'`})">${label}</button>`
  ).join("");
  document.getElementById("weathers").innerHTML = WEATHERS.map(([id,label]) =>
    `<button class="${state.weather===id?'active':''}" onclick="setField('weather',${id===null?'null':`'${id}'`})">${label}</button>`
  ).join("");
  const lk = state.look || {};
  const curFilter = lk.filter || "natural";
  document.getElementById("filters").innerHTML = FILTERS.map(([id,label]) =>
    `<button class="${curFilter===id?'active':''}" onclick="setFilter('${id}')">${label}</button>`
  ).join("");
  const curFlyby = state.flyby || "auto";
  document.getElementById("flybys").innerHTML = FLYBYS.map(([id,label]) =>
    `<button class="sm ${curFlyby===id?'active':''}" onclick="setFlyby('${id}')">${label}</button>`
  ).join("");
  const setL = (id, val, fmtFn) => {
    document.getElementById("lk-" + id).value = val;
    document.getElementById("lk-" + id + "-v").textContent = fmtFn(val);
  };
  setL("exp", lk.exposure ?? 1.0, v => v.toFixed(2) + "×");
  setL("con", lk.contrast ?? 1.0, v => v.toFixed(2) + "×");
  setL("sat", lk.saturation ?? 1.0, v => v.toFixed(2) + "×");
  setL("warm", lk.warmth ?? 0.0, v => (v > 0.005 ? "+" : "") + v.toFixed(2));
  setL("clar", lk.clarity ?? 1.0, v => v.toFixed(2) + "×");
  setL("vig", lk.vignette ?? 1.0, v => Math.round(v * 100) + "%");
  setL("floor", lk.cloudFloor ?? 3300, v => (v / 1000).toFixed(1) + " km");
  setL("cden", lk.cloudDensity ?? 1.0, v => Math.round(v * 100) + "%");
  const uc = lk.underClouds || "auto";
  document.getElementById("uc-auto").className = "sm" + (uc === "auto" ? " active" : "");
  document.getElementById("uc-on").className = "sm" + (uc === "on" ? " active" : "");
  document.getElementById("uc-off").className = "sm" + (uc === "off" ? " active" : "");
  const arm = state.autoRandomMin;
  document.getElementById("ar-off").className = "sm" + (arm !== null && arm <= 0.1 ? " active" : "");
  document.getElementById("ar-auto").className = "sm" + (arm === null || Math.abs(arm - 22.5) < 0.3 ? " active" : "");
  document.getElementById("ar-15").className = "sm" + (arm === 15 ? " active" : "");
  document.getElementById("ar-30").className = "sm" + (arm === 30 ? " active" : "");
  document.getElementById("ar-5").className = "sm" + (arm === 5 ? " active" : "");
  document.getElementById("clk-live").className = state.clock === null ? "active" : "";
  document.getElementById("clock-val").textContent = fmtClock(state.clock);
  if (state.clock !== null) document.getElementById("clock").value = state.clock;
  const agl = estAgl();
  const altTxt = state.alt === null ? `Auto (~${(agl/1000).toFixed(1)} km)` : `${(state.alt/1000).toFixed(2)} km`;
  document.getElementById("alt-auto").className = state.alt === null ? "active" : "";
  document.getElementById("alt-val").textContent = state.alt === null ? "Auto" : (state.alt/1000).toFixed(2) + " km";
  if (state.alt !== null) document.getElementById("alt-range").value = state.alt;
  document.getElementById("dir-auto").className = state.dir === null ? "active" : "";
  document.getElementById("dir-right").className = state.dir === "right" ? "active" : "";
  document.getElementById("dir-left").className = state.dir === "left" ? "active" : "";
  const spd = state.speed ?? 1.00;
  const effSpd = spd * altSpeedFactor(agl);
  document.getElementById("speed-range").value = spd;
  document.getElementById("speed-val").textContent = spd.toFixed(2) + "×";
  document.getElementById("sp-065").className = "sm" + (Math.abs(spd - 0.65) < 0.04 ? " active" : "");
  document.getElementById("sp-115").className = "sm" + (Math.abs(spd - 1.00) < 0.04 ? " active" : "");
  document.getElementById("sp-165").className = "sm" + (Math.abs(spd - 1.45) < 0.04 ? " active" : "");
  document.getElementById("sp-230").className = "sm" + (Math.abs(spd - 2.00) < 0.04 ? " active" : "");
  document.getElementById("alt-spd-note").textContent = `Effective: ${effSpd.toFixed(2)}× at ${(agl/1000).toFixed(1)} km`;
  const wingOn = state.wing !== false;
  const rideOn = state.ride !== false;
  const btnW = document.getElementById("btn-wing");
  btnW.textContent = "✈ 737 Wing: " + (wingOn ? "ON" : "OFF");
  btnW.className = wingOn ? "active" : "";
  const btnR = document.getElementById("btn-ride");
  btnR.textContent = "〰 Banking & Turbulence: " + (rideOn ? "ON" : "OFF");
  btnR.className = rideOn ? "active" : "";
  const sc = state.scale ?? 1.20;
  document.getElementById("sc-1").className = "sm" + (Math.abs(sc - 1.0) < 0.08 ? " active" : "");
  document.getElementById("sc-15").className = "sm" + (Math.abs(sc - 1.2) < 0.14 ? " active" : "");
  document.getElementById("sc-2").className = "sm" + (sc >= 1.4 ? " active" : "");
  const yv = state.yawDeg ?? 20;
  const sv = state.seatSpread ?? 1.0;
  document.getElementById("yaw-deg").value = yv;
  document.getElementById("yaw-v").textContent = Math.round(yv) + "°";
  document.getElementById("seat-sp").value = sv;
  document.getElementById("seat-v").textContent = sv.toFixed(2) + "×";
  const vol = state.gains.volume ?? 0.65;
  const amb = state.gains.ambience ?? 0.25;
  document.getElementById("volume").value = vol;
  document.getElementById("volume-v").textContent = Math.round(vol * 100) + "%";
  document.getElementById("ambience").value = amb;
  document.getElementById("ambience-v").textContent = Math.round(amb * 100) + "%";
  const setG = (id, val, def, suffix) => {
    const v = val ?? def;
    document.getElementById("g-" + id).value = v;
    document.getElementById("g-" + id + "-v").textContent = v.toFixed(2) + suffix;
  };
  setG("street", state.gains.street, 1.0, "×");
  setG("building", state.gains.building, 1.0, "×");
  setG("far", state.gains.far, 1.0, "×");
  setG("haze", state.gains.haze, 0.12, "");
  setG("glow", state.gains.glow, 0.35, "");

  const isBlind = state.mode === "blind";
  document.getElementById("blind-up").className = "sm" + (!isBlind && state.mode !== "standby" ? " active" : "");
  document.getElementById("blind-down").className = "sm" + (isBlind ? " active" : "");
  document.getElementById("mode-fly").className = state.mode === null ? "active" : "";
  document.getElementById("mode-proj").className = state.mode === "projection" ? "active" : "";
  document.getElementById("mode-standby").className = state.mode === "standby" ? "active" : "";

  const placeLabel = (PLACES.find(p => p[0] === state.place) || [null, "Auto Rotate"])[1];
  const weatherLabel = (WEATHERS.find(w => w[0] === state.weather) || [null, "Live"])[1];
  document.getElementById("t-place").textContent = placeLabel;
  document.getElementById("t-weather").textContent = weatherLabel;
  document.getElementById("t-clock").textContent = fmtClock(state.clock);
  document.getElementById("t-alt").textContent = altTxt;
  document.getElementById("t-speed").textContent = `${effSpd.toFixed(2)}× (${spd.toFixed(2)}×)`;
  document.getElementById("t-blind").textContent = isBlind ? "⬇ Closed" : (state.mode === "standby" ? "🌙 Standby" : (state.mode === "projection" ? "📽 Projection" : "⬆ Open"));

  renderSchedUI();

  const aItems = mediaLib.filter(m => m.kind === "audio");
  const vItems = mediaLib.filter(m => m.kind === "video");
  document.getElementById("audio-lib").innerHTML = aItems.map(m =>
    `<div class="lib-item"><span>🎵 ${m.name} (${(m.size/1048576).toFixed(1)} MB)</span><div><button class="${curAudio===m.name?'active':''}" onclick="setAudio('${m.name}')">Play</button> <button onclick="delMedia('${m.name}')">✕</button></div></div>`
  ).join("");
  document.getElementById("video-lib").innerHTML = vItems.map(m =>
    `<div class="lib-item"><span>🎬 ${m.name} (${(m.size/1048576).toFixed(1)} MB)</span><div><button class="${state.media.video===m.name?'active':''}" onclick="playVideoRef('${m.name}')">Play In-Glass</button> <button onclick="delMedia('${m.name}')">✕</button></div></div>`
  ).join("");
}

function authHeaders(extra) {
  return Object.assign({ "X-Aero-Pin": authPin }, extra || {});
}

async function push(note) {
  if (!hydrated) await poll();
  markEdit();
  renderUI();
  const r = await fetch("/api/wall", { method:"POST", headers: authHeaders({"Content-Type":"application/json"}), body: JSON.stringify(state) });
  if (r.status === 401) {
    showPinModal("Enter PIN to apply changes");
    return;
  }
  if (r.ok) {
    const w = await r.json();
    syncedVer = w.version;
    document.getElementById("ver").textContent = "Wall v" + w.version + (state.media && state.media.video ? " · 🎬 Video" : " · ✈ Live");
    toast(note || "Applied live to Aero Window");
  } else {
    const errTxt = await r.text().catch(() => "");
    toast("⚠️ Could not push setting" + (errTxt ? ": " + errTxt.slice(0, 48) : ""));
  }
}

function setBlind(down) {
  if (down) {
    if (state.mode === "projection" || state.mode === null) lastSurfaceMode = state.mode;
    state.mode = "blind";
    push("⬇ Lowering window blind…");
  } else {
    state.mode = lastSurfaceMode;
    push("⬆ Raising window blind…");
  }
}
function setDisplaySurface(surf) {
  lastSurfaceMode = surf;
  state.mode = surf;
  push(surf === "projection" ? "📽 Projection Surface active" : "✈ Cabin Window bezel active");
}
function blindDownNewPlace() {
  flyNextCity();
}
const randOpts = Object.assign({ time: true, weather: true, alt: true, filter: true }, (() => {
  try { return JSON.parse(localStorage.getItem("aero_rand_opts") || "{}"); } catch { return {}; }
})());
function syncRandOptUI() {
  [["time","ro-time","Time of Day"],["weather","ro-weather","Weather"],["alt","ro-alt","Alt & Cloud Sea"],["filter","ro-filter","Optical Filter"]].forEach(([k,id,lbl]) => {
    const el = document.getElementById(id);
    if (!el) return;
    el.classList.toggle("active", !!randOpts[k]);
    el.textContent = (randOpts[k] ? "✓ " : "+ ") + lbl;
  });
}
function toggleRandOpt(k) {
  randOpts[k] = !randOpts[k];
  try { localStorage.setItem("aero_rand_opts", JSON.stringify(randOpts)); } catch {}
  syncRandOptUI();
}
function flyNextCity() {
  state.media.video = null;
  if (state.mode === "blind" || state.mode === "standby") state.mode = lastSurfaceMode;
  let next;
  if (preparedNext && preparedNext.place && preparedNext.place !== state.place) {
    next = preparedNext.place;
  } else {
    const others = CITY_ROTATION.filter(c => c !== state.place);
    next = others[Math.floor(Math.random() * others.length)] || "dubai";
  }
  state.place = next;
  state.weather = null;
  state.alt = null;
  const label = (PLACES.find(p => p[0] === next) || [next, next])[1];
  const tag = (preparedNext && preparedNext.ready && preparedNext.place === next) ? " (⚡ Instant Ready)" : "";
  push("⬇ Blind down → Departing for " + label + tag);
}
function setFlyby(mode) {
  state.flyby = mode;
  if (mode !== "off") state.flybySeq = (state.flybySeq || 0) + 1;
  const label = (FLYBYS.find(x => x[0] === mode) || [mode, mode])[1];
  push("✈️ 3D Sky Traffic: " + label);
}
function triggerFlyby() {
  if (!state.flyby || state.flyby === "off") state.flyby = "auto";
  state.flybySeq = (state.flybySeq || 0) + 1;
  push("✨ Triggered 3D Sky Fly-By!");
}
function randomiseExperience() {
  state.media.video = null;
  if (state.mode === "blind" || state.mode === "standby") state.mode = lastSurfaceMode;
  let place;
  if (!randOpts.weather && preparedNext && preparedNext.place && preparedNext.place !== state.place) {
    place = preparedNext.place;
  } else {
    const others = CITY_ROTATION.filter(c => c !== state.place);
    place = others[Math.floor(Math.random() * others.length)] || "dubai";
  }
  state.place = place;
  if (randOpts.weather) {
    const wList = ["fair", "scattered", "clear", "towering", "cirrus", "hazy", "overcast", "storm"];
    state.weather = wList[Math.floor(Math.random() * wList.length)];
  }
  if (randOpts.time) {
    const buckets = [[6.1, 7.2], [8.8, 11.4], [13.5, 16.3], [16.9, 18.1], [18.6, 19.6], [21.2, 23.5]];
    const b = buckets[Math.floor(Math.random() * buckets.length)];
    state.clock = Math.round((b[0] + Math.random() * (b[1] - b[0])) * 20) / 20;
  }
  if (randOpts.alt) {
    const high = Math.random() < 0.52 || place === "himalayas";
    state.alt = place === "himalayas"
      ? 5200 + Math.round(Math.random() * 24) * 100
      : (high ? 4300 + Math.round(Math.random() * 32) * 100 : 2100 + Math.round(Math.random() * 10) * 100);
    state.look = Object.assign({}, state.look, { underClouds: "auto" });
  }
  if (randOpts.filter) {
    const fList = ["natural", "polarized", "cinema", "vivid", "film", "cool"];
    const filter = fList[Math.floor(Math.random() * fList.length)];
    state.look = Object.assign({}, state.look, { filter });
  }
  const pLabel = (PLACES.find(p => p[0] === place) || [place, place])[1];
  const parts = [pLabel];
  if (state.weather) parts.push(state.weather);
  if (state.clock !== null && state.clock !== undefined) parts.push(fmtClock(state.clock));
  if (state.alt) parts.push((state.alt/1000).toFixed(1) + " km");
  push("🎲 " + parts.join(" · "));
}
function setAutoRandom(mins) {
  state.autoRandomMin = mins;
  const msg = mins <= 0 ? "Holding current space (Auto OFF)" : (Math.abs(mins - 22.5) < 0.3 ? "🔀 Auto new space every 15–30 min" : `🔀 Auto new space every ${mins} min`);
  push(msg);
}
function setFilter(f) {
  state.look = Object.assign({}, state.look, { filter: f });
  const label = (FILTERS.find(x => x[0] === f) || [f, f])[1];
  push("🎨 Filter: " + label);
}
function setUnderClouds(mode) {
  state.look = Object.assign({}, state.look, { underClouds: mode });
  push("☁️ Under-plane clouds: " + mode.toUpperCase());
}
function onLookSlide() {
  markEdit();
  state.look = Object.assign({}, state.look, {
    exposure: parseFloat(document.getElementById("lk-exp").value),
    contrast: parseFloat(document.getElementById("lk-con").value),
    saturation: parseFloat(document.getElementById("lk-sat").value),
    warmth: parseFloat(document.getElementById("lk-warm").value),
    clarity: parseFloat(document.getElementById("lk-clar").value),
    vignette: parseFloat(document.getElementById("lk-vig").value),
    cloudFloor: parseFloat(document.getElementById("lk-floor").value),
    cloudDensity: parseFloat(document.getElementById("lk-cden").value)
  });
  renderUI();
  clearTimeout(window._lkt);
  window._lkt = setTimeout(() => push("Updated look & clouds"), 110);
}
function resetLook() {
  state.look = { filter:"natural", exposure:1.0, contrast:1.0, saturation:1.0, warmth:0.0, clarity:1.0, vignette:1.0, underClouds:"auto", cloudFloor:3300, cloudDensity:1.0 };
  push("↺ Reset look & cloud settings");
}
function normalizeStreamRef(raw) {
  let u = (raw || "").trim();
  if (!u) return "";
  if (!/^https?:\/\//i.test(u) && /^[A-Za-z0-9.-]+\.[A-Za-z]{2,}\//.test(u)) {
    u = "https://" + u;
  }
  return u;
}
function setAudio(ref) { state.media.video = null; state.media.audio = ref ? [ref] : []; push(ref ? "🎵 Streaming audio" : "✈ Cabin synth active"); }
function playAudioUrl() { const u = normalizeStreamRef(document.getElementById("audio-url").value); if (u) setAudio(u); else toast("Paste an audio URL first"); }
function playVideoRef(ref) {
  if (state.mode === "blind" || state.mode === "standby") state.mode = lastSurfaceMode;
  state.media.video = ref;
  push("🎬 Streaming video in cabin glass…");
}
function playVideoUrl() { const u = normalizeStreamRef(document.getElementById("video-url").value); if (u) playVideoRef(u); else toast("Paste a video URL first"); }
function stopVideo() { state.media.video = null; push("Returning to 3D flight"); }
function applyPreset(i) { state.media.video = null; lastSurfaceMode = null; Object.assign(state, PRESETS[i].p); push("Flying " + PRESETS[i].name); }
function setField(k, v) {
  state.media.video = null;
  if (k === "place" && (state.mode === "blind" || state.mode === "standby")) state.mode = lastSurfaceMode;
  state[k] = v;
  push();
}
function setClock(v) { state.clock = v; push(v === null ? "Live solar time" : "Clock " + fmtClock(v)); }
function onClockSlide(v) { markEdit(); state.clock = parseFloat(v); document.getElementById("clock-val").textContent = fmtClock(state.clock); clearTimeout(window._ct); window._ct = setTimeout(() => push("Clock " + fmtClock(state.clock)), 120); }
function setAlt(v) { state.alt = v; push(v === null ? "Auto cruise altitude" : "Altitude " + Math.round(v) + " m"); }
function stepAlt(delta) {
  const base = estAgl();
  const next = Math.max(1100, Math.min(9800, Math.round((base + delta) / 50) * 50));
  setAlt(next);
}
function onAltSlide(v) {
  markEdit();
  state.alt = parseFloat(v);
  renderUI();
  clearTimeout(window._at);
  window._at = setTimeout(() => push("Altitude " + Math.round(state.alt) + " m"), 120);
}
function setMode(v) { state.mode = v; push(); }
function pushGains() {
  markEdit();
  const vol = parseFloat(document.getElementById("volume").value);
  const amb = parseFloat(document.getElementById("ambience").value);
  document.getElementById("volume-v").textContent = Math.round(vol*100) + "%";
  document.getElementById("ambience-v").textContent = Math.round(amb*100) + "%";
  state.gains.volume = vol;
  state.gains.ambience = state.media.audio.length ? amb : 1.0;
  clearTimeout(window._gt);
  window._gt = setTimeout(() => push("Volume " + Math.round(vol*100) + "%"), 120);
}
function setParallax(y, s) {
  state.yawDeg = y; state.seatSpread = s;
  push("3-Window framing " + y + "° · " + s.toFixed(2) + "×");
}
function onParallaxSlide() {
  markEdit();
  const y = parseFloat(document.getElementById("yaw-deg").value);
  const s = parseFloat(document.getElementById("seat-sp").value);
  state.yawDeg = y; state.seatSpread = s;
  document.getElementById("yaw-v").textContent = y + "°";
  document.getElementById("seat-v").textContent = s.toFixed(2) + "×";
  clearTimeout(window._pt); window._pt = setTimeout(() => push("Updated 3-window framing"), 120);
}
function setDir(d) { state.dir = d; push(d === null ? "Auto orbit direction" : (d === "right" ? "← Flying Left (Right Window)" : "Flying Right → (Left Window)")); }
function setSpeed(s) { state.speed = s; push("Base speed " + s.toFixed(2) + "×"); }
function onSpeedSlide(v) {
  markEdit();
  state.speed = parseFloat(v);
  renderUI();
  clearTimeout(window._st);
  window._st = setTimeout(() => push("Base speed " + state.speed.toFixed(2) + "×"), 120);
}
function toggleWing() { state.wing = state.wing === false ? true : false; push(state.wing ? "737 Wing ON" : "737 Wing OFF"); }
function toggleRide() { state.ride = state.ride === false ? true : false; push(state.ride ? "Banking & Turbulence ON" : "Calm Level Camera"); }
function setScale(sc) { state.scale = sc; push("Render scale " + sc.toFixed(1) + "×"); }
function onLightGain() {
  markEdit();
  state.gains.street = parseFloat(document.getElementById("g-street").value);
  state.gains.building = parseFloat(document.getElementById("g-building").value);
  state.gains.far = parseFloat(document.getElementById("g-far").value);
  state.gains.haze = parseFloat(document.getElementById("g-haze").value);
  state.gains.glow = parseFloat(document.getElementById("g-glow").value);
  renderUI();
  clearTimeout(window._lt);
  window._lt = setTimeout(() => push("Updated night city lighting"), 140);
}
function resetLightGains() {
  state.gains.street = null; state.gains.building = null; state.gains.far = null; state.gains.haze = null; state.gains.glow = null;
  push("Reset night lighting gains");
}

// Schedule & System APIs
async function saveSchedule(note) {
  renderSchedUI();
  const tz = -(new Date().getTimezoneOffset() / 60);
  const r = await fetch("/api/system/schedule", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify(Object.assign({}, sched, { tzOffsetHours: tz }))
  });
  if (r.status === 401) { showPinModal("Enter PIN to save schedule"); return; }
  if (r.ok) toast(note || "Saved daily operating schedule");
}
function toggleSchedule() { sched.enabled = !sched.enabled; saveSchedule(sched.enabled ? "⏰ Auto schedule enabled" : "Auto schedule disabled"); }
function setSchedMode(m) { sched.mode = m; saveSchedule("Night mode: " + m); }
function onSchedSlide() {
  sched.sleepHour = parseFloat(document.getElementById("sch-sleep").value);
  sched.wakeHour = parseFloat(document.getElementById("sch-wake").value);
  renderSchedUI();
  clearTimeout(window._sct);
  window._sct = setTimeout(() => saveSchedule("Updated sleep/wake hours"), 220);
}

async function loadSystem() {
  try {
    const r = await fetch("/api/system");
    const s = await r.json();
    const fwExtra = s.firmwareSizeMb ? ` (${s.firmwareSizeMb} MB)` : "";
    document.getElementById("sys-ver").textContent = (s.version || "—") + fwExtra;
    const v = s.vitals || {};
    const gpuEl = document.getElementById("sys-gpu");
    if (gpuEl) {
      gpuEl.textContent = v.gpuPct != null ? `Vulkan · ${v.gpuPct.toFixed(0)}% load` : (s.arch === "aarch64" ? "V3D Vulkan" : "Metal / Host GPU");
    }
    document.getElementById("sys-temp").textContent = v.tempC != null ? `${v.tempC.toFixed(1)} °C` : `${s.os}/${s.arch}`;
    document.getElementById("sys-fan").textContent = (v.fanRpm != null ? `${Math.round(v.fanRpm)} RPM` : "Passive/Host") + (v.powerW != null ? ` · ${v.powerW.toFixed(1)} W` : "");
    document.getElementById("sys-psu").textContent = v.undervoltNow ? "⚠️ Undervoltage (Check 5A PSU!)" : (v.throttledNow ? "⚠️ Thermal Cap" : "✅ Healthy 5V Rail");
    if (s.processRamMb != null) {
      const tot = s.totalRamGb ? ` / ${s.totalRamGb.toFixed(0)} GB` : "";
      document.getElementById("sys-ram").textContent = `${Math.round(s.processRamMb)} MB CPU${tot}`;
    } else {
      document.getElementById("sys-ram").textContent = "—";
    }
    document.getElementById("sys-disk").textContent = s.diskFreeGb != null ? `${s.diskFreeGb} GB free` : "—";
    const upMin = Math.floor((s.uptimeSec || 0) / 60);
    const wallDate = s.wallUnixSec ? new Date(s.wallUnixSec * 1000).toLocaleTimeString([], {hour:"2-digit",minute:"2-digit"}) : "—";
    document.getElementById("sys-clock").textContent = `${wallDate} · up ${upMin}m`;
    document.getElementById("btn-rollback").style.display = s.hasRollback ? "inline-block" : "none";
    document.getElementById("upd-status").textContent = "Status: " + (s.updateStatus || "Ready");
    if (s.appliance) {
      const inp = document.getElementById("ota-url");
      if (document.activeElement !== inp && s.appliance.updateUrl) inp.value = s.appliance.updateUrl;
      if (s.appliance.schedule) {
        sched.enabled = Boolean(s.appliance.schedule.enabled);
        sched.sleepHour = s.appliance.schedule.sleepHour ?? 22.5;
        sched.wakeHour = s.appliance.schedule.wakeHour ?? 6.5;
        sched.mode = s.appliance.schedule.mode || "blind";
        renderSchedUI();
      }
    }
    if (s.touch) {
      const td = document.getElementById("touch-dev");
      if (td) td.textContent = s.touch.device || "Ready";
      renderTouchRotateUI(s.touch.rotateDeg || 0, Boolean(s.touch.flipX), Boolean(s.touch.flipY));
      const cn = document.getElementById("touch-cal-note");
      if (cn) cn.textContent = s.touch.calNote || "";
    }
    if (s.meshCache) {
      const mc = s.meshCache.cachedCount || 0;
      const peers = (s.meshCache.peers || []).length;
      document.getElementById("sys-disk").textContent = (s.diskFreeGb != null ? `${s.diskFreeGb} GB free` : "—") + ` · ${mc}/9 prebaked` + (peers ? ` (${peers} mesh)` : "");
    }
    if (s.wifi) {
      renderWifiStatus(s.wifi);
    }
    if (s.usb && s.usb.mounted) {
      const parts = [];
      if (s.usb.hasFirmware) parts.push("Firmware " + (s.usb.firmwareVersion || "aero-rs"));
      if (s.usb.mediaCount) parts.push(s.usb.mediaCount + " media files");
      if (s.usb.hasConfig) parts.push("wall-config.json");
      document.getElementById("usb-summary").textContent = `✅ USB Mounted (${s.usb.path}): ${parts.join(" + ") || "empty"}`;
    } else {
      document.getElementById("usb-summary").textContent = "No USB pendrive inserted (mounts automatically at /media/aero)";
    }
  } catch {}
}

function renderWifiStatus(w) {
  const badge = document.getElementById("wifi-badge");
  const note = document.getElementById("wifi-note");
  const btnAp = document.getElementById("btn-wifi-ap");
  if (!badge) return;
  if (w.mode === "hotspot") {
    badge.textContent = `📡 Own Network: ${w.hotspotSsid} (${w.hotspotIp})`;
    badge.style.color = "#34d399";
    btnAp.classList.add("active");
    note.innerHTML = `Hosting <code>${w.hotspotSsid}</code> (password <code>${w.hotspotPass}</code>) at <code>http://${w.hotspotIp}:3000</code> · Left &amp; Right Pis auto-mesh onto this network.`;
  } else if (w.mode === "lan") {
    badge.textContent = `✅ Connected: ${w.ssid || "LAN"} (${w.ip})`;
    badge.style.color = "#34d399";
    btnAp.classList.remove("active");
    note.innerHTML = `Active on <code>${w.ssid || "LAN"}</code> (<code>http://${w.ip}:3000</code>). If this WiFi disappears on reboot, Center automatically starts <code>${w.hotspotSsid}</code> after 25 s.`;
  } else if (w.mode === "host") {
    badge.textContent = `💻 Host LAN (${w.ip})`;
    btnAp.classList.remove("active");
    note.innerHTML = `Running on macOS preview host (<code>http://${w.ip}:3000</code>). On Raspberry Pi 5, WiFi Assist drives <code>nmcli</code> directly with zero extra daemons.`;
  } else {
    badge.textContent = `⏳ Offline (Hotspot Assist armed)`;
    btnAp.classList.remove("active");
    note.textContent = "Waiting for saved WiFi — automatically activates Aero-Window (10.42.0.1) hotspot after 25 s.";
  }
}

async function scanWifi() {
  const listEl = document.getElementById("wifi-list");
  const btn = document.getElementById("btn-wifi-scan");
  btn.textContent = "⏳ Scanning…";
  try {
    const r = await fetch("/api/wifi/scan");
    const d = await r.json();
    if (!d.nmcli) {
      listEl.innerHTML = `<span style="font-size:12px;color:var(--sub)">WiFi radio scan runs on Raspberry Pi 5 (<code>nmcli</code>). Enter any SSID below to test handover.</span>`;
    } else if (!d.networks || !d.networks.length) {
      listEl.innerHTML = `<span style="font-size:12px;color:var(--sub)">No nearby 2.4/5 GHz networks found — try scanning again.</span>`;
    } else {
      listEl.innerHTML = d.networks.slice(0, 12).map(n => {
        const lock = n.security ? "🔒" : "🔓";
        const cur = n.inUse ? " · Connected" : "";
        const safe = n.ssid.replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/"/g,"&quot;");
        const jsSsid = JSON.stringify(n.ssid).replace(/"/g, "&quot;");
        return `<button class="sm ${n.inUse?'active':''}" onclick="pickWifi(${jsSsid})">${lock} ${safe} <span style="opacity:.7">(${n.signal}%${cur})</span></button>`;
      }).join("");
    }
  } catch {
    toast("⚠️ WiFi scan failed");
  }
  btn.textContent = "🔍 Scan Nearby WiFi";
}

function pickWifi(ssid) {
  document.getElementById("wifi-ssid").value = ssid;
  document.getElementById("wifi-psk").focus();
}

async function connectVenueWifi() {
  const ssid = document.getElementById("wifi-ssid").value.trim();
  const psk = document.getElementById("wifi-psk").value;
  if (!ssid) { toast("Select or type a WiFi network name first"); return; }
  const r = await fetch("/api/wifi/connect", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ ssid, psk })
  });
  if (r.status === 401) { showPinModal("Enter PIN to switch WiFi"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    document.getElementById("wifi-psk").value = "";
    document.getElementById("wifi-note").textContent = d.note || ("Switching to " + ssid + "…");
    toast(d.preview ? "ℹ️ Preview verified" : ("📡 Switching wall to " + ssid + "…"));
    setTimeout(loadSystem, 4500);
  } else {
    toast("⚠️ " + (d.error || "Could not switch WiFi"));
  }
}

async function startOwnHotspot() {
  const r = await fetch("/api/wifi/hotspot", { method: "POST", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN to start cabin network"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    document.getElementById("wifi-note").textContent = d.note || "Starting Aero-Window (10.42.0.1)…";
    toast(d.preview ? "ℹ️ Preview verified" : "📡 Hosting Aero-Window (10.42.0.1)…");
    setTimeout(loadSystem, 3500);
  } else {
    toast("⚠️ " + (d.error || "Hotspot error"));
  }
}

async function syncPhoneClock() {
  const nowSec = Date.now() / 1000;
  const tz = -(new Date().getTimezoneOffset() / 60);
  const r = await fetch("/api/system/clock-sync", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ unixSec: nowSec, tzOffsetHours: tz })
  });
  if (r.status === 401) { showPinModal("Enter PIN to sync clock"); return; }
  if (r.ok) { toast("🕒 Wall clock synced from phone"); loadSystem(); }
}

async function maybeAutoSyncUnsyncedClock() {
  if (autoClockChecked || !authPin) return;
  autoClockChecked = true;
  try {
    const r = await fetch("/api/status");
    const d = await r.json();
    // If an air-gapped Pi without RTC battery drifted by > 10 minutes from the phone's real clock, heal it automatically!
    if (d.wallUnixSec && Math.abs(Date.now() / 1000 - d.wallUnixSec) > 600) {
      await syncPhoneClock();
    }
  } catch {}
}

async function triggerOta() {
  const u = document.getElementById("ota-url").value.trim();
  const r = await fetch("/api/system/ota", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ updateUrl: u })
  });
  if (r.status === 401) { showPinModal("Enter PIN to run OTA update"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    toast("☁️ Remote OTA update started…");
    setTimeout(loadSystem, 1200);
  } else {
    toast("⚠️ " + (d.error || "OTA failed"));
  }
}

async function uploadFirmware(input) {
  const f = input.files[0];
  if (!f) return;
  document.getElementById("upd-status").textContent = `Uploading & verifying ${f.name} (${(f.size/1048576).toFixed(1)} MB)…`;
  const r = await fetch("/api/system/upload-firmware", { method: "POST", headers: authHeaders(), body: f });
  input.value = "";
  if (r.status === 401) { showPinModal("Enter PIN to install firmware"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    toast("✅ Verified Pi 5 binary (" + d.version + ")");
    loadSystem();
  } else {
    document.getElementById("upd-status").textContent = "Rejected: " + (d.error || "invalid binary");
    toast("⚠️ " + (d.error || "Invalid firmware"));
  }
}

async function rollbackFirmware() {
  if (!confirm("Roll back to previous aero-rs.prev firmware and restart?")) return;
  const r = await fetch("/api/system/rollback", { method: "POST", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN to roll back"); return; }
  if (r.ok) { toast("⏪ Rolling back firmware…"); setTimeout(loadSystem, 1500); }
}

async function applyUsbUpdate() {
  const r = await fetch("/api/system/usb-apply", { method: "POST", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN to import USB"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    toast(`🔌 USB applied (${d.importedMedia || 0} media)`);
    loadMedia();
    loadSystem();
    poll();
  } else {
    toast("⚠️ " + (d.error || "No USB pendrive detected"));
  }
}

async function changePin() {
  const np = document.getElementById("new-pin").value.trim();
  if (!/^\d{4}$/.test(np)) { toast("⚠️ Enter a 4-digit numeric PIN"); return; }
  const r = await fetch("/api/system/pin", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ newPin: np })
  });
  if (r.status === 401) { showPinModal("Enter current PIN"); return; }
  if (r.ok) {
    authPin = np;
    localStorage.setItem("aero_pin", np);
    document.getElementById("new-pin").value = "";
    toast("🔑 Settings PIN updated");
  }
}

function downloadBackup() {
  window.location.href = "/api/system/backup?pin=" + encodeURIComponent(authPin);
}

async function restoreBackup(input) {
  const f = input.files[0];
  if (!f) return;
  const txt = await f.text();
  input.value = "";
  const r = await fetch("/api/system/restore", { method: "POST", headers: authHeaders({"Content-Type":"application/json"}), body: txt });
  if (r.status === 401) { showPinModal("Enter PIN to restore backup"); return; }
  if (r.ok) {
    const w = await r.json();
    hydrateFromWall(w);
    loadSystem();
    toast("✅ Restored configuration backup");
  } else {
    toast("⚠️ Invalid backup JSON");
  }
}

async function serviceAction(action) {
  if (action === "reboot" && !confirm("Safely reboot the Aero Window Pi?")) return;
  const r = await fetch("/api/system/service", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ action })
  });
  if (r.status === 401) { showPinModal("Enter PIN"); return; }
  if (r.ok) {
    const d = await r.json().catch(() => ({}));
    toast(d.note || (action === "reboot" ? "⚡ Rebooting wall…" : "↻ Restarting renderer…"));
  }
}

async function resetAll() {
  markEdit();
  const r = await fetch("/api/wall/reset", { method:"POST", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN to reset"); return; }
  if (r.ok) {
    const w = await r.json();
    hydrateFromWall(w);
    document.getElementById("ver").textContent = "Wall v" + w.version + " · Auto";
    toast("Reset all settings to Factory Live Auto");
  }
}

async function uploadFile(input, kind) {
  const f = input.files[0];
  if (!f) return;
  const st = document.getElementById(kind === "video" ? "up-video-st" : "up-audio-st");
  st.textContent = "Uploading " + f.name + "…";
  const r = await fetch("/api/media?name=" + encodeURIComponent(f.name), { method:"POST", headers: authHeaders(), body: f });
  input.value = "";
  if (r.status === 401) { st.textContent = "Locked — enter PIN"; showPinModal("Enter PIN to upload"); return; }
  if (r.ok) {
    const d = await r.json();
    st.textContent = "Uploaded " + d.name;
    await loadMedia();
    if (kind === "video") playVideoRef(d.name); else setAudio(d.name);
  } else {
    st.textContent = "Upload failed (max 150 MB)";
  }
}

async function delMedia(name) {
  const r = await fetch("/api/media?name=" + encodeURIComponent(name), { method:"DELETE", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN to delete"); return; }
  if (state.media.video === name) state.media.video = null;
  state.media.audio = state.media.audio.filter(x => x !== name);
  await loadMedia();
}

async function loadMedia() {
  try {
    const r = await fetch("/api/media");
    mediaLib = await r.json();
    renderUI();
  } catch {}
}

let curScreenPos = "center";
function renderScreenPosUI(pos, panes) {
  if (pos) curScreenPos = pos;
  ["left","center","right"].forEach(k => {
    const el = document.getElementById("pos-" + k);
    if (el) el.classList.toggle("active", curScreenPos === k);
  });
  const soloBtn = document.getElementById("pos-solo");
  if (soloBtn) soloBtn.classList.toggle("active", curScreenPos === "solo");
  const names = { left:"◀ Left", center:"● Center", right:"Right ▶", solo:"▢ Solo" };
  const hdr = document.getElementById("hdr-pos");
  if (hdr) hdr.textContent = "🪟 " + (names[curScreenPos] || curScreenPos);
  const note = document.getElementById("pos-note");
  if (note) note.textContent = "This Display: " + (names[curScreenPos] || curScreenPos);

  if (Array.isArray(panes)) {
    const byRole = {};
    panes.forEach(p => { if (p.role) byRole[p.role] = p; });
    if (!byRole[curScreenPos] && panes[0]) byRole[curScreenPos] = panes[0];
    [["left","slot-left-st","Auto-Find Central"],["center","slot-center-st","Central Server"],["right","slot-right-st","Auto-Find Central"]].forEach(([r,id,defTxt]) => {
      const el = document.getElementById(id);
      if (!el) return;
      const p = byRole[r];
      if (p && p.ageSec < 75) {
        el.innerHTML = `<span class="win-dot ok"></span>${p.fps.toFixed(1)} fps · ${p.ip}`;
      } else if (curScreenPos === r) {
        el.innerHTML = `<span class="win-dot ok"></span>This Display`;
      } else {
        el.innerHTML = `<span class="win-dot"></span>${defTxt}`;
      }
    });
  }
}

let curTouchFlipX = false, curTouchFlipY = false, curTouchRot = 0;
function renderTouchRotateUI(deg, fx, fy) {
  curTouchRot = deg || 0;
  if (typeof fx === "boolean") curTouchFlipX = fx;
  if (typeof fy === "boolean") curTouchFlipY = fy;
  [0,90,180,270].forEach(d => {
    const el = document.getElementById("tr-" + d);
    if (el) el.classList.toggle("active", d === curTouchRot);
  });
  const bx = document.getElementById("tf-x"), by = document.getElementById("tf-y");
  if (bx) bx.classList.toggle("active", curTouchFlipX);
  if (by) by.classList.toggle("active", curTouchFlipY);
}

async function setTouchRotate(rotateDeg) {
  const r = await fetch("/api/system/touch-rotate", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ rotateDeg, flipX: curTouchFlipX, flipY: curTouchFlipY })
  });
  if (r.status === 401) { showPinModal("Enter PIN to set touch orientation"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    renderTouchRotateUI(d.rotateDeg ?? rotateDeg, d.flipX, d.flipY);
    toast(`👆 Touch orientation: ${d.rotateDeg ?? rotateDeg}°`);
  }
}

async function toggleTouchFlip(axis) {
  const nextX = axis === "x" ? !curTouchFlipX : curTouchFlipX;
  const nextY = axis === "y" ? !curTouchFlipY : curTouchFlipY;
  const r = await fetch("/api/system/touch-rotate", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ rotateDeg: curTouchRot, flipX: nextX, flipY: nextY })
  });
  if (r.status === 401) { showPinModal("Enter PIN to flip touch axis"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    renderTouchRotateUI(d.rotateDeg ?? curTouchRot, d.flipX, d.flipY);
    toast(`👆 Touch flip: X=${d.flipX?"ON":"OFF"} Y=${d.flipY?"ON":"OFF"}`);
  }
}

async function armTouchAutoCal() {
  const r = await fetch("/api/system/touch-rotate", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ autoCalibrate: true })
  });
  if (r.status === 401) { showPinModal("Enter PIN to calibrate touch"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    const cn = document.getElementById("touch-cal-note");
    if (cn) cn.textContent = d.note || "Swipe straight DOWN on the glass now…";
    toast("🎯 Now swipe straight DOWN (top → bottom) on the glass!");
    setTimeout(loadSystem, 4000);
    setTimeout(loadSystem, 8000);
  }
}

async function setScreenPosition(position) {
  const r = await fetch("/api/system/screen-position", {
    method: "POST",
    headers: authHeaders({"Content-Type":"application/json"}),
    body: JSON.stringify({ position })
  });
  if (r.status === 401) { showPinModal("Enter PIN to set screen position"); return; }
  const d = await r.json().catch(() => ({}));
  if (r.ok) {
    renderScreenPosUI(d.position || position);
    toast("🪟 " + (d.note || ("Screen position: " + position)));
    setTimeout(poll, 800);
  } else {
    toast("⚠️ " + (d.error || "Could not set screen position"));
  }
}

async function poll() {
  try {
    const r = await fetch("/api/status");
    const d = await r.json();
    if (typeof d.pinRequired === "boolean") {
      pinRequired = d.pinRequired;
    }
    if (d.screenPosition) {
      renderScreenPosUI(d.screenPosition, d.panes || []);
    }
    if (d.wall) {
      if (!hydrated || (d.wall.version !== syncedVer && Date.now() - lastEditMs > 1500)) {
        hydrateFromWall(d.wall);
      }
      const leadFps = (d.panes && d.panes[0] && d.panes[0].fps) ? ` · ${d.panes[0].fps.toFixed(1)} fps` : "";
      document.getElementById("ver").textContent = "Wall v" + d.wall.version + leadFps + (d.wall.media && d.wall.media.video ? " · 🎬 Video" : " · ✈ Live");
    }
    if (d.preparedNext && d.preparedNext.place) {
      preparedNext = d.preparedNext;
      const pName = (PLACES.find(p => p[0] === d.preparedNext.place) || [null, d.preparedNext.place])[1];
      document.getElementById("prep-note").textContent = d.preparedNext.ready
        ? `⚡ Next Ready: ${pName}`
        : `⏳ Preparing: ${pName}…`;
    } else {
      preparedNext = null;
      document.getElementById("prep-note").textContent = "15–30m Auto Space";
    }
    if (d.lanUrl) {
      document.getElementById("conn-urls").innerHTML =
        `LAN URL: <code>${d.lanUrl}</code>` + (d.mdnsUrl ? ` · mDNS: <code>${d.mdnsUrl}</code>` : "")
        + ` · Fleet Firmware URL: <code>${d.lanUrl}/api/firmware/manifest.json</code>`;
    }
    if (d.panes && d.panes.length) {
      document.getElementById("panes").innerHTML = d.panes.map(p => {
        const roleTag = p.role ? `[${p.role.toUpperCase()}] ` : "";
        const hostTag = p.host ? ` (${p.host})` : "";
        return `<div class="pane"><strong>${roleTag}${p.ip}${hostTag}</strong> · ${p.fps.toFixed(1)} fps · ${p.ageSec}s ago${p.error ? ' · ⚠️ '+p.error : ''}</div>`;
      }).join("");
    }
  } catch {}
}

(async () => {
  syncRandOptUI();
  renderUI();
  await poll();
  await checkInitialAuth();
  loadMedia();
  loadSystem();
  setInterval(poll, 2000);
  setInterval(() => {
    if (document.getElementById("tab-sys").classList.contains("active")) loadSystem();
  }, 4000);
})();
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_date_and_media_sanitizer_work() {
        let s = format_http_date(1_709_210_096);
        assert_eq!(s, "Thu, 29 Feb 2024 12:34:56 GMT");
        assert_eq!(sanitize_media_name("My Song (Live)!.mp3"), Some("My_Song_Live.mp3".into()));
        assert_eq!(sanitize_media_name("../../etc/passwd"), Some("passwd".into()));
        let stamped = stamp_push(
            r#"{"place":"dubai","media":{"audio":["https://ice1.somafm.com/dronezone-128-mp3"],"video":null}}"#,
            7,
            1_790_000_050.0,
        )
        .unwrap();
        let parsed = crate::wall::parse(&stamped).unwrap();
        assert_eq!(parsed.audio, vec!["https://ice1.somafm.com/dronezone-128-mp3"]);
        assert_eq!(parse_byte_range("GET /media/a.mp4 HTTP/1.1\r\nRange: bytes=100-199\r\n", 1000), Some((100, 199)));
        assert_eq!(parse_byte_range("GET /media/a.mp4 HTTP/1.1\r\nRange: bytes=900-\r\n", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("GET /media/a.mp4 HTTP/1.1\r\nRange: bytes=-250\r\n", 1000), Some((750, 999)));
        let base = stamp_push(r#"{"place":"dubai","weather":"fair","clock":17.5}"#, 1, 100.0).unwrap();
        let live_edit = stamp_push(
            r#"{"place":"dubai","weather":"fair","clock":22.0,"alt":2400,"speed":1.8,"dir":"right","wing":false,"ride":false,"mode":"projection","gains":{"street":1.4,"glow":0.6}}"#,
            2,
            100.0,
        )
        .unwrap();
        let city_edit = stamp_push(r#"{"place":"mumbai","weather":"fair","clock":22.0}"#, 3, 100.0).unwrap();
        let scale_edit = stamp_push(r#"{"place":"dubai","weather":"fair","scale":1.5}"#, 4, 100.0).unwrap();
        assert!(!requires_scene_reload(&base, &live_edit));
        assert!(requires_scene_reload(&base, &city_edit));
        assert!(!requires_scene_reload(&base, &scale_edit));
        assert!(check_pin("POST /api/wall HTTP/1.1\r\nX-Aero-Pin: 1234\r\n", Some("1234")));
        assert!(!check_pin("POST /api/wall HTTP/1.1\r\nX-Aero-Pin: 0000\r\n", Some("1234")));
        assert!(!check_pin("POST /api/wall HTTP/1.1\r\n", Some("1234")));
        assert!(check_pin("POST /api/wall HTTP/1.1\r\n", None));
    }

    #[test]
    fn sha256_elf_verifier_and_sleep_schedule_work() {
        // FIPS 180-4 NIST test vectors
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        // ELF64 little-endian aarch64 (`e_machine = 0x00B7`) check
        let mut fake_elf = vec![0u8; 600 * 1024];
        fake_elf[0..4].copy_from_slice(b"\x7fELF");
        fake_elf[4] = 2; // 64-bit
        fake_elf[5] = 1; // little-endian
        fake_elf[18] = 0xB7; // EM_AARCH64
        fake_elf[19] = 0x00;
        assert!(verify_aarch64_elf(&fake_elf).is_ok());
        fake_elf[18] = 0x3E; // x86_64 -> must reject!
        assert!(verify_aarch64_elf(&fake_elf).is_err());
        assert!(verify_aarch64_elf(b"<html>404</html>").is_err());

        // Overnight sleep window (22:30 -> 06:30) and daytime window (13:00 -> 15:00)
        assert!(is_in_sleep_window(23.0, 22.5, 6.5));
        assert!(is_in_sleep_window(2.0, 22.5, 6.5));
        assert!(!is_in_sleep_window(12.0, 22.5, 6.5));
        assert!(is_in_sleep_window(14.0, 13.0, 15.0));
        assert!(!is_in_sleep_window(16.0, 13.0, 15.0));
    }
}
