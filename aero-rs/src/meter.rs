//! The meter, defined as aero-1's fixed one (docs/PERF-2026-07-27 §1): fps = 1000 / median
//! frame period, p95 period for the stutter floor, never a per-second frame count. Plus what
//! the browser cannot see: SoC temperature, whole-machine CPU, fan speed and board power, so
//! `--watch` beside aero-3 reads that stack with the same instrument.
//!
//! The summary skips the first WARMUP_S: aero-3 builds its scene for a minute or more on a Pi
//! and aero-rs loads its ground, and neither is the steady state the A/B compares.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Public hardware health snapshot exposed to `/admin` (`/api/system`) for post-handover diagnostics.
#[derive(Clone, Default)]
pub struct SystemVitals {
    pub temp_c: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub power_w: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub throttled: String,
    pub undervolt_now: bool,
    pub throttled_now: bool,
    pub external_shed: bool,
}

pub fn vitals_snapshot() -> SystemVitals {
    let t = telemetry();
    let raw = std::process::Command::new("vcgencmd")
        .arg("get_throttled")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches("throttled=").to_string())
        .unwrap_or_else(|| "n/a".into());
    let bits = u32::from_str_radix(raw.trim_start_matches("0x"), 16).unwrap_or(0);
    SystemVitals {
        temp_c: t.temp_c,
        fan_rpm: t.fan_rpm,
        power_w: t.power_w,
        gpu_pct: t.gpu_pct,
        throttled: throttle_flags(&raw),
        undervolt_now: (bits & 0x1) != 0,
        throttled_now: (bits & 0xe) != 0,
        external_shed: t.external_shed,
    }
}

/// Cached board telemetry sampled once per second on a background thread so the render thread
/// never blocks on `/sys` reads, `/run/aero/thermal.json`, or spawning `vcgencmd pmic_read_adc`.
#[derive(Clone, Copy, Default)]
struct BoardTelemetry {
    temp_c: Option<f64>,
    fan_rpm: Option<f64>,
    power_w: Option<f64>,
    gpu_pct: Option<f64>,
    /// True when `health-check.sh` wrote `{"action":"shed"}` to `/run/aero/thermal.json` (e.g. under-voltage).
    external_shed: bool,
}

fn parse_thermal_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get("action")?.as_str().map(|a| a.eq_ignore_ascii_case("shed")))
        .unwrap_or(false)
}

fn external_thermal_shed() -> bool {
    let path = std::env::var("AERO_THERMAL_STATE_PATH").unwrap_or_else(|_| "/run/aero/thermal.json".into());
    std::fs::read_to_string(path).map(|s| parse_thermal_json(&s)).unwrap_or(false)
}

/// Read cumulative Broadcom V3D GPU active nanoseconds (`max(render, bin)`) from `/proc/self/fdinfo/*` on Linux.
fn v3d_gpu_ns() -> Option<u64> {
    let rd = std::fs::read_dir("/proc/self/fdinfo").ok()?;
    let mut best_ns: u64 = 0;
    let mut saw_v3d = false;
    for entry in rd.flatten() {
        let Ok(txt) = std::fs::read_to_string(entry.path()) else { continue };
        if !txt.contains("drm-driver:\tv3d") && !txt.contains("drm-driver: v3d") {
            continue;
        }
        saw_v3d = true;
        let mut render_ns: u64 = 0;
        let mut bin_ns: u64 = 0;
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("drm-engine-render:") {
                render_ns = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("drm-engine-bin:") {
                bin_ns = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
        }
        // V3D overlaps tile binning and rendering across frames; max(render, bin) + 0.25*min tracks active core load cleanly.
        let active = render_ns.max(bin_ns).saturating_add(render_ns.min(bin_ns) / 4);
        best_ns = best_ns.max(active);
    }
    saw_v3d.then_some(best_ns)
}

fn telemetry() -> BoardTelemetry {
    static CELL: OnceLock<Arc<Mutex<BoardTelemetry>>> = OnceLock::new();
    let shared = CELL.get_or_init(|| {
        let initial = BoardTelemetry { temp_c: temp_c(), fan_rpm: fan_rpm(), power_w: power_w(), gpu_pct: None, external_shed: external_thermal_shed() };
        let state = Arc::new(Mutex::new(initial));
        let bg = Arc::clone(&state);
        std::thread::spawn(move || {
            let mut prev_gpu = v3d_gpu_ns().map(|ns| (Instant::now(), ns));
            let mut cached_power = initial.power_w;
            let mut tick: u32 = 0;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                tick = tick.wrapping_add(1);
                // Sample PMIC `vcgencmd` once every 15 s instead of every 1 s so `fork()`/`mmap_lock`
                // never introduces a 1 Hz micro-stutter on the Vulkan render thread!
                if tick.is_multiple_of(15) {
                    cached_power = power_w();
                }
                let gpu_pct = v3d_gpu_ns().and_then(|ns| {
                    let now = Instant::now();
                    let pct = prev_gpu.and_then(|(t0, ns0)| {
                        let dt_ns = now.duration_since(t0).as_nanos() as f64;
                        (dt_ns > 1e6 && ns >= ns0).then(|| (((ns - ns0) as f64 / dt_ns) * 100.0).clamp(0.0, 100.0))
                    });
                    prev_gpu = Some((now, ns));
                    pct
                });
                let sample = BoardTelemetry { temp_c: temp_c(), fan_rpm: fan_rpm(), power_w: cached_power, gpu_pct, external_shed: external_thermal_shed() };
                if let Ok(mut guard) = bg.lock() {
                    *guard = sample;
                }
            }
        });
        state
    });
    shared.lock().map(|g| *g).unwrap_or_default()
}

