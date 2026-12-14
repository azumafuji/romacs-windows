//! Window and chrome render commands.

use super::RenderApp;
use crate::thread_comm::WindowCommand;
use winit::window::UserAttentionType;

impl RenderApp {
    /// Answer the window-readiness requests decided since the last pass,
    /// behind the monitors report a window made asks for: the frame's
    /// maker reads it next.
    pub(super) fn send_answers(&mut self, event_loop: &dyn winit::event_loop::ActiveEventLoop) {
        let answers = self.frame_windows.take_answers();
        if !answers.is_empty() { self.want_monitors(); }
        self.publish_monitors(event_loop);
        for (request, made) in answers {
            self.comms.tell(crate::thread_comm::Fact::Reply { request, reply: crate::thread_comm::Reply::Done(made) });
        }
    }

    pub(super) fn refresh_frame_opacity(&mut self) {
        for window in self.frame_windows.windows.values_mut() {
            let composites = window.lifecycle.native().is_some_and(super::frame_windows::native::GuiFrameNativeWindowState::composites_alpha);
            if window.render.apply_surface_frame_opacity(&self.frame_opacity, composites) {
                window.request_redraw();
            }
        }
    }

    /// Only the first window supplies the bootstrap size.
    fn create_window(&mut self, frame: u64, width: u32, height: u32, title: String) {
        if self.gpu.is_none() && self.frame_windows.primary_window().is_none() {
            self.pending_content_size = super::startup::InitialWindowSize { width, height };
        }
        self.frame_windows.prepare_window(frame, width, height, title);
    }

    pub(super) fn retire_primary_window(&mut self) {
        self.retire_window(self.frame_windows.primary_event_frame_id());
    }

    pub(super) fn retire_window(&mut self, frame: u64) {
        let captured = self.surface_pointers.capture.is_some_and(|capture| {
            self.frame_windows.event_frame_for_winit(capture.window_id) == Some(frame)
        });
        if captured {
            self.release_pointer(romacs_display_protocol::surface_pointer::PointerResetReason::Destroyed);
        }
        if self.frame_windows.retire(frame) && frame != 0 {
            self.note_models_window_destroyed(frame);
            if let Some(renderer) = self.renderer.as_mut() {
                renderer.forget_gpu_budget_frame_window(frame);
            }
        }
    }

    /// Ask the compositor to show FRAME's window to the user, URGENT or not.
    fn request_attention(&self, frame: u64, urgent: bool) {
        if let Some(window) = self.frame_windows.get(frame).and_then(|ws| ws.window()) {
            let attention = if urgent { UserAttentionType::Critical } else { UserAttentionType::Informational };
            window.request_user_attention(Some(attention));
        }
    }

    fn destroy_window(&mut self, emacs_frame_id: u64) {
        tracing::info!("DestroyWindow request: frame_id=0x{:x}", emacs_frame_id);
        self.frame_windows.forget_fullscreen(emacs_frame_id);
        // A retired window's PointerLeft is discarded.
        let pointer_frame = if emacs_frame_id == 0 { self.frame_windows.primary_event_frame_id() } else { emacs_frame_id };
        self.comms.tell(crate::thread_comm::Fact::PointerOver { frame: pointer_frame, at: None });
        // Cancel CPU preparation immediately, not after GPU readiness.
        self.frame_windows.reject_ready(pointer_frame, "Native frame creation cancelled");
        if let Some(window) = self.frame_windows.get_mut(pointer_frame) {
            window.render.cancel_pointer_interaction();
        }
        if self.frame_windows.is_primary_frame_id(pointer_frame) {
            self.cancel_gpu_startup();
        }
        self.retire_window(pointer_frame);
    }

    /// The primary native window is `EMACS_FRAME_ID`'s from now on.
    fn adopt_primary_frame(&mut self, emacs_frame_id: u64) {
        tracing::info!("AdoptPrimaryFrame request: frame_id=0x{:x}", emacs_frame_id);
        self.frame_windows.adopt_primary_frame_id(emacs_frame_id);
        // The window's monitor now lists its frame.
        self.want_monitors();
        if self
            .frame_windows
            .get(emacs_frame_id)
            .and_then(|state| state.window())
            .is_some_and(|window| window.has_focus())
        {
            self.frame_opacity.focus(emacs_frame_id, true);
            self.refresh_frame_opacity();
        }
        // The window's scheduling identity moves from the pending id
        // (0) to the adopted Emacs frame id; retire the old entry so
        // its deadlines and request token cannot go stale.
        self.frame_coordinator
            .remove_window(super::frame_sched::NativeWindowId(0));
    }

    pub(super) fn handle_window(&mut self, cmd: WindowCommand) {
        // PendingGpu already owns the exact primary native window, while the
        // frame lifecycle still retains CPU state. Replay only native-state
        // commands targeting that identity, never stale Lisp size requests.
        let replay_primary = match &cmd {
            WindowCommand::SetWindowTitle { frame, .. } | WindowCommand::SetFullscreen { frame, .. } => {
                self.frame_windows.is_primary_frame_id(frame.raw_id())
            }
            _ => false,
        };
        match cmd {
            WindowCommand::ReportMonitors => self.want_monitors(),
            WindowCommand::SetFrameAlpha { frame, alpha, limit } => {
                self.frame_opacity.accept(frame, alpha, limit);
                self.refresh_frame_opacity();
            }
            WindowCommand::SetWindowTitle { frame, title } => {
                if let Some(window_state) = self.frame_windows.get_mut(frame.raw_id()) {
                    window_state.set_title(title);
                }
            }
            WindowCommand::SetMinimized { frame, minimized } => {
                if let Some(state) = self.frame_windows.get_mut(frame) {
                    state.minimized = minimized;
                    if let Some(window) = state.window() { window.set_minimized(minimized); }
                }
            }
            WindowCommand::SetFullscreen { frame, state } => self.frame_windows.set_fullscreen(frame.raw_id(), state),
            WindowCommand::RequestAttention { frame, urgent } => self.request_attention(frame.raw_id(), urgent),
            WindowCommand::RealizeFrame {
                frame,
                width,
                height,
                title,
                visual,
                adopt_primary,
                request,
            } => {
                let id = frame.raw_id();
                if let Some(visual) = visual {
                    self.handle_config(crate::thread_comm::ConfigCommand::SetVisualConfig(visual));
                }
                if adopt_primary && self.frame_windows.primary_window().is_some() && self.frame_windows.primary_emacs_frame_id.is_none() {
                    self.handle_window(WindowCommand::SetWindowTitle {
                        frame: crate::thread_comm::FrameRef::Primary,
                        title,
                    });
                    self.handle_window(WindowCommand::AdoptPrimaryFrame { frame });
                } else {
                    self.create_window(id, width, height, title);
                }
                if let Some(request) = request {
                    self.frame_windows.await_ready(id, request);
                }
            }
            WindowCommand::DestroyWindow { frame } => self.destroy_window(frame.raw_id()),
            WindowCommand::AdoptPrimaryFrame { frame } => self.adopt_primary_frame(frame.raw_id()),
        }
        if replay_primary
            && let Some(pending) = &self.gpu_startup
            && let Some(primary) = self.frame_windows.primary_window()
        {
            primary.replay_pending_native_state(self.comms.pixel_policy, pending.window());
        }
    }
}
