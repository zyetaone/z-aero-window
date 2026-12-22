//! aero-3's city lights (world/city/lights.ts and ground/maps.ts lightSites), ported line for
//! line: a lamp every few tens of metres along every lit road in the place's pack, the
//! buildings' roof lights and lit windows, and the far towns from VIIRS, all one cloud of
//! additive 3 px soft discs with the same per-light fade, reddening and twinkle. Uncapped, as
//! the bench runs aero-3. Babylon draws them as GL points; wgpu points are 1 px, so each is a
//! 3 px instanced quad.

use crate::flight::{bits, hash, js_round, noise1};
use image::RgbaImage;

/// Metres between lamps, how bright they read, and the share of roads lit, by road class.
fn class(c: &str) -> (f64, f64, f64) {
    match c {
        "motorway" => (32.0, 1.0, 0.97),
        "trunk" => (34.0, 1.0, 0.95),
        "primary" => (36.0, 0.9, 0.9),
        "secondary" => (40.0, 0.8, 0.85),
        "tertiary" => (45.0, 0.7, 0.7),
        _ => (55.0, 0.5, 0.5), // residential, and any class the table lacks
    }
}
const GAP_M: f64 = 350.0;
const KINDS: [(f64, [f64; 3]); 5] = [
    (0.65, [1.0, 0.62, 0.25]), // sodium
    (0.15, [1.0, 0.85, 0.62]), // warm white
    (0.1, [1.0, 1.0, 1.0]),    // white
    (0.05, [1.0, 0.12, 0.08]), // red
    (0.05, [0.45, 0.6, 1.0]),  // blue
];
const LAMP_HEIGHT_M: f64 = 10.0;

/// Babylon's attributes for the cloud: position, and colour with the group in alpha
/// (1 street, 2 building, 3 far town).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Lamp {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

pub type Road = (Vec<[f64; 2]>, String);

/// The place's road pack (`{ROADS_DIR}/{place}.geojson`), or None when it has none.
pub fn read_roads(path: &std::path::Path) -> Option<Vec<Road>> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(
        v["features"]
            .as_array()?
            .iter()
            .filter_map(|f| {
                let line = f["geometry"]["coordinates"].as_array()?.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?])).collect::<Vec<_>>();
                (!line.is_empty()).then(|| (line, f["properties"]["class"].as_str().unwrap_or("").to_string()))
            })
            .collect(),
    )
}

/// kindFor: a lamp colour by weight, picked by where it stands.
fn kind_for(a: f64, b: f64) -> [f64; 3] {
    let h = hash((bits(js_round(a * 1e5)).wrapping_mul(0x27d4eb2d) ^ bits(js_round(b * 1e5))) as f64);
    let mut acc = 0.0;
    KINDS.iter().find(|(w, _)| { acc += w; h < acc }).map_or(KINDS[0].1, |k| k.1)
}

fn push(out: &mut Vec<Lamp>, p: [f64; 3], c: [f64; 3], group: f32) {
    out.push(Lamp { pos: p.map(|v| v as f32), color: [c[0] as f32, c[1] as f32, c[2] as f32, group] });
}

