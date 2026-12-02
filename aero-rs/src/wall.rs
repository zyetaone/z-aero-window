//! aero-3's wall (ops/wall.ts), followed: one Pi's server holds what the operator pushed, every
//! pane polls `{origin}/api/wall` every 5 s, and a new version changes over on its `applyAt`
//! second, so three panes switch together without talking frame by frame.
//!
//! Used: place, weather, clock, alt, the street/building/far/haze gains and mode (blind and
//! standby both draw black: aero-rs has no blind yet), the audio playlist and its volume. Checked
//! but ignored: scale, glow (no bloom) and the video clip. A push with any field out of range is ignored whole, as
//! parsePush drops it. LAN only: plain http, no TLS, no redirects.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const POLL: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(2);
/// main.ts MAX_WAIT_MS: a push never waits more than LEAD_SEC + 5 s, whatever its applyAt says.
pub const MAX_WAIT_SEC: f64 = 15.0;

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
    /// "blind" or "standby": nothing drawn.
    pub mode: Option<String>,
    /// The operator's playlist (media ids under {origin}/media/) and the cabin's volume, 0..1.
    pub audio: Vec<String>,
    pub volume: Option<f64>,
}

/// A number in [min, max], None for null or missing, Err for anything else (parseGain).
fn num(v: Option<&Value>, min: f64, max: f64) -> Result<Option<f64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && (min..=max).contains(x)).map(Some).ok_or(()),
        _ => Err(()),
    }
}

/// wall.ts MEDIA_ID: /^[A-Za-z0-9][A-Za-z0-9._%-]{0,63}$/, or null.
fn media_id(v: Option<&Value>) -> Result<(), ()> {
    match v {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) => {
            let b = s.as_bytes();
            let ok = (1..=64).contains(&b.len()) && b[0].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || b"._%-".contains(c));
            ok.then_some(()).ok_or(())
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
    let media = obj(f("media")).ok()?;
    let audio = match media.and_then(|m| m.get("audio")) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) if a.len() <= 8 => {
            a.iter().try_for_each(|t| if t.is_null() { Err(()) } else { media_id(Some(t)) }).ok()?;
            a.iter().filter_map(|t| t.as_str().map(String::from)).collect()
        }
        _ => return None,
    };
    media_id(media.and_then(|m| m.get("video"))).ok()?;
    num(f("scale"), 1.0, 3.0).ok()?;
    num(g("glow"), 0.0, 1.0).ok()?;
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
        mode: name(f("mode"), |s| s == "blind" || s == "standby").ok()?,
        audio,
        volume: num(g("volume"), 0.0, 1.0).ok()?,
    })
}

/// GET {origin}/api/wall over plain HTTP/1.0, 2 s to connect and per read. None on any failure.
fn get(origin: &str) -> Option<String> {
    let host = origin.strip_prefix("http://")?.trim_end_matches('/');
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect_timeout(&addr.to_socket_addrs().ok()?.next()?, TIMEOUT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    write!(s, "GET /api/wall HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.take(64 * 1024).read_to_string(&mut buf).ok()?;
    let (head, body) = buf.split_once("\r\n\r\n")?;
    // HTTP/1.0 gets a plain body; a chunked one would not parse, and is dropped as a failed poll.
    (head.split(' ').nth(1) == Some("200") && !head.to_ascii_lowercase().contains("chunked")).then(|| body.to_string())
}

/// POST a short text body to a local server's route (the kiosk's /api/fps and /api/error). Best effort.
pub fn post(origin: &str, path: &str, body: &str) -> Option<()> {
    let host = origin.strip_prefix("http://")?.trim_end_matches('/');
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let mut s = TcpStream::connect_timeout(&addr.to_socket_addrs().ok()?.next()?, TIMEOUT).ok()?;
    s.set_read_timeout(Some(TIMEOUT)).ok()?;
    s.set_write_timeout(Some(TIMEOUT)).ok()?;
    write!(s, "POST {path} HTTP/1.0\r\nHost: {host}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok()?;
    let mut buf = [0u8; 64];
    s.read(&mut buf).ok().map(|_| ())
}

/// The wall now, with main.ts's three tries at boot; None if it can't be had.
pub fn fetch(origin: &str) -> Option<Wall> {
    (0..3).find_map(|_| get(origin).and_then(|b| parse(&b)))
}

/// Every new version of the wall after `seen`, from a thread polling every 5 s.
pub fn follow(origin: String, mut seen: f64) -> Receiver<Wall> {
    let (tx, rx) = channel();
    std::thread::spawn(move || loop {
        std::thread::sleep(POLL);
        if let Some(w) = get(&origin).and_then(|b| parse(&b)).filter(|w| w.version != seen) {
            seen = w.version;
            if tx.send(w).is_err() {
                return;
            }
        }
    });
    rx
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
        // A wall stored before gains and media existed still parses (main.ts's `?.`).
        assert_eq!(parse(r#"{"version":1,"applyAt":0}"#).unwrap().place, None);
        // Any field out of range drops the whole push, as parsePush does.
        for bad in [
            r#"{"version":1,"applyAt":0,"place":"atlantis"}"#,
            r#"{"version":1,"applyAt":0,"weather":"snow"}"#,
            r#"{"version":1,"applyAt":0,"clock":25}"#,
            r#"{"version":1,"applyAt":0,"alt":100}"#,
            r#"{"version":1,"applyAt":0,"scale":4}"#,
            r#"{"version":1,"applyAt":0,"gains":{"street":3}}"#,
            r#"{"version":1,"applyAt":0,"gains":[]}"#,
            r#"{"version":1,"applyAt":0,"media":{"audio":["../etc"]}}"#,
            r#"{"version":1,"applyAt":0,"mode":"party"}"#,
            r#"{"applyAt":0}"#,
            r#"[1]"#,
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
