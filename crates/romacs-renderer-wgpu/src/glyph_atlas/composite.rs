//! Compose placed glyph images into one raster for a shaped cluster.

use super::{
    GlyphPixelKind, GlyphRenderMode, RasterContent, RasterGlyphImage, RasterizeResult,
    normalize_subpixel_mask,
};
use romacs_display_protocol::px;
use romacs_font::subpixel::FontconfigSubpixelOrder;

impl RasterGlyphImage {
    pub(super) fn into_pixels(
        self,
        mode: GlyphRenderMode,
        order: FontconfigSubpixelOrder,
    ) -> (Vec<u8>, GlyphPixelKind) {
        match self.content {
            RasterContent::Mask => (self.data, GlyphPixelKind::AlphaMask),
            RasterContent::Color => (self.data, GlyphPixelKind::ColorRgba),
            RasterContent::SubpixelMask if mode == GlyphRenderMode::Subpixel => {
                let pixels = self.width as usize * self.height as usize;
                (
                    normalize_subpixel_mask(&self.data, pixels, order),
                    GlyphPixelKind::SubpixelRgba,
                )
            }
            RasterContent::SubpixelMask => {
                let alpha = self.data.chunks_exact(3).map(|rgb| {
                    let sum = rgb.iter().copied().map(u16::from).sum::<u16>();
                    u8::try_from(sum / 3).unwrap_or(u8::MAX)
                });
                (alpha.collect(), GlyphPixelKind::AlphaMask)
            }
        }
    }
}

impl GlyphPixelKind {
    /// Plain masks stay tintable by the face. Color takes precedence over
    /// subpixel when both occur in one cluster.
    fn combined(self, other: Self) -> Self {
        match (self, other) {
            (Self::ColorRgba, _) | (_, Self::ColorRgba) => Self::ColorRgba,
            (Self::SubpixelRgba, _) | (_, Self::SubpixelRgba) => Self::SubpixelRgba,
            _ => Self::AlphaMask,
        }
    }
}

impl RasterizeResult {
    pub(super) fn composite(mut glyphs: Vec<Self>) -> Option<Self> {
        if glyphs.len() <= 1 {
            return glyphs.pop();
        }
        let mut raster = Self::canvas(&glyphs)?;
        for glyph in &glyphs {
            raster.overlay(glyph);
        }
        Some(raster)
    }

    fn canvas(glyphs: &[Self]) -> Option<Self> {
        let (mut left, mut top) = (f32::MAX, f32::MAX);
        let (mut right, mut bottom) = (f32::MIN, f32::MIN);
        let mut pixel_kind = GlyphPixelKind::AlphaMask;
        let mut advance_width = 0.0;
        for glyph in glyphs {
            // Bearing y is positive above the baseline.
            left = left.min(glyph.bearing_x);
            top = top.min(-glyph.bearing_y);
            right = right.max(glyph.bearing_x + px::of(glyph.width));
            bottom = bottom.max(-glyph.bearing_y + px::of(glyph.height));
            pixel_kind = pixel_kind.combined(glyph.pixel_kind);
            advance_width += glyph.advance_width;
        }
        let width = px::extent((right - left).ceil());
        let height = px::extent((bottom - top).ceil());
        let bytes = width
            .checked_mul(height)?
            .checked_mul(pixel_kind.material().bytes_per_pixel())?;
        if bytes == 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            pixel_data: vec![0; bytes as usize],
            bearing_x: left,
            bearing_y: -top,
            pixel_kind,
            advance_width,
        })
    }

    fn overlay(&mut self, glyph: &Self) {
        let x = px::extent((glyph.bearing_x - self.bearing_x).round());
        let y = px::extent((self.bearing_y - glyph.bearing_y).round());
        let width = glyph.width.min(self.width.saturating_sub(x));
        let height = glyph.height.min(self.height.saturating_sub(y));
        if width == 0 || height == 0 {
            return;
        }
        let src = glyph.pixel_kind.material().bytes_per_pixel() as usize;
        let dst = self.pixel_kind.material().bytes_per_pixel() as usize;
        let rows = glyph.pixel_data.chunks(glyph.width as usize * src);
        for (row, pixels) in rows.take(height as usize).enumerate() {
            let start = ((y as usize + row) * self.width as usize + x as usize) * dst;
            let out = &mut self.pixel_data[start..start + width as usize * dst];
            for (source, target) in pixels.chunks_exact(src).zip(out.chunks_exact_mut(dst)) {
                blend(source, target);
            }
        }
    }
}

