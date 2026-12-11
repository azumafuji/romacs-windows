//! A worker's own start on Windows, and the signals its spawner sends: no
//! worker starts there yet (`host::socketpair`).
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;

/// A sealed frame's file, beside a packet: there is no socket to send on.
pub(super) fn beside<'a>(socket: &'a Endpoint, _: &'a std::fs::File) -> EndpointRef<'a> {
    socket.none()
}

pub(super) fn signal(pidfd: EndpointRef<'_>, _: i32) -> std::io::Result<()> {
    pidfd.none()
}

pub(super) fn hang_up(pidfd: EndpointRef<'_>, _: bool) -> std::io::Result<()> {
    pidfd.none()
}

/// How a signal ranks among those held for a worker: there is no worker.
pub(super) fn strength(_: i32) -> i32 {
    0
}

/// A worker's start: refused.
///
/// # Errors
/// Always.
pub fn worker_socket(_: i32, _: Option<i32>) -> std::result::Result<Endpoint, String> {
    Err("Worker VMs are not available on Windows yet".into())
}
