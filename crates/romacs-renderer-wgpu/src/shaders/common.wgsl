// What every draw shader shares, prepended to each (renderer/pipelines.rs).
//
// A draw's uniforms: its target's logical size, the alpha its content is
// scaled by, and the rounded rect, in target device pixels as (left, top,
// right, bottom), its fragments are cut to. A negative radius cuts nothing.
struct Uniforms {
    screen_size: vec2<f32>,
    content_alpha: f32,
    clip_radius: f32,
    clip_rect: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

// Logical pixel P in clip space.
fn to_clip_space(p: vec2<f32>) -> vec4<f32> {
    let x = (p.x / uniforms.screen_size.x) * 2.0 - 1.0;
    let y = 1.0 - (p.y / uniforms.screen_size.y) * 2.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// Signed distance to a box of half size B centered at the origin, its
// corners R round: never rounder than its shorter side allows, so a short
// box's chrome and the clip inside it make the same shape.
fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, radius: f32) -> f32 {
    let r = max(min(radius, min(b.x, b.y)), 0.0);
    let q = abs(p) - b + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// How much of a device pixel a shape covers whose edge lies D device
// pixels from the pixel's centre (negative inside): all of it from half a
// pixel in, none from half a pixel out. One ramp for every edge, so a rim
// and the content clipped to its inside edge share the pixels they meet in.
fn edge_coverage(d: f32) -> f32 {
    return 1.0 - smoothstep(-0.5, 0.5, d);
}

// How much of the device pixel centred at PIXEL (a fragment's position)
// the draw's clip covers. Exactly 1 with no clip, so an unclipped draw is
// unchanged.
fn clip_coverage(pixel: vec2<f32>) -> f32 {
    if (uniforms.clip_radius < 0.0) {
        return 1.0;
    }
    let rect = uniforms.clip_rect;
    let half_size = max((rect.zw - rect.xy) * 0.5, vec2<f32>(0.0));
    return edge_coverage(sd_rounded_box(pixel - (rect.xy + rect.zw) * 0.5, half_size, uniforms.clip_radius));
}

// The opacity a fragment at PIXEL draws with: the draw's content alpha,
// cut to its clip. Wholly outside the clip it draws nothing at all, even
// through an unblended pipeline. Call it after any texture sample: a
// discard ends uniform control flow.
fn draw_opacity(pixel: vec2<f32>) -> f32 {
    let clip = clip_coverage(pixel);
    if (clip <= 0.0) {
        discard;
    }
    return uniforms.content_alpha * clip;
}
