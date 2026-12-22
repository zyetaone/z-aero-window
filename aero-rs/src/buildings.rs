//! aero-3's buildings (world/city/buildings.ts), ported line for line: the place's OSM footprints
//! extruded into one mesh (one draw), the same vertex layout (position, normal, two UV sets,
//! colour), the same three textures (lit rooms, facade relief, street occlusion), and the same
//! seeded lit windows and roof lights the lamps layer draws. Uncapped, as the bench runs aero-3.

use crate::flight::Rng;
use image::RgbaImage;

const CELLS: u32 = 16; // windows per texture side
const CELL_PX: u32 = 16;
const N: u32 = CELLS * CELL_PX;
const FACADE_M: f64 = CELLS as f64 * 3.0; // one texture repeat: 16 windows of 3 m
const AO_M: f64 = 40.0;
const ROOF: f32 = 0.88;
const WINDOW_M2: f64 = 320.0;
const ROOF_M2: f64 = 3_000.0;
const ROOF_LIT: f64 = 0.45;
const WINDOW_MIN_M: f64 = 12.0;
const HOUSE_LIT: f64 = 0.6;
const ROOF_POOL: f64 = 0.2;
const POOL_WALL: u32 = 15;
const POOL_ROOF: u32 = 14;

fn cell_u(col: u32, t: f64) -> f32 {
    ((col * CELL_PX) as f64 + 1.0 + t * (CELL_PX - 2) as f64) as f32 / N as f32
}
fn cell_v(t: f64) -> f32 {
    1.0 - ((CELL_PX - 1) as f64 - t * (CELL_PX - 2) as f64) as f32 / N as f32
}

/// Babylon's attributes for this mesh: positions, normals, uvs, uvs2 (the occlusion ramp), colors.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub uv2: [f32; 2],
    pub color: [f32; 4],
}

pub struct Buildings {
    pub count: usize,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Lit windows and roof lights, scene m: the lamps layer's points (city/lights.ts).
    pub windows: Vec<[f64; 3]>,
    pub roof_lights: Vec<[f64; 3]>,
}

/// A footprint: its outer ring as GeoJSON closes it (lon, lat; last point = first) and its height.
pub type Footprint = (Vec<[f64; 2]>, f64);

/// The place's pack (`{BUILDINGS_DIR}/{place}.geojson`), or None when it has none, as fetchPack.
pub fn read(path: &std::path::Path) -> Option<Vec<Footprint>> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(
        v["features"]
            .as_array()?
            .iter()
            .filter_map(|f| {
                let ring = f["geometry"]["coordinates"][0].as_array()?.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?])).collect();
                Some((ring, f["properties"]["height"].as_f64()?))
            })
            .collect(),
    )
}

/// createBuildings(features, project, groundAt, scene, null) — exact aero-3 port for benchmark parity.
pub fn build(features: &[Footprint], project: impl Fn(f64, f64) -> (f64, f64), ground_at: impl Fn(f64, f64) -> f64) -> Buildings {
    build_inner(features, project, ground_at, false)
}

/// Architectural detailed 3D skyline builder (`!aero3_look`):
/// - Encodes normalized building height `(h / 250.0).clamp(0.0, 1.0)` in `uv2.x` (`ao_ramp` is 1×64 vertical)
///   so `building_fs` renders curtain-wall skyscraper glass, floor spandrels, Fresnel sky reflections, and
///   illuminated skyline crowns on tall towers (`>= 36 m`) while keeping masonry/stone on mid/low-rises.
/// - Adds a sleek recessed rooftop architectural penthouse / setback crown + summit aviation beacons on
///   major skyscrapers (`h >= 68 m`) so US downtown towers have realistic multi-tier silhouettes!
pub fn build_detailed(features: &[Footprint], project: impl Fn(f64, f64) -> (f64, f64), ground_at: impl Fn(f64, f64) -> f64) -> Buildings {
    // On Raspberry Pi 5 (`linux` + `aarch64`) in scenic mode, prioritize the 10,500 most prominent
    // buildings (100% of skyscrapers, mid-rises, and orbit-core blocks) so V3D's tile binner isn't
    // flooded with 38,000 sub-pixel 3 m distant suburban sheds (`--look aero3` uses `build()` uncapped).
    const PI_MAX_DETAILED: usize = 10_500;
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) && features.len() > PI_MAX_DETAILED {
        let mut ranked: Vec<(usize, f64)> = features
            .iter()
            .enumerate()
            .map(|(idx, (coords, h))| {
                let (px, pz) = coords.first().map_or((0.0, 0.0), |c| project(c[0], c[1]));
                let dist = px.hypot(pz);
                // Keep every tall/mid-rise building anywhere + dense low-rise fabric near the flight track.
                let score = *h * 22.0 - dist * 0.012;
                (idx, score)
            })
            .collect();
        ranked.select_nth_unstable_by(PI_MAX_DETAILED, |a, b| b.1.total_cmp(&a.1));
        ranked.truncate(PI_MAX_DETAILED);
        // Preserve original GeoJSON order so seeded RNG shading/windows remain stable.
        ranked.sort_unstable_by_key(|&(idx, _)| idx);
        let trimmed: Vec<Footprint> = ranked.into_iter().map(|(idx, _)| features[idx].clone()).collect();
        return build_inner(&trimmed, project, ground_at, true);
    }
    build_inner(features, project, ground_at, true)
}

