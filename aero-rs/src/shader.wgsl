// One frame's light: a sky gradient with a sun, and the ground lit by it by day and by the
// city's own lights by night, fogged toward the horizon. Linear in, sRGB surface out.

struct Frame {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,      // w 1: each building takes a wall and roof colour (0: aero-3's white model, --facades 0)
    sun: vec4<f32>,      // xyz direction, w = night 0..1
    look: vec4<f32>,     // x exposure, y fog distance m, z night ground and windows' emissive (x dark), w 1 for the brighter city (0: --look aero3)
    right: vec4<f32>,    // the camera's right and up, world space; right.w the night glow's gain (1 at aero-3's 0.35)
    up: vec4<f32>,       // w the moon's share of the night's light on the ground, 0.25 (none) .. 1 (full, high)
    screen: vec4<f32>,   // x, y size px, z wall-clock s of the day, w lamp gain
    sky: vec4<f32>,      // x latitude rad, y local sidereal rad, z stars' gain, w haze gain
    groups: vec4<f32>,   // lamp group gains: x street, y building, z far towns; w blank wall
    wing: mat4x4<f32>,   // the wing's mount, model to world (wing.ts)
    wing_light: vec4<f32>, // nav rgb (display values), w 1 while the strobe flashes
    ui: vec4<f32>,       // the cabin: x blind 0 open..1 down, y solar hour shown, z 1 while the clock shows, w high cloud
    air: vec4<f32>,      // x today's sunlight strength (weather.ts sun), y rain on the glass 0..1, z overcast 0..1, w lightning flash
    moon: vec4<f32>,     // to the moon, w its disc's gain
    label: array<vec4<f32>, 4>, // the place's name for the blind: 16 letter codes, 0 a space
    origin: array<vec4<f32>, 4>, // where the wall is leaving, while it changes; all 0 otherwise
    close: vec4<f32>,    // the sharper imagery's square: x west edge m, y north edge (-z) m, z 1 / side m, w 1 when present
    detail: vec4<f32>,   // inner z15 (~3.7 m/px) USGS NAIP downtown ring: x west m, y north (-z) m, z 1 / side m, w 1 when present
    qr: array<vec4<u32>, 8>, // 29x29 ISO QR code for /admin (rows 0..28 in [r/4][r%4]; [7].y = 1 when shown)
    grade: vec4<f32>,    // x exposure (1.0), y contrast (1.0), z saturation (1.0), w warmth (-1..+1)
    fx: vec4<f32>,       // x filter_id (0..7), y clarity (1.0), z vignette (1.0), w under_deck_gain
    extra: vec4<f32>,    // x meteor_gain, y continuous sec, z boot splash alpha (0..1), w reserved
};
@group(0) @binding(0) var<uniform> f: Frame;

@group(1) @binding(0) var imagery: texture_2d<f32>;
@group(1) @binding(1) var lights: texture_2d<f32>;
@group(1) @binding(2) var water: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;
@group(2) @binding(0) var close_img: texture_2d<f32>; // zoom-14 metro imagery (~7.5-9.1 m/px)
@group(2) @binding(1) var detail_img: texture_2d<f32>; // zoom-15 USGS NAIP downtown imagery (~3.7 m/px)
@group(1) @binding(4) var aniso: sampler; // imagery only, as aero-3: Babylon's default 4×; lights and water 1×

fn sky(dir: vec3<f32>) -> vec3<f32> {
    let sun = f.sun.xyz;
    let night = f.sun.w;
    let up = clamp(dir.y, -1.0, 1.0);
    let t = pow(1.0 - max(up, 0.0), 5.0);
    var day = mix(vec3(0.16, 0.32, 0.72), vec3(0.62, 0.74, 0.9), t);
    // Past aero-3: optical filters subtly sculpt atmospheric sky scatter too.
    if f.look.w > 0.5 {
        let fid = i32(round(f.fx.x));
        if fid == 1 {
            // Polarized: deeper cobalt upper sky & crisper horizon gradient.
            day = mix(day, vec3(0.06, 0.21, 0.66), (1.0 - t) * 0.50);
        } else if fid == 2 {
            // Golden Cinema: rich teal-cyan upper sky contrasting warm golden horizon.
            day = mix(day, vec3(0.09, 0.30, 0.64), (1.0 - t) * 0.34);
        } else if fid == 3 {
            // Crisp Vivid: lively azure travel sky.
            day = mix(day, vec3(0.10, 0.29, 0.78), (1.0 - t) * 0.35);
        } else if fid == 5 {
            // Moonlit Cool: stratospheric sapphire clarity.
            day = mix(day, vec3(0.09, 0.26, 0.74), (1.0 - t) * 0.36);
        }
    }
    // Past aero-3: an overcast or storm day's sky is a grey lid, darker overhead, the sun lost in it.
    let over = f.air.z * f.look.w;
    day = mix(day, mix(vec3(0.2, 0.22, 0.26), vec3(0.4, 0.42, 0.45), t), over * 0.9);
    let dark = mix(vec3(0.0006, 0.001, 0.003), vec3(0.004, 0.006, 0.012), t);
    var c = mix(day, dark, night);
    let s = max(dot(dir, sun), 0.0);
    let low = pow(1.0 - abs(sun.y), 6.0);
    c += vec3(1.0, 0.45, 0.18) * pow(s, 6.0) * low * 0.7 * (1.0 - 0.7 * night) * (1.0 - 0.7 * over);
    // Past aero-3: twilight. With the sun within a few degrees of the horizon the whole horizon warms,
    // most toward the sun, rose away from it, and the sky overhead deepens to indigo.
    let tw = (1.0 - smoothstep(0.02, 0.3, sun.y)) * smoothstep(-0.2, -0.03, sun.y) * f.look.w * (1.0 - 0.8 * over);
    if tw > 0.0 {
        let toward = 0.5 + 0.5 * dot(normalize(dir.xz + vec2(1e-5)), normalize(sun.xz + vec2(1e-5)));
        let band = pow(1.0 - abs(up), 8.0);
        c = mix(c, c * vec3(0.55, 0.6, 1.05), tw * 0.5 * (1.0 - band));
        c += mix(vec3(0.5, 0.3, 0.38), vec3(1.0, 0.5, 0.16), toward) * band * tw * (0.25 + 0.75 * toward) * 0.55;
    }
    c += vec3(1.0, 0.95, 0.85) * smoothstep(0.99955, 0.9998, s) * 30.0 * (1.0 - night) * (1.0 - over);
    // Past aero-3: richer solar corona, aureole, and slightly larger sun disc so when the orbit or a bank
    // sweeps past the morning/afternoon sun (or when the sun sits just above the top window frame), warm
    // sunlight and the blazing disc read unmistakably across the glass.
    if f.look.w > 0.5 {
        let scol = sun_color(sun);
        let vis = (1.0 - night) * (1.0 - 0.85 * over);
        c += scol * (pow(s, 14.0) * 0.16 + pow(s, 48.0) * 0.42 + pow(s, 220.0) * 1.5) * vis;
        c += vec3(1.0, 0.97, 0.9) * smoothstep(0.9990, 0.99955, s) * 24.0 * vis;
    }
    // Lightning: the lid lights up, brightest low down where the cloud is thick.
    c += vec3(0.5, 0.55, 0.7) * f.air.w * (0.04 + 0.28 * t) * over;
    return c;
}

fn hash2(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let u = fract(p) * fract(p) * (3.0 - 2.0 * fract(p));
    return mix(mix(hash2(i), hash2(i + vec2(1.0, 0.0)), u.x), mix(hash2(i + vec2(0.0, 1.0)), hash2(i + vec2(1.0, 1.0)), u.x), u.y);
}

// Past aero-3 (off under --look aero3): a sheet of high cloud drawn in the sky itself, no cards.
// The day's weather deals its amount (ui.w, the cirrus tier's cover) and its kind from the seed
// (sky.x is unused by it; the pattern's offset rides in ui.w's fraction): long wind-combed streaks
// on some days, a mackerel ripple on others. It drifts on the wall clock, so panes agree.
fn high_cloud(dir: vec3<f32>) -> f32 {
    let cover = floor(f.ui.w) * 0.01;
    if cover <= 0.0 || dir.y < 0.015 { return 0.0; }
    let kind = fract(f.ui.w);
    // A plane 4 km over the aircraft; uv in units of 6 km.
    let uv = dir.xz / dir.y * 0.66 + vec2(f.screen.z * 0.0004, kind * 97.0);
    let stretch = mix(vec2(0.35, 1.6), vec2(1.0, 1.0), step(0.5, kind));
    var n = vnoise(uv * stretch) * 0.55 + vnoise(uv * stretch * 2.3 + 7.0) * 0.3 + vnoise(uv * stretch * 5.1 + 3.0) * 0.15;
    // Mackerel days: fine ripples across the sheet.
    n -= step(0.5, kind) * 0.12 * (0.5 + 0.5 * sin(uv.x * 9.0 + n * 6.0));
    let body = smoothstep(1.0 - 0.6 * cover, 1.15 - 0.6 * cover, n + 0.25);
    // Thin toward the horizon, where the cards and the haze take over.
    return body * smoothstep(0.015, 0.12, dir.y) * 0.75;
}

// The night ground's district light (ground_fs), judged on frames: 0 is none of either.
const DISTRICT_REVEAL: f32 = 0.55;
const DISTRICT_WASH: f32 = 0.10;

// tone()'s two knobs for the day picture, judged on frames: 0 is none of either.
const CONTRAST: f32 = 0.35;
const COLOUR: f32 = 0.12;

// The sun's colour on a lit surface: clean neutral-white daylight all through afternoon,
// warming toward soft peach-rose only near golden hour (sun.y < 0.22) and amber at sunset (< 0.10)
// so ground & buildings never pick up an artificial yellow/mustard cast!
fn sun_color(sun: vec3<f32>) -> vec3<f32> {
    let sy = max(sun.y, 0.0);
    if f.look.w < 0.5 {
        return mix(vec3(1.0, 0.96, 0.9), vec3(1.0, 0.55, 0.3), pow(1.0 - sy, 4.0));
    }
    let late_aft = smoothstep(0.24, 0.08, sy);
    let golden = pow(1.0 - sy, 7.5);
    let mid = mix(vec3(1.0, 0.992, 0.982), vec3(1.0, 0.92, 0.87), late_aft * 0.50);
    return mix(mid, vec3(1.0, 0.62, 0.38), golden);
}

