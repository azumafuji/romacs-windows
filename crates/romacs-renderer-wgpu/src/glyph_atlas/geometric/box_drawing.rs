//! Procedural rasterizer for Unicode Box Drawing characters (`U+2500..=U+257F`).

use romacs_display_protocol::{Color, px};
use super::{Canvas, Span, StrokeMetrics};

const N: u8 = 0;
const L: u8 = 1;
const H: u8 = 2;
const D: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineStyle {
    None,
    Light,
    Heavy,
    Double,
}

impl LineStyle {
    const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            1 => Self::Light,
            2 => Self::Heavy,
            3 => Self::Double,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Arms {
    up: LineStyle,
    right: LineStyle,
    down: LineStyle,
    left: LineStyle,
}

impl Arms {
    const fn unpack(packed: u8) -> Self {
        Self {
            up: LineStyle::from_bits(packed),
            right: LineStyle::from_bits(packed >> 2),
            down: LineStyle::from_bits(packed >> 4),
            left: LineStyle::from_bits(packed >> 6),
        }
    }
}

const fn pack(up: u8, right: u8, down: u8, left: u8) -> u8 {
    up | (right << 2) | (down << 4) | (left << 6)
}

/// Packed `(up, right, down, left)` arm styles for `U+2500..=U+257F`.
/// Special glyphs (dashes, rounded corners, diagonals) store `0` and are
/// dispatched explicitly in [`draw`].
const ARM_TABLE: [u8; 128] = [
    pack(N, L, N, L), pack(N, H, N, H), pack(L, N, L, N), pack(H, N, H, N), // 2500..2503
    0, 0, 0, 0, 0, 0, 0, 0,                                                 // 2504..250B dashes
    pack(N, L, L, N), pack(N, H, L, N), pack(N, L, H, N), pack(N, H, H, N), // 250C..250F
    pack(N, N, L, L), pack(N, N, L, H), pack(N, N, H, L), pack(N, N, H, H), // 2510..2513
    pack(L, L, N, N), pack(L, H, N, N), pack(H, L, N, N), pack(H, H, N, N), // 2514..2517
    pack(L, N, N, L), pack(L, N, N, H), pack(H, N, N, L), pack(H, N, N, H), // 2518..251B
    pack(L, L, L, N), pack(L, H, L, N), pack(H, L, L, N), pack(L, L, H, N), // 251C..251F
    pack(H, L, H, N), pack(H, H, L, N), pack(L, H, H, N), pack(H, H, H, N), // 2520..2523
    pack(L, N, L, L), pack(L, N, L, H), pack(H, N, L, L), pack(L, N, H, L), // 2524..2527
    pack(H, N, H, L), pack(H, N, L, H), pack(L, N, H, H), pack(H, N, H, H), // 2528..252B
    pack(N, L, L, L), pack(N, L, L, H), pack(N, H, L, L), pack(N, H, L, H), // 252C..252F
    pack(N, L, H, L), pack(N, L, H, H), pack(N, H, H, L), pack(N, H, H, H), // 2530..2533
    pack(L, L, N, L), pack(L, L, N, H), pack(L, H, N, L), pack(L, H, N, H), // 2534..2537
    pack(H, L, N, L), pack(H, L, N, H), pack(H, H, N, L), pack(H, H, N, H), // 2538..253B
    pack(L, L, L, L), pack(L, L, L, H), pack(L, H, L, L), pack(L, H, L, H), // 253C..253F
    pack(H, L, L, L), pack(L, L, H, L), pack(H, L, H, L), pack(H, L, L, H), // 2540..2543
    pack(H, H, L, L), pack(L, L, H, H), pack(L, H, H, L), pack(H, H, L, H), // 2544..2547
    pack(L, H, H, H), pack(H, L, H, H), pack(H, H, H, L), pack(H, H, H, H), // 2548..254B
    0, 0, 0, 0,                                                             // 254C..254F dashes
    pack(N, D, N, D), pack(D, N, D, N), pack(N, D, L, N), pack(N, L, D, N), // 2550..2553
    pack(N, D, D, N), pack(N, N, L, D), pack(N, N, D, L), pack(N, N, D, D), // 2554..2557
    pack(L, D, N, N), pack(D, L, N, N), pack(D, D, N, N), pack(L, N, N, D), // 2558..255B
    pack(D, N, N, L), pack(D, N, N, D), pack(L, D, L, N), pack(D, L, D, N), // 255C..255F
    pack(D, D, D, N), pack(L, N, L, D), pack(D, N, D, L), pack(D, N, D, D), // 2560..2563
    pack(N, D, L, D), pack(N, L, D, L), pack(N, D, D, D), pack(L, D, N, D), // 2564..2567
    pack(D, L, N, L), pack(D, D, N, D), pack(L, D, L, D), pack(D, L, D, L), // 2568..256B
    pack(D, D, D, D),                                                       // 256C
    0, 0, 0, 0, 0, 0, 0,                                                    // 256D..2573 arcs/diags
    pack(N, N, N, L), pack(L, N, N, N), pack(N, L, N, N), pack(N, N, L, N), // 2574..2577
    pack(N, N, N, H), pack(H, N, N, N), pack(N, H, N, N), pack(N, N, H, N), // 2578..257B
    pack(N, H, N, L), pack(L, N, H, N), pack(N, L, N, H), pack(H, N, L, N), // 257C..257F
];

/// Draws a Box Drawing character (`U+2500..=U+257F`) onto `canvas`.
pub(super) fn draw(cp: u32, canvas: &mut Canvas) {
    let metrics = StrokeMetrics::for_cell(canvas.width(), canvas.height());
    match cp {
        0x2504 => draw_dash_horizontal(canvas, metrics.hy_light, 3),
        0x2505 => draw_dash_horizontal(canvas, metrics.hy_heavy, 3),
        0x2506 => draw_dash_vertical(canvas, metrics.vx_light, 3),
        0x2507 => draw_dash_vertical(canvas, metrics.vx_heavy, 3),
        0x2508 => draw_dash_horizontal(canvas, metrics.hy_light, 4),
        0x2509 => draw_dash_horizontal(canvas, metrics.hy_heavy, 4),
        0x250A => draw_dash_vertical(canvas, metrics.vx_light, 4),
        0x250B => draw_dash_vertical(canvas, metrics.vx_heavy, 4),
        0x254C => draw_dash_horizontal(canvas, metrics.hy_light, 2),
        0x254D => draw_dash_horizontal(canvas, metrics.hy_heavy, 2),
        0x254E => draw_dash_vertical(canvas, metrics.vx_light, 2),
        0x254F => draw_dash_vertical(canvas, metrics.vx_heavy, 2),
        0x256D => draw_arc_corner(canvas, metrics, true, true),
        0x256E => draw_arc_corner(canvas, metrics, false, true),
        0x256F => draw_arc_corner(canvas, metrics, false, false),
        0x2570 => draw_arc_corner(canvas, metrics, true, false),
        0x2571 => draw_diagonal(canvas, metrics, true, false),
        0x2572 => draw_diagonal(canvas, metrics, false, true),
        0x2573 => draw_diagonal(canvas, metrics, true, true),
        _ => {
            if let Ok(index) = usize::try_from(cp.saturating_sub(0x2500))
                && let Some(&packed) = ARM_TABLE.get(index)
                && packed != 0
            {
                draw_arms(canvas, metrics, Arms::unpack(packed));
            }
        }
    }
}

fn outer_vertical_span(metrics: StrokeMetrics, arms: Arms) -> Span {
    if arms.up == LineStyle::Double || arms.down == LineStyle::Double {
        metrics.vx_double.outer()
    } else if arms.up == LineStyle::Heavy || arms.down == LineStyle::Heavy {
        metrics.vx_heavy
    } else {
        metrics.vx_light
    }
}

fn outer_horizontal_span(metrics: StrokeMetrics, arms: Arms) -> Span {
    if arms.left == LineStyle::Double || arms.right == LineStyle::Double {
        metrics.hy_double.outer()
    } else if arms.left == LineStyle::Heavy || arms.right == LineStyle::Heavy {
        metrics.hy_heavy
    } else {
        metrics.hy_light
    }
}

fn draw_arms(canvas: &mut Canvas, metrics: StrokeMetrics, arms: Arms) {
    let v_outer = outer_vertical_span(metrics, arms);
    let h_outer = outer_horizontal_span(metrics, arms);
    draw_horizontal_arm(canvas, metrics, arms, v_outer, true);
    draw_horizontal_arm(canvas, metrics, arms, v_outer, false);
    draw_vertical_arm(canvas, metrics, arms, h_outer, true);
    draw_vertical_arm(canvas, metrics, arms, h_outer, false);
}

fn draw_horizontal_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    v_outer: Span,
    is_left: bool,
) {
    let style = if is_left { arms.left } else { arms.right };
    match style {
        LineStyle::None => {}
        LineStyle::Light | LineStyle::Heavy => {
            draw_single_horizontal_arm(canvas, metrics, arms, v_outer, is_left, style);
        }
        LineStyle::Double => {
            draw_double_horizontal_arm(canvas, metrics, arms, v_outer, is_left);
        }
    }
}

