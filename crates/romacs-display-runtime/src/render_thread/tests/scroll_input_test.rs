use super::*;
use romacs_display_protocol::Px;
use winit::dpi::PhysicalPosition;

fn target() -> ScrollTarget {
    ScrollTarget {
        frame: 1,
        height: 64.0,
        scale: 2.0,
        modifiers: 0,
        device: Some(DeviceId::from_raw(4)),
    }
}

#[test]
fn native_pixels_are_scaled_once_and_tiny_motion_is_conserved() {
    let mut input = ScrollInput::default();
    let mut sum = 0.0;
    for _ in 0..80 {
        if let Some(ScrollDelta::Pixels { x, y, .. }) = input.convert(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.25)),
            target(),
            TouchPhase::Moved,
        ) {
            assert_eq!(Px(x), Px(0.0));
            assert!(y >= 1.0);
            sum += y;
        }
    }
    assert_eq!(Px(sum), Px(10.0));
}

#[test]
fn xi2_units_use_logical_viewport() {
    let mut input = ScrollInput::default();
    let t = target();
    assert_eq!(
        input.convert(
            MouseScrollDelta::ContinuousLineDelta(0.125, -2.0),
            t,
            TouchPhase::Moved
        ),
        Some(ScrollDelta::Pixels { x: 2.0, y: -32.0, lines: [0.0; 2] })
    );
    // A native pixel distance is independent of the viewport.
    assert_eq!(
        input.convert(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(2.0, -4.0)),
            t,
            TouchPhase::Moved
        ),
        Some(ScrollDelta::Pixels { x: 1.0, y: -2.0, lines: [0.0; 2] })
    );
}

#[test]
fn wheel_fractions_preserve_detents_and_horizontal_magnitude() {
    let mut input = ScrollInput::default();
    for _ in 0..3 {
        assert_eq!(
            input.convert(
                MouseScrollDelta::LineDelta(0.25, 0.0),
                target(),
                TouchPhase::Moved
            ),
            None
        );
    }
    assert_eq!(
        input.convert(
            MouseScrollDelta::LineDelta(0.25, 0.0),
            target(),
            TouchPhase::Moved
        ),
        Some(ScrollDelta::Lines { x: 1.0, y: 0.0 })
    );
    assert_eq!(
        input.convert(
            MouseScrollDelta::LineDelta(-3.0, 0.0),
            target(),
            TouchPhase::Moved
        ),
        Some(ScrollDelta::Lines { x: -3.0, y: 0.0 })
    );
}

#[test]
fn fractional_debt_cannot_leak_across_input_targets() {
    let original = target();
    let mut changed = Vec::new();
    let mut t = original;
    t.frame += 1;
    changed.push(t);
    let mut t = original;
    t.device = Some(DeviceId::from_raw(9));
    changed.push(t);
    let mut t = original;
    t.modifiers = 1;
    changed.push(t);
    let mut t = original;
    t.scale = 3.0;
    changed.push(t);
    let mut t = original;
    t.height = 100.0;
    changed.push(t);
    for new_target in changed {
        let mut input = ScrollInput::default();
        let delta = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.4));
        assert_eq!(input.convert(delta, original, TouchPhase::Moved), None);
        assert_eq!(input.convert(delta, original, TouchPhase::Moved), None);
        assert_eq!(input.convert(delta, new_target, TouchPhase::Moved), None);
    }
}

#[test]
fn gesture_end_and_invalid_input_discard_fractional_debt() {
    for end in [TouchPhase::Ended, TouchPhase::Cancelled] {
        let mut input = ScrollInput::default();
        let delta = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.4));
        assert_eq!(input.convert(delta, target(), TouchPhase::Moved), None);
        assert_eq!(input.convert(delta, target(), end), None);
        assert_eq!(input.convert(delta, target(), TouchPhase::Moved), None);
    }
    let mut input = ScrollInput::default();
    assert_eq!(
        input.convert(
            MouseScrollDelta::ContinuousLineDelta(0.0, f32::NAN),
            target(),
            TouchPhase::Moved
        ),
        None
    );
    assert_eq!(
        input.convert(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(f64::INFINITY, 0.0)),
            target(),
            TouchPhase::Moved
        ),
        None
    );
    assert_eq!(
        input.convert(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 2.0)),
            target(),
            TouchPhase::Moved
        ),
        Some(ScrollDelta::Pixels { x: 0.0, y: 1.0, lines: [0.0; 2] })
    );
}

#[test]
fn pixel_reversals_conserve_net_displacement() {
    let mut input = ScrollInput::default();
    let mut actual = 0.0;
    for y in [0.25, 0.25, 0.25, -0.25, -0.25, -0.25, 2.0, -2.0] {
        if let Some(ScrollDelta::Pixels { y, .. }) = input.convert(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, y)),
            target(),
            TouchPhase::Moved,
        ) {
            actual += y;
        }
    }
    assert_eq!(Px(actual), Px(0.0));
}

#[test]
fn xi2_whole_detents_reach_the_line_transport() {
    let actual = [-1.0, -3.0, -0.25].map(|y| {
        ScrollInput::default().convert(
            MouseScrollDelta::ContinuousLineDelta(0.0, y),
            target(),
            TouchPhase::Moved,
        )
    });
    assert_eq!(
        actual,
        [
            Some(ScrollDelta::Lines { x: 0.0, y: -1.0 }),
            Some(ScrollDelta::Lines { x: 0.0, y: -3.0 }),
            Some(ScrollDelta::Pixels { x: 0.0, y: -4.0, lines: [0.0; 2] }),
        ],
        "GNU X11 sends one line event per detent; Romacs transport returned {actual:?}"
    );
}

#[test]
fn finger_motion_accumulates_wheel_steps_only_within_the_gesture() {
    let mut input = ScrollInput::default();
    let mut scroll = |dy, phase| {
        let delta = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, dy));
        let Some(ScrollDelta::Pixels { lines, .. }) = input.convert(delta, target(), phase) else {
            panic!("expected logical pixels");
        };
        Px(lines[1])
    };
    // Two device pixels per logical pixel. The fifth sample crosses one
    // wheel step and leaves ten logical pixels for the rest of the gesture.
    for _ in 0..4 {
        assert_eq!(scroll(-24.0, TouchPhase::Moved), Px(0.0));
    }
    assert_eq!(scroll(-24.0, TouchPhase::Moved), Px(-1.0));
    assert_eq!(scroll(-180.0, TouchPhase::Moved), Px(-2.0));
    assert_eq!(scroll(90.0, TouchPhase::Ended), Px(0.0));
    assert_eq!(scroll(12.0, TouchPhase::Moved), Px(0.0));
}