// Shared optical filter & custom operator colour-grade stage (applied consistently across sky,
// ground, 3D buildings, wing, and clouds in both daylight and starry night!).
fn apply_optical_grade(lin_in: vec3<f32>, day: f32) -> vec3<f32> {
    let fid = i32(round(f.fx.x));
    var f_contrast = 1.0;
    var f_sat = 1.0;
    var f_warm = 0.0;
    var lift = 0.0;
    if fid == 1 {
        // Polarized Cabin Glass: anti-glare micro-contrast, deep cobalt/ocean saturation, crisp cool-neutral whites.
        f_contrast = 1.24;
        f_sat = 1.18;
        f_warm = -0.09;
    } else if fid == 2 {
        // Golden Cinema: teal-shadow / rose-amber highlight split-tone without yellow mustard cast.
        f_contrast = 1.18;
        f_sat = 1.08;
        f_warm = 0.10;
    } else if fid == 3 {
        // Crisp Vivid: punchy travel-photography vibrancy with luminous foliage & turquoise water.
        f_contrast = 1.14;
        f_sat = 1.28;
        f_warm = -0.02;
    } else if fid == 4 {
        // Kodak Portra Film: analog lifted shadows, soft highlight shoulder, clean warm-neutral skin/earth tones.
        f_contrast = 0.88;
        f_sat = 0.92;
        f_warm = 0.08;
        lift = 0.015;
    } else if fid == 5 {
        // Moonlit Cool: stratospheric sapphire-silver clarity by day and crisp lunar blue at night.
        f_contrast = 1.12;
        f_sat = 1.05;
        f_warm = -0.26;
    } else if fid == 6 {
        // Noir B&W: dramatic silver-halide panchromatic monochrome (works day AND night!).
        f_contrast = 1.34;
        f_sat = 0.03;
        f_warm = -0.04;
        lift = 0.004;
    } else if fid == 7 {
        // Lounge Ambient: restful low-contrast warm-rose architectural ambience.
        f_contrast = 0.84;
        f_sat = 0.88;
        f_warm = 0.08;
        lift = 0.014;
    }

    let user_c = clamp(f.grade.y, 0.0, 2.0);
    let user_s = clamp(f.grade.z, 0.0, 2.0);
    let c_knob = user_c * f_contrast;
    let s_knob = user_s * f_sat;
    let w_knob = clamp(f.grade.w + f_warm, -1.0, 1.0);

    // At night with `Natural` filter and neutral 1.0 sliders, preserve pure dark night black floor;
    // whenever an optical filter or custom slider is active, apply full-strength contrast & saturation at night too!
    let custom_active = select(1.0, max(day, clamp(abs(user_c - 1.0) * 3.0 + abs(user_s - 1.0) * 3.0, 0.0, 1.0)), fid == 0);
    let d = sqrt(max(lin_in, vec3(0.0)));
    let c_mix = clamp(CONTRAST * (day + (1.0 - day) * custom_active * 0.82) * c_knob, 0.0, 0.92);
    let g = mix(d, d * d * (3.0 - 2.0 * d), c_mix);
    var lin = g * g + vec3(lift * (0.35 + 0.65 * day));

    // Red-Blue Planckian warmth axis (keeps Green neutral instead of `+G -B` so warming NEVER turns yellow-green!).
    let wb = vec3(1.0 + 0.13 * w_knob, 1.0 - 0.01 * w_knob, 1.0 - 0.12 * w_knob);
    let wb_norm = wb / max(dot(wb, vec3(0.2126, 0.7152, 0.0722)), 0.001);
    lin *= wb_norm;

    // Filmic split-toning per curated filter (active day & night).
    let luma = dot(lin, vec3(0.2126, 0.7152, 0.0722));
    if fid == 2 {
        let split = mix(vec3(0.86, 0.97, 1.12), vec3(1.07, 0.99, 0.93), smoothstep(0.06, 0.62, luma));
        lin *= mix(vec3(1.0), split, 0.62);
    } else if fid == 4 {
        let split = mix(vec3(0.96, 0.96, 1.04), vec3(1.04, 1.00, 0.96), smoothstep(0.08, 0.68, luma));
        lin *= mix(vec3(1.0), split, 0.52);
    } else if fid == 5 {
        let split = mix(vec3(0.92, 0.97, 1.08), vec3(0.96, 1.01, 1.06), smoothstep(0.05, 0.65, luma));
        lin *= mix(vec3(1.0), split, 0.55);
    } else if fid == 6 {
        // Subtle silver-selenium monochrome print tone.
        lin *= vec3(0.98, 1.0, 1.03);
    }

    let base_sat = mix(1.0, 1.0 + COLOUR, day);
    let sat_amount = base_sat * s_knob;
    return max(mix(vec3(dot(lin, vec3(0.2126, 0.7152, 0.0722))), lin, sat_amount), vec3(0.0));
}

fn tone(c: vec3<f32>) -> vec3<f32> {
    let exp_gain = select(1.0, clamp(f.grade.x, 0.45, 2.0), f.look.w > 0.5);
    let exposed = max(c * f.look.x * exp_gain, vec3(0.0));
    let t_exp = 1.0 - exp(-exposed);
    if f.look.w == 0.0 { return t_exp; }
    let day = 1.0 - f.sun.w;
    let ac = clamp((exposed * (2.51 * exposed + 0.03)) / (exposed * (2.43 * exposed + 0.59) + 0.14), vec3(0.0), vec3(1.0));
    let t = mix(t_exp, ac, 0.38 * day);
    return apply_optical_grade(t, day);
}

// Sky: one triangle over the screen, a ray per pixel from the inverse camera.
struct SkyOut { @builtin(position) pos: vec4<f32>, @location(0) ndc: vec2<f32> };

@vertex
fn sky_vs(@builtin(vertex_index) i: u32) -> SkyOut {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return SkyOut(vec4(p, 0.0, 1.0), p);
}

@fragment
fn sky_fs(in: SkyOut) -> @location(0) vec4<f32> {
    let far = f.inv_view_proj * vec4(in.ndc, 0.5, 1.0);
    let dir = normalize(far.xyz / far.w - f.eye.xyz);
    var c = sky(dir);
    // The moon (moon.ts): a sphere facing the eye, lit where it faces the sun, earthshine on the
    // rest; 3.5x its true size (4.3x in aero-rs look) so it reads across a room, plus a soft lunar halo.
    let md = dot(dir, f.moon.xyz);
    let edge_cos = mix(0.99987, 0.99978, f.look.w);
    if f.moon.w > 0.01 && f.look.w > 0.5 {
        let halo_vis = f.moon.w * (0.2 + 0.8 * f.sun.w) * (1.0 - 0.85 * f.air.z);
        c += vec3(0.60, 0.70, 0.95) * (pow(max(md, 0.0), 380.0) * 0.18 + pow(max(md, 0.0), 2200.0) * 0.55) * halo_vis;
    }
    if f.moon.w > 0.01 && md > edge_cos {
        let fwd = -f.moon.xyz;
        // At the zenith the up axis is parallel to the moon: take another, or normalize has nothing.
        let rt = normalize(cross(select(vec3(0.0, 1.0, 0.0), vec3(1.0, 0.0, 0.0), abs(fwd.y) > 0.999), fwd));
        let upv = cross(fwd, rt);
        let rad = sqrt(1.0 - edge_cos * edge_cos);
        let uv = vec2(dot(dir, rt), dot(dir, upv)) / rad;
        let r2 = min(dot(uv, uv), 1.0);
        let n = normalize(uv.x * rt + uv.y * upv + sqrt(1.0 - r2) * fwd);
        let lit = smoothstep(-0.05, 0.07, dot(n, f.sun.xyz));
        let maria_base = 0.8 + 0.2 * sin(uv.x * 7.0 + 1.3) * sin(uv.y * 6.0 - 0.7);
        let maria_detail = 0.74 + 0.26 * vnoise(uv * 3.4 + vec2(4.2, 1.7)) - 0.08 * vnoise(uv * 8.5 + 2.1);
        let maria = mix(maria_base, maria_detail, f.look.w);
        let limb = 0.75 + 0.25 * sqrt(1.0 - r2);
        let earthshine = mix(0.03, 0.045 * (1.0 - lit * 0.7), f.look.w);
        let gain = mix(1.4, 2.35, f.look.w);
        c += vec3(1.0, 0.97, 0.91) * (lit * maria * limb + earthshine) * (1.0 - smoothstep(0.88, 1.0, r2)) * f.moon.w * gain * (1.0 - 0.9 * f.air.z * f.look.w);
    }
    // Shooting-star meteors arcing across the night sky dome (shared world-space ray `dir` across all 3 windows).
    if f.look.w > 0.5 && f.extra.x > 0.01 && dir.y > 0.035 {
        let sp = dir.xz / (dir.y + 0.28);
        let streams = select(1, 2, f.extra.x > 1.8);
        for (var si = 0; si < streams; si++) {
            let period = select(8.5, 4.4, f.extra.x > 1.8);
            let t_off = f.extra.y + f32(si) * 2.35;
            let slot = floor(t_off / period);
            let u_m = fract(t_off / period);
            let active_win = select(0.20, 0.34, f.extra.x > 1.8);
            if u_m < active_win {
                let prog = u_m / active_win;
                let h0 = hash2(vec2(slot, 11.0 + f32(si) * 37.0));
                let h1 = hash2(vec2(slot, 23.0 + f32(si) * 53.0));
                let h2 = hash2(vec2(slot, 41.0 + f32(si) * 71.0));
                let ang = h2 * 6.2831853;
                let m_dir = vec2(cos(ang), sin(ang));
                let start_p = (vec2(h0, h1) - 0.5) * 2.4;
                let head_p = start_p + m_dir * (prog * 1.15);
                let tail_len = 0.28 + 0.16 * h0;
                let rel = sp - head_p;
                let along = dot(rel, -m_dir);
                let perp = length(rel + m_dir * clamp(along, 0.0, tail_len));
                if along >= -0.015 && along <= tail_len {
                    let taper = 1.0 - clamp(along / tail_len, 0.0, 1.0);
                    let life = sin(prog * 3.14159265);
                    let core = exp(-perp * perp * 260000.0) * taper * taper;
                    let glow = exp(-perp * perp * 24000.0) * taper * 0.28;
                    let vis = smoothstep(0.035, 0.14, dir.y) * (1.0 - 0.85 * f.air.z) * life * min(f.extra.x, 2.2);
                    c += vec3(0.85, 0.93, 1.12) * (core * 2.8 + glow) * vis;
                }
            }
        }
    }
    let hc = high_cloud(dir) * f.look.w;
    if hc > 0.0 {
        let sun = f.sun.xyz;
        // Lit white by day, the sun's colour when it is low, a faint grey by night; brighter toward the sun.
        let lit = (sun_color(sun) * (0.85 + 0.6 * pow(max(dot(dir, sun), 0.0), 8.0)) * (1.0 - f.sun.w) + vec3(0.012, 0.014, 0.02) * f.sun.w);
        c = mix(c, lit, hc);
    }
    return vec4(tone(c), 1.0);
}

struct GroundOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn ground_vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>) -> GroundOut {
    return GroundOut(f.view_proj * vec4(pos, 1.0), pos, normal, uv);
}