fn draw_single_horizontal_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    v_outer: Span,
    is_left: bool,
    style: LineStyle,
) {
    let opposite = if is_left { arms.right } else { arms.left };
    let hy = if style == LineStyle::Heavy {
        metrics.hy_heavy
    } else {
        metrics.hy_light
    };
    let both_double_v = arms.up == LineStyle::Double && arms.down == LineStyle::Double;
    let (x0, x1) = if is_left {
        let stop = if both_double_v && opposite == LineStyle::None {
            metrics.vx_double.first.end
        } else {
            v_outer.end
        };
        (0, stop)
    } else {
        let start = if both_double_v && opposite == LineStyle::None {
            metrics.vx_double.second.start
        } else {
            v_outer.start
        };
        (start, canvas.width())
    };
    canvas.fill_rect(x0, hy.start, x1, hy.end, 255);
}

fn draw_double_horizontal_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    v_outer: Span,
    is_left: bool,
) {
    let w = canvas.width();
    let hd = metrics.hy_double;
    let (top_x0, top_x1) = double_rail_range(arms.up == LineStyle::Double, metrics.vx_double, v_outer, w, is_left);
    let (bot_x0, bot_x1) = double_rail_range(arms.down == LineStyle::Double, metrics.vx_double, v_outer, w, is_left);
    canvas.fill_rect(top_x0, hd.first.start, top_x1, hd.first.end, 255);
    canvas.fill_rect(bot_x0, hd.second.start, bot_x1, hd.second.end, 255);
}

