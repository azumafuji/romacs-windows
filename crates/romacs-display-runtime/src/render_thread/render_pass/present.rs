//! Handing one drawn frame to the platform, and publishing what it says about
//! the screen.
//!
//! Owns: the entry point the frame coordinator calls, the pre-present pacing
//! notification, the `queue().present` itself, and the child-frame
//! lifecycle tracing around the present.
//!
//! Must not: draw. Everything here runs after the draw order has either
//! produced a [`RenderedFrameSurface`] or given up with a typed failure.

use super::{GuiFrameWindowState, RenderApp, RenderedFrameSurface};
use crate::presentation_feedback::PresentationObserver;
use romacs_display_protocol::PresentationId;
use romacs_display_protocol::frame_time::{EventTime, observe_platform_now};
use romacs_display_protocol::present_trace::{self, Span, Stage};
use crate::render_thread::frame_sched::SubmissionResult;
use crate::render_thread::{frame_cost, frame_stats};

impl RenderApp {
    /// Render and present one top-level frame window, preserving the precise
    /// outcome for the frame coordinator.
    pub(in crate::render_thread) fn render_frame_window_hinted(
        &mut self,
        emacs_frame_id: u64,
        plan: &crate::render_thread::frame_sched::FramePlan,
    ) -> SubmissionResult {
        if self.lifecycle_flags.is_shutting_down() {
            return SubmissionResult::Skipped;
        }
        self.prepare_frame_state_for_render();
        self.refresh_frame_opacity();
        let class = plan.work.class();
        let presentation = self
            .frame_windows
            .get(emacs_frame_id)
            .and_then(|w| w.render.compositor.current_frame.as_ref())
            .map_or_else(|| PresentationId::new(0), |f| f.presentation_id);
        let _draw = present_trace::enabled().then(|| {
            present_trace::DrawScope::begin(emacs_frame_id, presentation, class, format!("{:?}", plan.reasons))
        });
        let result = romacs_display_protocol::meter::spent(frame_cost::FRAME, || {
            self.render_frame_window_impl(emacs_frame_id)
        });
        frame_cost::say(presentation.get(), class, result);
        result
    }

    /// Tell the evaluator FRAME's PRESENTATION drew, with the window's
    /// atlas sample, and trace when the queue returned from presenting it
    /// (PRESENTED, `paint_host::trace_drawn`). Read the actual per-window
    /// renderer atlas only after successful drawing and presentation.
    /// Missing atlas is missing evidence, never zero. Once per presentation:
    /// a frame the render thread draws again on its own (effects, video)
    /// renders nothing new.
    fn report_rendered(&mut self, frame: u64, presentation: u64, presented: EventTime) {
        if let Some(window) = self.frame_windows.get_mut(frame)
            && window.render.reported_presentation < presentation
            && let Some(atlas) = window.render.compositor.glyph_atlas.as_ref()
        {
            let unresolved_face_text_total = atlas.unresolved_face_text_total();
            window.render.reported_presentation = presentation;
            crate::paint_host::trace_drawn(frame, presentation, presented);
            self.comms.tell(crate::thread_comm::Fact::PresentationRendered { frame, presentation, unresolved_face_text_total });
        }
    }

    fn render_frame_window_impl(&mut self, emacs_frame_id: u64) -> SubmissionResult {
        // Dirty models were drawn above; this is what their textures show
        // while this frame composites them.
        let model_picture = self.model_picture();
        let Some(renderer) = self.renderer.as_mut() else {
            return SubmissionResult::Timeout;
        };
        let Some(window_state) = self.frame_windows.get_mut(emacs_frame_id) else {
            return SubmissionResult::Timeout;
        };
        // The drawn set describes this window's composite only.
        let _ = renderer.take_drawn_surfaces();

        // Every pass of this frame, root and non-root, records into one
        // queue submission, made before the present below.
        renderer.begin_frame_submission();
        let draw = super::render_frame_window_contents_to_surface(
            renderer,
            window_state,
            &mut self.device_lost,
            &model_picture,
        );
        renderer.finish_frame_submission();
        let RenderedFrameSurface { output, frame, models } = match draw {
            Ok(surface) => surface,
            Err(failure) => {
                let result = failure.submission_result();
                if result == SubmissionResult::Occluded {
                    self.note_models_window_gone(emacs_frame_id);
                }
                return result;
            }
        };
        let id = frame.presentation_id;
        present_trace::record(Stage::Submit, emacs_frame_id, id);
        let children = &mut window_state.render.compositor;
        let removed = std::mem::take(&mut children.pending_child_frame_removals_to_present);
        let shown = children.child_frames.sorted_for_rendering().to_vec();
        trace_children(emacs_frame_id, &shown, &removed, "present_begin");
        let at = present(
            &mut self.presentation_observer, window_state, renderer.queue(), output, emacs_frame_id, id,
        );
        self.report_rendered(emacs_frame_id, id.get(), at);
        if present_trace::enabled() && let Some(window) = self.frame_windows.get_mut(emacs_frame_id) {
            window.render.trace_last_drawn = Some(id);
        }
        frame_stats::note_submission(at);
        self.note_models_presented(emacs_frame_id, &models);
        trace_children(emacs_frame_id, &shown, &removed, "present_done");
        SubmissionResult::Submitted
    }
}

fn trace_children(frame: u64, shown: &[u64], removed: &[u64], stage: &str) {
    if !shown.is_empty() || !removed.is_empty() {
        tracing::debug!(
            parent_frame_id = frame,
            child_frame_ids = ?shown,
            removed_child_frame_ids = ?removed,
            "child_frame_lifecycle: {stage}"
        );
    }
}

/// Arm platform pacing before presenting, then sample the instant the queue returned.
fn present(
    observer: &mut PresentationObserver,
    state: &GuiFrameWindowState,
    queue: &wgpu::Queue,
    output: wgpu::SurfaceTexture,
    frame: u64,
    id: PresentationId,
) -> EventTime {
    if let Some(window) = state.window() {
        let (width, height) = state.content_size();
        let scale = state.scale_factor();
        let logical_size = crate::render_thread::state::emacs_pixels_from_window_size(width, height, scale);
        observer.before_present(window.as_ref(), frame, id, logical_size, scale);
        window.pre_present_notify();
    }
    romacs_renderer_wgpu::diagnostics::gpu_done_after_submitted_work(queue, frame, id);
    {
        let _present = Span::new(Stage::PresentCallStart, Stage::PresentCallEnd, frame, Some(id));
        romacs_display_protocol::meter::spent(frame_cost::PRESENT, || queue.present(output));
    }
    present_trace::record(Stage::Present, frame, id);
    observe_platform_now()
}
