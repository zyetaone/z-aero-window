//! Built-in zero-dependency HTTP Wall, Media Streamer & `/admin` Remote Server (`--serve <port>`).
//!
//! Runs on the `center` Raspberry Pi (or standalone Pi/Mac) so scanning the on-glass QR code with
//! any phone on the same WiFi opens `http://<lan-ip>:<port>/admin` to control:
//! - All 3 cabin panels (curated experiences, 9 cities, 8 weather regimes, solar clock, altitude)
//! - Remote Audio Output Player (internet radio streams, custom MP3/HLS/YouTube URLs, or phone file uploads)
//! - Remote Fullscreen Video Player (internet MP4/HLS/YouTube streams or phone video uploads)
//!
//! Routes:
//! - `GET /` or `GET /admin`: Touch-friendly mobile web remote.
//! - `GET /api/wall`: Versioned wall JSON polled by `left`, `center`, `right` (with RFC 7231 `Date:`).
//! - `POST /api/wall`: Validate & publish a new push (`version += 1`, `applyAt = now + 3s` for media / `6s` for scene).
//! - `GET /api/media`: List uploaded audio & video files stored on this Pi.
//! - `POST /api/media?name=<file>`: Upload an audio/video file (up to 150 MB) straight from a phone.
//! - `DELETE /api/media?name=<file>`: Delete an uploaded file.
//! - `GET /media/<file>`: Stream an uploaded audio/video file across the LAN to all panels.
//! - `POST /api/fps` & `POST /api/error` & `GET /api/status`: Live 3-panel telemetry.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCENE_APPLY_SEC: f64 = 3.5;
const LIVE_APPLY_SEC: f64 = 0.0;
const MAX_UPLOAD_BYTES: usize = 150 * 1024 * 1024; // 150 MB
const MAX_CONNS: usize = 32;

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Default)]
struct PaneHealth {
    fps: f64,
    last_seen: u64,
    last_error: Option<String>,
}

struct State {
    wall_json: String,
    version: u64,
    live_push: Option<crate::wall::Wall>,
    pin: Option<String>,
    panes: BTreeMap<String, PaneHealth>,
    media_dir: PathBuf,
    config_path: PathBuf,
    port: u16,
    mdns_host: Option<String>,
}

/// Handle to the in-process HTTP `/admin` & `/api/wall` server so local keyboard/mouse controls
/// and `/admin` browser pushes stay two-way synchronized in < 16 ms without loopback lag.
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

    /// Pop the latest `/admin` push directly in-process so the host renderer applies it on the very next frame.
    pub fn take_live_push(&self) -> Option<crate::wall::Wall> {
        self.state.lock().ok()?.live_push.take()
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

fn save_persisted_config(path: &Path, json_str: &str) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json_str).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn unix_sec() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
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
        "media": { "audio": [], "video": null },
        "mode": null
    })
    .to_string()
}

