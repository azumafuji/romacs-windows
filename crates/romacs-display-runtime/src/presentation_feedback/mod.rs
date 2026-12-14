//! Opt-in native presentation receipts; observations never drive rendering.
//! Wayland's `wp_presentation` is the only source; elsewhere (Windows) no
//! receipt is ever observed, and every method does nothing.
#[cfg(target_os = "linux")]
mod wayland;

/// Record a pressed key's or a scroll's platform receive time in the
/// presentation trace, when one is open: in the compositor's clock, as the
/// Wayland receipts compare it; nothing is recorded elsewhere.
pub(crate) fn trace_input_received(event: &crate::thread_comm::InputEvent) {
    #[cfg(target_os = "linux")]
    if romacs_display_protocol::present_trace::enabled() {
        use crate::thread_comm::{InputEvent, PointerAction, PositionedPointerInput};
        let frame = match event {
            InputEvent::Key {
                pressed: true,
                emacs_frame_id,
                ..
            } => *emacs_frame_id,
            InputEvent::PositionedPointer(PositionedPointerInput {
                position,
                action: PointerAction::Scroll { .. },
                ..
            }) => position.target_frame_id,
            _ => return,
        };
        // The compositor's clock ID must match before subtraction.
        let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        romacs_display_protocol::present_trace::input_received(
            frame,
            libc::CLOCK_MONOTONIC as u32,
            time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64,
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = event;
}

pub(crate) struct PresentationObserver {
    #[cfg(target_os = "linux")]
    wayland: wayland::PresentationObserver,
}
impl PresentationObserver {
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            wayland: wayland::PresentationObserver::new(),
        }
    }
    /// Winit's display, where receipts are requested.
    #[cfg_attr(not(target_os = "linux"), expect(clippy::unused_self, reason = "no receipts outside Wayland"))]
    pub(crate) fn attach(&mut self, display: winit::event_loop::OwnedDisplayHandle) {
        #[cfg(target_os = "linux")]
        self.wayland.attach(display);
        #[cfg(not(target_os = "linux"))]
        drop(display);
    }
    pub(crate) fn before_present(
        &mut self,
        window: &dyn winit::window::Window,
        frame: u64,
        layout: romacs_display_protocol::PresentationId,
        size: (u32, u32),
        scale: f64,
    ) {
        #[cfg(target_os = "linux")]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(RawWindowHandle::Wayland(_)) = window.window_handle().map(|handle| handle.as_raw()) {
                self.wayland.before_present(window, frame, layout, size, scale);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (window, frame, layout, size, scale);
    }
    pub(crate) fn dispatch_deadline(
        &mut self,
        now: romacs_display_protocol::frame_time::EventTime,
    ) -> Option<romacs_display_protocol::frame_time::EventTime> {
        std::cfg_select! {
            target_os = "linux" => self.wayland.dispatch_deadline(now),
            _ => {
                let _ = now;
                None
            }
        }
    }
    pub(crate) fn dispatch_pending(&mut self) {
        #[cfg(target_os = "linux")]
        self.wayland.dispatch_pending();
    }
    pub(crate) fn shutdown(&mut self) {
        #[cfg(target_os = "linux")]
        self.wayland.shutdown();
    }
}
