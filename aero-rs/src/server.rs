//! Built-in zero-dependency HTTP Wall & `/admin` Remote Server (`--serve <port>`).
//!
//! Runs on the `center` Raspberry Pi (or Mac for preview) so any phone, tablet, or laptop on the
//! same WiFi/LAN can open `http://<center-pi>:<port>/admin` to control all 3 panels at once —
//! with zero Bun, Node, or Chromium required on the Pis.
//!
//! Routes:
//! - `GET /` or `GET /admin`: Touch-friendly mobile web remote (curated experiences, 9 cities,
//!   8 weather regimes, live/manual solar clock, altitude, light gains, blind/standby modes,
//!   and live 3-pane FPS telemetry).
//! - `GET /api/wall`: Current versioned wall JSON polled by `left`, `center`, `right`
//!   (includes RFC 7231 `Date:` header so outer panes lock clocks).
//! - `POST /api/wall`: Validate & publish a new push (`version += 1`, `applyAt = now + 6s`).
//! - `POST /api/fps`: Per-IP pane FPS heartbeat (shown live on `/admin`).
//! - `POST /api/error`: Per-IP pane error report (shown live on `/admin`).
//! - `GET /api/status`: Fleet status JSON (`{ wall, panes }`).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LEAD_APPLY_SEC: f64 = 6.0;

#[derive(Clone, Default)]
struct PaneHealth {
    fps: f64,
    last_seen: u64,
    last_error: Option<String>,
}

struct State {
    wall_json: String,
    version: u64,
    panes: BTreeMap<String, PaneHealth>,
}

fn unix_sec() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Format Unix seconds as an RFC 7231 IMF-fixdate (`Tue, 22 Dec 2026 06:00:00 GMT`)
/// so outer panes polling `/api/wall` lock their clocks to this lead Pi even without NTP.
pub fn format_http_date(sec: u64) -> String {
    let days = (sec / 86_400) as i64;
    let rem = sec % 86_400;
    let (h, m, s) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let wday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    // Howard Hinnant's civil_from_days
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

pub fn start(port: u16) {
    let initial = json!({
        "version": 1,
        "applyAt": 0,
        "place": null,
        "weather": null,
        "clock": null,
        "alt": null,
        "scale": null,
        "gains": { "street": null, "building": null, "far": null, "haze": null, "glow": null, "volume": null },
        "media": { "audio": [], "video": null },
        "mode": null
    })
    .to_string();
    let state = Arc::new(Mutex::new(State { wall_json: initial, version: 1, panes: BTreeMap::new() }));
    let addr = format!("0.0.0.0:{port}");
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("aero-rs: could not bind wall server on {addr}: {e}");
            return;
        }
    };
    eprintln!("aero-rs: 3-panel WiFi controller live at http://0.0.0.0:{port}/admin");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let st = Arc::clone(&state);
            handle(stream, &st);
        }
    });
}

