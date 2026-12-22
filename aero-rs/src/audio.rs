//! The cabin's sound, as aero-3 (main.ts, cabin/media.ts): a low engine drone, or the operator's
//! playlist when the wall carries one (the tracks /admin uploaded, served at {origin}/media/<id>).
//! One pane makes the sound: the centre, or a lone pane. `--audio 0` for silence.
//!
//! ponytail: no audio library. The drone is a WAV written at start and looped by the system's
//! player (mpv, else ffplay), which also streams and decodes the playlist. No mixer, no ducking;
//! link an audio crate if the drone ever has to follow the ride or roll thunder.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const RATE: u32 = 22_050;
const LOOP_SEC: u32 = 20;

/// A loop of cabin drone: brown noise under two slow-beating engine tones, its ends crossfaded.
fn drone_wav() -> Vec<u8> {
    let n = (RATE * LOOP_SEC) as usize;
    let fade = RATE as usize; // 1 s
    let mut rng = crate::flight::Rng::new(0xca81 as f64);
    let mut brown = 0.0f64;
    let raw: Vec<f64> = (0..n + fade)
        .map(|i| {
            brown = (brown + (rng.next() - 0.5) * 0.08).clamp(-1.0, 1.0) * 0.998;
            let t = i as f64 / RATE as f64;
            let tau = std::f64::consts::TAU;
            0.75 * brown + 0.10 * (tau * 92.0 * t).sin() + 0.08 * (tau * 93.1 * t).sin() + 0.04 * (tau * 184.0 * t).sin()
        })
        .collect();
    let mut wav = Vec::with_capacity(44 + n * 2);
    let bytes = (n * 2) as u32;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    for v in [16u32, 1 | 1 << 16, RATE, RATE * 2, 2 | 16 << 16] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    for i in 0..n {
        // The tail past the loop's end fades in under the start, so the seam has no click.
        let s = if i < fade { let k = i as f64 / fade as f64; raw[i] * k + raw[n + i] * (1.0 - k) } else { raw[i] };
        wav.extend_from_slice(&(((s * 0.5).clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
    }
    wav
}

#[derive(Clone, Copy)]
enum Player {
    Mpv,
    Ffplay,
    /// Built-in macOS audio player so local Mac testing plays the cabin drone without extra installs.
    Afplay,
}

impl Player {
    /// Choose the best audio player: `mpv` -> `ffplay` -> `afplay` (local files only; `afplay`
    /// cannot open HTTP/HTTPS streams).
    fn detect(needs_network: bool) -> Option<Self> {
        let has = |bin: &str, flag: &str| Command::new(bin).arg(flag).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok();
        if has("mpv", "-version") {
            Some(Self::Mpv)
        } else if has("ffplay", "-version") {
            Some(Self::Ffplay)
        } else if !needs_network && cfg!(target_os = "macos") && has("afplay", "-h") {
            Some(Self::Afplay)
        } else {
            None
        }
    }

    fn command(self, src: &str, volume: f64, forever: bool) -> Command {
        let vol_pct = (volume.clamp(0.0, 1.0) * 100.0).round().to_string();
        let mut c = match self {
            Self::Mpv => {
                let mut cmd = Command::new("mpv");
                cmd.args(["--no-video", "--really-quiet", &format!("--volume={vol_pct}")]);
                if forever {
                    cmd.arg("--loop=inf");
                }
                cmd
            }
            Self::Ffplay => {
                let mut cmd = Command::new("ffplay");
                cmd.args(["-nodisp", "-loglevel", "quiet", "-autoexit", "-volume", &vol_pct]);
                if forever {
                    cmd.args(["-loop", "0"]);
                }
                cmd
            }
            Self::Afplay => {
                let mut cmd = Command::new("afplay");
                cmd.args(["-v", &format!("{:.2}", volume.clamp(0.0, 1.0))]);
                cmd
            }
        };
        c.arg(src).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    }
}

/// The sound while it lives: dropping it stops the player and removes any temporary drone WAV.
pub struct Sound {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    temp_wav: Option<std::path::PathBuf>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(path) = self.temp_wav.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Resolve a wall media item: full `http(s)://` URLs pass straight through; bare filenames
/// resolve against `{origin}/media/{id}`.
fn resolve_media_url(origin: Option<&str>, item: &str) -> String {
    if item.starts_with("http://") || item.starts_with("https://") {
        item.to_string()
    } else if let Some(o) = origin {
        format!("{}/media/{item}", o.trim_end_matches('/'))
    } else {
        item.to_string()
    }
}

/// If `url` is a web media page (YouTube, Vimeo, SoundCloud, Twitch) and `yt-dlp` is available,
/// resolve a direct stream URL for `ffplay` (or `mpv` without yt-dlp hook). Falls back to `url`.
fn resolve_web_stream(url: &str, audio_only: bool) -> String {
    let is_web_page = ["youtube.com/", "youtu.be/", "vimeo.com/", "soundcloud.com/", "twitch.tv/"]
        .iter()
        .any(|d| url.contains(d));
    if !is_web_page {
        return url.to_string();
    }
    let fmt = if audio_only { "bestaudio/best" } else { "best[ext=mp4]/best" };
    Command::new("yt-dlp")
        .args(["--no-playlist", "-f", fmt, "-g", url])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(str::trim).filter(|l| !l.is_empty()).map(String::from))
        .unwrap_or_else(|| url.to_string())
}

/// The drone, or the wall's playlist / internet radio stream round and round.
pub fn start(origin: Option<&str>, tracks: &[String], volume: f64) -> Option<Sound> {
    let mut temp_wav = None;
    let sources: Vec<String> = if !tracks.is_empty() {
        tracks.iter().map(|id| resolve_media_url(origin, id)).collect()
    } else {
        let path = std::env::temp_dir().join(format!("aero-rs-drone-{}.wav", std::process::id()));
        std::fs::File::create(&path).and_then(|mut f| f.write_all(&drone_wav())).ok()?;
        temp_wav = Some(path.clone());
        vec![path.to_string_lossy().into_owned()]
    };
    let needs_net = sources.iter().any(|s| s.starts_with("http://") || s.starts_with("https://"));
    let Some(player) = Player::detect(needs_net) else {
        eprintln!("aero-rs: no audio player available (install mpv or ffmpeg/ffplay)");
        if let Some(p) = temp_wav {
            let _ = std::fs::remove_file(p);
        }
        return None;
    };
    let forever = sources.len() == 1 && !matches!(player, Player::Afplay);
    let sound = Sound { stop: Arc::new(AtomicBool::new(false)), child: Arc::new(Mutex::new(None)), temp_wav };
    let (stop, child) = (sound.stop.clone(), sound.child.clone());
    std::thread::spawn(move || {
        for src in sources.iter().cycle() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let playable = if matches!(player, Player::Ffplay) { resolve_web_stream(src, true) } else { src.clone() };
            let Ok(c) = player.command(&playable, volume, forever).spawn() else { return };
            *child.lock().unwrap() = Some(c);
            // Poll, so Drop can take the child and kill it without waiting on this thread.
            loop {
                std::thread::sleep(std::time::Duration::from_millis(250));
                match child.lock().unwrap().as_mut().map(|c| c.try_wait()) {
                    Some(Ok(None)) => {}
                    _ => break,
                }
            }
            if !matches!(player, Player::Afplay) {
                // A player that dies at once must not spin: a breath between tracks.
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    });
    Some(sound)
}

/// Play a wall-pushed fullscreen video clip or internet stream (`{origin}/media/{id}` or `https://...`)
/// via `mpv` (preferred) or `ffplay` (fallback, e.g. on macOS).
pub fn start_video(origin: Option<&str>, id: &str, volume: f64, muted: bool) -> Option<Sound> {
    let has = |bin: &str| Command::new(bin).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok();
    let use_mpv = has("mpv");
    if !use_mpv && !has("ffplay") {
        eprintln!("aero-rs: cannot play video '{id}': neither mpv nor ffplay is installed");
        return None;
    }
    let raw_url = resolve_media_url(origin, id);
    let vol_pct = (volume.clamp(0.0, 1.0) * 100.0).round().to_string();
    let sound = Sound { stop: Arc::new(AtomicBool::new(false)), child: Arc::new(Mutex::new(None)), temp_wav: None };
    let (stop, child) = (sound.stop.clone(), sound.child.clone());
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let url = resolve_web_stream(&raw_url, false);
            let mut cmd = if use_mpv {
                let mut c = Command::new("mpv");
                c.args(["--fs", "--loop=inf", "--really-quiet", "--no-osc", "--no-osd-bar", &format!("--volume={vol_pct}")]);
                if muted {
                    c.arg("--mute=yes");
                }
                c.arg(&url);
                c
            } else {
                let mut c = Command::new("ffplay");
                c.args(["-fs", "-noborder", "-autoexit", "-loglevel", "quiet", "-volume", &vol_pct]);
                if muted {
                    c.arg("-an");
                }
                c.arg(&url);
                c
            };
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let Ok(c) = cmd.spawn() else { return };
            *child.lock().unwrap() = Some(c);
            loop {
                std::thread::sleep(std::time::Duration::from_millis(250));
                match child.lock().unwrap().as_mut().map(|c| c.try_wait()) {
                    Some(Ok(None)) => {}
                    _ => break,
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
    Some(sound)
}

#[cfg(test)]
mod tests {
    #[test]
    fn drone_is_a_wav_that_loops() {
        let w = super::drone_wav();
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(w.len(), 44 + (super::RATE * super::LOOP_SEC) as usize * 2);
        let s = |i: usize| i16::from_le_bytes([w[44 + 2 * i], w[45 + 2 * i]]) as i32;
        let n = (super::RATE * super::LOOP_SEC) as usize;
        // The last sample runs into the first without a step bigger than within the loop.
        let inside = (1..2000).map(|i| (s(i) - s(i - 1)).abs()).max().unwrap();
        assert!((s(0) - s(n - 1)).abs() <= inside * 2 + 200, "seam {} vs {}", (s(0) - s(n - 1)).abs(), inside);
    }
}
