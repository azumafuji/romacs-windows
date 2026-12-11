//! A worker's own start on Unix, and the signals its spawner sends.
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

/// How long a worker has to end after SIGTERM, past `isolate-kill-timeout',
/// the spawner's own escalation while it lives.
const TERMINATION_SECONDS: u32 = 2;

/// FILE, a sealed frame's, to be sent beside a packet on SOCKET.
pub(super) fn beside<'a>(_: &'a Endpoint, file: &'a std::fs::File) -> EndpointRef<'a> {
    file.as_fd()
}

/// SIGNAL to the process PIDFD names.
pub(super) fn signal(pidfd: EndpointRef<'_>, signal: i32) -> std::io::Result<()> {
    crate::host::pidfd_send_signal(pidfd, signal, false)
}

/// SIGHUP to the process PIDFD names, or with GROUP to its process group.
pub(super) fn hang_up(pidfd: EndpointRef<'_>, group: bool) -> std::io::Result<()> {
    crate::host::pidfd_send_signal(pidfd, libc::SIGHUP, group)
}

/// How SIGNAL ranks among those held for a worker not yet reported.
pub(super) fn strength(signal: i32) -> i32 {
    match signal { libc::SIGKILL => 2, libc::SIGTERM => 1, _ => 0 }
}

/// A worker's start: SIGTERM once its spawner's thread is gone, the
/// spawner PARENT checked against the pid this process has now (a parent
/// gone before the prctl leaves another), the isolate signals caught, and
/// descriptor FD taken as the control socket.
pub fn worker_socket(fd: i32, parent: Option<i32>) -> std::result::Result<OwnedFd, String> {
    // Before any VM: a zygote must hold no thread, and an isolate inherits
    // whatever asks for them.
    crate::gc_mark::forbid_threads();
    // HOST(thread): the isolate worker's own startup, before its VM serves
    crate::host::set_parent_death_signal(libc::SIGTERM).map_err(|e| e.to_string())?;
    if let Some(parent) = parent && crate::host::parent_pid() != parent {
        return Err(format!("isolate worker: parent {parent} is gone"));
    }
    // HOST(thread): the isolate worker's own startup, before its VM serves
    crate::host::catch_isolate_signals().map_err(|e| e.to_string())?;
    crate::host::limit_termination(TERMINATION_SECONDS);
    // UNSAFE(a descriptor inherited by number has no safe owner: from_raw_fd is unsafe)
    // SAFETY: the launcher put the socket at FD and nothing else owns it, so
    // this one owner closes it once.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
