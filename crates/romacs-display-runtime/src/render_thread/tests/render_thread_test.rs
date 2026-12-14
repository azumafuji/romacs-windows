use super::RenderApp;
use super::render_quality::RenderBackendProfile;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::types::DisplayWindowId;
use crate::thread_comm::{ThreadComms, WindowCommand};
use crate::thread_comm::FrameRef;
use romacs_display_protocol::{
    Color, CursorStyle, Px, WindowCursor,
};
use winit::keyboard::{Key, NamedKey};

pub(super) fn make_test_app() -> RenderApp {
    let comms = ThreadComms::new();
    let (_emacs, render) = comms.split();
    RenderApp::new(
        render,
        800,
        600,
        "test".to_string()
    )
}

#[test]
fn deferred_gui_pending_primary_close_rejects_exact_frame_and_recreates() {
    let mut app = make_test_app();
    app.comms.keep_alive_without_frames = true;
    app.frame_windows.adopt_primary_frame_id(0x42);
    app.frame_windows.await_ready(0x42, 1);
    assert!(app.frame_windows.take_answers().is_empty());
    app.retire_pending_primary();
    assert!(matches!(app.frame_windows.take_answers()[..], [(1, Err(_))]));
    assert!(app.frame_windows.primary_window().is_none());
    assert!(!app.lifecycle_flags.is_shutting_down());
    app.handle_window(WindowCommand::RealizeFrame {
        frame: FrameRef::Frame(0x43),
        width: 901,
        height: 603,
        title: "replacement".into(),
        visual: None,
        adopt_primary: false,
        request: None,
    });
    assert_eq!(app.frame_windows.primary_event_frame_id(), 0x43);
    assert_eq!(app.pending_content_size.width, 901);
    // A stale destroyed frame cannot remove the replacement.
    app.handle_window(WindowCommand::DestroyWindow {
        frame: FrameRef::Frame(0x42),
    });
    assert_eq!(app.frame_windows.primary_event_frame_id(), 0x43);
}

#[test]
fn a_server_window_hidden_before_it_is_made_answers_its_waiter_at_once() {
    let mut app = make_test_app();
    app.comms.keep_alive_without_frames = true;
    app.frame_windows.take_primary_window();
    let realize = |frame, request| WindowCommand::RealizeFrame {
        frame: FrameRef::Frame(frame),
        width: 640,
        height: 480,
        title: "server".into(),
        visual: None,
        adopt_primary: true,
        request: Some(request),
    };
    app.handle_window(realize(0x44, 7));
    assert!(app.frame_windows.take_answers().is_empty(), "it waits for the window");
    assert_eq!(app.frame_windows.primary_event_frame_id(), 0x44);
    app.handle_window(WindowCommand::DestroyWindow { frame: FrameRef::Frame(0x44) });
    assert!(matches!(app.frame_windows.take_answers()[..], [(7, Err(_))]));
    assert!(app.frame_windows.primary_window().is_none());
    // Asked for again, it is the primary again, keyed by its frame.
    app.handle_window(realize(0x44, 8));
    assert_eq!(
        app.frame_windows.primary_window().map(|window| window.render.emacs_frame_id),
        Some(0x44)
    );
}

#[test]
fn pending_native_recreation_retains_last_usable_editor_size() {
    let mut content = super::startup::InitialWindowSize {
        width: 664,
        height: 574,
    };
    content.observe_content(901, 603);
    content.observe_content(0, 603);
    content.observe_content(901, 0);
    content.observe_content(0, 0);
    assert_eq!((content.width, content.height), (901, 603));
}

#[test]
fn child_frames_start_with_square_corners() {
    assert_eq!(Px(crate::render_thread::state::CHILD_FRAME_STYLE.corner_radius), Px(0.0));
}

#[test]
fn reported_display_rate_is_a_hard_cap_even_below_30_hz() {
    assert_eq!(
        RenderApp::display_rate_limit(Some(24_000)),
        std::num::NonZeroU16::new(24).unwrap()
    );
    assert_eq!(
        RenderApp::display_rate_limit(Some(23_976)),
        std::num::NonZeroU16::new(23).unwrap(),
        "the integer scheduler must conservatively floor a fractional display rate"
    );
}

