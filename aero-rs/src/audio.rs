//! Dynamic flight-reactive stereo cabin soundscape, internet/LAN music player, and in-glass
//! `ffmpeg` -> `wgpu` RGBA video frame streamer (zero external Cargo audio/video crates).
//!
//! Three capabilities:
//! 1. **Live Dynamic Cabin Soundscape (`CabinControl` + `start_cabin`)**:
//!    Real-time 24 kHz stereo PCM DSP synthesizer piped to `mpv` / `ffplay` / `aplay`:
//!    - Altitude-coupled resonant Chamberlin SVF jet rumble (235 Hz low skyline -> 118 Hz high cruise)
//!    - Climb/descent-reactive twin-engine N1/N2 rotor harmonics with organic slow phase drift
//!    - Banking & turbulence stereo boundary-layer airflow swell across the acrylic window
//!    - Weather-coupled gusting rain wash + stochastic raindrop glass ticks (muffled when blind lowers!)
//!    - Rolling stereo sub-bass thunder rumbles triggered by live storm lightning bolts
//!    - Warm two-tone commercial airliner "Hi-Lo" cabin arrival chime (`D5 -> Bb4`)
//! 2. **Music / Radio Stream & Playlist Player (`start_music`)**:
//!    Plays uploaded tracks (`{origin}/media/<id>`), internet radio (MP3/AAC/HLS), or `yt-dlp` streams.
//!    Can run standalone or alongside ducked live cabin ambience (`gains.ambience`).
//! 3. **In-Glass & 3-Window Panoramic `wgpu` Video Streamer (`VideoStream`)**:
//!    Decodes uploaded videos, internet MP4/HLS `.m3u8`, or YouTube URLs via `ffmpeg` raw RGBA pipe
//!    (`1280×720` @ 30 fps) straight into a `wgpu::Texture` inside `shader.wgsl` (with synced audio),
//!    so video plays natively behind the cabin window glass, across all 3 triptych/wall displays,
//!    or borderless in Projection Surface mode without spawning a focus-stealing OS popup window.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Lock-free child PID table so POSIX signal handlers (`SIGINT`, `SIGTERM`, `SIGHUP`)
/// and clean shutdowns can terminate every spawned `ffplay`/`mpv`/`ffmpeg` subprocess
/// immediately without heap allocation or deadlocks.
const MAX_TRACKED_PIDS: usize = 16;
static TRACKED_PIDS: [AtomicU32; MAX_TRACKED_PIDS] = [const { AtomicU32::new(0) }; MAX_TRACKED_PIDS];

fn register_child_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    for slot in &TRACKED_PIDS {
        if slot.compare_exchange(0, pid, Ordering::SeqCst, Ordering::Relaxed).is_ok() {
            return;
        }
    }
}

fn unregister_child_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    for slot in &TRACKED_PIDS {
        let _ = slot.compare_exchange(pid, 0, Ordering::SeqCst, Ordering::Relaxed);
    }
}

fn kill_pid_and_group(pid: u32) {
    #[cfg(unix)]
    if pid > 1 {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let p = pid as i32;
        unsafe {
            // Negative PID kills the child's entire process group (e.g. wrapper + mpv/ffplay/ffmpeg).
            let _ = kill(-p, SIGKILL);
            let _ = kill(p, SIGKILL);
        }
    }
}

/// Immediately terminate all tracked audio/video subprocesses (safe to call on shutdown, `atexit`, or signal).
pub fn kill_all_children() {
    for slot in &TRACKED_PIDS {
        let pid = slot.swap(0, Ordering::SeqCst);
        if pid > 1 {
            kill_pid_and_group(pid);
        }
    }
}