pub const WARMUP_S: f64 = 180.0;

/// Pi 5 thermal shedding tiers with 5 °C hysteresis so the renderer sheds optional night post-processing
/// before hitting the 85 °C hardware throttle ceiling, without flapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalLevel {
    Normal,
    /// >= 76 °C (recovers <= 71 °C): sheds night bloom post-pass.
    Warm,
    /// >= 82 °C (recovers <= 77 °C): sheds night bloom + city haze sheet.
    Hot,
}

pub struct ThermalGuard {
    level: ThermalLevel,
    last_poll: Option<Instant>,
}

impl ThermalGuard {
    const WARM_ENTER_C: f64 = 76.0;
    const WARM_EXIT_C: f64 = 71.0;
    const HOT_ENTER_C: f64 = 82.0;
    const HOT_EXIT_C: f64 = 77.0;
    const POLL_INTERVAL: Duration = Duration::from_secs(5);

    pub fn new() -> Self {
        Self { level: ThermalLevel::Normal, last_poll: None }
    }

    #[cfg(test)]
    pub fn level(&self) -> ThermalLevel {
        self.level
    }

    pub fn allow_bloom(&self) -> bool {
        self.level == ThermalLevel::Normal
    }

    pub fn allow_haze(&self) -> bool {
        self.level != ThermalLevel::Hot
    }

    /// Update state from a temperature reading; returns `Some(new_level)` only on transition.
    pub fn update(&mut self, temp: f64) -> Option<ThermalLevel> {
        let next = match self.level {
            ThermalLevel::Normal => {
                if temp >= Self::HOT_ENTER_C {
                    ThermalLevel::Hot
                } else if temp >= Self::WARM_ENTER_C {
                    ThermalLevel::Warm
                } else {
                    ThermalLevel::Normal
                }
            }
            ThermalLevel::Warm => {
                if temp >= Self::HOT_ENTER_C {
                    ThermalLevel::Hot
                } else if temp <= Self::WARM_EXIT_C {
                    ThermalLevel::Normal
                } else {
                    ThermalLevel::Warm
                }
            }
            ThermalLevel::Hot => {
                if temp <= Self::WARM_EXIT_C {
                    ThermalLevel::Normal
                } else if temp <= Self::HOT_EXIT_C {
                    ThermalLevel::Warm
                } else {
                    ThermalLevel::Hot
                }
            }
        };
        if next != self.level {
            self.level = next;
            Some(next)
        } else {
            None
        }
    }

    /// Poll cached SoC temperature and `/run/aero/thermal.json` at most once every 5 seconds
    /// (zero render-thread I/O); returns `Some((new_level, temp_c))` on transition.
    pub fn poll(&mut self) -> Option<(ThermalLevel, f64)> {
        let now = Instant::now();
        if self.last_poll.is_some_and(|t| now.duration_since(t) < Self::POLL_INTERVAL) {
            return None;
        }
        self.last_poll = Some(now);
        let t = telemetry();
        let temp = t.temp_c.unwrap_or(0.0);
        // External shed (e.g. Pi 5 PMIC under-voltage / throttle bits from health-check.sh)
        // forces at least Warm shedding immediately even if SoC °C is below 76 °C.
        let effective = if t.external_shed { temp.max(Self::WARM_ENTER_C) } else { temp };
        if t.temp_c.is_none() && !t.external_shed {
            return None;
        }
        self.update(effective).map(|lvl| (lvl, temp))
    }
}

