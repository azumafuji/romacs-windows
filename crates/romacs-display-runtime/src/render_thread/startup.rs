//! Native event-loop startup: the render app waits for the platform's
//! permission to create surfaces (and, for a server, its first frame)
//! before it runs. The host knows the initial size when it is made.

use super::RenderApp;
use std::{cell::RefCell, rc::Rc};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::WindowId,
};

/// Evaluator-selected dimensions in Emacs pixels. No font handle crosses threads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InitialWindowSize {
    pub width: u32,
    pub height: u32,
}

impl InitialWindowSize {
    pub(super) fn observe_content(&mut self, width: u32, height: u32) {
        // A suspended or fully covered surface cannot replace the dimensions
        // needed to recreate the editor when native surfaces become available.
        if width != 0 && height != 0 {
            *self = Self { width, height };
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RenderLoopError {
    /// The evaluator may still be in external I/O. The caller must not join it
    /// before ending the process in response to this native startup failure.
    #[error("native event loop closed during GUI preparation: {0}")]
    StartupInterrupted(String),
    #[error("event loop error: {0}")]
    EventLoop(String),
}

pub enum RenderLoopExit {
    /// The loop ended for this cause, or for none it recorded.
    Finished(Option<super::RenderShutdownReason>),
    /// The window closed while the GPU was still starting: the startup was
    /// cancelled, and its workers joined before the loop returned.
    GpuStartupCancelled,
}

enum Phase {
    Preparing(Box<RenderApp>),
    Running(Box<RenderApp>),
    Stopped,
}

#[derive(Default)]
enum Outcome {
    #[default]
    Preparing,
    Running,
    EvaluatorExited,
    GpuFailed(String),
}

pub(super) struct StartingApp {
    phase: Phase,
    can_create_surfaces: bool,
    outcome: Rc<RefCell<Outcome>>,
    /// The running app's shutdown cause, once it has one (`run').
    ended: Rc<std::cell::Cell<Option<super::RenderShutdownReason>>>,
}

/// Keep APP's shutdown cause for the loop's exit.
fn note_end(ended: &std::cell::Cell<Option<super::RenderShutdownReason>>, app: &RenderApp) {
    if let Some(reason) = app.lifecycle_flags.shutdown_reason() {
        ended.set(Some(reason));
    }
}

impl ApplicationHandler for StartingApp {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.can_create_surfaces = true;
        if let Phase::Running(app) = &mut self.phase {
            app.can_create_surfaces(event_loop);
        }
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.can_create_surfaces = false;
        if let Phase::Running(app) = &mut self.phase {
            app.destroy_surfaces(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Phase::Running(app) = &mut self.phase {
            if app
                .gpu_startup
                .as_ref()
                .is_some_and(|pending| pending.window_id() == id)
                && matches!(event, WindowEvent::CloseRequested | WindowEvent::Destroyed)
            {
                // A user close follows the ordinary WindowClose/evaluator exit
                // path. It is not an unexpected native-display interruption.
                *self.outcome.borrow_mut() = Outcome::Running;
            }
            app.window_event(event_loop, id, event);
            note_end(&self.ended, app);
        }
    }

    fn device_event(&mut self, _: &dyn ActiveEventLoop, device: Option<winit::event::DeviceId>, event: winit::event::DeviceEvent) {
        self.device_event_of_running(device, event);
    }

    // Render commands are drained at about_to_wait, after native dispatch,
    // using the same wake-only contract as RenderApp.
    fn proxy_wake_up(&mut self, _event_loop: &dyn ActiveEventLoop) {}

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.prepare(event_loop);
        if let Phase::Running(_) = self.phase {
            self.run_pass(event_loop);
        }
        // Readiness decided in this pass goes out with it.
        if let Phase::Preparing(app) | Phase::Running(app) = &mut self.phase {
            app.send_answers(event_loop);
        }
    }
}

impl StartingApp {
    /// A device's raw input goes to the running app, the one that captures.
    fn device_event_of_running(&mut self, device: Option<winit::event::DeviceId>, event: winit::event::DeviceEvent) {
        if let Phase::Running(app) = &mut self.phase {
            app.handle_device_event(device, event);
        }
    }

    /// End the loop with OUTCOME, dropping the app (which tears it down).
    fn stop(&mut self, event_loop: &dyn ActiveEventLoop, outcome: Outcome) {
        *self.outcome.borrow_mut() = outcome;
        self.phase = Phase::Stopped;
        event_loop.exit();
    }

    /// While preparing, consume CPU-owned configuration and frame identity,
    /// and start running once surfaces may be made and, for a server, a
    /// frame transaction has supplied the primary window.
    fn prepare(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Phase::Preparing(app) = &mut self.phase else { return };
        if app.process_startup_commands() {
            self.stop(event_loop, Outcome::EvaluatorExited);
            return;
        }
        if !self.can_create_surfaces
            || (app.comms.keep_alive_without_frames && app.frame_windows.primary_window().is_none())
        {
            event_loop.set_control_flow(app.startup_control_flow());
            return;
        }
        if let Phase::Preparing(mut app) = std::mem::replace(&mut self.phase, Phase::Stopped) {
            app.can_create_surfaces(event_loop);
            self.phase = Phase::Running(app);
        }
    }

    /// One pass of the running app, ending the loop if its GPU failed to start.
    fn run_pass(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Phase::Running(app) = &mut self.phase else { return };
        if app.comms.keep_alive_without_frames && self.can_create_surfaces && app.gpu.is_none() {
            if app.process_startup_commands() {
                self.stop(event_loop, Outcome::EvaluatorExited);
                return;
            }
            // A server's window asked for again before its GPU ever started.
            if app.startup_error.is_none()
                && app.gpu_startup.is_none()
                && app.frame_windows.primary_window().is_some()
            {
                app.can_create_surfaces(event_loop);
            }
        }
        if app.startup_error.is_none() {
            app.about_to_wait(event_loop);
            note_end(&self.ended, app);
        }
        if let Some(error) = app.startup_error.take() {
            self.stop(event_loop, Outcome::GpuFailed(error));
        } else if app.gpu.is_some() {
            *self.outcome.borrow_mut() = Outcome::Running;
        }
    }
}

pub(super) fn run(event_loop: EventLoop, mut app: RenderApp) -> Result<RenderLoopExit, RenderLoopError> {
    event_loop.set_control_flow(ControlFlow::Wait);
    let outcome = Rc::new(RefCell::new(Outcome::Preparing));
    let gpu_cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    app.gpu_startup_cancelled = gpu_cancelled.clone();
    let ended = Rc::default();
    let result = event_loop.run_app(StartingApp {
        phase: Phase::Preparing(Box::new(app)),
        can_create_surfaces: false,
        outcome: Rc::clone(&outcome),
        ended: Rc::clone(&ended),
    });
    let cancelled = gpu_cancelled.load(std::sync::atomic::Ordering::Relaxed);
    let successful_exit = |reason| {
        if cancelled {
            RenderLoopExit::GpuStartupCancelled
        } else {
            RenderLoopExit::Finished(reason)
        }
    };
    let reason = ended.get();
    match outcome.replace(Outcome::Preparing) {
        Outcome::Preparing => Err(RenderLoopError::StartupInterrupted(
            result
                .err()
                .map_or_else(|| "event loop exited".into(), |error| describe(&error)),
        )),
        Outcome::GpuFailed(error) => Err(RenderLoopError::StartupInterrupted(error)),
        Outcome::EvaluatorExited => Ok(successful_exit(
            reason.or(Some(super::RenderShutdownReason::EvaluatorShutdown)),
        )),
        Outcome::Running => result.map(|()| successful_exit(reason)).map_err(|error| {
            if cancelled {
                RenderLoopError::StartupInterrupted(describe(&error))
            } else {
                RenderLoopError::EventLoop(describe(&error))
            }
        }),
    }
}

/// ERROR, saying what an exit failure's status means: winit ends its loop
/// with the OS error a native dispatch failed with, or 1 for a connection
/// that broke or would not flush.
fn describe(error: &winit::error::EventLoopError) -> String {
    match error {
        winit::error::EventLoopError::ExitFailure(1) => {
            "Exit Failure: 1 (the display connection broke or would not flush)".into()
        }
        winit::error::EventLoopError::ExitFailure(code) => {
            format!(
                "Exit Failure: {code} ({})",
                std::io::Error::from_raw_os_error(*code)
            )
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::surface_pointer::SurfacePointerKind;

    #[test]
    fn a_captures_raw_motion_reaches_the_running_app() {
        let (app, emacs) = super::super::pointer_capture::tests::captured();
        let mut starting = StartingApp { phase: Phase::Running(Box::new(app)), can_create_surfaces: true, outcome: Rc::default(), ended: Rc::default() };
        starting.device_event_of_running(None, winit::event::DeviceEvent::PointerMotion { delta: (3.0, -2.0) });
        let Phase::Running(app) = &mut starting.phase else { unreachable!() };
        app.flush_surface_pointer_now();
        let kinds: Vec<_> = super::super::surface_pointer::tests::pointer_events(&emacs).iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [SurfacePointerKind::Relative { dx: 3.0, dy: -2.0 }]);
    }
}