fn frame_with_cursor(cursor_style: CursorStyle) -> FrameGlyphBuffer {
    let window_id = DisplayWindowId::new(7);
    let mut frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    frame.window_cursors.push(WindowCursor {
        window_id,
        x: 0.0,
        y: 0.0,
        width: 8.0,
        height: 16.0,
        style: cursor_style,
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: None,
    });
    frame
}

/// A frame whose one cursor, a box, stands in WINDOW at X, Y.
fn frame_with_cursor_at(window: i64, x: f32, y: f32) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(window),
        x,
        y,
        width: 8.0,
        height: 16.0,
        style: CursorStyle::FilledBox,
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: None,
    });
    frame
}

/// A cursor that moves, one cell after a typed letter, a line down, a jump
/// or into another window, is where it lands in the first frame after the
/// move, and the move owes no frame after that one: nothing eases it there.
#[test]
fn a_cursor_move_is_drawn_where_it_lands_and_owes_no_second_frame() {
    let mut app = make_test_app();
    app.install_backend_profile(RenderBackendProfile::hardware());
    for (window, x, y) in [(7, 0.0, 0.0), (7, 8.0, 0.0), (7, 8.0, 16.0), (7, 400.0, 320.0), (9, 16.0, 48.0)] {
        let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
        render.set_current_frame(Some(frame_with_cursor_at(window, x, y)));
        app.refresh_frame_state();
        let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
        let target = render.cursor.target_cloned().expect("a cursor");
        assert_eq!((target.window_id, target.x, target.y), (window, x, y));
        assert!(render.has_presentable_dirty_content(), "the move is drawn");
        render.begin_presentable_render();
        for wake in 0..8 {
            app.refresh_frame_state();
            let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
            assert!(!render.has_presentable_dirty_content(), "wake {wake} after a move to {x},{y} owes a frame");
        }
    }
}

#[test]
fn s1b_empty_ime_clear_preserves_clean_and_dirty_state() {
    let mut app = make_test_app();
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    assert!(!render.has_ime_preedit());
    for dirty in [false, true] {
        render.set_dirty(dirty);
        for _ in 0..8 {
            render.clear_ime_preedit();
            assert!(!render.has_ime_preedit());
            assert_eq!(render.compositor.dirty, dirty);
        }
    }
}

#[test]
fn s1b_clearing_present_ime_preedit_invalidates_once() {
    let mut app = make_test_app();
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    render.set_ime_preedit("composition".into(), Some((0, 3)));
    assert!(render.has_ime_preedit());
    render.set_dirty(false);
    render.clear_ime_preedit();
    assert!(!render.has_ime_preedit());
    assert!(render.compositor.dirty);
    render.set_dirty(false);
    render.clear_ime_preedit();
    assert!(!render.compositor.dirty);
}

#[test]
fn s1b_hidden_cursor_repeated_poll_has_no_dirty_content_with_default_effects() {
    const CHILD: &str = "ROMACS_S1B_IDLE_POLL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "render_thread::runtime_tests::s1b_hidden_cursor_repeated_poll_has_no_dirty_content_with_default_effects",
            ])
            .env(CHILD, "1")
            .env_remove("ROMACS_PRESENT_TRACE")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed;"));
        return;
    }
    let mut app = make_test_app();
    let frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    assert!(frame.active_cursor().is_none());
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    render.set_current_frame(Some(frame));
    render.set_dirty(false);
    let before = super::frame_stats::snapshot();
    for iteration in 0..2400 {
        app.refresh_frame_state();
        let render = &app.frame_windows.primary_window().unwrap().render;
        assert!(render.compositor.current_frame.is_some());
        assert!(render.cursor.target_cloned().is_none());
        assert!(
            !render.compositor.dirty,
            "idle poll {iteration} dirtied the frame"
        );
        assert!(!render.has_presentable_dirty_content());
    }
    let after = super::frame_stats::snapshot();
    assert_eq!(after.redraw_requests, before.redraw_requests);
    assert_eq!(after.presents, before.presents);
    assert_eq!(after.root_glyph_passes, before.root_glyph_passes);
}

