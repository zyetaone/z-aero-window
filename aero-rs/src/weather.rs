//! aero-3's weather.ts, ported: today's regime for a place, keyed on the UTC day of the visit's
//! slot, so every pane (and aero-rs) deals the same sky. Only the fields the ported layers read;
//! sun, mie and contrast join when the atmosphere does.

use crate::flight::{hash, mood};
use std::f64::consts::PI;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Layout {
    Scatter,
    Streets,
    Front,
    Clumps,
}
use Layout::*;

struct Regime {
    name: &'static str,
    weight: f64,
    cover: [f64; 3],
    size: f64,
    haze: f64,
    layouts: &'static [Layout],
}

const ALL: &[Layout] = &[Scatter, Streets, Front, Clumps];
// In weather.ts's key order: the weighted pick walks them in this order.
const REGIMES: [Regime; 8] = [
    Regime { name: "clear", weight: 0.14, cover: [0.1, 0.3, 0.3], size: 1.0, haze: 0.7, layouts: &[Scatter] },
    Regime { name: "fair", weight: 0.25, cover: [0.6, 0.8, 0.6], size: 0.9, haze: 0.9, layouts: ALL },
    Regime { name: "scattered", weight: 0.21, cover: [1.0, 1.0, 1.0], size: 1.0, haze: 1.0, layouts: ALL },
    Regime { name: "towering", weight: 0.1, cover: [1.3, 1.3, 0.5], size: 1.35, haze: 1.1, layouts: &[Scatter, Front, Clumps] },
    Regime { name: "cirrus", weight: 0.08, cover: [0.3, 0.6, 2.5], size: 1.0, haze: 1.2, layouts: &[Scatter, Streets] },
    Regime { name: "hazy", weight: 0.11, cover: [0.4, 0.5, 0.8], size: 1.0, haze: 1.8, layouts: &[Scatter] },
    Regime { name: "overcast", weight: 0.06, cover: [1.5, 1.5, 0.3], size: 1.2, haze: 1.4, layouts: &[Scatter] },
    Regime { name: "storm", weight: 0.05, cover: [1.4, 1.5, 0.2], size: 1.3, haze: 1.5, layouts: &[Front, Clumps] },
];

pub struct Weather {
    pub name: &'static str,
    pub seed: f64,
    /// Cluster-count scale per tier: near cumulus, horizon systems, cirrus.
    pub cover: [f64; 3],
    pub size: f64,
    pub layout: Layout,
    /// Cloud base over the ground, m; wind m/s toward `wind_dir` rad.
    pub deck_m: f64,
    pub wind: f64,
    pub wind_dir: f64,
    /// Night lights' overall gain.
    pub lights: f64,
    pub build: f64,
    pub grey: f64,
    /// The air's thickness: the city haze's gain (later the aerial perspective's).
    pub haze: f64,
    /// weather.ts turbulence: how rough the ride is (0.6 clear to 2 storm).
    pub turbulence: f64,
    /// weather.ts sun: the sunlight's strength (1.05 clear to 0.55 storm), and rain: 0, 0.4 or 1.
    pub sun: f64,
    pub rain: f64,
}

/// weatherFor(place, ms, named). An unknown `named` deals the day's own, as aero-3 does.
/// weather.ts REGIME_NAMES.includes: a name a wall push may carry.
pub fn is_regime(name: &str) -> bool {
    REGIMES.iter().any(|g| g.name == name)
}