@fragment
fn ground_fs(in: GroundOut) -> @location(0) vec4<f32> {
    let sun = f.sun.xyz;
    let night = f.sun.w;
    var albedo = textureSample(imagery, aniso, in.uv).rgb;
    // Past aero-3: sharper imagery where the square around the pin has it, faded in over its
    // rim. The derivatives are taken out here so the fetch itself can sit in the branch: outside
    // the square, and with --sharp 0 or --look aero3, the ground pays for no extra texture.
    let cu = (vec2(in.world.x, -in.world.z) - f.close.xy) * f.close.z;
    let cdx = dpdx(cu);
    let cdy = dpdy(cu);
    let rim = min(min(cu.x, 1.0 - cu.x), min(cu.y, 1.0 - cu.y));
    let ck = smoothstep(0.0, 0.05, rim) * f.close.w;
    if ck > 0.0 {
        albedo = mix(albedo, textureSampleGrad(close_img, aniso, cu, cdx, cdy).rgb, ck);
    }
    // Inner z15 (~3.7 m/px) leaf-on USGS NAIP downtown aerial ring for US cities:
    let du = (vec2(in.world.x, -in.world.z) - f.detail.xy) * f.detail.z;
    let ddx = dpdx(du);
    let ddy = dpdy(du);
    let d_rim = min(min(du.x, 1.0 - du.x), min(du.y, 1.0 - du.y));
    let dk = smoothstep(0.0, 0.07, d_rim) * f.detail.w;
    if dk > 0.0 {
        albedo = mix(albedo, textureSampleGrad(detail_img, aniso, du, ddx, ddy).rgb, dk);
    }
    // aero-3's detail map (maps.ts groundDetail, terrain.ts diffuseBlendLevel 0.12): grain a few
    // imagery pixels across, so the 37 m texels do not read as smooth smears. Its tile is 350 m
    // with its coarsest lattice 8 cells across, so cells of 44 m, then 22 m; its albedo byte swings
    // 140 of 255 about the middle, which the blend doubles: 2 * 140 / 255 * 0.12 = 0.13.
    // ponytail: two octaves of the shader's own noise, not aero-3's four from a texture; the finer
    // two are under a pixel from cruise. Each fades out as its cell nears two pixels (fwidth), which
    // is what the texture's mips do: no shimmer in stills, not yet seen in motion. The far ring pays
    // for it but shows none.
    // aero-3's detail map + sharp micro-grain (`11 m`, `22 m`, `44 m`) so roads, roofs, parks, and canyons
    // read crisp from cabin altitude instead of slightly soft satellite texels.
    let grain_uv = in.world.xz * (8.0 / 350.0);
    let grain_px = max(fwidth(grain_uv).x, fwidth(grain_uv).y);
    let fine_grain = ((vnoise(grain_uv * 4.5 + 19.0) - 0.5) * 0.38 * (1.0 - smoothstep(0.055, 0.11, grain_px))
        + (vnoise(grain_uv * 9.5 + 31.0) - 0.5) * 0.24 * (1.0 - smoothstep(0.025, 0.055, grain_px))) * f.look.w;
    let grain = (vnoise(grain_uv) - 0.5) * (1.0 - smoothstep(0.25, 0.5, grain_px))
        + (vnoise(grain_uv * 2.0 + 7.0) - 0.5) * 0.5 * (1.0 - smoothstep(0.125, 0.25, grain_px))
        + fine_grain;
    // Attenuate synthetic procedural grain inside native z15 (3.7 m/px) NAIP orthoimagery so real
    // rooftops, baseball diamonds, highway lanes, and courtyard gardens stay razor-sharp!
    albedo = albedo * (1.0 + grain * mix(0.13, 0.045, dk));
    // One fetch: r NASA's radiance, a the road mask (terrain.rs road_alpha; 0 where no road runs).
    let night_px = textureSample(lights, samp, in.uv);
    let lamp = night_px.r;
    let road = night_px.a;
    var wet = textureSample(water, samp, in.uv).b;
    if f.look.w > 0.5 {
        // Keep open & shallow coastal sea smooth across bilinear texels while sharpening only the immediate beach line inside `ck`.
        let luma = dot(albedo, vec3(0.299, 0.587, 0.114));
        let hi_wet = smoothstep(-0.04, 0.03, max(albedo.b, albedo.g * 0.94) - albedo.r * 0.88) * (1.0 - smoothstep(0.20, 0.42, luma));
        let sharp_shore = smoothstep(0.28, 0.72, wet * (0.62 + 0.55 * hi_wet));
        wet = mix(smoothstep(0.24, 0.78, wet), sharp_shore, ck * 0.65);
    }
    let n = normalize(in.normal);
    let to_eye = f.eye.xyz - in.world;
    let dist = length(to_eye);
    let v = to_eye / dist;

    let ndl = max(dot(n, sun), 0.0);
    let sun_col = sun_color(sun);
    var c: vec3<f32>;
    if f.look.w > 0.5 {
        // True-to-life afternoon & daylight Earth surface calibration:
        // Sentinel-2 satellite albedos have slightly compressed micro-contrast and muted greens/waters.
        // Restore natural chlorophyll greens, clean neutral urban stone/concrete, deep marine coastal water,
        // and clean sky-hemisphere shadow fill without adding an artificial yellow/olive afternoon cast.
        let sy = max(sun.y, 0.0);
        let aft = smoothstep(0.04, 0.18, sy) * smoothstep(0.76, 0.22, sy);
        let alb_luma = dot(albedo, vec3(0.2126, 0.7152, 0.0722));
        let green_mask = smoothstep(0.003, 0.055, albedo.g - max(albedo.r * 0.95, albedo.b * 0.96)) * (1.0 - wet);
        // Tame raw yellow/ochre cast (`R > B` + `G > B` on dry soil/concrete in Hyderabad, Dubai, Vegas, Phoenix)
        // toward clean natural stone/sand while enriching genuine foliage & coastal blues!
        let yellow_excess = smoothstep(0.015, 0.14, min(albedo.r, albedo.g * 1.06) - albedo.b * 1.12) * (1.0 - green_mask) * (1.0 - wet);
        var nat_albedo = mix(albedo, vec3(alb_luma * 1.01, alb_luma * 0.99, alb_luma * 1.04), yellow_excess * 0.42);
        let clean_luma = dot(nat_albedo, vec3(0.2126, 0.7152, 0.0722));
        nat_albedo = mix(vec3(clean_luma), nat_albedo, 1.06 + 0.14 * max(green_mask, wet));
        // Natural emerald-sage foliage clarity on parks, hills, and tree canopies:
        nat_albedo = mix(nat_albedo, nat_albedo * vec3(0.88, 1.10, 0.92), green_mask * 0.70);
        // Subtle midtone micro-contrast & afternoon grazing-angle exposure compensation:
        nat_albedo = max(nat_albedo, vec3(0.0)) * (1.03 + 0.14 * aft);

        let wrap_ndl = ndl * 0.86 + max((dot(n, sun) + 0.26) / 1.26, 0.0) * 0.20 * smoothstep(0.03, 0.24, sy);
        let sky_hemi = mix(vec3(0.32, 0.46, 0.68), vec3(0.35, 0.48, 0.66), aft);
        let ground_bounce = vec3(0.21, 0.22, 0.23) * (0.18 + 0.18 * aft);
        let amb = (sky_hemi * 0.52 + ground_bounce * 0.18) * mix(0.78, 1.04, f.air.x);
        let land_sun = mix(sun_col, vec3(1.0, 0.99, 0.97), 0.42 * aft);
        c = nat_albedo * (wrap_ndl * land_sun * (1.58 + 0.18 * aft) * f.air.x + amb) * (1.0 - night);
    } else {
        // weather.ts sun: an overcast day's sunlight is 0.6 of a clear one's, and its shade greyer.
        c = albedo * (ndl * sun_col * 1.5 * f.air.x + vec3(0.32, 0.38, 0.48) * 0.5 * mix(0.8, 1.0, f.air.x)) * (1.0 - night);
    }
    var n_wat = n;
    var wave_sparkle = 1.0;
    if f.look.w > 0.5 && wet > 0.01 {
        let w_fade = (1.0 - smoothstep(6000.0, 48000.0, dist)) * wet;
        let w_uv1 = in.world.xz * 0.018 + vec2(f.extra.y * 0.075, f.extra.y * 0.028);
        let w_uv2 = in.world.xz * 0.052 - vec2(f.extra.y * 0.11, f.extra.y * 0.048);
        let n1 = vnoise(w_uv1);
        let n2 = vnoise(w_uv2);
        let wx = (n1 - 0.5) * 0.075 + (n2 - 0.5) * 0.048;
        let wz = (vnoise(w_uv1 + vec2(5.3, 2.7)) - 0.5) * 0.075 + (vnoise(w_uv2 + vec2(1.9, 8.1)) - 0.5) * 0.048;
        n_wat = normalize(n + vec3(wx, 0.0, wz) * w_fade);
        wave_sparkle = mix(1.0, 0.35 + 1.15 * smoothstep(0.36, 0.80, 0.55 * n1 + 0.45 * n2), w_fade);
    }
    c += sun_col * pow(max(dot(reflect(-sun, n_wat), v), 0.0), 120.0) * wet * 2.0 * (1.0 - night);
    // Past aero-3: water takes the sky at a glance (Schlick, F0 0.02) and a wide wind-roughened glint.
    let fres = (0.02 + 0.98 * pow(1.0 - max(dot(n_wat, v), 0.0), 5.0)) * wet * f.look.w;
    c = mix(c, sky(reflect(-v, n_wat)), fres * 0.8);
    c += sun_col * pow(max(dot(reflect(-sun, n_wat), v), 0.0), 18.0) * wet * 0.35 * (1.0 - night) * f.look.w;
    // Moonlight water reflection ("moon road" / mangata): slender shimmering silver-blue glitter path
    // directly beneath the moon while keeping the surrounding night ocean deep dark midnight water!
    if f.look.w > 0.5 && wet > 0.01 && f.moon.w > 0.01 && f.moon.y > 0.005 {
        let m_dir = normalize(f.moon.xyz);
        let r_moon = max(dot(reflect(-m_dir, n_wat), v), 0.0);
        let glitter_core = pow(r_moon, 420.0) * 0.78 * wave_sparkle;
        let glitter_path = pow(r_moon, 78.0) * 0.105 * (0.55 + 0.45 * wave_sparkle) + pow(r_moon, 22.0) * 0.016;
        let moon_vis = wet * f.moon.w * (0.15 + 0.85 * night) * (1.0 - 0.85 * f.air.z);
        c += vec3(0.84, 0.91, 1.05) * (glitter_core + glitter_path) * moon_vis;
    }
    // Night: aero-3's nightGround (maps.ts), in the shader instead of baked at boot. Raw VIIRS
    // over a city is mid-bright almost everywhere, so the knee sits at 0.35..0.75: a faint
    // amber carpet (GLOW 0.12) and the real ground showing warm where a district is lit (REVEAL 0.3).
    // nightGround sums canvas bytes (display space) and Babylon decodes the emissive texture from
    // sRGB, so the sum is built in display space and decoded here; linear, it lit every field.
    let k = smoothstep(0.35, 0.75, lamp) * (0.25 + 0.6 * lamp * lamp) * 0.12;
    let lit = smoothstep(0.3, 0.8, lamp) * 0.3;
    // Road glow (maps.ts ROAD_GLOW 0.35): sodium on the asphalt of a lit district's streets,
    // broken by noise in cells of 12 lights pixels (about 430 m) so the streets glow in patches,
    // the way sodium pools do. ponytail: the shader's noise, not maps.ts noise2: the patches differ.
    let road_noise = smoothstep(0.3, 0.65, vnoise(in.world.xz / 430.0));
    let r = road * smoothstep(0.3, 0.6, lamp) * road_noise * 0.35;
    let disp = vec3(1.0, 150.0 / 255.0, 60.0 / 255.0) * k + vec3(1.0, 165.0 / 255.0, 70.0 / 255.0) * r + pow(albedo, vec3(1.0 / 2.2)) * vec3(1.0, 0.8, 0.6) * lit;
    // The brighter city (look.w 1) keeps 0.12 of it: VIIRS is ~600 m a pixel and reads 0.9+ over
    // the whole near patch, fields too, so no knee can find the districts; the lamps and lit rooms
    // carry the city instead (aero-1's lesson: soft VIIRS lit whole districts as one amber soak).
    c += pow(min(disp, vec3(1.0)), vec3(2.2)) * f.look.z * mix(1.0, 0.06, f.look.w);
    // Past aero-3 (off under --look aero3): lamplight on the ground of a lit district. Green is the
    // street density (terrain.rs road_alpha): the real ground shows warm where streets are dense,
    // over a faint sodium wash, so a city reads as lit neighbourhoods and not as wire on black.
    let district = smoothstep(0.05, 0.9, night_px.g);
    let spill = pow(albedo, vec3(1.0 / 2.2)) * vec3(1.0, 0.84, 0.66) * district * (DISTRICT_REVEAL * 0.86) + vec3(1.0, 0.68, 0.38) * district * (DISTRICT_WASH * 0.82);
    c += pow(min(spill, vec3(1.0)), vec3(2.2)) * f.look.z * f.look.w;
    // Moonlight (lighting.ts moonlightAt, in up.w): a clear night's skyglow with no moon (0.25, the
    // constant this was), up to four times that under a full, high moon.
    // ponytail: a flat fill, not a light from the moon's side: no moonlit slopes.
    // The brighter city (look.w 1) keeps a little of it: night is the lamps, not a dusk-lit ground.
    c += albedo * vec3(0.05, 0.06, 0.09) * f.up.w * night * mix(1.0, 0.08, f.look.w);

    let fid_g = i32(round(f.fx.x));
    let pol_boost = select(1.0, 1.28, f.look.w > 0.5 && fid_g == 1);
    let clarity = select(1.0, clamp(f.fx.y, 0.35, 2.0) * pol_boost, f.look.w > 0.5);
    let fog_scale = f.look.y * mix(1.0, 2.15 * clarity, f.look.w);
    let fog = 1.0 - exp(-dist / fog_scale);
    // Keep near & mid ground (< 22 km) crisp and naturally coloured (avoiding milky horizon scatter over nearby terrain),
    // then transition smoothly into true Rayleigh aerial perspective toward the distant horizon!
    let near_clear = select(1.0, mix(0.22, 1.0, smoothstep(9000.0, 44000.0, dist)), f.look.w > 0.5);
    let ray_horizon = normalize(vec3(-v.x, max(-v.y, 0.055), -v.z));
    let fog_col = select(sky(-v), mix(sky(ray_horizon), sky(-v), smoothstep(26000.0, 72000.0, dist)), f.look.w > 0.5);
    c = mix(c, fog_col, fog * 0.88 * near_clear);
    return vec4(tone(c), 1.0);
}

