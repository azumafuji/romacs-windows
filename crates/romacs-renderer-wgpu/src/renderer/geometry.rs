//! CPU geometry for the renderer's solid and rounded rectangle pipelines.

use romacs_display_protocol::frame_glyphs::FringeBitmapData;
use romacs_display_protocol::{Color, Rect, px};

use crate::vertex::{RectInstance, RoundedRectVertex, SolidRect};

pub(super) fn add_rect<R: SolidRect>(
    vertices: &mut Vec<R>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: &Color,
) {
    R::push_solid(
        vertices,
        [x, y, x + width, y + height],
        [color.r, color.g, color.b, color.a],
    );
}

/// Centre a monochrome bitmap in its fringe column. Like GNU's
/// `draw_fringe_bitmap_1`, periodic motifs tile the whole row with phase
/// fixed to frame Y, so adjacent empty lines share one dotted grid.
pub(super) fn fringe_bitmap(
    vertices: &mut Vec<RectInstance>,
    cell: Rect,
    fg: &Color,
    bitmap: &FringeBitmapData,
) {
    if bitmap.width == 0 || bitmap.height == 0 || bitmap.bits.is_empty() {
        return;
    }
    let left = cell.x + ((cell.width - f32::from(bitmap.width)) * 0.5).max(0.0);
    let period = usize::from(bitmap.period);
    let (top, rows, phase) = if period > 0 {
        (cell.y, px::cells(cell.height), px::cells(cell.y) % period)
    } else {
        let spare = (cell.height - f32::from(bitmap.height)).max(0.0);
        let offset = match bitmap.align {
            1 => 0.0,   // top
            2 => spare, // bottom
            _ => spare * 0.5,
        };
        (cell.y + offset, bitmap.bits.len(), 0)
    };
    for row in 0..rows {
        let y = top + px::count(row);
        if y >= cell.bottom() {
            break;
        }
        let index = if period > 0 { (phase + row) % period } else { row };
        if let Some(&bits) = bitmap.bits.get(index) {
            fringe_runs(vertices, left, y, bits, bitmap.width.min(16), fg);
        }
    }
}

/// One quad per contiguous run of set bits, MSB first. Each bit occupies
/// one logical pixel, scaled by the rectangle pipeline on projection.
fn fringe_runs(vertices: &mut Vec<RectInstance>, left: f32, y: f32, bits: u16, width: u8, color: &Color) {
    let set = |column: u8| bits & (0x8000 >> column) != 0;
    let mut column = 0;
    while column < width {
        if !set(column) {
            column += 1;
            continue;
        }
        let start = column;
        column += 1;
        while column < width && set(column) {
            column += 1;
        }
        add_rect(
            vertices,
            left + f32::from(start),
            y,
            f32::from(column - start),
            1.0,
            color,
        );
    }
}

pub(super) fn add_rounded_rect(
    vertices: &mut Vec<RoundedRectVertex>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    border_width: f32,
    corner_radius: f32,
    color: &Color,
) {
    rounded_quad(
        vertices,
        (x, y, width, height),
        [border_width, corner_radius],
        color,
        [0.0, 1.0],
        1.0,
    );
}

#[derive(Clone, Copy)]
pub(super) enum Light {
    Shadow(f32),
    Glow(f32),
}

pub(super) fn add_light(
    vertices: &mut Vec<RoundedRectVertex>,
    rect: (f32, f32, f32, f32),
    corner_radius: f32,
    color: &Color,
    light: Light,
) {
    // Style IDs and falloff distances read by rounded_rect.wgsl.
    let (style, padding) = match light {
        Light::Shadow(sigma) => ([11.0, sigma], sigma * 3.0 + 1.0),
        Light::Glow(reach) => ([12.0, reach], reach + 1.0),
    };
    rounded_quad(vertices, rect, [0.0, corner_radius], color, style, padding);
}

fn rounded_quad(
    vertices: &mut Vec<RoundedRectVertex>,
    (x, y, width, height): (f32, f32, f32, f32),
    params: [f32; 2],
    color: &Color,
    [style, speed]: [f32; 2],
    padding: f32,
) {
    let (x0, y0) = (x - padding, y - padding);
    let (x1, y1) = (x + width + padding, y + height + padding);
    let corners = [[x0, y0], [x1, y0], [x0, y1], [x1, y0], [x1, y1], [x0, y1]];
    vertices.extend(corners.map(|position| RoundedRectVertex {
        position,
        color: [color.r, color.g, color.b, color.a],
        rect_min: [x, y],
        rect_max: [x + width, y + height],
        params,
        style_params: [style, speed, 0.0, 0.0],
        color2: [0.0; 4],
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fringe_bits_merge_into_runs_and_keep_phase_across_rows() {
        let bitmap = FringeBitmapData {
            bits: vec![0xC800, 0x3000],
            width: 5,
            height: 2,
            period: 2,
            align: 0,
        };
        let mut runs = Vec::new();
        let fg = Color::rgb(1.0, 0.0, 0.0);
        for cell in [Rect::new(1.0, 3.0, 7.0, 1.0), Rect::new(1.0, 4.0, 7.0, 2.0)] {
            fringe_bitmap(&mut runs, cell, &fg, &bitmap);
        }
        let run = |bounds| RectInstance {
            bounds,
            color: [1.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(
            runs,
            [
                run([4.0, 3.0, 6.0, 4.0]),
                run([2.0, 4.0, 4.0, 5.0]),
                run([6.0, 4.0, 7.0, 5.0]),
                run([4.0, 5.0, 6.0, 6.0]),
            ]
        );
    }
}
