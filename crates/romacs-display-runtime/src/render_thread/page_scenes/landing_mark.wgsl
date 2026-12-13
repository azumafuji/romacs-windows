// The *Romacs* landing's mark as a lit object: the R and its crescent
// extruded into a slab with rounded edges, ray marched through the distance
// field in iChannel0 (landing_field.wgsl). A diagonal wave fuses the
// braille dots into crimson enamel and sapphire. Once the wave clears,
// the mark rocks back and settles into a slow turn under a strip light.
//
// Ideas, not code: extruded and rounded distance fields after Inigo
// Quilez's distance-function notes (iquilezles.org/articles/distfunctions),
// a glow after Paper Shaders’ glow border (Apache-2.0).
//
// Uniforms (the scene node's, in order): u0 yaw and u1 pitch in degrees, u2
// the light cycle's phase in [0, 1), u3 how far the mark has assembled in
// [0, 1], u4 and u5 the braille dot pitch in logical pixels, u6 the margin
// around the mark in logical pixels, u7.x the key light as 0xRRGGBB (the
// theme's `romacs-landing-mark', landing.rs key_light), u7.y the ribbon
// accent as 0xRRGGBB (-1 for a plain mark). Rust prepends FIELD_HALF and
// MARK_HALF.  The output is straight alpha.

const FIELD_RANGE: f32 = 0.35;
const DEPTH: f32 = 0.18;
const ROUND: f32 = 0.022;
const CAMERA: f32 = 7.0;
const STEPS: i32 = 48;

const RED: vec3<f32> = vec3<f32>(0.48, 0.006, 0.027);
const BLUE: vec3<f32> = vec3<f32>(0.004, 0.22, 1.0);

fn unpack_rgb(k: u32) -> vec3<f32> {
    return vec3<f32>(f32((k >> 16u) & 255u), f32((k >> 8u) & 255u), f32(k & 255u)) / 255.0;
}

fn key_light() -> vec3<f32> {
    return unpack_rgb(u32(u_u7().x));
}

struct Field {
    d: f32,
    n: vec2<f32>,
    m: f32,
}

fn field(p: vec2<f32>) -> Field {
    let uv = vec2<f32>(p.x / FIELD_HALF.x, -p.y / FIELD_HALF.y) * 0.5 + 0.5;
    let t = textureSampleLevel(iChannel0, iChannel0Sampler, uv, 0.0);
    let n = t.gb * 2.0 - 1.0;
    return Field((t.r - 0.5) * 2.0 * FIELD_RANGE, n / max(length(n), 1e-4), t.a);
}

// Object to view: yaw about y, then pitch about x.
fn turn(v: vec3<f32>, yaw: f32, pitch: f32) -> vec3<f32> {
    let a = vec3<f32>(cos(yaw) * v.x + sin(yaw) * v.z, v.y, -sin(yaw) * v.x + cos(yaw) * v.z);
    return vec3<f32>(a.x, cos(pitch) * a.y - sin(pitch) * a.z, sin(pitch) * a.y + cos(pitch) * a.z);
}

fn unturn(v: vec3<f32>, yaw: f32, pitch: f32) -> vec3<f32> {
    let a = vec3<f32>(v.x, cos(pitch) * v.y + sin(pitch) * v.z, -sin(pitch) * v.y + cos(pitch) * v.z);
    return vec3<f32>(cos(yaw) * a.x - sin(yaw) * a.z, a.y, sin(yaw) * a.x + cos(yaw) * a.z);
}

// The slab of half depth h whose edges are rounded by r: the field eroded by
// r, extruded, then grown by r.
fn profile(f: Field, z: f32, h: f32, r: f32) -> vec2<f32> {
    // The thin glass inlay sits flush with the front. A deep side wall
    // would project past its pointed ends when the mark turns.
    let depth = mix(h, min(h, 0.012), f.m);
    return vec2<f32>(f.d + r, abs(z - (h - depth)) - depth + r);
}

fn body(p: vec3<f32>, h: f32, r: f32) -> f32 {
    let w = profile(field(p.xy), p.z, h, r);
    return min(max(w.x, w.y), 0.0) + length(max(w, vec2<f32>(0.0))) - r;
}

fn gaussian(x: f32) -> f32 {
    return exp(-x * x);
}

// How much of a braille dot of RADIUS logical pixels at q's lattice point
// covers q, which is in lattice units of PITCH.
fn dot_cover(q: vec2<f32>, pitch: vec2<f32>, radius: f32, scale: f32) -> f32 {
    let off = (fract(q) - 0.5) * pitch;
    return clamp((radius - length(off)) * scale + 0.5, 0.0, 1.0);
}

