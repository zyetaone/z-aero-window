//! aero-3's wing (world/wing.ts), ported: aero-2's 737 wing model fixed to the airframe, baked to
//! one mesh with its 26 material colours in the vertices, one draw. It hangs off a mount that
//! follows the aircraft's heading, bank and ride but not the pane's yaw, so each pane of a wall
//! sees the one wing from its own angle, as side windows do. Drawn 10× life size and 10× further
//! out (the same picture, clear of the 10 m near plane). A left window gets it mirrored. Nav light
//! at the tip (green starboard, red port) and the double-pulse strobe, both on the wall clock.
//!
//! Model: CC-BY-4.0, by "A Random Modeler" on Sketchfab (danielskom111), via aero-2.

use glam::{DMat4, DQuat, DVec3};
use serde_json::Value;
use std::f64::consts::FRAC_PI_2;

const SCALE: f64 = 10.0;
/// In the model's metres: the eye at the fuselage wall, looking out along +x toward the tip; +z the nose.
const EYE_X: f64 = -8.5;
const EYE_Y: f64 = 2.4;
const TIP: DVec3 = DVec3::new(7.0, 0.55, -3.5);

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Linear albedo; a under 0.5 a surface (0.45 at the tip lamps falling to 0 a few metres off:
    /// how much of their light it catches), 1 the nav light, 2 the strobe.
    pub color: [f32; 4],
}

/// plan.ts seatFor: behind the wing half the visits, over it a third, ahead of it the rest.
pub fn seat_for(u: f64) -> &'static str {
    if u < 0.5 {
        "behind"
    } else if u < 0.83 {
        "over"
    } else {
        "ahead"
    }
}

/// Fuselage longitudinal seat coordinate (model metres) baked by `root(seat)`.
pub fn seat_z(seat: &str) -> f64 {
    match seat {
        "over" => 1.5,
        "ahead" => 9.0,
        _ => -5.5,
    }
}

/// The root's transform (wing.ts): turned so the span runs out of the window, scaled, and placed so
/// the seat's eye point lands on the mount's origin. Baked into the mesh.
fn root(seat: &str) -> DMat4 {
    let z = seat_z(seat);
    DMat4::from_scale_rotation_translation(DVec3::splat(SCALE), DQuat::from_rotation_y(-FRAC_PI_2), DVec3::new(z * SCALE, -EYE_Y * SCALE, -EYE_X * SCALE))
}

/// wing.ts update: the mount at the eye, turned to the window's side off the aircraft, mirrored on
/// the left. `side` +1 a right window, -1 a left.
pub fn mount(eye: DVec3, aircraft: DQuat, side: f64) -> DMat4 {
    DMat4::from_scale_rotation_translation(DVec3::new(side, 1.0, 1.0), aircraft * DQuat::from_rotation_y(side * FRAC_PI_2), eye)
}

/// Same as `mount`, shifted longitudinally along the fuselage by `extra_seat_m` (positive = seat closer to nose)
/// so 3-window triptych & `/admin` parallax sliders adjust row spacing smoothly at 120 fps with one GPU mesh.
pub fn mount_shifted(eye: DVec3, aircraft: DQuat, side: f64, extra_seat_m: f64) -> DMat4 {
    mount(eye, aircraft, side) * DMat4::from_translation(DVec3::new(extra_seat_m * SCALE, 0.0, 0.0))
}

/// The tip lamps' colours: nav (rgb, display values) and the strobe (w 0 or 1) at wall second `sec`.
pub fn lights(side: f64, dark: f64, sec: f64) -> [f32; 4] {
    let k = 0.3 + 0.7 * dark;
    let [r, g, b] = if side > 0.0 { [0.1, 1.0, 0.1] } else { [1.0, 0.12, 0.1] };
    // aero-2's double pulse, 1.8 s.
    let cycle = (sec * 1000.0).rem_euclid(1800.0) / 1800.0;
    let strobe = (cycle > 0.9 && cycle < 0.93) || (cycle > 0.96 && cycle < 0.99);
    [(r * k) as f32, (g * k) as f32, (b * k) as f32, if strobe { 1.0 } else { 0.0 }]
}

