//! Ultra-minimal native WiFi Assist for Raspberry Pi 5 appliances (`NetworkManager` / `nmcli`).
//!
//! Zero extra daemons (`no wifi-connect`, `no hostapd`, `no dnsmasq`, `no Node/Python`):
//! - Never blocks 60 FPS 3D flight at boot.
//! - **Venue WiFi Mode:** Connects to any office/home WiFi (`nmcli dev wifi connect`), cascading new
//!   credentials to follower Pis (`left`, `right`) first so all 3 panels hop networks together.
//! - **Own Cabin Network Mode (`Aero-Window` Hotspot, `10.42.0.1`):** Automatically activates if no
//!   network is reachable 25 s after boot (or on 1-click toggle in `/settings`), and acts as an
//!   automatic safety fallback if a new venue WiFi password fails — so the wall is never locked out.
//! - **Follower Self-Mesh (`aero-cabin-mesh`):** Follower Pis save `Aero-Window` at low autoconnect
//!   priority (`-10`) so in buildings with zero WiFi they join Center's hotspot automatically!

use serde_json::{json, Value};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const HOTSPOT_SSID: &str = "Aero-Window";
pub const HOTSPOT_PASS: &str = "aerowindow";
pub const HOTSPOT_IP: &str = "10.42.0.1";
const HOTSPOT_CON: &str = "aero-cabin-hotspot";
const MESH_CLIENT_CON: &str = "aero-cabin-mesh";

/// Set to `true` once any phone/laptop browser opens `/settings` while in Hotspot mode,
/// switching the on-glass QR from the WiFi Auto-Join QR to `http://10.42.0.1:3000`.
static HOTSPOT_BROWSER_SEEN: AtomicBool = AtomicBool::new(false);

pub fn mark_browser_seen() {
    HOTSPOT_BROWSER_SEEN.store(true, Ordering::Relaxed);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedNetwork {
    pub ssid: String,
    pub signal: u8,
    pub security: String,
    pub in_use: bool,
}

#[derive(Clone, Debug)]
pub struct WifiStatus {
    /// `"lan"` (connected to venue WiFi/Ethernet), `"hotspot"` (hosting own `Aero-Window` network),
    /// `"offline"` (no active connection yet), or `"host"` (macOS / non-nmcli dev workstation).
    pub mode: &'static str,
    pub ssid: Option<String>,
    pub ip: String,
    pub nmcli_available: bool,
}

/// Validate an IEEE 802.11 SSID (1..=32 UTF-8 bytes, no control characters or leading/trailing NULs).
pub fn validate_ssid(raw: &str) -> Option<String> {
    let s = raw.trim();
    let ok = (1..=32).contains(&s.len()) && s.chars().all(|c| !c.is_control());
    ok.then(|| s.to_string())
}

/// Validate a WPA/WPA2/WPA3 passphrase (`""` -> open network `Ok(None)`, otherwise `8..=63` printable ASCII).
pub fn validate_psk(raw: &str) -> Result<Option<String>, &'static str> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if !(8..=63).contains(&s.len()) {
        return Err("WiFi password must be 8–63 characters (or empty for an open network)");
    }
    if !s.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err("WiFi password must contain printable ASCII characters");
    }
    Ok(Some(s.to_string()))
}

/// Standard ZXing / Apple iOS / Android Camera WiFi Auto-Join QR payload (39 bytes for `Aero-Window`,
/// fitting cleanly inside `qr.rs` Version 3-L's 53-byte limit!).
pub fn wifi_join_qr_payload(ssid: &str, pass: &str) -> String {
    let esc = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if matches!(c, '\\' | ';' | ',' | ':' | '"') {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    if pass.is_empty() {
        format!("WIFI:T:nopass;S:{};;", esc(ssid))
    } else {
        format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(pass))
    }
}