// Clouds: aero-3's sprite cards. One instance per puff; four corners as a strip, faced to the
// camera along its right and up and rolled by the card's angle, as Babylon's sprite shader does.
@group(1) @binding(5) var sheet: texture_2d<f32>;
@group(1) @binding(6) var sheet_samp: sampler;

struct CloudOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, @location(2) air: vec4<f32>, @location(3) up: f32 };

@vertex
fn cloud_vs(@builtin(vertex_index) i: u32, @location(0) pos: vec3<f32>, @location(1) angle: f32,
            @location(2) size: vec2<f32>, @location(3) u: vec2<f32>, @location(4) color: vec4<f32>) -> CloudOut {
    let corner = vec2(f32(i & 1u), f32(i >> 1u));
    let c = (corner - 0.5) * size;
    let s = sin(angle);
    let k = cos(angle);
    let off = vec2(c.x * k - c.y * s, c.x * s + c.y * k);
    let world = pos + f.right.xyz * off.x + f.up.xyz * off.y;
    // Past aero-3 (look.w): the air between the eye and the card, so a far card sinks into the sky
    // it stands against and no longer reads as a grey smudge; and which way is up on the rolled card.
    let to = pos - f.eye.xyz;
    let d = length(to);
    let air = vec4(sky(to / d), (1.0 - exp(-d / 140000.0)) * 0.6 * f.look.w);
    return CloudOut(f.view_proj * vec4(world, 1.0), vec2(u.x + corner.x * u.y, mix(0.99, 0.01, corner.y)), color, air, off.y / max(size.y, 1.0) + 0.5);
}

@fragment
fn cloud_fs(in: CloudOut) -> @location(0) vec4<f32> {
    let t = textureSample(sheet, sheet_samp, in.uv);
    // Babylon's sprite colours are display values; the surface is sRGB, so take them to linear.
    var c = pow(in.color.rgb * t.rgb, vec3(2.2));
    // A lit crown over a shaded, bluer base, where the puff is thick (its alpha).
    let body = mix(vec3(0.72, 0.76, 0.86), vec3(1.14), smoothstep(0.14, 0.84, in.up));
    c *= mix(vec3(1.0), body, t.a * f.look.w);
    c = mix(c, in.air.rgb, in.air.a);
    if f.look.w > 0.5 {
        let exp_gain = clamp(f.grade.x, 0.45, 2.0);
        c = apply_optical_grade(clamp(c * exp_gain, vec3(0.0), vec3(1.0)), 1.0 - f.sun.w);
    }
    return vec4(c, in.color.a * t.a);
}

// Buildings: aero-3's white model city (buildings.ts). Babylon draws them with a PBR material;
// this is lambert with the same textures: the facade relief bends the normal, the occlusion ramp
// darkens each wall toward the street, and at night the lit rooms glow.
@group(1) @binding(7) var rooms: texture_2d<f32>;
@group(1) @binding(8) var relief: texture_2d<f32>;
@group(1) @binding(9) var ao_ramp: texture_2d<f32>;
@group(1) @binding(10) var wrap_samp: sampler;
@group(1) @binding(11) var clamp_samp: sampler;

struct BuildingOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) uv2: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) @interpolate(flat) tint: vec3<f32>,
};

// Past aero-3: a colour for each building's walls and another for its roof, picked from the grey
// shade the mesh already carries (a roof's is its walls' x 0.88, so one building, one pick).
// ponytail: no window grid by day. A 3 m window is under a pixel from the orbit (about 6 m a
// pixel at 9 km), so colour is what reads; draw glass if the flight ever comes in low.
fn facade_tint(color: vec3<f32>, roof: bool) -> vec3<f32> {
    let s = select(color.r, color.r / 0.88, roof);
    let h = fract(s * 57.0);
    let k = fract(s * 131.0);
    if roof {
        // Pale membrane, grey gravel, terracotta, dark felt.
        if h < 0.3 { return vec3(0.95, 0.95, 0.93); }
        if h < 0.65 { return vec3(0.62, 0.62, 0.6) * (0.85 + 0.3 * k); }
        if h < 0.8 { return vec3(0.75, 0.45, 0.34); }
        return vec3(0.34, 0.35, 0.37);
    }
    // Architectural concrete, travertine limestone, crisp white facade, warm terracotta brick, cool curtain-wall glass (no yellow!).
    if h < 0.30 { return vec3(0.80, 0.80, 0.79) * (0.86 + 0.28 * k); }
    if h < 0.55 { return vec3(0.89, 0.87, 0.84); }
    if h < 0.75 { return vec3(0.98, 0.98, 0.97); }
    if h < 0.87 { return vec3(0.74, 0.52, 0.44); }
    return vec3(0.46, 0.57, 0.70);
}

@vertex
fn building_vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>,
               @location(3) uv2: vec2<f32>, @location(4) color: vec4<f32>) -> BuildingOut {
    var tint = vec3(1.0);
    if f.eye.w > 0.5 { tint = facade_tint(color.rgb, normal.y > 0.5); }
    return BuildingOut(f.view_proj * vec4(pos, 1.0), pos, normal, uv, uv2, color, tint);
}

@fragment
fn building_fs(in: BuildingOut) -> @location(0) vec4<f32> {
    let sun = f.sun.xyz;
    let night = f.sun.w;
    let n0 = normalize(in.normal);
    // The relief's tangent frame: along the wall and up it; a roof takes x and z.
    let t = select(normalize(cross(vec3(0.0, 1.0, 0.0), n0)), vec3(1.0, 0.0, 0.0), abs(n0.y) > 0.9);
    let m = textureSample(relief, wrap_samp, in.uv).xyz * 2.0 - 1.0;
    let n = normalize(mix(n0, normalize(t * m.x + cross(n0, t) * m.y + n0 * m.z), 0.8));
    let occl = textureSample(ao_ramp, clamp_samp, in.uv2).r;
    let to_eye = f.eye.xyz - in.world;
    let dist = length(to_eye);
    var albedo = 0.8 * in.color.rgb * in.tint;
    // Inside the sharper imagery's square a building wears the satellite's colour for its own
    // plot: the roof takes it as is, the walls take it half mixed with their own colour.
    // Level 1 (38 m a texel): one colour a roof, and no shimmer from the image's fine grain.
    let cu = (vec2(in.world.x, -in.world.z) - f.close.xy) * f.close.z;
    let du = (vec2(in.world.x, -in.world.z) - f.detail.xy) * f.detail.z;
    let is_wall = abs(n0.y) < 0.5;
    let h_m = select(12.0, in.uv2.x * 250.0, f.look.w > 0.5);
    let glass_tower = smoothstep(34.0, 72.0, h_m) * f.look.w;
    if f.eye.w > 0.5 && f.detail.w > 0.5 && all(du > vec2(0.0)) && all(du < vec2(1.0)) {
        let raw_seen = textureSampleLevel(detail_img, wrap_samp, du, 2.0).rgb;
        let seen_l = dot(raw_seen, vec3(0.2126, 0.7152, 0.0722));
        let seen = mix(raw_seen, vec3(seen_l, seen_l, seen_l * 1.03), 0.45);
        albedo = mix(mix(albedo * 1.06, seen * 1.08, 0.22), mix(albedo, seen, 0.12 * (1.0 - glass_tower * 0.7)), f32(is_wall));
    } else if f.eye.w > 0.5 && f.close.w > 0.5 && all(cu > vec2(0.0)) && all(cu < vec2(1.0)) {
        let raw_seen = textureSampleLevel(close_img, wrap_samp, cu, 1.0).rgb;
        let seen_l = dot(raw_seen, vec3(0.2126, 0.7152, 0.0722));
        // Neutralise yellow soil tint and blend lightly (24% roof, 14% wall) so architectural 3D roofs
        // and sunlit facades stand out crisply from the street grid instead of camouflaging into the ground!
        let seen = mix(raw_seen, vec3(seen_l * 1.0, seen_l * 1.0, seen_l * 1.03), 0.48);
        albedo = mix(mix(albedo * 1.06, seen * 1.08, 0.24), mix(albedo, seen, 0.14 * (1.0 - glass_tower * 0.7)), f32(is_wall));
    }
    // Architectural curtain-wall glass palette, floor-spandrel grid & Fresnel sky reflection on tall towers (>= 34 m):
    if glass_tower > 0.01 && is_wall {
        let pick = fract(in.color.r * 97.0);
        var glass_col = vec3(0.38, 0.52, 0.68); // Sapphire-steel curtain wall
        if pick < 0.28 {
            glass_col = vec3(0.66, 0.72, 0.78); // Platinum-silver metallic glass
        } else if pick < 0.52 {
            glass_col = vec3(0.56, 0.54, 0.50); // Champagne-bronze architectural tower
        } else if pick < 0.74 {
            glass_col = vec3(0.30, 0.49, 0.56); // Emerald-cyan curtain wall
        }
        // Subtle 3.6 m floor spandrel bands + 4.5 m vertical structural mullions (faded cleanly with distance):
        let band_fade = (1.0 - smoothstep(4500.0, 14500.0, dist)) * glass_tower;
        let spandrel = smoothstep(0.72, 0.94, fract(in.world.y / 3.6));
        let mullion = smoothstep(0.76, 0.95, fract((in.world.x + in.world.z) / 4.5));
        let frame_mod = 1.0 - (0.16 * spandrel + 0.09 * mullion) * band_fade;
        albedo = mix(albedo, glass_col * frame_mod, glass_tower * 0.72);
    }
    let sun_gain = select(1.5, 1.65, f.look.w > 0.5);
    let amb_gain = select(0.5, 0.42, f.look.w > 0.5);
    var c = albedo * (max(dot(n, sun), 0.0) * sun_color(sun) * sun_gain * f.air.x + vec3(0.32, 0.38, 0.48) * amb_gain * mix(0.8, 1.0, f.air.x)) * occl * (1.0 - night);
    if glass_tower > 0.01 && is_wall {
        let v_dir = to_eye / max(dist, 1.0);
        let fres_g = (0.08 + 0.52 * pow(1.0 - max(dot(n, v_dir), 0.0), 3.0)) * glass_tower;
        let refl_dir = reflect(-v_dir, n);
        let sky_refl = sky(normalize(vec3(refl_dir.x, max(refl_dir.y, 0.06), refl_dir.z)));
        let sun_spec = sun_color(sun) * pow(max(dot(reflect(-sun, n), v_dir), 0.0), 36.0) * 0.65 * f.air.x;
        c += (sky_refl * 0.42 + sun_spec) * fres_g * (1.0 - night * 0.75);
        // Illuminated architectural skyline crown band on iconic towers (>= 82 m) at dusk & night:
        let crown_band = smoothstep(82.0, 130.0, h_m) * smoothstep(0.91, 0.985, in.uv2.y);
        if crown_band > 0.01 {
            let crown_tint = select(vec3(1.0, 0.84, 0.56), vec3(0.72, 0.88, 1.0), fract(in.color.r * 43.0) > 0.55);
            c += crown_tint * crown_band * f.look.z * 1.65;
        }
    }
    c += textureSample(rooms, wrap_samp, in.uv).rgb * f.look.z * mix(1.0, 2.5, f.look.w);
    // Moonlight, the ground's share (up.w): aero-3's moon is one light on every mesh. The brighter
    // city (look.w 1) keeps unlit ground and walls darker, as aero-1's dark void.
    c += albedo * vec3(0.05, 0.06, 0.09) * f.up.w * night * mix(1.0, 0.35, f.look.w);
    let b_pol = select(1.0, 1.25, f.look.w > 0.5 && i32(round(f.fx.x)) == 1);
    let b_clar = select(1.0, clamp(f.fx.y, 0.35, 2.0) * b_pol, f.look.w > 0.5);
    let fog = 1.0 - exp(-dist / (f.look.y * mix(1.0, 1.75 * b_clar, f.look.w)));
    let b_near = select(1.0, mix(0.35, 1.0, smoothstep(7000.0, 32000.0, dist)), f.look.w > 0.5);
    let b_ray = select(-to_eye / dist, normalize(vec3(-to_eye.x, max(-to_eye.y, dist * 0.045), -to_eye.z)), f.look.w > 0.5);
    c = mix(c, sky(b_ray), fog * 0.9 * b_near);
    return vec4(tone(c), 1.0);
}

