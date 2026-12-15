//! The supervisor's transport on Unix: the socket every server attaches
//! over (`host.rs`). Its Windows counterpart is `host_windows.rs`.
#![forbid(unsafe_code)]
use std::path::Path;

pub(crate) use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

/// Bind SOCKET, replacing only a socket no one listens on.
pub(crate) fn listen(socket: Option<&Path>) -> Result<Listener, String> {
    let socket = socket.ok_or("--stdio is for systems with no local sockets: give --socket")?;
    if socket.exists() {
        if Stream::connect(socket).is_ok() { return Err(format!("{} is live", socket.display())); }
        std::fs::remove_file(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    }
    if let Some(parent) = socket.parent() { create_private(parent)?; }
    Listener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))
}

/// Nothing to keep: std gives a child only the three descriptors it is
/// given, the others being close-on-exec.
#[expect(clippy::unnecessary_wraps, reason = "the call is one for both systems, and Windows's can fail")]
pub(crate) fn keep_editor_pipes() -> Result<(), String> { Ok(()) }

pub(crate) fn create_private(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The harness's exit as the journal keeps it: its code, or 128 and the
/// signal that ended it.
pub(crate) fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(128 + std::os::unix::process::ExitStatusExt::signal(&status).unwrap_or(0))
}

/// Let the socket go: no server attaches to a host about to end.
pub(crate) fn close_endpoint(socket: Option<&Path>) {
    if let Some(socket) = socket { let _ = std::fs::remove_file(socket); }
}

/// The harness's output never waits on a server: a socket's write is
/// bounded by its timeout (`ATTACHED_WRITE`), then the server is let go.
pub(crate) fn throttle() {}

/// Nothing waits on the harness's end here (`throttle`).
pub(crate) fn harness_ended() {}