/// Configure a child `Command` in its own process group and bind its lifetime to this `aero-rs` process
/// (via Linux `PR_SET_PDEATHSIG` or macOS parent-PID watchdog when `needs_parent_watchdog` is true).
fn spawn_supervised(mut cmd: Command, needs_parent_watchdog: bool) -> std::io::Result<Child> {
    #[cfg(target_os = "macos")]
    if needs_parent_watchdog {
        let ppid = std::process::id().to_string();
        let prog = cmd.get_program().to_os_string();
        let args: Vec<std::ffi::OsString> = cmd.get_args().map(std::ffi::OsStr::to_os_string).collect();
        let mut wrapped = Command::new("/bin/sh");
        wrapped.args([
            "-c",
            "ppid=$1; shift; \"$@\" & c=$!; while kill -0 \"$ppid\" 2>/dev/null && kill -0 \"$c\" 2>/dev/null; do sleep 0.5; done; kill -9 \"$c\" 2>/dev/null; wait \"$c\" 2>/dev/null",
            "sh",
            &ppid,
        ]);
        wrapped.arg(prog).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd = wrapped;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = needs_parent_watchdog;

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            let expected_ppid = std::process::id() as i32;
            unsafe {
                cmd.pre_exec(move || {
                    unsafe extern "C" {
                        fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
                        fn getppid() -> i32;
                        fn _exit(code: i32) -> !;
                    }
                    const PR_SET_PDEATHSIG: i32 = 1;
                    const SIGKILL: usize = 9;
                    let _ = prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0);
                    if getppid() != expected_ppid {
                        _exit(1);
                    }
                    Ok(())
                });
            }
        }
    }
    let child = cmd.spawn()?;
    register_child_pid(child.id());
    Ok(child)
}

/// Install C `atexit` + POSIX `SIGINT`/`SIGTERM`/`SIGHUP` handlers so closing the window, pressing
/// macOS `⌘Q` (`[NSApplication terminate:]` -> `exit(0)`), or killing the terminal NEVER leaves an
/// orphaned `ffplay`/`mpv`/`ffmpeg` process playing sound in the background.
pub fn install_signal_handlers() {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
            fn atexit(cb: extern "C" fn()) -> i32;
            fn _exit(code: i32) -> !;
        }
        extern "C" fn on_terminate(sig: i32) {
            kill_all_children();
            unsafe { _exit(128 + sig) };
        }
        extern "C" fn on_exit_cleanup() {
            kill_all_children();
        }
        const SIGHUP: i32 = 1;
        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;
        unsafe {
            let _ = atexit(on_exit_cleanup);
            signal(SIGHUP, on_terminate);
            signal(SIGINT, on_terminate);
            signal(SIGTERM, on_terminate);
        }
    }
}

/// Clean up stale fallback `aero-rs-drone-<pid>.wav` files left behind by crashed older runs.
pub fn cleanup_stale_drone_wavs() {
    let tmp = std::env::temp_dir();
    let my_pid = std::process::id();
    let Ok(rd) = std::fs::read_dir(&tmp) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(pid_str) = s.strip_prefix("aero-rs-drone-").and_then(|r| r.strip_suffix(".wav")) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else { continue };
        if pid == my_pid {
            continue;
        }
        #[cfg(unix)]
        let alive = {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe { kill(pid as i32, 0) == 0 }
        };
        #[cfg(not(unix))]
        let alive = false;
        if !alive {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

const RATE: u32 = 22_050;
const LOOP_SEC: u32 = 20;
const SYNTH_RATE: u32 = 24_000;
const BLOCK_FRAMES: usize = 960; // 40 ms at 24 kHz

pub const VIDEO_W: u32 = 1920;
pub const VIDEO_H: u32 = 1080;
const VIDEO_FRAME_BYTES: usize = (VIDEO_W as usize) * (VIDEO_H as usize) * 4;

/// Live flight & cabin parameters updated by the render loop to drive real-time cabin synthesis.
#[derive(Clone, Copy, Debug)]
pub struct CabinParams {
    pub alt_agl_m: f32,
    pub climb_mps: f32,
    pub bank_rad: f32,
    pub turbulence: f32,
    pub rain: f32,
    pub bolt: f32,
    pub blind: f32,
    pub volume: f32,
    pub chime_seq: u32,
}

impl Default for CabinParams {
    fn default() -> Self {
        Self {
            alt_agl_m: 1_800.0,
            climb_mps: 0.0,
            bank_rad: 0.0,
            turbulence: 0.25,
            rain: 0.0,
            bolt: 0.0,
            blind: 0.0,
            volume: 0.6,
            chime_seq: 0,
        }
    }
}

/// Shared handle allowing the 120 fps render loop to steer the 24 kHz cabin synthesizer thread.
#[derive(Clone)]
pub struct CabinControl {
    inner: Arc<Mutex<CabinParams>>,
}

impl CabinControl {
    pub fn new(volume: f32) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CabinParams { volume, ..CabinParams::default() })),
        }
    }

    pub fn update(&self, p: CabinParams) {
        if let Ok(mut g) = self.inner.try_lock() {
            *g = p;
        }
    }

    fn snapshot(&self) -> CabinParams {
        self.inner.lock().map(|g| *g).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Default)]
