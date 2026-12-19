//! A host's C-g wakes the main VM's quittable wait at once (romacs#344):
//! the press `QuitSignal::interrupt` counts writes a byte to its signal's
//! quit wake pipe (`host::quit_wake`), which `Vm::block` polls beside its
//! descriptors, as a worker's waits poll its isolate wake pipe. Without it
//! a press is seen only at the wait's next 40 ms slice.
use super::QuitSignal;
use crate::Vm;
use crate::host::{self, QuitWake};
use crate::subprocess::endpoint::WaitSource;
use std::sync::Arc;

/// What woke a wait besides its descriptors (`Vm::wait_wake`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Wake {
    /// A worker's interrupt or termination: the wait returns for its
    /// caller to look.
    Worker,
    /// A host's press, or a stale byte of one taken outside a wait: the
    /// wait looks at the quit word, which says whether to end.
    Quit,
}

/// The wake pipe a wait polls, held open while it waits.
pub(crate) struct WaitWake {
    fd: WaitSource,
    quit: Option<Arc<QuitWake>>,
}

impl WaitWake {
    pub(crate) fn fd(&self) -> WaitSource {
        self.fd
    }

    /// What woke the wait, its pipe emptied, so it does not wake the next.
    pub(crate) fn drained(&self) -> Wake {
        if let Some(quit) = &self.quit {
            quit.drain();
            Wake::Quit
        } else {
            host::drain_isolate_wake();
            Wake::Worker
        }
    }
}

/// SIGNAL's key among the quit wake pipes: its address, which its `Arc`
/// keeps while any wait or host holds it.
fn key(signal: &QuitSignal) -> usize {
    std::ptr::from_ref(signal).addr()
}

/// TAKEN, a press SIGNAL's `interrupt` counted, after waking the wait it
/// may end: never blocking the input thread that pressed.
pub(crate) fn wake_if_taken(signal: &QuitSignal, taken: bool) -> bool {
    if taken && let Some(wake) = host::made_quit_wake(key(signal)) { wake.wake(); }
    taken
}

/// Whether a wait has taken this signal's wake pipe, which `Vm::block`
/// does just before it polls: a test presses then, past every safepoint
/// before the poll, so only the wake can end the wait at once.
#[cfg(feature = "test-hooks")]
impl QuitSignal {
    #[must_use]
    pub fn wait_began(&self) -> bool {
        host::made_quit_wake(key(self)).is_some()
    }
}

/// A signal's pipe closes with it (once no wait holds it).
impl Drop for QuitSignal {
    fn drop(&mut self) {
        host::forget_quit_wake(key(self));
    }
}

impl Vm {
    /// The wake pipe a wait polls beside its descriptors: a worker's
    /// isolate wake, or, while a host shares the signal (SHARED), the main
    /// VM's signal's quit wake. A forked worker inherits the quit wakes and
    /// never polls them, so it drains no press of its spawner's.
    pub(crate) fn wait_wake(&self, shared: bool) -> Option<WaitWake> {
        if let Some(fd) = self.worker_wake_fd() { return Some(WaitWake { fd, quit: None }); }
        let main = shared && !self.isolate_has_parent();
        let quit = main.then(|| host::quit_wake(key(&self.mutator.quit))).flatten()?;
        Some(WaitWake { fd: quit.fd(), quit: Some(quit) })
    }
}
