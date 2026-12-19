//! Which installed fonts paint in color.
//!
//! A color raster can resolve palette index `0xFFFF` to the text foreground
//! and is drawn untinted, so a color font's glyph identities fold the
//! foreground in.  A font is classified when it is installed.  One whose
//! exact face did not open then is classified again when failed faces are
//! retried ([`WgpuGlyphAtlas::clear`]), the only time the answer can change.

use romacs_display_protocol::font::{ResolvedFont, ResolvedFontId};
use rustc_hash::FxHashSet;

use super::WgpuGlyphAtlas;

/// The installed fonts that carry a color source this atlas paints itself.
#[derive(Debug, Default)]
pub(super) struct ColorFonts {
    color: FxHashSet<ResolvedFontId>,
    /// Outline fonts whose exact face did not open when classified.
    unclassified: FxHashSet<ResolvedFontId>,
}

impl ColorFonts {
    /// Whether the font installed under ID paints in color.
    pub(super) fn contains(&self, id: ResolvedFontId) -> bool {
        self.color.contains(&id)
    }

    /// Mark ID a color font, as a test's stand-in for classifying one.
    #[cfg(test)]
    pub(super) fn mark_color(&mut self, id: ResolvedFontId) {
        self.color.insert(id);
    }

    pub(super) fn clear(&mut self) {
        self.color.clear();
        self.unclassified.clear();
    }
}

impl WgpuGlyphAtlas {
    /// Classify FONT, installed under its id.
    pub(super) fn classify_font(&mut self, font: &ResolvedFont) {
        self.color_fonts.color.remove(&font.id);
        self.color_fonts.unclassified.remove(&font.id);
        if let Some(exact) = self.exact_face(font) {
            if self.color_glyph_rasterizer.has_color_sources(&exact) {
                self.color_fonts.color.insert(font.id);
            }
        } else {
            self.color_fonts.unclassified.insert(font.id);
        }
    }

    /// Classify again the installed fonts whose exact faces did not open.
    pub(super) fn retry_unclassified_fonts(&mut self) {
        for id in std::mem::take(&mut self.color_fonts.unclassified) {
            if let Some(font) = self.frame_fonts.get(&id).cloned() {
                self.classify_font(&font);
            }
        }
    }
}