struct Svf {
    low: f32,
    band: f32,
}

impl Svf {
    #[inline]
    fn step(&mut self, input: f32, f: f32, q_damp: f32) -> (f32, f32, f32) {
        self.low += f * self.band;
        let high = input - self.low - q_damp * self.band;
        self.band += f * high;
        // Soft guard against denormals or extreme resonance spikes
        self.low = self.low.clamp(-4.0, 4.0);
        self.band = self.band.clamp(-4.0, 4.0);
        (self.low, self.band, high)
    }
}

/// Stateful stereo DSP synthesizer for the pressurized aircraft cabin, engines, weather & chime.
pub struct CabinSynth {
    rng_l: u64,
    rng_r: u64,
    t: f64,
    eng_l: Svf,
    eng_r: Svf,
    wind_l: Svf,
    wind_r: Svf,
    rain_l: Svf,
    rain_r: Svf,
    thun_l: Svf,
    thun_r: Svf,
    phase_e1: f64,
    phase_e2: f64,
    // Smoothed continuous controls
    s_vol: f32,
    s_cutoff_hz: f32,
    s_climb: f32,
    s_bank: f32,
    s_rain: f32,
    s_blind: f32,
    // Stochastic raindrop ticks on glass (remaining decay, freq rad/sample, phase)
    drop_l: (f32, f32, f32),
    drop_r: (f32, f32, f32),
    // Delayed & rolling storm thunder state
    prev_bolt: f32,
    thunder_delay_s: f32,
    thunder_env: f32,
    thunder_tail: f32,
    // Two-tone cabin chime state
    seen_chime: u32,
    chime_age_s: Option<f32>,
}

impl CabinSynth {
    pub fn new(initial_vol: f32) -> Self {
        Self {
            rng_l: 0x9E37_79B9_7F4A_7C15,
            rng_r: 0xBF58_476D_1CE4_E5B9,
            t: 0.0,
            eng_l: Svf::default(),
            eng_r: Svf::default(),
            wind_l: Svf::default(),
            wind_r: Svf::default(),
            rain_l: Svf::default(),
            rain_r: Svf::default(),
            thun_l: Svf::default(),
            thun_r: Svf::default(),
            phase_e1: 0.0,
            phase_e2: 0.37,
            s_vol: initial_vol.clamp(0.0, 1.0),
            s_cutoff_hz: 175.0,
            s_climb: 0.0,
            s_bank: 0.0,
            s_rain: 0.0,
            s_blind: 0.0,
            drop_l: (0.0, 0.85, 0.0),
            drop_r: (0.0, 0.98, 0.0),
            prev_bolt: 0.0,
            thunder_delay_s: -1.0,
            thunder_env: 0.0,
            thunder_tail: 0.0,
            seen_chime: 0,
            chime_age_s: None,
        }
    }

    #[inline]
    fn white(state: &mut u64) -> f32 {
        let mut x = *state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *state = x;
        let u = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as i32;
        (u as f32 / 8_388_608.0) - 1.0
    }