/// Choose the smartest 29×29 on-glass QR payload (`<= 53` bytes):
/// - Normal Venue LAN: `http://<lan_ip>:<port>`
/// - Own-Network (`Aero-Window` Hotspot): alternates between `WIFI:T:WPA;S:Aero-Window;P:aerowindow;;`
///   (1-tap phone WiFi join!) and `http://10.42.0.1:3000` every 8 s until a phone opens `/settings`,
///   then locks onto `http://10.42.0.1:3000`.
pub fn smart_qr_target(port: u16, sec_tick: u64) -> String {
    let st = current_status();
    if st.mode == "hotspot" {
        if !HOTSPOT_BROWSER_SEEN.load(Ordering::Relaxed) && (sec_tick / 8).is_multiple_of(2) {
            return wifi_join_qr_payload(HOTSPOT_SSID, HOTSPOT_PASS);
        }
        return format!("http://{HOTSPOT_IP}:{port}");
    }
    format!("http://{}:{port}", st.ip)
}

fn has_nmcli() -> bool {
    cfg!(target_os = "linux") && std::path::Path::new("/usr/bin/nmcli").exists()
}

fn run_nmcli(args: &[&str], use_sudo: bool) -> Result<String, String> {
    if !has_nmcli() {
        return Err("nmcli is only available on Raspberry Pi / Linux NetworkManager".into());
    }
    let mut cmd = if use_sudo {
        let mut c = Command::new("sudo");
        c.arg("-n").arg("/usr/bin/nmcli");
        c
    } else {
        Command::new("/usr/bin/nmcli")
    };
    cmd.args(args);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let out_s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if !err.is_empty() { err } else { out_s })
    }
}

/// Inspect whether `wlan0` is actively associated with an external venue WiFi network (excluding our own hotspot).
pub fn has_active_venue_wifi() -> bool {
    if !has_nmcli() {
        return false;
    }
    if let Ok(active) = run_nmcli(&["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"], false) {
        for line in active.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if parts.len() >= 2 {
                let (name, ctype) = (parts[0], parts[1]);
                if ctype.contains("wireless") && name != HOTSPOT_CON && name != HOTSPOT_SSID {
                    return true;
                }
            }
        }
    }
    false
}

/// Inspect whether `wlan0` is currently hosting the `Aero-Window` (`10.42.0.1`) Cabin WiFi Server.
pub fn is_hosting_hotspot() -> bool {
    if !has_nmcli() {
        return false;
    }
    if let Ok(active) = run_nmcli(&["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"], false) {
        for line in active.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if !parts.is_empty() && parts[0] == HOTSPOT_CON {
                return true;
            }
        }
    }
    false
}

/// Inspect live WiFi / Hotspot / Ethernet state without spawning shell pipelines.
pub fn current_status() -> WifiStatus {
    let ip = crate::qr::local_lan_ip();
    if !has_nmcli() {
        return WifiStatus { mode: "host", ssid: None, ip, nmcli_available: false };
    }
    // Check `HOTSPOT_CON` across ALL active NM profiles first so Central hosting `Aero-Window` on `wlan0`
    // while `eth0` is also plugged in accurately reports `hotspot` (`10.42.0.1`)!
    if let Ok(active) = run_nmcli(&["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"], false) {
        if active.lines().any(|l| l.split(':').next() == Some(HOTSPOT_CON)) || ip.starts_with("10.42.0.") {
            return WifiStatus {
                mode: "hotspot",
                ssid: Some(HOTSPOT_SSID.to_string()),
                ip: HOTSPOT_IP.to_string(),
                nmcli_available: true,
            };
        }
        for line in active.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if parts.len() >= 2 {
                let (name, ctype) = (parts[0], parts[1]);
                if ctype.contains("wireless") {
                    return WifiStatus {
                        mode: "lan",
                        ssid: Some(name.to_string()),
                        ip,
                        nmcli_available: true,
                    };
                }
                if ctype.contains("ethernet") && ip != "127.0.0.1" {
                    return WifiStatus {
                        mode: "lan",
                        ssid: Some("Ethernet".to_string()),
                        ip,
                        nmcli_available: true,
                    };
                }
            }
        }
    }
    let mode = if ip.starts_with("10.42.0.") {
        "hotspot"
    } else if ip != "127.0.0.1" {
        "lan"
    } else {
        "offline"
    };
    WifiStatus {
        mode,
        ssid: (mode == "hotspot").then(|| HOTSPOT_SSID.to_string()),
        ip,
        nmcli_available: true,
    }
}

