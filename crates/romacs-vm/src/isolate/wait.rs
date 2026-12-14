//! One wake shared by all turns awaiting isolate traffic. An idle pump
//! can read their answers first, or Lisp can cancel a queued future with
//! no traffic at all. Signal the current waiters once and retire the
//! descriptor. No reader drains another's wake. The last wait to resume
//! drops it, and later waits start with a fresh, unsignalled descriptor.
use crate::{Result, Vm};
use std::os::fd::{AsRawFd, RawFd};

impl Vm {
    pub(crate) fn isolate_await_wait(&mut self, timeout: Option<std::time::Duration>) -> Result<crate::quit::WaitRecord> {
        let wait = crate::quit::WaitRecord::input(self.isolate_fds(), timeout).at("isolate");
        self.isolates.awaiting.listen(wait)
    }

    pub(crate) fn isolate_wake_waits(&mut self) {
        self.isolates.awaiting.signal();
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
