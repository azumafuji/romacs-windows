//! One wake shared by all turns awaiting isolate traffic. An idle pump
//! can read their answers first, or Lisp can cancel a queued future with
//! no traffic at all. Signal the current waiters once and retire the
//! descriptor. No reader drains another's wake. The last wait to resume
//! drops it, and later waits start with a fresh, unsignalled descriptor.
use crate::{Result, Vm};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;

impl Vm {
    pub(crate) fn isolate_await_wait(&mut self, timeout: Option<std::time::Duration>) -> Result<crate::quit::WaitRecord> {
        let wake = if let Some(wake) = self.isolates.awaiting.upgrade() {
            wake
        } else {
            let wake = Arc::new(crate::host::eventfd().map_err(|e| e.to_string())?);
            self.isolates.awaiting = Arc::downgrade(&wake);
            wake
        };
        let mut fds = self.isolate_fds();
        fds.push((wake.as_raw_fd(), libc::POLLIN));
        let mut wait = crate::quit::WaitRecord::input(fds, timeout).at("isolate");
        wait.wake = Some(wake);
        Ok(wait)
    }

    pub(crate) fn isolate_wake_waits(&mut self) {
        let Some(wake) = std::mem::take(&mut self.isolates.awaiting).upgrade() else { return };
        // HOST(escape, internal): one write to a fresh nonblocking eventfd
        while rustix::io::write(&*wake, &1u64.to_ne_bytes()) == Err(rustix::io::Errno::INTR) {}
    }

    /// The descriptors a wait on the isolates needs: every peer's socket
    /// and every live worker's pidfd, readable when something happened.
    pub(crate) fn isolate_fds(&self) -> Vec<(RawFd, i16)> {
        let mut fds = Vec::new();
        if let Some(parent) = &self.isolates.parent && !parent.closed {
            fds.push((parent.socket.as_raw_fd(), libc::POLLIN));
        }
        if let Some(wake) = self.worker_wake_fd() {
            fds.push((wake, libc::POLLIN));
        }
        fds.extend(self.isolates.forked.values().map(|pidfd| (pidfd.as_raw_fd(), libc::POLLIN)));
        for worker in self.isolates.workers.values() {
            if !worker.peer.closed { fds.push((worker.peer.socket.as_raw_fd(), libc::POLLIN)); }
            if worker.status.is_none() && let Some(pidfd) = &worker.pidfd { fds.push((pidfd.as_raw_fd(), libc::POLLIN)); }
        }
        fds
    }
}
