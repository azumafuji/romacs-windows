//! Pure, zero-wgpu procedural rasterizer for terminal and UI geometric sprites.
//!
//! Rasterizes Box Drawing (`U+2500..=U+257F`), Block Elements (`U+2580..=U+259F`),
//! Braille Patterns (`U+2800..=U+28FF`), and Powerline Separators (`U+E0B0..=U+E0B3`)
//! into pixel-exact 8-bit grayscale coverage bitmaps aligned to exact cell edges.

use romacs_display_protocol::{Color, px};

mod blocks;
mod box_drawing;
mod braille;
mod powerline;

#[cfg(test)]
mod tests;

/// Maximum pixel dimension accepted for a procedural cell sprite.
const MAX_CELL_DIMENSION: u32 = 4096;

/// Discrete physical-pixel cell box supplied by layout for a procedural
/// geometric sprite: allocated interior width, height, horizontal bearing,
/// and ascent from the sprite top to the baseline.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) struct GeometricCellBox {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bearing_x: i32,
    pub(crate) ascent: i32,
}

impl GeometricCellBox {
    /// Converts logical layout cell dimensions minus `(left, right, vertical)`
    /// box-border insets into a discrete physical-pixel cell box so procedural
    /// geometric sprites stay inside a face's `:box` border.
    #[must_use]
    pub(crate) fn for_char_inset(
        c: char,
        logical_cell: (f32, f32, f32),
        box_insets: (f32, f32, f32),
        scale_factor: f32,
    ) -> Option<Self> {
        let (logical_width, logical_height, logical_ascent) = logical_cell;
        let (left_inset, right_inset, vert_inset) = box_insets;
        if !is_geometric_char(c)
            || !scale_factor.is_finite()
            || scale_factor <= 0.0
            || !logical_width.is_finite()
            || !logical_height.is_finite()
            || !logical_ascent.is_finite()
        {
            return None;
        }
        let inner_width = logical_width - left_inset - right_inset;
        let inner_height = logical_height - 2.0 * vert_inset;
        let inner_ascent = logical_ascent - vert_inset;
        let width = cell_size((inner_width * scale_factor).round());
        let height = cell_size((inner_height * scale_factor).round());
        if width == 0 || height == 0 {
            return None;
        }
        let bearing_x = cell_offset(left_inset * scale_factor);
        let ascent = cell_offset(inner_ascent * scale_factor);
        Some(Self {
            width,
            height,
            bearing_x,
            ascent,
        })
    }
}

/// Returns `true` when `c` is covered by the procedural geometric sprite rasterizer.
#[must_use]
pub(crate) const fn is_geometric_char(c: char) -> bool {
    matches!(
        c as u32,
        0x2500..=0x257F | 0x2580..=0x259F | 0x2800..=0x28FF | 0xE0B0..=0xE0B3
    )
}

/// Validated physical-pixel cell bitmap produced by procedural rasterization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GeometricBitmap {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<u8>,
}

/// Pixel-aligned 8-bit coverage canvas for a single cell.
pub(super) struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    pub(super) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width as usize).saturating_mul(height as usize)],
        }
    }

    pub(super) const fn width(&self) -> u32 {
        self.width
    }

    pub(super) const fn height(&self) -> u32 {
        self.height
    }

    pub(super) fn into_bitmap(self) -> GeometricBitmap {
        GeometricBitmap {
            width: self.width,
            height: self.height,
            pixels: self.pixels,
        }
    }

    /// Sets pixel `(x, y)` to the maximum of its current coverage and `alpha`.
    pub(super) fn blend_max(&mut self, x: u32, y: u32, alpha: u8) {
        if x < self.width && y < self.height {
            let idx = (y as usize) * (self.width as usize) + (x as usize);
            if let Some(slot) = self.pixels.get_mut(idx) {
                *slot = (*slot).max(alpha);
            }
        }
    }

    /// Fills the axis-aligned rectangle `[x0, x1) x [y0, y1)` with `alpha`.
    pub(super) fn fill_rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, alpha: u8) {
        let x_start = x0.min(self.width);
        let x_end = x1.min(self.width);
        let y_start = y0.min(self.height);
        let y_end = y1.min(self.height);
        if x_start >= x_end || y_start >= y_end {
            return;
        }
        let w = self.width as usize;
        for y in y_start..y_end {
            let row_start = (y as usize) * w;
            let row_slice = &mut self.pixels[row_start + x_start as usize..row_start + x_end as usize];
            for slot in row_slice {
                *slot = (*slot).max(alpha);
            }
        }
    }

    /// Draws an anti-aliased line segment from `(x0, y0)` to `(x1, y1)` with
    /// stroke thickness `thickness` in physical pixels.
    pub(super) fn draw_line_aa(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32) {
        let half_w = thickness.max(1.0) * 0.5;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        for y in 0..self.height {
            let py = px::of(y) + 0.5;
            for x in 0..self.width {
                let px = px::of(x) + 0.5;
                let dist = point_segment_distance(px, py, x0, y0, dx, dy, len_sq);
                let cov = (half_w + 0.5 - dist).clamp(0.0, 1.0);
                let alpha = Color::channel(cov);
                if alpha > 0 {
                    self.blend_max(x, y, alpha);
                }
            }
        }
    }
}

