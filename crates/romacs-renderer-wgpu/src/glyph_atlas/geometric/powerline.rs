//! Procedural rasterizer for Powerline separator glyphs (`U+E0B0..=U+E0B3`).

use romacs_display_protocol::{Color, px};
use super::{Canvas, StrokeMetrics};

const SUB_ROWS: u32 = 8;

/// Draws a Powerline separator (`U+E0B0..=U+E0B3`) onto `canvas`.
pub(super) fn draw(cp: u32, canvas: &mut Canvas) {
    let metrics = StrokeMetrics::for_cell(canvas.width(), canvas.height());
    match cp {
        0xE0B0 => draw_solid_triangle(canvas, true),
        0xE0B1 => draw_thin_chevron(canvas, px::of(metrics.light), true),
        0xE0B2 => draw_solid_triangle(canvas, false),
        0xE0B3 => draw_thin_chevron(canvas, px::of(metrics.light), false),
        _ => {}
    }
}

/// Draws a solid anti-aliased triangle spanning the full cell height and width.
/// When `point_right` is `true`, the flat edge is at `x = 0` and tip at `(w, h/2)`.
fn draw_solid_triangle(canvas: &mut Canvas, point_right: bool) {
    let w = canvas.width();
    let h = canvas.height();
    let wf = px::of(w);
    let hf = px::of(h);
    let inv_sub = 1.0 / px::of(SUB_ROWS);

    for py in 0..h {
        let row_y = px::of(py);
        for px in 0..w {
            let eval_x = if point_right { px } else { w - 1 - px };
            let col_x = px::of(eval_x);
            let mut sum = 0.0_f32;
            for sub in 0..SUB_ROWS {
                let sy = row_y + (px::of(sub) + 0.5) * inv_sub;
                let norm = (2.0 * sy / hf - 1.0).abs();
                let x_edge = wf * (1.0 - norm);
                sum += (x_edge - col_x).clamp(0.0, 1.0);
            }
            let alpha = Color::channel(sum * inv_sub);
            if alpha > 0 {
                canvas.blend_max(px, py, alpha);
            }
        }
    }
}

/// Draws an anti-aliased thin chevron (`>` when `point_right`, `<` otherwise).
fn draw_thin_chevron(canvas: &mut Canvas, thickness: f32, point_right: bool) {
    let wf = px::of(canvas.width());
    let hf = px::of(canvas.height());
    let mid_y = hf * 0.5;
    if point_right {
        canvas.draw_line_aa(0.0, 0.0, wf, mid_y, thickness);
        canvas.draw_line_aa(wf, mid_y, 0.0, hf, thickness);
    } else {
        canvas.draw_line_aa(wf, 0.0, 0.0, mid_y, thickness);
        canvas.draw_line_aa(0.0, mid_y, wf, hf, thickness);
    }
}