fn shade(p: vec3<f32>, h: f32, r: f32, eye: vec3<f32>, yaw: f32, pitch: f32,
         phase: f32, ignition: f32) -> vec3<f32> {
    let f = field(p.xy);
    let w = profile(f, p.z, h, r);
    var g = vec2<f32>(0.0, 1.0);
    if w.x > 0.0 && w.y > 0.0 {
        g = normalize(w);
    } else if w.x > w.y {
        g = vec2<f32>(1.0, 0.0);
    }
    let side = select(-1.0, 1.0, p.z >= 0.0);
    let n = turn(normalize(vec3<f32>(f.n * g.x, side * g.y)), yaw, pitch);
    // A broad satin reflection splits into two narrow highlights on the glass.
    let reflection = reflect(-eye, n);
    let tilt = dot(reflection.xy, vec2<f32>(0.4, -0.3));
    let diagonal = p.x - p.y + 0.55 + tilt;
    let foot = gaussian((p.x - p.y - 1.47 + tilt * 0.6) * 4.0);
    let satin = gaussian(diagonal * 3.2) + 0.78 * foot;
    let glass = gaussian((abs(p.y - 0.43 + 0.22 * tilt) - 0.33) * 9.0);
    let base = mix(RED * (0.68 + 0.20 * p.y + 0.72 * satin),
                   BLUE * (0.32 + 1.65 * glass), f.m);
    let sheen = mix(vec3<f32>(0.24, 0.075, 0.09) * satin * satin,
                    vec3<f32>(0.11, 0.47, 0.72) * glass * glass, f.m);
    let bevel = pow(max(dot(n, normalize(eye + vec3<f32>(-0.45, 0.6, 0.66))), 0.0), 80.0);
    let sweep = gaussian((p.x - p.y + 2.0 - phase * 11.0) * 6.0);
    let light = key_light() * (0.55 * bevel + sweep * (0.055 + 0.32 * g.x))
        + mix(vec3<f32>(0.6, 0.1, 0.12), BLUE, f.m) * ignition;
    return base * (0.27 + 0.73 * g.y) + sheen * g.y + light;
}

