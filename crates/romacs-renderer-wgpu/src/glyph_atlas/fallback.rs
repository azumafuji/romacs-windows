//! The cold font fallback: text no exact face layout published can draw.
//!
//! Normal GUI text never comes here. Layout resolves every font, and text
//! layout did not shape is shaped in its exact face (`exact.rs`). What is
//! left is text with no exact face to draw in: faceless renderer text before
//! a frame named a default face, a face layout published no font for, a
//! font that does not open, or a cluster the exact face lacks a glyph for.
//! A font resolver of the atlas's own, opened on the first such miss and
//! never before, finds the fonts covering the text's runs (`itemize.rs`); each
//! run is shaped and drawn in its exact face like any other
//! text, and counted (design §10 "emergency fallback").

use romacs_display_protocol::face::{Face, FaceAttributes};
use romacs_display_protocol::font::{FontSlantKind, ResolvedFont};
use romacs_font::{FontRequest, FontResolver};

use super::itemize::{Coverage, visual_runs};

use super::exact::ExactGlyph;
use super::exact_shaping::shape_in_exact_face;
use super::{RasterizeResult, WgpuGlyphAtlas, effective_font_size};

/// The fallback's font resolver, opened on first use.
///
/// Its font ids are its own: they never enter the atlas's frame font table,
/// where layout's ids live.
#[derive(Default)]
pub(super) enum FallbackFonts {
    /// No miss has come yet.
    #[default]
    Unopened,
    Open(Box<FontResolver>),
    /// The platform catalog is unavailable.
    Unavailable,
}

impl FallbackFonts {
    /// The resolver, opening it on first use.
    fn resolver(&mut self) -> Option<&mut FontResolver> {
        if matches!(self, Self::Unopened) {
            *self = FontResolver::new().map_or_else(
                |error| {
                    tracing::warn!(target: "font_boundary", %error, "fallback font resolver unavailable");
                    Self::Unavailable
                },
                |resolver| Self::Open(Box::new(resolver)),
            );
        }
        match self {
            Self::Open(resolver) => Some(resolver),
            Self::Unopened | Self::Unavailable => None,
        }
    }

    /// Whether a miss has opened the resolver.
    #[cfg(test)]
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::Unopened)
    }
}

/// The fallback resolver's fonts, in one request's style.
struct ResolverFonts<'a> {
    resolver: &'a mut FontResolver,
    request: &'a FontRequest,
}

impl Coverage for ResolverFonts<'_> {
    type Font = ResolvedFont;

    fn font_for(&mut self, ch: char) -> Option<ResolvedFont> {
        self.resolver
            .resolve_char(self.request, ch)
            .inspect_err(|error| tracing::debug!(target: "font_boundary", %error, "fallback found no font"))
            .ok()
            .map(|resolution| resolution.font)
    }

    fn covers(&mut self, font: &ResolvedFont, ch: char) -> bool {
        self.resolver.glyph_in_font(font, ch).is_some()
    }
}

impl WgpuGlyphAtlas {
    /// Shape and rasterize TEXT in the fonts the fallback resolver finds for
    /// it, compositing its glyphs into one raster.
    pub(super) fn rasterize_fallback_text(
        &mut self,
        text: &str,
        face: Option<&Face>,
        enable_subpixel: bool,
    ) -> Option<RasterizeResult> {
        self.count_fallback(text, face);
        let font_size = effective_font_size(face.map(|f| f.font_size), self.default_font_size);
        let request = self.fallback_request(text, face, font_size);
        let runs = visual_runs(text, &mut ResolverFonts { resolver: self.fallback.resolver()?, request: &request });
        let mut sub_glyphs = Vec::new();
        let mut pen_x = 0.0;
        for run in runs {
            let direction = run.direction();
            let font = run.font;
            let Some(exact) = self.exact_face(&font) else {
                continue;
            };
            let Some(glyphs) = shape_in_exact_face(&exact, &font, &text[run.range], font_size, Some(direction)) else {
                continue;
            };
            for glyph in &glyphs {
                let Some(glyph_id) = glyph.glyph_id.as_u16() else {
                    continue;
                };
                let exact_glyph = ExactGlyph { glyph_id, font_size, enable_subpixel };
                if let Some(image) = self.exact_glyph_image(&font, exact_glyph, face)
                    && let Some(sub) = self.placed_sub_glyph(image, glyph, pen_x, enable_subpixel)
                {
                    sub_glyphs.push(sub);
                }
            }
            pen_x += glyphs.iter().map(|glyph| glyph.x_advance).sum::<f32>();
        }
        RasterizeResult::composite(sub_glyphs)
    }

    /// What the fallback selects TEXT's fonts by: the family, weight and
    /// slant of the font layout resolved for it when there is one, else the
    /// face's own request, else the generic monospace family.
    fn fallback_request(&self, text: &str, face: Option<&Face>, font_size: f32) -> FontRequest {
        let Some(face) = face else {
            return FontRequest::new("monospace", font_size);
        };
        if let Some(font) = self.exact_font_for_text(text, face) {
            return FontRequest::new(font.family.clone(), font_size)
                .with_weight(font.weight)
                .with_slant(font.slant)
                .with_width(font.width);
        }
        tracing::trace!(target: "font_boundary", face_id = face.id.get(), text, "render-side exact font missing");
        let slant = if face.attributes.contains(FaceAttributes::ITALIC) {
            FontSlantKind::Italic
        } else {
            FontSlantKind::Normal
        };
        FontRequest::new(face.font_family.clone(), font_size)
            .with_weight(face.font_weight)
            .with_slant(slant)
    }

    /// Count TEXT's trip here when no exact face was there to draw it: no
    /// face, no font layout published, or an exact font that does not open.
    /// Text whose exact face opens comes here only for a glyph it lacks.
    fn count_fallback(&mut self, text: &str, face: Option<&Face>) {
        let Some(face) = face else {
            // Faceless text before any frame gave a default face.
            self.unresolved_face_text_total += 1;
            return;
        };
        if let Some(font) = self.exact_font_for_text(text, face).cloned() {
            self.record_unopenable_exact_font(face, &font, text);
        }
        if self.face_resolved_font(face).is_none() {
            self.record_emergency_font_fallback(face, "layout published no font identity");
        }
    }

    fn record_unopenable_exact_font(&mut self, face: &Face, font: &ResolvedFont, text: &str) {
        if self.exact_face(font).is_some() {
            return;
        }
        let reason = if romacs_font::cluster::representative_char_for_cluster(text).is_some() {
            "exact char font is not openable"
        } else {
            "exact primary font is not openable"
        };
        self.record_emergency_font_fallback(face, reason);
    }

    fn record_emergency_font_fallback(&mut self, face: &Face, reason: &'static str) {
        self.unresolved_face_text_total += 1;
        if self.unresolved_face_warned.insert(face.id) {
            tracing::warn!(
                target: "font_boundary",
                face_id = face.id.get(),
                family = %face.font_family,
                weight = face.font_weight,
                lisp_name = face.lisp_name.as_deref().unwrap_or(""),
                reason,
                "resolved GUI font could not be replayed; using emergency font fallback"
            );
        }
    }
}

#[cfg(test)]
#[path = "fallback/tests.rs"]
mod tests;