    /// Render `frames` stereo sample pairs (`L, R` interleaved `i16`) into `out`.
    pub fn render_block(&mut self, p: &CabinParams, frames: usize, out: &mut Vec<i16>) {
        out.clear();
        out.reserve(frames * 2);
        let dt = 1.0 / SYNTH_RATE as f64;
        let dt_f = dt as f32;
        let tau = std::f64::consts::TAU;

        // Rising edge on storm lightning flash -> queue acoustic thunder arrival (0.25..0.85s delay)
        if p.bolt > 0.65 && self.prev_bolt <= 0.65 && self.thunder_tail < 0.25 && self.thunder_delay_s < 0.0 {
            let jitter = (Self::white(&mut self.rng_l) * 0.5 + 0.5).clamp(0.0, 1.0);
            self.thunder_delay_s = 0.20 + 0.55 * jitter;
        }
        self.prev_bolt = p.bolt;

        // Trigger warm Hi-Lo cabin chime on destination arrival / sequence bump
        if p.chime_seq != self.seen_chime {
            self.seen_chime = p.chime_seq;
            self.chime_age_s = Some(0.0);
        }

        // Altitude -> resonant lowpass cutoff (aero-1 curve: 235 Hz low skyline -> 115 Hz high cruise)
        let alt_norm = (p.alt_agl_m / 7_500.0).clamp(0.0, 1.0);
        let target_cutoff = 235.0 - 120.0 * alt_norm + p.climb_mps.clamp(-15.0, 15.0) * 1.6;
        let target_vol = if p.volume.is_finite() { p.volume.clamp(0.0, 1.0) } else { 0.0 };

        for _ in 0..frames {
            self.t += dt;
            // Smooth parameters (~90 ms time constant, click-free)
            let k = 0.00045f32;
            self.s_vol += (target_vol - self.s_vol) * k;
            self.s_cutoff_hz += (target_cutoff - self.s_cutoff_hz) * k;
            self.s_climb += (p.climb_mps.clamp(-20.0, 20.0) - self.s_climb) * (k * 0.5);
            self.s_bank += (p.bank_rad.clamp(-0.4, 0.4) - self.s_bank) * k;
            self.s_rain += (p.rain.clamp(0.0, 1.0) - self.s_rain) * k;
            self.s_blind += (p.blind.clamp(0.0, 1.0) - self.s_blind) * k;

            let wl = Self::white(&mut self.rng_l);
            let wr = Self::white(&mut self.rng_r);

            // 1. Slow organic cabin pressurization & throttle breath (never a static flat hum!)
            let breath_slow = (self.t * 0.19).sin() as f32 * 0.08 + (self.t * 0.071).cos() as f32 * 0.06;
            let cutoff = (self.s_cutoff_hz * (1.0 + breath_slow)).clamp(95.0, 340.0);
            let f_eng = (2.0 * (std::f32::consts::PI * cutoff / SYNTH_RATE as f32).sin()).clamp(0.01, 0.45);
            let (rumble_l, _, _) = self.eng_l.step(wl, f_eng, 0.72);
            let (rumble_r, _, _) = self.eng_r.step(wr, f_eng * 0.985, 0.72);

            // 2. Twin-engine N1/N2 turbine harmonics (pitch & fan richness glide with climb & slow trim)
            let spool_hz = 89.5 + (self.s_climb as f64) * 0.48 + 1.8 * (self.t * 0.053).sin();
            let detune_hz = 1.12 + 0.42 * (self.t * 0.089).cos();
            self.phase_e1 = (self.phase_e1 + spool_hz * dt).fract();
            self.phase_e2 = (self.phase_e2 + (spool_hz + detune_hz) * dt).fract();
            let thrust = (1.0 + (self.s_climb * 0.025).clamp(-0.22, 0.35)) * (0.92 + 0.08 * (self.t * 0.14).sin() as f32);
            let fan_2x = (0.026 + 0.016 * (self.s_climb / 15.0).clamp(0.0, 1.0)) * (tau * 2.0 * self.phase_e1).sin() as f32;
            let tone_l = (0.085 * (tau * self.phase_e1).sin() as f32 + 0.055 * (tau * self.phase_e2).sin() as f32 + fan_2x) * thrust;
            let tone_r = (0.055 * (tau * self.phase_e1).sin() as f32 + 0.085 * (tau * self.phase_e2).sin() as f32 + fan_2x) * thrust;

            // 3. Aerodynamic window boundary-layer airflow (swells on bank/turbulence, muffled by blind)
            let window_open = 1.0 - 0.62 * self.s_blind;
            let gust_air = 0.55 + 0.45 * ((self.t * 0.27).sin() * (self.t * 0.11 + 1.3).cos()) as f32;
            let bank_amt = (self.s_bank.abs() * 2.4).clamp(0.0, 0.85);
            let air_gain = (0.065 + 0.075 * bank_amt + 0.04 * p.turbulence.clamp(0.0, 1.0) * gust_air) * window_open;
            let (_, band_wl, _) = self.wind_l.step(wl, 0.125, 0.95); // ~480 Hz wide rush
            let (_, band_wr, _) = self.wind_r.step(wr, 0.132, 0.95);
            let pan = (self.s_bank * 1.1).clamp(-0.35, 0.35);
            let air_l = band_wl * air_gain * (1.0 - pan);
            let air_r = band_wr * air_gain * (1.0 + pan);

            // 4. Weather: subtle muffled rain wash + gentle occasional droplet ticks on double-pane cabin acrylic
            let (mut rain_out_l, mut rain_out_r) = (0.0f32, 0.0f32);
            if self.s_rain > 0.003 {
                let rain_gust = 0.58 + 0.42 * ((self.t * 0.37).sin() * 0.6 + (self.t * 0.81).cos() * 0.4) as f32;
                let (_, rl, _) = self.rain_l.step(wl, 0.34, 1.25); // ~1.35 kHz warm muffled fuselage wash
                let (_, rr, _) = self.rain_r.step(wr, 0.36, 1.25);
                let rg = self.s_rain * rain_gust * 0.065 * window_open;
                // Gentle, sparse individual droplet ticks against the outer pane
                if self.drop_l.0 < 0.001 && Self::white(&mut self.rng_l) > 1.0 - self.s_rain * 0.0012 {
                    self.drop_l = (0.045 * self.s_rain, 0.62 + 0.28 * (Self::white(&mut self.rng_l) * 0.5 + 0.5), 0.0);
                }
                if self.drop_r.0 < 0.001 && Self::white(&mut self.rng_r) > 1.0 - self.s_rain * 0.0012 {
                    self.drop_r = (0.045 * self.s_rain, 0.64 + 0.28 * (Self::white(&mut self.rng_r) * 0.5 + 0.5), 0.0);
                }
                self.drop_l.2 += self.drop_l.1;
                self.drop_r.2 += self.drop_r.1;
                self.drop_l.0 *= 0.984;
                self.drop_r.0 *= 0.984;
                let tick_l = self.drop_l.0 * self.drop_l.2.sin() * window_open;
                let tick_r = self.drop_r.0 * self.drop_r.2.sin() * window_open;
                rain_out_l = rl * rg + tick_l;
                rain_out_r = rr * rg + tick_r;
            }

            // 5. Storm thunder: delayed crack + rolling low-frequency stereo cloud rumble
            if self.thunder_delay_s >= 0.0 {
                self.thunder_delay_s -= dt_f;
                if self.thunder_delay_s < 0.0 {
                    self.thunder_env = 1.0;
                    self.thunder_tail = 1.0;
                }
            }
            let (mut thun_out_l, mut thun_out_r) = (0.0f32, 0.0f32);
            if self.thunder_tail > 0.002 {
                self.thunder_env *= 0.9991; // ~45 ms initial crack
                self.thunder_tail *= 0.999965; // ~3.8 s rolling rumble
                let roll = 0.55 + 0.45 * ((self.t * 2.3).sin() * (self.t * 0.85).cos()) as f32;
                let f_thun = (0.018 + 0.045 * self.thunder_env).clamp(0.015, 0.09); // 240 Hz crack -> 68 Hz sub rumble
                let (tl, _, _) = self.thun_l.step(wl, f_thun, 0.65);
                let (tr, _, _) = self.thun_r.step(wr, f_thun * 0.94, 0.65);
                let env = (self.thunder_env * 0.45 + self.thunder_tail * roll * 0.55) * (1.0 - 0.25 * self.s_blind);
                thun_out_l = tl * env * 0.62;
                thun_out_r = tr * env * 0.62;
            }

            // 6. Warm two-tone Boeing/Airbus "Hi-Lo" cabin chime (D5 587.33 Hz -> Bb4 466.16 Hz)
            let mut chime = 0.0f32;
            if let Some(age) = self.chime_age_s.as_mut() {
                *age += dt_f;
                let note = |t_note: f32, freq: f32| -> f32 {
                    if !(0.0..1.65).contains(&t_note) {
                        return 0.0;
                    }
                    let attack = (t_note / 0.008).min(1.0);
                    let decay = (-t_note * 2.6).exp();
                    let ph = std::f32::consts::TAU * freq * t_note;
                    (ph.sin() * 0.78 + (2.0 * ph).sin() * 0.16 * (-t_note * 4.5).exp() + (3.0 * ph).sin() * 0.06 * (-t_note * 7.0).exp())
                        * attack
                        * decay
                };
                chime = (note(*age, 587.33) + note(*age - 0.52, 466.16)) * 0.16;
                if *age > 2.25 {
                    self.chime_age_s = None;
                }
            }

            let left = (rumble_l * 0.36 + tone_l + air_l + rain_out_l + thun_out_l + chime) * self.s_vol;
            let right = (rumble_r * 0.36 + tone_r + air_r + rain_out_r + thun_out_r + chime) * self.s_vol;
            // Soft tanh-like saturation so thunder + chime never hard-clips
            let soft = |x: f32| (x / (1.0 + x.abs() * 0.35)).clamp(-1.0, 1.0);
            out.push((soft(left) * 32_760.0) as i16);
            out.push((soft(right) * 32_760.0) as i16);
        }
    }
}

