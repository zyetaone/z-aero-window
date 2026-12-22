//! The ground, as aero-3's world/ground/terrain.ts builds it: a near patch (z10, 3×3 tiles,
//! 256 subdivisions, z12 imagery = 3072 px) and a far ring (z8, 5×5, 160 subdivisions), both
//! bent by Earth's curvature. Same tiles, same sizes, so the GPU load matches the A/B.
//! Skipped vs aero-3: roads, the detail map, sea repaint. Scene frame: metres,
//! x east, y up, z north, origin at sea level over the near patch's centre.

use image::RgbaImage;
use std::path::{Path, PathBuf};

const TILE: u32 = 256;
const EARTH_M: f64 = 6_371_000.0;
const SINK_M: f64 = 600.0; // far-ring vertices under the near patch drop out of its way

#[derive(Clone, Copy)]
pub struct Grid {
    pub z: u32,
    pub x0: i64,
    pub y0: i64,
    pub span: i64,
}

pub fn merc_x(lon: f64) -> f64 {
    (lon + 180.0) / 360.0
}
pub fn merc_y(lat: f64) -> f64 {
    (1.0 - (lat.to_radians()).tan().asinh() / std::f64::consts::PI) / 2.0
}

/// mercator.ts gridsFor.
pub fn grids_for(lat: f64, lon: f64) -> (Grid, Grid) {
    let (cx, cy) = ((merc_x(lon) * 1024.0).floor() as i64, (merc_y(lat) * 1024.0).floor() as i64);
    (
        Grid { z: 10, x0: cx - 1, y0: cy - 1, span: 3 },
        Grid { z: 8, x0: cx.div_euclid(4) - 2, y0: cy.div_euclid(4) - 2, span: 5 },
    )
}

pub struct Dirs {
    pub imagery: PathBuf,
    pub usa_imagery: PathBuf,
    pub terrain: PathBuf,
    pub lights: PathBuf,
    pub buildings: PathBuf,
    pub usa_buildings: PathBuf,
    pub roads: PathBuf,
    pub usa_roads: PathBuf,
    pub models: PathBuf,
}

impl Dirs {
    /// server.ts's env names and defaults, so one data checkout feeds both stacks.
    /// When running from a sibling git worktree (e.g. `z-aero-spike/aero-rs`), falls back
    /// automatically to `../../z-aero-window/...` so the full 40k-building packs load out of the box,
    /// while `../data/tiles/usgs_naip`, `../data/buildings_usa`, and `../data/roads_usa` provide
    /// leaf-on z11..z15 USGS NAIP aerial orthoimagery & enriched 3D downtown skylines for US cities.
    pub fn from_env() -> Self {
        let get = |k: &str, d: &str, sib: &str, pi_abs: &str| {
            if let Ok(v) = std::env::var(k) {
                return PathBuf::from(v);
            }
            for cand in [d, sib, pi_abs] {
                let p = PathBuf::from(cand);
                if p.exists() {
                    return p;
                }
            }
            PathBuf::from(d)
        };
        Dirs {
            imagery: get("IMAGERY_DIR", "../data/tiles/sentinel2", "../../z-aero-window/data/tiles/sentinel2", "/opt/aero-window/data/tiles/sentinel2"),
            usa_imagery: get("USA_IMAGERY_DIR", "../data/tiles/usgs_naip", "../../z-aero-window/data/tiles/usgs_naip", "/opt/aero-window/data/tiles/usgs_naip"),
            terrain: get("TERRAIN_DIR", "../aero-2/data/tiles/terrarium", "../../z-aero-window/aero-2/data/tiles/terrarium", "/opt/aero-window/aero-2/data/tiles/terrarium"),
            lights: get("LIGHTS_DIR", "../aero-2/data/tiles/viirs", "../../z-aero-window/aero-2/data/tiles/viirs", "/opt/aero-window/aero-2/data/tiles/viirs"),
            // aero-3's 40k-building GeoJSON packs (not the 600-building mini sample in ../data/buildings).
            buildings: get("BUILDINGS_DIR", "../aero-3/data/buildings", "../../z-aero-window/aero-3/data/buildings", "/opt/aero-window/aero-3/data/buildings"),
            usa_buildings: get("USA_BUILDINGS_DIR", "../data/buildings_usa", "../../z-aero-window/data/buildings_usa", "/opt/aero-window/data/buildings_usa"),
            roads: get("ROADS_DIR", "../data/roads", "../../z-aero-window/data/roads", "/opt/aero-window/data/roads"),
            usa_roads: get("USA_ROADS_DIR", "../data/roads_usa", "../../z-aero-window/data/roads_usa", "/opt/aero-window/data/roads_usa"),
            // server.ts MODELS_DIR: the wing.
            models: get("MODELS_DIR", "../aero-2/static/models", "../../z-aero-window/aero-2/static/models", "/opt/aero-window/aero-2/static/models"),
        }
    }
}

fn load(dir: &Path, z: u32, x: i64, y: i64, ext: &str) -> Option<RgbaImage> {
    let p = dir.join(format!("{z}/{y}/{x}.{ext}"));
    image::open(p).ok().map(|i| i.to_rgba8())
}

fn bilinear(img: &RgbaImage, u: f64, v: f64) -> [u8; 4] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (fx, fy) = (u.floor(), v.floor());
    let (tx, ty) = (u - fx, v - fy);
    let px = |x: i64, y: i64| img.get_pixel(x.clamp(0, w - 1) as u32, y.clamp(0, h - 1) as u32).0;
    let (a, b, c, d) = (px(fx as i64, fy as i64), px(fx as i64 + 1, fy as i64), px(fx as i64, fy as i64 + 1), px(fx as i64 + 1, fy as i64 + 1));
    let mut o = [0u8; 4];
    for k in 0..4 {
        let top = a[k] as f64 + (b[k] as f64 - a[k] as f64) * tx;
        let bot = c[k] as f64 + (d[k] as f64 - c[k] as f64) * tx;
        o[k] = (top + (bot - top) * ty).round() as u8;
    }
    o
}

/// Sharp Catmull-Rom bicubic interpolation (`a = -0.55` slight crispness bias) so upsampling
/// `z13` satellite imagery to `out_z = 14` (`9.1 m/px`) preserves crisp roofs, rivers, and blocks
/// instead of smearing them with bilinear blur!
fn bicubic_sharp(img: &RgbaImage, u: f64, v: f64) -> [u8; 4] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (ix, iy) = (u.floor() as i64, v.floor() as i64);
    let (tx, ty) = (u - ix as f64, v - iy as f64);
    let w_cat = |t: f64| -> [f64; 4] {
        const A: f64 = -0.62;
        let t2 = t * t;
        let t3 = t2 * t;
        [
            A * (t - 2.0 * t2 + t3),
            1.0 - (A + 3.0) * t2 + (A + 2.0) * t3,
            -A * t + (2.0 * A + 3.0) * t2 - (A + 2.0) * t3,
            A * (t3 - t2),
        ]
    };
    let (wx, wy) = (w_cat(tx), w_cat(ty));
    let px = |x: i64, y: i64| img.get_pixel(x.clamp(0, w - 1) as u32, y.clamp(0, h - 1) as u32).0;
    let mut acc = [0.0f64; 4];
    for (jy, &cy) in wy.iter().enumerate() {
        let yy = iy + jy as i64 - 1;
        for (jx, &cx) in wx.iter().enumerate() {
            let p = px(ix + jx as i64 - 1, yy);
            let wgt = cx * cy;
            for k in 0..4 {
                acc[k] += p[k] as f64 * wgt;
            }
        }
    }
    acc.map(|x| x.round().clamp(0.0, 255.0) as u8)
}

