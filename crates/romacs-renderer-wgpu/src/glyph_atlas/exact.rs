//! Drawing text in the exact faces layout resolved.
//!
//! Layout publishes each font as a durable face identity. The atlas opens
//! that face's bytes once ([`crate::font_materializer::ExactFaceCache`]) and
//! rasterizes, or shapes, from them directly: no font database, no second
//! selection, no synthetic family standing in for the face.

use romacs_display_protocol::face::Face;
use romacs_display_protocol::px;
use romacs_display_protocol::font::{FontReplay, ResolvedFont, ResolvedFontId, ResolvedGlyph};

use super::exact_shaping::shape_in_exact_face;
use super::itemize::{Coverage, visual_runs};
use super::outline::{OutlineRequest, render_outline};
use super::variations::variation_settings;
use super::{
    RasterGlyphImage, RasterizeResult, WgpuGlyphAtlas, effective_font_size, synthetic_italic,
};
use crate::font_materializer::ExactFace;

/// One glyph of an exact face, as the atlas is asked to draw it.
#[derive(Clone, Copy, Debug)]
pub(super) struct ExactGlyph {
    pub glyph_id: u16,
    /// Logical pixels per em.
    pub font_size: f32,
    pub enable_subpixel: bool,
}

impl WgpuGlyphAtlas {
    /// The exact outline face of FONT, when it has one that opens.
    pub(super) fn exact_face(&mut self, font: &ResolvedFont) -> Option<ExactFace> {
        let FontReplay::Swash { asset } = &font.replay;
        self.exact_faces.load(asset).ok().cloned()
    }

    /// The exact outline face of the installed font ID.
    pub(super) fn exact_face_for(&mut self, id: ResolvedFontId) -> Option<ExactFace> {
        let font = self.frame_fonts.get(&id)?.clone();
        self.exact_face(&font)
    }

    /// Rasterize GLYPH from FONT's exact face: its layered color source
    /// first, then the Swash chain.
    ///
    /// Layered color outlines come first because Swash has no COLR version 1
    /// implementation, and a version 1 face normally has no outline under its
    /// emoji glyphs either; the Swash chain would return an empty bitmap.
    /// The color sources ignore the synthetic-italic skew: engines skew
    /// outlines, not color artwork.
    pub(super) fn exact_glyph_image(
        &mut self,
        font: &ResolvedFont,
        glyph: ExactGlyph,
        face: Option<&Face>,
    ) -> Option<RasterGlyphImage> {
        let exact = self.exact_face(font)?;
        let variations = variation_settings(font.identity.variation_coords.as_slice(), font.weight);
        if let Some(image) = self.color_glyph_image(&exact, glyph, face, &variations) {
            return Some(image);
        }
        let request = OutlineRequest {
            glyph_id: glyph.glyph_id,
            px_size: glyph.font_size * self.scale_factor,
            variations: &variations,
            requested_weight: face.map_or(font.weight, |face| face.font_weight),
            face_weight: exact.weight(),
            fake_italic: synthetic_italic(face, font.slant),
            hint: true,
            pixel_font: false,
            format: self.outline_format(glyph.enable_subpixel),
        };
        render_outline(&mut self.scale_context, exact.swash(), &request)
    }

    /// The exact font layout resolved for TEXT under FACE: the font of the
    /// cluster's representative character, else the face's own font.
    ///
    /// This is the same choice layout makes, so text the renderer shapes
    /// itself lands in the face layout measured.
    pub(super) fn exact_font_for_text(&self, text: &str, face: &Face) -> Option<&ResolvedFont> {
        match romacs_font::cluster::representative_char_for_cluster(text) {
            Some(ch) => self
                .frame_char_fonts
                .get(&face.id)
                .and_then(|by_char| by_char.get(&ch))
                .and_then(|binding| self.frame_fonts.get(&binding.resolved_font_id)),
            None => self.face_resolved_font(face),
        }
    }

    /// Shape TEXT in its exact font, when it has one that covers it.
    fn shape_exact_text(&mut self, text: &str, face: &Face) -> Option<Vec<ResolvedGlyph>> {
        let font = self.exact_font_for_text(text, face)?.clone();
        let exact = self.exact_face(&font)?;
        let font_size = effective_font_size(Some(face.font_size), self.default_font_size);
        shape_visual_runs(&exact, &font, text, font_size)
    }

    /// IMAGE, GLYPH's raster, placed at GLYPH's pen position plus `pen_x`
    /// logical pixels; `None` when it has no pixels.
    pub(super) fn placed_sub_glyph(
        &self,
        image: RasterGlyphImage,
        glyph: &ResolvedGlyph,
        pen_x: f32,
        enable_subpixel: bool,
    ) -> Option<RasterizeResult> {
        let (width, height) = (image.width, image.height);
        if width == 0 || height == 0 {
            return None;
        }
        let scale = self.scale_factor;
        let left = px::signed(i64::from(image.left));
        let top = px::signed(i64::from(image.top));
        let (pixel_data, pixel_kind) = image.into_pixels(self.render_mode(enable_subpixel), self.subpixel_order);
        Some(RasterizeResult {
            bearing_x: ((pen_x + glyph.x) * scale).round() + left,
            bearing_y: (glyph.y * scale).round() + top,
            width,
            height,
            pixel_data,
            pixel_kind,
            advance_width: glyph.x_advance * scale,
        })
    }

    /// Rasterize TEXT that layout did not shape: in its exact font when that
    /// covers it, else through the fallback resolver.
    pub(super) fn rasterize_unpublished_text(
        &mut self,
        text: &str,
        face: Option<&Face>,
        enable_subpixel: bool,
    ) -> Option<RasterizeResult> {
        if let Some(face) = face
            && let Some(glyphs) = self.shape_exact_text(text, face)
        {
            let font_size = effective_font_size(Some(face.font_size), self.default_font_size);
            return self.rasterize_resolved_cluster(&glyphs, Some(face), font_size, enable_subpixel);
        }
        self.rasterize_fallback_text(text, face, enable_subpixel)
    }
}

/// The one font an exact face shapes all its text in.
struct OneFont;

impl Coverage for OneFont {
    type Font = ();

    fn font_for(&mut self, _: char) -> Option<()> {
        Some(())
    }

    fn covers(&mut self, (): &(), _: char) -> bool {
        true
    }
}

/// Shape TEXT in FACE, the exact face of FONT, run by run: its bidi runs in
/// visual order, each split by script and shaped in its own direction, the
/// glyphs placed one run after another.  `None` when a run cannot be shaped.
fn shape_visual_runs(face: &ExactFace, font: &ResolvedFont, text: &str, font_size: f32) -> Option<Vec<ResolvedGlyph>> {
    if text.is_ascii() {
        return shape_in_exact_face(face, font, text, font_size, Some(harfrust::Direction::LeftToRight));
    }
    let mut glyphs = Vec::new();
    let mut pen_x = 0.0;
    for run in visual_runs(text, &mut OneFont) {
        let mut shaped = shape_in_exact_face(face, font, &text[run.range.clone()], font_size, Some(run.direction()))?;
        let offset = u32::try_from(run.range.start).ok()?;
        for glyph in &mut shaped {
            glyph.x += pen_x;
            glyph.cluster_start += offset;
            glyph.cluster_end += offset;
        }
        pen_x += shaped.iter().map(|glyph| glyph.x_advance).sum::<f32>();
        glyphs.extend(shaped);
    }
    Some(glyphs)
}

#[cfg(test)]
#[path = "exact/tests.rs"]
mod tests;