fn build_inner(features: &[Footprint], project: impl Fn(f64, f64) -> (f64, f64), ground_at: impl Fn(f64, f64) -> f64, detailed: bool) -> Buildings {
    let mut rng = Rng::new(0xae3 as f64);
    let (mut vertices, mut indices, mut windows, mut roof_lights) = (vec![], vec![], vec![], vec![]);
    for (coords, height) in features {
        let h = *height;
        // GeoJSON closes the ring by repeating the first point; drop it.
        let mut ring: Vec<(f64, f64)> = coords[..coords.len().saturating_sub(1)].iter().map(|p| project(p[0], p[1])).collect();
        if ring.len() < 3 {
            continue;
        }
        // In detailed (`!aero3_look`) mode, normalize ring winding to `signed_area2 > 0` so every wall
        // and roof triangle winds consistently outward (`FrontFace::Ccw`), enabling hardware backface culling!
        // (`build()` keeps exact OSM vertex order for bit-identical aero-3 unit test parity.)
        let raw_area2: f64 = (0..ring.len()).map(|i| ring[i].0 * ring[(i + 1) % ring.len()].1 - ring[(i + 1) % ring.len()].0 * ring[i].1).sum();
        if detailed && raw_area2 < 0.0 {
            ring.reverse();
        }
        let signed_area2 = if detailed { raw_area2.abs() } else { raw_area2 };
        let base = ground_at(ring[0].0, ring[0].1);
        let top = base + h;
        let v_top = (h / FACADE_M) as f32;
        let shade = (0.9 + rng.next() * 0.12) as f32;
        let (wall, roof) = ([shade, shade, shade, 1.0], [shade * ROOF, shade * ROOF, shade * ROOF, 1.0]);
        let u0 = (rng.next() * CELLS as f64).floor() / CELLS as f64;
        let v0 = ((rng.next() * CELLS as f64).floor() / CELLS as f64) as f32;
        // Shoelace sign: walls face outward whichever way OSM wound the ring.
        let out = if signed_area2 > 0.0 { 1.0 } else { -1.0 };
        let poly_area_m2 = signed_area2.abs() * 0.5;
        let small = h < WINDOW_MIN_M;
        let house_lit = small && rng.next() < HOUSE_LIT;
        let roof_pool = small && rng.next() < ROOF_POOL;
        let h_tag = if detailed { (h / 250.0).clamp(0.005, 1.0) as f32 } else { 0.5 };

        let mut along = u0;
        for (i, &(x0, z0)) in ring.iter().enumerate() {
            let (x1, z1) = ring[(i + 1) % ring.len()];
            let len = Some((x1 - x0).hypot(z1 - z0)).filter(|l| *l != 0.0).unwrap_or(1e-6);
            let (nx, nz) = (out * (z1 - z0) / len, -out * (x1 - x0) / len);
            let u1 = along + len / FACADE_M;
            let v = vertices.len() as u32;
            let uvs = if house_lit && i == 0 {
                [[cell_u(POOL_WALL, 0.0), cell_v(0.0)], [cell_u(POOL_WALL, 1.0), cell_v(0.0)], [cell_u(POOL_WALL, 1.0), cell_v(1.0)], [cell_u(POOL_WALL, 0.0), cell_v(1.0)]]
            } else {
                let (a, b) = (along as f32, u1 as f32);
                [[a, v0], [b, v0], [b, v0 + v_top], [a, v0 + v_top]]
            };
            let ao_top = (h / AO_M).min(1.0) as f32;
            let corners = [[x0, base, z0], [x1, base, z1], [x1, top, z1], [x0, top, z0]];
            for k in 0..4 {
                vertices.push(Vertex {
                    pos: corners[k].map(|c| c as f32),
                    normal: [nx as f32, 0.0, nz as f32],
                    uv: uvs[k],
                    uv2: [h_tag, if k < 2 { 0.0 } else { ao_top }],
                    color: wall,
                });
            }
            indices.extend_from_slice(&[v, v + 1, v + 2, v, v + 2, v + 3]);
            // A few lit rooms on this wall: a point a metre proud of it, on a whole floor.
            if h >= WINDOW_MIN_M {
                let mut w = (len * h / WINDOW_M2 + rng.next()).floor() as i64;
                while w > 0 {
                    let t = rng.next();
                    let floor = (rng.next() * (h / 3.0 - 1.0)).floor() + 1.0;
                    windows.push([x0 + (x1 - x0) * t + nx, base + floor * 3.0 + 1.5, z0 + (z1 - z0) * t + nz]);
                    w -= 1;
                }
            } else if i == 0 && house_lit {
                windows.push([x0 + (x1 - x0) * 0.5 + nx, base + 2.5, z0 + (z1 - z0) * 0.5 + nz]);
            }
            along = u1;
        }

        let v = vertices.len() as u32;
        let (min_x, min_z) = (ring.iter().map(|p| p.0).fold(f64::INFINITY, f64::min), ring.iter().map(|p| p.1).fold(f64::INFINITY, f64::min));
        let span = |m: f64, lo: f64| Some(m - lo).filter(|s| *s != 0.0).unwrap_or(1.0);
        let span_x = span(ring.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max), min_x);
        let span_z = span(ring.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max), min_z);
        for &(x, z) in &ring {
            vertices.push(Vertex {
                pos: [x as f32, top as f32, z as f32],
                normal: [0.0, 1.0, 0.0],
                uv: if roof_pool { [cell_u(POOL_ROOF, (x - min_x) / span_x), cell_v((z - min_z) / span_z)] } else { [1.0 / N as f32; 2] },
                uv2: [h_tag, 1.0],
                color: roof,
            });
        }
        let flat: Vec<f64> = ring.iter().flat_map(|p| [p.0, p.1]).collect();
        let mut tris = earcutr::earcut(&flat, &[], 2).unwrap_or_default();
        if detailed {
            // Ensure every earcut roof triangle winds CCW when viewed from +Y (`(b - a) × (c - a)` along +Y in LH space -> `(bx-ax)*(cz-az) - (bz-az)*(cx-ax) < 0`? Wait:
            // In LH (+X right, +Y up, +Z forward), for CCW screen triangles viewed from eye=(0,+H,0) looking -Y with up=+Z:
            // screen_x = +X, screen_y = +Z, so 2D screen cross product `(bx-ax)*(cz-az) - (bz-az)*(cx-ax) > 0` is CCW!
            for tri in tris.chunks_exact_mut(3) {
                let (a, b, c) = (ring[tri[0]], ring[tri[1]], ring[tri[2]]);
                if (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) < 0.0 {
                    tri.swap(1, 2);
                }
            }
        }
        indices.extend(tris.iter().map(|&i| v + i as u32));

        // Sleek architectural setback crown / mechanical penthouse + summit beacons on major skyscrapers
        // (`detailed == true`, `h >= 68 m`, compact polygon `3..=16` pts, footprint `>= 420 m²`).
        // Does not draw from `rng`, keeping the main RNG stream 100% deterministic!
        if detailed && h >= 68.0 && (3..=16).contains(&ring.len()) && poly_area_m2 >= 420.0 && !tris.is_empty() {
            let cx = ring.iter().map(|p| p.0).sum::<f64>() / ring.len() as f64;
            let cz = ring.iter().map(|p| p.1).sum::<f64>() / ring.len() as f64;
            let inset = if h >= 150.0 { 0.56 } else { 0.62 };
            let crown_h = (h * 0.065).clamp(5.2, 13.5);
            let crown_top = top + crown_h;
            let crown_ring: Vec<(f64, f64)> = ring.iter().map(|&(rx, rz)| (cx + (rx - cx) * inset, cz + (rz - cz) * inset)).collect();
            let crown_v_top = (crown_h / FACADE_M) as f32;
            let crown_wall = [shade * 0.94, shade * 0.95, (shade * 0.98).min(1.0), 1.0];
            let crown_roof = [shade * 0.80, shade * 0.81, shade * 0.84, 1.0];
            let crown_tag = ((h + crown_h) / 250.0).clamp(0.005, 1.0) as f32;
            let mut c_along = u0;
            for (ci, &(x0, z0)) in crown_ring.iter().enumerate() {
                let (x1, z1) = crown_ring[(ci + 1) % crown_ring.len()];
                let len = Some((x1 - x0).hypot(z1 - z0)).filter(|l| *l != 0.0).unwrap_or(1e-6);
                let (nx, nz) = (out * (z1 - z0) / len, -out * (x1 - x0) / len);
                let u1 = c_along + len / FACADE_M;
                let cv = vertices.len() as u32;
                let (a, b) = (c_along as f32, u1 as f32);
                let uvs = [[a, v0], [b, v0], [b, v0 + crown_v_top], [a, v0 + crown_v_top]];
                let corners = [[x0, top, z0], [x1, top, z1], [x1, crown_top, z1], [x0, crown_top, z0]];
                for k in 0..4 {
                    vertices.push(Vertex {
                        pos: corners[k].map(|c| c as f32),
                        normal: [nx as f32, 0.0, nz as f32],
                        uv: uvs[k],
                        uv2: [crown_tag, if k < 2 { 0.82 } else { 1.0 }],
                        color: crown_wall,
                    });
                }
                indices.extend_from_slice(&[cv, cv + 1, cv + 2, cv, cv + 2, cv + 3]);
                c_along = u1;
            }
            let cr_v = vertices.len() as u32;
            for &(x, z) in &crown_ring {
                vertices.push(Vertex {
                    pos: [x as f32, crown_top as f32, z as f32],
                    normal: [0.0, 1.0, 0.0],
                    uv: [1.0 / N as f32; 2],
                    uv2: [crown_tag, 1.0],
                    color: crown_roof,
                });
            }
            indices.extend(tris.iter().map(|&i| cr_v + i as u32));
            // Summit FAA beacon lights on opposite crown corners:
            roof_lights.push([crown_ring[0].0, crown_top + 1.4, crown_ring[0].1]);
            let opp = crown_ring[crown_ring.len() / 2];
            roof_lights.push([opp.0, crown_top + 1.4, opp.1]);
        }
        // Roof lights scattered over the roof's triangles by area; -1: this roof stays dark.
        let mut lit: i64 = if rng.next() < ROOF_LIT { 0 } else { -1 };
        let mut k = 0;
        while k < tris.len() && lit >= 0 {
            let (a, b, c) = (ring[tris[k]], ring[tris[k + 1]], ring[tris[k + 2]]);
            let area = ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs() / 2.0;
            let mut n = (area / ROOF_M2 + rng.next()).floor() as i64;
            if n == 0 {
                n = if k == 0 && lit == 0 { 1 } else { 0 };
            }
            while n > 0 {
                let (mut s, mut t) = (rng.next(), rng.next());
                if s + t > 1.0 {
                    (s, t) = (1.0 - s, 1.0 - t);
                }
                roof_lights.push([a.0 + (b.0 - a.0) * s + (c.0 - a.0) * t, top + 1.0, a.1 + (b.1 - a.1) * s + (c.1 - a.1) * t]);
                n -= 1;
                lit += 1;
            }
            k += 3;
        }
    }
    Buildings { count: features.len(), vertices, indices, windows, roof_lights }
}