/// Inclusive-exclusive pixel span `[start, end)` along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    pub(super) start: u32,
    pub(super) end: u32,
}

impl Span {
    pub(super) fn centered(axis_len: u32, thickness: u32) -> Self {
        let thick = thickness.max(1).min(axis_len.max(1));
        let start = axis_len.saturating_sub(thick) / 2;
        Self {
            start,
            end: (start + thick).min(axis_len),
        }
    }

    pub(super) fn center_f32(self) -> f32 {
        (px::of(self.start) + px::of(self.end)) * 0.5
    }
}

/// Two parallel pixel spans separated by a clear gap for double box-drawing lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DoubleSpan {
    pub(super) first: Span,
    pub(super) second: Span,
}

impl DoubleSpan {
    pub(super) fn compute(axis_len: u32, light: u32) -> Self {
        if axis_len < 3 {
            let span = Span::centered(axis_len, 1);
            return Self {
                first: span,
                second: span,
            };
        }
        let thick = light.min((axis_len - 1) / 2).max(1);
        let max_gap = axis_len.saturating_sub(2 * thick);
        let gap = light.min(max_gap).max(1);
        let total = 2 * thick + gap;
        let first_start = axis_len.saturating_sub(total) / 2;
        let first_end = first_start + thick;
        let second_start = first_end + gap;
        let second_end = (second_start + thick).min(axis_len);
        Self {
            first: Span {
                start: first_start,
                end: first_end,
            },
            second: Span {
                start: second_start,
                end: second_end,
            },
        }
    }

    pub(super) const fn outer(self) -> Span {
        Span {
            start: self.first.start,
            end: self.second.end,
        }
    }
}

/// Calibrated stroke widths and center spans for a `(width, height)` cell.
#[derive(Debug, Clone, Copy)]
pub(super) struct StrokeMetrics {
    pub(super) light: u32,
    pub(super) vx_light: Span,
    pub(super) vx_heavy: Span,
    pub(super) vx_double: DoubleSpan,
    pub(super) hy_light: Span,
    pub(super) hy_heavy: Span,
    pub(super) hy_double: DoubleSpan,
}

impl StrokeMetrics {
    pub(super) fn for_cell(width: u32, height: u32) -> Self {
        let min_dim = width.min(height).max(1);
        let light = cell_size((px::of(width) / 8.0).round())
            .max(1)
            .min(min_dim);
        let heavy = (light.saturating_mul(2)).min(min_dim);
        Self {
            light,
            vx_light: Span::centered(width, light),
            vx_heavy: Span::centered(width, heavy),
            vx_double: DoubleSpan::compute(width, light),
            hy_light: Span::centered(height, light),
            hy_heavy: Span::centered(height, heavy),
            hy_double: DoubleSpan::compute(height, light),
        }
    }
}

/// Rasterizes a supported single geometric character into a `width x height`
/// 8-bit coverage bitmap, or returns `None` if unsupported or dimensions are invalid.
#[must_use]
pub(crate) fn rasterize_geometric_sprite(
    c: char,
    width: u32,
    height: u32,
) -> Option<GeometricBitmap> {
    if width == 0 || height == 0 || width > MAX_CELL_DIMENSION || height > MAX_CELL_DIMENSION {
        return None;
    }
    let cp = c as u32;
    let mut canvas = Canvas::new(width, height);
    match cp {
        0x2500..=0x257F => box_drawing::draw(cp, &mut canvas),
        0x2580..=0x259F => blocks::draw(cp, &mut canvas),
        0x2800..=0x28FF => braille::draw(cp, &mut canvas),
        0xE0B0..=0xE0B3 => powerline::draw(cp, &mut canvas),
        _ => return None,
    }
    Some(canvas.into_bitmap())
}

/// Euclidean distance from point `(px, py)` to segment `(x0, y0) -> (x0 + dx, y0 + dy)`.
pub(super) fn point_segment_distance(
    px: f32,
    py: f32,
    x0: f32,
    y0: f32,
    dx: f32,
    dy: f32,
    len_sq: f32,
) -> f32 {
    if len_sq <= f32::EPSILON {
        return (px - x0).hypot(py - y0);
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x0 + t * dx;
    let proj_y = y0 + t * dy;
    (px - proj_x).hypot(py - proj_y)
}

/// Keep procedural sprites inside their per-cell allocation limit.
pub(super) fn cell_size(value: f32) -> u32 {
    if value.is_finite() {
        px::extent(value).min(MAX_CELL_DIMENSION)
    } else {
        0
    }
}

pub(super) fn cell_offset(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let limit = px::of(MAX_CELL_DIMENSION);
    px::whole(value.clamp(-limit, limit))
}
