//! Procedural rasterizer for Unicode Braille Patterns (`U+2800..=U+28FF`).

use romacs_display_protocol::px;
use super::{Canvas, cell_size};

/// Standard 8-dot Unicode Braille bit positions indexed by `[row][col]`.
const DOT_BITS: [[u8; 2]; 4] = [
    [0x01, 0x08],
    [0x02, 0x10],
    [0x04, 0x20],
    [0x40, 0x80],
];

/// Draws a Braille Pattern character (`U+2800..=U+28FF`) onto `canvas`.
/// `U+2800` (blank) leaves `canvas` empty.
pub(super) fn draw(cp: u32, canvas: &mut Canvas) {
    let Ok(bits) = u8::try_from(cp.saturating_sub(0x2800)) else {
        return;
    };
    if bits == 0 {
        return;
    }
    let w = canvas.width();
    let h = canvas.height();
    let half_w = (w / 2).max(1);
    let quarter_h = (h / 4).max(1);

    let dot_w = cell_size((px::of(w) * 0.25).round())
        .max(1)
        .min(half_w.saturating_sub(1).max(1));
    let dot_h = dot_w.min(quarter_h.saturating_sub(1).max(1));

    let left_col = half_w.saturating_sub(dot_w) / 2;
    let right_col = w.saturating_sub(left_col + dot_w);
    let col_offsets = [left_col, right_col];

    for (row, row_bits) in (0_u32..).zip(DOT_BITS.iter()) {
        let y_top = (row * h) / 4;
        let y_bot = ((row + 1) * h) / 4;
        let y0 = y_top + y_bot.saturating_sub(y_top).saturating_sub(dot_h) / 2;
        let y1 = (y0 + dot_h).min(h);
        for (col_idx, &bit) in row_bits.iter().enumerate() {
            if bits & bit != 0 {
                let x0 = col_offsets[col_idx];
                let x1 = (x0 + dot_w).min(w);
                canvas.fill_rect(x0, y0, x1, y1, 255);
            }
        }
    }
}