/// litRooms: rooms lit in short runs along each floor, warm mostly, a few cool; two cells of the
/// top row hold the lamp pools (a door lamp up a wall, a lit terrace). Canvas row 0 is the top.
/// The chance a run of lit rooms starts at a cell: aero-3's 0.12, and the brighter city's.
pub const ROOMS_AERO3: f64 = 0.12;
pub const ROOMS_CITY: f64 = 0.3;

pub fn lit_rooms(start: f64) -> RgbaImage {
    let mut rng = Rng::new(0xf4c4de as f64);
    let mut img = RgbaImage::from_pixel(N, N, image::Rgba([0, 0, 0, 255]));
    let lamps = [[0xff, 0xb3, 0x5c], [0xff, 0xd9, 0xa0], [0xff, 0xf1, 0xd6], [0xff, 0xf1, 0xd6], [0xcf, 0xe0, 0xff]];
    let fill = |img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]| {
        for py in y..y + h {
            for px in x..x + w {
                img.put_pixel(px, py, image::Rgba([c[0], c[1], c[2], 255]));
            }
        }
    };
    for row in 0..CELLS {
        let mut run: i32 = 0;
        for col in 0..CELLS {
            if run <= 0 && rng.next() < start {
                run = 1 + (rng.next() * 5.0).floor() as i32;
            }
            let on = run > 0;
            run -= 1;
            if on {
                let c = lamps[(rng.next() * lamps.len() as f64).floor() as usize];
                fill(&mut img, col * CELL_PX + 2, row * CELL_PX + 4, CELL_PX - 4, 8, c);
            }
        }
    }
    // ponytail: a linear radial falloff for canvas's radialGradient; the pools are a few texels.
    let pool = |img: &mut RgbaImage, col: u32, cx: f64, cy: f64, r: f64, c: [u8; 3]| {
        for py in 0..CELL_PX {
            for px in 0..CELL_PX {
                let k = (1.0 - ((px as f64 + 0.5 - cx).hypot(py as f64 + 0.5 - cy) / r)).max(0.0);
                img.put_pixel(col * CELL_PX + px, py, image::Rgba([(c[0] as f64 * k) as u8, (c[1] as f64 * k) as u8, (c[2] as f64 * k) as u8, 255]));
            }
        }
    };
    pool(&mut img, POOL_WALL, CELL_PX as f64 / 2.0, CELL_PX as f64, CELL_PX as f64 * 0.95, [0xff, 0xcf, 0x8a]);
    pool(&mut img, POOL_ROOF, CELL_PX as f64 / 2.0, CELL_PX as f64 / 2.0, CELL_PX as f64 * 0.45, [0xff, 0xe2, 0xb0]);
    img
}

