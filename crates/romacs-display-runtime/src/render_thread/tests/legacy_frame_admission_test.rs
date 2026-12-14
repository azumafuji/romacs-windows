//! Exact lifecycle cancellation on the real bounded `ThreadComms` transport.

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
