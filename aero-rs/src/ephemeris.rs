//! aero-3's sky clock (world/sky/ephemeris.ts), ported: where the sun and the moon stand over a
//! place at a moment, in the scene frame (x east, y up, z north). Solar time from UTC and
//! longitude, so no time zone table, and three panes computing from one wall second agree.

use crate::flight::RAD;
use std::f64::consts::PI;

const DAY_MS: f64 = 86_400_000.0;

#[allow(dead_code)]
/// Unit vector to a body, its height in degrees, and (the moon) the lit fraction of its disc.
pub struct Body {
    pub dir: [f64; 3],
    pub elevation_deg: f64,
    pub illumination: f64,
}

/// Days from 1970-01-01 to 1 January of the year holding day `days` (Hinnant's civil algorithms).
fn jan1(days: f64) -> f64 {
    let z = days.floor() as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // from 1 March
    let y = yoe + era * 400 + if doy >= 306 { 1 } else { 0 };
    let p = y - 1;
    (p * 365 + p.div_euclid(4) - p.div_euclid(100) + p.div_euclid(400) - 719_162) as f64
}

/// Local solar hour, 0..24.
pub fn solar_hour(ms: f64, lon_deg: f64) -> f64 {
    (ms / 3_600_000.0 + lon_deg / 15.0).rem_euclid(24.0)
}

/// The moment today (UTC) when it is `hour` local solar time at `lon_deg`.
pub fn at_solar_hour(ms: f64, lon_deg: f64, hour: f64) -> f64 {
    (ms / DAY_MS).floor() * DAY_MS + (hour - lon_deg / 15.0) * 3_600_000.0
}

// The asin arguments are clamped: rounding can leave one a hair past 1 (the sun or moon
// overhead, in the tropics) and asin would answer NaN for that frame.
pub fn sun_at(ms: f64, lat_deg: f64, lon_deg: f64) -> Body {
    // JS: (ms - Date.UTC(year, 0, 0)) / DAY, and day 0 of January is 31 December.
    let day_of_year = ms / DAY_MS - (jan1(ms / DAY_MS) - 1.0);
    let decl = -23.44 * (2.0 * PI / 365.0 * (day_of_year + 10.0)).cos() * RAD;
    let b = 2.0 * PI / 365.0 * (day_of_year - 81.0);
    let eot_min = 9.87 * (2.0 * b).sin() - 7.53 * b.cos() - 1.5 * b.sin();
    let ha = (solar_hour(ms, lon_deg) + eot_min / 60.0 - 12.0) * 15.0 * RAD;
    let lat = lat_deg * RAD;
    let el = (lat.sin() * decl.sin() + lat.cos() * decl.cos() * ha.cos()).clamp(-1.0, 1.0).asin();
    let az = (-ha.sin()).atan2(decl.tan() * lat.cos() - lat.sin() * ha.cos());
    Body { dir: [az.sin() * el.cos(), el.sin(), az.cos() * el.cos()], elevation_deg: el / RAD, illumination: 1.0 }
}

/// aero-2's low-precision series, good to about a degree. Pinned here; drawn with the sky work.
#[allow(dead_code)]
pub fn moon_at(ms: f64, lat_deg: f64, lon_deg: f64) -> Body {
    let d = ms / DAY_MS - 10_957.5;
    let (l, m, f) = ((218.316 + 13.176_396 * d) * RAD, (134.963 + 13.064_993 * d) * RAD, (93.272 + 13.229_35 * d) * RAD);
    let lambda = l + 6.289 * RAD * m.sin();
    let beta = 5.128 * RAD * f.sin();
    let eps = 23.439 * RAD;
    let dec = (beta.sin() * eps.cos() + beta.cos() * eps.sin() * lambda.sin()).clamp(-1.0, 1.0).asin();
    let ra = (lambda.sin() * eps.cos() - beta.tan() * eps.sin()).atan2(lambda.cos());
    let ha = crate::stars::sidereal_deg(ms, lon_deg) * RAD - ra;
    let lat = lat_deg * RAD;
    let alt = (lat.sin() * dec.sin() + lat.cos() * dec.cos() * ha.cos()).clamp(-1.0, 1.0).asin();
    let az = ha.sin().atan2(ha.cos() * lat.sin() - dec.tan() * lat.cos()) + PI;
    let sun_m = (357.528 + 0.985_600_3 * d) * RAD;
    let sun_lambda = (280.46 + 0.985_647_4 * d) * RAD + (1.915 * sun_m.sin() + 0.02 * (2.0 * sun_m).sin()) * RAD;
    Body { dir: [az.sin() * alt.cos(), alt.sin(), az.cos() * alt.cos()], elevation_deg: alt / RAD, illumination: (1.0 - (lambda - sun_lambda).cos()) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    // tools/pin-time.ts: aero-3's sunAt and moonAt for moments across years, a leap day and both hemispheres.
    #[test]
    fn sun_and_moon_match_aero3() {
        let rows: &[[f64; 12]] = &include!("../tools/pin-time.sky.in");
        assert!(rows.len() >= 40);
        for r in rows {
            let (s, m) = (sun_at(r[0], r[1], r[2]), moon_at(r[0], r[1], r[2]));
            let got = [s.dir[0], s.dir[1], s.dir[2], s.elevation_deg, m.dir[0], m.dir[1], m.dir[2], m.elevation_deg, m.illumination];
            for (g, w) in got.iter().zip(&r[3..]) {
                assert!((g - w).abs() < 1e-9, "{r:?}: {g} vs {w}");
            }
        }
    }
}