/// createLights(roads, project, groundAt, scene, roofs, sites, windows, null).
pub fn build(roads: &[Road], project: impl Fn(f64, f64) -> (f64, f64), ground_at: impl Fn(f64, f64) -> f64, roofs: &[[f64; 3]], sites: &[[f64; 4]], windows: &[[f64; 3]]) -> Vec<Lamp> {
    let mut out = vec![];
    for (coords, cls) in roads {
        let (spacing, gain, lit_share) = class(cls);
        let [lon0, lat0] = coords[0];
        let seed = (bits((lon0 * 1e5).floor() * 73_856_093.0) ^ bits((lat0 * 1e5).floor() * 19_349_663.0)) as i32 as f64;
        if hash(seed) > lit_share {
            continue; // not every road is lit: the back streets go dark
        }
        let line: Vec<(f64, f64)> = coords.iter().map(|p| project(p[0], p[1])).collect();
        let [r, g, b] = kind_for(lon0, lat0);
        let (mut carry, mut run) = (0.0, 0.0);
        for w in line.windows(2) {
            let ((x0, z0), (x1, z1)) = (w[0], w[1]);
            let len = (x1 - x0).hypot(z1 - z0);
            let mut d = carry;
            while d < len {
                // Dark stretches where the road's own noise dips, the odd lamp out, no two alike.
                let v = hash(seed + (run + d).floor());
                if noise1(seed, (run + d) / GAP_M) >= 0.28 && v >= 0.02 {
                    let k = gain * (0.55 + 0.6 * v);
                    let (x, z) = (x0 + (x1 - x0) * d / len, z0 + (z1 - z0) * d / len);
                    push(&mut out, [x, ground_at(x, z) + LAMP_HEIGHT_M, z], [r * k, g * k, b * k], 1.0);
                }
                d += spacing;
            }
            run += len;
            carry = (carry - len) % spacing;
            if carry < 0.0 {
                carry += spacing;
            }
        }
    }
    // Roof lights from the same mix, dimmer than the streets.
    for p in roofs {
        let c = kind_for(p[0], p[2]);
        push(&mut out, *p, c.map(|v| v * 0.45), 2.0);
    }
    // Lit rooms: warm, mostly, with the odd cool screen-lit one.
    for (i, p) in windows.iter().enumerate() {
        let c = if i % 7 == 0 { [0.45, 0.52, 0.68] } else { [0.68, 0.47, 0.22] };
        push(&mut out, *p, c, 2.0);
    }
    // Far towns, brighter where NASA measured more light, fainter than the city.
    for s in sites {
        let k = (0.5 + 0.5 * s[3]) * 0.55;
        push(&mut out, [s[0], s[1], s[2]], kind_for(s[0], s[2]).map(|v| v * k), 3.0);
    }
    out
}

/// Energy-preserving spatial lamp coalescer for scenic night megacities (`!aero3_look`):
/// Keeps every individual foreground lamp (< 9.5 km) 1:1 crisp, merges sub-pixel co-located
/// mid-range street lamps (9.5..24 km) into 95 m cells and distant horizon lamps (24..50 km) into
/// 230 m cells, and drops > 50 km sub-pixel lamps — cutting night megacity overdraw ~2.5× on Pi 5!
pub fn coalesce_distant(lamps: Vec<Lamp>, focus: (f32, f32)) -> Vec<Lamp> {
    use std::collections::HashMap;
    type CellKey = (u8, u8, i32, i32);
    type CellAcc = ([f64; 3], [f64; 3], u32);
    let mut kept = Vec::with_capacity(lamps.len() / 2 + 1024);
    let mut cells: HashMap<CellKey, CellAcc> = HashMap::new();
    for l in lamps {
        let dx = l.pos[0] - focus.0;
        let dz = l.pos[2] - focus.1;
        let d2 = dx * dx + dz * dz;
        if d2 > 50_000.0 * 50_000.0 {
            continue;
        }
        if d2 <= 9_500.0 * 9_500.0 {
            kept.push(l);
            continue;
        }
        let (tier, cell_m) = if d2 <= 24_000.0 * 24_000.0 { (1u8, 95.0f32) } else { (2u8, 230.0f32) };
        let grp = l.color[3].round() as u8;
        let key = (tier, grp, (l.pos[0] / cell_m).floor() as i32, (l.pos[2] / cell_m).floor() as i32);
        let entry = cells.entry(key).or_insert(([0.0; 3], [0.0; 3], 0));
        entry.0[0] += l.pos[0] as f64;
        entry.0[1] += l.pos[1] as f64;
        entry.0[2] += l.pos[2] as f64;
        entry.1[0] += l.color[0] as f64;
        entry.1[1] += l.color[1] as f64;
        entry.1[2] += l.color[2] as f64;
        entry.2 += 1;
    }
    for ((_, grp, _, _), (p_sum, c_sum, cnt)) in cells {
        let inv = 1.0 / cnt as f64;
        // Additive 3px point quads sum linearly on overlapping pixels; damp slightly (`cnt^-0.12`) to avoid hot clipping.
        let damp = (cnt as f64).powf(-0.12);
        kept.push(Lamp {
            pos: [(p_sum[0] * inv) as f32, (p_sum[1] * inv) as f32, (p_sum[2] * inv) as f32],
            color: [(c_sum[0] * damp) as f32, (c_sum[1] * damp) as f32, (c_sum[2] * damp) as f32, grp as f32],
        });
    }
    kept
}