// Lamps: aero-3's lights.ts point cloud. Babylon draws 3 px GL points; here each is a 3 px quad,
// a soft disc, additive, dimming and reddening with distance and twinkling at its own rate.
struct LampOut { @builtin(position) pos: vec4<f32>, @location(0) corner: vec2<f32>, @location(1) color: vec3<f32> };

fn lamp_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453);
}

@vertex
fn lamp_vs(@builtin(vertex_index) i: u32, @location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> LampOut {
    let corner = vec2(f32(i & 1u), f32(i >> 1u));
    let clip = f.view_proj * vec4(pos, 1.0);
    let size = (corner * 2.0 - 1.0) * 3.0 / f.screen.xy * clip.w; // 3 px across, as gl_PointSize = 3
    let h = lamp_hash(floor(pos.xz));
    let far = 1.0 / (1.0 + pow(distance(pos, f.eye.xyz) / 18000.0, 2.0));
    let twinkle = 0.92 + 0.08 * sin(f.screen.z * (0.4 + 1.2 * h) + h * 6.2832);
    // Haze dims distant lights and reddens them; colour.a picks the group's gain (lights.ts).
    let hazed = mix(color.rgb * vec3(1.0, 0.72, 0.45), color.rgb, far);
    let group = select(select(f.groups.z, f.groups.y, color.a < 2.5), f.groups.x, color.a < 1.5);
    return LampOut(vec4(clip.xy + size, clip.zw), corner, hazed * far * twinkle * group);
}

@fragment
fn lamp_fs(in: LampOut) -> @location(0) vec4<f32> {
    let r = length(in.corner - 0.5) * 2.0;
    let c = in.color * f.screen.w * 1.7 * (1.0 - smoothstep(0.2, 1.0, r));
    // ponytail: Babylon adds these as display values; added as linear here they read about as bright
    // on the dark ground they land on (linearising first would shrink a 0.2 glow to 0.03).
    return vec4(c, 1.0);
}

// ---- Trees: trees.ts, billboard quads where the imagery says vegetation ----
struct TreeOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) world: vec3<f32>,
};

@vertex
fn tree_vs(@builtin(vertex_index) i: u32, @location(0) pos: vec3<f32>, @location(1) size: vec2<f32>,
           @location(2) color: vec4<f32>) -> TreeOut {
    // Billboard quad: four corners as a strip, faced to the camera along its right and up.
    let corner = vec2(f32(i & 1u), f32(i >> 1u));
    let off = (corner - vec2(0.5, 0.0)) * size;
    let world = pos + f.right.xyz * off.x + f.up.xyz * off.y;
    return TreeOut(f.view_proj * vec4(world, 1.0), color.rgb, world);
}

@fragment
fn tree_fs(in: TreeOut) -> @location(0) vec4<f32> {
    let sun = f.sun.xyz;
    let night = f.sun.w;
    // Simple lambert-ish lighting: half-lit by the sky in shade, the crown takes the sun.
    let sky_light = vec3(0.32, 0.38, 0.48) * 0.5;
    var c = in.color * (sun_color(sun) * max(sun.y, 0.0) * 0.6 * f.air.x + sky_light * mix(0.8, 1.0, f.air.x)) * (1.0 - night);
    // At night, trees are dark shapes against the city's glow.
    c += in.color * vec3(0.02, 0.025, 0.03) * 0.3 * night;
    // Fog toward the horizon.
    let v = normalize(in.world - f.eye.xyz);
    let dist = length(in.world - f.eye.xyz);
    let fid_g = i32(round(f.fx.x));
    let pol_boost = select(1.0, 1.28, f.look.w > 0.5 && fid_g == 1);
    let clarity = select(1.0, clamp(f.fx.y, 0.35, 2.0) * pol_boost, f.look.w > 0.5);
    let fog_scale = f.look.y * mix(1.0, 2.15 * clarity, f.look.w);
    let fog = 1.0 - exp(-dist / fog_scale);
    // Keep near & mid ground (< 22 km) crisp and naturally coloured (avoiding milky horizon scatter over nearby terrain),
    // then transition smoothly into true Rayleigh aerial perspective toward the distant horizon!
    let near_clear = select(1.0, mix(0.22, 1.0, smoothstep(9000.0, 44000.0, dist)), f.look.w > 0.5);
    let ray_horizon = normalize(vec3(-v.x, max(-v.y, 0.055), -v.z));
    let fog_col = select(sky(-v), mix(sky(ray_horizon), sky(-v), smoothstep(26000.0, 72000.0, dist)), f.look.w > 0.5);
    c = mix(c, fog_col, fog * 0.88 * near_clear);
    return vec4(tone(c), 1.0);
}

// ---- Stars: stars.ts updateParticle, equatorial to east/up/north by the hour angle, 800 km out ----
struct StarOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn star_vs(@builtin(vertex_index) i: u32, @location(0) ra_dec: vec2<f32>, @location(1) color: vec3<f32>) -> StarOut {
    let h = f.sky.y - ra_dec.x;
    let d = ra_dec.y;
    let lat = f.sky.x;
    let east = -cos(d) * sin(h);
    let north = sin(d) * cos(lat) - cos(d) * cos(h) * sin(lat);
    let up = sin(d) * sin(lat) + cos(d) * cos(h) * cos(lat);
    let clip = f.view_proj * vec4(f.eye.xyz + vec3(east, up, north) * 800000.0, 1.0);
    let corner = vec2(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
    let lum = max(color.r, max(color.g, color.b));
    let px = mix(2.0, 2.5 + 3.4 * clamp(lum, 0.0, 1.0), f.look.w);
    // Gentle atmospheric twinkle (stronger near the horizon, attenuated under heavy overcast).
    let seed = fract(sin(ra_dec.x * 127.1 + ra_dec.y * 311.7) * 43758.5453);
    let horizon_fade = mix(1.0, smoothstep(0.005, 0.10, up) * (1.0 - 0.85 * f.air.z), f.look.w);
    let tw_amp = (0.10 + 0.22 * (1.0 - clamp(up, 0.0, 1.0))) * f.look.w;
    let twinkle = 1.0 - tw_amp * 0.5 + tw_amp * sin(f.screen.z * (1.4 + 2.6 * seed) + seed * 6.2832);
    return StarOut(vec4(clip.xy + corner * px / f.screen.xy * clip.w, clip.zw), color * f.sky.z * horizon_fade * twinkle, corner);
}

@fragment
fn star_fs(in: StarOut) -> @location(0) vec4<f32> {
    if f.look.w < 0.5 {
        // Babylon adds display values; linearised, so over the dark sky they land as aero-3's.
        return vec4(pow(in.color, vec3(2.2)), 1.0);
    }
    // Crisp bright starlight core + soft airy halo so constellations and the 9,000 Milky Way
    // stardust grains sparkle clearly across a dark cabin sky without looking oversized.
    let r = length(in.uv);
    if r > 1.0 { discard; }
    let shape = exp(-r * r * 4.2) * 1.15 + 0.32 * (1.0 - r);
    return vec4(pow(max(in.color, vec3(0.0)), vec3(1.08)) * 5.2 * shape, 1.0);
}

// ---- City haze: haze.ts, an emissive texture at its level, added (ALPHA_ONEONE) ----
@group(1) @binding(12) var haze_map: texture_2d<f32>;
@group(1) @binding(13) var haze_samp: sampler;

struct HazeOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn haze_vs(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>) -> HazeOut {
    return HazeOut(f.view_proj * vec4(pos, 1.0), uv);
}

@fragment
fn haze_fs(in: HazeOut) -> @location(0) vec4<f32> {
    // Linearised, unlike the lamps' 3 px dots: a whole sheet added as display values read ~3x too bright.
    let rim = min(min(in.uv.x, 1.0 - in.uv.x), min(in.uv.y, 1.0 - in.uv.y));
    let edge = select(1.0, smoothstep(0.0, 0.14, rim), f.look.w > 0.5);
    return vec4(pow(textureSample(haze_map, haze_samp, in.uv).rgb * f.sky.w, vec3(2.2)) * edge, 1.0);
}

// ---- Wing: wing.ts, aero-2's 737 wing on the airframe; lambert as the buildings, its own night fill ----
struct WingOut { @builtin(position) pos: vec4<f32>, @location(0) normal: vec3<f32>, @location(1) color: vec4<f32>, @location(2) world: vec3<f32> };

@vertex
fn wing_vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) color: vec4<f32>) -> WingOut {
    // The mount mirrors a left window's wing; a mirror is its own inverse transpose, so normals take it too.
    let world = f.wing * vec4(pos, 1.0);
    return WingOut(f.view_proj * world, (f.wing * vec4(normal, 0.0)).xyz, color, world.xyz);
}

