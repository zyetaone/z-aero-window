//! Pushable 3D flying elements outside the cabin window (`--flyby` / `/admin` 3D Sky Traffic):
//! - `"jet"`: Distant crossing/parallel commercial airliner (2.6–4.2 km range) with sunlit/lit
//!   fuselage & swept wings, blinking red/green nav lights + white double-pulse strobe,
//!   and twin condensation contrail plumes drifting behind it across all 3 windows!
//! - `"birds"`: V-formation flock of 9 soaring birds (180–340 m range) with organic wing-flap motion!
//! - `"balloons"`: Scenic hot-air balloons (850–1,950 m range) drifting peacefully with warm propane
//!   burner glow at dawn/dusk/night!
//! - `"auto"`: Context-aware scenic encounters (passing high-altitude jet + contrail, dawn/afternoon
//!   balloons over inland valleys, coastal birds at lower altitude, starry meteors at night).
//!
//! Pure & deterministic in `(seed, wall_sec, boost_seq)` so `Left`, `Center`, and `Right` Raspberry Pis
//! render every bird, balloon, contrail, and passing jet in one unbroken 3D trajectory across mullions!

use crate::flight::hash;
use glam::Vec3;

pub const MAX_FLYBY: usize = 96;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Sprite3D {
    /// World-space center `(x, y, z)` and `kind` (`1` = jet body/wing, `2` = contrail puff,
    /// `3` = nav/strobe beacon, `4` = flapping bird, `5` = hot-air balloon).
    pub pos_kind: [f32; 4],
    /// World-space oriented half-axis `u` (`xyz`) and animation phase / param `w`.
    pub axis_u: [f32; 4],
    /// World-space oriented half-axis `v` (`xyz`) and secondary param `w`.
    pub axis_v: [f32; 4],
    /// Linear/display RGBA color & opacity.
    pub color: [f32; 4],
}

pub struct Context {
    pub seed: f64,
    pub sec: f64,
    pub eye: Vec3,
    /// Unit outward gaze direction of the Center window (`xz` projected horizontally).
    pub out_dir: Vec3,
    /// Unit flight-along direction across the window (`right` vector of Center window).
    pub across_dir: Vec3,
    pub sun: Vec3,
    pub night: f32,
    pub agl_m: f32,
    pub boost_seq: u32,
    pub boost_age_s: f64,
}

pub fn meteor_gain(mode: Option<&str>, night: f32, boost_age_s: f64) -> f32 {
    let boosted = (0.0..18.0).contains(&boost_age_s);
    match mode {
        Some("off") => 0.0,
        Some("meteors") => if boosted { 3.2 } else { 2.4 },
        None | Some("auto") if night > 0.45 => if boosted { 2.2 } else { 1.0 },
        _ => 0.0,
    }
}

pub fn build(mode: Option<&str>, ctx: &Context, out: &mut Vec<Sprite3D>) {
    out.clear();
    if mode == Some("off") || mode == Some("meteors") {
        return;
    }
    let sight = ctx.out_dir.normalize_or_zero();
    let out_h = Vec3::new(ctx.out_dir.x, 0.0, ctx.out_dir.z).normalize_or_zero();
    let across_h = Vec3::new(ctx.across_dir.x, 0.0, ctx.across_dir.z).normalize_or_zero();
    if sight.length_squared() < 0.1 || out_h.length_squared() < 0.1 || across_h.length_squared() < 0.1 {
        return;
    }

    let boosted = (0.0..28.0).contains(&ctx.boost_age_s);
    match mode {
        Some("jet") => emit_jet(ctx, sight, out_h, across_h, boosted, out),
        Some("birds") => emit_birds(ctx, sight, out_h, across_h, boosted, out),
        Some("balloons") => emit_balloons(ctx, sight, across_h, out),
        None | Some("auto") => {
            // In Auto mode: periodic passing jet every ~75s; plus coastal/low-alt birds or dawn/dusk balloons when boosted or in window!
            emit_jet(ctx, sight, out_h, across_h, boosted, out);
            if ctx.night < 0.55 && ctx.agl_m < 3_400.0 {
                let slot = (ctx.sec / 95.0).floor();
                if hash(ctx.seed + slot * 13.0) < 0.42 {
                    emit_birds(ctx, sight, out_h, across_h, false, out);
                }
            }
        }
        _ => {}
    }
}

fn safe_floor_y(ctx: &Context, margin_m: f32) -> f32 {
    (ctx.eye.y - ctx.agl_m) + margin_m
}

