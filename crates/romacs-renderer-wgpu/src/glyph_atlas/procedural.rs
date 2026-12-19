//! Procedural cell-sprite bridges for [`WgpuGlyphAtlas`].

use super::geometric::{self, GeometricCellBox};
use super::{GlyphKey, GlyphPixelKind, RasterizeResult, WgpuGlyphAtlas};
use romacs_display_protocol::{BoxVerticalEdges, DeviceScale, px};
use romacs_display_protocol::face::{BoxLineWidth, BoxType, Face};
use romacs_display_protocol::types::FaceId;

/// Logical `(left, right, vertical)` box-border insets painted by
/// `box_tessellation` for `face` and `edges` at `scale_factor`.
fn box_border_insets(
    face: Option<&Face>,
    edges: BoxVerticalEdges,
    scale_factor: f32,
) -> (f32, f32, f32) {
    let Some(face) = face else {
        return (0.0, 0.0, 0.0);
    };
    let visible = face.box_line_width.is_visible()
        || face
            .box_vertical_line_width
            .is_some_and(BoxLineWidth::is_visible);
    if matches!(face.box_type, BoxType::None) || !visible {
        return (0.0, 0.0, 0.0);
    }
    let Ok(scale) = DeviceScale::new(scale_factor) else {
        return (0.0, 0.0, 0.0);
    };
    let border = face
        .box_line_width
        .logical_geometry(scale)
        .paint_thickness()
        .get();
    let side = face.box_vertical_line_width.map_or(border, |width| {
        width.logical_geometry(scale).paint_thickness().get()
    });
    let left = if edges.owns_left() { side } else { 0.0 };
    let right = if edges.owns_right() { side } else { 0.0 };
    (left, right, border)
}

impl GlyphKey {
    /// Construct a single-glyph render request without layout cell geometry.
    #[cfg(test)]
    pub(crate) fn new(
        charcode: u32,
        face_id: FaceId,
        font_size_bits: u32,
    ) -> Self {
        Self { charcode, face_id, font_size_bits, cell_box: None }
    }

    /// Construct a single-glyph render request carrying layout cell geometry
    /// (inset inside any visible `:box` borders) when `c` is a procedural
    /// geometric character.
    pub(crate) fn for_cell(
        c: char,
        face_id: FaceId,
        font_size_bits: u32,
        box_context: (Option<&Face>, BoxVerticalEdges),
        logical_cell: (f32, f32, f32, f32),
    ) -> Self {
        let (face, edges) = box_context;
        let (width, height, ascent, scale_factor) = logical_cell;
        let insets = box_border_insets(face, edges, scale_factor);
        Self {
            charcode: c as u32,
            face_id,
            font_size_bits,
            cell_box: GeometricCellBox::for_char_inset(
                c,
                (width, height, ascent),
                insets,
                scale_factor,
            ),
        }
    }
}

/// Rasterize GNU's `font_not_found_p` representation: a one-pixel empty
/// rectangle occupying the missing glyph's full advance and line height.
pub(super) fn rasterize_missing_glyph_box(
    advance_width: f32,
    line_height: f32,
    ascent: f32,
    scale_factor: f32,
) -> RasterizeResult {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let advance_width = if advance_width.is_finite() && advance_width > 0.0 {
        advance_width
    } else {
        1.0
    };
    let width = px::extent((advance_width * scale).round().max(1.0));
    let height = px::extent((line_height * scale).round().max(1.0));
    let mut pixel_data = vec![0; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            if x == 0 || x + 1 == width || y == 0 || y + 1 == height {
                pixel_data[(y * width + x) as usize] = 255;
            }
        }
    }
    RasterizeResult {
        width,
        height,
        pixel_data,
        bearing_x: 0.0,
        bearing_y: ascent.max(0.0) * scale,
        pixel_kind: GlyphPixelKind::AlphaMask,
        advance_width: advance_width * scale,
    }
}

impl WgpuGlyphAtlas {
    /// Resolve the physical cell box for a procedural geometric character:
    /// prefers layout's exact cell box (which reflects fallback row height and
    /// allocated host column width) and falls back to primary monospace face
    /// metrics when no cell box was supplied. Returns `None` for proportional
    /// (`PerGlyph`) fonts or degenerate metrics.
    fn resolve_geometric_cell_box(
        &self,
        face: &Face,
        cell_box: Option<GeometricCellBox>,
    ) -> Option<GeometricCellBox> {
        let primary = self.face_resolved_font(face)?;
        let cell_advance = primary.glyph_advance.cell_advance_px()?;
        if let Some(layout_box) = cell_box {
            return Some(layout_box);
        }
        let scale = self.scale_factor;
        if !scale.is_finite() || scale <= 0.0 || face.font_ascent <= 0 {
            return None;
        }
        let logical_height = face.font_ascent.checked_add(face.font_descent)?;
        let logical_height_u32 = u32::try_from(logical_height).ok()?;
        let logical_ascent_u32 = u32::try_from(face.font_ascent).ok()?;
        let width = geometric::cell_size((cell_advance * scale).round());
        let height = geometric::cell_size(
            (px::of(logical_height_u32) * scale).round(),
        );
        if width == 0 || height == 0 {
            return None;
        }
        let ascent = geometric::cell_offset(px::of(logical_ascent_u32) * scale);
        Some(GeometricCellBox {
            width,
            height,
            bearing_x: 0,
            ascent,
        })
    }

    /// Rasterize an isolated geometric character procedurally when the face
    /// provides valid fixed-cell/monospace metrics; returns `None` otherwise
    /// so proportional/icon fonts and degenerate metrics fall back safely.
    pub(super) fn try_rasterize_geometric_char(
        &self,
        c: char,
        face: Option<&Face>,
        cell_box: Option<GeometricCellBox>,
    ) -> Option<RasterizeResult> {
        if !geometric::is_geometric_char(c) {
            return None;
        }
        let face = face?;
        let resolved_box = self.resolve_geometric_cell_box(face, cell_box)?;
        let bitmap =
            geometric::rasterize_geometric_sprite(c, resolved_box.width, resolved_box.height)?;
        Some(RasterizeResult {
            width: bitmap.width,
            height: bitmap.height,
            pixel_data: bitmap.pixels,
            bearing_x: px::signed(i64::from(resolved_box.bearing_x)),
            bearing_y: px::signed(i64::from(resolved_box.ascent)),
            pixel_kind: GlyphPixelKind::AlphaMask,
            advance_width: px::of(resolved_box.width),
        })
    }
}
