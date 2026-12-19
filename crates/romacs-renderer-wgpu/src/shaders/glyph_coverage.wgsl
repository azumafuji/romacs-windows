// Background-aware glyph rendering for grayscale and LCD masks.
//
// The glyph texture stores per-channel coverage in RGB. We composite the glyph
// against the per-glyph background color directly in the shader so black text
// can preserve colored subpixel fringes instead of collapsing back to grayscale.

// One glyph quad, drawn instanced: its bounds as (left, top, right,
// bottom), the atlas rect it samples at those corners, and its colors.
struct GlyphInstance {
    @location(0) bounds: vec4<f32>,
    @location(1) uv: vec4<f32>,
    @location(2) fg_color: vec4<f32>,
    @location(3) bg_color: vec4<f32>,
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) tex_coords: vec2<f32>,
    @location(1) fg_color: vec4<f32>,
    @location(2) bg_color: vec4<f32>,
}

@group(1) @binding(0)
var glyph_texture: texture_2d<f32>;
@group(1) @binding(1)
var glyph_sampler: sampler;

// Whether triangle-strip vertex VERTEX of a quad takes its far edges,
// right and bottom: it visits top-right, top-left, bottom-right, then
// bottom-left, so both triangles share the top-left to bottom-right
// diagonal six-vertex quads were cut along.
fn far_corner(vertex: u32) -> vec2<bool> {
    return vec2<bool>((vertex & 1u) == 0u, vertex >= 2u);
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, in: GlyphInstance) -> VertexOutput {
    var out: VertexOutput;
    let far = far_corner(vertex);
    out.clip_position = to_clip_space(select(in.bounds.xy, in.bounds.zw, far));
    out.tex_coords = select(in.uv.xy, in.uv.zw, far);
    out.fg_color = in.fg_color;
    out.bg_color = in.bg_color;
    return out;
}

// Text coverage is composited in encoded RGB, as GNU blends text. The surface
// attachment is sRGB, so its fragment input/output must remain linear RGB.
fn linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(max(rgb, vec3(0.0)), vec3(1.0 / 2.4)) - 0.055,
                  12.92 * rgb, rgb <= vec3(0.0031308));
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return select(pow((rgb + 0.055) / 1.055, vec3(2.4)),
                  rgb / 12.92, rgb <= vec3(0.04045));
}

// An opaque patch draws unblended, so it cannot fade across a clip's edge:
// it draws only where the clip covers the whole pixel.
fn composite_coverage(in: VertexOutput, coverage: vec3<f32>) -> vec4<f32> {
    if max(coverage.r, max(coverage.g, coverage.b)) <= 0.0 || clip_coverage(in.clip_position.xy) < 1.0 {
        discard;
    }
    let rgb = mix(linear_to_srgb(in.bg_color.rgb),
                  linear_to_srgb(in.fg_color.rgb), coverage * in.fg_color.a);
    // The coverage pass paints an opaque glyph patch (text plus its
    // background). A fading child frame scales the *whole patch* toward
    // transparency so the parent's pixels show through proportionally.
    return vec4<f32>(srgb_to_linear(rgb), uniforms.content_alpha);
}

@fragment
fn fs_subpixel(in: VertexOutput) -> @location(0) vec4<f32> {
    return composite_coverage(in, textureSample(glyph_texture, glyph_sampler, in.tex_coords).rgb);
}

// Transparent backgrounds cannot use opaque LCD glyph patches: their
// precomputed background would become an opaque halo. Grayscale source-over
// leaves the background alpha intact, with fully covered text still opaque.
// A character's ink past its text area blends the same way, over a fringe or
// padding; an LCD mask's coverage there is its strongest channel's (a mask
// atlas samples as r, 0, 0).
@fragment
fn fs_transparent(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(glyph_texture, glyph_sampler, in.tex_coords);
    let coverage = max(texel.r, max(texel.g, texel.b));
    return vec4<f32>(in.fg_color.rgb, coverage * in.fg_color.a * draw_opacity(in.clip_position.xy));
}

@fragment
fn fs_grayscale(in: VertexOutput) -> @location(0) vec4<f32> {
    return composite_coverage(in, vec3(textureSample(glyph_texture, glyph_sampler, in.tex_coords).r));
}