/// Start the HTTP controller on `preferred_port` (probing up to +10 ports if busy).
/// Loads persisted `wall-config.json` when `load_persisted` is true, else seeds with `boot_seed_json`.
pub fn start(preferred_port: u16, boot_seed_json: Option<String>, load_persisted: bool, pin: Option<String>) -> Option<ServerHandle> {
    let (port, listener) = (preferred_port..=preferred_port.saturating_add(10)).find_map(|p| {
        TcpListener::bind(("0.0.0.0", p)).ok().map(|l| (p, l))
    })?;
    let media_dir = default_media_dir();
    let config_path = media_dir.join("wall-config.json");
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
    let state = Arc::new(Mutex::new(State {
        wall_json: initial,
        version: init_ver,
        live_push: None,
        pin,
        panes: BTreeMap::new(),
        media_dir,
        config_path,
        port,
        mdns_host,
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
            if name.starts_with('.') {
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

/// Returns true only when `place`, `weather`, or `scale` changed (requiring a 3D scene rebuild).
fn requires_scene_reload(prev_json: &str, next_json: &str) -> bool {
    let (Some(a), Some(b)) = (crate::wall::parse(prev_json), crate::wall::parse(next_json)) else {
        return true;
    };
    a.place != b.place || a.weather != b.weather || a.scale != b.scale
}

fn handle(mut s: TcpStream, state: &Arc<Mutex<State>>) {
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(30)));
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

    let expected_pin = state.lock().ok().and_then(|g| g.pin.clone());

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

    // Small JSON/text routes (cap body at 8 KB)
    let small_len = content_len.min(8192);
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
        ("GET", "/") | ("GET", "/admin") => respond(&mut s, "200 OK", "text/html; charset=utf-8", ADMIN_HTML.as_bytes()),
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
        ("GET", "/api/wall") => {
            let json = state.lock().map(|g| g.wall_json.clone()).unwrap_or_else(|_| "{}".into());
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
            if let (Ok(fps), Ok(mut g)) = (body_str.trim().parse::<f64>(), state.lock()) {
                let entry = g.panes.entry(peer_ip).or_default();
                entry.fps = fps;
                entry.last_seen = now_u;
            }
            respond(&mut s, "200 OK", "text/plain", b"ok");
        }
        ("POST", "/api/error") => {
            if let Ok(mut g) = state.lock() {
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
                            "ageSec": now_u.saturating_sub(p.last_seen),
                            "error": p.last_error,
                        })
                    })
                    .collect();
                let lan_url = format!("http://{lan_ip}:{}", g.port);
                let mdns_url = g.mdns_host.as_ref().map(|h| format!("http://{h}:{}", g.port));
                let pin_req = g.pin.is_some();
                json!({ "wall": wall_val, "panes": panes, "lanUrl": lan_url, "mdnsUrl": mdns_url, "pinRequired": pin_req }).to_string()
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

const ADMIN_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Aero Window · Cabin &amp; Wall Settings</title>
<style>
  :root { color-scheme: dark; --bg: #090c12; --card: #121722; --card2: #171e2c; --line: #232c3d; --txt: #eef2f9; --sub: #8b96ab; --acc: #4da3ff; --ok: #34d399; --warn: #f97316; --err: #f87171; }
  * { box-sizing: border-box; }
  body { margin: 0; font: 14px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background: var(--bg); color: var(--txt); padding: 14px 14px 56px; max-width: 780px; margin-inline: auto; }
  header { display: flex; justify-content: space-between; align-items: center; gap: 10px; margin-bottom: 10px; flex-wrap: wrap; }
  h1 { font-size: 17px; margin: 0; font-weight: 650; letter-spacing: -0.015em; }
  .hdr-right { display: flex; align-items: center; gap: 8px; }
  .badge { font-size: 12px; color: var(--ok); background: rgba(52,211,153,.12); border: 1px solid rgba(52,211,153,.3); padding: 4px 10px; border-radius: 99px; font-weight: 500; }
  .lock-btn { font-size: 12px; padding: 4px 10px; border-radius: 99px; background: #192131; border: 1px solid var(--line); color: var(--sub); cursor: pointer; }
  .lock-btn:hover { color: var(--txt); border-color: #3e4d69; }
  .telemetry { display: grid; grid-template-columns: repeat(auto-fit, minmax(112px, 1fr)); gap: 7px; background: linear-gradient(180deg,#141b29,#101520); border: 1px solid var(--line); border-radius: 13px; padding: 10px 12px; margin-bottom: 12px; }
  .t-cell small { display: block; font-size: 10.5px; text-transform: uppercase; letter-spacing: .06em; color: var(--sub); }
  .t-cell strong { font-size: 13px; font-weight: 600; color: #fff; font-variant-numeric: tabular-nums; }
  section { background: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 13px; margin-bottom: 12px; }
  h2 { font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--sub); margin: 0 0 10px; display: flex; justify-content: space-between; align-items: center; }
  .hint { font-size: 11.5px; color: var(--sub); font-weight: 400; text-transform: none; letter-spacing: 0; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(154px, 1fr)); gap: 8px; }
  .chips { display: flex; flex-wrap: wrap; gap: 7px; }
  button, .file-btn { appearance: none; border: 1px solid var(--line); background: var(--card2); color: var(--txt); padding: 9px 12px; border-radius: 10px; font: inherit; font-size: 13px; cursor: pointer; text-align: left; transition: .12s; display: inline-block; user-select: none; }
  button:hover, .file-btn:hover { border-color: #3b4963; }
  button.active { background: rgba(77,163,255,.2); border-color: var(--acc); color: #fff; box-shadow: 0 0 0 1px rgba(77,163,255,.25) inset; }
  button.blind-btn { font-weight: 600; padding: 10px 14px; }
  button.stop { background: rgba(249,115,22,.16); border-color: rgba(249,115,22,.5); color: #ffd7ba; font-weight: 600; }
  button.danger { border-color: rgba(248,113,113,.35); color: #fecaca; }
  button small { display: block; font-size: 11px; color: var(--sub); margin-top: 2px; font-weight: 400; }
  .url-row { display: flex; gap: 7px; margin-top: 8px; }
  input[type=url], input[type=text] { flex: 1; background: #0c1018; border: 1px solid var(--line); color: var(--txt); padding: 9px 11px; border-radius: 10px; font: inherit; font-size: 13px; min-width: 0; }
  .row { display: flex; align-items: center; gap: 10px; margin: 8px 0; }
  .row label { width: 116px; font-size: 12.5px; color: var(--sub); flex-shrink: 0; }
  .row input[type=range] { flex: 1; accent-color: var(--acc); }
  .row span { width: 68px; text-align: right; font-variant-numeric: tabular-nums; font-size: 12.5px; }
  .lib { display: flex; flex-direction: column; gap: 6px; margin-top: 9px; }
  .lib-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; background: #0e131d; border: 1px solid var(--line); border-radius: 10px; padding: 7px 10px; font-size: 12.5px; }
  .lib-item span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .panes { display: flex; gap: 8px; flex-wrap: wrap; font-size: 12px; color: var(--sub); }
  .pane { background: #0e131d; border: 1px solid var(--line); border-radius: 9px; padding: 6px 10px; }
  .toast { position: fixed; bottom: 16px; left: 50%; transform: translateX(-50%); background: var(--acc); color: #06101e; font-weight: 600; padding: 8px 16px; border-radius: 99px; font-size: 13px; opacity: 0; pointer-events: none; transition: opacity .2s; z-index: 40; box-shadow: 0 8px 24px rgba(0,0,0,.45); }
  .toast.on { opacity: 1; }
  /* 4-Digit Settings PIN Modal */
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
</style>
</head>
<body>
<header>
  <h1>✈ Aero Window · Cabin &amp; Wall Settings</h1>
  <div class="hdr-right">
    <span class="badge" id="ver">Connecting…</span>
    <button class="lock-btn" id="btn-lock" onclick="lockPin()" style="display:none">🔒 Lock</button>
  </div>
</header>

<div class="telemetry">
  <div class="t-cell"><small>Destination</small><strong id="t-place">—</strong></div>
  <div class="t-cell"><small>Weather</small><strong id="t-weather">—</strong></div>
  <div class="t-cell"><small>Solar Clock</small><strong id="t-clock">—</strong></div>
  <div class="t-cell"><small>Cruise Alt</small><strong id="t-alt">—</strong></div>
  <div class="t-cell"><small>Effective Speed</small><strong id="t-speed">—</strong></div>
  <div class="t-cell"><small>Window Shade</small><strong id="t-blind">Open</strong></div>
</div>

<section>
  <h2>Window Blind &amp; Quick Cabin Controls <span class="hint">Smooth live transition</span></h2>
  <div class="chips" style="margin-bottom:9px">
    <button class="blind-btn" onclick="setBlind(false)" id="blind-up">⬆ Blind Up (Open Shade)</button>
    <button class="blind-btn" onclick="setBlind(true)" id="blind-down">⬇ Blind Down (Close Shade)</button>
    <button class="blind-btn" onclick="flyNextCity()">⏭ Fly Next City</button>
  </div>
  <div class="chips">
    <button onclick="setDisplaySurface(null)" id="mode-fly">✈ Cabin Window (Bezel)</button>
    <button onclick="setDisplaySurface('projection')" id="mode-proj">📽 Projection Surface (Borderless)</button>
    <button onclick="setMode('standby')" id="mode-standby">🌙 Standby Blackout</button>
    <button class="danger" onclick="resetAll()">↺ Factory Live Auto</button>
  </div>
</section>

<section>
  <h2>Curated Flight Experiences (All Panels)</h2>
  <div class="grid" id="presets"></div>
</section>

<section>
  <h2>Destination &amp; Weather</h2>
  <div class="chips" id="places" style="margin-bottom:9px"></div>
  <div class="chips" id="weathers"></div>
</section>

<section>
  <h2>Flight Direction, Altitude-Coupled Speed &amp; Aircraft <span class="hint" id="alt-spd-note">Slower near ground · faster high in sky</span></h2>
  <div class="chips" style="margin-bottom:10px">
    <button onclick="setDir(null)" id="dir-auto">Auto Orbit Direction</button>
    <button onclick="setDir('right')" id="dir-right">← Fly Left (Right Window)</button>
    <button onclick="setDir('left')" id="dir-left">Fly Right → (Left Window)</button>
  </div>
  <div class="chips" style="margin-bottom:8px">
    <button onclick="setSpeed(0.65)" id="sp-065">0.65× Calm Glide</button>
    <button onclick="setSpeed(1.15)" id="sp-115">1.15× Jet Cruise</button>
    <button onclick="setSpeed(1.65)" id="sp-165">1.65× Brisk</button>
    <button onclick="setSpeed(2.30)" id="sp-230">2.30× Fast Flyover</button>
  </div>
  <div class="row">
    <label>Base Speed</label>
    <input type="range" id="speed-range" min="0.3" max="3.0" step="0.05" value="1.15" oninput="onSpeedSlide(this.value)">
    <span id="speed-val">1.15×</span>
  </div>
  <div class="chips" style="margin:10px 0 6px">
    <button onclick="setAlt(null)" id="alt-auto">Auto Cruise Band</button>
    <button onclick="stepAlt(-350)">⬇ -350 m</button>
    <button onclick="stepAlt(350)">⬆ +350 m</button>
    <button onclick="setAlt(1850)">Low 1.85 km (Slow)</button>
    <button onclick="setAlt(2800)">Mid 2.8 km (Cruise)</button>
    <button onclick="setAlt(5600)">High 5.6 km (Fast)</button>
    <button onclick="setAlt(8500)">Sky 8.5 km (Jet)</button>
  </div>
  <div class="row">
    <label>Altitude AGL</label>
    <input type="range" id="alt-range" min="1100" max="9800" step="100" value="2600" oninput="onAltSlide(this.value)">
    <span id="alt-val">Auto</span>
  </div>
  <div class="chips" style="margin-top:10px">
    <button onclick="toggleWing()" id="btn-wing">✈ 737 Wing: ON</button>
    <button onclick="toggleRide()" id="btn-ride">〰 Banking &amp; Turbulence: ON</button>
    <button onclick="setScale(1.0)" id="sc-1">1.0× Native HD</button>
    <button onclick="setScale(1.5)" id="sc-15">1.5× Balanced</button>
    <button onclick="setScale(2.0)" id="sc-2">2.0× Eco</button>
  </div>
</section>

<section>
  <h2>Solar Time &amp; Ephemeris</h2>
  <div class="chips" style="margin-bottom:10px">
    <button onclick="setClock(null)" id="clk-live">Live Solar Time</button>
    <button onclick="setClock(6.4)">Dawn 06:24</button>
    <button onclick="setClock(12.0)">Noon 12:00</button>
    <button onclick="setClock(17.7)">Golden 17:42</button>
    <button onclick="setClock(22.5)">Starry Night 22:30</button>
  </div>
  <div class="row">
    <label>Solar Hour</label>
    <input type="range" id="clock" min="0" max="23.9" step="0.1" value="17.7" oninput="onClockSlide(this.value)">
    <span id="clock-val">Live</span>
  </div>
</section>

<section>
  <h2>Dynamic Cabin Soundscape &amp; Music Streamer</h2>
  <div style="font-size:12px;color:var(--sub);margin-bottom:9px">
    Live 24 kHz stereo synth responds in real time to altitude, climb spool, banking wind, rain on glass, storm thunder &amp; arrival chimes.
  </div>
  <div class="chips" id="radios"></div>
  <div class="url-row">
    <input type="url" id="audio-url" placeholder="Paste MP3 / Radio / HLS .m3u8 / YouTube URL…">
    <button onclick="playAudioUrl()">Stream Audio</button>
  </div>
  <div class="row" style="margin-top:10px">
    <label>Master Volume</label>
    <input type="range" id="volume" min="0" max="1" step="0.05" value="0.65" oninput="pushGains()">
    <span id="volume-v">65%</span>
  </div>
  <div class="row">
    <label>Cabin Mix</label>
    <input type="range" id="ambience" min="0" max="1" step="0.05" value="0.25" oninput="pushGains()">
    <span id="ambience-v">25%</span>
  </div>
  <div style="margin-top:8px;display:flex;align-items:center;gap:10px">
    <label class="file-btn">Upload Audio File<input type="file" accept="audio/*" hidden onchange="uploadFile(this,'audio')"></label>
    <span id="up-audio-st" style="font-size:12px;color:var(--sub)">MP3, M4A, WAV, FLAC, OGG</span>
  </div>
  <div class="lib" id="audio-lib"></div>
</section>

<section>
  <h2>In-Glass &amp; 3-Window Video Streamer</h2>
  <div style="font-size:12px;color:var(--sub);margin-bottom:9px">
    Streams HD video directly inside the cabin window glass, across all 3 displays, or borderless in Projection Surface mode.
  </div>
  <div class="chips" style="margin-bottom:8px">
    <button class="stop" onclick="stopVideo()" id="btn-stop-vid" style="display:none">⏹ Stop Video · Return to 3D Flight</button>
    <button onclick="playVideoRef('https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/ForBiggerEscapes.mp4')">▶ Aerial Escape HD</button>
    <button onclick="playVideoRef('https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/ForBiggerJoyrides.mp4')">▶ Coastal Joyride HD</button>
    <button onclick="playVideoRef('https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/ForBiggerBlazes.mp4')">▶ Cinema Test Clip</button>
  </div>
  <div class="url-row">
    <input type="url" id="video-url" placeholder="Paste .mp4 / Live .m3u8 / YouTube video URL…">
    <button onclick="playVideoUrl()">Stream In-Glass</button>
  </div>
  <div style="margin-top:9px;display:flex;align-items:center;gap:10px">
    <label class="file-btn">Upload Video from Phone<input type="file" accept="video/*" hidden onchange="uploadFile(this,'video')"></label>
    <span id="up-video-st" style="font-size:12px;color:var(--sub)">MP4, MOV, WebM (up to 150 MB)</span>
  </div>
  <div class="lib" id="video-lib"></div>
</section>

<section>
  <h2>3-Window Cabin Wall Framing (Left · Center · Right)</h2>
  <div class="chips" style="margin-bottom:10px">
    <button onclick="setParallax(20,1.0)">✈ Full 3-Window Wing (Span 20 · Mid)</button>
    <button onclick="setParallax(18,0.45)">Aft Wing &amp; Engine (0.45)</button>
    <button onclick="setParallax(22,1.65)">Forward Clear Sky (1.65)</button>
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
</section>

<section>
  <details>
    <summary style="cursor:pointer;font-size:11px;text-transform:uppercase;letter-spacing:0.08em;color:var(--sub);font-weight:600">Night City Lighting, Haze &amp; Bloom Gains</summary>
    <div style="margin-top:10px">
      <div class="row"><label>Street Lamps</label><input type="range" id="g-street" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-street-v">1.00×</span></div>
      <div class="row"><label>Lit Windows</label><input type="range" id="g-building" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-building-v">1.00×</span></div>
      <div class="row"><label>Far Towns</label><input type="range" id="g-far" min="0" max="2" step="0.05" value="1" oninput="onLightGain()"><span id="g-far-v">1.00×</span></div>
      <div class="row"><label>City Haze</label><input type="range" id="g-haze" min="0" max="0.6" step="0.02" value="0.12" oninput="onLightGain()"><span id="g-haze-v">0.12</span></div>
      <div class="row"><label>Night Bloom</label><input type="range" id="g-glow" min="0" max="1" step="0.05" value="0.35" oninput="onLightGain()"><span id="g-glow-v">0.35</span></div>
      <button onclick="resetLightGains()" style="margin-top:6px">Reset Night Gains to Default</button>
    </div>
  </details>
</section>

<section>
  <h2>Connected Panels &amp; Direct Addresses</h2>
  <div id="conn-urls" style="font-size:12px;color:var(--sub);margin-bottom:8px"></div>
  <div class="panes" id="panes">Listening for panel heartbeats…</div>
</section>

<div class="pin-overlay" id="pin-modal">
  <div class="pin-card">
    <h3>🔒 Cabin Settings Locked</h3>
    <p>Enter 4-digit Settings PIN to control Aero Window</p>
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
  [null, "✈ Cabin Engine Synth"],
  ["https://ice1.somafm.com/dronezone-128-mp3", "SomaFM · Drone Zone"],
  ["https://ice1.somafm.com/groovesalad-128-mp3", "SomaFM · Groove Salad"],
  ["https://ice1.somafm.com/deepspaceone-128-mp3", "SomaFM · Deep Space"],
  ["https://stream.nightride.fm/chillsynth.mp3", "Nightride · ChillSynth"]
];
const PRESETS = [
  { name: "City Lights", sub: "Hyderabad · 21:30 · 2.3 km", p: { place:"hyderabad", weather:"scattered", clock:21.5, alt:2300, mode:null } },
  { name: "Golden Hour", sub: "Dubai · 17:40 · 2.4 km", p: { place:"dubai", weather:"fair", clock:17.65, alt:2400, mode:null } },
  { name: "Monsoon Storm", sub: "Mumbai · 2.8 km · HD Coast", p: { place:"mumbai", weather:"storm", clock:15.5, alt:2850, mode:null } },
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

let state = { place:null, weather:null, clock:null, alt:null, speed:null, dir:null, wing:null, ride:null, scale:null, yawDeg:null, seatSpread:null, mode:null, gains:{street:null,building:null,far:null,haze:null,glow:null,volume:null,ambience:null}, media:{audio:[],video:null} };
let mediaLib = [];
let syncedVer = 0;
let lastEditMs = 0;
let hydrated = false;
let lastSurfaceMode = null; // remembers null (Cabin Bezel) vs "projection" when closing/opening blind
let pinRequired = true;
let authPin = localStorage.getItem("aero_pin") || "";
let pinBuf = "";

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
  if (!authPin) { showPinModal(""); return; }
  try {
    const r = await fetch("/api/auth", { method:"POST", headers:{"X-Aero-Pin": authPin} });
    if (r.ok) hidePinModal(); else { authPin = ""; localStorage.removeItem("aero_pin"); showPinModal(""); }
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
  window._tt = setTimeout(() => t.classList.remove("on"), 2000);
}

function fmtClock(h) {
  if (h === null || h === undefined) return "Live Solar";
  const hh = Math.floor(h) % 24, mm = Math.floor((h % 1) * 60);
  return String(hh).padStart(2,'0') + ":" + String(mm).padStart(2,'0');
}

function renderUI() {
  const curAudio = state.media.audio[0] || null;
  document.getElementById("radios").innerHTML = RADIOS.map(([url,label]) =>
    `<button class="${curAudio===url?'active':''}" onclick="setAudio(${url===null?'null':`'${url}'`})">${label}</button>`
  ).join("");
  document.getElementById("btn-stop-vid").style.display = state.media.video ? "inline-block" : "none";
  document.getElementById("presets").innerHTML = PRESETS.map((x,i) =>
    `<button onclick="applyPreset(${i})"><strong>${x.name}</strong><small>${x.sub}</small></button>`
  ).join("");
  document.getElementById("places").innerHTML = PLACES.map(([id,label]) =>
    `<button class="${state.place===id?'active':''}" onclick="setField('place',${id===null?'null':`'${id}'`})">${label}</button>`
  ).join("");
  document.getElementById("weathers").innerHTML = WEATHERS.map(([id,label]) =>
    `<button class="${state.weather===id?'active':''}" onclick="setField('weather',${id===null?'null':`'${id}'`})">${label}</button>`
  ).join("");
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
  const spd = state.speed ?? 1.15;
  const effSpd = spd * altSpeedFactor(agl);
  document.getElementById("speed-range").value = spd;
  document.getElementById("speed-val").textContent = spd.toFixed(2) + "×";
  document.getElementById("sp-065").className = Math.abs(spd - 0.65) < 0.04 ? "active" : "";
  document.getElementById("sp-115").className = Math.abs(spd - 1.15) < 0.04 ? "active" : "";
  document.getElementById("sp-165").className = Math.abs(spd - 1.65) < 0.04 ? "active" : "";
  document.getElementById("sp-230").className = Math.abs(spd - 2.30) < 0.04 ? "active" : "";
  document.getElementById("alt-spd-note").textContent = `Effective: ${effSpd.toFixed(2)}× at ${(agl/1000).toFixed(1)} km`;
  const wingOn = state.wing !== false;
  const rideOn = state.ride !== false;
  const btnW = document.getElementById("btn-wing");
  btnW.textContent = "✈ 737 Wing: " + (wingOn ? "ON" : "OFF");
  btnW.className = wingOn ? "active" : "";
  const btnR = document.getElementById("btn-ride");
  btnR.textContent = "〰 Banking & Turbulence: " + (rideOn ? "ON" : "OFF");
  btnR.className = rideOn ? "active" : "";
  const sc = state.scale ?? 1.0;
  document.getElementById("sc-1").className = Math.abs(sc - 1.0) < 0.1 ? "active" : "";
  document.getElementById("sc-15").className = Math.abs(sc - 1.5) < 0.1 ? "active" : "";
  document.getElementById("sc-2").className = Math.abs(sc - 2.0) < 0.1 ? "active" : "";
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
  document.getElementById("blind-up").className = "blind-btn" + (!isBlind && state.mode !== "standby" ? " active" : "");
  document.getElementById("blind-down").className = "blind-btn" + (isBlind ? " active" : "");
  document.getElementById("mode-fly").className = state.mode === null ? "active" : "";
  document.getElementById("mode-proj").className = state.mode === "projection" ? "active" : "";
  document.getElementById("mode-standby").className = state.mode === "standby" ? "active" : "";

  // Update top telemetry bar
  const placeLabel = (PLACES.find(p => p[0] === state.place) || [null, "Auto Rotate"])[1];
  const weatherLabel = (WEATHERS.find(w => w[0] === state.weather) || [null, "Live"])[1];
  document.getElementById("t-place").textContent = placeLabel;
  document.getElementById("t-weather").textContent = weatherLabel;
  document.getElementById("t-clock").textContent = fmtClock(state.clock);
  document.getElementById("t-alt").textContent = altTxt;
  document.getElementById("t-speed").textContent = `${effSpd.toFixed(2)}× (${spd.toFixed(2)}×)`;
  document.getElementById("t-blind").textContent = isBlind ? "⬇ Closed" : (state.mode === "standby" ? "🌙 Standby" : (state.mode === "projection" ? "📽 Projection" : "⬆ Open"));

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
    showPinModal("Enter PIN (1234) to apply changes");
    return;
  }
  if (r.ok) {
    const w = await r.json();
    syncedVer = w.version;
    document.getElementById("ver").textContent = "Wall v" + w.version + " · Live";
    toast(note || "Applied live to Aero Window");
  } else {
    toast("⚠️ Invalid URL or out-of-range value");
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
function flyNextCity() {
  state.media.video = null;
  if (state.mode === "blind" || state.mode === "standby") state.mode = lastSurfaceMode;
  const idx = CITY_ROTATION.indexOf(state.place || "hyderabad");
  const next = CITY_ROTATION[(idx + 1) % CITY_ROTATION.length];
  state.place = next;
  state.alt = null;
  const label = (PLACES.find(p => p[0] === next) || [next, next])[1];
  push("🛫 Departing for " + label);
}
function setAudio(ref) { state.media.video = null; state.media.audio = ref ? [ref] : []; push(ref ? "Playing audio stream" : "Cabin synth active"); }
function playAudioUrl() { const u = document.getElementById("audio-url").value.trim(); if (u) setAudio(u); }
function playVideoRef(ref) { state.media.video = ref; push("Launching in-glass video…"); }
function playVideoUrl() { const u = document.getElementById("video-url").value.trim(); if (u) playVideoRef(u); }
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
async function resetAll() {
  markEdit();
  const r = await fetch("/api/wall/reset", { method:"POST", headers: authHeaders() });
  if (r.status === 401) { showPinModal("Enter PIN (1234) to reset"); return; }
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
  if (r.status === 401) { st.textContent = "Locked — enter PIN"; showPinModal("Enter PIN (1234) to upload"); return; }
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
  if (r.status === 401) { showPinModal("Enter PIN (1234) to delete"); return; }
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

async function poll() {
  try {
    const r = await fetch("/api/status");
    const d = await r.json();
    if (typeof d.pinRequired === "boolean") {
      pinRequired = d.pinRequired;
    }
    if (d.wall) {
      if (!hydrated || (d.wall.version !== syncedVer && Date.now() - lastEditMs > 1500)) {
        hydrateFromWall(d.wall);
      }
      document.getElementById("ver").textContent = "Wall v" + d.wall.version + (d.wall.media && d.wall.media.video ? " · 🎬 Video" : " · ✈ Live");
    }
    if (d.lanUrl) {
      document.getElementById("conn-urls").innerHTML =
        `LAN URL: <code>${d.lanUrl}</code>` + (d.mdnsUrl ? ` · mDNS: <code>${d.mdnsUrl}</code>` : "");
    }
    if (d.panes && d.panes.length) {
      document.getElementById("panes").innerHTML = d.panes.map(p =>
        `<div class="pane"><strong>${p.ip}</strong> · ${p.fps.toFixed(1)} fps · ${p.ageSec}s ago${p.error ? ' · ⚠️ '+p.error : ''}</div>`
      ).join("");
    }
  } catch {}
}

(async () => {
  renderUI();
  await poll();
  await checkInitialAuth();
  loadMedia();
  setInterval(poll, 2000);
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
        assert!(requires_scene_reload(&base, &scale_edit));
        assert!(check_pin("POST /api/wall HTTP/1.1\r\nX-Aero-Pin: 1234\r\n", Some("1234")));
        assert!(!check_pin("POST /api/wall HTTP/1.1\r\nX-Aero-Pin: 0000\r\n", Some("1234")));
        assert!(!check_pin("POST /api/wall HTTP/1.1\r\n", Some("1234")));
        assert!(check_pin("POST /api/wall HTTP/1.1\r\n", None));
    }
}