fn emit_jet(ctx: &Context, sight: Vec3, out_h: Vec3, across_h: Vec3, boosted: bool, out: &mut Vec<Sprite3D>) {
    // 28 s crossing window every 68 s (or immediately from 0..28 s when `Trigger Fly-By` is tapped!)
    let (u, cycle_seed) = if boosted {
        (ctx.boost_age_s / 26.0, ctx.seed + ctx.boost_seq as f64 * 97.0)
    } else {
        let period = 68.0;
        let idx = (ctx.sec / period).floor();
        let phase_s = ctx.sec - idx * period;
        if phase_s > 30.0 {
            return;
        }
        (phase_s / 30.0, ctx.seed + idx * 53.0)
    };
    let dir_sign = if hash(cycle_seed + 3.0) < 0.5 { 1.0f32 } else { -1.0f32 };
    let dist = 2_600.0 + 1_100.0 * hash(cycle_seed + 5.0) as f32;
    let alt_off = -80.0 + 380.0 * hash(cycle_seed + 7.0) as f32;
    let span_across = dist * 1.35;
    let along_pos = (u as f32 * 2.0 - 1.0) * span_across * dir_sign;
    let fly_dir = across_h * dir_sign;
    let aim = Vec3::new(out_h.x, (sight.y * 0.65).clamp(-0.28, 0.25), out_h.z).normalize();
    let mut jet_pos = ctx.eye + aim * dist + across_h * along_pos + Vec3::Y * alt_off;
    jet_pos.y = jet_pos.y.max(safe_floor_y(ctx, 450.0));

    // 1. Twin condensation contrail plume ribbons trailing up to 2.6 km behind the airliner
    let day_lit = (1.0 - ctx.night * 0.82).clamp(0.14, 1.0);
    let warm = (1.0 - ctx.sun.y.max(0.0)).powi(3);
    let trail_rgb = [
        (0.96) * day_lit,
        (0.96 - 0.16 * warm) * day_lit,
        (0.99 - 0.30 * warm) * day_lit,
    ];
    let puffs = 34usize;
    for i in 0..puffs {
        if out.len() + 6 >= MAX_FLYBY {
            break;
        }
        let frac = (i as f32 + 0.4) / puffs as f32;
        let back_m = 42.0 + frac * 2_500.0;
        let spread = 14.0 + frac * 56.0;
        let drift_y = (frac * 7.0 + ctx.sec as f32 * 0.3).sin() * (4.0 + frac * 14.0);
        let center = jet_pos - fly_dir * back_m + Vec3::Y * drift_y;
        let alpha = (1.0 - frac).powf(1.45) * (0.44 * (1.0 - 0.45 * ctx.night));
        if alpha < 0.01 {
            continue;
        }
        out.push(Sprite3D {
            pos_kind: [center.x, center.y, center.z, 2.0],
            axis_u: [fly_dir.x * 52.0, fly_dir.y * 52.0, fly_dir.z * 52.0, frac],
            axis_v: [0.0, spread, 0.0, 0.0],
            color: [trail_rgb[0], trail_rgb[1], trail_rgb[2], alpha],
        });
    }

    // 2. Airliner 3D fuselage & swept wing silhouette
    let body_lit = (0.20 + 0.85 * (1.0 - ctx.night)).clamp(0.20, 1.05);
    out.push(Sprite3D {
        pos_kind: [jet_pos.x, jet_pos.y, jet_pos.z, 1.0],
        axis_u: [fly_dir.x * 36.0, 0.0, fly_dir.z * 36.0, dir_sign],
        axis_v: [0.0, 13.5, 0.0, ctx.night],
        color: [0.92 * body_lit, 0.94 * body_lit, 0.98 * body_lit, 1.0],
    });

    // 3. Navigation lamps (red port, green starboard, white tail) & double-pulse anti-collision strobe!
    let wing_span_vec = out_h * 24.0 * dir_sign;
    let nav_gain = 0.45 + 0.95 * ctx.night;
    // Starboard green (+wing_span_vec) & Port red (-wing_span_vec)
    let stbd = jet_pos + wing_span_vec - fly_dir * 4.0;
    let port = jet_pos - wing_span_vec - fly_dir * 4.0;
    let lamp_r = 7.5 + 5.5 * ctx.night;
    out.push(Sprite3D {
        pos_kind: [stbd.x, stbd.y, stbd.z, 3.0],
        axis_u: [across_h.x * lamp_r, 0.0, across_h.z * lamp_r, 0.0],
        axis_v: [0.0, lamp_r, 0.0, 0.0],
        color: [0.12 * nav_gain, 1.0 * nav_gain, 0.22 * nav_gain, 0.95],
    });
    out.push(Sprite3D {
        pos_kind: [port.x, port.y, port.z, 3.0],
        axis_u: [across_h.x * lamp_r, 0.0, across_h.z * lamp_r, 0.0],
        axis_v: [0.0, lamp_r, 0.0, 0.0],
        color: [1.0 * nav_gain, 0.14 * nav_gain, 0.10 * nav_gain, 0.95],
    });
    let cyc = ((ctx.sec + 0.37) * 1000.0).rem_euclid(1650.0) / 1650.0;
    if (0.08..0.125).contains(&cyc) || (0.17..0.215).contains(&cyc) {
        let strb_r = 13.0 + 9.0 * ctx.night;
        out.push(Sprite3D {
            pos_kind: [jet_pos.x, jet_pos.y + 2.5, jet_pos.z, 3.0],
            axis_u: [across_h.x * strb_r, 0.0, across_h.z * strb_r, 1.0],
            axis_v: [0.0, strb_r, 0.0, 0.0],
            color: [1.0, 0.98, 0.95, 1.0],
        });
    }
}

