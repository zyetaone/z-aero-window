//! aero-3's night sky (world/sky/stars.ts), ported: the Yale Bright Star Catalog plus 9,000 faint
//! Milky Way points, one additive cloud of 2 px squares (PointsCloudSystem's pointSize 2) at
//! 800 km, turned by local sidereal time. aero-3 turns it on the CPU once a second; here the
//! shader turns it from (lat, lst) in the frame uniform, which costs the GPU the same per point.

use crate::flight::{noise1, Rng, RAD};

/// The catalogue, read from aero-3's own vendored copy so the two never drift.
const CATALOGUE: &str = include_str!("../../aero-3/src/world/sky/star-catalogue.ts");
const MILKY_WAY_POINTS: usize = 9_000;
const MILKY_WAY_RICH_POINTS: usize = 24_000;

/// One point: RA and Dec (radians) and its colour before the night's fade.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Star {
    pub ra_dec: [f32; 2],
    pub color: [f32; 3],
}

fn base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let s: Vec<u8> = s.bytes().filter(|&c| c != b'=').map(val).collect();
    s.chunks(4)
        .flat_map(|q| {
            let n = q.iter().enumerate().fold(0u32, |n, (i, &v)| n | (v as u32) << (18 - 6 * i));
            n.to_be_bytes()[1..q.len()].to_vec()
        })
        .collect()
}

/// star-catalogue.ts yaleCatalog: (ra°, dec°, vmag, bv) per star.
fn yale() -> Vec<[f64; 4]> {
    let b64 = CATALOGUE.split("const B64 =").nth(1).and_then(|s| s.split('\'').nth(1)).expect("B64 in star-catalogue.ts");
    base64(b64)
        .chunks_exact(8)
        .map(|r| {
            let u16 = |o: usize| ((r[o] as u32) << 8 | r[o + 1] as u32) as f64 / 65535.0;
            [u16(0) * 360.0, u16(2) * 180.0 - 90.0, r[4] as f64 / 20.0 - 2.0, r[5] as f64 / 60.0 - 0.5]
        })
        .collect()
}

/// stars.ts milkyWay: (ra°, dec°, k) along the galactic plane.
fn milky_way(seed: f64, count: usize) -> Vec<[f64; 3]> {
    let mut r = Rng::new(seed);
    let (ra_g, dec_g, l_ncp) = (192.85948 * RAD, 27.12825 * RAD, 122.932 * RAD);
    (0..count)
        .map(|_| {
            let l = 2.0 * std::f64::consts::PI * r.next();
            let b = (r.next() + r.next() + r.next() - 1.5) * 9.0 * RAD;
            let d = l_ncp - l;
            let sin_dec = dec_g.sin() * b.sin() + dec_g.cos() * b.cos() * d.cos();
            let dec = sin_dec.asin() / RAD;
            let ra = ((ra_g + (b.cos() * d.sin()).atan2(dec_g.cos() * b.sin() - dec_g.sin() * b.cos() * d.cos())) / RAD + 360.0) % 360.0;
            let off = (((l + std::f64::consts::PI) % (2.0 * std::f64::consts::PI)) - std::f64::consts::PI) / (50.0 * RAD);
            let bulge = 0.5 + 0.5 * (-(off * off)).exp();
            [ra, dec, 0.16 * bulge * (0.4 + 0.6 * noise1(seed, l * 12.0))]
        })
        .collect()
}

/// createStars' points and colours, in its order: the catalogue, then the galaxy (`aero-3` count).
pub fn build() -> Vec<Star> {
    build_with_galaxy(MILKY_WAY_POINTS)
}

/// Richer 32k-star sky for 16 GB Raspberry Pi 5 (`!aero3_look`), keeping `--look aero3` untouched.
pub fn build_rich() -> Vec<Star> {
    build_with_galaxy(MILKY_WAY_RICH_POINTS)
}

fn build_with_galaxy(galaxy_points: usize) -> Vec<Star> {
    let star = |ra: f64, dec: f64, c: [f64; 3]| Star { ra_dec: [(ra * RAD) as f32, (dec * RAD) as f32], color: c.map(|v| v as f32) };
    let yale = yale().into_iter().map(|[ra, dec, vmag, bv]| {
        // Magnitude to brightness (each step ~2.5x dimmer), B-V to a blue-white-orange tint.
        let k = 2.512f64.powf(1.5 - vmag).min(1.0).sqrt();
        let t = ((bv + 0.3) / 2.0).clamp(0.0, 1.0);
        star(ra, dec, [k * (0.75 + 0.25 * t), k * (0.85 - 0.05 * t), k * (1.0 - 0.35 * t)])
    });
    let galaxy = milky_way(0x9a1ac as f64, galaxy_points).into_iter().map(|[ra, dec, k]| star(ra, dec, [k, k * 0.95, k * 0.85]));
    yale.chain(galaxy).collect()
}

/// ephemeris.ts siderealDeg.
pub fn sidereal_deg(ms: f64, lon_deg: f64) -> f64 {
    (280.46061837 + 360.98564736629 * (ms / 86_400_000.0 - 10_957.5) + lon_deg) % 360.0
}

#[cfg(test)]
mod tests {
    use super::*;

    // createStars over Hyderabad turned to ms 1.79e12 under Bun (tools/pin-aero3.ts): position and
    // colour of the first catalogue star and the last galaxy grain. The position is stars.ts's
    // updateParticle, which the shader's star_vs repeats.
    #[test]
    fn sky_matches_aero3() {
        let s = build();
        assert_eq!(s.len(), 17_404);
        let (lat, lst) = (17.4435 * RAD, sidereal_deg(1_790_000_000_000.0, 78.3772) * RAD);
        let at = |p: Star| {
            let (h, d) = (lst - p.ra_dec[0] as f64, p.ra_dec[1] as f64);
            let east = -d.cos() * h.sin();
            let north = d.sin() * lat.cos() - d.cos() * h.cos() * lat.sin();
            let up = d.sin() * lat.sin() + d.cos() * h.cos() * lat.cos();
            [east * 800_000.0, up * 800_000.0, north * 800_000.0, p.color[0] as f64, p.color[1] as f64, p.color[2] as f64]
        };
        let close = |got: [f64; 6], e: [f64; 6]| assert!(got.iter().zip(e).all(|(x, y)| (x - y).abs() <= 1e-4 * y.abs().max(1.0)), "{got:?} vs {e:?}");
        close(at(s[0]), [747248.625, 270360.9375, -92327.828125, 0.10141322016716003, 0.08935327082872391, 0.08277511596679688]);
        close(at(s[17_403]), [306383.59375, 490990.84375, 552319.75, 0.04018774256110191, 0.03817835450172424, 0.0341595821082592]);
    }
}