fn draw_vertical_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    h_outer: Span,
    is_up: bool,
) {
    let style = if is_up { arms.up } else { arms.down };
    match style {
        LineStyle::None => {}
        LineStyle::Light | LineStyle::Heavy => {
            draw_single_vertical_arm(canvas, metrics, arms, h_outer, is_up, style);
        }
        LineStyle::Double => {
            draw_double_vertical_arm(canvas, metrics, arms, h_outer, is_up);
        }
    }
}

fn draw_single_vertical_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    h_outer: Span,
    is_up: bool,
    style: LineStyle,
) {
    let opposite = if is_up { arms.down } else { arms.up };
    let vx = if style == LineStyle::Heavy {
        metrics.vx_heavy
    } else {
        metrics.vx_light
    };
    let both_double_h = arms.left == LineStyle::Double && arms.right == LineStyle::Double;
    let (y0, y1) = if is_up {
        let stop = if both_double_h && opposite == LineStyle::None {
            metrics.hy_double.first.end
        } else {
            h_outer.end
        };
        (0, stop)
    } else {
        let start = if both_double_h && opposite == LineStyle::None {
            metrics.hy_double.second.start
        } else {
            h_outer.start
        };
        (start, canvas.height())
    };
    canvas.fill_rect(vx.start, y0, vx.end, y1, 255);
}

fn draw_double_vertical_arm(
    canvas: &mut Canvas,
    metrics: StrokeMetrics,
    arms: Arms,
    h_outer: Span,
    is_up: bool,
) {
    let h = canvas.height();
    let vd = metrics.vx_double;
    let (left_y0, left_y1) = double_rail_range(arms.left == LineStyle::Double, metrics.hy_double, h_outer, h, is_up);
    let (right_y0, right_y1) = double_rail_range(arms.right == LineStyle::Double, metrics.hy_double, h_outer, h, is_up);
    canvas.fill_rect(vd.first.start, left_y0, vd.first.end, left_y1, 255);
    canvas.fill_rect(vd.second.start, right_y0, vd.second.end, right_y1, 255);
}

const fn double_rail_range(
    perp_is_double: bool,
    perp_double: super::DoubleSpan,
    perp_outer: Span,
    axis_len: u32,
    from_zero: bool,
) -> (u32, u32) {
    if from_zero {
        let end = if perp_is_double {
            perp_double.first.end
        } else {
            perp_outer.end
        };
        (0, end)
    } else {
        let start = if perp_is_double {
            perp_double.second.start
        } else {
            perp_outer.start
        };
        (start, axis_len)
    }
}

fn dash_segments(axis_len: u32, count: u32) -> Vec<(u32, u32)> {
    if axis_len == 0 || count == 0 {
        return Vec::new();
    }
    if axis_len < count.saturating_mul(2) {
        return vec![(0, axis_len)];
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let cell_start = (i * axis_len) / count;
        let cell_end = ((i + 1) * axis_len) / count;
        let cell_len = cell_end.saturating_sub(cell_start);
        let gap = (cell_len / 3).max(1);
        let dash_len = cell_len.saturating_sub(gap).max(1);
        out.push((cell_start, (cell_start + dash_len).min(axis_len)));
    }
    out
}

