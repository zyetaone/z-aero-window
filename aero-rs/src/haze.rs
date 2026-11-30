//! aero-3's city haze (world/city/haze.ts with ground/maps.ts lightDome), ported: one additive
//! 48x48 sheet 450 m over the near patch, bent by the curve, carrying the near patch's VIIRS
//! blurred into a dome and broken up by fbm. Drawn only while its gain is over 0.002, as aero-3.

use crate::flight::fbm;
use image::{imageops, RgbaImage};

const ABOVE_M: f64 = 450.0;
const SUB: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

/// maps.ts lightDome: 256² amber dome where the city is densest.
/// ponytail: the browser's drawImage steps (768, 192, 64, back to 256) are bilinear resizes here;
/// a canvas's downscale filter differs a little, so the dome is not pinned.
pub fn dome(lights: &RgbaImage) -> RgbaImage {
    let mut src = lights.clone();
    for side in [768, 192, 64, 256] {
        src = imageops::resize(&src, side, side, imageops::FilterType::Triangle);
    }
    RgbaImage::from_fn(256, 256, |x, y| {
        let [r, g, b, _] = src.get_pixel(x, y).0;
        let t = smoothstep(0.35, 0.75, r.max(g).max(b) as f64 / 255.0);
        let k = t * (0.45 + 0.9 * fbm(0x4a2e as f64, x as f64 / 24.0, y as f64 / 24.0));
        // Canvas bytes clamp: 255 * k past 1 saturates.
        image::Rgba([255.0 * k, 165.0 * k, 90.0 * k, 255.0].map(|v| v.round().clamp(0.0, 255.0) as u8))
    })
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// createHaze's sheet: CreateGround(size, 48 subdivisions) lifted to ground + 450 m less the curve's drop.
/// Its texture runs north (v 0) to south, east with u, as Babylon maps the ground's UVs.
pub fn sheet(size_m: f64, ground_m: f64) -> (Vec<Vertex>, Vec<u32>) {
    let n = SUB + 1;
    let vertices = (0..n * n)
        .map(|i| {
            let (u, v) = ((i % n) as f64 / SUB as f64, (i / n) as f64 / SUB as f64);
            let (x, z) = ((u - 0.5) * size_m, (0.5 - v) * size_m);
            Vertex { pos: [x as f32, (ground_m + ABOVE_M - crate::terrain::drop(x, z)) as f32, z as f32], uv: [u as f32, v as f32] }
        })
        .collect();
    let indices = (0..SUB * SUB)
        .flat_map(|c| {
            let i = (c / SUB * n + c % SUB) as u32;
            let n = n as u32;
            [i, i + 1, i + n, i + 1, i + n + 1, i + n]
        })
        .collect();
    (vertices, indices)
}