pub fn weather_for(place: &str, ms: f64, named: Option<&str>) -> Weather {
    let day = (ms / 86_400_000.0).floor();
    let place_h = place.chars().fold(7.0, |h, c| h * 31.0 + c as u32 as f64);
    let seed = (hash(day * 0x9e3779b1u32 as f64 + place_h) * 2f64.powi(31)).floor();
    let r = |k: u32| hash(seed + k as f64);
    let mut acc = 0.0;
    let g = named
        .and_then(|n| REGIMES.iter().find(|g| g.name == n))
        .or_else(|| REGIMES.iter().find(|g| { acc += g.weight; r(0) < acc }))
        .unwrap_or(&REGIMES[1]);
    let m = mood(place);
    Weather {
        name: g.name,
        seed,
        cover: [g.cover[0] * m.cover, g.cover[1] * m.cover, g.cover[2]],
        size: g.size,
        layout: g.layouts[(r(10) * g.layouts.len() as f64).floor() as usize],
        deck_m: (1_300.0 + 1_200.0 * r(4) + m.deck_m).max(600.0),
        wind: 4.0 + 10.0 * r(5),
        wind_dir: 2.0 * PI * r(11),
        lights: (0.85 + 0.3 * r(6)) * m.glow,
        build: match g.name { "storm" | "towering" => 1.0, "scattered" => 0.4, "fair" => 0.2, _ => 0.0 },
        haze: g.haze * (0.9 + m.dust),
        sun: match g.name { "clear" => 1.05, "fair" => 1.0, "scattered" => 0.95, "towering" | "cirrus" => 0.9, "hazy" => 0.75, "overcast" => 0.6, _ => 0.55 },
        rain: match g.name { "towering" => 0.4, "overcast" | "storm" => 1.0, _ => 0.0 },
        turbulence: match g.name { "storm" => 2.0, "towering" => 1.6, "overcast" => 1.2, "scattered" => 1.0, "hazy" => 0.9, "fair" | "cirrus" => 0.8, _ => 0.6 },
        grey: match g.name { "storm" => 0.9, "overcast" => 0.8, "towering" => 0.4, "hazy" => 0.3, _ => 0.1 * r(7) },
    }
}

/// Lightning on a storm day (flight/storm.ts), pure on the wall clock, so the wall flashes as one:
/// the strike lighting the sky at `wall_sec` as (flash 0..1, x, z from the pin in m), or None.
pub fn strike_at(seed: f64, wall_sec: f64) -> Option<(f64, f64, f64)> {
    use crate::flight::{bits, hash};
    let s = wall_sec.floor();
    for k in [s, s - 1.0] {
        let h = |i: f64| hash((bits(seed) ^ (bits(k * 4.0 + i) as i32).wrapping_mul(0x2c1b3c6d) as u32) as f64);
        if h(0.0) >= 1.0 / 9.0 {
            continue;
        }
        let t = wall_sec - (k + 0.9 * h(1.0));
        // flashAt: the return stroke, a dip, a re-strike, the fade.
        let flash = match t {
            t if !(0.0..=0.8).contains(&t) => 0.0,
            t if t < 0.05 => 1.0,
            t if t < 0.11 => 0.25,
            t if t < 0.17 => 0.8,
            t => 0.8 * (-(t - 0.17) / 0.12).exp(),
        };
        if flash == 0.0 {
            continue;
        }
        let (bearing, dist) = (2.0 * std::f64::consts::PI * h(2.0), 4_000.0 + 26_000.0 * h(3.0));
        return Some((flash, dist * bearing.sin(), dist * bearing.cos()));
    }
    None
}

#[cfg(test)]
mod tests {
    // tools/pin-time.ts: aero-3's strikeAt over 400 s of two storm days, quarter-second steps.
    #[test]
    fn lightning_matches_aero3() {
        let rows: &[[f64; 5]] = &include!("../tools/pin-time.storm.in");
        assert!(rows.iter().filter(|r| r[2] > 0.0).count() > 20);
        for r in rows {
            let got = super::strike_at(r[0], r[1]).unwrap_or((0.0, 0.0, 0.0));
            assert!((got.0 - r[2]).abs() < 1e-9 && (got.1 - r[3]).abs() < 1e-6 && (got.2 - r[4]).abs() < 1e-6, "{r:?} vs {got:?}");
        }
    }

    use super::*;

    // weatherFor under Bun on aero-3 at ms 1.79e12 (tools/pin-aero3.ts).
    #[test]
    fn weather_matches_aero3() {
        let ms = 1_790_000_000_000.0;
        let w = weather_for("hyderabad", ms, Some("scattered"));
        assert_eq!((w.name, w.seed, w.layout), ("scattered", 1847606327.0, Clumps));
        assert!((w.deck_m - 2058.402909617871).abs() < 1e-9 && (w.wind - 6.436464966740459).abs() < 1e-12);
        assert!((w.wind_dir - 0.4666352276759768).abs() < 1e-12);
        let d = weather_for("dubai", ms, None);
        assert_eq!((d.name, d.seed, d.layout), ("scattered", 1122039570.0, Clumps));
        assert!((d.deck_m - 1511.9492592290044).abs() < 1e-9);
        assert_eq!(weather_for("mumbai", ms, Some("storm")).seed, 519819544.0);
    }
}
