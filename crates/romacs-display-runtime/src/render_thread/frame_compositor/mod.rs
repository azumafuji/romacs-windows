//! Compositor-owned visual state for one top-level GUI frame.
//!
//! The compositor holds the immutable editor scene the render thread is
//! currently presenting, plus every piece of renderer-owned visual state
//! layered over it: the root pass's kept rows, cursor visuals, child-frame
//! presentations, and media surfaces.
//!
//! GNU-compatible editor state stays authoritative and changes atomically;
//! nothing here mutates window geometry or re-runs Lisp. See
//! `tmp/romacs-temporal-presentation-architecture.md` for the target
//! ownership model this module is being grown into.

use std::collections::HashSet;

use super::child_frames::ChildFrameManager;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_renderer_wgpu::WgpuGlyphAtlas;

mod child_frames;

/// Glyph composition and rendering state for a frame window.
pub(crate) struct FrameCompositor {
    /// The presentation drawn from, shared with the draw that reads it: a
    /// draw copies it only to change it (`take_current_frame_for_render`).
    pub current_frame: Option<std::sync::Arc<FrameGlyphBuffer>>,
    /// Text animations drawn over the current frame at every draw.
    pub(in crate::render_thread) text_animations: super::text_animations::TextAnimations,
    /// Text easing into the face it changed to, drawn over the current
    /// frame at every draw.
    pub(in crate::render_thread) face_transitions: super::face_transitions::FaceTransitions,
    /// Unique generation of the composed editor scene. Frame replacement and
    /// renderer-owned terminal replacement both advance it, so face
    /// aggregation cannot observe stale state.
    pub current_scene_generation: u64,
    pub child_frames: ChildFrameManager,
    hidden_child_frames: HashSet<u64>,
    pub(super) pending_child_frame_removals_to_present: Vec<u64>,
    pub glyph_atlas: Option<WgpuGlyphAtlas>,
    /// Content of the scene changed: the next frame must repaint layers.
    pub dirty: bool,
    /// The root glyph pass's rows, kept across frames
    /// (`romacs_renderer_wgpu::RowCache`, `render_pass::scene`). Its
    /// instances sample the glyph atlas: it goes with it on a device reset.
    pub(in crate::render_thread) root_picture: Option<romacs_renderer_wgpu::RowCache>,
    /// The surfaces the last presented picture referenced, root and child
    /// frames, drawn or not: the window to redraw when one is written.
    shown_surfaces: HashSet<u32>,
}

impl FrameCompositor {
    /// Halt or resume the motion of the text animations, and settle the face
    /// transitions, as the window loses or regains focus.
    pub(in crate::render_thread) fn focus_animations(&mut self, focused: bool) {
        self.text_animations.focus(focused);
        self.face_transitions.focus(focused);
    }

    /// The same, as the window is occluded or exposed.
    pub(in crate::render_thread) fn occlude_animations(&mut self, occluded: bool) {
        self.text_animations.occlude(occluded);
        self.face_transitions.occlude(occluded);
    }

    /// A compositor holding no scene yet.
    ///
    /// `glyph_atlas` is `None` before the wgpu device exists (and again after
    /// device loss); every other field starts empty, so this is the single
    /// construction path for both frame-render-state constructors.
    pub(super) fn new(glyph_atlas: Option<WgpuGlyphAtlas>) -> Self {
        Self {
            current_frame: None,
            text_animations: super::text_animations::TextAnimations::default(),
            face_transitions: super::face_transitions::FaceTransitions::default(),
            current_scene_generation: 0,
            child_frames: ChildFrameManager::new(),
            hidden_child_frames: HashSet::new(),
            pending_child_frame_removals_to_present: Vec::new(),
            glyph_atlas,
            dirty: false,
            root_picture: None,
            shown_surfaces: HashSet::new(),
        }
    }

    /// A frame presented: its glyph passes referenced REFERENCED.
    pub(in crate::render_thread) fn note_shown_surfaces(&mut self, referenced: HashSet<u32>) {
        self.shown_surfaces = referenced;
    }

    /// Whether the last presented picture shows any of SURFACES.
    pub(in crate::render_thread) fn shows_any(&self, surfaces: &HashSet<u32>) -> bool {
        !self.shown_surfaces.is_disjoint(surfaces)
    }
}