/// Alpha-over in byte space. Mask pixels in an RGBA cluster contribute
/// white ink. In an all-mask cluster only the accumulated coverage is stored.
fn blend(source: &[u8], target: &mut [u8]) {
    let (rgb, alpha) = match *source {
        [coverage] => ([255; 3], coverage),
        [red, green, blue, alpha] => ([red, green, blue], alpha),
        _ => return,
    };
    if alpha == 0 {
        return;
    }
    let alpha = u16::from(alpha);
    let over = |value, old| {
        let sum = u16::from(value) * alpha + u16::from(old) * (255 - alpha);
        u8::try_from(sum / 255).unwrap_or(u8::MAX)
    };
    if let Some((coverage, color)) = target.split_last_mut() {
        *coverage = over(255_u8, *coverage);
        for (dst, src) in color.iter_mut().zip(rgb) {
            *dst = over(src, *dst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::types::Px;

    fn pixel(kind: GlyphPixelKind, data: &[u8], left: f32, top: f32) -> RasterizeResult {
        RasterizeResult {
            width: 1,
            height: 1,
            pixel_data: data.to_vec(),
            bearing_x: left,
            bearing_y: top,
            pixel_kind: kind,
            advance_width: 2.0,
        }
    }

    #[test]
    fn coverage_accumulates_at_joins_and_preserves_the_baseline() {
        let mask = GlyphPixelKind::AlphaMask;
        let joined = RasterizeResult::composite(vec![
            pixel(mask, &[128], -1.0, 3.0),
            pixel(mask, &[128], -1.0, 3.0),
            pixel(mask, &[255], 0.0, 2.0),
        ])
        .unwrap();
        assert_eq!(joined.pixel_kind, mask);
        assert_eq!((joined.width, joined.height), (2, 2));
        assert_eq!(Px(joined.bearing_x), Px(-1.0));
        assert_eq!(Px(joined.bearing_y), Px(3.0));
        assert_eq!(Px(joined.advance_width), Px(6.0));
        assert_eq!(joined.pixel_data, [191, 0, 0, 255]);
    }

    #[test]
    fn mixed_layers_use_white_mask_ink_and_keep_color_priority() {
        let joined = RasterizeResult::composite(vec![
            pixel(GlyphPixelKind::ColorRgba, &[255, 0, 0, 128], 0.0, 0.0),
            pixel(GlyphPixelKind::AlphaMask, &[128], 0.0, 0.0),
            pixel(GlyphPixelKind::SubpixelRgba, &[0, 255, 0, 0], 0.0, 0.0),
        ])
        .unwrap();
        assert_eq!(joined.pixel_kind, GlyphPixelKind::ColorRgba);
        assert_eq!(joined.pixel_data, [191, 128, 128, 191]);
    }

    #[test]
    fn subpixel_ink_keeps_subpixel_material_without_color() {
        let joined = RasterizeResult::composite(vec![
            pixel(GlyphPixelKind::AlphaMask, &[255], 0.0, 0.0),
            pixel(GlyphPixelKind::SubpixelRgba, &[0, 127, 255, 128], 0.0, 0.0),
        ])
        .unwrap();
        assert_eq!(joined.pixel_kind, GlyphPixelKind::SubpixelRgba);
        assert_eq!(joined.pixel_data, [127, 190, 255, 255]);
    }
}
