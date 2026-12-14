//! A frame window's render state: the presentation it shows, its
//! compositor, and the input and overlay state drawn with it.

use std::sync::Arc;

use crate::render_thread::cursor::CursorState;
use crate::render_thread::frame_compositor::FrameCompositor;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::{
    GeometrySize, LogicalPixels, PresentMapping, PresentationExtent, PresentationFramePoint,
    PresentationId, RetainedImageSet, SurfaceState,
};
use romacs_renderer_wgpu::WgpuGlyphAtlas;

/// CURRENT, when it newly replaces PREVIOUS as the active presentation;
/// presentation 0 is untagged and never activates.
pub(in crate::render_thread) fn newly_active_presentation(
    previous: Option<romacs_display_protocol::PresentationId>,
    current: romacs_display_protocol::PresentationId,
) -> Option<romacs_display_protocol::PresentationId> {
    (current.get() != 0 && previous != Some(current)).then_some(current)
}

/// Frame-owned render, input, overlay, and transient visual state.
pub(crate) struct GuiFrameRenderState {
    /// The Emacs `frame_id` that owns this window (used for routing).
    pub emacs_frame_id: u64,
    pub(in crate::render_thread) trace_last_drawn: Option<romacs_display_protocol::PresentationId>,
    /// The newest presentation reported drawn (`Fact::PresentationRendered`).
    pub(in crate::render_thread) reported_presentation: u64,
    /// Chromeless glyph composition and rendering state.
    pub compositor: FrameCompositor,
    /// The one resolved relationship between the live root surface and the
    /// immutable root presentation. Updated only at surface/presentation edges.
    present_state: GuiFramePresentState,
    /// Transient renderer-owned overlays (IME preedit, busy mark).
    pub overlays: OverlayState,
    pub(in crate::render_thread) native_content_src: Option<romacs_renderer_wgpu::SnapshotLease>,
    pub(in crate::render_thread) child_opacity_src: Option<romacs_renderer_wgpu::SnapshotLease>,
    pub(in crate::render_thread) applied_frame_alpha: f32,
    /// The current native input-method composition, if any.
    ///
    /// `Option` is the active-state invariant: a preedit cannot be "active"
    /// while carrying an empty or stale string.  Each native preedit event
    /// atomically replaces this complete value.
    pub(in crate::render_thread) input_method: InputMethodState,
    /// The active cursor and the frame's focus as it shows.
    pub(in crate::render_thread) cursor: CursorState,
    /// Last known pointer position in native root-surface logical coordinates.
    pub mouse_pos: (f32, f32),
    pub(in crate::render_thread) scroll_input: crate::render_thread::scroll_input::ScrollInput,
    /// Whether the native window currently owns the pointer. The last position
    /// remains useful for input coordinates after leave, but must not reactivate
    /// a visual range on a captured release.
    pub(in crate::render_thread) pointer_inside: bool,
}

/// Compile-time separation of a suspended surface from drawable geometry.
/// A drawable surface may await its first presentation, but it can never carry
/// a mapping resolved for a different surface.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GuiFramePresentState {
    Suspended,
    Drawable {
        surface: romacs_display_protocol::DrawableSurface,
        mapping: Option<PresentMapping>,
    },
}

/// Transient overlay state for a frame window.
#[expect(clippy::struct_field_names, reason = "the busy mark is the one overlay left")]
pub(crate) struct OverlayState {
    /// The start of the visible busy mark (`busy_toast.rs`).
    pub busy_since: Option<romacs_display_protocol::frame_time::EventTime>,
    pub busy_second: Option<romacs_display_protocol::frame_time::EventTime>,
    pub busy_marks: Vec<romacs_display_protocol::busy_logo::BusyMark>,
    pub busy_glitched: bool,
    pub busy_motion: bool,
    pub busy_plate: romacs_renderer_wgpu::renderer::BusyPlateCache,
}

/// One complete native input-method preedit update.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ImePreedit {
    pub text: String,
    /// UTF-8 byte offsets supplied by winit.  A zero-width range is the IME
    /// caret; a non-empty range is the IME selection.
    pub cursor_range: Option<(usize, usize)>,
}

/// Native input-method state, kept separate from renderer-owned overlays.
/// Its methods are the only way to transition between inactive and preedit.
#[derive(Default)]
pub(in crate::render_thread) struct InputMethodState {
    preedit: Option<ImePreedit>,
}

impl InputMethodState {
    pub(in crate::render_thread) fn replace_preedit(&mut self, text: String, cursor_range: Option<(usize, usize)>) {
        self.preedit = (!text.is_empty()).then_some(ImePreedit { text, cursor_range });
    }

