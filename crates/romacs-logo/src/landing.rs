//! One-shot landing in braille. The ordinary logo frame is also the Lisp
//! still and loading screen, so only a moving landing takes this entrance.

use super::{BRAILLE, Cell, Layout, View, WORD, coordinate, frame, hash, layout, lit, raster_index};

const ENTRANCE_MILLIS: u16 = 2800;

/// Length of the entrance on both renderers, in milliseconds.
pub const ENTRANCE_MS: u64 = ENTRANCE_MILLIS as u64;

/// The moving landing at SECONDS of animation time in a valid VIEW.
#[must_use]
pub fn moving_frame(view: View, seconds: f64) -> Vec<Cell> {
    let t = seconds * 1000.0 / f64::from(ENTRANCE_MILLIS);
    if t >= 1.0 {
        return frame(view, seconds);
    }
    let layout = layout(view);
    let place = layout.placement;
    let (left, top, width, height) = place.mark;
    let unit = height / 2.0;
    let centre = (left + width / 2.0, top + unit);
    let mut cells = vec![(' ', None); layout.cells.len()];
    let loose = (1.0 - t / 0.43).max(0.0).powi(2);
    for (i, &(bits, colour)) in layout.cells.iter().enumerate() {
        let x = (0.5 + coordinate(i % view.cols)) * view.cell_aspect;
        let y = 0.5 + coordinate(i / view.cols);
        let dx = (x - centre.0) / unit;
        let dy = (y - centre.1) / unit;
        if colour == WORD {
            let letter = ((x - place.word.0) * 6.0 / place.word.2).floor().clamp(0.0, 5.0);
            let age = t - 0.48 - 0.052 * letter;
            if age >= 0.0 {
                cells[i] = cell(bits, lit(WORD, (1.0 - age * 8.0).max(0.0)));
            }
        } else if bits != 0 && loose > 0.0 {
            scatter(&mut cells, &layout, i, (dx, dy), loose);
        } else if t >= 0.43 {
            cells[i] = strike(bits, colour, (dx - 0.34).hypot(dy + 0.42), unit, t);
        }
    }
    cells
}

fn cell(bits: u8, colour: u32) -> Cell {
    (char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' '), Some(colour))
}

fn scatter(cells: &mut [Cell], layout: &Layout, i: usize, (dx, dy): (f64, f64), loose: f64) {
    let view = layout.view;
    let (bits, colour) = layout.cells[i];
    let (sin, cos) = (-loose * (4.7 - 2.85 * dx.hypot(dy))).sin_cos();
    let (left, top, width, height) = layout.placement.mark;
    let scale = height * 0.5 * (1.0 + 0.2 * loose);
    let col = (left + width * 0.5 + (dx * cos - dy * sin) * scale) / view.cell_aspect;
    let row = top + height * 0.5 + (dy * cos + dx * sin) * scale;
    if col >= 0.0 && col < coordinate(view.cols) && row >= 0.0 && row < coordinate(view.rows) {
        let seed = hash(i, 1);
        let dots = if loose > 0.08 * seed { BRAILLE[i % 8].2 } else { bits };
        cells[raster_index(row) * view.cols + raster_index(col)] = cell(dots, lit(colour, seed * loose));
    }
}

fn strike(bits: u8, colour: u32, distance: f64, unit: f64, t: f64) -> Cell {
    let wave = ((t - 0.47) * 8.0 - distance) * unit;
    if bits != 0 {
        return cell(bits, lit(colour, (1.0 - wave.abs() / 2.5).max(0.0)));
    }
    if t > 0.47 && t < 0.9 && wave.abs() < 0.5 {
        return cell(if wave > 0.0 { 0x15 } else { 0x2a }, 0x52_cf_ff);
    }
    (' ', None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparks_form_the_mark_then_the_ring_crosses_empty_space() {
        let view = View { cols: 120, rows: 40, cell_aspect: 0.5 };
        let sparks = moving_frame(view, 0.2);
        let wave = moving_frame(view, 1.64);
        assert!(sparks.iter().any(|c| c.1.is_some()));
        assert!(!sparks.iter().any(|c| c.1 == Some(WORD)));
        assert!(wave.iter().any(|c| c.1 == Some(0x52_cf_ff)));
        assert_eq!(moving_frame(view, 3.0), frame(view, 3.0));
    }
}