/// Fraction of each dash period filled when falling back to anti-aliased
/// subpixel dashes on narrow cells (`axis_len < count * 2`).
const SUBPIXEL_DASH_DUTY: f32 = 0.55;

fn draw_dash_horizontal(canvas: &mut Canvas, hy: Span, count: u32) {
    let w = canvas.width();
    if w >= count.saturating_mul(2) {
        for (x0, x1) in dash_segments(w, count) {
            canvas.fill_rect(x0, hy.start, x1, hy.end, 255);
        }
        return;
    }
    for x in 0..w {
        let alpha = fractional_dash_alpha(x, w, count);
        if alpha > 0 {
            canvas.fill_rect(x, hy.start, x + 1, hy.end, alpha);
        }
    }
}

fn draw_dash_vertical(canvas: &mut Canvas, vx: Span, count: u32) {
    let h = canvas.height();
    if h >= count.saturating_mul(2) {
        for (y0, y1) in dash_segments(h, count) {
            canvas.fill_rect(vx.start, y0, vx.end, y1, 255);
        }
        return;
    }
    for y in 0..h {
        let alpha = fractional_dash_alpha(y, h, count);
        if alpha > 0 {
            canvas.fill_rect(vx.start, y, vx.end, y + 1, alpha);
        }
    }
}

/// Exact pixel-interval overlap of `[pos, pos + 1)` against `count` evenly
/// spaced dash pulses across `0..axis_len`. Keeps 2/3/4-dash glyphs visibly
/// distinct from solid lines even at narrow 1x cell widths (e.g., 6-7px).
fn fractional_dash_alpha(pos: u32, axis_len: u32, count: u32) -> u8 {
    if axis_len == 0 || count == 0 {
        return 0;
    }
    let period = px::of(axis_len) / px::of(count);
    let dash_len = period * SUBPIXEL_DASH_DUTY;
    let p0 = px::of(pos);
    let p1 = p0 + 1.0;
    let mut covered = 0.0_f32;
    for i in 0..count {
        let d0 = px::of(i) * period;
        let d1 = d0 + dash_len;
        covered += (p1.min(d1) - p0.max(d0)).max(0.0);
    }
    Color::channel(covered)
}

/// Draws one of `╭╮╯╰` via a C1-continuous quarter-circle + tangent-ray SDF.
/// `go_right` selects right vs left arm; `go_down` selects down vs up arm.
fn draw_arc_corner(canvas: &mut Canvas, metrics: StrokeMetrics, go_right: bool, go_down: bool) {
    let w = canvas.width();
    let h = canvas.height();
    let cx = metrics.vx_light.center_f32();
    let cy = metrics.hy_light.center_f32();
    let half_w = px::of(metrics.light) * 0.5;
    let horiz_margin = cx.min(px::of(w) - cx) - 0.5;
    let vert_margin = cy.min(px::of(h) - cy) - 0.5;
    let radius = horiz_margin.min(vert_margin).max(0.5);
    let sx = if go_right { 1.0_f32 } else { -1.0_f32 };
    let sy = if go_down { 1.0_f32 } else { -1.0_f32 };

    for y in 0..h {
        let ly = (px::of(y) + 0.5 - cy) * sy;
        for x in 0..w {
            let lx = (px::of(x) + 0.5 - cx) * sx;
            let dist = arc_corner_sdf(lx, ly, radius);
            let alpha = Color::channel((half_w + 0.5 - dist).clamp(0.0, 1.0));
            if alpha > 0 {
                canvas.blend_max(x, y, alpha);
            }
        }
    }
}

/// Distance in canonical local frame where the curve turns from `(radius, 0)`
/// (going `+x`) through a quarter-circle centered at `(radius, radius)` to
/// `(0, radius)` (going `+y`).
fn arc_corner_sdf(lx: f32, ly: f32, radius: f32) -> f32 {
    if lx >= radius && ly <= radius {
        ly.abs()
    } else if ly >= radius && lx <= radius {
        lx.abs()
    } else if lx <= radius && ly <= radius {
        ((lx - radius).hypot(ly - radius) - radius).abs()
    } else {
        lx.min(ly)
    }
}

fn draw_diagonal(canvas: &mut Canvas, metrics: StrokeMetrics, up_right: bool, down_right: bool) {
    let w = px::of(canvas.width());
    let h = px::of(canvas.height());
    let thickness = px::of(metrics.light);
    if up_right {
        canvas.draw_line_aa(0.0, h, w, 0.0, thickness);
    }
    if down_right {
        canvas.draw_line_aa(0.0, 0.0, w, h, thickness);
    }
}
