// Glyph rendering shader - alpha-masked text

struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) tex_coords: vec2<f32>,
    @location(2) color: vec4<f32>,
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) tex_coords: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@group(1) @binding(0)
var glyph_texture: texture_2d<f32>;
@group(1) @binding(1)
var glyph_sampler: sampler;

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = to_clip_space(in.position);
    out.tex_coords = in.tex_coords;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let coverage = textureSample(glyph_texture, glyph_sampler, in.tex_coords).r;
    let alpha = coverage * draw_opacity(in.clip_position.xy);
    // Gamma-correct compositing: swash rasterizes glyphs as linear coverage.
    // The GPU blends in sRGB space with pre-multiplied alpha, which darkens
    // mid-coverage anti-aliased edges.  Convert foreground to approximate
    // linear space, apply coverage, and convert back so the edge transition
    // matches perceptual brightness.
    let fg_srgb = in.color.rgb;
    let fg_linear = pow(fg_srgb, vec3(2.2));
    let result_linear = fg_linear * alpha;
    let result_srgb = pow(result_linear, vec3(1.0 / 2.2));
    return vec4<f32>(result_srgb, alpha);
}