fn tone(c: vec3<f32>) -> vec3<f32> {
    return clamp(c * (2.51 * c + 0.03) / (c * (2.43 * c + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn over(top: vec4<f32>, under: vec4<f32>) -> vec4<f32> {
    return top + under * (1.0 - top.a);
}

// A twist of fine fibres. Project the bundle into one sine grating so
// strand count costs no extra samples. Fade the grating near crossings.
fn fibres(y: f32, width: f32, pulse: f32, pixel: f32) -> f32 {
    let v = y / width;
    let edge = abs(y) - width;
    let strands = 0.5 + 0.5 * cos(v * 31.41593);
    let woven = strands * strands * smoothstep(7.0, 29.0, width / pixel);
    let veil = (1.0 - smoothstep(0.5, 1.0, abs(v))) * (0.09 + 0.3 * woven);
    let thread = 1.0 / (1.0 + pow(abs(edge) / (pixel * 1.25), 2.0));
    let shine = 0.25 * exp(-abs(edge) * 38.0);
    return (veil + thread * 0.65 + shine) * (0.55 + pulse);
}

// The two wings draw out of the mark in opposite directions. The crest
// carries a glint across the weave once per cycle of the existing light.
fn ribbons(p: vec2<f32>, pixel: f32, phase: f32, extent: vec2<f32>, ink: vec3<f32>) -> vec4<f32> {
    let x = abs(p.x);
    let mask = smoothstep(0.32, 1.04, x) *
        (1.0 - smoothstep(extent.x * 0.68, extent.x, x)) *
        (1.0 - smoothstep(0.88, 1.23, abs(p.y)));
    if mask <= 0.0 { return vec4<f32>(0.0); }
    let time = phase * 6.2831853;
    let a = p.x * 2.32 - 0.55 * sin(time);
    let b = p.x * 1.8 + 0.7 * cos(time);
    let pulse = pow(0.5 + 0.5 * cos(2.4 * x - time), 7.0);
    let y = p.y - 0.36 * sin(a) - 0.12 * sin(b + time);
    let z = p.y + 0.33 * sin(b) + 0.18 * cos(a - time);
    let front = fibres(y, length(vec2<f32>(0.028, 0.28 * sin(a + 0.4))), pulse, pixel);
    let back = fibres(z, length(vec2<f32>(0.023, 0.23 * cos(b))), 0.55 * (1.0 - pulse), pixel);
    let hot = mix(ink, vec3<f32>(1.0), 0.55 * pulse);
    let cool = mix(ink, BLUE, 0.78);
    let intensity = front + back * 0.73;
    let colour = (front * hot + back * 0.73 * cool) / max(intensity, 1e-4);
    let alpha = mask * min(1.0, intensity) * mix(0.82, 1.0, smoothstep(0.8, 1.75, x));
    return vec4<f32>(colour * alpha * smoothstep(0.0, 0.055, alpha), alpha);
}

fn mainImage(fragCoord: vec2<f32>) -> vec4<f32> {
    let scale = max(u.iResolution.z, 1e-3);
    let size = u.iResolution.xy / scale;
    let q = vec2<f32>(fragCoord.x, u.iResolution.y - fragCoord.y) / scale;
    let k = (size.y - 2.0 * u_u6()) * 0.5;
    let s = vec2<f32>(q.x - size.x * 0.5, size.y * 0.5 - q.y) / k;
    let pixel = 1.0 / (k * scale);
    let pitch_px = max(vec2<f32>(u_u4(), u_u5()), vec2<f32>(1.0));
    let assembled = clamp(u_u3(), 0.0, 1.0);
    let phase = fract(u_u2());
    let shape = smoothstep(0.56, 1.0, assembled);
    let kick = sin(3.14159265 * shape);
    let yaw = radians(u_u0() * shape - 23.0 * kick);
    let pitch = radians(u_u1() * shape + 9.0 * kick);
    let h = 0.5 * DEPTH * shape + 0.004;
    let eye_ray = normalize(vec3<f32>(s, -CAMERA));
    let origin = unturn(vec3<f32>(0.0, 0.0, CAMERA), yaw, pitch);
    let ray = unturn(eye_ray, yaw, pitch);
    let front = origin + ray * ((h - origin.z) / ray.z);
    let near = field(front.xy);
    let r = min(mix(ROUND, 0.010, near.m), h);

    // One moving front controls dot growth, solid coverage and edge light.
    let wave = mix(-1.85, 1.85, smoothstep(0.0, 0.79, assembled)) - dot(s, vec2<f32>(0.8, 0.6));
    let ignition = gaussian(wave * 15.0) * (1.0 - smoothstep(0.80, 0.85, assembled));
    let solid = smoothstep(-0.15, 0.05, wave);
    let trace = smoothstep(-1.95, -0.25, wave) * (1.0 - solid);
    let outline = (0.38 + 0.52 * trace) * (1.0 - solid);
    let aura = outline * gaussian(near.d / max(pixel * 1.6, 0.007))
        + ignition * solid * 0.32 * exp(-abs(near.d) * 48.0);
    var out = vec4<f32>(tone(mix(RED, BLUE, near.m) + key_light() * ignition * 0.25) * aura, aura);

    if u_u7().y >= 0.0 {
        let accent = unpack_rgb(u32(u_u7().y));
        let ink = accent / max(max(accent.r, max(accent.g, accent.b)), 0.4);
        let streams = ribbons(s, pixel, phase, size / (2.0 * k), ink);
        out = over(out, streams * smoothstep(0.04, 0.82, assembled));
    }

    // The outline lights up first, then the dots fuse behind it.
    if solid < 1.0 && near.d < 0.0 {
        let swell = smoothstep(-0.4, 0.0, wave);
        let radius = mix(0.20, 0.71, swell) * min(pitch_px.x, pitch_px.y);
        let dots = dot_cover(q / pitch_px, pitch_px, radius, scale);
        let cover = dots * (0.46 + 0.54 * trace) * (1.0 - solid);
        out = over(vec4<f32>(tone(mix(RED, BLUE, near.m)) * cover, cover), out);
    }

    // The solid: march the slab within its bounds.
    if solid > 0.0 {
        let bound = vec3<f32>(MARK_HALF.x + 0.06, MARK_HALF.y + 0.06, h + 0.01);
        let safe = select(ray, vec3<f32>(1e-6), abs(ray) < vec3<f32>(1e-6));
        let t_a = (-bound - origin) / safe;
        let t_b = (bound - origin) / safe;
        let t_near = max(max(min(t_a.x, t_b.x), min(t_a.y, t_b.y)), min(t_a.z, t_b.z));
        let t_far = min(min(max(t_a.x, t_b.x), max(t_a.y, t_b.y)), max(t_a.z, t_b.z));
        // Across the slab the ray moves this far in its plane; the field is
        // a distance, so a ray that starts farther from the mark misses it.
        let across = 2.0 * h * length(ray.xy) / max(abs(ray.z), 1e-3);
        if t_far > max(t_near, 0.0) && near.d < across + 2.0 * pixel {
            var t = max(t_near, 0.0);
            var closest = 1e9;
            var closest_t = t;
            var hit = false;
            for (var i = 0; i < STEPS; i++) {
                let d = body(origin + ray * t, h, r);
                if d < closest {
                    closest = d;
                    closest_t = t;
                }
                if d < 0.25 * pixel {
                    hit = true;
                    break;
                }
                t += max(d * 0.9, 0.3 * pixel);
                if t > t_far { break; }
            }
            let cover = (1.0 - smoothstep(0.25 * pixel, 1.65 * pixel, closest)) * solid;
            if cover > 0.0 {
                let p = origin + ray * select(closest_t, t, hit);
                let lit = shade(p, h, r, -eye_ray, yaw, pitch, phase, ignition);
                out = over(vec4<f32>(tone(lit) * cover, cover), out);
            }
        }
    }
    return vec4<f32>(out.rgb / max(out.a, 1e-4), out.a);
}
