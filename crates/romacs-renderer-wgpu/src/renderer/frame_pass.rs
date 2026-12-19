//! Shared context types for the `render_frame_glyphs` phase pipeline.
//!
//! A frame renders in two stages:
//! 1. CPU collection phases build per-layer vertex sets (`layer_backgrounds`,
//!    `layer_chrome`) from the frame glyph buffer.
//! 2. A single render pass draws the layers in the documented z-order
//!    (backgrounds -> buffer text -> buffer media (images, shader surfaces)
//!    -> chrome backgrounds and pills -> chrome text -> chrome images ->
//!    cursors), so chrome (a floating pane header's pill) shows over a
//!    browser's or document's surface; the pass-side phases live in
//!    `layer_text`, `layer_media`, and `layer_chrome`.
//!
//! [`FrameParams`] carries the immutable per-frame inputs through both
//! stages; [`FramePassCtx`] bundles the active render pass with those
//! params for the draw phases.

use romacs_display_protocol::FrameFaceMap;
use romacs_display_protocol::types::FaceId;
use rustc_hash::FxHashMap;

use romacs_display_protocol::DeviceScale;
use romacs_display_protocol::face::{BoxType, BoxVerticalEdges};
use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer, GlyphRowRole};
use romacs_display_protocol::types::{Color, Rect};

use super::super::vertex::RectInstance;
use super::cursor_presentation::InverseVideoCell;

/// Immutable per-frame inputs shared by every render phase.
pub(super) struct FrameParams<'a> {
    pub(super) frame_glyphs: &'a FrameGlyphBuffer,
    pub(super) faces: &'a FrameFaceMap,
    pub(super) cursor_visible: bool,
    /// The glyph the active filled-box cursor covers, drawn in inverse video.
    pub(super) cursor_inverse_video: Option<InverseVideoCell>,
    /// Native pixels per logical pixel for device-defined decoration widths.
    pub(super) device_scale: DeviceScale,
    pub(super) glyph_cull_bounds: Option<Rect>,
    /// Where the frame's origin lands in the target, in logical pixels: a
    /// child frame's place in its root, nothing for the root itself.
    pub(super) offset: (f32, f32),
}

/// The active render pass plus the per-frame params, handed to each draw
/// phase in z-order.
pub(super) struct FramePassCtx<'e, 'a> {
    pub(super) pass: wgpu::RenderPass<'e>,
    pub(super) params: &'e FrameParams<'a>,
    /// The pipelines every layer of the pass draws with.
    pub(super) pipes: super::PassPipelines,
}

/// A merged span of adjacent boxed glyphs on the same row.
pub(super) struct BoxSpan {
    /// The window whose glyphs it boxes (0 for none): a box run is one
    /// window's, as GNU draws a window's boxes within its own glyph rows.
    pub(super) window: i64,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) face_id: FaceId,
    pub(super) row_role: GlyphRowRole,
    pub(super) bg: Option<Color>,
    pub(super) clip: Option<Rect>,
    /// Image textures do not cover their margin/row-sized box slot, so the
    /// shared box pass must paint that face background first.
    pub(super) requires_background_fill: bool,
    /// Vertical terminal sides owned by the first and last glyph in the span.
    pub(super) box_vertical_edges: BoxVerticalEdges,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct BoxGroupKey {
    window: i64,
    row_role: GlyphRowRole,
    y: u32,
    height: u32,
    clip: Option<(u32, u32, u32, u32)>,
    face: FaceId,
    requires_background_fill: bool,
}

impl BoxGroupKey {
    fn new(span: &BoxSpan) -> Self {
        let clip = span.clip.map(|clip| {
            (
                clip.x.to_bits(),
                clip.y.to_bits(),
                clip.width.to_bits(),
                clip.height.to_bits(),
            )
        });
        Self {
            window: span.window,
            row_role: span.row_role,
            y: span.y.to_bits(),
            height: span.height.to_bits(),
            clip,
            face: span.face_id,
            requires_background_fill: span.requires_background_fill,
        }
    }
}

