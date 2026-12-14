//! The text animations a GPU draws over their blocks
//! (`romacs_display_protocol::text_animation::MotionOverlay`): the Romacs
//! mark fitted to its block, a rule's light sweep, a flash and a beacon.
//!
//! Each overlay is drawn after the glyphs of its frame (the root frame, or a
//! child frame over the root), in device pixels snapped to whole ones, cut to
//! its anchor glyph's clip and its frame's.  What an overlay looks like is a
//! pure function of the overlay (`overlay_paint`); only the mask's texture
//! and the pass touch the GPU, through `svg_mask`.

use romacs_display_protocol::px;
use super::geometry::{add_rect, add_rounded_rect};
use super::WgpuRenderer;
use super::scissor::SurfaceScissor;
use super::svg_mask::{MAX_TEXTURE_EDGE, MaskLayers, mark_vertices, outline, tile};
use crate::vertex::GlyphVertex;
use romacs_display_protocol::text_animation::{
    MarkSample, MotionOverlay, beacon_pulse, flash_alpha, sweep_head,
};
use romacs_display_protocol::text_animation::TextAnimationKind;
use romacs_display_protocol::{Color, Rect};

/// The share of a rule's length its sweeping light spans, and the slices
/// it is drawn in.
const SWEEP_SPAN: f32 = 0.28;
const SWEEP_SLICES: u16 = 24;
/// Where a comet's head is along its light, from -0.5 to 0.5.
const COMET_HEAD: f32 = 0.3;
/// A flash's corner radius, in logical pixels.
const FLASH_RADIUS: f32 = 4.0;
/// The beacon's dot, in logical pixels (no wider than its block), and its
/// halo's widest, as a multiple of the dot, at the top of a breath.
const BEACON_DOT: f32 = 7.0;
const BEACON_REACH: f32 = 2.0;

/// What one overlay paints, in device pixels: rounded boxes (rect, radius,
/// colour), plain rects, and the mark's quads over a mask of its extent.
#[derive(Debug, Default)]
pub(super) struct OverlayPaint {
    pub(super) boxes: Vec<(Rect, f32, Color)>,
    pub(super) rects: Vec<(Rect, Color)>,
    pub(super) mark: Vec<GlyphVertex>,
    pub(super) mask: Option<(u32, u32)>,
}

impl OverlayPaint {
    /// Whether it paints nothing.
    pub(super) fn is_empty(&self) -> bool {
        self.boxes.is_empty() && self.rects.is_empty() && self.mark.is_empty()
    }
}

/// An sRGB colour as the GPU's linear one, at ALPHA.
fn linear([r, g, b]: [u8; 3], alpha: f32) -> Color {
    Color { a: alpha, ..Color::from_pixel(u32::from_be_bytes([255, r, g, b])) }
}

/// A part of the way T (0 to 1) from A to B.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let at = |x: f32, y: f32| x + (y - x) * t;
    Color::new(at(a.r, b.r), at(a.g, b.g), at(a.b, b.b), at(a.a, b.a))
}

/// RECT (logical, moved by OFFSET) on whole device pixels at SCALE.
pub(super) fn device_rect(rect: Rect, (dx, dy): (f32, f32), scale: f32) -> Rect {
    let (left, top) = (((rect.x + dx) * scale).round(), ((rect.y + dy) * scale).round());
    let (right, bottom) = (((rect.right() + dx) * scale).round(), ((rect.bottom() + dy) * scale).round());
    Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
}

/// The mark of width over height ASPECT fitted inside BLOCK (device pixels):
/// as large as fits, its aspect kept, centred, on whole pixels, no edge
/// longer than a mask's may be.
pub(super) fn fit_mark(block: Rect, aspect: f32) -> Option<Rect> {
    let edge = f32::from(MAX_TEXTURE_EDGE);
    let height = block.height.min(block.width / aspect).min(edge).min(edge / aspect).floor();
    let width = (height * aspect).round();
    (height >= 1.0 && width >= 1.0 && width <= block.width).then(|| {
        let x = (block.x + (block.width - width) / 2.0).round();
        let y = (block.y + (block.height - height) / 2.0).round();
        Rect::new(x, y, width, height)
    })
}

