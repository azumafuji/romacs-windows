//! Color glyph rasterization for exact faces Swash cannot paint.
//!
//! Swash's color-outline source only understands COLR version 0's layer
//! records.  A version 1 face keeps its paints in `BaseGlyphList`, and its
//! emoji glyphs usually have empty `glyf` outlines, so a `COLRv1` font draws
//! *nothing*: not the color layers, not a monochrome fallback.  This module
//! traverses the paint graph with ttf-parser and rasterizes it with tiny-skia,
//! producing the placement and pixel conventions the Swash-backed path
//! produces, so callers cannot tell the two apart.  `SVG ` table documents —
//! the other source Swash never paints — render through usvg and resvg with
//! the same conventions.
//!
//! The face's bytes are the caller's [`ExactFace`], already read and, for a
//! webfont, decoded: this module reads no file. It classifies each face once
//! and keeps that answer while the face lives.

mod colr;
mod svg;

use super::ExactFace;
use super::raster_sources::{ColorGlyphSource, SfntFaceRasterSources, classify_sfnt_face};
use romacs_display_protocol::px;
use std::collections::HashMap;

/// Limit color glyph surfaces to 1024² pixels. A typical 128px emoji
/// occupies about 160px on a side.
fn raster_size(width: f32, height: f32) -> Option<(u32, u32)> {
    const SIDE: std::ops::RangeInclusive<f32> = 1.0..=1024.0;
    if SIDE.contains(&width) && SIDE.contains(&height) {
        Some((px::extent(width), px::extent(height)))
    } else {
        None
    }
}

/// A rasterized color glyph, positioned relative to the pen origin.
///
/// `left`/`top` follow the same convention Swash's placement uses: `left` is
/// the horizontal offset from the pen to the bitmap's left column, and `top`
/// is the offset from the baseline to the bitmap's top row, positive upwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorGlyphRaster {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// Straight-alpha sRGB RGBA, row-major, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
    /// The source that painted it, for tracing and tests.
    pub source: ColorGlyphSource,
}

/// Variation axis tag, as OpenType spells it.
pub use ttf_parser::Tag;

/// Everything one glyph rasterization depends on.
#[derive(Clone, Copy, Debug)]
pub struct ColorGlyphRequest<'a> {
    pub glyph_id: u16,
    /// Device pixels, including the device scale factor.
    pub px_size: f32,
    /// CPAL palette index.
    pub palette: u16,
    /// Text foreground; palette index `0xFFFF` resolves to it.
    pub foreground: [u8; 4],
    /// Sub-pixel bin offsets in device pixels.
    pub offset: (f32, f32),
    /// Variable-font settings as (axis tag, user value).
    pub variations: &'a [(Tag, f32)],
}

impl Default for ColorGlyphRequest<'_> {
    fn default() -> Self {
        Self {
            glyph_id: 0,
            px_size: 16.0,
            palette: 0,
            foreground: [0, 0, 0, 255],
            offset: (0.0, 0.0),
            variations: &[],
        }
    }
}

/// An exact face with the color sources it carries.
#[derive(Clone, Debug)]
struct ColorFaceBytes {
    face: ExactFace,
    sources: SfntFaceRasterSources,
}

impl ColorFaceBytes {
    fn face(&self) -> Option<ttf_parser::Face<'_>> {
        ttf_parser::Face::parse(self.face.bytes(), self.face.index()).ok()
    }
}

/// Rasterizes color glyphs for exact source faces.
///
/// One instance is owned by whichever component rasterizes glyphs; faces are
/// keyed by the Swash key their [`ExactFace`] minted when it opened.
#[derive(Debug, Default)]
pub struct ColorGlyphRasterizer {
    /// `None` marks a face no source in this module can paint, so a repeated
    /// miss costs a hash lookup instead of a table walk.
    faces: HashMap<swash::CacheKey, Option<ColorFaceBytes>>,
}

impl ColorGlyphRasterizer {
    /// An empty rasterizer; faces are opened and classified on demand.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop every cached face.  Called at font-generation boundaries, where a
    /// path may now resolve to different bytes.
    pub fn clear(&mut self) {
        self.faces.clear();
    }

    /// Whether FACE carries a color source this rasterizer can paint.
    ///
    /// Classifies the face once; the answer then rides the face
    /// cache, so a caller that must decide something per face (such as
    /// whether a glyph's raster can depend on the text foreground) pays for
    /// the table walk only once.
    pub fn has_color_sources(&mut self, face: &ExactFace) -> bool {
        self.ensure_face(face).is_some()
    }

    /// Classify and cache one exact face; `None` when no source in this
    /// module can paint it.
    fn ensure_face(&mut self, face: &ExactFace) -> Option<&ColorFaceBytes> {
        self.faces
            .entry(face.swash().key)
            .or_insert_with(|| {
                let sources = classify_sfnt_face(face.bytes(), face.index())?;
                sources.color_glyph_sources().next()?;
                Some(ColorFaceBytes { face: face.clone(), sources })
            })
            .as_ref()
    }

    /// Rasterize `request` from FACE.
    ///
    /// `None` when the face carries no color source this module implements,
    /// or when the source paints nothing for this glyph; the caller then
    /// falls back to monochrome outlines.
    pub fn rasterize(
        &mut self,
        face: &ExactFace,
        request: &ColorGlyphRequest<'_>,
    ) -> Option<ColorGlyphRaster> {
        if !request.px_size.is_finite() || request.px_size <= 0.0 {
            return None;
        }
        let face = self.ensure_face(face)?;

        for source in face.sources.color_glyph_sources() {
            match source {
                ColorGlyphSource::Colr => {
                    if let Some(raster) = colr::paint_colr_glyph(face, request) {
                        return Some(raster);
                    }
                }
                ColorGlyphSource::SvgDocuments => {
                    if let Some(parsed) = face.face()
                        && let Some(raster) = svg::paint_svg_glyph(&parsed, request)
                    {
                        return Some(raster);
                    }
                }
                // Embedded color strikes rasterize through Swash's source
                // chain, which the caller drives.
                ColorGlyphSource::EmbeddedColorBitmaps => {}
            }
        }
        None
    }
}

#[cfg(test)]
#[path = "color_glyph/tests/color_glyph_test.rs"]
mod tests;

#[cfg(test)]
#[path = "color_glyph/tests/support.rs"]
mod test_support;

#[cfg(test)]
#[path = "color_glyph/tests/svg_test.rs"]
mod svg_tests;

#[cfg(test)]
#[path = "color_glyph/tests/synthetic_colr_test.rs"]
mod synthetic_colr_tests;

#[cfg(test)]
#[path = "color_glyph/tests/colr_tables.rs"]
mod colr_tables;

#[cfg(test)]
#[path = "color_glyph/tests/gradient_test.rs"]
mod gradient_tests;