fn emit_birds(ctx: &Context, sight: Vec3, out_h: Vec3, across_h: Vec3, boosted: bool, out: &mut Vec<Sprite3D>) {
    let (u, seed) = if boosted {
        (ctx.boost_age_s / 18.0, ctx.seed + ctx.boost_seq as f64 * 41.0)
    } else {
        let period = 24.0;
        let idx = (ctx.sec / period).floor();
        ((ctx.sec - idx * period) / period, ctx.seed + idx * 29.0)
    };
    if !(0.0..=1.0).contains(&u) {
        return;
    }
    let dir_sign = if hash(seed + 2.0) < 0.5 { -1.0f32 } else { 1.0f32 };
    let base_dist = 195.0 + 85.0 * hash(seed + 4.0) as f32;
    let span = base_dist * 1.30;
    let lead_along = (u as f32 * 2.0 - 1.0) * span * dir_sign;
    let bob = (ctx.sec as f32 * 0.9).sin() * 4.5;
    let mut lead = ctx.eye + sight * base_dist + across_h * lead_along + Vec3::Y * (6.0 + bob);
    lead.y = lead.y.max(safe_floor_y(ctx, 80.0));
    let fly_dir = across_h * dir_sign;
    let shade = (0.16 + 0.34 * (1.0 - ctx.night)).clamp(0.08, 0.55);

    for b in 0..9usize {
        if out.len() >= MAX_FLYBY {
            break;
        }
        let rank = b.div_ceil(2) as f32;
        let wing_side = if b == 0 { 0.0 } else if b % 2 == 1 { 1.0 } else { -1.0 };
        let offset = -fly_dir * (rank * 9.5) + out_h * (wing_side * rank * 7.2) + Vec3::Y * (wing_side * rank * 1.8 + (b as f32 * 1.7).sin() * 1.4);
        let p = lead + offset;
        let flap = (ctx.sec as f32 * 6.8 + b as f32 * 0.85).sin();
        out.push(Sprite3D {
            pos_kind: [p.x, p.y, p.z, 4.0],
            axis_u: [across_h.x * 2.8, 0.0, across_h.z * 2.8, flap],
            axis_v: [0.0, 1.9, 0.0, dir_sign],
            color: [shade * 0.88, shade * 0.90, shade * 0.95, 0.94],
        });
    }
}

fn emit_balloons(ctx: &Context, sight: Vec3, across_h: Vec3, out: &mut Vec<Sprite3D>) {
    let palettes: [[f32; 3]; 5] = [
        [0.92, 0.28, 0.18],
        [0.96, 0.68, 0.16],
        [0.20, 0.58, 0.86],
        [0.84, 0.22, 0.48],
        [0.24, 0.72, 0.56],
    ];
    let period = 46.0;
    let t_mod = (ctx.sec.rem_euclid(period) / period) as f32;
    for (i, pal) in palettes.iter().enumerate() {
        if out.len() >= MAX_FLYBY {
            break;
        }
        let h = hash(ctx.seed + i as f64 * 17.0) as f32;
        let dist = 760.0 + 680.0 * h;
        let u = ((t_mod + i as f32 * 0.19).fract() * 2.0 - 1.0) * dist * 1.05;
        let alt_y = -65.0 + 185.0 * hash(ctx.seed + i as f64 * 31.0) as f32 + (ctx.sec as f32 * 0.35 + i as f32).sin() * 12.0;
        let mut p = ctx.eye + sight * dist + across_h * u + Vec3::Y * alt_y;
        p.y = p.y.max(safe_floor_y(ctx, 180.0));
        // Occasional warm propane burner pulse (glows warmly at dusk/dawn/night!)
        let burn_cyc = ((ctx.sec * 0.45 + i as f64 * 1.9).sin() * 0.5 + 0.5) as f32;
        let burner = (burn_cyc.powi(6) * (0.35 + 0.85 * ctx.night)).clamp(0.0, 1.2);
        let lit = (0.34 + 0.78 * (1.0 - ctx.night) + burner * 0.45).clamp(0.24, 1.30);
        out.push(Sprite3D {
            pos_kind: [p.x, p.y, p.z, 5.0],
            axis_u: [across_h.x * 26.0, 0.0, across_h.z * 26.0, burner],
            axis_v: [0.0, 34.0, 0.0, h],
            color: [pal[0] * lit, pal[1] * lit, pal[2] * lit, 0.98],
        });
    }
}