@fragment
fn wing_fs(in: WingOut) -> @location(0) vec4<f32> {
    // The strobe and the nav light: unlit (StandardMaterial disableLighting), display colours.
    if in.color.a > 1.5 {
        if f.wing_light.w < 0.5 { discard; }
        return vec4(1.0);
    }
    if in.color.a > 0.5 {
        return vec4(pow(f.wing_light.rgb, vec3(2.2)), 1.0);
    }
    let sun = f.sun.xyz;
    let night = f.sun.w;
    let n = normalize(in.normal);
    // Babylon's rough (0.9) PBR takes the sun softer than the buildings' lambert: 0.6, matched by eye
    // to aero-3's noon smoke shot (a light grey wing, not a white one).
    var c = in.color.rgb * (max(dot(n, sun), 0.0) * sun_color(sun) * 0.6 * f.air.x + vec3(0.32, 0.38, 0.48) * 0.5 * mix(0.8, 1.0, f.air.x)) * (1.0 - night);
    // wing.ts: at night a faint cool fill, as moonlight and the cabin's spill catch the near metal.
    c += in.color.rgb * vec3(0.05, 0.06, 0.09) * 0.3 * night;
    // Past aero-3 (off under --look aero3): the sun glancing off the painted metal, and the tip
    // lamps washing the skin near them, the strobe flashing it white.
    let v = normalize(f.eye.xyz - in.world);
    let glint = pow(max(dot(reflect(-sun, n), v), 0.0), 40.0) * 0.6 * (1.0 - night);
    let wash = in.color.a * in.color.a * 0.5;
    c += (sun_color(sun) * glint + in.color.rgb * (pow(f.wing_light.rgb, vec3(2.2)) * wash * night + vec3(f.wing_light.w * wash * 2.0))) * f.look.w;
    return vec4(tone(c), 1.0);
}

// ---- Cabin: the blind (drag it down to depart) and the tap clock, over everything ----
fn seg_box(p: vec2<f32>, c: vec2<f32>, h: vec2<f32>) -> f32 {
    let d = abs(p - c) - h;
    return 1.0 - smoothstep(-0.02, 0.02, max(d.x, d.y));
}

// One seven-segment digit in a 1 x 2 box (y down).
fn digit(p: vec2<f32>, n: i32) -> f32 {
    // Bits a..g: top, top right, bottom right, bottom, bottom left, top left, middle.
    var mask = 0x3F;
    switch n {
        case 1 { mask = 0x06; } case 2 { mask = 0x5B; } case 3 { mask = 0x4F; } case 4 { mask = 0x66; }
        case 5 { mask = 0x6D; } case 6 { mask = 0x7D; } case 7 { mask = 0x07; } case 8 { mask = 0x7F; }
        case 9 { mask = 0x6F; } default {}
    }
    let w = vec2(0.3, 0.07);
    let t = vec2(0.07, 0.33);
    var c = seg_box(p, vec2(0.5, 0.1), w) * f32(mask & 1);
    c += seg_box(p, vec2(0.9, 0.55), t) * f32((mask >> 1) & 1);
    c += seg_box(p, vec2(0.9, 1.45), t) * f32((mask >> 2) & 1);
    c += seg_box(p, vec2(0.5, 1.9), w) * f32((mask >> 3) & 1);
    c += seg_box(p, vec2(0.1, 1.45), t) * f32((mask >> 4) & 1);
    c += seg_box(p, vec2(0.1, 0.55), t) * f32((mask >> 5) & 1);
    c += seg_box(p, vec2(0.5, 1.0), w) * f32((mask >> 6) & 1);
    return min(c, 1.0);
}

// A 5x5 pixel face for the place's name on the blind: bit (row * 5 + col), row 0 on top. Codes 1..26 are A..Z.
fn glyph(code: i32) -> u32 {
    switch code {
        case 1 { return 18415150u; } // A
        case 2 { return 16301615u; } // B
        case 3 { return 31491134u; } // C
        case 4 { return 16303663u; } // D
        case 5 { return 32554047u; } // E
        case 6 { return 1096767u; } // F
        case 7 { return 32039998u; } // G
        case 8 { return 18415153u; } // H
        case 9 { return 32641183u; } // I
        case 10 { return 6594844u; } // J
        case 11 { return 18128177u; } // K
        case 12 { return 32539681u; } // L
        case 13 { return 18405233u; } // M
        case 14 { return 18667121u; } // N
        case 15 { return 15255086u; } // O
        case 16 { return 1097263u; } // P
        case 17 { return 23385646u; } // Q
        case 18 { return 18136623u; } // R
        case 19 { return 16267326u; } // S
        case 20 { return 4329631u; } // T
        case 21 { return 15255089u; } // U
        case 22 { return 4539953u; } // V
        case 23 { return 18732593u; } // W
        case 24 { return 18157905u; } // X
        case 25 { return 4329809u; } // Y
        case 26 { return 32575775u; } // Z
        default { return 0u; }
    }
}

// The label's ink at `p`, in the face's pixels (a letter every 6 across, 5 tall), 16 letters.
fn label_ink(p: vec2<f32>, origin: bool) -> f32 {
    let i = i32(floor(p.x / 6.0));
    let c = vec2<i32>(i32(floor(p.x)) - i * 6, i32(floor(p.y)));
    if p.x < 0.0 || i > 15 || c.x > 4 || c.y < 0 || c.y > 4 { return 0.0; }
    var code = f.label[i / 4][i % 4];
    if origin { code = f.origin[i / 4][i % 4]; }
    return f32((glyph(i32(code)) >> u32(c.y * 5 + c.x)) & 1u);
}

// Returns (mid_x_in_glyph_px, total_span_in_glyph_px) for the non-space letters of `label` or `origin`.
fn label_box(origin: bool) -> vec2<f32> {
    var lo = 15;
    var hi = 0;
    var any = false;
    for (var i = 0; i < 16; i++) {
        var code = f.label[i / 4][i % 4];
        if origin { code = f.origin[i / 4][i % 4]; }
        if code > 0.0 {
            lo = min(lo, i);
            hi = max(hi, i);
            any = true;
        }
    }
    if !any { return vec2(47.5, 6.0); }
    let span = f32(max(hi - lo + 1, 1)) * 6.0 - 1.0;
    return vec2(f32(lo + hi) * 3.0 + 2.5, span);
}

// Inside the heart curve (x^2 + y^2 - 1)^3 < x^2 y^3, y up, about 2.3 wide and 2 tall.
fn heart_in(p: vec2<f32>) -> bool {
    let y = p.y + 0.2;
    let k = p.x * p.x + y * y - 1.0;
    return k * k * k - p.x * p.x * y * y * y < 0.0;
}

fn qr_bit(row: i32, col: i32) -> bool {
    if row < 0 || row >= 29 || col < 0 || col >= 29 { return false; }
    let v = f.qr[row / 4];
    let r = row % 4;
    var word = v.x;
    if r == 1 { word = v.y; }
    if r == 2 { word = v.z; }
    if r == 3 { word = v.w; }
    return ((word >> u32(col)) & 1u) != 0u;
}

