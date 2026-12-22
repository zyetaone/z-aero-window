//! aero-3's trees (world/ground/trees.ts): green dots where the imagery says vegetation.
//! From cruise a tree is a few pixels; a clump reads as a speckle of green. Instanced
//! billboard quads, one draw call. ponytail: one shape, not three; full 3D trees if
//! the flight ever comes in low.

use crate::flight::hash;
use crate::terrain::Ground;
use image::RgbaImage;

/// Sampling step across near-patch vegetation, m (finer density for 16 GB Pi 5).
const STEP_M: f64 = 28.0;
/// Reach around the orbit pin so green canopy extends across the full low-cruise horizon.
const RADIUS_M: f64 = 13_000.0;
/// Instanced billboard trees (~2.3 MB VRAM on desktop, 18k on Pi 5 V3D to save vertex shading, 1 draw call).
const MAX_TREES: usize = if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 18_000 } else { 65_000 };

/// One tree instance: position and colour.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Tree {
    /// World position (x, y, z).
    pub pos: [f32; 3],
    /// Size in metres (w, h).
    pub size: [f32; 2],
    /// Linear RGB colour and alpha (unused).
    pub color: [f32; 4],
}

/// Green dominant and not overly bright: summer NAIP park canopies, boulevard trees, golf courses,
/// and desert oasis palms, while rejecting bright roofs, dry sand, and shallow teal coastal water.
fn vegetation(r: u8, g: u8, b: u8) -> bool {
    let (r, g, b) = (r as f64, g as f64, b as f64);
    g > 28.0 && g > r * 1.02 && g > b * 1.13 && r + g + b < 375.0
}

fn sample_bounds(img: &RgbaImage, bounds: [f32; 4], x: f64, z: f64) -> Option<[u8; 3]> {
    if bounds[3] < 0.5 || bounds[2] <= 0.0 {
        return None;
    }
    let u = (x - bounds[0] as f64) * bounds[2] as f64;
    let v = (-z - bounds[1] as f64) * bounds[2] as f64;
    if !(0.02..=0.98).contains(&u) || !(0.02..=0.98).contains(&v) {
        return None;
    }
    let px = (u * img.width() as f64).floor() as u32;
    let py = (v * img.height() as f64).floor() as u32;
    let p = img.get_pixel(px.min(img.width() - 1), py.min(img.height() - 1)).0;
    Some([p[0], p[1], p[2]])
}

/// Sample the sharpest available imagery (`detail` z15 -> `close` z14 -> `near` z12) at scene metres `(x, z)`.
fn sample_best(ground: &Ground, near_size_m: f64, x: f64, z: f64) -> Option<[u8; 3]> {
    if let Some((d_img, d_b)) = &ground.detail
        && let Some(rgb) = sample_bounds(d_img, *d_b, x, z)
    {
        return Some(rgb);
    }
    if let Some((c_img, c_b)) = &ground.close
        && let Some(rgb) = sample_bounds(c_img, *c_b, x, z)
    {
        return Some(rgb);
    }
    let img = &ground.near.imagery;
    let half = near_size_m / 2.0;
    let u = (x + half) / near_size_m;
    let v = (-z + half) / near_size_m;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return None;
    }
    let px = (u * img.width() as f64).floor() as u32;
    let py = (v * img.height() as f64).floor() as u32;
    let p = img.get_pixel(px.min(img.width() - 1), py.min(img.height() - 1)).0;
    Some([p[0], p[1], p[2]])
}

/// Build trees around `center` (scene metres), sampling high-res NAIP/Sentinel foliage where present.
pub fn build(ground: &Ground, center: (f64, f64)) -> Vec<Tree> {
    let near_size_m = ground.near_size_m();

    // Green pixels first, then a hashed keep-rate that fits the budget evenly.
    let mut green: Vec<(f64, f64, [u8; 3])> = Vec::new();
    let mut dz = -RADIUS_M;
    while dz < RADIUS_M {
        let mut dx = -RADIUS_M;
        while dx < RADIUS_M {
            if dx * dx + dz * dz <= RADIUS_M * RADIUS_M {
                let (x, z) = (center.0 + dx, center.1 + dz);
                if let Some(rgb) = sample_best(ground, near_size_m, x, z)
                    && vegetation(rgb[0], rgb[1], rgb[2])
                {
                    green.push((x, z, rgb));
                }
            }
            dx += STEP_M;
        }
        dz += STEP_M;
    }

    // 3.5 trees per cluster on average.
    let keep = (MAX_TREES as f64 / (green.len() as f64 * 3.5)).min(1.0);
    let mut out = Vec::with_capacity(MAX_TREES);

    for (x, z, [pr, pg, pb]) in green {
        let seed = ((x / STEP_M).floor() as i64).wrapping_mul(73_856_093)
            ^ ((z / STEP_M).floor() as i64).wrapping_mul(19_349_663);
        let seed = seed as u32 as f64;
        if hash(seed + 0x7ee as f64) > keep {
            continue;
        }
        // A clump: 1-6 trees thrown around the pixel's centre.
        let n = 1 + (hash(seed) * 6.0).floor() as u32;
        for k in 0..n {
            if out.len() >= MAX_TREES {
                break;
            }
            let h = seed + k as f64 * 7.0;
            let (a, r) = (hash(h + 1.0) * 2.0 * std::f64::consts::PI, hash(h + 2.0).powf(1.5) * STEP_M * 0.9);
            let (tx, tz) = (x + STEP_M / 2.0 + a.cos() * r, z + STEP_M / 2.0 + a.sin() * r);
            let y = ground.ground_at(tx, tz);
            // Mostly small, a few big: 5-23 m tall.
            let tall = 5.0 + hash(h + 3.0).powi(2) * 18.0;
            // Greens of the place: a base canopy green leaning 40% to the pixel.
            let k2 = 0.7 + hash(h + 5.0) * 0.45;
            let lin = |c: u8| (c as f64 / 255.0).powf(2.2) * 1.4;
            let cr = (0.6 * 0.15 + 0.4 * lin(pr)) * k2;
            let cg = (0.6 * 0.26 + 0.4 * lin(pg)) * k2;
            let cb = (0.6 * 0.1 + 0.4 * lin(pb)) * k2;
            out.push(Tree {
                pos: [tx as f32, (y + tall * 0.5) as f32, tz as f32],
                size: [tall as f32 * 0.8, tall as f32],
                color: [cr as f32, cg as f32, cb as f32, 1.0],
            });
        }
        if out.len() >= MAX_TREES {
            break;
        }
    }
    out
}