    pub(in crate::render_thread) fn clear(&mut self) {
        self.preedit = None;
    }

    pub(in crate::render_thread) fn preedit(&self) -> Option<&ImePreedit> {
        self.preedit.as_ref()
    }

    pub(in crate::render_thread) fn has_preedit(&self) -> bool {
        self.preedit.is_some()
    }
}

impl GuiFrameRenderState {
    pub(super) fn extend_retained_images(&self, retained: &mut RetainedImageSet) {
        if let Some(frame) = &self.compositor.current_frame {
            retained.extend(frame.referenced_images());
        }
        // A child's last drawn picture may yet fade as its ghost, as one does.
        for frame in self.compositor.child_frames.drawable_frames() {
            retained.extend(frame.referenced_images());
        }
    }

    /// A frame render state with a glyph atlas on DEVICE.
    #[cfg(test)]
    pub(in crate::render_thread) fn new(
        emacs_frame_id: u64,
        device: &wgpu::Device,
        scale_factor: f64,
    ) -> Self {
        Self::with_glyph_atlas(
            emacs_frame_id,
            Some(WgpuGlyphAtlas::new_with_scale(device, scale_factor as f32)),
        )
    }

    /// A frame render state for a window whose wgpu device does not exist yet.
    ///
    /// The render thread builds `RenderApp` before winit reports `resumed`, so
    /// there is no device to make a glyph atlas from at that point; the atlas
    /// is filled in later by `populate_glyph_atlas`. Device loss takes the same
    /// path in reverse (`clear_gpu_resident_state`), so the atlas-less state is
    /// a permanent part of the frame lifecycle, not a test affordance.
    pub(in crate::render_thread) fn new_without_device(emacs_frame_id: u64) -> Self {
        Self::with_glyph_atlas(emacs_frame_id, None)
    }

    /// The one construction path shared by the device and device-less
    /// constructors, which differ only in whether a glyph atlas exists.
    fn with_glyph_atlas(
        emacs_frame_id: u64,
        glyph_atlas: Option<WgpuGlyphAtlas>,
    ) -> Self {
        Self {
            emacs_frame_id,
            trace_last_drawn: None,
            reported_presentation: 0,
            compositor: FrameCompositor::new(glyph_atlas),
            present_state: GuiFramePresentState::Suspended,
            overlays: OverlayState {
                busy_since: None,
                busy_second: None,
                busy_marks: Vec::new(),
                busy_glitched: false,
                busy_motion: false,
                busy_plate: Default::default(),
            },
            native_content_src: None,
            child_opacity_src: None,
            applied_frame_alpha: 1.0,
            input_method: InputMethodState::default(),
            cursor: CursorState::default(),
            mouse_pos: (0.0, 0.0),
            scroll_input: crate::render_thread::scroll_input::ScrollInput::default(),
            pointer_inside: false,
        }
    }

    pub(in crate::render_thread) fn populate_glyph_atlas(&mut self, device: &wgpu::Device, scale_factor: f64) {
        if self.compositor.glyph_atlas.is_none() {
            self.compositor.glyph_atlas =
                Some(WgpuGlyphAtlas::new_with_scale(device, scale_factor as f32));
        }
    }

    fn mapping_for_current_frame(
        &self,
        surface: romacs_display_protocol::DrawableSurface,
    ) -> Option<PresentMapping> {
        let frame = self.compositor.current_frame.as_ref()?;
        let logical_size =
            GeometrySize::<LogicalPixels>::from_px(frame.width, frame.height).ok()?;
        Some(PresentMapping::top_left_clip(
            surface,
            PresentationExtent::new(frame.presentation_id, logical_size),
        ))
    }

    pub(in crate::render_thread) fn set_surface_state(&mut self, state: SurfaceState) {
        if let GuiFramePresentState::Drawable { surface, .. } = self.present_state {
            let compatible = matches!(state, SurfaceState::Drawable(next) if surface == next);
            if !compatible {
                self.mark_dirty();
            }
        }
        self.present_state = match state {
            SurfaceState::Suspended => GuiFramePresentState::Suspended,
            SurfaceState::Drawable(surface) => GuiFramePresentState::Drawable {
                surface,
                mapping: self.mapping_for_current_frame(surface),
            },
        };
    }

    fn refresh_present_mapping(&mut self) {
        let GuiFramePresentState::Drawable { surface, .. } = self.present_state else {
            return;
        };
        self.present_state = GuiFramePresentState::Drawable {
            surface,
            mapping: self.mapping_for_current_frame(surface),
        };
    }