/// The mark in BLOCK as SAMPLE shows it, in COLOUR moving toward ACCENT.
fn mark_paint(block: Rect, sample: MarkSample, colour: [u8; 3], accent: [u8; 3]) -> OverlayPaint {
    let Some(mark) = outline().and_then(|outline| fit_mark(block, outline.aspect())) else {
        return OverlayPaint::default();
    };
    let ink = mix(linear(colour, 1.0), linear(accent, 1.0), sample.tint);
    let ink = Color { a: sample.alpha, ..ink };
    let width = (mark.width * sample.width).round().max(1.0);
    let turned = Rect::new((mark.x + (mark.width - width) / 2.0).round(), mark.y, width, mark.height);
    let mut vertices = mark_vertices(turned, ink, sample.glitch);
    if sample.glint > 0.0 {
        let glint = linear(accent, sample.glint);
        vertices.extend(tile(turned, 0.0, turned.height, 0.0, [glint.r, glint.g, glint.b, glint.a]));
    }
    OverlayPaint { mark: vertices, mask: Some((px::extent(mark.width), px::extent(mark.height))), ..Default::default() }
}

/// The light's strength at slice K of the sweep: a soft glow about its
/// centre, or, for a COMET (a looping sweep), a bright head with a long
/// tail fading behind it.
fn glow(k: u16, comet: bool) -> f32 {
    let x = (f32::from(k) + 0.5) / f32::from(SWEEP_SLICES) - 0.5;
    let spread = match (comet, x > COMET_HEAD) {
        (false, _) => 4.0 * x,
        (true, true) => 14.0 * (x - COMET_HEAD),
        (true, false) => 3.0 * (x - COMET_HEAD),
    };
    (-0.5 * spread * spread).exp()
}

/// A hairline along the first row of BLOCK (each row ROW device pixels
/// tall) in COLOUR, with a light in ACCENT whose centre is HEAD of the way
/// along it, a comet's for a looping sweep (LOOPING).
fn sweep_paint(block: Rect, row: f32, scale: f32, (colour, accent): ([u8; 3], [u8; 3]), (head, looping): (Option<f32>, bool)) -> OverlayPaint {
    let thick = scale.round().max(1.0);
    let y = (block.y + row.min(block.height) / 2.0).floor();
    let mut rects = vec![(Rect::new(block.x, y, block.width, thick), linear(colour, 1.0))];
    if let Some(head) = head {
        let span = (block.width * SWEEP_SPAN).max(1.0);
        let slice = span / f32::from(SWEEP_SLICES);
        let centre = block.x + head * block.width;
        for k in 0..SWEEP_SLICES {
            let x0 = (centre - span / 2.0 + f32::from(k) * slice).round().max(block.x);
            let x1 = (centre - span / 2.0 + f32::from(k + 1) * slice).round().min(block.right());
            if x1 > x0 {
                rects.push((Rect::new(x0, y - thick, x1 - x0, 3.0 * thick), linear(accent, glow(k, looping))));
            }
        }
    }
    OverlayPaint { rects, ..Default::default() }
}

/// A rounded wash of COLOUR over BLOCK at ALPHA.
fn flash_paint(block: Rect, scale: f32, colour: [u8; 3], alpha: f32) -> OverlayPaint {
    if alpha <= 0.0 {
        return OverlayPaint::default();
    }
    let radius = (FLASH_RADIUS * scale).min(block.width.min(block.height) / 2.0);
    OverlayPaint { boxes: vec![(block, radius, linear(colour, alpha))], ..Default::default() }
}

/// A dot in COLOUR at BLOCK's centre and, PULSE into a breath, a soft
/// halo around it growing to twice its width, at SCALE.
fn beacon_paint(block: Rect, scale: f32, colour: [u8; 3], pulse: f32) -> OverlayPaint {
    let dot = (BEACON_DOT * scale).min(block.width.min(block.height)).round().max(2.0);
    let (cx, cy) = (block.x + block.width / 2.0, block.y + block.height / 2.0);
    let circle = |d: f32| Rect::new((cx - d / 2.0).round(), (cy - d / 2.0).round(), d, d);
    let mut boxes = Vec::with_capacity(2);
    if pulse > 0.0 {
        let halo = (dot * (1.0 + (BEACON_REACH - 1.0) * pulse)).round();
        boxes.push((circle(halo), halo / 2.0, linear(colour, 0.34 * pulse)));
    }
    boxes.push((circle(dot), dot / 2.0, linear(colour, 0.85 + 0.15 * pulse)));
    OverlayPaint { boxes, ..Default::default() }
}