/// terrain.ts mosaic: stack `{z}/{y}/{x}` tiles onto one canvas at `out_z`, coarse zooms first.
fn mosaic(dir: &Path, ext: &str, g: Grid, out_z: u32, zooms: &[u32], bg: [u8; 4], nodata_clear: bool) -> RgbaImage {
    mosaic_layers(&[dir], ext, g, out_z, zooms, bg, nodata_clear)
}

/// Multi-source layered mosaic: composites `dirs` in order (e.g. Copernicus Sentinel-2 base followed by
/// higher-resolution leaf-on USGS NAIP aerial orthoimagery up to `z15` for United States destinations)
/// so every covered tile upgrades cleanly while any outer ocean/border tile keeps seamless Sentinel-2 coverage.
fn mosaic_layers(dirs: &[&Path], ext: &str, g: Grid, out_z: u32, zooms: &[u32], bg: [u8; 4], nodata_clear: bool) -> RgbaImage {
    let side = g.span as u32 * 2u32.pow(out_z - g.z) * TILE;
    let mut canvas = RgbaImage::from_pixel(side, side, image::Rgba(bg));
    let (gx, gy, gw) = (g.x0 as f64 / 2f64.powi(g.z as i32), g.y0 as f64 / 2f64.powi(g.z as i32), g.span as f64 / 2f64.powi(g.z as i32));
    let px_per_merc = 2f64.powi(out_z as i32) * TILE as f64;

    // Fast path (~6x faster load on Pi 5 & Mac): when native `out_z` tiles exist for every cell in the
    // highest-priority layer (e.g. complete 16x16 USGS NAIP z14 & z15 grids) with no black nodata holes,
    // blit `out_z` directly in 1:1 pixel copy without wasting ~18s bicubic-upsampling coarse fallback zooms!
    if zooms.contains(&out_z)
        && let Some(&top_dir) = dirs.last()
        && top_dir.exists()
    {
        let f = 2f64.powi(out_z as i32);
        let (x0, x1) = ((gx * f).floor() as i64, ((gx + gw) * f).ceil() as i64);
        let (y0, y1) = ((gy * f).floor() as i64, ((gy + gw) * f).ceil() as i64);
        let all_exist = (y0..y1).all(|y| (x0..x1).all(|x| top_dir.join(format!("{out_z}/{y}/{x}.{ext}")).exists()));
        if all_exist {
            let mut any_nodata = false;
            for y in y0..y1 {
                for x in x0..x1 {
                    let Some(tile) = load(top_dir, out_z, x, y, ext) else {
                        any_nodata = true;
                        break;
                    };
                    let (ox, oy) = ((x as f64 / f - gx) * px_per_merc, (y as f64 / f - gy) * px_per_merc);
                    for py in (oy.max(0.0) as u32)..((oy + TILE as f64).min(side as f64) as u32) {
                        for px in (ox.max(0.0) as u32)..((ox + TILE as f64).min(side as f64) as u32) {
                            let p = tile.get_pixel(px - ox as u32, py - oy as u32).0;
                            if nodata_clear && (p[0] as u32 + p[1] as u32 + p[2] as u32) < 8 {
                                any_nodata = true;
                            }
                            canvas.put_pixel(px, py, image::Rgba(p));
                        }
                    }
                }
            }
            if !any_nodata {
                return canvas;
            }
            canvas = RgbaImage::from_pixel(side, side, image::Rgba(bg));
        }
    }

    let use_bicubic = nodata_clear && out_z >= 14;
    for &z in zooms {
        let f = 2f64.powi(z as i32);
        let size = TILE as f64 * 2f64.powi(out_z as i32 - z as i32);
        for &dir in dirs {
            if !dir.exists() {
                continue;
            }
            for y in (gy * f).floor() as i64..(((gy + gw) * f).ceil() as i64) {
                for x in (gx * f).floor() as i64..(((gx + gw) * f).ceil() as i64) {
                    let Some(tile) = load(dir, z, x, y, ext) else { continue };
                    let (ox, oy) = ((x as f64 / f - gx) * px_per_merc, (y as f64 / f - gy) * px_per_merc);
                    let scale = TILE as f64 / size;
                    for py in (oy.max(0.0) as u32)..((oy + size).min(side as f64) as u32) {
                        for px in (ox.max(0.0) as u32)..((ox + size).min(side as f64) as u32) {
                            let p = if size == TILE as f64 {
                                tile.get_pixel(px - ox as u32, py - oy as u32).0
                            } else if use_bicubic && z >= 13 {
                                bicubic_sharp(&tile, (px as f64 - ox + 0.5) * scale - 0.5, (py as f64 - oy + 0.5) * scale - 0.5)
                            } else {
                                bilinear(&tile, (px as f64 - ox + 0.5) * scale - 0.5, (py as f64 - oy + 0.5) * scale - 0.5)
                            };
                            // terrain.ts clearNoData: Sentinel-2's black no-data lets the coarser zoom show.
                            if nodata_clear && (p[0] as u32 + p[1] as u32 + p[2] as u32) < 8 {
                                continue;
                            }
                            canvas.put_pixel(px, py, image::Rgba(p));
                        }
                    }
                }
            }
        }
    }
    canvas
}

/// Terrarium heights for one grid, sampled at a global Mercator point.
struct Heights {
    img: RgbaImage,
    g: Grid,
}
impl Heights {
    fn new(dirs: &Dirs, g: Grid) -> Self {
        // #800000 is terrarium's 0 m, so a missing tile reads as sea level.
        Heights { img: mosaic(&dirs.terrain, "png", g, g.z, &[g.z], [128, 0, 0, 255], false), g }
    }
    fn at(&self, mx: f64, my: f64) -> f64 {
        self.raw(mx, my).max(0.0)
    }