@fragment
fn cabin_fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // Scannable /admin QR card in the bottom-right corner (press Q or hold glass 4s; shown 12s at boot).
    if f.qr[7].y != 0u {
        let side = clamp(f.screen.y * 0.23, 168.0, 276.0);
        let margin = f.screen.y * 0.065;
        let cmin = f.screen.xy - vec2(side + margin, side + margin);
        let center = cmin + vec2(side * 0.5);
        let d_box = abs(pos.xy - center) - vec2(side * 0.5 - 12.0);
        let sd = length(max(d_box, vec2(0.0))) + min(max(d_box.x, d_box.y), 0.0) - 12.0;
        if sd <= 1.5 {
            let uv = (pos.xy - cmin) / side * 37.0; // 29 modules + 4-module quiet zone on each side
            let gx = i32(floor(uv.x)) - 4;
            let gy = i32(floor(uv.y)) - 4;
            let ink = select(vec3(0.95, 0.96, 0.98), vec3(0.04, 0.05, 0.08), qr_bit(gy, gx));
            let aa = 1.0 - smoothstep(-0.5, 1.2, sd);
            return vec4(pow(ink, vec3(2.2)), aa * 0.96);
        }
    }
    let edge = f.ui.x * f.screen.y;
    let e = (pos.xy / f.screen.xy - 0.5) * 2.0;
    if pos.y < edge {
        // A plain cabin blind: warm plastic, faint ribs, a darker lip with its handle at the bottom.
        let rib = 0.96 + 0.04 * sin(pos.y * 0.35);
        let lip = smoothstep(edge - 26.0, edge - 20.0, pos.y);
        let grip = lip * (1.0 - smoothstep(60.0, 70.0, abs(pos.x - f.screen.x * 0.5)));
        // Past aero-3: subtle side-track recess shadow, top valance shade, and night ambient cabin dimming.
        let track_shade = 1.0 - smoothstep(0.88, 1.0, abs(e.x)) * 0.28 * f.look.w;
        let valance_shade = 1.0 - (1.0 - smoothstep(0.0, 28.0, pos.y)) * 0.16 * f.look.w;
        let cabin_light = mix(vec3(1.0), vec3(0.46, 0.48, 0.55), f.sun.w * 0.85 * f.look.w);
        var c = vec3(0.9, 0.9, 0.9) * rib * (1.0 - 0.2 * lip) * (1.0 - 0.3 * grip) * track_shade * valance_shade * cabin_light;
        // Where the wall is going, and the hour there, pressed into the blind once it is most of the way down.
        // One column on the pane's centre line, its middle at the blind's middle: the heart, the
        // origin (small, faint), a chevron, the destination (the largest thing), the hour.
        // Each name is centred on its own letters (label_mid), so an odd count sits true.
        let cx = f.screen.x * 0.5;
        let H = f.screen.y;
        let max_label_w = f.screen.x * 0.68;
        let lbox = label_box(false);
        let px = min(H * 0.016, max_label_w / max(lbox.y, 18.0));
        let q = vec2((pos.x - cx) / px + lbox.x, (pos.y - (edge - H * 0.47)) / px);
        let unit = min(H * 0.028, f.screen.x * 0.092);
        let d = (pos.xy - vec2(cx - 2.9 * unit, edge - H * 0.33)) / unit;
        let hh = i32(floor(f.ui.y)) % 24;
        let mm = i32(floor(fract(f.ui.y) * 60.0));
        var ink = label_ink(q, false);
        // Leaving one city for the next: the origin above, fainter, and a chevron down to the destination.
        let leaving = f.origin[0] + f.origin[1] + f.origin[2] + f.origin[3];
        if leaving.x + leaving.y + leaving.z + leaving.w > 0.0 {
            let obox = label_box(true);
            let opx = min(H * 0.009, max_label_w / max(obox.y, 18.0));
            ink += 0.5 * label_ink(vec2((pos.x - cx) / opx + obox.x, (pos.y - (edge - H * 0.60)) / opx), true);
            let v = (pos.xy - vec2(cx, edge - H * 0.525)) / opx;
            ink += 0.7 * step(abs(abs(v.x) - (3.0 - v.y)), 0.7) * step(0.0, v.y) * step(v.y, 3.0);
        }
        if d.x > -0.2 && d.x < 6.0 && d.y > -0.2 && d.y < 2.2 {
            ink += digit(d, hh / 10) + digit(d - vec2(1.4, 0.0), hh % 10) + digit(d - vec2(3.4, 0.0), mm / 10) + digit(d - vec2(4.8, 0.0), mm % 10);
            ink += seg_box(d, vec2(2.9, 0.65), vec2(0.08, 0.08)) + seg_box(d, vec2(2.9, 1.35), vec2(0.08, 0.08));
        }
        let shown = smoothstep(0.6, 0.9, f.ui.x);
        c *= 1.0 - 0.45 * min(ink, 1.0) * shown;
        // The airline's heart over the names: blue, red and yellow bands in a silver rim.
        // ponytail: drawn from a formula, an approximation; swap in the official artwork as a texture if the brand team minds.
        let hp = (pos.xy - vec2(f.screen.x * 0.5, edge - f.screen.y * 0.72)) / (f.screen.y * 0.05) * vec2(0.85, -1.0);
        if heart_in(hp) {
            // Inside a silver rim: blue, red and yellow bands, leaning.
            let band = hp.x * 0.95 - hp.y * 0.4;
            var hc = vec3(0.84, 0.08, 0.18);
            if band < -0.28 { hc = vec3(0.19, 0.29, 0.69); }
            if band > 0.3 { hc = vec3(1.0, 0.75, 0.15); }
            if !heart_in(hp * 1.16 + vec2(0.0, 0.02)) { hc = vec3(0.74, 0.76, 0.79); }
            c = mix(c, hc, shown);
        }
        return vec4(pow(c, vec3(2.2)), 1.0);
    }
    // Rain on the glass (weather.ts rain: 0.4 a shower, 1 overcast or storm): beads driven aft along
    // thin lanes by the airflow, each a bright head with a fading tail. aero-3 draws DOM beads.
    var rain = 0.0;
    if f.air.y > 0.0 {
        // Starboard window (`wing_light.g > wing_light.r`): nose is left, so airflow sweeps beads left -> right!
        // Port window (or `--look aero3`): nose is right, so airflow sweeps beads right -> left.
        let starboard_flow = f.look.w > 0.5 && f.wing_light.g > f.wing_light.r;
        let qx = select(pos.x, f.screen.x - pos.x, starboard_flow) / f.screen.y;
        let q = vec2(qx, pos.y / f.screen.y);
        let y = q.y * 130.0 + q.x * 9.0;
        let lane = floor(y);
        let h = hash2(vec2(lane, 3.0));
        let t = q.x * (6.0 + 5.0 * h) + f.screen.z * (1.2 + 2.0 * h) + h * 31.0;
        let k = hash2(vec2(lane, floor(t)));
        // Gusts: the rain comes in patches that sweep across the glass, heavy here and bare there.
        let gust = smoothstep(0.3, 0.75, vnoise(q * 1.7 + vec2(f.screen.z * 0.35, f.screen.z * 0.08)));
        let live = step(k, f.air.y * 0.09 * gust);
        // Each bead its own length: a short bright head, the tail thinning behind it.
        let along = (fract(t) - (1.0 - 0.25 - 0.6 * fract(k * 57.0))) / 0.25;
        let across = abs(fract(y) - 0.5);
        rain = live * (1.0 - smoothstep(0.1, 0.35, across)) * smoothstep(0.0, 1.0, along) * step(along, 1.0) * (0.15 + 0.45 * fract(k * 131.0));
    }
    // Past aero-3: Aero-1 sculpted aircraft window recess, night-reactive rim darkening,
    // subtle curved acrylic sheen, and soft blind cast shadow (gated on f.look.w so --look aero3 is untouched).
    // In Projection Surface mode (`f.qr[7].z != 0u`), strip the cabin bezel & acrylic sheen for borderless
    // architectural wall/ceiling projection with a soft 4.5% optical edge-blend feather.
    let proj_mode = f.qr[7].z != 0u;
    var vig = 0.0;
    var blind_shadow = 0.0;
    var sheen = 0.0;
    if proj_mode {
        let edge_d = max(abs(e.x), abs(e.y));
        vig = smoothstep(0.955, 1.0, edge_d) * 0.42 * f.look.w;
    } else {
        let aspect = f.screen.x / max(f.screen.y, 1.0);
        let p_win = vec2(e.x * aspect, e.y);
        let b_win = vec2(max(aspect - 0.24, 0.1), 0.76);
        let q_win = abs(p_win) - b_win;
        let r_sd = length(max(q_win, vec2(0.0))) + min(max(q_win.x, q_win.y), 0.0) - 0.24;
        let rim_depth = 0.40 + 0.24 * f.sun.w;
        let rim = smoothstep(-0.18, 0.02, r_sd) * rim_depth;
        let bezel = smoothstep(0.0, 0.055, r_sd) * 0.52;
        let corner = smoothstep(0.78, 1.48, length(e)) * (0.26 + 0.14 * f.sun.w);
        let vig_gain = clamp(f.fx.z, 0.0, 1.5);
        vig = clamp((1.0 - (1.0 - rim) * (1.0 - bezel) * (1.0 - corner)) * vig_gain, 0.0, 0.95) * f.look.w;
        blind_shadow = (1.0 - smoothstep(edge, edge + 28.0, pos.y)) * smoothstep(0.0, 12.0, edge) * 0.48 * f.look.w;
        let glass_in = 1.0 - smoothstep(-0.02, 0.03, r_sd);
        let sheen_band = max(exp(-pow((e.x * 0.65 + e.y * 0.85 + 0.58) * 2.4, 2.0)) - 0.015, 0.0);
        sheen = sheen_band * glass_in * (0.0045 + 0.0035 * f.sun.w) * f.look.w;
    }

    var clock_a = 0.0;
    if f.ui.z >= 0.5 {
        // HH:MM, solar, low on the glass.
        let unit = f.screen.y * 0.03;
        let p = (pos.xy - vec2(f.screen.x * 0.5 - 2.9 * unit, f.screen.y * 0.86)) / unit;
        if p.x >= -0.2 && p.x <= 6.0 && p.y >= -0.2 && p.y <= 2.2 {
            let hh = i32(floor(f.ui.y)) % 24;
            let mm = i32(floor(fract(f.ui.y) * 60.0));
            var ca = digit(p, hh / 10) + digit(p - vec2(1.4, 0.0), hh % 10);
            ca += digit(p - vec2(3.4, 0.0), mm / 10) + digit(p - vec2(4.8, 0.0), mm % 10);
            ca += seg_box(p, vec2(2.9, 0.65), vec2(0.08, 0.08)) + seg_box(p, vec2(2.9, 1.35), vec2(0.08, 0.08));
            clock_a = min(ca, 1.0) * 0.85;
        }
    }

    let dark = 1.0 - (1.0 - vig) * (1.0 - blind_shadow);
    let a = 1.0 - (1.0 - rain) * (1.0 - sheen) * (1.0 - dark) * (1.0 - clock_a);
    if a < 0.00004 { discard; }
    let rain_col = vec3(0.75, 0.8, 0.86) * (1.0 - 0.8 * f.sun.w) * rain;
    let sheen_col = vec3(0.82, 0.88, 0.96) * sheen;
    let clock_col = vec3(1.0) * clock_a;
    let rgb = rain_col + sheen_col * (1.0 - clock_a) + clock_col;
    return vec4(rgb / a, a);
}

// The post pass (night only; main.rs Post): the scene's bright parts shrunk to a quarter, blurred
// across and down, then added back over the scene with the night's grade. `imagery` is the
// pass's source; in the compose it is the scene and `lights` is the glow.
fn post_uv(ndc: vec2<f32>) -> vec2<f32> { return ndc * vec2(0.5, -0.5) + 0.5; }

@fragment
fn bright_fs(in: SkyOut) -> @location(0) vec4<f32> {
    let uv = post_uv(in.ndc);
    let d = 1.0 / vec2<f32>(textureDimensions(imagery));
    var c = vec3(0.0);
    // Four bilinear taps cover the 4x4 block; each is thresholded on its own, so a small lamp
    // is not averaged under the threshold by the dark around it.
    for (var i = 0; i < 4; i++) {
        let o = vec2(f32(i & 1) * 2.0 - 1.0, f32(i >> 1u) * 2.0 - 1.0) * d;
        let t = textureSampleLevel(imagery, samp, uv + o, 0.0).rgb;
        c += t * smoothstep(0.45, 0.9, max(t.r, max(t.g, t.b)));
    }
    return vec4(c * 0.25, 1.0);
}

// A 9-texel Gaussian from 5 bilinear taps.
fn blur(uv: vec2<f32>, step: vec2<f32>) -> vec4<f32> {
    var c = textureSampleLevel(imagery, samp, uv, 0.0).rgb * 0.227;
    c += (textureSampleLevel(imagery, samp, uv + step * 1.3846, 0.0).rgb + textureSampleLevel(imagery, samp, uv - step * 1.3846, 0.0).rgb) * 0.3162;
    c += (textureSampleLevel(imagery, samp, uv + step * 3.2308, 0.0).rgb + textureSampleLevel(imagery, samp, uv - step * 3.2308, 0.0).rgb) * 0.0703;
    return vec4(c, 1.0);
}

@fragment
fn blur_h_fs(in: SkyOut) -> @location(0) vec4<f32> {
    return blur(post_uv(in.ndc), vec2(1.0 / f32(textureDimensions(imagery).x), 0.0));
}

@fragment
fn blur_v_fs(in: SkyOut) -> @location(0) vec4<f32> {
    return blur(post_uv(in.ndc), vec2(0.0, 1.0 / f32(textureDimensions(imagery).y)));
}

// Linear upscale blit used when --scale / wall `scale` renders the 3D scene below native resolution.
@fragment
fn blit_fs(in: SkyOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(imagery, samp, post_uv(in.ndc), 0.0);
}

// In-glass & 3-window panoramic 16:9 video frame shader (`imagery` holds the live 1280×720 video frame).
// `(f.qr[7].w >> 1u)`: 0 = solo window, 1 = Left pane, 2 = Center pane, 3 = Right pane (with mullion gaps).
@fragment
fn video_fs(in: SkyOut) -> @location(0) vec4<f32> {
    let raw_uv = post_uv(in.ndc);
    let pane_mode = f.qr[7].w >> 1u;
    var u = raw_uv.x;
    var wall_aspect = f.screen.x / max(f.screen.y, 1.0);
    if pane_mode == 1u {
        u = mix(0.0, 0.322, raw_uv.x);
        wall_aspect *= 3.08;
    } else if pane_mode == 2u {
        u = mix(0.339, 0.661, raw_uv.x);
        wall_aspect *= 3.08;
    } else if pane_mode == 3u {
        u = mix(0.678, 1.0, raw_uv.x);
        wall_aspect *= 3.08;
    }
    let vid_aspect = 16.0 / 9.0;
    var uv = vec2(u, raw_uv.y);
    if wall_aspect > vid_aspect {
        let sy = vid_aspect / wall_aspect;
        uv.y = (uv.y - 0.5) * sy + 0.5;
    } else {
        let sx = wall_aspect / vid_aspect;
        uv.x = (uv.x - 0.5) * sx + 0.5;
    }
    return textureSampleLevel(imagery, samp, clamp(uv, vec2(0.0), vec2(1.0)), 0.0);
}

@fragment
fn compose_fs(in: SkyOut) -> @location(0) vec4<f32> {
    let uv = post_uv(in.ndc);
    // Both fade in with the night, so nothing pops when the pass switches on at dusk.
    let k = smoothstep(0.02, 0.4, f.sun.w);
    var c = textureSampleLevel(imagery, samp, uv, 0.0).rgb + textureSampleLevel(lights, samp, uv, 0.0).rgb * 0.9 * k * f.right.w;
    // The night's grade: the dark goes a little blue, the lights a little warm.
    let l = dot(c, vec3(0.2126, 0.7152, 0.0722));
    c *= mix(vec3(1.0), mix(vec3(0.85, 0.96, 1.15), vec3(1.06, 1.0, 0.92), smoothstep(0.0, 0.4, l)), 0.6 * k);
    return vec4(c, 1.0);
}

// ---- Pushable 3D Sky Traffic & Flying Elements (flyby.rs) ----
struct FlybyOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
    @location(3) params: vec3<f32>, // x = kind, y = axis_u.w, z = axis_v.w
};

