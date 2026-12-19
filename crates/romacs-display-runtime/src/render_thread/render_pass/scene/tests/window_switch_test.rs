//! A window switch (C-x o) draws nothing transient: the frame that shows
//! the newly selected window's cursor is the settled frame, and it owes
//! no frame after it.
use super::*;
use crate::render_thread::RenderApp;
use crate::render_thread::render_quality::RenderBackendProfile;
use crate::render_thread::runtime_tests::make_test_app;
use romacs_display_protocol::frame_glyphs::{CursorStyle, WindowCursor};

/// Window 1's cursor stands on row 0, window 2's on row 6 of 8-pixel rows:
/// far enough apart for a jump cue, were one to fire across windows.
const CURSORS: [(i64, f32, f32); 2] = [(1, 12.0, 4.0), (2, 60.0, 52.0)];

/// Presentation PRESENTATION of two side-by-side windows, each with a bar
/// cursor, SELECTED's lit: the frame C-x o asks for.
fn two_windows(presentation: u64, selected: i64) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(px::of(W), px::of(H));
    frame.presentation_id = romacs_display_protocol::PresentationId::new(presentation);
    crate::render_thread::place_frame(
        &mut frame,
        DisplayFrameId::new(crate::paint_host::INITIAL_FRAME),
        DisplayFrameId::new(0),
        0.0,
        0.0,
        0,
        0.0,
        Color::BLACK,
        1.0,
    );
    (frame.char_width, frame.char_height) = (6.0, 8.0);
    frame.background = Color::rgb(0.1, 0.12, 0.16);
    for (id, x, y) in CURSORS {
        let window_id = DisplayWindowId::new(id);
        frame.window_cursors.push(WindowCursor {
            window_id,
            x,
            y,
            width: 6.0,
            height: 8.0,
            style: CursorStyle::Bar(2.0),
            color: Color::WHITE,
            cursor_fg: Color::BLACK,
            active: id == selected,
            char_cell: None,
        });
    }
    frame
}

/// One loop wake's frame-state work, as `handle_about_to_wait` does it
/// before it declares demands; whether it left a demand: dirty content
/// (`DemandReason::Redisplay`). The test window has no native surface, so
/// this reads its render state, not the window's.
fn wake_demands(app: &mut RenderApp) -> bool {
    app.refresh_frame_state();
    app.frame_windows.primary_window().unwrap().render.has_presentable_dirty_content()
}

/// Present the current frame as `draw_window` does, sampled at the time
/// it is drawn: the scene's root pass onto a new target, read back.
fn present(app: &mut RenderApp, renderer: &mut WgpuRenderer) -> Vec<u8> {
    let render = &mut app.frame_windows.primary_window_mut().unwrap().render;
    render.begin_presentable_render();
    renderer.set_frame_sample(FrameSample::new(observe_platform_now(), Duration::ZERO));
    let frame = render.compositor.current_frame.clone().unwrap();
    let target = target(renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    render_frame_root_glyphs(renderer, render, &view, &frame, mapping(&frame, W, H), true);
    pixels(renderer, &target)
}

/// A renderer of its own and a test app on the shipped defaults drawing
/// through it.
fn app_and_renderer() -> (RenderApp, WgpuRenderer) {
    let renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for the window switch");
    assert_eq!(renderer.cursor_look, romacs_display_protocol::CursorLookConfig::default());
    assert_eq!(renderer.cursor_look.style, romacs_display_protocol::CursorLookStyle::Soft);
    let mut app = make_test_app();
    app.install_backend_profile(RenderBackendProfile::hardware());
    app.frame_windows.primary_window_mut().unwrap().render.populate_glyph_atlas(renderer.device(), 1.0);
    (app, renderer)
}

#[test]
fn a_window_switch_draws_nothing_transient() {
    let (mut app, mut renderer) = app_and_renderer();
    // Window 1 selected, presented and settled.
    app.ingest_paint(two_windows(1, 1).into());
    assert!(wake_demands(&mut app), "window 1's frame is drawn");
    let mut before = present(&mut app, &mut renderer);
    let mut settled = false;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(10));
        if !wake_demands(&mut app) {
            settled = true;
            break;
        }
        before = present(&mut app, &mut renderer);
    }
    assert!(settled, "window 1's frame never settled");
    // C-x o: the same picture, window 2's cursor selected.
    app.ingest_paint(two_windows(2, 2).into());
    assert!(wake_demands(&mut app), "the switch's frame is drawn");
    let first = present(&mut app, &mut renderer);
    assert!(first != before, "the switch moved the lit cursor");
    // Wakes over the next 100 ms, as long as any transient runs.
    for wake in 0..4 {
        std::thread::sleep(Duration::from_millis(25));
        assert!(!wake_demands(&mut app), "wake {wake} after the switch asks for a frame");
    }
    let (mut fresh, mut fresh_renderer) = app_and_renderer();
    fresh.ingest_paint(two_windows(2, 2).into());
    wake_demands(&mut fresh);
    let whole = present(&mut fresh, &mut fresh_renderer);
    assert!(first == whole, "the switch's first frame differs from window 2's frame drawn fresh");
}