fn handle(mut s: TcpStream, state: &Arc<Mutex<State>>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    let peer_ip = s.peer_addr().map_or_else(|_| "unknown".into(), |a| a.ip().to_string());
    let mut buf = [0u8; 8192];
    let Ok(n) = s.read(&mut buf) else { return };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let Some((head, rest)) = req.split_once("\r\n\r\n") else { return };
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let content_len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
        })
        .unwrap_or(0)
        .min(4096);
    let mut body = rest.as_bytes().to_vec();
    while body.len() < content_len {
        let mut more = [0u8; 1024];
        match s.read(&mut more) {
            Ok(0) | Err(_) => break,
            Ok(k) => body.extend_from_slice(&more[..k]),
        }
    }
    body.truncate(content_len);
    let body_str = String::from_utf8_lossy(&body);
    let now_u = unix_sec() as u64;

    match (method, path) {
        ("GET", "/") | ("GET", "/admin") => respond(&mut s, "200 OK", "text/html; charset=utf-8", ADMIN_HTML.as_bytes()),
        ("GET", "/api/wall") => {
            let json = state.lock().map(|g| g.wall_json.clone()).unwrap_or_else(|_| "{}".into());
            respond(&mut s, "200 OK", "application/json", json.as_bytes());
        }
        ("POST", "/api/wall") => {
            let mut guard = match state.lock() {
                Ok(g) => g,
                Err(_) => return respond(&mut s, "500 Internal Server Error", "text/plain", b"lock error"),
            };
            let next_v = guard.version + 1;
            let apply_at = (unix_sec() + LEAD_APPLY_SEC).ceil();
            match stamp_push(&body_str, next_v, apply_at) {
                Some(stamped) => {
                    guard.version = next_v;
                    guard.wall_json = stamped.clone();
                    drop(guard);
                    eprintln!("aero-rs: /admin pushed wall v{next_v} (applies in {LEAD_APPLY_SEC:.0}s)");
                    respond(&mut s, "200 OK", "application/json", stamped.as_bytes());
                }
                None => respond(&mut s, "400 Bad Request", "text/plain", b"invalid wall push"),
            }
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
                json!({ "wall": wall_val, "panes": panes }).to_string()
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
        "HTTP/1.0 {status}\r\nDate: {date}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(body);
}

const ADMIN_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Aero Window · 3-Panel Cabin Remote</title>
<style>
  :root { color-scheme: dark; --bg: #0b0e14; --card: #141923; --line: #232b3a; --txt: #eef2f8; --sub: #8b96ab; --acc: #4da3ff; --ok: #34d399; }
  * { box-sizing: border-box; }
  body { margin: 0; font: 14px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background: var(--bg); color: var(--txt); padding: 16px; max-width: 720px; margin-inline: auto; }
  header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; }
  h1 { font-size: 17px; margin: 0; font-weight: 600; letter-spacing: -0.01em; }
  .badge { font-size: 12px; color: var(--ok); background: rgba(52,211,153,.12); border: 1px solid rgba(52,211,153,.3); padding: 3px 9px; border-radius: 99px; }
  section { background: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 13px; margin-bottom: 12px; }
  h2 { font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--sub); margin: 0 0 10px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(145px, 1fr)); gap: 8px; }
  .chips { display: flex; flex-wrap: wrap; gap: 7px; }
  button { appearance: none; border: 1px solid var(--line); background: #1a2130; color: var(--txt); padding: 9px 11px; border-radius: 10px; font: inherit; font-size: 13px; cursor: pointer; text-align: left; transition: .12s; }
  button:hover { border-color: #3b4963; }
  button.active { background: rgba(77,163,255,.18); border-color: var(--acc); color: #fff; }
  button small { display: block; font-size: 11px; color: var(--sub); margin-top: 2px; }
  .row { display: flex; align-items: center; gap: 10px; margin: 8px 0; }
  .row label { width: 110px; font-size: 12.5px; color: var(--sub); flex-shrink: 0; }
  .row input[type=range] { flex: 1; accent-color: var(--acc); }
  .row span { width: 52px; text-align: right; font-variant-numeric: tabular-nums; font-size: 12.5px; }
  .panes { display: flex; gap: 8px; flex-wrap: wrap; font-size: 12px; color: var(--sub); }
  .pane { background: #10151f; border: 1px solid var(--line); border-radius: 9px; padding: 6px 10px; }
  .toast { position: fixed; bottom: 16px; left: 50%; transform: translateX(-50%); background: var(--acc); color: #06101e; font-weight: 600; padding: 8px 16px; border-radius: 99px; font-size: 13px; opacity: 0; pointer-events: none; transition: opacity .2s; }
  .toast.on { opacity: 1; }
</style>
</head>
<body>
<header>
  <h1>Aero Window · Cabin Wall</h1>
  <span class="badge" id="ver">Syncing…</span>
</header>

<section>
  <h2>Curated Experiences (1-Tap Across All 3 Panels)</h2>
  <div class="grid" id="presets"></div>
</section>

<section>
  <h2>Destination</h2>
  <div class="chips" id="places"></div>
</section>

<section>
  <h2>Weather &amp; Sky</h2>
  <div class="chips" id="weathers"></div>
</section>

<section>
  <h2>Time &amp; Altitude</h2>
  <div class="chips" style="margin-bottom:10px">
    <button onclick="setClock(null)" id="clk-live">Live Solar Time</button>
    <button onclick="setClock(6.3)">Dawn 06:18</button>
    <button onclick="setClock(12.0)">Noon 12:00</button>
    <button onclick="setClock(17.7)">Golden 17:42</button>
    <button onclick="setClock(21.5)">Night 21:30</button>
  </div>
  <div class="row">
    <label>Solar Hour</label>
    <input type="range" id="clock" min="0" max="23.9" step="0.1" value="18" oninput="onClockSlide(this.value)">
    <span id="clock-val">Live</span>
  </div>
  <div class="chips" style="margin:10px 0 6px">
    <button onclick="setAlt(null)" id="alt-auto">Auto Flight Band</button>
    <button onclick="setAlt(1600)">Low Skyline 1.6 km</button>
    <button onclick="setAlt(2600)">Approach 2.6 km</button>
    <button onclick="setAlt(5200)">High Cruise 5.2 km</button>
  </div>
</section>

<section>
  <h2>Cabin Mode &amp; Mix</h2>
  <div class="chips" style="margin-bottom:10px">
    <button onclick="setMode(null)" id="mode-fly">Window Open (Fly)</button>
    <button onclick="setMode('blind')" id="mode-blind">Pull Blinds Down</button>
    <button onclick="setMode('standby')" id="mode-standby">Standby Blackout</button>
    <button onclick="resetAll()">Reset All to Live Auto</button>
  </div>
  <div class="row"><label>Night Glow</label><input type="range" id="glow" min="0" max="1" step="0.05" value="0.35" onchange="pushGains()"><span id="glow-v">0.35</span></div>
  <div class="row"><label>Cabin Volume</label><input type="range" id="volume" min="0" max="1" step="0.05" value="0.60" onchange="pushGains()"><span id="volume-v">60%</span></div>
  <div class="row"><label>Render Scale</label><input type="range" id="scale" min="1" max="2.5" step="0.5" value="1" onchange="setScale(this.value)"><span id="scale-v">1.0×</span></div>
</section>

<section>
  <h2>Connected Panels on WiFi/LAN</h2>
  <div class="panes" id="panes">Waiting for 30s panel heartbeats…</div>
</section>

<div class="toast" id="toast">Pushed to all panels</div>

<script>
const PRESETS = [
  { name: "City Lights", sub: "Hyderabad · 21:30 · 1.8 km", p: { place:"hyderabad", weather:"scattered", clock:21.5, alt:1800, mode:null } },
  { name: "Golden Hour", sub: "Dubai · 17:40 · 1.6 km", p: { place:"dubai", weather:"fair", clock:17.65, alt:1600, mode:null } },
  { name: "Monsoon Storm", sub: "Mumbai · Lightning & Rain", p: { place:"mumbai", weather:"storm", clock:15.5, alt:2200, mode:null } },
  { name: "Alpine Dawn", sub: "Himalayas · 06:25 · 5.2 km", p: { place:"himalayas", weather:"clear", clock:6.4, alt:5200, mode:null } },
  { name: "Neon Midnight", sub: "Las Vegas · 23:00 · 1.7 km", p: { place:"las_vegas", weather:"clear", clock:23.0, alt:1700, mode:null } },
  { name: "Lakefront Clouds", sub: "Chicago · Towering · 1.9 km", p: { place:"chicago_midway", weather:"towering", clock:16.5, alt:1900, mode:null } },
  { name: "Starry Moonrise", sub: "Himalayas · Stars & Moon", p: { place:"himalayas", weather:"clear", clock:22.5, alt:5400, mode:null } },
  { name: "Coastal Sunrise", sub: "Mumbai · Low Sun & Wing", p: { place:"mumbai", weather:"fair", clock:6.45, alt:1700, mode:null } }
];
const PLACES = [[null,"Auto Rotate"],["hyderabad","Hyderabad"],["dubai","Dubai"],["mumbai","Mumbai"],["chicago_midway","Chicago"],["las_vegas","Las Vegas"],["dallas","Dallas"],["phoenix","Phoenix"],["denver","Denver"],["himalayas","Himalayas"]];
const WEATHERS = [[null,"Live Weather"],["clear","Clear"],["fair","Fair"],["scattered","Scattered"],["towering","Towering"],["cirrus","Cirrus"],["hazy","Hazy"],["overcast","Overcast"],["storm","Storm ⚡"]];

let state = { place:null, weather:null, clock:null, alt:null, scale:null, mode:null, gains:{street:null,building:null,far:null,haze:null,glow:null,volume:null}, media:{audio:[],video:null} };

function fmtClock(h) {
  if (h === null || h === undefined) return "Live";
  const hh = Math.floor(h) % 24, mm = Math.floor((h % 1) * 60);
  return String(hh).padStart(2,'0') + ":" + String(mm).padStart(2,'0');
}

function renderUI() {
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
  document.getElementById("alt-auto").className = state.alt === null ? "active" : "";
  document.getElementById("mode-fly").className = state.mode === null ? "active" : "";
  document.getElementById("mode-blind").className = state.mode === "blind" ? "active" : "";
  document.getElementById("mode-standby").className = state.mode === "standby" ? "active" : "";
}

async function push() {
  renderUI();
  const r = await fetch("/api/wall", { method:"POST", headers:{"Content-Type":"application/json"}, body: JSON.stringify(state) });
  if (r.ok) {
    const w = await r.json();
    document.getElementById("ver").textContent = "Wall v" + w.version + " · Blinds sync in 6s";
    const t = document.getElementById("toast");
    t.classList.add("on");
    setTimeout(() => t.classList.remove("on"), 1800);
  }
}

function applyPreset(i) { Object.assign(state, PRESETS[i].p); push(); }
function setField(k, v) { state[k] = v; push(); }
function setClock(v) { state.clock = v; push(); }
function onClockSlide(v) { state.clock = parseFloat(v); document.getElementById("clock-val").textContent = fmtClock(state.clock); clearTimeout(window._ct); window._ct = setTimeout(push, 250); }
function setAlt(v) { state.alt = v; push(); }
function setMode(v) { state.mode = v; push(); }
function setScale(v) { const n = parseFloat(v); state.scale = n <= 1.01 ? null : n; document.getElementById("scale-v").textContent = n.toFixed(1) + "×"; push(); }
function pushGains() {
  const g = parseFloat(document.getElementById("glow").value);
  const vol = parseFloat(document.getElementById("volume").value);
  document.getElementById("glow-v").textContent = g.toFixed(2);
  document.getElementById("volume-v").textContent = Math.round(vol*100) + "%";
  state.gains.glow = g; state.gains.volume = vol; push();
}
function resetAll() {
  state = { place:null, weather:null, clock:null, alt:null, scale:null, mode:null, gains:{street:null,building:null,far:null,haze:null,glow:null,volume:null}, media:{audio:[],video:null} };
  push();
}

async function poll() {
  try {
    const r = await fetch("/api/status");
    const d = await r.json();
    if (d.wall) {
      document.getElementById("ver").textContent = "Wall v" + d.wall.version + " · Live";
    }
    if (d.panes && d.panes.length) {
      document.getElementById("panes").innerHTML = d.panes.map(p =>
        `<div class="pane"><strong>${p.ip}</strong> · ${p.fps.toFixed(1)} fps · ${p.ageSec}s ago${p.error ? ' · ⚠️ '+p.error : ''}</div>`
      ).join("");
    }
  } catch {}
}
renderUI();
poll();
setInterval(poll, 4000);
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_date_round_trips_with_wall_parser() {
        let s = format_http_date(1_709_210_096);
        assert_eq!(s, "Thu, 29 Feb 2024 12:34:56 GMT");
        let stamped = stamp_push(r#"{"place":"dubai","weather":"fair","clock":17.6}"#, 7, 1_790_000_050.0).unwrap();
        let parsed = crate::wall::parse(&stamped).unwrap();
        assert_eq!((parsed.version, parsed.place.as_deref()), (7.0, Some("dubai")));
        assert!(stamp_push(r#"{"place":"atlantis"}"#, 8, 0.0).is_none());
    }
}
