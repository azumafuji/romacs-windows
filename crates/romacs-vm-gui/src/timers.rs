//! Lisp timers and process output in the GUI's command loop, as GNU
//! keyboard.c `read_char` runs them: once the loop has no key to dispatch it
//! starts idling, handles the process output that is ready
//! (`romacs--process-idle`) and runs ripe timers (`romacs--timer-check-idle`,
//! the same `romacs--timer-check` the Lisp waits use), then blocks until the
//! next timer is due, a key arrives or a process is ready; a key press for a
//! command ends idleness (`timer_stop_idle`).
use romacs_display_runtime::thread_comm::InputEvent;
use romacs_vm::Vm;
use std::time::Duration;

/// What one idle check did.
#[derive(Debug, PartialEq)]
pub struct Idle {
    /// A timer ran or process output was handled: check again before
    /// blocking, and redisplay if what ran left the frame on screen stale
    /// (the redisplay trigger, trigger.rs).
    pub ran: bool,
    /// The echo area holds a message the display has not shown: one the
    /// timers left, here or in a wait elsewhere (`romacs--echo-shown`,
    /// echo.rs), the same text sent again too: its toast may be gone.
    pub message: bool,
    /// How long to block before the next timer is due; None when none is.
    pub delay: Option<Duration>,
}

/// One idle pass (`Vm::idle_round`, romacs-vm's `command_loop/idle.rs`, run
/// from Rust): file notification events (`read_char`'s special events),
/// process output and worker (isolate) messages, each every pass so a busy
/// connection never starves the workers, ripe timers, the idle auto-save
/// (with `AUTO_SAVE`), then, on a pass where none of those ran and no message
/// waits to be shown, whether to collect. Each enters Lisp only for the
/// work it finds.
///
/// With `AUTO_SAVE`, the idle auto-save (`romacs--auto-save`) is checked
/// too, once the command loop's Lisp half is installed, and its delay joins
/// the timers'. A save that ran is redisplayed, as `read_char`'s is: its
/// hooks may change buffers. The loop leaves it out while a paint it has
/// not retired is in flight, which it polls every millisecond: GNU
/// auto-saves after redisplay. An idle collection the Lisp asks for is
/// made here, after it returned: no request is running, so the request
/// code it compiled retires too. A key press arriving while it still
/// marks abandons it (`Vm::collect_garbage_until_key`): the key is read
/// at once, and the collection waits for the next quiet moment.
/// The pass is `read_char`'s wait (as `Vm::eval_as_wait`'s): a C-g that ends it,
/// typed as it began or left by a timer (`with-local-quit`), is the next
/// key read, and the pass counts as having run.
fn idle_pass(vm: &mut Vm, auto_save: bool, mut waits: Option<&mut romacs_vm_gui::turn_waits::TurnWaits>) -> Result<Idle, String> {
    // The watchdog counts the idle rounds of the evaluator's time awake.
    romacs_vm_gui::watchdog::idle_round();
    let Some(round) = vm.idle_round(auto_save)? else {
        return Ok(Idle { ran: true, message: false, delay: None });
    };
    // A parking host leaves timers and callbacks for their own turns.
    // Only the quiet pass after them may collect. A key that stops the
    // mark goes straight back to the input loop.
    let mut ran = round.ran;
    if let Some(ref mut waits) = waits { ran |= ready_turns(vm, waits)?; }
    if round.collect && !ran && !vm.turn_wakes_pending() && !waits.is_some_and(|w| w.poll_ready()) {
        vm.collect_garbage_until_key();
    }
    // Idle from the round on: until a live
    // image is due, the wait wakes when it will be; once it is, the wait
    // begins its pass at the next quiet moment (`live_image::wait`).
    let delay = sooner(round.delay, vm.live_image_due().filter(|left| !left.is_zero()));
    Ok(Idle { ran, message: round.message, delay })
}

/// Service output once, both between key batches and when idle.
pub fn process_turn(vm: &mut Vm, waits: &mut romacs_vm_gui::turn_waits::TurnWaits) -> Result<bool, String> {
    let id = waits.next_id();
    let Some(step) = vm.run_process_turn(id)? else { return Ok(false) };
    if let romacs_core::Step::Waiting(wait) = step { waits.park_lisp(id, wait); }
    Ok(true)
}

/// Give processes and page hooks a batch each and timers their usual budget.
pub fn idle_turns(vm: &mut Vm, waits: &mut romacs_vm_gui::turn_waits::TurnWaits, auto_save: bool) -> Result<Idle, String> {
    idle_pass(vm, auto_save, Some(waits))
}

#[cfg(test)]
pub fn idle(vm: &mut Vm, auto_save: bool) -> Result<Idle, String> {
    idle_pass(vm, auto_save, None)
}

/// Try each class once before letting a pending key cut the timer batch.
/// Sustained process output must leave room for both browsers and timers.
fn ready_turns(vm: &mut Vm, waits: &mut romacs_vm_gui::turn_waits::TurnWaits) -> Result<bool, String> {
    let mut ran = process_turn(vm, waits)?;
    let id = waits.next_id();
    if let Some(step) = vm.run_browser_turn(id)? {
        if let romacs_core::Step::Waiting(wait) = step { waits.park_lisp(id, wait); }
        ran = true;
    }
    ran |= timer_turns(vm, waits)?;
    Ok(ran)
}

/// The ripe timers, each a turn of its own that may wait in WAITS
/// (`Vm::run_timer_turn`), at most `TIMER_TURNS` a pass so that input is
/// read between them. A key arriving during a callback ends the batch
/// early. Return whether any timer ran.
pub fn timer_turns(vm: &mut Vm, waits: &mut romacs_vm_gui::turn_waits::TurnWaits) -> Result<bool, String> {
    const TIMER_TURNS: usize = 16;
    let mut ran = false;
    for _ in 0..TIMER_TURNS {
        let id = waits.next_id();
        match vm.run_timer_turn(id)? {
            None => break,
            Some(romacs_core::Step::Waiting(wait)) => waits.park_lisp(id, wait),
            Some(romacs_core::Step::Done) => {}
        }
        ran = true;
        if vm.host_key_pending() { break; }
    }
    Ok(ran)
}

/// Whether EVENT is input that ends idleness: a key press that is an event
/// (not a lone modifier). Releases, resizes and focus changes are not, as GNU
/// resumes idling after such events. By reference: a tracked event's receipt
/// is never cloned. PAINTED is the frame on screen, for a pointer's event.
pub fn ends_idle(event: &InputEvent, painted: Option<&romacs_layout_input::FrameSnapshot>) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => ends_idle(event, painted),
        &InputEvent::Key { ref key, modifiers, pressed: true, emacs_frame_id } => crate::native::translate(
            InputEvent::Key { key: *key, modifiers, pressed: true, emacs_frame_id },
        ).is_some(),
        event if crate::native::motion(event) => false,
        event => crate::native::on_window(event, painted) && crate::native::translate(event.clone()).is_some(),
    }
}

/// The shorter of two optional waits; None (block) only when both are.
pub fn sooner(a: Option<Duration>, b: Option<Duration>) -> Option<Duration> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod ready_tests;
#[cfg(test)]
mod tests;
