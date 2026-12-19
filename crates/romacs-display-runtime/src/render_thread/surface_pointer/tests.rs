//! The pointer over a surface as Lisp gets it: hover and leave, a press's
//! release delivered to its holder, the wheel, and motion paced.

use super::*;
use crate::render_thread::RenderApp;
use crate::thread_comm::{EmacsComms, ThreadComms};
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::types::{Color, DisplayFrameId};
use romacs_display_protocol::{FaceId, FrameGlyphBuilder, PresentationId, SurfaceId};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase};

/// An app whose primary window, `WINDOW`, shows surface 9 as an 80 × 40
/// glyph at (240, 20) on frame 0x42; the evaluator's end of its input.
pub(in crate::render_thread) fn app_with_surface() -> (RenderApp, EmacsComms) {
    app_with_surface_presented(romacs_display_protocol::SurfacePresentation::default())
}

/// As [`app_with_surface`], surface 9 drawn as PRESENTATION says.
fn app_with_surface_presented(presentation: romacs_display_protocol::SurfacePresentation) -> (RenderApp, EmacsComms) {
    let (emacs, render) = ThreadComms::new().split();
    let mut app = RenderApp::new(render, 800, 600, "test".to_string());
    app.frame_windows.primary_winit_id = Some(WINDOW);
    let window = app.frame_windows.primary_window_mut().unwrap();
    window.render.set_emacs_frame_id(0x42);
    let mut frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    crate::render_thread::place_frame(&mut frame, DisplayFrameId::new(0x42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    frame.presentation_id = PresentationId::new(5);
    let at = (240.0, 20.0, frame.slot_row(20.0));
    FrameGlyphBuilder::new(&mut frame).add_surface((SurfaceId::new(9), presentation), at, (80.0, 40.0), FaceId::new(0));
    window.render.set_current_frame(Some(frame));
    (app, emacs)
}

pub(in crate::render_thread) const WINDOW: WindowId = WindowId::from_raw(1);

/// The surface pointer events the evaluator got, in order.
pub(in crate::render_thread) fn pointer_events(emacs: &EmacsComms) -> Vec<SurfacePointerEvent> {
    std::iter::from_fn(|| emacs.input_rx.try_recv().ok())
        .filter_map(|event| match event {
            InputEvent::SurfacePointer(pointer) => Some(pointer),
            _ => None,
        })
        .collect()
}

fn kinds(events: &[SurfacePointerEvent]) -> Vec<SurfacePointerKind> {
    events.iter().map(|event| event.kind).collect()
}

fn move_to(app: &mut RenderApp, x: f64, y: f64) {
    app.handle_cursor_moved(WINDOW, PhysicalPosition::new(x, y));
}

#[test]
fn nothing_goes_until_lisp_subscribes() {
    let (mut app, emacs) = app_with_surface();
    move_to(&mut app, 260.0, 30.0);
    app.handle_mouse_input(WINDOW, ElementState::Pressed, MouseButton::Left);
    app.flush_surface_pointer_now();
    assert!(pointer_events(&emacs).is_empty());
}

#[test]
fn hover_moves_then_leaves() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    move_to(&mut app, 300.0, 50.0);
    assert!(pointer_events(&emacs).is_empty(), "motion waits to be flushed");
    move_to(&mut app, 10.0, 10.0);
    let events = pointer_events(&emacs);
    assert_eq!(kinds(&events), [SurfacePointerKind::Move { u: 0.75, v: 0.75 }, SurfacePointerKind::Leave]);
    assert!(events.iter().all(|event| event.surface_id == 9));
}

#[test]
fn a_release_goes_to_the_surface_holding_the_press_even_after_leaving_it() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    app.handle_mouse_input(WINDOW, ElementState::Pressed, MouseButton::Back);
    move_to(&mut app, 10.0, 10.0);
    app.handle_mouse_input(WINDOW, ElementState::Released, MouseButton::Back);
    let events = pointer_events(&emacs);
    assert_eq!(kinds(&events), [
        SurfacePointerKind::Move { u: 0.25, v: 0.25 },
        SurfacePointerKind::Button { button: 4, pressed: true, u: Some(0.25), v: Some(0.25) },
        SurfacePointerKind::Leave,
        SurfacePointerKind::Button { button: 4, pressed: false, u: None, v: None },
    ]);
}

#[test]
fn the_wheel_over_a_subscribed_surface_is_its_own() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    app.handle_mouse_wheel(WINDOW, None, MouseScrollDelta::LineDelta(0.0, -2.0), TouchPhase::Moved);
    let events: Vec<_> = std::iter::from_fn(|| emacs.input_rx.try_recv().ok()).collect();
    let scrolls = events.iter().filter(|event| matches!(event, InputEvent::Tracked { .. } | InputEvent::PositionedPointer(_)))
        .filter(|event| format!("{event:?}").contains("Scroll"))
        .count();
    assert_eq!(scrolls, 0, "no buffer scroll");
    let wheel = events.iter().find_map(|event| match event {
        InputEvent::SurfacePointer(SurfacePointerEvent { kind: kind @ SurfacePointerKind::Wheel { .. }, .. }) => Some(*kind),
        _ => None,
    });
    assert_eq!(wheel, Some(SurfacePointerKind::Wheel { dx: 0.0, dy: -2.0, u: 0.25, v: 0.25 }));
}