fn temp_c() -> Option<f64> {
    let s = std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?;
    s.trim().parse::<f64>().ok().map(|m| m / 1000.0)
}

/// (busy, total) jiffies from /proc/stat's first line; None off Linux.
fn cpu_jiffies() -> Option<(u64, u64)> {
    let s = std::fs::read_to_string("/proc/stat").ok()?;
    let v: Vec<u64> = s.lines().next()?.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let total: u64 = v.iter().take(8).sum();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((total - idle, total))
}

/// The Pi 5 active cooler's speed. With a fan, heat shows as rpm before it shows as °C.
fn fan_rpm() -> Option<f64> {
    std::fs::read_dir("/sys/devices/platform/cooling_fan/hwmon")
        .ok()?
        .flatten()
        .find_map(|e| std::fs::read_to_string(e.path().join("fan1_input")).ok()?.trim().parse().ok())
}

/// Board power in W from the Pi 5 PMIC (`vcgencmd pmic_read_adc`).
/// ponytail: one process spawn a second, on the render thread (a few ms, one frame in 60);
/// move it to a thread if p95 shows a once-a-second spike.
fn power_w() -> Option<f64> {
    let o = std::process::Command::new("vcgencmd").arg("pmic_read_adc").output().ok()?;
    rail_power(&String::from_utf8_lossy(&o.stdout))
}

/// Sum of current × voltage over the rails that report both (`X_A current(n)=…A`, `X_V volt(n)=…V`).
/// ponytail: the rail sum, not the 5 V input; it misses conversion losses but tracks load,
/// which is what the A/B compares.
fn rail_power(s: &str) -> Option<f64> {
    let (mut amps, mut volts) = (HashMap::new(), HashMap::new());
    for line in s.lines() {
        let Some((name, rest)) = line.trim().split_once(' ') else { continue };
        let Some(Ok(x)) = rest.split_once('=').map(|(_, v)| v.trim_end_matches(['A', 'V']).parse::<f64>()) else { continue };
        if let Some(rail) = name.strip_suffix("_A") {
            amps.insert(rail.to_string(), x);
        } else if let Some(rail) = name.strip_suffix("_V") {
            volts.insert(rail.to_string(), x);
        }
    }
    (!amps.is_empty()).then(|| amps.iter().filter_map(|(k, a)| volts.get(k).map(|v| a * v)).sum())
}

/// The Pi's throttle flags (vcgencmd get_throttled), so a throttled run is never read as a result.
/// Bits 16-19 stay set from the first event since boot, so one hot run would mark every later
/// one: `now` is bits 0-3 (under-voltage, capped, throttled, soft limit at this moment).
fn throttled() -> String {
    std::process::Command::new("vcgencmd")
        .arg("get_throttled")
        .output()
        .ok()
        .map(|o| throttle_flags(String::from_utf8_lossy(&o.stdout).trim().trim_start_matches("throttled=")))
        .unwrap_or_else(|| "n/a".into())
}