/// What OVERLAY paints moved by OFFSET (logical) at SCALE: its still form
/// where it is still, else its form `moved` seconds in.
pub(super) fn overlay_paint(overlay: &MotionOverlay, offset: (f32, f32), scale: f32) -> OverlayPaint {
    let block = device_rect(overlay.rect, offset, scale);
    let (moved, still) = (overlay.moved, overlay.still);
    match overlay.kind {
        TextAnimationKind::Mark { style, colour, accent, .. } => {
            let sample = if still { MarkSample::STILL } else { MarkSample::at(style, moved) };
            mark_paint(block, sample, colour, accent)
        }
        TextAnimationKind::RuleSweep { colour, accent, looping, .. } => {
            let head = (!still).then(|| sweep_head(moved, looping)).flatten();
            sweep_paint(block, overlay.row_height * scale, scale, (colour, accent), (head, looping))
        }
        TextAnimationKind::Flash { colour, duration_ms, .. } => {
            flash_paint(block, scale, colour, if still { 0.0 } else { flash_alpha(moved, duration_ms) })
        }
        TextAnimationKind::Beacon { colour, .. } => beacon_paint(block, scale, colour, if still { 0.0 } else { beacon_pulse(moved) }),
        _ => OverlayPaint::default(),
    }
}

/// How an overlay is cut.
#[derive(Debug, PartialEq)]
pub(super) enum Cut {
    /// Not at all.
    Whole,
    /// To this scissor.
    To(SurfaceScissor),
    /// Away: nothing of it is left.
    Away,
}

/// The device scissor of A and B (logical rects, either absent), within
/// SIZE.
pub(super) fn overlay_cut(a: Option<Rect>, b: Option<Rect>, scale: f32, size: (u32, u32)) -> Cut {
    let clip = match (a, b) {
        (None, None) => return Cut::Whole,
        (Some(c), None) | (None, Some(c)) => c,
        (Some(a), Some(b)) => {
            let (left, top) = (a.x.max(b.x), a.y.max(b.y));
            Rect::new(left, top, (a.right().min(b.right()) - left).max(0.0), (a.bottom().min(b.bottom()) - top).max(0.0))
        }
    };
    let left = (clip.x * scale).floor().max(0.0);
    let top = (clip.y * scale).floor().max(0.0);
    let right = (clip.right() * scale).ceil().max(left);
    let bottom = (clip.bottom() * scale).ceil().max(top);
    let edges = (px::extent(left), px::extent(top), px::extent(right - left), px::extent(bottom - top));
    SurfaceScissor::intersect(edges, size.0, size.1).map_or(Cut::Away, Cut::To)
}

impl WgpuRenderer {
    /// Draw OVERLAYS over VIEW (SIZE device pixels): those of a frame drawn
    /// at OFFSET (logical) in the root, cut to CLIP (logical, root), at
    /// ALPHA.
    pub fn render_motion_overlays(
        &mut self,
        view: &wgpu::TextureView,
        size: (u32, u32),
        overlays: &[MotionOverlay],
        (offset, clip, alpha): ((f32, f32), Option<Rect>, f32),
    ) {
        let scale = self.scale_factor;
        let screen = [px::of(size.0), px::of(size.1)];
        for overlay in overlays {
            let own = overlay.clip.map(|c| Rect::new(c.x + offset.0, c.y + offset.1, c.width, c.height));
            let scissor = match overlay_cut(own, clip, scale, size) {
                Cut::Whole => None,
                Cut::To(scissor) => Some(scissor),
                Cut::Away => continue,
            };
            let paint = overlay_paint(overlay, offset, scale);
            if paint.is_empty() {
                continue;
            }
            let mask = match paint.mask {
                Some(extent) => match self.mark_mask(extent) {
                    Some(mask) => Some(mask),
                    None => continue,
                },
                None => None,
            };
            let layers = Self::mask_layers(paint);
            self.draw_mask_layers(view, (screen, alpha), &layers, mask.as_ref(), scissor);
        }
    }

    /// Draw CHILD's overlays into VIEW (SIZE device pixels), its own
    /// picture or, drawn opaque, the target itself: at its origin OFFSET
    /// (logical), cut to CLIP, at full strength.  A child faded in is
    /// composited after them, so they fade in step with its text.
    pub(super) fn render_child_motion_overlays(
        &mut self,
        view: &wgpu::TextureView,
        size: (u32, u32),
        child: &romacs_display_protocol::FrameGlyphBuffer,
        offset: (f32, f32),
        clip: romacs_display_protocol::RootSurfaceRect,
    ) {
        let cut = Rect::new(clip.x(), clip.y(), clip.width(), clip.height());
        self.render_motion_overlays(view, size, &child.motion_overlays, (offset, Some(cut), 1.0));
    }

    fn mask_layers(paint: OverlayPaint) -> MaskLayers {
        let mut layers = MaskLayers { mark: paint.mark, ..Default::default() };
        for (r, radius, colour) in &paint.boxes {
            add_rounded_rect(&mut layers.rounded, r.x, r.y, r.width, r.height, 0.0, *radius, colour);
        }
        for (r, colour) in &paint.rects {
            add_rect(&mut layers.rects, r.x, r.y, r.width, r.height, colour);
        }
        layers
    }
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
