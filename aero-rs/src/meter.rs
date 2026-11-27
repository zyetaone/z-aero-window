//! The meter, defined as aero-1's fixed one (docs/PERF-2026-07-27 §1): fps = 1000 / median
//! frame period, p95 period for the stutter floor, never a per-second frame count. Plus what
//! the browser cannot see: SoC temperature and whole-machine CPU, so `--watch` beside aero-3
//! reads that stack with the same instrument.

use std::fs::File;
use std::io::Write;
use std::time::{Duration, Instant};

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

/// The Pi's throttle flags (vcgencmd get_throttled), so a throttled run is never read as a result.
fn throttled() -> String {
    std::process::Command::new("vcgencmd")
        .arg("get_throttled")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches("throttled=").to_string())
        .unwrap_or_else(|| "n/a".into())
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn fmt(x: Option<f64>) -> String {
    x.map_or("n/a".into(), |v| format!("{v:.1}"))
}

pub struct Meter {
    /// What rendered: adapter, backend, surface size, present mode. Printed with the summary.
    pub label: String,
    last: Option<Instant>,
    periods: Vec<f64>,
    cpu: Vec<f64>,
    all_periods: Vec<f64>,
    all_cpu: Vec<f64>,
    temps: Vec<f64>,
    loads: Vec<f64>,
    report_at: Instant,
    jiffies: Option<(u64, u64)>,
    start: Instant,
    csv: Option<File>,
}

impl Meter {
    pub fn new(csv: Option<&str>) -> Meter {
        let mut csv = csv.map(|p| File::create(p).expect("csv"));
        if let Some(f) = csv.as_mut() {
            writeln!(f, "t_s,fps,p95_ms,cpu_ms,temp_c,cpu_pct").ok();
        }
        println!("t_s fps p95_ms cpu_ms temp_c cpu_pct");
        Meter {
            label: String::new(),
            last: None,
            periods: vec![],
            cpu: vec![],
            all_periods: vec![],
            all_cpu: vec![],
            temps: vec![],
            loads: vec![],
            report_at: Instant::now() + Duration::from_secs(1),
            jiffies: cpu_jiffies(),
            start: Instant::now(),
            csv,
        }
    }

    pub fn frame(&mut self, cpu_ms: f64) {
        let now = Instant::now();
        if let Some(l) = self.last {
            let p = (now - l).as_secs_f64() * 1000.0;
            self.periods.push(p);
            self.all_periods.push(p);
        }
        self.last = Some(now);
        self.cpu.push(cpu_ms);
        self.all_cpu.push(cpu_ms);
        if now >= self.report_at {
            self.report();
        }
    }

    /// One line a second; the frame columns stay empty under --watch.
    fn report(&mut self) {
        self.report_at = Instant::now() + Duration::from_secs(1);
        let fps = (!self.periods.is_empty()).then(|| 1000.0 / pct(&mut self.periods, 0.5));
        let p95 = (!self.periods.is_empty()).then(|| pct(&mut self.periods, 0.95));
        let cpu = (!self.cpu.is_empty()).then(|| pct(&mut self.cpu, 0.5));
        let temp = temp_c();
        let now = cpu_jiffies();
        let load = match (self.jiffies, now) {
            (Some((b0, t0)), Some((b1, t1))) if t1 > t0 => Some(100.0 * (b1 - b0) as f64 / (t1 - t0) as f64),
            _ => None,
        };
        self.jiffies = now;
        temp.map(|t| self.temps.push(t));
        load.map(|l| self.loads.push(l));
        let t = self.start.elapsed().as_secs_f64();
        let line = [Some(t), fps, p95, cpu, temp, load].map(fmt);
        println!("{}", line.join(" "));
        if let Some(f) = self.csv.as_mut() {
            writeln!(f, "{}", line.join(",").replace("n/a", "")).ok();
        }
        self.periods.clear();
        self.cpu.clear();
    }

    pub fn summary(&mut self) {
        let fps = (!self.all_periods.is_empty()).then(|| 1000.0 / pct(&mut self.all_periods, 0.5));
        let p95 = (!self.all_periods.is_empty()).then(|| pct(&mut self.all_periods, 0.95));
        let cpu = (!self.all_cpu.is_empty()).then(|| pct(&mut self.all_cpu, 0.5));
        let tmax = self.temps.iter().copied().reduce(f64::max);
        let load = (!self.loads.is_empty()).then(|| self.loads.iter().sum::<f64>() / self.loads.len() as f64);
        println!(
            "SUMMARY {:.0}s fps={} p95_ms={} cpu_ms={} temp_max_c={} cpu_avg_pct={} throttled={} {}",
            self.start.elapsed().as_secs_f64(),
            fmt(fps),
            fmt(p95),
            fmt(cpu),
            fmt(tmax),
            fmt(load),
            throttled(),
            self.label
        );
    }
}

/// --watch: temperature and CPU only, for the aero-3 half of the A/B.
pub fn watch(secs: f64, csv: Option<&str>) {
    let mut m = Meter::new(csv);
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_secs(1));
        m.report();
    }
    m.summary();
}