#[test]
fn s1b_visible_cursor_poll_preserves_preedit() {
    let mut app = make_test_app();
    let frame = frame_with_cursor(CursorStyle::FilledBox);
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    render.set_current_frame(Some(frame));
    app.refresh_frame_state();
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    render.set_ime_preedit("composition".into(), Some((0, 3)));
    render.set_dirty(false);
    for _ in 0..8 {
        app.refresh_frame_state();
        let render = &app.frame_windows.primary_window().unwrap().render;
        assert!(render.cursor.target_cloned().is_some());
        assert!(render.has_ime_preedit());
        assert!(!render.compositor.dirty);
    }
}

fn presentation_frame(frame_id: u64, parent_id: u64, presentation: u64) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    frame.presentation_id = romacs_display_protocol::PresentationId::new(presentation);
    crate::render_thread::place_frame(
        &mut frame,
        romacs_display_protocol::DisplayFrameId::new(frame_id),
        romacs_display_protocol::DisplayFrameId::new(parent_id),
        0.0,
        0.0,
        0,
        0.0,
        romacs_display_protocol::Color::BLACK,
        1.0,
    );
    frame
}

fn make_test_device() -> Option<wgpu::Device> {
    romacs_renderer_wgpu::gpu_policy::test_gpu::device(&wgpu::DeviceDescriptor {
        label: Some("render-thread test device"),
        ..Default::default()
    })
    .map(|(device, _queue)| device)
}

#[test]
fn test_translate_key_named() {
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Escape)),
        0xff1b
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Enter)),
        0xff0d
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Tab)),
        0xff09
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Backspace)),
        0xff08
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Delete)),
        0xffff
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Home)),
        0xff50
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::End)),
        0xff57
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::PageUp)),
        0xff55
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::PageDown)),
        0xff56
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::ArrowLeft)),
        0xff51
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::ArrowUp)),
        0xff52
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::ArrowRight)),
        0xff53
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::ArrowDown)),
        0xff54
    );
    assert_eq!(
        RenderApp::translate_key_input(&Key::Character(" ".into())),
        Some(crate::host_types::FrontendKey::Character(' '))
    );
}

#[test]
fn test_translate_key_character() {
    assert_eq!(
        RenderApp::translate_key_input(&Key::Character("a".into())),
        Some(crate::host_types::FrontendKey::Character('a'))
    );
    assert_eq!(
        RenderApp::translate_key_input(&Key::Character("A".into())),
        Some(crate::host_types::FrontendKey::Character('A'))
    );
    assert_eq!(
        RenderApp::translate_key_input(&Key::Character("1".into())),
        Some(crate::host_types::FrontendKey::Character('1'))
    );
}

#[test]
fn test_translate_key_function_keys() {
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::F1)),
        0xffbe
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::F12)),
        0xffc9
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::Insert)),
        0xff63
    );
    assert_eq!(
        RenderApp::translate_keysym(&Key::Named(NamedKey::PrintScreen)),
        0xff61
    );
}

#[test]
fn test_translate_key_unknown() {
    assert_eq!(RenderApp::translate_keysym(&Key::Dead(None)), 0);
}

#[test]
fn test_render_thread_creation() {
    let comms = ThreadComms::new();
    let (emacs, render) = comms.split();

    assert!(emacs.input_rx.is_empty());
    assert!(render.cmd_rx.is_empty());
}

#[test]
fn destroy_primary_window_command_prevents_lifecycle_recreate() {
    let mut app = make_test_app();
    app.frame_windows.adopt_primary_frame_id(0x1000);

    app.handle_window(WindowCommand::DestroyWindow {
        frame: FrameRef::Primary,
    });

    assert!(app.frame_windows.primary_window().is_none());
    assert!(
        app.frame_windows
            .primary_window()
            .map(|ws| &ws.render)
            .is_none()
    );
    assert!(
        app.frame_windows
            .primary_window()
            .and_then(|ws| ws.render.compositor.current_frame.as_ref())
            .is_none()
    );
    assert!(
        !app.frame_windows
            .primary_window()
            .is_some_and(|ws| ws.render.compositor.dirty)
    );
    assert!(app.frame_windows.primary_window().is_none());
    assert_eq!(app.frame_windows.primary_frame_id(), None);
}