#[test]
fn motion_is_paced_one_sample_a_flush_interval() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    let start = romacs_display_protocol::frame_time::observe_platform_now();
    for step in 0..1000_u32 {
        move_to(&mut app, 250.0 + f64::from(step % 60), 30.0);
        app.flush_surface_pointer(start);
    }
    assert_eq!(pointer_events(&emacs).len(), 1, "one sample per interval");
    assert!(app.surface_pointers.deadline().is_some(), "the last waits for its turn");
    app.flush_surface_pointer(start.plus(FLUSH_INTERVAL));
    assert_eq!(pointer_events(&emacs).len(), 1);
    assert!(app.surface_pointers.deadline().is_none());
}

#[test]
fn unsubscribing_forgets_what_waits() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    app.handle_pointer_command(PointerCommand::Subscribe(false));
    app.flush_surface_pointer_now();
    move_to(&mut app, 10.0, 10.0);
    assert!(pointer_events(&emacs).is_empty());
}

/// A touchpad's pixels reach a surface as lines, as a mouse's do: one per
/// 50 logical pixels, at any scale.
#[test]
fn a_touchpads_wheel_comes_in_lines() {
    use crate::render_thread::pointer_events::wheel_amount;
    let pixels = |x, y| MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y));
    assert_eq!(wheel_amount(pixels(25.0, -100.0), 1.0), Some((0.5, -2.0)));
    assert_eq!(wheel_amount(pixels(25.0, -100.0), 2.0), Some((0.25, -1.0)), "device pixels at scale 2");
    assert_eq!(wheel_amount(MouseScrollDelta::LineDelta(1.0, -3.0), 2.0), Some((1.0, -3.0)), "a mouse's lines stay");
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    app.handle_mouse_wheel(WINDOW, None, pixels(0.0, -100.0), TouchPhase::Moved);
    let wheel = std::iter::from_fn(|| emacs.input_rx.try_recv().ok()).find_map(|event| match event {
        InputEvent::SurfacePointer(SurfacePointerEvent { kind: kind @ SurfacePointerKind::Wheel { .. }, .. }) => Some(kind),
        _ => None,
    });
    assert_eq!(wheel, Some(SurfacePointerKind::Wheel { dx: 0.0, dy: -2.0, u: 0.25, v: 0.25 }));
}

/// Lisp's pointer meets a letterboxed surface (`:fit contain`) only
/// where its picture is drawn: a bar is no surface, and the place is the
/// texture point under the pointer.
#[test]
fn a_letterbox_bar_is_no_surface_for_lisp() {
    use romacs_display_protocol::{SurfaceFit, SurfacePresentation};
    let contain = SurfacePresentation { fit: SurfaceFit::Contain, aspect: Some(1.0), ..SurfacePresentation::default() };
    let (mut app, emacs) = app_with_surface_presented(contain);
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 250.0, 30.0);
    app.handle_mouse_input(WINDOW, ElementState::Pressed, MouseButton::Left);
    app.handle_mouse_input(WINDOW, ElementState::Released, MouseButton::Left);
    move_to(&mut app, 270.0, 30.0);
    app.flush_surface_pointer_now();
    let kinds: Vec<_> = pointer_events(&emacs).iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [SurfacePointerKind::Move { u: 0.25, v: 0.25 }], "the bar's motion and click are no surface's");
}

/// Two buttons held over two surfaces: each release goes to the surface
/// its own press went to, though the pointer left both; and a reset
/// reaches every surface holding a press.
#[test]
fn each_button_releases_to_the_surface_it_pressed() {
    let button = |button, pressed, place: Option<f32>| SurfacePointerKind::Button { button, pressed, u: place, v: place };
    let mut pointers = SurfacePointers::default();
    let events = [
        pointers.button(Some((1, 0.5, 0.5)), 1, true, 0),
        pointers.button(Some((2, 0.5, 0.5)), 3, true, 0),
        pointers.button(None, 1, false, 0),
        pointers.button(None, 3, false, 0),
    ].concat();
    assert_eq!(events.iter().map(|e| (e.surface_id, e.kind)).collect::<Vec<_>>(),
               [(1, button(1, true, Some(0.5))), (2, button(3, true, Some(0.5))), (1, button(1, false, None)), (2, button(3, false, None))]);
    pointers.button(Some((1, 0.5, 0.5)), 1, true, 0);
    pointers.button(Some((2, 0.5, 0.5)), 3, true, 0);
    let (_, events) = pointers.let_go(PointerResetReason::FocusLost);
    let reset = SurfacePointerKind::Reset(PointerResetReason::FocusLost);
    assert_eq!(events.iter().map(|e| (e.surface_id, e.kind)).collect::<Vec<_>>(), [(1, reset), (2, reset)]);
}

/// With nothing captured or pressed, the motion waiting still goes ahead
/// of a focus loss.
#[test]
fn motion_goes_ahead_of_a_focus_loss() {
    let (mut app, emacs) = app_with_surface();
    app.handle_pointer_command(PointerCommand::Subscribe(true));
    move_to(&mut app, 260.0, 30.0);
    app.pointer_window_event(WINDOW, &winit::event::WindowEvent::Focused(false));
    assert_eq!(kinds(&pointer_events(&emacs)), [SurfacePointerKind::Move { u: 0.25, v: 0.25 }]);
}