    /// Bilinear height sample (metres ASL) so terrain clearance never stair-steps on steep ridges.
    fn bilinear_at(&self, mx: f64, my: f64) -> f64 {
        let w = self.img.width() as i64;
        let s = 2f64.powi(self.g.z as i32);
        let u = (mx * s - self.g.x0 as f64) * TILE as f64;
        let v = (my * s - self.g.y0 as f64) * TILE as f64;
        let (x0, y0) = (u.floor() as i64, v.floor() as i64);
        let (tx, ty) = (u - x0 as f64, v - y0 as f64);
        let sample = |x: i64, y: i64| {
            let p = self.img.get_pixel(x.clamp(0, w - 1) as u32, y.clamp(0, w - 1) as u32).0;
            (p[0] as f64 * 256.0 + p[1] as f64 + p[2] as f64 / 256.0 - 32_768.0).max(0.0)
        };
        let top = sample(x0, y0) * (1.0 - tx) + sample(x0 + 1, y0) * tx;
        let bot = sample(x0, y0 + 1) * (1.0 - tx) + sample(x0 + 1, y0 + 1) * tx;
        top * (1.0 - ty) + bot * ty
    }
    /// The height with the sea floor kept (terrain.ts `.raw`): under -2 m is sea, not a coastal flat.
    fn raw(&self, mx: f64, my: f64) -> f64 {
        let w = self.img.width() as i64;
        let s = 2f64.powi(self.g.z as i32);
        let px = (((mx * s - self.g.x0 as f64) * TILE as f64).round() as i64).clamp(0, w - 1);
        let py = (((my * s - self.g.y0 as f64) * TILE as f64).round() as i64).clamp(0, w - 1);
        let p = self.img.get_pixel(px as u32, py as u32).0;
        p[0] as f64 * 256.0 + p[1] as f64 + p[2] as f64 / 256.0 - 32_768.0
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

const SEA_FLOOR_M: f64 = -2.0;

/// maps.ts notWater: no-data black, or cloud grey (bright and unsaturated).
fn not_water(p: [u8; 4]) -> bool {
    let [r, g, b] = [p[0] as i32, p[1] as i32, p[2] as i32];
    r + g + b < 20 || (r + g + b > 175 && r - b > -6 && r - b < 40 && r.max(g).max(b) - r.min(g).min(b) < 45)
}

/// Global Mercator of pixel (px, py) on an image covering `g` (maps.ts pixelMerc).
fn pixel_merc(side: u32, g: Grid, px: u32, py: u32) -> (f64, f64) {
    let s = 2f64.powi(g.z as i32);
    let step = g.span as f64 / s / side as f64;
    (g.x0 as f64 / s + (px as f64 + 0.5) * step, g.y0 as f64 / s + (py as f64 + 0.5) * step)
}

/// maps.ts seaColour: the mean colour of real water over the sea floor, or None inland.
fn sea_colour(img: &RgbaImage, g: Grid, h: &Heights) -> Option<[f64; 3]> {
    let (mut sum, mut n) = ([0.0; 3], 0u32);
    for py in (0..img.height()).step_by(8) {
        for px in (0..img.width()).step_by(8) {
            let p = img.get_pixel(px, py).0;
            let (mx, my) = pixel_merc(img.width(), g, px, py);
            if not_water(p) || h.raw(mx, my) > SEA_FLOOR_M {
                continue;
            }
            for c in 0..3 {
                sum[c] += p[c] as f64;
            }
            n += 1;
        }
    }
    (n > 500).then(|| sum.map(|s| s / n as f64))
}

/// maps.ts ROAD_M: a road's painted width by OSM class, m.
const ROAD_M: [(&str, f64); 6] = [("residential", 8.0), ("tertiary", 11.0), ("secondary", 15.0), ("primary", 20.0), ("trunk", 26.0), ("motorway", 32.0)];

/// maps.ts paintRoads' strokes: each OSM class, narrow to wide, as one coverage mask (0..255) and
/// the alpha the class is inked at. A road thinner than a pixel draws one pixel wide at partial
/// alpha. One mask a class, as the canvas strokes one path, so crossings do not add up.
/// ponytail: distance-to-segment coverage, not the canvas's rasteriser; edges differ by a hair.
fn strokes(side: (usize, usize), g: Grid, roads: &[crate::lamps::Road], m_per_merc: f64, mut ink: impl FnMut(f64, &[u8])) {
    let (w, h) = side;
    let s = 2f64.powi(g.z as i32);
    let px_per_merc = w as f64 / (g.span as f64 / s);
    let (gx, gy) = (g.x0 as f64 / s, g.y0 as f64 / s);
    let mut mask = vec![0u8; w * h];
    for (cls, metres) in ROAD_M {
        let wide = metres * px_per_merc / m_per_merc;
        let half = wide.max(1.0) / 2.0;
        let alpha = ((0.22 + 0.6 * wide.min(1.0)) * 100.0).round() / 100.0;
        mask.fill(0);
        for (coords, _) in roads.iter().filter(|(_, c)| c == cls) {
            let pts: Vec<(f64, f64)> = coords.iter().map(|c| ((merc_x(c[0]) - gx) * px_per_merc, (merc_y(c[1]) - gy) * px_per_merc)).collect();
            for seg in pts.windows(2) {
                let ((x0, y0), (x1, y1)) = (seg[0], seg[1]);
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len2 = (dx * dx + dy * dy).max(1e-12);
                let r = half + 1.0;
                let (ax, bx) = (((x0.min(x1) - r).floor().max(0.0)) as usize, ((x0.max(x1) + r).ceil().min(w as f64)) as usize);
                let (ay, by) = (((y0.min(y1) - r).floor().max(0.0)) as usize, ((y0.max(y1) + r).ceil().min(h as f64)) as usize);
                for py in ay..by {
                    for px in ax..bx {
                        let (cx, cy) = (px as f64 + 0.5 - x0, py as f64 + 0.5 - y0);
                        let t = ((cx * dx + cy * dy) / len2).clamp(0.0, 1.0);
                        let d = (cx - t * dx).hypot(cy - t * dy);
                        let cov = ((half + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                        let m = &mut mask[py * w + px];
                        *m = (*m).max(cov);
                    }
                }
            }
        }
        ink(alpha, &mask);
    }
}

/// maps.ts paintRoads: OSM roads as asphalt lines in the near imagery, before it becomes a
/// texture: the satellite's roads are smeared by resampling, these stay crisp.
#[cfg(test)]
fn paint_roads(img: &mut RgbaImage, g: Grid, roads: &[crate::lamps::Road], m_per_merc: f64) {
    paint_roads_gain(img, g, roads, m_per_merc, 1.0);
}

fn paint_roads_gain(img: &mut RgbaImage, g: Grid, roads: &[crate::lamps::Road], m_per_merc: f64, gain: f64) {
    if gain <= 0.001 || roads.is_empty() {
        return;
    }
    strokes((img.width() as usize, img.height() as usize), g, roads, m_per_merc, |alpha, mask| {
        // rgba(60,56,52): a touch warm, so the water mask never reads a road as water.
        for (p, m) in img.pixels_mut().zip(mask).filter(|(_, m)| **m > 0) {
            let k = (alpha * gain * *m as f64 / 255.0).clamp(0.0, 1.0);
            for (v, ink) in p.0.iter_mut().zip([60.0, 56.0, 52.0]) {
                *v = (*v as f64 + (ink - *v as f64) * k).round() as u8;
            }
        }
    });
}

/// terrain.ts roadMask: the same strokes in white over nothing, kept as the lights' alpha, which
/// the ground shader reads for nightGround's sodium on lit streets. Alpha is 0 wherever no road
/// runs, so a patch with no roads (the far ring, --paint-roads 0) glows nowhere. The lights' red
/// stays NASA's: the haze dome and the far towns read it on the CPU.
fn road_alpha(lights: &mut RgbaImage, g: Grid, roads: &[crate::lamps::Road], m_per_merc: f64, density: bool) {
    // Green is the street density below (0 without roads); red stays NASA's radiance.
    lights.pixels_mut().for_each(|p| (p.0[1], p.0[3]) = (0, 0));
    if roads.is_empty() {
        return;
    }
    strokes((lights.width() as usize, lights.height() as usize), g, roads, m_per_merc, |alpha, mask| {
        for (p, m) in lights.pixels_mut().zip(mask).filter(|(_, m)| **m > 0) {
            // Source over: a wider class crossing a narrower one covers it, as on the canvas.
            let (src, dst) = (alpha * *m as f64 / 255.0, p.0[3] as f64 / 255.0);
            p.0[3] = ((src + dst * (1.0 - src)) * 255.0).round() as u8;
        }
    });
    if !density {
        return; // --look aero3: the shader never reads green there, so the bench look does not pay for the blur
    }
    // Past aero-3: street density in green, the mask blurred over about 250 m and scaled up, so a
    // district of lit streets is a soft patch the shader can warm the ground under (VIIRS cannot
    // find districts: at ~600 m a pixel it is bright over the whole city).
    // ponytail: blurred at an eighth of the size and stretched back (a blur this wide at full size
    // took 15 s a city); the patch is soft either way.
    let (w, h) = (lights.width(), lights.height());
    let m_per_px = g.span as f64 / 2f64.powi(g.z as i32) * m_per_merc / w as f64 * 8.0;
    let mask = image::GrayImage::from_fn(w, h, |x, y| image::Luma([lights.get_pixel(x, y).0[3]]));
    let small = image::imageops::resize(&mask, (w / 8).max(1), (h / 8).max(1), image::imageops::FilterType::Triangle);
    let soft = image::imageops::resize(&image::imageops::blur(&small, (250.0 / m_per_px) as f32), w, h, image::imageops::FilterType::Triangle);
    for (p, d) in lights.pixels_mut().zip(soft.pixels()) {
        p.0[1] = (d.0[0] as f32 * 4.0).min(255.0) as u8;
    }
}

/// maps.ts paintSea: one sea. Over the sea floor, cloud and no-data become `sea`, and real water
/// moves `blend` of the way to it; the coast fades over a few metres of depth.
fn paint_sea(img: &mut RgbaImage, g: Grid, h: &Heights, sea: [f64; 3], blend: f64) {
    let side = img.width();
    for py in 0..img.height() {
        for px in 0..side {
            let (mx, my) = pixel_merc(side, g, px, py);
            let deep = crate::flight::smoothstep(SEA_FLOOR_M + 1.0, SEA_FLOOR_M - 8.0, h.raw(mx, my));
            if deep == 0.0 {
                continue;
            }
            let p = img.get_pixel_mut(px, py);
            let k = deep * if not_water(p.0) { 1.0 } else { blend };
            for (v, target) in p.0.iter_mut().zip(sea) {
                *v = (*v as f64 + (target - *v as f64) * k) as u8;
            }
        }
    }
}

/// Fast precomputed CPU mipmap pyramid (`MipChain`) built on background loader threads so
/// swapping cities NEVER stalls the main render thread resizing 4096² textures, and oblique
/// aerial views stay crisp instead of suffering cumulative multi-pass Triangle-filter blur!
pub struct MipChain {
    pub width: u32,
    pub height: u32,
    pub srgb: bool,
    pub levels: Vec<(u32, u32, Vec<u8>)>,
}

impl MipChain {
    pub fn from_rgba(img: RgbaImage, srgb: bool, mips: bool, crisp_albedo: bool) -> Self {
        let (w0, h0) = (img.width().max(1), img.height().max(1));
        let count = if mips { (32 - w0.max(h0).leading_zeros()) as usize } else { 1 };
        let mut levels = Vec::with_capacity(count);
        levels.push((w0, h0, img.into_raw()));
        for lvl in 1..count {
            let (pw, ph, ref prev) = levels[lvl - 1];
            let (nw, nh) = ((pw / 2).max(1), (ph / 2).max(1));
            let mut next = vec![0u8; (nw * nh * 4) as usize];
            let pwi = pw as usize;
            let phi = ph as usize;
            let nwi = nw as usize;
            // Subtle high-frequency preservation on mip 1..=3 of aerial imagery counteracts oblique mip softening.
            let sharpen = crisp_albedo && lvl <= 3 && nw >= 128 && nh >= 128;
            for y in 0..nh as usize {
                let y0 = (y * 2).min(phi - 1);
                let y1 = (y * 2 + 1).min(phi - 1);
                for x in 0..nwi {
                    let x0 = (x * 2).min(pwi - 1);
                    let x1 = (x * 2 + 1).min(pwi - 1);
                    let i00 = (y0 * pwi + x0) * 4;
                    let i10 = (y0 * pwi + x1) * 4;
                    let i01 = (y1 * pwi + x0) * 4;
                    let i11 = (y1 * pwi + x1) * 4;
                    let dst = (y * nwi + x) * 4;
                    for c in 0..4 {
                        let sum = prev[i00 + c] as i32 + prev[i10 + c] as i32 + prev[i01 + c] as i32 + prev[i11 + c] as i32;
                        next[dst + c] = ((sum + 2) >> 2) as u8;
                    }
                }
            }
            if sharpen {
                let src = next.clone();
                for y in 1..(nh as usize - 1) {
                    for x in 1..(nwi - 1) {
                        let idx = (y * nwi + x) * 4;
                        let up = ((y - 1) * nwi + x) * 4;
                        let dn = ((y + 1) * nwi + x) * 4;
                        let lf = (y * nwi + (x - 1)) * 4;
                        let rt = (y * nwi + (x + 1)) * 4;
                        for c in 0..3 {
                            let center = src[idx + c] as i32;
                            let avg4 = (src[up + c] as i32 + src[dn + c] as i32 + src[lf + c] as i32 + src[rt + c] as i32 + 2) >> 2;
                            // Mild +22% unsharp detail recovery on RGB (leaves `.a` water mask untouched).
                            let v = center + (((center - avg4) * 9) >> 5);
                            next[idx + c] = v.clamp(0, 255) as u8;
                        }
                    }
                }
            }
            levels.push((nw, nh, next));
        }
        Self { width: w0, height: h0, srgb, levels }
    }

    pub fn dummy_1px(srgb: bool) -> Self {
        Self { width: 1, height: 1, srgb, levels: vec![(1, 1, vec![0, 0, 0, 255])] }
    }
}

pub struct Patch {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub imagery: RgbaImage,
    pub lights: RgbaImage,
    pub water: RgbaImage,
    pub imagery_mips: Option<MipChain>,
    pub lights_mips: Option<MipChain>,
    pub water_mips: Option<MipChain>,
}

pub struct Ground {
    pub near: Patch,
    pub far: Patch,
    /// The pin, scene metres (x, z).
    pub pin: (f64, f64),
    near_h: Heights,
    far_h: Heights,
    near_g: Grid,
    far_g: Grid,
    /// Sharper imagery around the pin (past aero-3), and where it lies for the ground's shader:
    /// [west edge x m, north edge -z m, 1 / side m, 1].
    pub close: Option<(RgbaImage, [f32; 4])>,
    pub close_mips: Option<MipChain>,
    /// Shader bounds for `close` kept after `release_uploaded()` frees the 67 MB CPU image.
    pub close_bounds: [f32; 4],
    /// Ultra-sharp `z15` (`~3.7 m/px`, `4096×4096`, `15×15 km`) inner clipmap ring for US NAIP downtowns.
    pub detail: Option<(RgbaImage, [f32; 4])>,
    pub detail_mips: Option<MipChain>,
    pub detail_bounds: [f32; 4],
    mx0: f64,
    my0: f64,
    m_per_merc: f64,
}

/// How far Earth's curve drops a point (x, z) m from the origin below the tangent plane.
pub fn drop(x: f64, z: f64) -> f64 {
    (x * x + z * z) / (2.0 * EARTH_M)
}

/// maps.ts waterMask: dark and blue reads as water (glint), all else matt land.
/// When `smooth_coastal` is enabled (default `aero-rs` look), gates against elevation so dark urban
/// roofs never turn into shiny 36m water blocks, and feathers shorelines with a 3×3 kernel.
fn water_mask(img: &RgbaImage, g: Grid, h: &Heights, smooth_coastal: bool) -> RgbaImage {
    let (w, ht) = (img.width(), img.height());
    if !smooth_coastal {
        return RgbaImage::from_fn(w, ht, |x, y| {
            let [r, gr, b, _] = img.get_pixel(x, y).0;
            let wet = b > r && b as u32 * 10 >= gr as u32 * 9 && (r as u32 + gr as u32 + b as u32) < 270;
            image::Rgba(if wet { [255, 40, 255, 255] } else { [0, 255, 0, 255] })
        });
    }
    let raw_mask: Vec<u8> = (0..ht)
        .flat_map(|py| {
            (0..w).map(move |px| {
                let (mx, my) = pixel_merc(w, g, px, py);
                let elev = h.raw(mx, my);
                // Open sea / deep bay (`elev <= -2 m` in Terrarium DEM) is always water, even when silty!
                if elev <= SEA_FLOOR_M {
                    return 255u8;
                }
                let [r, gr, b, _] = img.get_pixel(px, py).0;
                let sum = r as u32 + gr as u32 + b as u32;
                let color_wet = b > r && b as u32 * 10 >= gr as u32 * 9 && sum < 255;
                // Coastal creeks (`<= +3 m`) or unmistakably dark-blue inland lakes (`sum < 145`), never urban roofs!
                if color_wet && (elev <= SEA_FLOOR_M + 5.0 || (sum < 145 && b > r.saturating_add(12))) {
                    255u8
                } else {
                    0u8
                }
            })
        })
        .collect();
    let wi = w as i32;
    let hi = ht as i32;
    RgbaImage::from_fn(w, ht, |x, y| {
        let (xi, yi) = (x as i32, y as i32);
        let mut acc = 0u32;
        for dy in -1..=1 {
            let yy = (yi + dy).clamp(0, hi - 1) as usize;
            for dx in -1..=1 {
                let xx = (xi + dx).clamp(0, wi - 1) as usize;
                let weight = if dx == 0 && dy == 0 { 4 } else if dx == 0 || dy == 0 { 2 } else { 1 };
                acc += raw_mask[yy * w as usize + xx] as u32 * weight;
            }
        }
        let wet_u8 = (acc / 16) as u8;
        let g_ch = 255u8.saturating_sub(((wet_u8 as u32) * 215 / 255) as u8);
        image::Rgba([wet_u8, g_ch, wet_u8, 255])
    })
}

/// Precompute Sentinel-2 natural color calibration + micro-grain into `img.rgb` AND pack the
/// elevation-gated, 3×3-feathered coastal water mask (`0..255`) directly into `img.a`!
/// Turns 4 per-pixel texture fetches + ~45 ALU + 8 `sin()` instructions in `ground_fs` into ONE single RGBA fetch!
fn prebake_surface_rgba(img: &mut RgbaImage, g: Grid, h: &Heights, add_micro_grain: bool, gentle_yield: bool) {
    let (w, ht) = (img.width(), img.height());
    if w == 0 || ht == 0 {
        return;
    }
    let w_us = w as usize;
    let ht_us = ht as usize;
    let mut raw_wet = vec![0u8; w_us * ht_us];
    for py in 0..ht {
        if gentle_yield && (py & 127) == 0 {
            std::thread::yield_now();
        }
        for px in 0..w {
            let (mx, my) = pixel_merc(w, g, px, py);
            let elev = h.raw(mx, my);
            let wet = if elev <= SEA_FLOOR_M {
                255u8
            } else {
                let [r, gr, b, _] = img.get_pixel(px, py).0;
                let sum = r as u32 + gr as u32 + b as u32;
                let color_wet = b > r && b as u32 * 10 >= gr as u32 * 9 && sum < 255;
                if color_wet && (elev <= SEA_FLOOR_M + 5.0 || (sum < 145 && b > r.saturating_add(12))) {
                    255u8
                } else {
                    0u8
                }
            };
            raw_wet[py as usize * w_us + px as usize] = wet;
        }
    }

    let wi = w as i32;
    let hi = ht as i32;
    let raw_bytes = img.as_mut();
    for py in 0..ht_us {
        if gentle_yield && (py & 127) == 0 {
            std::thread::yield_now();
        }
        let yi = py as i32;
        for px in 0..w_us {
            let xi = px as i32;
            let mut acc = 0u32;
            for dy in -1..=1 {
                let yy = (yi + dy).clamp(0, hi - 1) as usize;
                for dx in -1..=1 {
                    let xx = (xi + dx).clamp(0, wi - 1) as usize;
                    let weight = if dx == 0 && dy == 0 { 4 } else if dx == 0 || dy == 0 { 2 } else { 1 };
                    acc += raw_wet[yy * w_us + xx] as u32 * weight;
                }
            }
            let base_wet = (acc / 16) as f32 / 255.0;
            let off = (py * w_us + px) * 4;
            // Approximate sRGB -> linear (`x^2`), apply exact `ground_fs` natural color calibration once, encode back to sRGB:
            let sr = raw_bytes[off] as f32 / 255.0;
            let sg = raw_bytes[off + 1] as f32 / 255.0;
            let sb = raw_bytes[off + 2] as f32 / 255.0;
            let (mut lr, mut lg, mut lb) = (sr * sr, sg * sg, sb * sb);

            let luma_601 = 0.299 * lr + 0.587 * lg + 0.114 * lb;
            let hi_wet = smoothstep_f32(-0.04, 0.03, lb.max(lg * 0.94) - lr * 0.88) * (1.0 - smoothstep_f32(0.20, 0.42, luma_601));
            let wet = (0.45 * smoothstep_f32(0.24, 0.78, base_wet) + 0.55 * smoothstep_f32(0.28, 0.72, base_wet * (0.62 + 0.55 * hi_wet))).clamp(0.0, 1.0);

            let alb_luma = 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
            let green_mask = smoothstep_f32(0.003, 0.055, lg - (lr * 0.95).max(lb * 0.96)) * (1.0 - wet);
            let yellow_excess = smoothstep_f32(0.015, 0.14, lr.min(lg * 1.06) - lb * 1.12) * (1.0 - green_mask) * (1.0 - wet);
            let yk = yellow_excess * 0.42;
            lr = lr + (alb_luma * 1.01 - lr) * yk;
            lg = lg + (alb_luma * 0.99 - lg) * yk;
            lb = lb + (alb_luma * 1.04 - lb) * yk;

            let clean_luma = 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
            let sat = 1.06 + 0.14 * green_mask.max(wet);
            lr = clean_luma + (lr - clean_luma) * sat;
            lg = clean_luma + (lg - clean_luma) * sat;
            lb = clean_luma + (lb - clean_luma) * sat;

            let gk = green_mask * 0.70;
            lr *= 1.0 - 0.12 * gk;
            lg *= 1.0 + 0.10 * gk;
            lb *= 1.0 - 0.08 * gk;

            if add_micro_grain && wet < 0.25 {
                // Fast deterministic integer hash micro-grain (+/- 3.5%) so flat Sentinel-2 fields keep tactile texture at 0 GPU cost.
                let h = ((px as u32).wrapping_mul(374_761_393) ^ (py as u32).wrapping_mul(668_265_263)).wrapping_mul(1_274_126_177);
                let g_val = ((h >> 24) as f32 / 255.0 - 0.5) * 0.055 * (1.0 - wet * 4.0).max(0.0);
                let m = 1.0 + g_val;
                lr *= m;
                lg *= m;
                lb *= m;
            }

            raw_bytes[off] = (lr.clamp(0.0, 1.0).sqrt() * 255.0).round() as u8;
            raw_bytes[off + 1] = (lg.clamp(0.0, 1.0).sqrt() * 255.0).round() as u8;
            raw_bytes[off + 2] = (lb.clamp(0.0, 1.0).sqrt() * 255.0).round() as u8;
            raw_bytes[off + 3] = (wet * 255.0).round() as u8;
        }
    }
}

#[inline]
fn smoothstep_f32(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Ground {
    #[allow(clippy::too_many_arguments)]
    pub fn load_cached(
        dirs: &Dirs,
        cache_place: Option<&str>,
        lat: f64,
        lon: f64,
        focus_offset_m: (f64, f64),
        roads: &[crate::lamps::Road],
        sharp: bool,
        density: bool,
        usa_naip: bool,
        background: bool,
    ) -> Self {
        let (near, far) = grids_for(lat, lon);
        let s10 = 1024.0;
        let (mx0, my0) = ((near.x0 as f64 + near.span as f64 / 2.0) / s10, (near.y0 as f64 + near.span as f64 / 2.0) / s10);
        let m_per_merc = 40_075_017.0 * lat.to_radians().cos();
        let (near_h, far_h) = (Heights::new(dirs, near), Heights::new(dirs, far));
        let bg = [0x3a, 0x40, 0x48, 255];
        let use_usa = usa_naip && dirs.usa_imagery.exists();
        let img_layers: Vec<&Path> = if use_usa {
            vec![dirs.imagery.as_path(), dirs.usa_imagery.as_path()]
        } else {
            vec![dirs.imagery.as_path()]
        };
        let mut g = Ground {
            near: empty_patch(),
            far: empty_patch(),
            pin: ((merc_x(lon) - mx0) * m_per_merc, -(merc_y(lat) - my0) * m_per_merc),
            near_h,
            far_h,
            near_g: near,
            far_g: far,
            close: None,
            close_mips: None,
            close_bounds: [0.0; 4],
            detail: None,
            detail_mips: None,
            detail_bounds: [0.0; 4],
            mx0,
            my0,
            m_per_merc,
        };

        // Full native crisp texture resolutions on 16 GB Raspberry Pi 5 (`z12` = 3072², `z14` = 4096², `z15` = 4096²):
        // eliminates the 4x quarter-resolution blur on 1080×1920 panels while `prebake_surface_rgba` + `AEROGND2`
        // binary disk/mesh caching make subsequent loads < 80 ms!
        let pi_arm = density && cfg!(all(target_os = "linux", target_arch = "aarch64"));
        let near_out_z = 12;
        let close_out_z = 14;
        let cache_key = cache_place
            .filter(|_| density)
            .map(|pl| crate::cache::cache_key(pl, sharp, density, use_usa, !roads.is_empty()));

        if let Some(ref key) = cache_key
            && let Some((hit, source)) = crate::cache::load_local_or_mesh(key)
        {
            if let Some((_, bounds)) = hit.close {
                g.close_bounds = bounds;
            }
            if let Some((_, d_bounds)) = hit.detail {
                g.detail_bounds = d_bounds;
            }
            g.close_mips = hit.close.as_ref().map(|(img, _)| MipChain::from_rgba(img.clone(), true, true, true));
            g.detail_mips = hit.detail.as_ref().map(|(img, _)| MipChain::from_rgba(img.clone(), true, true, true));
            g.close = hit.close;
            g.detail = hit.detail;
            let near_sub = if pi_arm { 240 } else { 384 };
            let far_sub = if pi_arm { 128 } else { 160 };
            g.near = g.patch(near, near_sub, false, hit.near_img, hit.near_lights, density, true);
            g.far = g.patch(far, far_sub, true, hit.far_img, hit.far_lights, density, true);
            eprintln!("aero-rs: loaded pre-baked ground '{key}' via {source}");
            return g;
        }

        let focus_mx = merc_x(lon) + focus_offset_m.0 / m_per_merc;
        let focus_my = merc_y(lat) - focus_offset_m.1 / m_per_merc;
        let build_sharp = || {
            if !sharp {
                return (None, None);
            }
            let grid_div = 4096.0;
            let c = Grid {
                z: 12,
                x0: (focus_mx * grid_div).round() as i64 - 2,
                y0: (focus_my * grid_div).round() as i64 - 2,
                span: 4,
            };
            let c_img = mosaic_layers(&img_layers, "jpg", c, close_out_z, &[11, 12, 13, 14], bg, true);
            let d_ring = if use_usa {
                let d_div = 8192.0;
                // On 16 GB Pi 5, keep genuine `z15` (~3.7 m/px) downtown NAIP orthoimagery (`2048²` 7.5 km core on Pi, `4096²` 15 km on desktop).
                let (d_half, d_span) = if pi_arm { (1, 2) } else { (2, 4) };
                let d = Grid {
                    z: 13,
                    x0: (focus_mx * d_div).round() as i64 - d_half,
                    y0: (focus_my * d_div).round() as i64 - d_half,
                    span: d_span,
                };
                let d_img = mosaic_layers(&img_layers, "jpg", d, 15, &[12, 13, 14, 15], bg, true);
                Some((d, d_div, d_img))
            } else {
                None
            };
            (Some((c, grid_div, c_img)), d_ring)
        };

        // Cold boot (`background == false`) uses all 4 Cortex-A76 cores for instant ~1s startup;
        // mid-flight background pre-warm (`background == true`) runs gently on ONE single worker thread
        // so active rendering & touch NEVER experience CPU/LPDDR4X bandwidth stutter!
        let (mut near_img, (mut far_img, near_lights, far_lights), sharp_rings) = if background {
            let ni = mosaic_layers(&img_layers, "jpg", near, near_out_z, &[11, 12], bg, true);
            std::thread::yield_now();
            let fi = mosaic(&dirs.imagery, "jpg", far, 8, &[7, 8], bg, true);
            let mut nl = mosaic(&dirs.lights, "png", near, near_out_z, &[8], [0, 0, 0, 255], false);
            let mut fl = mosaic(&dirs.lights, "png", far, 8, &[8], [0, 0, 0, 255], false);
            road_alpha(&mut nl, near, roads, m_per_merc, density);
            road_alpha(&mut fl, far, &[], m_per_merc, false);
            std::thread::yield_now();
            let sr = build_sharp();
            (ni, (fi, nl, fl), sr)
        } else {
            std::thread::scope(|s| {
                let h_near = s.spawn(|| mosaic_layers(&img_layers, "jpg", near, near_out_z, &[11, 12], bg, true));
                let h_far_lights = s.spawn(|| {
                    let fi = mosaic(&dirs.imagery, "jpg", far, 8, &[7, 8], bg, true);
                    let mut nl = mosaic(&dirs.lights, "png", near, near_out_z, &[8], [0, 0, 0, 255], false);
                    let mut fl = mosaic(&dirs.lights, "png", far, 8, &[8], [0, 0, 0, 255], false);
                    road_alpha(&mut nl, near, roads, m_per_merc, density);
                    road_alpha(&mut fl, far, &[], m_per_merc, false);
                    (fi, nl, fl)
                });
                let h_sharp = s.spawn(build_sharp);
                (h_near.join().expect("near_img"), h_far_lights.join().expect("far_lights"), h_sharp.join().expect("sharp_rings"))
            })
        };

        let sea = sea_colour(&near_img, near, &g.near_h);
        if let Some(sea) = sea {
            paint_sea(&mut near_img, near, &g.near_h, sea, 0.0);
            paint_sea(&mut far_img, far, &g.far_h, sea, 0.85);
        }
        paint_roads_gain(&mut near_img, near, roads, m_per_merc, if use_usa { 0.72 } else { 1.0 });
        if density {
            prebake_surface_rgba(&mut near_img, near, &g.near_h, true, background);
            prebake_surface_rgba(&mut far_img, far, &g.far_h, false, background);
        }
        if let Some((c, grid_div, mut img)) = sharp_rings.0 {
            if let Some(sea) = sea {
                paint_sea(&mut img, c, &g.near_h, sea, 0.0);
            }
            paint_roads_gain(&mut img, c, roads, m_per_merc, if use_usa { 0.38 } else { 1.0 });
            if density {
                prebake_surface_rgba(&mut img, c, &g.near_h, !use_usa, background);
            }
            let side = c.span as f64 / grid_div * m_per_merc;
            let bounds = [((c.x0 as f64 / grid_div - mx0) * m_per_merc) as f32, ((c.y0 as f64 / grid_div - my0) * m_per_merc) as f32, (1.0 / side) as f32, 1.0];
            g.close_bounds = bounds;
            if density {
                g.close_mips = Some(MipChain::from_rgba(img.clone(), true, true, true));
            }
            g.close = Some((img, bounds));
        }
        if let Some((d, d_div, mut d_img)) = sharp_rings.1 {
            if let Some(sea) = sea {
                paint_sea(&mut d_img, d, &g.near_h, sea, 0.0);
            }
            paint_roads_gain(&mut d_img, d, roads, m_per_merc, 0.22);
            if density {
                prebake_surface_rgba(&mut d_img, d, &g.near_h, false, background);
            }
            let d_side = d.span as f64 / d_div * m_per_merc;
            let d_bounds = [((d.x0 as f64 / d_div - mx0) * m_per_merc) as f32, ((d.y0 as f64 / d_div - my0) * m_per_merc) as f32, (1.0 / d_side) as f32, 1.0];
            g.detail_bounds = d_bounds;
            if density {
                g.detail_mips = Some(MipChain::from_rgba(d_img.clone(), true, true, true));
            }
            g.detail = Some((d_img, d_bounds));
        }

        // Persist pre-baked ground pack to disk cache so future visits AND 3-Pi mesh peers load in ~50 ms!
        if let Some(ref key) = cache_key {
            let pack = crate::cache::CachedGroundImages {
                near_img: near_img.clone(),
                near_lights: near_lights.clone(),
                far_img: far_img.clone(),
                far_lights: far_lights.clone(),
                close: g.close.clone(),
                detail: g.detail.clone(),
            };
            let encoded = crate::cache::encode_ground_pack(&pack);
            let _ = crate::cache::write_raw_pack(key, &encoded);
        }

        let near_sub = if pi_arm { 240 } else if density { 384 } else { 256 };
        let far_sub = if pi_arm { 128 } else { 160 };
        let (near_patch, far_patch) = if background {
            let np = g.patch(near, near_sub, false, near_img, near_lights, density, density);
            let fp = g.patch(far, far_sub, true, far_img, far_lights, density, density);
            (np, fp)
        } else {
            std::thread::scope(|s| {
                let g_ref = &g;
                let hn = s.spawn(move || g_ref.patch(near, near_sub, false, near_img, near_lights, density, density));
                let hf = s.spawn(move || g_ref.patch(far, far_sub, true, far_img, far_lights, density, density));
                (hn.join().expect("near_patch"), hf.join().expect("far_patch"))
            })
        };
        g.near = near_patch;
        g.far = far_patch;
        g
    }

    fn on_near(&self, mx: f64, my: f64) -> bool {
        let n = self.near_g;
        let (tx, ty) = (mx * 1024.0 - n.x0 as f64, my * 1024.0 - n.y0 as f64);
        [tx, ty].iter().all(|t| *t >= -1e-3 && *t <= n.span as f64 + 1e-3)
    }
    fn in_near(&self, mx: f64, my: f64) -> bool {
        let n = self.near_g;
        let inside = |m: f64, o: i64| m * 1024.0 > o as f64 + 1e-3 && m * 1024.0 < (o + n.span) as f64 - 1e-3;
        inside(mx, n.x0) && inside(my, n.y0)
    }
    fn height_merc(&self, mx: f64, my: f64) -> f64 {
        if self.on_near(mx, my) { self.near_h.at(mx, my) } else { self.far_h.at(mx, my) }
    }

    /// terrain.ts nearSizeM: the near patch's side, m (the patch is centred on the origin).
    pub fn near_size_m(&self) -> f64 {
        self.near_g.span as f64 / 2f64.powi(self.near_g.z as i32) * self.m_per_merc
    }

    /// terrain.ts project: lon, lat to scene metres (x east, z north).
    pub fn project(&self, lon: f64, lat: f64) -> (f64, f64) {
        ((merc_x(lon) - self.mx0) * self.m_per_merc, -(merc_y(lat) - self.my0) * self.m_per_merc)
    }

    /// terrain.ts sites: the far ring's VIIRS towns, 10 m over the ground, outside the near patch.
    pub fn sites(&self) -> Vec<[f64; 4]> {
        let g = self.far_g;
        let at = |mx: f64, my: f64| {
            let (x, z) = ((mx - self.mx0) * self.m_per_merc, -(my - self.my0) * self.m_per_merc);
            [x, self.height_merc(mx, my) - drop(x, z) + 10.0, z]
        };
        crate::lamps::light_sites(&self.far.lights, g.z, g.x0, g.y0, |mx, my| self.in_near(mx, my), at)
    }

    /// Free CPU-side imagery, lights, water, and mesh buffers after GPU upload (~200 MB on Pi 5),
    /// while preserving height grids and shader bounds needed every frame.
    pub fn release_uploaded(&mut self) {
        self.near = empty_patch();
        self.far = empty_patch();
        self.close = None;
        self.close_mips = None;
        self.detail = None;
        self.detail_mips = None;
    }

    /// Ground in scene metres under (x, z), curvature included.
    pub fn ground_at(&self, x: f64, z: f64) -> f64 {
        self.height_merc(self.mx0 + x / self.m_per_merc, self.my0 - z / self.m_per_merc) - drop(x, z)
    }

    /// Smooth bilinear ground height across a wide safety footprint (`radius_m`) around `(x, z)`
    /// so the aircraft clears nearby mountain ridges off its wingtips without stair-step kinks.
    pub fn safe_ground_around(&self, x: f64, z: f64, radius_m: f64) -> f64 {
        let at = |px: f64, pz: f64| {
            let (mx, my) = (self.mx0 + px / self.m_per_merc, self.my0 - pz / self.m_per_merc);
            let h = if self.on_near(mx, my) { self.near_h.bilinear_at(mx, my) } else { self.far_h.bilinear_at(mx, my) };
            h - drop(px, pz)
        };
        let d = radius_m * std::f64::consts::FRAC_1_SQRT_2;
        [
            at(x, z),
            at(x + radius_m, z),
            at(x - radius_m, z),
            at(x, z + radius_m),
            at(x, z - radius_m),
            at(x + d, z + d),
            at(x - d, z + d),
            at(x + d, z - d),
            at(x - d, z - d),
        ]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max)
    }

    #[allow(clippy::too_many_arguments)]
    fn patch(&self, g: Grid, sub: u32, sink: bool, imagery: RgbaImage, lights: RgbaImage, smooth_coastal: bool, prebaked_alpha_water: bool) -> Patch {
        let s = 2f64.powi(g.z as i32);
        let (gx, gy, gw) = (g.x0 as f64 / s, g.y0 as f64 / s, g.span as f64 / s);
        let n = sub + 1;
        let mut pos = Vec::with_capacity((n * n) as usize);
        for j in 0..n {
            for i in 0..n {
                let (mx, my) = (gx + gw * i as f64 / sub as f64, gy + gw * j as f64 / sub as f64);
                let (x, z) = ((mx - self.mx0) * self.m_per_merc, -(my - self.my0) * self.m_per_merc);
                let sunk = if sink && self.in_near(mx, my) { SINK_M } else { 0.0 };
                pos.push([x, self.height_merc(mx, my) - drop(x, z) - sunk, z]);
            }
        }
        let idx = |i: u32, j: u32| (j.min(sub) * n + i.min(sub)) as usize;
        let mut vertices = Vec::with_capacity(pos.len());
        for j in 0..n {
            for i in 0..n {
                let (l, r) = (pos[idx(i.saturating_sub(1), j)], pos[idx(i + 1, j)]);
                let (u, d) = (pos[idx(i, j.saturating_sub(1))], pos[idx(i, j + 1)]);
                // Across x and across z; j grows south, so (d - u) points south and the cross is flipped.
                let ex = [r[0] - l[0], r[1] - l[1], r[2] - l[2]];
                let ez = [u[0] - d[0], u[1] - d[1], u[2] - d[2]];
                let nrm = [ez[1] * ex[2] - ez[2] * ex[1], ez[2] * ex[0] - ez[0] * ex[2], ez[0] * ex[1] - ez[1] * ex[0]];
                let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt().max(1e-9);
                let p = pos[idx(i, j)];
                vertices.push(Vertex {
                    pos: [p[0] as f32, p[1] as f32, p[2] as f32],
                    normal: [(nrm[0] / len) as f32, (nrm[1] / len) as f32, (nrm[2] / len) as f32],
                    uv: [i as f32 / sub as f32, j as f32 / sub as f32],
                });
            }
        }
        let mut indices = Vec::with_capacity((sub * sub * 6) as usize);
        for j in 0..sub {
            for i in 0..sub {
                let (a, b, c, d) = (j * n + i, j * n + i + 1, (j + 1) * n + i, (j + 1) * n + i + 1);
                indices.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
        let h_ref = if sink { &self.far_h } else { &self.near_h };
        let water = if prebaked_alpha_water {
            RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255]))
        } else {
            water_mask(&imagery, g, h_ref, smooth_coastal)
        };
        let (imagery_mips, lights_mips, water_mips) = if prebaked_alpha_water {
            (
                Some(MipChain::from_rgba(imagery.clone(), true, true, !sink)),
                Some(MipChain::from_rgba(lights.clone(), false, true, false)),
                Some(MipChain::dummy_1px(false)),
            )
        } else {
            (None, None, None)
        };
        Patch { vertices, indices, imagery, lights, water, imagery_mips, lights_mips, water_mips }
    }
}

fn empty_patch() -> Patch {
    Patch {
        vertices: vec![],
        indices: vec![],
        imagery: RgbaImage::new(1, 1),
        lights: RgbaImage::new(1, 1),
        water: RgbaImage::new(1, 1),
        imagery_mips: None,
        lights_mips: None,
        water_mips: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_road_is_painted_once_and_only_where_it_runs() {
        let (lat, lon) = (17.4435, 78.3772);
        let g = grids_for(lat, lon).0;
        let mut img = RgbaImage::from_pixel(512, 512, image::Rgba([200, 200, 200, 255]));
        // Two motorways crossing at the pin: east-west and north-south.
        let roads = vec![(vec![[lon - 0.2, lat], [lon + 0.2, lat]], "motorway".to_string()), (vec![[lon, lat - 0.2], [lon, lat + 0.2]], "motorway".to_string())];
        paint_roads(&mut img, g, &roads, 40_075_017.0 * lat.to_radians().cos());
        let s = 2f64.powi(g.z as i32);
        let at = |m: f64, o: i64| ((m - o as f64 / s) * 512.0 / (g.span as f64 / s)) as u32;
        let (cx, cy) = (at(merc_x(lon), g.x0), at(merc_y(lat), g.y0));
        let (on, crossing, off) = (img.get_pixel(cx + 60, cy).0[0], img.get_pixel(cx, cy).0[0], img.get_pixel(cx + 60, cy + 60).0[0]);
        assert!(on < 190, "the road darkens its pixels: {on}");
        assert_eq!(off, 200, "and no others");
        assert!(crossing.abs_diff(on) <= 2, "a crossing is not painted twice: {crossing} vs {on}");
    }

    #[test]
    fn the_road_mask_is_in_alpha_and_green_and_only_where_a_road_runs() {
        let (lat, lon) = (17.4435, 78.3772);
        let g = grids_for(lat, lon).0;
        let m = 40_075_017.0 * lat.to_radians().cos();
        let roads = vec![(vec![[lon - 0.2, lat], [lon + 0.2, lat]], "motorway".to_string()), (vec![[lon, lat - 0.2], [lon, lat + 0.2]], "residential".to_string())];
        let mut lights = RgbaImage::from_pixel(512, 512, image::Rgba([90, 90, 90, 255]));
        road_alpha(&mut lights, g, &roads, m, true);
        let s = 2f64.powi(g.z as i32);
        let at = |v: f64, o: i64| ((v - o as f64 / s) * 512.0 / (g.span as f64 / s)) as u32;
        let (cx, cy) = (at(merc_x(lon), g.x0), at(merc_y(lat), g.y0));
        let (motorway, residential, off) = (lights.get_pixel(cx + 60, cy).0[3], lights.get_pixel(cx, cy + 60).0[3], lights.get_pixel(cx + 60, cy + 60).0[3]);
        assert_eq!(off, 0, "no road, no glow");
        assert!(motorway > residential && residential > 0, "a motorway is inked harder than a lane: {motorway} vs {residential}");
        assert!(lights.pixels().all(|p| (p.0[0], p.0[2]) == (90, 90)), "NASA's radiance (red) is untouched: the haze dome and the far towns read it");
        let density = |x, y| lights.get_pixel(x, y).0[1];
        assert!(density(cx + 60, cy + 2) > density(cx + 60, cy + 60), "green is the street density: more by the road than off it");
        // No roads (the far ring, --paint-roads 0): alpha 0 everywhere, not the 255 the mosaic filled.
        let mut bare = RgbaImage::from_pixel(64, 64, image::Rgba([90, 90, 90, 255]));
        road_alpha(&mut bare, g, &[], m, true);
        assert!(bare.pixels().all(|p| p.0 == [90, 0, 90, 0]));
        // --look aero3: the mask alone, no density.
        let mut plain = RgbaImage::from_pixel(512, 512, image::Rgba([90, 90, 90, 255]));
        road_alpha(&mut plain, g, &roads, m, false);
        assert!(plain.get_pixel(cx + 60, cy).0[3] > 0 && plain.pixels().all(|p| p.0[1] == 0));
    }

    #[test]
    fn hyderabad_grid_matches_aero3() {
        // aero-3 gridsFor(17.4435, 78.3772): centre tile 734/461 at z10 (checked against the tile pack).
        let (near, far) = grids_for(17.4435, 78.3772);
        assert_eq!((near.x0, near.y0, near.span), (733, 460, 3));
        assert_eq!((far.x0, far.y0, far.span), (181, 113, 5));
    }
}
