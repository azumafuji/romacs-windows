//! Outline glyph rasterization through Swash.
//!
//! Exact faces hand a [`swash::FontRef`] here, whether layout or the
//! fallback resolver chose them, so no two paths can drift in hinting, variation, emboldening, skew or
//! subpixel policy.

use swash::scale::image::{Content, Image};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format, Transform, Vector};

use super::variations::WGHT;
use super::{GlyphRenderMode, RasterContent, RasterGlyphImage, WgpuGlyphAtlas, synthetic_bold};
use crate::font_materializer::Tag;

/// How one outline glyph is drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct OutlineRequest<'a> {
    pub glyph_id: u16,
    /// Device pixels per em.
    pub px_size: f32,
    /// The axis values a variable face is set to; axes it lacks are skipped.
    pub variations: &'a [(Tag, f32)],
    /// The weight the face asked for, which decides synthetic emboldening
    /// against [`Self::face_weight`].
    pub requested_weight: u16,
    /// The font's own weight class.
    pub face_weight: u16,
    /// Skew upright outlines for an italic request.
    pub fake_italic: bool,
    pub hint: bool,
    /// Snap a pixel font's offset to whole pixels.
    pub pixel_font: bool,
    pub format: Format,
}

impl WgpuGlyphAtlas {
    /// The coverage format outlines are drawn in for `ENABLE_SUBPIXEL`.
    pub(super) fn outline_format(&self, enable_subpixel: bool) -> Format {
        if self.render_mode(enable_subpixel) == GlyphRenderMode::Subpixel {
            Format::Subpixel
        } else {
            Format::Alpha
        }
    }
}

/// Rasterize REQUEST from FONT: embedded color strikes first, then outlines.
///
/// Layered color outlines are not in this chain: Swash implements only COLR
/// version 0, so every COLR face is painted by the color stage before this is
/// reached. Keeping one implementation for both versions is the only way they
/// cannot drift.
pub(super) fn render_outline(
    context: &mut ScaleContext,
    font: swash::FontRef<'_>,
    request: &OutlineRequest<'_>,
) -> Option<RasterGlyphImage> {
    let font_axes = font.variations();
    let weight_axis = font_axes.find_by_tag(WGHT.0);
    // A bold face set in a family with no bold one is emboldened, as
    // fontconfig's `embolden' has cairo do for GNU: by an em/24 stroke.
    let embolden = if weight_axis.is_none() && synthetic_bold(request.requested_weight, request.face_weight) {
        request.px_size / 24.0
    } else {
        0.0
    };
    let mut builder = context.builder(font).size(request.px_size).hint(request.hint);
    if font_axes.len() > 0 {
        builder = builder.variations(request.variations.iter().filter_map(|&(tag, value)| {
            let axis = font_axes.find_by_tag(tag.0)?;
            Some(swash::Setting { tag: tag.0, value: value.clamp(axis.min_value(), axis.max_value()) })
        }));
    }
    let mut scaler = builder.build();
    let offset = if request.pixel_font { Vector::new(1.0, 0.0) } else { Vector::ZERO };
    let skew = request
        .fake_italic
        .then(|| Transform::skew(Angle::from_degrees(14.0), Angle::from_degrees(0.0)));
    Render::new(&[Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
        .format(request.format)
        .offset(offset)
        .transform(skew)
        .embolden(embolden)
        .render(&mut scaler, request.glyph_id)
        .map(raster_image)
}

fn raster_image(image: Image) -> RasterGlyphImage {
    RasterGlyphImage {
        left: image.placement.left,
        top: image.placement.top,
        width: image.placement.width,
        height: image.placement.height,
        data: image.data,
        content: match image.content {
            Content::Mask => RasterContent::Mask,
            Content::SubpixelMask => RasterContent::SubpixelMask,
            Content::Color => RasterContent::Color,
        },
    }
}