fn throttle_flags(raw: &str) -> String {
    match u32::from_str_radix(raw.trim_start_matches("0x"), 16) {
        Ok(v) => format!("{raw} throttled_now=0x{:x}", v & 0xf),
        Err(_) => raw.to_string(),
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

fn fmt(x: Option<f64>) -> String {
    x.map_or("n/a".into(), |v| format!("{v:.1}"))
}

/// Cap steady-state summary buffers in 24/7 interactive/kiosk mode so `Meter` stays O(1) RAM
/// forever (no multi-GB heap growth over weeks on a Pi 5). Bounded `--seconds`/`--csv` runs keep
/// all samples for exact benchmark percentiles.
const MAX_KIOSK_SAMPLES: usize = 3_600;

struct RunningStat {
    sum: f64,
    max: f64,
    count: u64,
}

impl RunningStat {
    fn new() -> Self {
        Self { sum: 0.0, max: f64::NEG_INFINITY, count: 0 }
    }
    fn push(&mut self, v: f64) {
        self.sum += v;
        if v > self.max {
            self.max = v;
        }
        self.count += 1;
    }
    fn mean(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / self.count as f64)
    }
    fn max(&self) -> Option<f64> {
        (self.count > 0).then_some(self.max)
    }
}

pub struct Meter {
    /// What rendered: adapter, backend, surface size, present mode. Printed with the summary.
    pub label: String,
    last: Option<Instant>,
    periods: Vec<f64>,
    cpu: Vec<f64>,
    all_periods: Vec<f64>,
    all_cpu: Vec<f64>,
    ring_idx: usize,
    keep_all: bool,
    temps: RunningStat,
    loads: RunningStat,
    fans: RunningStat,
    powers: RunningStat,
    report_at: Instant,
    jiffies: Option<(u64, u64)>,
    start: Instant,
    csv: Option<File>,
}

impl Meter {
    pub fn new(csv: Option<&str>) -> Meter {
        Self::new_with_mode(csv, csv.is_some())
    }

    pub fn new_with_mode(csv: Option<&str>, keep_all: bool) -> Meter {
        let mut csv = csv.map(|p| File::create(p).expect("csv"));
        if let Some(f) = csv.as_mut() {
            writeln!(f, "t_s,fps,p95_ms,cpu_ms,temp_c,cpu_pct,fan_rpm,power_w").ok();
        }
        println!("t_s fps p95_ms cpu_ms temp_c cpu_pct fan_rpm power_w");
        Meter {
            label: String::new(),
            last: None,
            periods: vec![],
            cpu: vec![],
            all_periods: vec![],
            all_cpu: vec![],
            ring_idx: 0,
            keep_all,
            temps: RunningStat::new(),
            loads: RunningStat::new(),
            fans: RunningStat::new(),
            powers: RunningStat::new(),
            report_at: Instant::now() + Duration::from_secs(1),
            jiffies: cpu_jiffies(),
            start: Instant::now(),
            csv,
        }
    }

    fn warm(&self) -> bool {
        self.start.elapsed().as_secs_f64() >= WARMUP_S
    }

    pub fn frame(&mut self, cpu_ms: f64) {
        let now = Instant::now();
        let warm = self.warm();
        let period = self.last.map(|l| (now - l).as_secs_f64() * 1000.0);
        if let Some(p) = period {
            self.periods.push(p);
        }
        self.last = Some(now);
        self.cpu.push(cpu_ms);
        if warm {
            if self.keep_all {
                if let Some(p) = period {
                    self.all_periods.push(p);
                }
                self.all_cpu.push(cpu_ms);
            } else {
                if let Some(p) = period {
                    if self.all_periods.len() < MAX_KIOSK_SAMPLES {
                        self.all_periods.push(p);
                    } else {
                        let idx = self.ring_idx % MAX_KIOSK_SAMPLES;
                        self.all_periods[idx] = p;
                    }
                }
                if self.all_cpu.len() < MAX_KIOSK_SAMPLES {
                    self.all_cpu.push(cpu_ms);
                } else {
                    let idx = self.ring_idx % MAX_KIOSK_SAMPLES;
                    self.all_cpu[idx] = cpu_ms;
                }
                self.ring_idx = self.ring_idx.wrapping_add(1);
            }
        }
        if now >= self.report_at {
            self.report();
        }
    }

    /// One line a second, warm-up included; the frame columns stay empty under --watch.
    fn report(&mut self) {
        self.report_at = Instant::now() + Duration::from_secs(1);
        let fps = (!self.periods.is_empty()).then(|| 1000.0 / pct(&mut self.periods, 0.5));
        let p95 = (!self.periods.is_empty()).then(|| pct(&mut self.periods, 0.95));
        let cpu = (!self.cpu.is_empty()).then(|| pct(&mut self.cpu, 0.5));
        let BoardTelemetry { temp_c: temp, fan_rpm: fan, power_w: power, .. } = telemetry();
        let now = cpu_jiffies();
        let load = match (self.jiffies, now) {
            (Some((b0, t0)), Some((b1, t1))) if t1 > t0 => Some(100.0 * (b1 - b0) as f64 / (t1 - t0) as f64),
            _ => None,
        };
        self.jiffies = now;
        if self.warm() {
            if let Some(x) = temp { self.temps.push(x); }
            if let Some(x) = load { self.loads.push(x); }
            if let Some(x) = fan { self.fans.push(x); }
            if let Some(x) = power { self.powers.push(x); }
        }
        let t = self.start.elapsed().as_secs_f64();
        let line = [Some(t), fps, p95, cpu, temp, load, fan, power].map(fmt);
        println!("{}", line.join(" "));
        if let Some(f) = self.csv.as_mut() {
            writeln!(f, "{}", line.join(",").replace("n/a", "")).ok();
        }
        self.periods.clear();
        self.cpu.clear();
    }

    /// Steady state only: everything after WARMUP_S. A run shorter than that summarises as n/a.
    pub fn summary(&mut self) {
        let fps = (!self.all_periods.is_empty()).then(|| 1000.0 / pct(&mut self.all_periods, 0.5));
        // aero-3's figure is Babylon's getFps(), a rolling mean: stutter pulls a mean down and barely
        // moves a median, so the A/B compares this one with it.
        let fps_mean = mean(&self.all_periods).map(|p| 1000.0 / p);
        let p95 = (!self.all_periods.is_empty()).then(|| pct(&mut self.all_periods, 0.95));
        let cpu = (!self.all_cpu.is_empty()).then(|| pct(&mut self.all_cpu, 0.5));
        let tmax = self.temps.max();
        println!(
            "SUMMARY {:.0}s after_warmup={:.0}s fps={} fps_mean={} p95_ms={} cpu_ms={} temp_avg_c={} temp_max_c={} cpu_avg_pct={} fan_avg_rpm={} power_avg_w={} throttled={} {}",
            self.start.elapsed().as_secs_f64(),
            WARMUP_S,
            fmt(fps),
            fmt(fps_mean),
            fmt(p95),
            fmt(cpu),
            fmt(self.temps.mean()),
            fmt(tmax),
            fmt(self.loads.mean()),
            fmt(self.fans.mean()),
            fmt(self.powers.mean()),
            throttled(),
            self.label
        );
    }
}

/// --watch: temperature, CPU, fan and power only, for the aero-3 half of the A/B.
pub fn watch(secs: f64, csv: Option<&str>) {
    let mut m = Meter::new(csv);
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_secs(1));
        m.report();
    }
    m.summary();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_power_pairs_current_with_voltage() {
        // The shape of a Pi 5's `vcgencmd pmic_read_adc`; EXT5V has a voltage but no current.
        let s = "     3V7_WL_SW_A current(0)=0.50000000A\n     VDD_CORE_A current(7)=2.00000000A\n\
                 3V7_WL_SW_V volt(8)=3.70000000V\n     VDD_CORE_V volt(15)=0.80000000V\n     EXT5V_V volt(24)=5.10000000V\n";
        let w = rail_power(s).unwrap();
        assert!((w - (0.5 * 3.7 + 2.0 * 0.8)).abs() < 1e-9, "{w}");
        assert_eq!(rail_power(""), None);
    }

    #[test]
    fn throttle_now_ignores_since_boot_bits() {
        assert_eq!(throttle_flags("0x50000"), "0x50000 throttled_now=0x0");
        assert_eq!(throttle_flags("0x50005"), "0x50005 throttled_now=0x5");
        assert_eq!(throttle_flags("0x0"), "0x0 throttled_now=0x0");
    }

    #[test]
    fn thermal_guard_escalates_and_recovers_with_hysteresis() {
        let mut g = ThermalGuard::new();
        assert_eq!(g.level(), ThermalLevel::Normal);
        assert!(g.allow_bloom() && g.allow_haze());

        // Below 76 °C stays Normal.
        assert_eq!(g.update(75.5), None);
        // Crossing 76 °C enters Warm (sheds bloom, keeps haze).
        assert_eq!(g.update(76.2), Some(ThermalLevel::Warm));
        assert!(!g.allow_bloom() && g.allow_haze());
        // Hysteresis: 73 °C stays Warm until <= 71 °C.
        assert_eq!(g.update(73.0), None);
        assert_eq!(g.level(), ThermalLevel::Warm);
        // Crossing 82 °C enters Hot (sheds bloom + haze).
        assert_eq!(g.update(82.1), Some(ThermalLevel::Hot));
        assert!(!g.allow_bloom() && !g.allow_haze());
        // Hysteresis: 79 °C stays Hot until <= 77 °C.
        assert_eq!(g.update(79.0), None);
        assert_eq!(g.update(76.8), Some(ThermalLevel::Warm));
        assert!(!g.allow_bloom() && g.allow_haze());
        // Cooling to <= 71 °C restores Normal.
        assert_eq!(g.update(70.9), Some(ThermalLevel::Normal));
        assert!(g.allow_bloom() && g.allow_haze());
    }

    #[test]
    fn parses_external_thermal_json() {
        assert!(parse_thermal_json(r#"{"action":"shed","temp":79}"#));
        assert!(!parse_thermal_json(r#"{"action":"ok","temp":62}"#));
        assert!(!parse_thermal_json("not json"));
    }
}