pub fn status_json() -> Value {
    let s = current_status();
    json!({
        "mode": s.mode,
        "ssid": s.ssid,
        "ip": s.ip,
        "nmcli": s.nmcli_available,
        "hotspotSsid": HOTSPOT_SSID,
        "hotspotPass": HOTSPOT_PASS,
        "hotspotIp": HOTSPOT_IP,
        "joinQr": wifi_join_qr_payload(HOTSPOT_SSID, HOTSPOT_PASS),
    })
}

/// Parse `nmcli -t -f IN-USE,SIGNAL,SECURITY,SSID dev wifi list` output, deduplicating by strongest SSID.
pub fn parse_nmcli_scan(raw: &str) -> Vec<ScannedNetwork> {
    let mut best: Vec<ScannedNetwork> = Vec::new();
    for line in raw.lines() {
        // Format: `*:88:WPA2:Office-WiFi` (note: SSID itself may contain escaped `\:`!)
        let mut it = line.splitn(4, ':');
        let (Some(in_use_s), Some(sig_s), Some(sec_s), Some(ssid_raw)) = (it.next(), it.next(), it.next(), it.next()) else {
            continue;
        };
        let ssid_unesc = ssid_raw.replace("\\:", ":").replace("\\\\", "\\");
        let Some(ssid) = validate_ssid(&ssid_unesc) else { continue };
        if ssid == HOTSPOT_SSID {
            continue;
        }
        let signal = sig_s.trim().parse::<u8>().unwrap_or(0).min(100);
        let in_use = in_use_s.trim() == "*";
        let security = sec_s.trim().to_string();
        if let Some(existing) = best.iter_mut().find(|n| n.ssid == ssid) {
            existing.in_use |= in_use;
            if signal > existing.signal {
                existing.signal = signal;
            }
            if existing.security.is_empty() && !security.is_empty() {
                existing.security = security;
            }
        } else {
            best.push(ScannedNetwork { ssid, signal, security, in_use });
        }
    }
    best.sort_by(|a, b| b.in_use.cmp(&a.in_use).then_with(|| b.signal.cmp(&a.signal)));
    best
}

pub fn scan_networks() -> Result<Vec<ScannedNetwork>, String> {
    if !has_nmcli() {
        return Ok(vec![]);
    }
    let raw = run_nmcli(&["-t", "-f", "IN-USE,SIGNAL,SECURITY,SSID", "dev", "wifi", "list", "--rescan", "auto"], false)?;
    Ok(parse_nmcli_scan(&raw))
}

/// Start or switch to Center Pi's self-contained `Aero-Window` (`10.42.0.1`) WiFi Hotspot.
pub fn start_own_hotspot() -> Result<String, String> {
    HOTSPOT_BROWSER_SEEN.store(false, Ordering::Relaxed);
    if !has_nmcli() {
        return Err("Hotspot creation requires Raspberry Pi NetworkManager (nmcli)".into());
    }
    // Remove stale hotspot profile if present, then bring up fresh shared AP on `10.42.0.1/24`.
    let _ = run_nmcli(&["connection", "delete", HOTSPOT_CON], true);
    run_nmcli(
        &[
            "dev",
            "wifi",
            "hotspot",
            "ifname",
            "wlan0",
            "con-name",
            HOTSPOT_CON,
            "ssid",
            HOTSPOT_SSID,
            "password",
            HOTSPOT_PASS,
        ],
        true,
    )?;
    let _ = run_nmcli(&["connection", "modify", HOTSPOT_CON, "ipv4.addresses", "10.42.0.1/24"], true);
    let _ = run_nmcli(&["connection", "up", HOTSPOT_CON], true);
    eprintln!("aero-rs: started own cabin WiFi network '{HOTSPOT_SSID}' at http://{HOTSPOT_IP}:3000");
    Ok(format!("Hosting '{HOTSPOT_SSID}' at http://{HOTSPOT_IP}:3000"))
}