#[test]
fn destroy_adopted_primary_window_by_real_frame_id_prevents_lifecycle_recreate() {
    let mut app = make_test_app();
    app.frame_windows.adopt_primary_frame_id(0x1000);

    app.handle_window(WindowCommand::DestroyWindow {
        frame: FrameRef::Frame(0x1000),
    });

    assert!(app.frame_windows.primary_window().is_none());
    assert!(
        app.frame_windows
            .primary_window()
            .map(|ws| &ws.render)
            .is_none()
    );
    assert!(
        !app.frame_windows
            .primary_window()
            .is_some_and(|ws| ws.render.compositor.dirty)
    );
    assert!(app.frame_windows.primary_window().is_none());
    assert_eq!(app.frame_windows.primary_frame_id(), None);
}

#[test]
fn pending_dirty_primary_window_is_not_redrawable_active_work() {
    let mut app = make_test_app();
    let primary = app.frame_windows.primary_window_mut().unwrap();
    primary.render.compositor.dirty = true;

    assert!(
        app.frame_windows
            .primary_window()
            .unwrap()
            .render
            .compositor
            .dirty
    );
    assert!(
        !app.frame_windows
            .windows
            .values()
            .any(super::frame_windows::GuiFrameWindowState::has_presentable_dirty_content),
        "a pending window has no native surface to receive RedrawRequested"
    );
}

#[test]
fn adopt_primary_window_command_updates_existing_primary_render_state_identity() {
    let mut app = make_test_app();
    let Some(device) = make_test_device() else {
        return;
    };
    let __render = super::frame_windows::GuiFrameRenderState::new(
        0,
        &device,
        app.frame_windows
            .primary_window()
            .map_or(1.0, super::frame_windows::GuiFrameWindowState::scale_factor),
    );
    if let Some(window_state) = app.frame_windows.primary_window_mut() {
        window_state.render = __render;
    }

    app.handle_window(WindowCommand::AdoptPrimaryFrame {
        frame: FrameRef::Frame(0x1000),
    });

    assert_eq!(app.frame_windows.primary_frame_id(), Some(0x1000));
    assert_eq!(
        app.frame_windows
            .primary_window()
            .map(|ws| &ws.render)
            .map(|frame| frame.emacs_frame_id),
        Some(0x1000)
    );
}

#[test]
fn adopted_primary_pointer_target_uses_real_frame_id() {
    let mut app = make_test_app();
    let Some(device) = make_test_device() else {
        return;
    };
    let __render = super::frame_windows::GuiFrameRenderState::new(
        0,
        &device,
        app.frame_windows
            .primary_window()
            .map_or(1.0, super::frame_windows::GuiFrameWindowState::scale_factor),
    );
    if let Some(window_state) = app.frame_windows.primary_window_mut() {
        window_state.render = __render;
    }
    app.frame_windows.adopt_primary_frame_id(0x1000);
    if let Some(ws) = app.frame_windows.primary_window_mut() {
        ws.render.set_current_frame(Some(FrameGlyphBuffer::with_size(800.0, 600.0)));
    }

    let (x, y, frame_id) = app.pointer_target_at(12.0, 34.0);

    assert_eq!((x, y), (12.0, 34.0));
    assert_eq!(frame_id, 0x1000);
}

#[test]
fn installing_frame_emits_activation_before_replaced_presentation_retirement() {
    let comms = ThreadComms::new();
    let (emacs, render) = comms.split();
    let mut app = RenderApp::new(
        render,
        800,
        600,
        "test".to_string()
    );
    let primary = crate::paint_host::INITIAL_FRAME;
    app.frame_windows.adopt_primary_frame_id(primary);

    app.ingest_paint(presentation_frame(primary, 0, 41).into());
    app.refresh_frame_state();
    let events = emacs.input_rx.try_iter().collect::<Vec<_>>();
    assert!(matches!(
        events.as_slice(),
        [crate::thread_comm::InputEvent::PresentationActivated {
            presentation: 41,
            emacs_frame_id,
        }] if *emacs_frame_id == primary
    ));

    app.ingest_paint(presentation_frame(primary, 0, 42).into());
    app.refresh_frame_state();
    let events = emacs.input_rx.try_iter().collect::<Vec<_>>();
    assert!(matches!(
        events.as_slice(),
        [crate::thread_comm::InputEvent::PresentationActivated {
            presentation: 42,
            emacs_frame_id,
        }] if *emacs_frame_id == primary
    ));
}

