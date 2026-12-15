//! Exact lifecycle cancellation on the real bounded `ThreadComms` transport.

#[test]
fn startup_keeps_bootstrap_geometry_and_applies_server_titles_immediately() {
    use crate::thread_comm::{FrameRef, RenderCommand, ThreadComms, WindowCommand};
    for daemon in [false, true] {
        let (emacs, mut render) = ThreadComms::new().split();
        render.keep_alive_without_frames = daemon;
        let mut app = super::RenderApp::new(render, 800, 600, "bootstrap".into());
        let frame = FrameRef::Frame(7);
        for cmd in [
            WindowCommand::RealizeFrame {
                frame, width: 640, height: 480, title: "adopted".into(),
                visual: None, adopt_primary: true, request: Some(11),
            },
            WindowCommand::SetWindowTitle { frame, title: "updated".into() },
        ] {
            emacs.cmd_tx.try_send(RenderCommand::Window(cmd)).unwrap();
        }
        assert!(!app.process_startup_commands());
        let primary = app.frame_windows.primary_window().unwrap();
        assert_eq!(primary.render.emacs_frame_id, 7);
        assert_eq!(primary.native_size(), if daemon { (640, 480) } else { (800, 600) });
        assert_eq!(primary.lifecycle.pending_title(), Some(if daemon { "updated" } else { "adopted" }));
        assert!(app.frame_windows.take_answers().is_empty(), "still waiting for the surface");
        assert!(!app.process_commands());
        assert_eq!(app.frame_windows.get(7).unwrap().lifecycle.pending_title(), Some("updated"));
        app.handle_window(WindowCommand::DestroyWindow { frame });
        assert!(matches!(app.frame_windows.take_answers()[..], [(11, Err(_))]));
    }
}

#[test]
fn legacy_readiness_replay_source_authority_is_exact_and_non_resizing() {
    let dispatch = include_str!("../window_commands.rs");
    assert!(dispatch.contains("if let Some(request) = request"));
    assert!(dispatch.contains("self.frame_windows.await_ready(id, request)"));
    assert!(dispatch.contains("primary.replay_pending_native_state(self.comms.pixel_policy, pending.window())"));
    let manager = include_str!("../frame_windows.rs");
    let replay = manager
        .split("fn replay_pending_native_state")
        .nth(1)
        .unwrap()
        .split("fn set_title")
        .next()
        .unwrap();
    assert!(replay.contains("window.set_title(title)"));
    assert!(replay.contains("apply_window_size_floor(pixels, window)"));
    assert!(!replay.contains("request_surface_size"));
    assert!(!replay.contains("request_inner_size"));
    assert!(manager.contains("window_state.replay_pending_native_state(pixels, native.window.as_ref())"));
    assert!(manager.contains("self.answers.push((request, result))"));
    // A window made after its waiter gave up is destroyed by the waiter's side.
    let sender = include_str!("../../paint_host.rs");
    assert!(sender.contains("if reply.send(made.clone()).is_err() && made.is_ok()"));
    let creation = include_str!("../lifecycle.rs");
    assert!(creation.contains(".replay_pending_native_state(self.comms.pixel_policy, window.as_ref())"));
    assert!(manager.contains("window.set_min_surface_size"));
    assert!(manager.contains("window.set_surface_resize_increments"));
}