/// Connect to a venue WiFi network; if association fails on a Center Lead Pi, automatically
/// restores `Aero-Window` (`10.42.0.1`) hotspot so the user is never locked out!
pub fn connect_venue_wifi(ssid: &str, psk: Option<&str>, fallback_to_hotspot: bool) -> Result<String, String> {
    let valid_ssid = validate_ssid(ssid).ok_or_else(|| "Invalid WiFi SSID".to_string())?;
    if !has_nmcli() {
        return Err("WiFi switching requires Raspberry Pi NetworkManager (nmcli)".into());
    }
    // Tear down temporary hotspot first so `wlan0` can associate in station mode.
    let _ = run_nmcli(&["connection", "down", HOTSPOT_CON], true);
    let _ = run_nmcli(&["dev", "wifi", "rescan"], true);
    std::thread::sleep(Duration::from_millis(800));

    let res = if let Some(pass) = psk {
        run_nmcli(&["--wait", "20", "dev", "wifi", "connect", &valid_ssid, "password", pass, "ifname", "wlan0"], true)
    } else {
        run_nmcli(&["--wait", "20", "dev", "wifi", "connect", &valid_ssid, "ifname", "wlan0"], true)
    };

    match res {
        Ok(_) => {
            std::thread::sleep(Duration::from_millis(600));
            let ip = crate::qr::local_lan_ip();
            eprintln!("aero-rs: joined WiFi '{valid_ssid}' (IP {ip})");
            Ok(format!("Connected to '{valid_ssid}' ({ip})"))
        }
        Err(e) => {
            eprintln!("aero-rs: failed to join WiFi '{valid_ssid}' ({e})");
            if fallback_to_hotspot {
                let _ = start_own_hotspot();
                Err(format!("Could not join '{valid_ssid}' — restored '{HOTSPOT_SSID}' hotspot ({HOTSPOT_IP})"))
            } else {
                Err(format!("Could not join '{valid_ssid}': {e}"))
            }
        }
    }
}

/// Ensure follower Pis (`left`, `right`) always have `Aero-Window` saved as a low-priority (`-10`)
/// fallback profile so in any venue without WiFi they auto-join Center Pi's `10.42.0.1` hotspot!
pub fn ensure_follower_mesh_fallback() {
    if !has_nmcli() {
        return;
    }
    let exists = run_nmcli(&["-t", "-f", "NAME", "connection", "show"], false)
        .map(|s| s.lines().any(|l| l.trim() == MESH_CLIENT_CON))
        .unwrap_or(false);
    if !exists {
        let _ = run_nmcli(
            &[
                "connection",
                "add",
                "type",
                "wifi",
                "ifname",
                "wlan0",
                "con-name",
                MESH_CLIENT_CON,
                "ssid",
                HOTSPOT_SSID,
                "wifi-sec.key-mgmt",
                "wpa-psk",
                "wifi-sec.psk",
                HOTSPOT_PASS,
                "connection.autoconnect",
                "yes",
                "connection.autoconnect-priority",
                "-10",
            ],
            true,
        );
        eprintln!("aero-rs: seeded '{HOTSPOT_SSID}' fallback mesh profile (priority -10)");
    }
}

/// Actively connect a follower Pi (`left` / `right`) to Central's `Aero-Window` (`10.42.0.1`) WiFi Server
/// whenever the follower has no active network connection!
pub fn try_join_central_mesh() {
    if !has_nmcli() {
        return;
    }
    // Never run hotspot on a follower Pi!
    if is_hosting_hotspot() {
        let _ = run_nmcli(&["connection", "down", HOTSPOT_CON], true);
        let _ = run_nmcli(&["connection", "delete", HOTSPOT_CON], true);
    }
    ensure_follower_mesh_fallback();
    let st = current_status();
    if st.mode == "offline" {
        let _ = run_nmcli(&["dev", "wifi", "rescan", "ifname", "wlan0"], true);
        std::thread::sleep(Duration::from_millis(900));
        if run_nmcli(&["--wait", "12", "connection", "up", MESH_CLIENT_CON], true).is_ok() {
            eprintln!("aero-rs: follower auto-joined Central WiFi server '{HOTSPOT_SSID}' (10.42.0.1)");
        }
    }
}

