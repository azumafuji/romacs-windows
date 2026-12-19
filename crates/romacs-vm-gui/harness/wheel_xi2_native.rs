//! Linked test harness for the private XI2 converter and the native Lisp boundary.
pub use romacs_display_runtime::thread_comm;

#[path = "../../romacs-display-runtime/src/render_thread/scroll_input.rs"]
mod scroll_input;

#[test]
fn native_xi2_detent_reaches_lisp_input() {
    use scroll_input::{ScrollInput, ScrollTarget};
    use thread_comm::*;
    use winit::event::{MouseScrollDelta, TouchPhase};

    let delta = ScrollInput::default().convert(
        MouseScrollDelta::ContinuousLineDelta(0.0, -1.0),
        ScrollTarget {
            frame: 1, height: 64.0, scale: 1.0, modifiers: 0, device: None,
        }, TouchPhase::Moved,
    ).unwrap();
    let actual = romacs_vm_gui::native::translate(InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition { x: 40.0, y: 25.0, target_frame_id: 1 },
        target: PointerTarget::Presented { presentation: 1 },
        action: PointerAction::Scroll { delta, modifiers: 0 },
    }));
    assert!(matches!(actual, Some(romacs_vm::CommandEvent::Pointer(romacs_vm::PointerEvent {
        action: romacs_vm::PointerAction::Wheel { direction: "down", lines: 1 }, ..
    }))),
        "GNU X11 reaches Lisp as a wheel event, Romacs native translation returned {actual:?} for {delta:?}");
}