/// O(1)-average semantic grouping while retaining first-contribution output
/// order. Face identity remains part of the paint key: edge ownership can
/// suppress an internal cap, but it must never merge distinct GNU face
/// materials and paint the second span with the first span's color/style.
#[derive(Default)]
pub(super) struct BoxSpanAccumulator {
    spans: Vec<BoxSpan>,
    open_group: FxHashMap<BoxGroupKey, usize>,
}

impl BoxSpanAccumulator {
    pub(super) fn push(&mut self, candidate: BoxSpan) {
        let key = BoxGroupKey::new(&candidate);
        if let Some(&index) = self.open_group.get(&key) {
            let existing = &mut self.spans[index];
            // Explicit terminals are affine run boundaries, even when the
            // adjoining runs happen to use the same realized face.  GNU
            // includes left/right box flags in glyph-string equality; merging
            // across a Right|Left seam would erase both valid caps.
            let boundary_is_open = !existing.box_vertical_edges.owns_right()
                && !candidate.box_vertical_edges.owns_left();
            if boundary_is_open && ((existing.x + existing.width) - candidate.x).abs() < 1.0 {
                existing.box_vertical_edges = existing
                    .box_vertical_edges
                    .merged_with(candidate.box_vertical_edges);
                existing.width = candidate.x + candidate.width - existing.x;
                return;
            }
        }
        let index = self.spans.len();
        self.spans.push(candidate);
        self.open_group.insert(key, index);
    }

    pub(super) fn finish(self) -> Vec<BoxSpan> {
        self.spans
    }

    #[cfg(test)]
    pub(super) fn group_count(&self) -> usize {
        self.open_group.len()
    }
}

/// Collect GNU box runs from every inline face-bearing primitive.
///
/// Main and child-frame rendering deliberately share this semantic pass.  The
/// only difference between those paths is the later coordinate offset; box
/// membership, material identity, and terminal ownership must not drift.
#[cfg(test)]
pub(super) fn collect_frame_box_spans(
    frame_glyphs: &FrameGlyphBuffer,
    faces: &FrameFaceMap,
) -> Vec<BoxSpan> {
    let mut box_spans = BoxSpanAccumulator::default();
    for glyph in &frame_glyphs.glyph_list() {
        box_spans.push_glyph(glyph, faces);
    }
    box_spans.finish()
}

impl BoxSpanAccumulator {
    /// Add GLYPH's box to the runs, when its face draws one.
    pub(super) fn push_glyph(&mut self, glyph: &FrameGlyph, faces: &FrameFaceMap) {
        let (Some(rect), Some(face_id), Some(row_role)) = (glyph.box_rect(), glyph.face_id(), glyph.row_role()) else {
            return;
        };
        let Some(face) = faces.get(&face_id) else { return };
        // A box shows when either axis has edges (`:line-width (3 . 0)').
        let visible = face.box_line_width.is_visible()
            || face.box_vertical_line_width.is_some_and(romacs_display_protocol::BoxLineWidth::is_visible);
        if matches!(face.box_type, BoxType::None) || !visible {
            return;
        }
        self.push(BoxSpan {
            window: glyph.window_id().map_or(0, romacs_display_protocol::types::DisplayWindowId::get),
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            face_id,
            row_role,
            bg: Some(face.background),
            clip: glyph.clip_rect(),
            requires_background_fill: glyph.box_requires_background_fill(),
            box_vertical_edges: glyph.box_vertical_edges().unwrap_or_default(),
        });
    }
}

/// Cursor and window-border vertex sets collected before the render pass.
/// `cursor_bg` draws before text (inverse-video filled box cursor); `cursors`
/// draws after text.
pub(super) struct ChromeLayerVertices {
    pub(super) cursor_bg: Vec<RectInstance>,
    /// The light around cursors (`romacs-cursor-look-glow-*`), behind text.
    pub(super) cursor_glow: Vec<crate::vertex::RoundedRectVertex>,
    pub(super) cursors: Vec<RectInstance>,
}