/// Apply WiFi role transitions live when `screenPosition` changes in `/settings`:
/// - `"center"`: creates Central's `Aero-Window` (`10.42.0.1`) WiFi Server on `wlan0` if not on a venue WiFi!
/// - `"left"` | `"right"`: tears down any local hotspot and auto-finds Central's `Aero-Window` WiFi Server!
pub fn apply_role_network(role: &str) {
    if !has_nmcli() {
        return;
    }
    let role_s = role.to_string();
    std::thread::spawn(move || {
        match role_s.as_str() {
            "center" if !has_active_venue_wifi() && !is_hosting_hotspot() => {
                eprintln!("aero-rs: Central screen position active — starting '{HOTSPOT_SSID}' WiFi server (10.42.0.1)…");
                let _ = start_own_hotspot();
            }
            "left" | "right" => {
                try_join_central_mesh();
            }
            _ => {}
        }
    });
}

/// Background boot WiFi Assist & 3-Pi Auto-Mesh (never blocks 60 FPS startup):
/// - **Central Pi (`role == "center"`)**: waits 8 s for any saved Venue WiFi on `wlan0`; if `wlan0` is free
///   (even if `eth0` wired LAN is connected!), automatically creates the `Aero-Window` (`10.42.0.1:3000`)
///   Cabin WiFi Server so Left & Right Pis auto-discover and connect wirelessly with zero router!
/// - **Left / Right Follower Pis (`"left" | "right"`)**: continuously auto-finds & joins Central's `Aero-Window`
///   server whenever disconnected from LAN/WiFi!
/// - **Solo Pi (`"solo"`)**: waits 22 s and starts `Aero-Window` hotspot only if completely offline.
pub fn spawn_boot_assist(role: &str) {
    if !has_nmcli() {
        return;
    }
    let role_s = role.to_string();
    std::thread::spawn(move || {
        match role_s.as_str() {
            "left" | "right" => {
                loop {
                    try_join_central_mesh();
                    std::thread::sleep(Duration::from_secs(14));
                }
            }
            "center" => {
                let deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < deadline {
                    if has_active_venue_wifi() || is_hosting_hotspot() {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
                if !has_active_venue_wifi() && !is_hosting_hotspot() {
                    eprintln!("aero-rs: Central Pi wlan0 free after 8s — creating '{HOTSPOT_SSID}' WiFi server (http://{HOTSPOT_IP}:3000)…");
                    let _ = start_own_hotspot();
                }
            }
            _ => {
                let deadline = Instant::now() + Duration::from_secs(22);
                while Instant::now() < deadline {
                    let st = current_status();
                    if st.mode == "lan" || st.mode == "hotspot" {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
                if current_status().mode == "offline" {
                    eprintln!("aero-rs: solo Pi offline after 22s — activating '{HOTSPOT_SSID}' hotspot…");
                    let _ = start_own_hotspot();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ssid_and_psk_and_formats_wifi_qr() {
        assert_eq!(validate_ssid("  Office Guest 5G  ").as_deref(), Some("Office Guest 5G"));
        assert_eq!(validate_ssid(""), None);
        assert_eq!(validate_ssid("a".repeat(33).as_str()), None);
        assert_eq!(validate_ssid("bad\nssid"), None);

        assert_eq!(validate_psk(""), Ok(None));
        assert!(validate_psk("short").is_err());
        assert_eq!(validate_psk("aerowindow"), Ok(Some("aerowindow".into())));

        let qr = wifi_join_qr_payload(HOTSPOT_SSID, HOTSPOT_PASS);
        assert_eq!(qr, "WIFI:T:WPA;S:Aero-Window;P:aerowindow;;");
        assert!(qr.len() <= 53, "WiFi QR must fit Version 3-L (<=53 bytes), got {}", qr.len());
        assert!(crate::qr::encode_uniform(&qr, true).is_some(), "WiFi QR must encode cleanly");
    }

    #[test]
    fn parses_and_deduplicates_nmcli_scan_lines() {
        let sample = "\
 :62:WPA2:Zyeta-Studio
*:88:WPA2 WPA3:Zyeta-Studio
 :74:WPA2:Cafe\\:Guest
 :91:WPA2:Aero-Window
 :45::Lobby-Free
";
        let list = parse_nmcli_scan(sample);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].ssid, "Zyeta-Studio");
        assert!(list[0].in_use);
        assert_eq!(list[0].signal, 88);
        assert_eq!(list[1].ssid, "Cafe:Guest");
        assert_eq!(list[2].ssid, "Lobby-Free");
    }
}