    pub(in crate::render_thread) const fn present_mapping(&self) -> Option<PresentMapping> {
        match self.present_state {
            GuiFramePresentState::Suspended => None,
            GuiFramePresentState::Drawable { mapping, .. } => mapping,
        }
    }

    pub(in crate::render_thread) fn root_frame_point_from_surface(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let surface_point = romacs_display_protocol::GeometryPoint::<
            romacs_display_protocol::RootSurfaceSpace,
            LogicalPixels,
        >::from_px(x, y)
        .ok()?;
        self.present_mapping()?
            .frame_from_surface(surface_point)
            .map(|point| (point.x(), point.y()))
    }

    pub(in crate::render_thread) fn surface_point_from_frame(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let point = romacs_display_protocol::PresentedFramePoint::from_px(x, y).ok()?;
        let point = self.present_mapping()?.surface_from_frame(point);
        Some((point.x(), point.y()))
    }

    /// Project already-applied native controls; scenes never replay setters.
    #[cfg(test)]
    pub(in crate::render_thread) fn apply_frame_opacity(
        &mut self,
        controls: &crate::thread_comm::FrameOpacityState,
    ) -> bool {
        self.apply_surface_frame_opacity(controls, true)
    }

    /// `apply_frame_opacity` on a surface the compositor blends only if
    /// COMPOSITES: the frame's own opacity needs that, its child frames
    /// blend inside the surface.
    pub(in crate::render_thread) fn apply_surface_frame_opacity(
        &mut self,
        controls: &crate::thread_comm::FrameOpacityState,
        composites: bool,
    ) -> bool {
        let mut changed = false;
        if let Some(alpha) = controls.applied(self.emacs_frame_id).filter(|_| composites)
            && alpha != self.applied_frame_alpha
        {
            self.applied_frame_alpha = alpha;
            changed = true;
        }
        let mut child_changed = false;
        for (&id, entry) in &mut self.compositor.child_frames.frames {
            if let Some(alpha) = controls.applied(id)
                && alpha != entry.applied_frame_alpha
            {
                entry.applied_frame_alpha = alpha;
                child_changed = true;
            }
        }
        if child_changed {
            self.compositor.current_scene_generation =
                crate::render_thread::frame_state::next_scene_generation();
        }
        if changed || child_changed {
            self.compositor.dirty = true;
        }
        changed || child_changed
    }

    /// Whether a presentation has been installed to draw from.
    pub(in crate::render_thread) fn has_current_frame(&self) -> bool {
        self.compositor.current_frame.is_some()
    }

    /// Where a frame-local surface point lands in the presentation being shown.
    ///
    /// The only way to obtain the `PresentationFramePoint` a hit query needs.
    ///
    /// Returns `None` only when the point is outside representable geometry.
    fn inverse_map(
        &self,
        frame: &FrameGlyphBuffer,
        x: f32,
        y: f32,
    ) -> Option<romacs_display_protocol::PresentationFramePoint> {
        let point = romacs_display_protocol::GeometryPoint::<
            romacs_display_protocol::RootSurfaceSpace,
            romacs_display_protocol::LogicalPixels,
        >::from_px(x, y)
        .ok()?;
        Some(PresentationFramePoint::on_root_surface(frame.presentation_id, point))
    }

    /// The immutable buffer currently shown for `target_frame_id`.
    ///
    /// The root frame and a child frame are looked up in different places, and
    /// every hit test needs both the buffer and the projection that belongs to
    /// it; resolving the pair in one place is what keeps them from being
    /// fetched from two different frames.
    pub(in crate::render_thread) fn frame_for_target(&self, target_frame_id: u64) -> Option<&FrameGlyphBuffer> {
        if target_frame_id == self.emacs_frame_id {
            self.compositor.current_frame.as_deref()
        } else {
            self.compositor
                .child_frames
                .frames
                .get(&target_frame_id)
                .map(|entry| &entry.frame)
        }
    }

    /// The glyphs on screen for `target_frame_id`, paired with where a pointer
    /// at frame-local `(x, y)` lands among them.
    ///
    /// Returned together because apart is where they go wrong: glyph rects are
    /// in the destination presentation's coordinates, and while a pane is in
    /// motion the pointer's frame-local position is not. A caller given the
    /// pair cannot reach for the raw coordinates instead, because the hit tests
    /// over these glyphs accept nothing but the witnessed point.
    pub(in crate::render_thread) fn glyph_hit_target(
        &self,
        target_frame_id: u64,
        x: f32,
        y: f32,
    ) -> Option<(&FrameGlyphBuffer, PresentationFramePoint)> {
        let frame = self.frame_for_target(target_frame_id)?;
        let point = self.inverse_map(frame, x, y)?;
        Some((frame, point))
    }

