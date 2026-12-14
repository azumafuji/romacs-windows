//! How a `(surface :id ID ...)` glyph presents its texture: where in the
//! glyph's box the picture draws, which part of the texture shows there,
//! and which texture point a pointer in the box is over.
//!
//! One pure placement serves the renderer's draw and the render thread's
//! hit test, so the two can never disagree about a pixel.

use crate::{Rect, px};

/// How a surface's texture fits its glyph's box (`:fit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, romacs_snapshot::Snapshot)]
pub enum SurfaceFit {
    /// The surface's own: [`SurfaceFit::Native`] for another process's
    /// pictures, [`SurfaceFit::Fill`] for a shader, model or document.
    #[default]
    Default,
    /// One texture pixel per device pixel from the box's top-left, cropped
    /// where the texture is larger, short where it is smaller.
    Native,
    /// The largest rectangle of the picture's aspect centered in the box.
    Contain,
    /// The whole box, stretched.
    Fill,
}

/// How the texture is sampled where it is scaled (`:filter`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, romacs_snapshot::Snapshot)]
pub enum SurfaceFilter {
    #[default]
    Linear,
    /// Each device pixel takes its nearest texel: pixel art stays sharp.
    Nearest,
}

/// A surface glyph's `:fit`, `:aspect` (width over height, which
/// [`SurfaceFit::Contain`] keeps instead of the texture's) and `:filter`.
///
/// Equal bit for bit, so it can be `Eq` and `Hash` with an `f32` inside.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize, romacs_snapshot::Snapshot)]
pub struct SurfacePresentation {
    pub fit: SurfaceFit,
    pub aspect: Option<f32>,
    pub filter: SurfaceFilter,
}

impl SurfacePresentation {
    fn key(&self) -> (SurfaceFit, Option<u32>, SurfaceFilter) { (self.fit, self.aspect.map(f32::to_bits), self.filter) }
}

impl PartialEq for SurfacePresentation {
    fn eq(&self, other: &Self) -> bool { self.key() == other.key() }
}

impl Eq for SurfacePresentation {}

impl std::hash::Hash for SurfacePresentation {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) { self.key().hash(state); }
}

/// Where a surface draws, in logical frame pixels, and the part of its
/// texture that shows there, in normalized coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePlacement {
    pub rect: Rect,
    /// `(u_min, v_min, u_max, v_max)`.
    pub uv: (f32, f32, f32, f32),
}

const FULL_UV: (f32, f32, f32, f32) = (0.0, 0.0, 1.0, 1.0);

/// Where a surface glyph's box `(x, y, width, height)` (logical pixels)
/// shows a texture `texture_px` device pixels in size, at `scale` device
/// pixels per logical one, as PRES fits it (`Default` being `default_fit`,
/// and Fill when that is `Default` too). None when nothing draws.
#[must_use]
pub fn surface_place(pres: SurfacePresentation, default_fit: SurfaceFit, glyph_box: (f32, f32, f32, f32), texture_px: (u32, u32), scale: f32) -> Option<SurfacePlacement> {
    let (x, y, width, height) = glyph_box;
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let fit = if pres.fit == SurfaceFit::Default { default_fit } else { pres.fit };
    match fit {
        SurfaceFit::Native => native(glyph_box, texture_px, scale),
        SurfaceFit::Contain => contain(glyph_box, aspect(pres.aspect, texture_px)?),
        SurfaceFit::Fill | SurfaceFit::Default => Some(SurfacePlacement { rect: Rect::new(x, y, width, height), uv: FULL_UV }),
    }
}

/// The aspect `Contain` keeps: ASKED when it is a usable ratio, else the
/// texture's; None for an empty texture.
fn aspect(asked: Option<f32>, (width, height): (u32, u32)) -> Option<f32> {
    if let Some(ratio) = asked.filter(|r| r.is_finite() && *r > 0.0) {
        return Some(ratio);
    }
    let ratio = px::of(width) / px::of(height);
    (width > 0 && height > 0).then_some(ratio)
}

/// The largest rectangle of RATIO centered in the box.
fn contain((x, y, width, height): (f32, f32, f32, f32), ratio: f32) -> Option<SurfacePlacement> {
    let (w, h) = if width / height > ratio { (height * ratio, height) } else { (width, width / ratio) };
    let rect = Rect::new(x + (width - w) / 2.0, y + (height - h) / 2.0, w, h);
    (w > 0.0 && h > 0.0).then_some(SurfacePlacement { rect, uv: FULL_UV })
}

/// The texture 1:1 from the box's top-left. A texture within one device
/// pixel of the box spans it exactly, so a fractional scale's rounding
/// leaves no seam.
fn native((x, y, width, height): (f32, f32, f32, f32), (tw, th): (u32, u32), scale: f32) -> Option<SurfacePlacement> {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let (span_w, u) = native_span(width, px::of(tw) / scale, 1.0 / scale);
    let (span_h, v) = native_span(height, px::of(th) / scale, 1.0 / scale);
    (span_w > 0.0 && span_h > 0.0).then_some(SurfacePlacement { rect: Rect::new(x, y, span_w, span_h), uv: (0.0, 0.0, u, v) })
}

/// A box EXTENT's drawn span and the texture fraction it shows, for a
/// TEXTURE that many logical pixels long.
fn native_span(extent: f32, texture: f32, tolerance: f32) -> (f32, f32) {
    if texture <= 0.0 { return (0.0, 0.0); }
    if (texture - extent).abs() <= tolerance { return (extent, 1.0); }
    let span = extent.min(texture);
    (span, span / texture)
}

/// PLACEMENT cut to CLIP, its texture part with it; None when nothing of
/// it is left.
#[must_use]
pub fn surface_clip(placement: SurfacePlacement, clip: Option<&Rect>) -> Option<SurfacePlacement> {
    let Some(clip) = clip else { return Some(placement) };
    let Rect { x, y, width, height } = placement.rect;
    let (left, top) = (x.max(clip.x), y.max(clip.y));
    let (right, bottom) = ((x + width).min(clip.x + clip.width), (y + height).min(clip.y + clip.height));
    if !(right > left && bottom > top) {
        return None;
    }
    let (u0, v0, u1, v1) = placement.uv;
    let u = |at: f32| u0 + (at - x) / width * (u1 - u0);
    let v = |at: f32| v0 + (at - y) / height * (v1 - v0);
    Some(SurfacePlacement { rect: Rect::new(left, top, right - left, bottom - top), uv: (u(left), v(top), u(right), v(bottom)) })
}

/// The texture point, `(u, v)` in `[0, 1)`, under `(px, py)` in logical
/// frame pixels: None outside PLACEMENT, on a letterbox bar too.
#[must_use]
pub fn surface_hit_uv(placement: SurfacePlacement, px: f32, py: f32) -> Option<(f32, f32)> {
    let Rect { x, y, width, height } = placement.rect;
    if !(px >= x && px < x + width && py >= y && py < y + height) {
        return None;
    }
    let (u0, v0, u1, v1) = placement.uv;
    let (u, v) = (u0 + (px - x) / width * (u1 - u0), v0 + (py - y) / height * (v1 - v0));
    (u < 1.0 && v < 1.0).then_some((u, v))
}

#[cfg(test)]
mod tests;