/// facadeRelief: every cell's window sunk into the wall, as a tangent-space normal map.
pub fn facade_relief() -> RgbaImage {
    let m = |a: i64, n: i64| a.rem_euclid(n);
    let (n0, cp) = (N as i64, CELL_PX as i64);
    let in_pool = |x: i64, y: i64| m(x, n0) >= (POOL_ROOF * CELL_PX) as i64 && [0, CELLS as i64 - 1].contains(&(m(y, n0) / cp));
    let in_window = |x: i64, y: i64| {
        let (cx, cy) = (m(x, cp), m(y, cp));
        !in_pool(x, y) && cx >= 2 && cx < cp - 2 && cy >= 4 && cy < cp - 4
    };
    let height = |x: i64, y: i64| if in_window(x, y) { 0.0 } else { 1.0 };
    RgbaImage::from_fn(N, N, |x, y| {
        let (x, y) = (x as i64, y as i64);
        let (dx, dy): (f64, f64) = (height(x + 1, y) - height(x - 1, y), height(x, y + 1) - height(x, y - 1));
        let len = (dx * dx + dy * dy + 1.0).sqrt();
        // Uint8Array.set truncates toward zero, as `as u8` does.
        image::Rgba([(128.0 - 127.0 * dx / len) as u8, (128.0 - 127.0 * dy / len) as u8, (128.0 + 127.0 / len) as u8, 255])
    })
}