    /// The presentation shown for `target_frame_id`, if that frame exists.
    pub(in crate::render_thread) fn presentation_for_target(&self, target_frame_id: u64) -> Option<PresentationId> {
        self.frame_for_target(target_frame_id).map(|frame| frame.presentation_id)
    }

    pub(in crate::render_thread) fn set_ime_preedit(&mut self, text: String, cursor_range: Option<(usize, usize)>) {
        self.input_method.replace_preedit(text, cursor_range);
        self.compositor.dirty = true;
    }

    pub(in crate::render_thread) fn clear_ime_preedit(&mut self) {
        if self.input_method.has_preedit() {
            self.input_method.clear();
            self.compositor.dirty = true;
        }
    }

    pub(in crate::render_thread) fn has_ime_preedit(&self) -> bool {
        self.input_method.has_preedit()
    }

    pub(in crate::render_thread) fn mark_dirty(&mut self) {
        self.compositor.dirty = true;
    }

    pub(in crate::render_thread) fn has_presentable_dirty_content(&self) -> bool {
        self.compositor.dirty && self.compositor.current_frame.is_some()
    }

    pub(in crate::render_thread) fn begin_presentable_render(&mut self) {
        self.compositor.dirty = false;
    }

    pub(in crate::render_thread) fn set_dirty(&mut self, dirty: bool) {
        self.compositor.dirty = dirty;
    }

    pub(in crate::render_thread) fn set_emacs_frame_id(&mut self, frame_id: u64) {
        self.emacs_frame_id = frame_id;
    }

    pub(in crate::render_thread) fn set_mouse_pos(&mut self, pos: (f32, f32)) {
        self.mouse_pos = pos;
        self.pointer_inside = true;
    }

    pub(in crate::render_thread) fn clear_pointer_hover(&mut self) {
        self.pointer_inside = false;
    }

    pub(in crate::render_thread) fn cancel_pointer_interaction(&mut self) {
        self.pointer_inside = false;
    }

    pub(in crate::render_thread) fn set_current_frame(
        &mut self,
        frame: Option<romacs_display_protocol::frame_glyphs::FrameGlyphBuffer>,
    ) -> Option<romacs_display_protocol::PresentationId> {
        let previous_presentation = self
            .compositor
            .current_frame
            .as_ref()
            .map(|frame| frame.presentation_id);
        let next_presentation = frame.as_ref().map(|frame| frame.presentation_id);
        let transition = next_presentation
            .and_then(|current| newly_active_presentation(previous_presentation, current));
        self.compositor.child_frames.set_root_frame(frame.as_ref());
        if romacs_display_protocol::present_trace::enabled() {
            let detail = format!(
                "old_presentation={} new_presentation={} old_was_drawn={}",
                previous_presentation.map_or(0, romacs_display_protocol::PresentationId::get),
                next_presentation.map_or(0, romacs_display_protocol::PresentationId::get),
                previous_presentation.is_some() && self.trace_last_drawn == previous_presentation
            );
            romacs_display_protocol::present_trace::record_detail(
                romacs_display_protocol::present_trace::Stage::Replaced,
                self.emacs_frame_id,
                next_presentation
                    .unwrap_or_else(|| romacs_display_protocol::PresentationId::new(0)),
                &detail,
            );
        }
        self.compositor.current_frame = frame.map(Arc::new);
        self.refresh_present_mapping();
        self.compositor.current_scene_generation = crate::render_thread::frame_state::next_scene_generation();
        transition
    }

    /// The retained presentation to draw from, shared: a draw that does not
    /// change the frame copies nothing.
    ///
    /// Takes the acquisition proof so the frame is not taken, and painted,
    /// for a surface that is then lost; SAMPLE is the draw's, the time its
    /// motion is painted at.
    pub(in crate::render_thread) fn take_current_frame_for_render(
        &mut self,
        _acquired: &crate::render_thread::render_pass::surface::SurfaceAcquired,
        sample: romacs_display_protocol::frame_time::FrameSample,
    ) -> Option<Arc<FrameGlyphBuffer>> {
        let mut frame = Arc::clone(self.compositor.current_frame.as_ref()?);
        // Every draw, so one that shows the settled colours owes no more.
        self.compositor.face_transitions.paint(&mut frame, sample.frame_time().into_instant());
        if self.compositor.text_animations.is_running() {
            self.compositor.text_animations.paint(Arc::make_mut(&mut frame));
        }
        Some(frame)
    }
}
