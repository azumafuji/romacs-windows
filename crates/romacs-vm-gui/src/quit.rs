//! The render thread's half of GNU's out-of-band `C-g` (`romacs_vm`'s
//! quit.rs): keyboard.c never queues the quit character typed while Lisp
//! runs, it sets `quit-flag` at once (`kbd_buffer_store_buffered_event`,
//! `handle_interrupt`).
use romacs_display_runtime::backend::wgpu::ROMACS_CTRL_MASK;
use romacs_display_runtime::host_types::FrontendKey;
use romacs_display_runtime::thread_comm::{InputCutoff, InputEvent, InputInterrupt};
use romacs_vm::{CommandEvent, QUIT_CHAR, QuitSignal};
use std::sync::Arc;

/// Takes the quit character out of band while the evaluator is busy, and
/// stamps queued user input against the shared `discard-input` cutoff.
pub struct QuitHook(pub Arc<QuitSignal>, pub Arc<InputCutoff>);

impl InputInterrupt for QuitHook {
    fn interrupt(&self, event: &InputEvent) -> bool {
        is_quit_char(event) && self.0.interrupt_from(crate::native::event_root(event))
    }
    fn input_generation(&self) -> u64 { self.1.current() }
    fn window_closed(&self) { self.0.close_terminal(); }
    fn busy_marks(&self, now: romacs_display_protocol::frame_time::EventTime) -> Vec<romacs_display_protocol::busy_logo::BusyMark> {
        self.0.busy_marks(now)
    }
}

/// Whether EVENT is the quit character as typed: its key with its control
/// folded in (`make_ctrl_char`) and no other modifier, before
/// `keyboard-translate-table` or any key map, as GNU compares it.
/// Unwraps `InputEvent::Tracked` by reference without cloning its receipt.
#[must_use]
pub fn is_quit_char(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_quit_char(event),
        InputEvent::Key { pressed: true, .. } => {
            crate::native::translate(event.clone()) == Some(CommandEvent::Character(QUIT_CHAR))
        }
        _ => false,
    }
}

/// The quit character as a key event typed in FRAME: what `read_char`
/// returns for a quit that is pending when it reads.
#[must_use]
pub fn quit_key(frame: u64) -> InputEvent {
    InputEvent::Key { key: FrontendKey::Character('g'), modifiers: ROMACS_CTRL_MASK, pressed: true, emacs_frame_id: frame }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_runtime::backend::wgpu::{ROMACS_META_MASK, ROMACS_SHIFT_MASK};

    fn key(c: char, modifiers: u32) -> InputEvent {
        InputEvent::Key { key: FrontendKey::Character(c), modifiers, pressed: true, emacs_frame_id: 1 }
    }

    #[test]
    fn only_a_plain_control_g_is_the_quit_character() {
        assert!(is_quit_char(&quit_key(1)));
        assert!(is_quit_char(&quit_key(7)), "typed in any frame");
        assert!(!is_quit_char(&key('g', 0)));
        assert!(!is_quit_char(&key('g', ROMACS_CTRL_MASK | ROMACS_META_MASK)), "C-M-g is a key");
        assert!(!is_quit_char(&key('G', ROMACS_CTRL_MASK | ROMACS_SHIFT_MASK)), "C-S-g is a key");
        let released = InputEvent::Key { key: FrontendKey::Character('g'), modifiers: ROMACS_CTRL_MASK, pressed: false, emacs_frame_id: 1 };
        assert!(!is_quit_char(&released));
    }

    #[test]
    fn the_hook_takes_it_only_from_a_busy_evaluator() {
        let signal = Arc::new(QuitSignal::new());
        let hook = QuitHook(signal.clone(), Arc::new(InputCutoff::default()));
        signal.set_busy(false);
        assert!(!hook.interrupt(&quit_key(1)), "waiting: queued as a key");
        signal.set_busy(true);
        assert!(!hook.interrupt(&key('x', 0)));
        assert!(hook.interrupt(&quit_key(2)), "from any frame's window");
        assert_eq!(signal.set_busy(false), 1);
    }

    #[test]
    fn tracked_control_g_is_recognized_as_the_quit_character() {
        use romacs_display_protocol::input_progress::InputDelivery;
        let wrap = |event| InputEvent::Tracked { delivery: InputDelivery::new(), event: Box::new(event) };
        assert!(is_quit_char(&wrap(quit_key(1))));
        assert!(is_quit_char(&wrap(wrap(quit_key(3)))), "nested Tracked unwraps");
        assert!(!is_quit_char(&wrap(key('x', 0))));
        assert!(!is_quit_char(&wrap(key('g', ROMACS_CTRL_MASK | ROMACS_META_MASK))));
        let released = InputEvent::Key { key: FrontendKey::Character('g'), modifiers: ROMACS_CTRL_MASK, pressed: false, emacs_frame_id: 1 };
        assert!(!is_quit_char(&wrap(released)));
        assert!(!is_quit_char(&wrap(InputEvent::WindowClose { emacs_frame_id: 1 })));

        let signal = Arc::new(QuitSignal::new());
        let hook = QuitHook(signal.clone(), Arc::new(InputCutoff::default()));
        signal.set_busy(true);
        assert!(hook.interrupt(&wrap(quit_key(1))));
        assert_eq!(signal.set_busy(false), 1);
    }
}
