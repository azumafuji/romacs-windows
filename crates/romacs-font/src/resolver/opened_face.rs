//! One exact face opened at one pixel size, as the resolver measures it.

use romacs_display_protocol::font::ResolvedGlyphId;
use romacs_display_protocol::px;

fn subpixels(value: impl Into<i64>) -> f32 {
    px::signed(value.into()) / 64.0
}

/// One opened exact face at one pixel size: glyph lookup and advance from
/// the same file face the metrics came from.
pub(super) enum OpenedFace {
    /// Scalable outlines: `FreeType`'s hinted advance, as GNU's Cairo backend.
    FreeType { face: freetype::Face, ascii: Option<i64> },
    /// Faces `FreeType` cannot size freely (colour bitmap strikes such as
    /// Noto Color Emoji's CBDT): design-unit advances scaled to the size.
    Sfnt {
        data: std::sync::Arc<Vec<u8>>,
        index: u32,
        pixel_size: f32,
    },
}

/// One glyph's measurements, in whole pixels as GNU's `text_extents` gives them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GlyphExtents {
    pub glyph: ResolvedGlyphId,
    pub advance: f32,
    /// Left and right bearings.
    pub left: f32,
    pub right: f32,
    /// How far the ink rises above and falls below the baseline
    /// (`ftcrfont_glyph_extents`: the ascent floored up from the bearing, the
    /// descent ceiled).
    pub ascent: f32,
    pub descent: f32,
}

impl OpenedFace {
    /// CH's glyph and advance in whole pixels.
    pub(super) fn glyph(&self, ch: char) -> Option<(ResolvedGlyphId, f32)> {
        match self {
            Self::FreeType { face, .. } => freetype_glyph(face, ch),
            Self::Sfnt { data, index, pixel_size } => {
                let face = ttf_parser::Face::parse(data, *index).ok()?;
                sfnt_glyph(&face, ch, *pixel_size).map(|(glyph, advance)| (ResolvedGlyphId::from(glyph.0), advance))
            }
        }
    }

    /// CH's glyph, advance, bearings and ink, read in one lookup.
    pub(super) fn extents(&self, ch: char) -> Option<GlyphExtents> {
        match self {
            Self::FreeType { face, .. } => {
                let (glyph, advance) = freetype_glyph(face, ch)?;
                let metrics = face.glyph().metrics();
                let left = subpixels(metrics.horiBearingX);
                let (top, height) = (subpixels(metrics.horiBearingY), subpixels(metrics.height));
                Some(GlyphExtents {
                    glyph,
                    advance,
                    left: left.floor(),
                    right: (left + subpixels(metrics.width)).ceil(),
                    ascent: top.ceil(),
                    descent: (height - top).ceil(),
                })
            }
            Self::Sfnt { data, index, pixel_size } => {
                let face = ttf_parser::Face::parse(data, *index).ok()?;
                let (glyph, advance) = sfnt_glyph(&face, ch, *pixel_size)?;
                let scale = pixel_size / f32::from(face.units_per_em());
                let (left, right, ascent, descent) = face.glyph_bounding_box(glyph).map_or((0.0, advance, 0.0, 0.0), |b| {
                    let px = |units: i16| f32::from(units) * scale;
                    (px(b.x_min).floor(), px(b.x_max).ceil(), px(b.y_max).ceil(), (-px(b.y_min)).ceil())
                });
                Some(GlyphExtents { glyph: ResolvedGlyphId::from(glyph.0), advance, left, right, ascent, descent })
            }
        }
    }
}

/// CH's glyph in FACE, loaded, and its advance.
fn freetype_glyph(face: &freetype::Face, ch: char) -> Option<(ResolvedGlyphId, f32)> {
    let glyph = face.get_char_index(ch as usize).filter(|&glyph| glyph != 0)?;
    // TARGET_LIGHT: Cairo under hintslight, as the metrics probe.
    face.load_glyph(glyph, freetype::face::LoadFlag::TARGET_LIGHT).ok()?;
    // GNU's Cairo/FreeType backend rounds the hinted 26.6 advance
    // to whole pixels (`ftcrfont_glyph_extents`, lround).
    let advance = crate::probe::hinted_pixels(face.glyph().metrics().horiAdvance);
    Some((ResolvedGlyphId::new(glyph), px::signed(advance)))
}

/// CH's glyph in the parsed FACE and its design-unit advance scaled to
/// `pixel_size`.
fn sfnt_glyph(face: &ttf_parser::Face<'_>, ch: char, pixel_size: f32) -> Option<(ttf_parser::GlyphId, f32)> {
    let glyph = face.glyph_index(ch).filter(|glyph| glyph.0 != 0)?;
    let units = f32::from(face.glyph_hor_advance(glyph)?);
    Some((glyph, (units * pixel_size / f32::from(face.units_per_em())).round()))
}

/// Vertical metrics and space advance from the sfnt tables, for faces
/// `FreeType` cannot size at an arbitrary pixel size.
pub(super) fn sfnt_metrics(data: &[u8], index: u32, pixel_size: f32) -> Option<crate::probe::FontPxMetrics> {
    let face = ttf_parser::Face::parse(data, index).ok()?;
    let scale = pixel_size / f32::from(face.units_per_em());
    let px = |units: f32| px::whole(units * scale);
    let ascent = px(f32::from(face.ascender())).max(0);
    let descent = px(-f32::from(face.descender())).max(0);
    let space = face
        .glyph_index(' ')
        .and_then(|glyph| face.glyph_hor_advance(glyph))
        .map_or(0, |units| px(f32::from(units)));
    Some(crate::probe::FontPxMetrics {
        pixel_size: px::extent(pixel_size.round().max(1.0)),
        height: ascent.checked_add(descent)?.max(1),
        ascent,
        descent,
        max_width: space,
        space_width: space,
        average_width: space,
        underline: face.underline_metrics().map_or_else(Default::default, |line| {
            romacs_display_protocol::font::FontUnderline::scaled(px(-f32::from(line.position)), px(f32::from(line.thickness)))
        }),
    })
}