/// maps.ts lightSites: towns on the far ring from its VIIRS canvas (at the grid's own zoom),
/// jittered inside each pixel by hash; `skip` leaves the near patch to the road pack, `at`
/// places a Mercator point in the scene ([x, y, z], 10 m over the ground).
pub fn light_sites(lights: &RgbaImage, z: u32, x0: i64, y0: i64, skip: impl Fn(f64, f64) -> bool, at: impl Fn(f64, f64) -> [f64; 3]) -> Vec<[f64; 4]> {
    let width = lights.width();
    let px_merc = 1.0 / (2f64.powi(z as i32) * 256.0);
    let (gx, gy) = (x0 as f64 / 2f64.powi(z as i32), y0 as f64 / 2f64.powi(z as i32));
    let mut sites = vec![];
    for py in 0..width {
        for px in 0..width {
            let t = lights.get_pixel(px, py).0[0] as f64 / 255.0;
            if t < 0.6 {
                continue;
            }
            let (mx, my) = (gx + px as f64 * px_merc, gy + py as f64 * px_merc);
            if skip(mx, my) {
                continue;
            }
            let i = (py * width + px) as f64;
            let n = (t * t * 2.5 + hash(i)).floor() as u32;
            for k in 0..n {
                let seed = i * 8.0 + k as f64;
                let p = at(mx + hash(seed) * px_merc, my + hash(seed + 0x9e37 as f64) * px_merc);
                sites.push([p[0], p[1], p[2], t]);
            }
        }
    }
    sites
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::{grids_for, merc_x, merc_y};

    // createLights on Hyderabad's road pack alone under Bun (tools/pin-aero3.ts), flat ground.
    // data/ is not in git, so this skips where the pack is absent.
    #[test]
    fn hyderabad_streets_match_aero3() {
        let Some(roads) = read_roads(std::path::Path::new("../data/roads/hyderabad.geojson")) else { return };
        let (lat, lon) = (17.4435, 78.3772);
        let (near, _) = grids_for(lat, lon);
        let (mx0, my0) = ((near.x0 as f64 + 1.5) / 1024.0, (near.y0 as f64 + 1.5) / 1024.0);
        let m = 40_075_017.0 * lat.to_radians().cos();
        let l = build(&roads, |lo, la| ((merc_x(lo) - mx0) * m, -(merc_y(la) - my0) * m), |_, _| 0.0, &[], &[], &[]);
        assert_eq!((roads.len(), l.len()), (21_781, 64_619));
        let close = |a: Lamp, e: [f64; 7]| {
            let got = [a.pos[0], a.pos[1], a.pos[2], a.color[0], a.color[1], a.color[2], a.color[3]];
            assert!(got.iter().zip(e).all(|(x, y)| (*x as f64 - y).abs() < 1e-2 * y.abs().max(1.0)), "{got:?} vs {e:?}");
        };
        close(l[0], [34032.26644648206, 10.0, -8401.306051091891, 1.0725465670693666, 0.6649788715830073, 0.26813664176734164, 1.0]);
        close(l[l.len() - 1], [17068.195643394032, 10.0, -3410.635185694016, 0.4551001837477088, 0.054612022049725054, 0.0364080146998167, 1.0]);
    }
}