/// Static fallback WAV loop used only when neither `mpv`, `ffplay`, nor `aplay` is available (e.g. bare `afplay`).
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
        let s = if i < fade { let k = i as f64 / fade as f64; raw[i] * k + raw[n + i] * (1.0 - k) } else { raw[i] };
        wav.extend_from_slice(&(((s * 0.5).clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
    }
    wav
}

fn has_bin(bin: &str, flag: &str) -> bool {
    Command::new(bin).arg(flag).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[derive(Clone, Copy)]
enum Player {
    Mpv,
    Ffplay,
    Afplay,
}

impl Player {
    fn detect(needs_network: bool) -> Option<Self> {
        if has_bin("mpv", "--version") || has_bin("mpv", "-version") {
            Some(Self::Mpv)
        } else if has_bin("ffplay", "-version") {
            Some(Self::Ffplay)
        } else if !needs_network && cfg!(target_os = "macos") && has_bin("afplay", "-h") {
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
                if src.starts_with("http://") || src.starts_with("https://") {
                    cmd.args(["-user_agent", "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36"]);
                }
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

/// Active audio player handle: dropping it stops the subprocess cleanly.
pub struct Sound {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    temp_wav: Option<std::path::PathBuf>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut c) = guard.take()
        {
            let pid = c.id();
            kill_pid_and_group(pid);
            let _ = c.kill();
            let _ = c.wait();
            unregister_child_pid(pid);
        }
        if let Some(path) = self.temp_wav.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn spawn_raw_pcm_sink() -> Option<Child> {
    if has_bin("mpv", "--version") || has_bin("mpv", "-version") {
        let mut c = Command::new("mpv");
        c.args([
            "--no-video",
            "--really-quiet",
            "--keep-open=no",
            "--audio-buffer=0.06",
            "--demuxer=rawaudio",
            &format!("--demuxer-rawaudio-rate={SYNTH_RATE}"),
            "--demuxer-rawaudio-channels=2",
            "--demuxer-rawaudio-format=s16le",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if let Ok(child) = spawn_supervised(c, false) {
            return Some(child);
        }
    }
    if has_bin("ffplay", "-version") {
        let mut c = Command::new("ffplay");
        c.args([
            "-nodisp",
            "-loglevel",
            "quiet",
            "-autoexit",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-f",
            "s16le",
            "-ar",
            &SYNTH_RATE.to_string(),
            "-ch_layout",
            "stereo",
            "-i",
            "pipe:0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if let Ok(child) = spawn_supervised(c, false) {
            return Some(child);
        }
    }
    if cfg!(target_os = "linux") && has_bin("aplay", "--version") {
        let mut c = Command::new("aplay");
        c.args(["-q", "-f", "S16_LE", "-r", &SYNTH_RATE.to_string(), "-c", "2"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(child) = spawn_supervised(c, false) {
            return Some(child);
        }
    }
    None
}

/// Start the live flight-reactive stereo cabin synthesizer (altitude, climb, bank, rain, thunder & chimes).
pub fn start_cabin(ctrl: CabinControl) -> Option<Sound> {
    if let Some(mut sink) = spawn_raw_pcm_sink()
        && let Some(mut stdin) = sink.stdin.take()
    {
        let sound = Sound {
            stop: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(Some(sink))),
            temp_wav: None,
        };
        let stop = sound.stop.clone();
        std::thread::spawn(move || {
            let init = ctrl.snapshot();
            let mut synth = CabinSynth::new(init.volume);
            let mut samples = Vec::with_capacity(BLOCK_FRAMES * 2);
            let mut bytes = Vec::with_capacity(BLOCK_FRAMES * 4);
            while !stop.load(Ordering::Relaxed) {
                let p = ctrl.snapshot();
                synth.render_block(&p, BLOCK_FRAMES, &mut samples);
                bytes.clear();
                for &s in &samples {
                    bytes.extend_from_slice(&s.to_le_bytes());
                }
                if stdin.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        return Some(sound);
    }
    // Fallback to static drone WAV if only `afplay` exists.
    start_music(None, &[], ctrl.snapshot().volume as f64)
}

pub fn resolve_media_url(origin: Option<&str>, item: &str) -> String {
    if item.starts_with("http://") || item.starts_with("https://") {
        item.to_string()
    } else if let Some(o) = origin {
        format!("{}/media/{item}", o.trim_end_matches('/'))
    } else {
        item.to_string()
    }
}

pub fn resolve_web_stream(url: &str, audio_only: bool) -> String {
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

/// Play an operator music playlist / internet radio stream (or static fallback WAV when `tracks` is empty).
pub fn start_music(origin: Option<&str>, tracks: &[String], volume: f64) -> Option<Sound> {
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
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let playable = if matches!(player, Player::Ffplay) { resolve_web_stream(src, true) } else { src.clone() };
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let Ok(mut c) = spawn_supervised(player.command(&playable, volume, forever), true) else { return };
            let pid = c.id();
            {
                let mut guard = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if stop.load(Ordering::SeqCst) {
                    kill_pid_and_group(pid);
                    let _ = c.kill();
                    let _ = c.wait();
                    unregister_child_pid(pid);
                    return;
                }
                *guard = Some(c);
            }
            loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if stop.load(Ordering::SeqCst) {
                    if let Some(mut c) = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                        let p = c.id();
                        kill_pid_and_group(p);
                        let _ = c.kill();
                        let _ = c.wait();
                        unregister_child_pid(p);
                    }
                    return;
                }
                let done = !matches!(
                    child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut().map(|c| c.try_wait()),
                    Some(Ok(None))
                );
                if done {
                    if let Some(c) = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                        unregister_child_pid(c.id());
                    }
                    break;
                }
            }
            if !matches!(player, Player::Afplay) && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    });
    Some(sound)
}

/// Live `ffmpeg` -> `wgpu` RGBA frame decoder (`1280×720` @ 30 fps) + synced audio companion
/// so video plays natively inside the cabin window glass, across 3-window walls, or on Projection Surfaces!
type VideoSlot = Arc<Mutex<Option<(u64, Arc<Vec<u8>>)>>>;

pub struct VideoStream {
    stop: Arc<AtomicBool>,
    decoder: Arc<Mutex<Option<Child>>>,
    latest: VideoSlot,
    _audio: Option<Sound>,
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.decoder.lock()
            && let Some(mut c) = guard.take()
        {
            let pid = c.id();
            kill_pid_and_group(pid);
            let _ = c.kill();
            let _ = c.wait();
            unregister_child_pid(pid);
        }
    }
}

impl VideoStream {
    pub fn start(origin: Option<&str>, id: &str, volume: f64, muted: bool) -> Option<Self> {
        if !has_bin("ffmpeg", "-version") {
            eprintln!("aero-rs: cannot stream in-glass video '{id}': ffmpeg not installed");
            return None;
        }
        let is_builtin_test = id == "builtin-cabin-test";
        let raw_url = if is_builtin_test { id.to_string() } else { resolve_media_url(origin, id) };
        let audio = (!is_builtin_test && !muted && volume > 0.005)
            .then(|| start_music(origin, &[id.to_string()], volume))
            .flatten();
        let stop = Arc::new(AtomicBool::new(false));
        let decoder = Arc::new(Mutex::new(None));
        let latest: VideoSlot = Arc::new(Mutex::new(None));
        eprintln!("aero-rs: starting in-glass video stream -> {raw_url}");

        let (bg_stop, bg_dec, bg_latest) = (stop.clone(), decoder.clone(), latest.clone());
        std::thread::spawn(move || {
            let mut seq: u64 = 0;
            while !bg_stop.load(Ordering::Relaxed) {
                let mut cmd = Command::new("ffmpeg");
                cmd.args(["-nostdin", "-loglevel", "warning"]);
                if is_builtin_test {
                    cmd.args([
                        "-re",
                        "-f",
                        "lavfi",
                        "-i",
                        "testsrc2=size=1920x1080:rate=30",
                    ]);
                } else {
                    let url = resolve_web_stream(&raw_url, false);
                    let is_http = url.starts_with("http://") || url.starts_with("https://");
                    let is_local_file = !is_http;
                    if is_http {
                        cmd.args([
                            "-user_agent",
                            "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36",
                            "-reconnect",
                            "1",
                            "-reconnect_streamed",
                            "1",
                            "-reconnect_delay_max",
                            "2",
                        ]);
                    }
                    if is_local_file {
                        cmd.args(["-stream_loop", "-1"]);
                    }
                    cmd.args(["-re", "-i", &url]);
                }
                cmd.args([
                    "-an",
                    "-vf",
                    "scale=1920:1080:force_original_aspect_ratio=increase,crop=1920:1080,fps=30",
                    "-pix_fmt",
                    "rgba",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());

                let Ok(mut child) = spawn_supervised(cmd, false) else {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                };
                let pid = child.id();
                let Some(mut stdout) = child.stdout.take() else {
                    kill_pid_and_group(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    unregister_child_pid(pid);
                    return;
                };
                {
                    let mut guard = bg_dec.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if bg_stop.load(Ordering::SeqCst) {
                        kill_pid_and_group(pid);
                        let _ = child.kill();
                        let _ = child.wait();
                        unregister_child_pid(pid);
                        return;
                    }
                    *guard = Some(child);
                }

                // Recycle two 8.3 MB frame buffers instead of heap-allocating 250 MB/s.
                let mut spare: Option<Arc<Vec<u8>>> = Some(Arc::new(vec![0u8; VIDEO_FRAME_BYTES]));
                loop {
                    if bg_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let mut frame_arc = spare
                        .take()
                        .filter(|a| Arc::strong_count(a) == 1)
                        .unwrap_or_else(|| Arc::new(vec![0u8; VIDEO_FRAME_BYTES]));
                    let buf = Arc::make_mut(&mut frame_arc);
                    if stdout.read_exact(buf).is_err() {
                        break;
                    }
                    seq = seq.wrapping_add(1);
                    if let Ok(mut slot) = bg_latest.lock() {
                        let old = slot.replace((seq, frame_arc));
                        if let Some((_, prev)) = old
                            && Arc::strong_count(&prev) == 1
                        {
                            spare = Some(prev);
                        }
                    }
                }
                if let Some(mut c) = bg_dec.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                    let p = c.id();
                    kill_pid_and_group(p);
                    let _ = c.kill();
                    let _ = c.wait();
                    unregister_child_pid(p);
                }
                if !bg_stop.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            }
        });

        Some(Self { stop, decoder, latest, _audio: audio })
    }

    pub fn has_frame(&self) -> bool {
        self.latest.lock().ok().is_some_and(|g| g.is_some())
    }

    pub fn take_newer(&self, uploaded_seq: u64) -> Option<(u64, Arc<Vec<u8>>)> {
        let guard = self.latest.lock().ok()?;
        let (seq, ref data) = *guard.as_ref()?;
        (seq != uploaded_seq).then(|| (seq, Arc::clone(data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drone_is_a_wav_that_loops() {
        let w = drone_wav();
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(w.len(), 44 + (RATE * LOOP_SEC) as usize * 2);
        let s = |i: usize| i16::from_le_bytes([w[44 + 2 * i], w[45 + 2 * i]]) as i32;
        let n = (RATE * LOOP_SEC) as usize;
        let inside = (1..2000).map(|i| (s(i) - s(i - 1)).abs()).max().unwrap();
        assert!((s(0) - s(n - 1)).abs() <= inside * 2 + 200, "seam {} vs {}", (s(0) - s(n - 1)).abs(), inside);
    }

    #[test]
    fn cabin_synth_responds_to_weather_blind_and_chime() {
        let mut synth = CabinSynth::new(0.8);
        let mut out = Vec::new();
        let calm = CabinParams { alt_agl_m: 6_000.0, volume: 0.8, ..CabinParams::default() };
        for _ in 0..8 {
            synth.render_block(&calm, BLOCK_FRAMES, &mut out);
        }
        assert_eq!(out.len(), BLOCK_FRAMES * 2);
        let hf_energy = |buf: &[i16]| -> f64 {
            buf.chunks_exact(2)
                .map(|lr| lr[0] as f64)
                .collect::<Vec<_>>()
                .windows(2)
                .map(|w| (w[1] - w[0]).powi(2))
                .sum::<f64>()
                / BLOCK_FRAMES as f64
        };
        let calm_hf = hf_energy(&out);

        // Heavy rain + lightning + arrival chime with open blind must boost high-frequency detail & stay unclipped
        let storm = CabinParams {
            alt_agl_m: 1_500.0,
            climb_mps: 8.0,
            bank_rad: 0.25,
            rain: 1.0,
            bolt: 0.95,
            blind: 0.0,
            volume: 0.8,
            chime_seq: 1,
            ..CabinParams::default()
        };
        for _ in 0..10 {
            synth.render_block(&storm, BLOCK_FRAMES, &mut out);
        }
        let storm_hf = hf_energy(&out);
        assert!(storm_hf > calm_hf * 2.0, "storm/chime HF {storm_hf:.1} should exceed calm cruise HF {calm_hf:.1}");
        assert!(out.iter().any(|&s| s != 0) && out.iter().all(|&s| s.unsigned_abs() <= 32_760));
    }
}
