// Vertex shader for solid color rectangles

struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
}

// One rectangle, drawn instanced: its bounds as (left, top, right, bottom).
struct RectInstance {
    @location(0) bounds: vec4<f32>,
    @location(1) color: vec4<f32>,
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = to_clip_space(in.position);
    out.color = in.color;
    return out;
}

// Whether triangle-strip vertex VERTEX of a quad takes its far edges,
// right and bottom: it visits top-right, top-left, bottom-right, then
// bottom-left.
fn far_corner(vertex: u32) -> vec2<bool> {
    return vec2<bool>((vertex & 1u) == 0u, vertex >= 2u);
}

@vertex
fn vs_instance(@builtin(vertex_index) vertex: u32, in: RectInstance) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = to_clip_space(select(in.bounds.xy, in.bounds.zw, far_corner(vertex)));
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb, in.color.a * draw_opacity(in.clip_position.xy));
}