#[test]
fn clipboard_command_before_display_initialization_returns_an_explicit_error() {
    let comms = ThreadComms::new();
    let (emacs, render) = comms.split();
    let mut app = RenderApp::new(
        render,
        800,
        600,
        "test".to_string()
    );
    emacs
        .cmd_tx
        .send(crate::thread_comm::RenderCommand::Clipboard(
            crate::thread_comm::ClipboardCommand::GetText {
                selection: crate::thread_comm::ClipboardSelection::Clipboard,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(5),
                request: 7,
            },
        ))
        .unwrap();

    assert!(!app.process_commands());
    assert!(matches!(
        emacs.facts_rx.try_recv().unwrap(),
        crate::thread_comm::Fact::Reply { request: 7, reply: crate::thread_comm::Reply::Text(Err(error)) }
            if error == "clipboard is unavailable before display initialization"
    ));
}

#[test]
fn a_blinked_off_cursor_keeps_the_drawn_ime_preedit() {
    let comms = ThreadComms::new();
    let (_emacs, render) = comms.split();
    let mut app = RenderApp::new(render, 800, 600, "test".to_string());
    let id = crate::paint_host::INITIAL_FRAME;
    let frame = |presentation: u64, blinked_off: bool| {
        let mut frame = frame_with_cursor(CursorStyle::FilledBox);
        frame.presentation_id = romacs_display_protocol::PresentationId::new(presentation);
        crate::render_thread::place_frame(
            &mut frame,
            romacs_display_protocol::DisplayFrameId::new(id),
            romacs_display_protocol::DisplayFrameId::new(0),
            0.0,
            0.0,
            0,
            0.0,
            romacs_display_protocol::Color::BLACK,
            1.0,
        );
        if blinked_off {
            frame.window_cursors.clear();
            frame.cursor_blinked_off = true;
        }
        frame
    };
    let drawn = |app: &RenderApp| {
        let render = &app.frame_windows.primary_window().unwrap().render;
        crate::render_thread::render_pass::chrome::transient_overlays::ime_preedit_overlay(render)
            .map(|overlay| (overlay.text.to_owned(), overlay.x, overlay.y, overlay.height))
    };
    // Composing: the cursor's frame places the IME and its panel.
    app.frame_windows.primary_window_mut().unwrap().render.set_ime_preedit("composition".into(), Some((0, 3)));
    app.ingest_paint(frame(1, false).into());
    app.refresh_frame_state();
    let shown = drawn(&app);
    let area = app.frame_windows.primary_window().unwrap().last_ime_cursor_area();
    assert!(shown.is_some() && area.is_some(), "the cursor placed the IME and its panel");
    app.ingest_paint(frame(2, true).into());
    app.refresh_frame_state();
    let window = app.frame_windows.primary_window().unwrap();
    assert!(RenderApp::cursor_blinked_off(&window.render), "the blink-off frame is current");
    assert!(window.render.compositor.current_frame.as_ref().unwrap().active_cursor().is_none(), "no cursor is painted");
    assert_eq!(drawn(&app), shown, "the pre-edit panel draws as before the blink");
    assert_eq!(app.frame_windows.primary_window().unwrap().last_ime_cursor_area(), area, "the IME keeps its anchor");
}

#[test]
fn backend_recovery_rederives_quality_from_the_unchanged_request() {
    let mut app = make_test_app();
    let requested = app.requested_visual_config.clone();

    app.install_backend_profile(RenderBackendProfile::hardware());
    assert!(app.render_policy.allows_dynamic_effects());

    app.install_backend_profile(RenderBackendProfile::software());
    assert!(!app.render_policy.allows_dynamic_effects());
    assert_eq!(app.requested_visual_config, requested, "the request is never rewritten");

    app.install_backend_profile(RenderBackendProfile::hardware());
    assert!(app.render_policy.allows_dynamic_effects());
    assert_eq!(app.requested_visual_config, requested);
}