@vertex
fn flyby_vs(
    @builtin(vertex_index) i: u32,
    @location(0) pos_kind: vec4<f32>,
    @location(1) axis_u: vec4<f32>,
    @location(2) axis_v: vec4<f32>,
    @location(3) color: vec4<f32>,
) -> FlybyOut {
    let corner = vec2(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
    let center = pos_kind.xyz;
    let kind = pos_kind.w;
    let to_obj = normalize(center - f.eye.xyz);
    let len_u = max(length(axis_u.xyz), 0.01);
    let len_v = max(length(axis_v.xyz), 0.01);
    var u_vec = axis_u.xyz;
    var v_vec = axis_v.xyz;
    if kind < 2.5 {
        // Jet fuselage & contrail ribbon: orient along 3D trajectory `axis_u.xyz`, billboard cross-axis toward eye.
        let dir_u = axis_u.xyz / len_u;
        var perp = cross(to_obj, dir_u);
        if dot(perp, perp) < 1e-4 {
            perp = vec3(0.0, 1.0, 0.0);
        } else {
            perp = normalize(perp);
        }
        // Keep `v_vec` pointing generally upward so the airliner tail fin always stands upright!
        if perp.y < 0.0 {
            perp = -perp;
        }
        u_vec = dir_u * len_u;
        v_vec = perp * len_v;
    } else if kind < 3.5 {
        // Nav & strobe beacons: crisp camera-aligned light sprite.
        u_vec = f.right.xyz * len_u;
        v_vec = f.up.xyz * len_v;
    } else {
        // Birds & Hot-Air Balloons: upright under world gravity (+Y) while facing the cabin eye!
        var h_right = cross(vec3(0.0, 1.0, 0.0), to_obj);
        if dot(h_right, h_right) < 1e-4 {
            h_right = f.right.xyz;
        } else {
            h_right = normalize(h_right);
        }
        u_vec = h_right * len_u;
        v_vec = vec3(0.0, len_v, 0.0);
    }
    let world = center + u_vec * corner.x + v_vec * corner.y;
    return FlybyOut(f.view_proj * vec4(world, 1.0), corner, color, world, vec3(kind, axis_u.w, axis_v.w));
}

@fragment
fn flyby_fs(in: FlybyOut) -> @location(0) vec4<f32> {
    let kind = i32(round(in.params.x));
    let p1 = in.params.y;
    let p2 = in.params.z;
    let uv = in.uv;
    let to_vec = in.world - f.eye.xyz;
    let dist = max(length(to_vec), 1.0);
    let ray = to_vec / dist;
    let air_fog = 1.0 - exp(-dist / 55000.0);
    let sky_bg = sky(ray);

    if kind == 1 {
        // Passing 3D Airliner: sleek fuselage + swept tail fin + under-slung wing root + lit cabin windows at night!
        let nose_taper = 1.0 - smoothstep(0.52, 0.96, uv.x);
        let tail_taper = 1.0 - smoothstep(0.55, 0.98, -uv.x);
        let body_half = 0.145 * nose_taper * (0.45 + 0.55 * tail_taper);
        let in_body = 1.0 - smoothstep(body_half - 0.04, body_half + 0.035, abs(uv.y + 0.08));
        // Swept vertical tail fin near x in [-0.90, -0.46], y in [-0.05, +0.76]
        let fin_y = clamp((uv.y + 0.05) / 0.78, 0.0, 1.0);
        let fin_center = -0.58 - fin_y * 0.24;
        let fin_half = mix(0.16, 0.06, fin_y);
        let in_fin = (1.0 - smoothstep(fin_half - 0.03, fin_half + 0.03, abs(uv.x - fin_center)))
            * smoothstep(-0.06, 0.02, uv.y) * (1.0 - smoothstep(0.72, 0.80, uv.y));
        // Swept main wing silhouette extending slightly below fuselage
        let wing_y = clamp((-uv.y - 0.06) / 0.36, 0.0, 1.0);
        let wing_center = 0.08 - wing_y * 0.20;
        let wing_half = mix(0.22, 0.07, wing_y);
        let in_wing = (1.0 - smoothstep(wing_half - 0.03, wing_half + 0.03, abs(uv.x - wing_center)))
            * smoothstep(-0.44, -0.06, uv.y) * (1.0 - smoothstep(-0.04, 0.04, uv.y));
        let alpha = clamp(max(in_body, max(in_fin, in_wing)), 0.0, 1.0);
        if alpha < 0.02 { discard; }
        let shade = 0.68 + 0.38 * smoothstep(-0.22, 0.18, uv.y);
        var col = in.color.rgb * shade * sun_color(f.sun.xyz);
        // Warm illuminated passenger window strip & tail logo light at dusk/night!
        let win_band = (1.0 - smoothstep(0.0, 0.045, abs(uv.y + 0.05))) * step(abs(uv.x), 0.64);
        let win_dots = 0.55 + 0.45 * sin(uv.x * 85.0);
        col += vec3(1.0, 0.82, 0.52) * win_band * win_dots * p2 * 1.35;
        col += vec3(0.85, 0.90, 1.0) * in_fin * p2 * 0.22;
        col = mix(col, sky_bg, air_fog * 0.85);
        return vec4(tone(col), alpha);
    }
    if kind == 2 {
        // Twin condensation contrail plumes trailing behind the engines, expanding & softening with age `p1`.
        let sep = mix(0.36, 0.18, p1);
        let w_core = mix(0.18, 0.52, p1);
        let d1 = abs(uv.y - sep);
        let d2 = abs(uv.y + sep);
        let turb = 0.82 + 0.28 * vnoise(vec2(uv.x * 2.5 + p1 * 19.0, uv.y * 2.5 + f.extra.y * 0.12));
        let c1 = exp(-(d1 * d1) / (w_core * w_core));
        let c2 = exp(-(d2 * d2) / (w_core * w_core));
        let end_fade = 1.0 - smoothstep(0.55, 1.0, abs(uv.x));
        let alpha = clamp((c1 + c2) * 0.65 * turb * end_fade * in.color.a, 0.0, 0.85);
        if alpha < 0.008 { discard; }
        let col = mix(in.color.rgb * mix(vec3(1.0), sun_color(f.sun.xyz), 0.55 * (1.0 - f.sun.w)), sky_bg, air_fog * 0.8);
        return vec4(tone(col), alpha);
    }
    if kind == 3 {
        // Red / green navigation beacon or double-pulse white anti-collision strobe!
        let r = length(uv);
        if r > 1.0 { discard; }
        let glow = exp(-r * r * 8.5) * 1.35 + exp(-r * r * 2.2) * 0.38 * (1.0 - r);
        let alpha = clamp(glow * in.color.a, 0.0, 1.0);
        if alpha < 0.01 { discard; }
        return vec4(in.color.rgb * (1.1 + 0.9 * p1), alpha);
    }
    if kind == 4 {
        // Soaring bird in V-formation with organic wing-flap curvature `p1`.
        let span = abs(uv.x);
        if span > 0.96 { discard; }
        let arch = 0.22 * sin(span * 3.14159) + p1 * 0.48 * span * span - 0.10;
        let thick = mix(0.11, 0.025, span);
        let wing_a = 1.0 - smoothstep(thick * 0.5, thick + 0.05, abs(uv.y - arch));
        let body_a = 1.0 - smoothstep(0.05, 0.13, length(vec2(uv.x * 2.4, uv.y + 0.06)));
        let alpha = clamp(max(wing_a, body_a) * in.color.a, 0.0, 1.0);
        if alpha < 0.02 { discard; }
        let col = mix(in.color.rgb, sky_bg, air_fog * 0.9);
        return vec4(tone(col), alpha);
    }
    // kind == 5: Scenic Hot-Air Balloon with colorful gores, wicker basket & glowing propane burner `p1`!
    let by = uv.y;
    var alpha = 0.0;
    var col = in.color.rgb;
    if by > -0.44 && by < 0.94 {
        // Teardrop envelope: round dome above +0.15, tapering cleanly to throat at -0.44
        let t_env = clamp((by + 0.44) / 1.38, 0.0, 1.0);
        let rad = select(
            mix(0.20, 0.78, smoothstep(0.0, 0.52, t_env)),
            sqrt(max(0.0, 1.0 - pow((t_env - 0.54) / 0.46, 2.0))) * 0.78,
            t_env > 0.54
        );
        let d_edge = abs(uv.x) - rad;
        let env_a = 1.0 - smoothstep(-0.035, 0.035, d_edge);
        if env_a > 0.01 {
            let nx = clamp(uv.x / max(rad, 0.05), -1.0, 1.0);
            let nz = sqrt(max(0.0, 1.0 - nx * nx));
            let stripe = sin(t_env * 12.0 + p2 * 6.28);
            let band_col = select(in.color.rgb, mix(in.color.rgb, vec3(0.96, 0.94, 0.90), 0.72), stripe > 0.35);
            let sun_lit = 0.45 + 0.65 * max(nx * f.sun.x + 0.25 * f.sun.y + nz * 0.45, 0.0) * (1.0 - f.sun.w);
            // Warm internal propane burner glow illuminating the lower throat!
            let throat_glow = exp(-pow((t_env - 0.10) * 3.6, 2.0)) * (0.4 + 0.6 * nz) * p1;
            col = band_col * sun_lit * mix(vec3(1.0), sun_color(f.sun.xyz), 0.6 * (1.0 - f.sun.w))
                + vec3(1.0, 0.58, 0.16) * throat_glow * 1.45;
            alpha = env_a;
        }
    }
    // Tiny flame point & wicker basket suspended under the throat
    let flame_d = length(vec2(uv.x * 4.5, (by + 0.50) * 4.0));
    if p1 > 0.05 && flame_d < 0.45 {
        let fa = (1.0 - smoothstep(0.1, 0.45, flame_d)) * clamp(p1, 0.0, 1.0);
        col = mix(col, vec3(1.0, 0.78, 0.28) * 1.6, fa);
        alpha = max(alpha, fa);
    }
    if by >= -0.82 && by <= -0.62 && abs(uv.x) <= 0.14 {
        col = vec3(0.24, 0.17, 0.11) * (0.3 + 0.7 * (1.0 - f.sun.w));
        alpha = max(alpha, 0.95);
    }
    if alpha < 0.02 { discard; }
    col = mix(col, sky_bg, air_fog * 0.88);
    return vec4(tone(col), alpha * in.color.a);
}

// ---- Authentic Aero Window Startup Boot Lockup (`deploy/pi/branding/aero-splash.png`) ----
// Preserves crisp 16:9 centered lockup typography on any display aspect (single 16:9, ultrawide, or 3-pane triptych)
// with subtle breathing indigo horizon glow and smooth `f.extra.z` dissolve into live 3D flight!
@fragment
fn splash_fs(in: SkyOut) -> @location(0) vec4<f32> {
    let raw_uv = post_uv(in.ndc);
    let scr_aspect = f.screen.x / max(f.screen.y, 1.0);
    let img_aspect = 16.0 / 9.0;
    var uv = raw_uv;
    if scr_aspect > img_aspect {
        uv.x = (raw_uv.x - 0.5) * (scr_aspect / img_aspect) + 0.5;
    } else {
        uv.y = (raw_uv.y - 0.5) * (img_aspect / scr_aspect) + 0.5;
    }
    var c = vec3(0.0);
    if f.extra.w > 0.5 && uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 {
        c = textureSampleLevel(imagery, samp, uv, 0.0).rgb;
    }
    // Gentle atmospheric horizon breath across the bottom of the screen (matching aero-splash.source.html).
    let breath = 0.82 + 0.18 * sin(f.extra.y * 1.6);
    let glow_x = exp(-pow((raw_uv.x - 0.5) * 1.7, 2.0));
    let glow_y = exp(-pow((1.0 - raw_uv.y) * 3.1, 2.0));
    c += pow(vec3(0.11, 0.18, 0.44), vec3(2.2)) * glow_x * glow_y * 0.45 * breath;
    return vec4(c, clamp(f.extra.z, 0.0, 1.0));
}