/// The model (a .glb: positions, normals, u32 or u16 indices, flat material colours) baked for `seat`.
pub fn load(path: &std::path::Path, seat: &str) -> Option<(Vec<Vertex>, Vec<u32>)> {
    let b = std::fs::read(path).ok()?;
    let le = |o: usize| b.get(o..o + 4).and_then(|s| s.try_into().ok()).map(|a| u32::from_le_bytes(a) as usize);
    (b.len() > 20 && &b[0..4] == b"glTF").then_some(())?;
    let json_len = le(12)?;
    let json_end = 20usize.checked_add(json_len)?;
    let j: Value = serde_json::from_slice(b.get(20..json_end)?).ok()?;
    let bin = b.get(json_end.checked_add(8)?..)?;
    // An accessor's components as f64, `n` per element.
    let read = |i: u64| -> Option<(Vec<f64>, usize)> {
        let a = &j["accessors"][i as usize];
        let v = &j["bufferViews"][a["bufferView"].as_u64()? as usize];
        let n = match a["type"].as_str()? {
            "SCALAR" => 1,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => return None,
        };
        let size = match a["componentType"].as_u64()? {
            5126 | 5125 => 4,
            5123 => 2,
            _ => return None,
        };
        let start = v["byteOffset"].as_u64().unwrap_or(0) as usize + a["byteOffset"].as_u64().unwrap_or(0) as usize;
        let stride = v["byteStride"].as_u64().map_or(n * size, |s| s as usize);
        let count = a["count"].as_u64()? as usize;
        let mut out = Vec::with_capacity(count * n);
        for e in 0..count {
            for c in 0..n {
                let o = start + e * stride + c * size;
                let x = bin.get(o..o + size)?;
                out.push(match a["componentType"].as_u64()? {
                    5126 => f32::from_le_bytes(x.try_into().ok()?) as f64,
                    5125 => u32::from_le_bytes(x.try_into().ok()?) as f64,
                    _ => u16::from_le_bytes(x.try_into().ok()?) as f64,
                });
            }
        }
        Some((out, n))
    };
    let base = root(seat);
    let tip = base.transform_point3(TIP);
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    // Depth-first from the scene's roots, each node's matrix or TRS under its parent's.
    let mut stack: Vec<(u64, DMat4)> = j["scenes"][j["scene"].as_u64().unwrap_or(0) as usize]["nodes"].as_array()?.iter().filter_map(|n| Some((n.as_u64()?, base))).collect();
    while let Some((ni, parent)) = stack.pop() {
        let node = &j["nodes"][ni as usize];
        let f = |k: &str, d: Vec<f64>| node[k].as_array().map_or(d.clone(), |a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect());
        let local = match node["matrix"].as_array() {
            Some(m) => DMat4::from_cols_slice(&m.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect::<Vec<_>>()),
            None => {
                let (t, r, s) = (f("translation", vec![0.0; 3]), f("rotation", vec![0.0, 0.0, 0.0, 1.0]), f("scale", vec![1.0; 3]));
                DMat4::from_scale_rotation_translation(DVec3::new(s[0], s[1], s[2]), DQuat::from_xyzw(r[0], r[1], r[2], r[3]), DVec3::new(t[0], t[1], t[2]))
            }
        };
        let world = parent * local;
        let normal_m = world.inverse().transpose();
        for c in node["children"].as_array().into_iter().flatten() {
            stack.push((c.as_u64()?, world));
        }
        let Some(mi) = node["mesh"].as_u64() else { continue };
        for p in j["meshes"][mi as usize]["primitives"].as_array()? {
            let (pos, _) = read(p["attributes"]["POSITION"].as_u64()?)?;
            let (nrm, _) = read(p["attributes"]["NORMAL"].as_u64()?)?;
            let c = p["material"].as_u64().map(|m| &j["materials"][m as usize]["pbrMetallicRoughness"]["baseColorFactor"]);
            let rgb = c.and_then(|c| c.as_array()).map_or([1.0; 3], |a| [0, 1, 2].map(|i| a[i].as_f64().unwrap_or(1.0)));
            let first = vertices.len() as u32;
            for (q, n) in pos.chunks(3).zip(nrm.chunks(3)) {
                let w = world.transform_point3(DVec3::new(q[0], q[1], q[2]));
                let n = normal_m.transform_vector3(DVec3::new(n[0], n[1], n[2])).normalize_or_zero();
                let near_tip = 0.45 * (-w.distance(tip) / (0.7 * SCALE)).exp();
                vertices.push(Vertex { pos: w.as_vec3().to_array(), normal: n.as_vec3().to_array(), color: [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, near_tip as f32] });
            }
            match p["indices"].as_u64() {
                Some(i) => indices.extend(read(i)?.0.iter().map(|&k| first + k as u32)),
                None => indices.extend(first..vertices.len() as u32),
            }
        }
    }
    // The nav light and the strobe 0.4 m outboard: small octahedra (wing.ts: 0.3 m spheres) on the tip.
    for (centre, kind) in [(TIP, 1.0), (TIP + DVec3::X * 0.4, 2.0)] {
        let first = vertices.len() as u32;
        for d in [DVec3::X, -DVec3::X, DVec3::Y, -DVec3::Y, DVec3::Z, -DVec3::Z] {
            vertices.push(Vertex { pos: base.transform_point3(centre + d * 0.15).as_vec3().to_array(), normal: d.as_vec3().to_array(), color: [1.0, 1.0, 1.0, kind] });
        }
        for [a, b, c] in [[0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]] {
            indices.extend([first + a, first + b, first + c]);
        }
    }
    Some((vertices, indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    // tools/pin-wing.ts: Babylon's camera (aircraft × seat) and wing tip (mount → root → tip) under
    // NullEngine, for a right-window and a left-window pose; the tip is relative to the eye.
    #[test]
    fn airframe_matches_aero3() {
        for r in [
            [0.7, 0.08, 0.01, -0.02, 1.9, 0.41887902047863906, 0.12, 0.10839051376053457, -0.1850023348385235, -0.9767423573445672, 0.09643586783483929, 0.9798538635701513, -0.17489004957855372, 129.2110595703125, -34.080078125, -83.12811279296875],
            [-2.2, -0.05, -0.004, 0.006, -1.4, 0.0, 0.12, 0.43392982869845914, -0.17360787231241087, -0.8840617684510991, 0.08875269824610174, 0.9847229419405011, -0.1498121696327797, 74.207763671875, -27.06591796875, -136.11712646484375],
        ] {
            let [heading, bank, ride_pitch, ride_roll, look, pane_yaw, seat_pitch] = [r[0], r[1], r[2], r[3], r[4], r[5], r[6]];
            let aircraft = crate::flight::aircraft(heading, bank, ride_pitch, ride_roll);
            let cam = aircraft * DQuat::from_rotation_y(look + pane_yaw) * DQuat::from_rotation_x(seat_pitch);
            let (f, u) = (cam * DVec3::Z, cam * DVec3::Y);
            let side = if look.sin() < 0.0 { -1.0 } else { 1.0 };
            let tip = (mount(DVec3::ZERO, aircraft, side) * root("behind")).transform_point3(TIP);
            let close = |got: DVec3, want: [f64; 3], tol: f64| assert!(got.to_array().iter().zip(want).all(|(a, b)| (a - b).abs() < tol), "{got} vs {want:?}");
            close(f, [r[7], r[8], r[9]], 1e-6);
            close(u, [r[10], r[11], r[12]], 1e-6);
            // Babylon's matrices are f32: a few mm at 150 m.
            close(tip, [r[13], r[14], r[15]], 0.01);
        }
    }

    #[test]
    fn model_loads() {
        let Some((v, i)) = load(std::path::Path::new("../aero-2/static/models/wing.glb"), "behind") else { return };
        assert_eq!(v.len(), 27_127 + 12);
        assert!(i.len() % 3 == 0 && i.iter().all(|&k| (k as usize) < v.len()));
    }
}