#[test]
fn turning_face_transitions_off_settles_them_at_once() {
    use romacs_display_protocol::face::{BoxVerticalEdges, Face};
    use romacs_display_protocol::types::{DisplayWindowId, FaceId};
    use romacs_display_protocol::{Color, FrameGlyphBuffer, FrameGlyphBuilder, GlyphRowRole};
    let word = |fg: Color| {
        let mut frame = FrameGlyphBuffer::new();
        let mut face = Face::new(FaceId::new(1));
        face.foreground = fg;
        frame.faces.insert(face.id, face);
        let mut build = FrameGlyphBuilder::new(&mut frame);
        build.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
        for (col, ch) in (0u16..).zip("let".chars()) {
            build.add_char(ch, (f32::from(col) * 8.0, 0.0, 0), (8.0, 16.0, 12.0), FaceId::new(1), BoxVerticalEdges::Both);
        }
        frame
    };
    let mut app = make_test_app();
    app.install_backend_profile(RenderBackendProfile::hardware());
    let duration = app.render_policy.face_transition().expect("on by default on a GPU");
    let now = std::time::Instant::now();
    let transitions = &mut app.frame_windows.primary_window_mut().unwrap().render.compositor.face_transitions;
    transitions.observe(&word(Color::WHITE), now, duration);
    transitions.observe(&word(Color::RED), now, duration);
    assert!(transitions.is_active());
    let mut reduced = app.requested_visual_config.clone();
    reduced.motion.reduced = true;
    app.handle_config(crate::thread_comm::ConfigCommand::SetVisualConfig(reduced));
    let transitions = &app.frame_windows.primary_window().unwrap().render.compositor.face_transitions;
    assert!(!transitions.is_active(), "reduced motion lands the new colour at once");
    assert!(transitions.deadline().is_some(), "with one redraw to show it");
}

/// `(set-frame-parameter nil 'fullscreen ...)` reaches the frame's window,
/// kept for its native window while that is still to be made.
#[test]
fn a_fullscreen_command_reaches_the_frames_window() {
    use romacs_display_protocol::FrameFullscreen;
    let mut app = make_test_app();
    app.frame_windows.adopt_primary_frame_id(0x42);
    for state in [FrameFullscreen::Full, FrameFullscreen::Maximized, FrameFullscreen::Off] {
        app.handle_window(WindowCommand::SetFullscreen { frame: FrameRef::Frame(0x42), state });
        assert_eq!(app.frame_windows.primary_window().and_then(|window| window.fullscreen), Some(state));
    }
}

/// A frame `make-frame` asks fullscreen of before its window exists (a
/// server's frame, `default-frame-alist`) shows so once the window comes;
/// one destroyed first leaves nothing behind.
#[test]
fn a_fullscreen_asked_before_the_window_is_kept_for_it() {
    use romacs_display_protocol::FrameFullscreen;
    let mut app = make_test_app();
    app.comms.keep_alive_without_frames = true;
    app.frame_windows.take_primary_window();
    app.handle_window(WindowCommand::SetFullscreen { frame: FrameRef::Frame(0x45), state: FrameFullscreen::Maximized });
    app.handle_window(WindowCommand::SetFullscreen { frame: FrameRef::Frame(0x46), state: FrameFullscreen::Full });
    app.handle_window(WindowCommand::DestroyWindow { frame: FrameRef::Frame(0x46) });
    let realize = |frame| WindowCommand::RealizeFrame {
        frame: FrameRef::Frame(frame), width: 640, height: 480, title: "server".into(), visual: None, adopt_primary: true, request: None,
    };
    app.handle_window(realize(0x45));
    assert_eq!(app.frame_windows.primary_window().and_then(|window| window.fullscreen), Some(FrameFullscreen::Maximized));
    app.handle_window(WindowCommand::DestroyWindow { frame: FrameRef::Frame(0x45) });
    app.handle_window(realize(0x46));
    assert_eq!(app.frame_windows.primary_window().and_then(|window| window.fullscreen), None, "the destroyed frame's ask is gone");
}
