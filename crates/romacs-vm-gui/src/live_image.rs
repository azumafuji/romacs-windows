//! Live images in the GUI's command loop (`romacs_vm::world::save`): once
//! one is due (`Vm::live_image_due`, native), `read_char`'s wait waits for a
//! quiet moment, `QUIET` with nothing to read; then Lisp says where the
//! image goes (lisp/vm/live-image.el `romacs--live-image-ask`) and its pass
//! begins at once, and the wait steps it, each step at most `STEP` long.
//! Input, a terminal, a process or a timer that comes meanwhile wakes the
//! loop at once, which runs Lisp: the pass is abandoned, and is due again
//! at the next idle. Nothing stays asked between two waits.
use crate::host_wait::{self, Wake};
use crossbeam_channel::Receiver;
use romacs_display_runtime::thread_comm::InputEvent;
use romacs_vm::Vm;
use romacs_vm::world::save::Stepped;
use romacs_core::turn::WaitSource;
use std::time::{Duration, Instant};

/// A step's budget: it ends at the first look at the clock past it, which
/// copying a few more elements takes, so a step is at most a millisecond
/// and a key that arrives meanwhile waits no longer for the loop to read it.
const STEP: Duration = Duration::from_micros(600);

/// How long nothing must wake the loop before a pass begins.
const QUIET: Duration = Duration::from_millis(500);

/// `read_char`'s wait for at most TIMEOUT, as `host_wait::wait`, with the
/// live image's pass begun at a quiet moment and stepped until it is
/// copied or something wakes the loop.
pub fn wait(vm: &mut Vm, input: &Receiver<InputEvent>, native: &Receiver<()>,
            timeout: Option<Duration>, processes: &[(WaitSource, i16)]) -> Wake {
    let copying = vm.live_image_copying();
    let due = !copying && vm.live_image_due().is_some_and(|left| left.is_zero());
    if !(copying || due) || timeout.is_some_and(|timeout| timeout < QUIET) {
        return host_wait::wait(input, native, timeout, processes);
    }
    let timeout = if copying { timeout } else {
        match host_wait::wait(input, native, Some(QUIET), processes) {
            Wake::Timeout => {}
            wake => return wake,
        }
        let timeout = timeout.map(|timeout| timeout.saturating_sub(QUIET));
        if !begin(vm) {
            return host_wait::wait(input, native, timeout, processes);
        }
        timeout
    };
    let start = Instant::now();
    loop {
        let wake = host_wait::ready(input, native, processes)
            .or_else(|| timeout.filter(|limit| start.elapsed() >= *limit).map(|_| Wake::Timeout));
        if let Some(wake) = wake {
            vm.live_image_abandon(woke(&wake));
            return wake;
        }
        let _phase = romacs_vm::stall_sample::Phase::LiveImage.enter();
        if vm.live_image_step(STEP) != Stepped::Copying {
            break;
        }
    }
    host_wait::wait(input, native, timeout.map(|timeout| timeout.saturating_sub(start.elapsed())), processes)
}

/// Ask Lisp where the image goes, then begin its pass on VM: whether one
/// is under way. Lisp runs only here, once a pass is due and the session
/// quiet.
fn begin(vm: &mut Vm) -> bool {
    // The ask is the pass's: its first step counts from here.
    let began = Vm::live_image_clock();
    match vm.eval_as_wait("(romacs--live-image-ask)") {
        Ok(Some(_)) => vm.live_image_begin(began),
        // A key ended the ask, which may have asked: nothing stays asked.
        Ok(None) => {
            vm.live_image_abandon("input arrived");
            false
        }
        Err(why) => {
            vm.live_image_abandon(&why);
            false
        }
    }
}

/// Why WAKE abandons a pass, as the live images' state says it.
fn woke(wake: &Wake) -> &'static str {
    match wake {
        Wake::Input(_) | Wake::Closed => "input arrived",
        Wake::Native => "a native source had work",
        Wake::Process => "a process had output",
        Wake::Timeout => "a timer came due",
    }
}
