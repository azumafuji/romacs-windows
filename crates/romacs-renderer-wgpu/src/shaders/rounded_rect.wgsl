// SDF-based rounded rectangle shader.
//
// Renders anti-aliased rounded rectangles, filled or outlined, using a signed
// distance field computed per-fragment.  style_params.x (style_id) selects:
//
//   0 = Solid border (or a fill when border_width <= 0)
//  11 = Soft shadow (Gaussian falloff of the box, sigma = speed)
//  12 = Glow (emitted light outside the box, reach = speed)
//  13 = Outside (the box's complement, a pane's corners; panes.rs)
//
// 11 and 12 are a layer's lighting (graphics.md "light, not chrome"); their
// falloffs come from the scene-graph SDF terms of feat/scene-gpu 8b6b0b3b.

// ─── Vertex / Fragment IO ────────────────────────────────────────────

struct VertexInput {
    @location(0) position: vec2<f32>,       // quad corner (logical pixels)
    @location(1) color: vec4<f32>,          // primary border color
    @location(2) rect_min: vec2<f32>,       // box top-left
    @location(3) rect_max: vec2<f32>,       // box bottom-right
    @location(4) params: vec2<f32>,         // [border_width, corner_radius]
    @location(5) style_params: vec4<f32>,   // [style_id, speed, reserved, reserved]
    @location(6) color2: vec4<f32>,         // unused here; the vertex layout is shared
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) rect_min: vec2<f32>,
    @location(2) rect_max: vec2<f32>,
    @location(3) params: vec2<f32>,
    @location(4) frag_pos: vec2<f32>,
    @location(5) style_params: vec4<f32>,
}

// ─── Vertex Shader ───────────────────────────────────────────────────

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = to_clip_space(in.position);
    out.color = in.color;
    out.rect_min = in.rect_min;
    out.rect_max = in.rect_max;
    out.params = in.params;
    out.frag_pos = in.position;
    out.style_params = in.style_params;
    return out;
}

// ─── Style Functions ─────────────────────────────────────────────────
// Each returns (rgb, alpha) for the border fragment.

/// Style 0: Solid — single color, standard behavior.
fn style_solid(
    color: vec4<f32>,
    border_alpha: f32,
) -> vec4<f32> {
    return vec4<f32>(color.rgb, color.a * border_alpha);
}

// ─── Fragment Shader ─────────────────────────────────────────────────

// erf to |error| < 2e-4 (Abramowitz-Stegun 7.1.26 style), enough for 8 bits.
fn erf_approx(x: f32) -> f32 {
    let a = 0.147;
    let x2 = x * x;
    return sign(x) * sqrt(1.0 - exp(-x2 * (1.2732395 + a * x2) / (1.0 + a * x2)));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Edges fade across one device pixel, as the clip's do: the logical
    // length of a device pixel.
    let pixel = fwidth(in.frag_pos);
    let unit = max(max(pixel.x, pixel.y), 1e-6);
    let border_width = in.params.x;
    let radius = in.params.y;
    let style_id = u32(in.style_params.x);
    let speed = in.style_params.y;

    let pos = in.frag_pos;
    let center = (in.rect_min + in.rect_max) * 0.5;
    let half_size = (in.rect_max - in.rect_min) * 0.5;

    // Outer SDF
    let d_outer = sd_rounded_box(pos - center, half_size, radius);
    let outer_alpha = edge_coverage(d_outer / unit);

    // Every style's alpha is scaled by the draw's opacity last, so a fading
    // child frame fades its border and fill together regardless of which
    // style produced them.
    let opacity = draw_opacity(in.clip_position.xy);
    var result: vec4<f32>;

    if (style_id == 11u) {
        // Coverage of a Gaussian-blurred box: 1/2 - erf(d / (sigma sqrt 2)) / 2.
        let sigma = max(speed, 1e-4);
        let a = in.color.a * (0.5 - 0.5 * erf_approx(d_outer / (sigma * 1.4142135))) * opacity;
        return vec4<f32>(in.color.rgb * a, a);
    }
    if (style_id == 12u) {
        // Full strength at the edge, smoothly nothing at `speed`, outside only.
        let t = clamp(d_outer / max(speed, 1e-4), 0.0, 1.0);
        let falloff = (1.0 - t) * (1.0 - t) * (1.0 - t * 0.5);
        let a = in.color.a * falloff * (1.0 - outer_alpha) * opacity;
        return vec4<f32>(in.color.rgb * a, a);
    }

    if (style_id == 13u) {
        // Outside the box only: the corner a rounded pane leaves to the
        // frame background, in straight alpha as the solid border's.
        let a = in.color.a * (1.0 - outer_alpha) * opacity;
        return vec4<f32>(in.color.rgb, a);
    }

    // Filled mode (no inner cutout)
    if (border_width <= 0.0) {
        let a = in.color.a * outer_alpha * opacity;
        result = vec4<f32>(in.color.rgb * a, a);
        return result;
    }

    // Standard inner SDF for border mask
    let inner_radius = max(radius - border_width, 0.0);
    let d_inner = sd_rounded_box(pos - center, half_size - vec2<f32>(border_width), inner_radius);
    let inner_alpha = edge_coverage(d_inner / unit);
    let border_alpha = outer_alpha - inner_alpha;

    result = style_solid(in.color, border_alpha);
    return vec4<f32>(result.rgb, result.a * opacity);
}