/// occlusion: a 1×64 ramp, dark at the street, clear by AO_M up (row 0 is the top, v = 1).
pub fn occlusion() -> RgbaImage {
    RgbaImage::from_fn(1, 64, |_, y| {
        let t = 1.0 - y as f64 / 63.0;
        let k = (255.0 * (0.45 + 0.55 * t * t * (3.0 - 2.0 * t)) + 0.5).floor() as u8;
        image::Rgba([k, k, k, 255])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::{grids_for, merc_x, merc_y};

    // createBuildings on Hyderabad's pack under Bun (tools/pin-aero3.ts): uncapped, flat ground.
    // data/ is not in git, so this skips where the pack is absent.
    #[test]
    fn hyderabad_matches_aero3() {
        let Some(features) = read(std::path::Path::new("../aero-3/data/buildings/hyderabad.geojson")) else { return };
        let (lat, lon) = (17.4435, 78.3772);
        let (near, _) = grids_for(lat, lon);
        let (mx0, my0) = ((near.x0 as f64 + 1.5) / 1024.0, (near.y0 as f64 + 1.5) / 1024.0);
        let m = 40_075_017.0 * lat.to_radians().cos();
        let b = build(&features, |lo, la| ((merc_x(lo) - mx0) * m, -(merc_y(la) - my0) * m), |_, _| 0.0);
        assert_eq!((b.count, b.vertices.len(), b.indices.len()), (40_000, 943_820, 1_458_876));
        // The mesh is exact. The lights drift by ~0.1%: earcutr follows earcut 2, aero-3 runs earcut
        // 3.2.4, and 7.5% of roofs triangulate differently (same count, other shapes), which moves the
        // seeded stream. ponytail: within 0.5%; port earcut 3 if the lamps ever need to match point for point.
        let near = |n: usize, e: usize| (n as f64 / e as f64 - 1.0).abs() < 0.005;
        assert!(near(b.windows.len(), 49_576) && near(b.roof_lights.len(), 18_790), "{} {}", b.windows.len(), b.roof_lights.len());
        let w = b.windows[0];
        assert!((w[0] - 25077.978432934506).abs() < 1e-6 && w[1] == 91.5 && (w[2] - 1604.2849721466403).abs() < 1e-6, "{w:?}");
    }
}
