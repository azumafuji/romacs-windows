//! File notification (`prim/leaf/inotify.rs`, `file_watch/`): GNU
//! inotify.c's one instance per Emacs, whose descriptor the keyboard waits
//! poll.
//!
//! On Linux these are inotify's system calls. On macOS there is no inotify,
//! and Romacs has no kqueue backend yet: each call fails with ENOSYS, and
//! lisp/vm/inotify.el does not provide the `inotify` feature there, so
//! filenotify.el finds no library and `file-notify-add-watch` signals
//! `file-notify-error`, as GNU built without file notification does.

use std::ffi::CStr;
use std::io;
#[cfg(unix)]
use std::os::fd::{BorrowedFd, OwnedFd};
#[cfg(windows)]
use crate::subprocess::endpoint::Endpoint;

#[cfg(target_os = "linux")]
use super::os;
#[cfg(unix)]
use super::record::gate;

/// Whether this system has inotify, the Linux kernel's: elsewhere every
/// call here refuses with ENOSYS.
// HOST(pure): which system calls this build makes
#[must_use]
pub fn inotify_possible() -> bool { cfg!(target_os = "linux") }

/// `inotify_init1(2)`, close-on-exec and nonblocking.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise returns the error creating the
/// inotify instance.
// HOST(acquisition): a file-notify descriptor or watch
#[cfg(target_os = "linux")]
pub fn inotify_init() -> io::Result<OwnedFd> {
    use rustix::fs::inotify::CreateFlags;
    gate(|| "inotify".into())?;
    rustix::fs::inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(os)
}

/// No file notification instance here: ENOSYS.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise returns `ENOSYS`.
// HOST(acquisition): a file-notify descriptor or watch
#[cfg(target_os = "macos")]
pub fn inotify_init() -> io::Result<OwnedFd> {
    gate(|| "inotify".into())?;
    Err(unavailable())
}

/// A watcher: refused on Windows.
///
/// # Errors
/// Always returns unavailable.
// HOST(pure): does nothing
#[cfg(windows)]
pub fn inotify_init() -> io::Result<Endpoint> {
    Err(super::unavailable("A file watcher is"))
}

/// `inotify_add_watch(2)`: PATH's watch descriptor on FD with MASK.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates watch errors, including
/// an invalid mask or an exhausted watch limit.
// HOST(acquisition): a file-notify descriptor or watch
#[cfg(target_os = "linux")]
pub fn inotify_add_watch(fd: BorrowedFd<'_>, path: &CStr, mask: u32) -> io::Result<i32> {
    gate(|| format!("inotify watch {}", path.to_string_lossy()))?;
    rustix::fs::inotify::add_watch(fd, path, rustix::fs::inotify::WatchFlags::from_bits_retain(mask)).map_err(os)
}

/// No watch here: ENOSYS.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise returns `ENOSYS`.
// HOST(acquisition): a file-notify descriptor or watch
#[cfg(target_os = "macos")]
pub fn inotify_add_watch(_: BorrowedFd<'_>, path: &CStr, _: u32) -> io::Result<i32> {
    gate(|| format!("inotify watch {}", path.to_string_lossy()))?;
    Err(unavailable())
}

/// No watch on Windows: refused.
///
/// # Errors
/// Always returns unavailable.
// HOST(pure): refuses: no watcher is made on Windows (`inotify_init`)
#[cfg(windows)]
pub fn inotify_add_watch(_: &Endpoint, _: &CStr, _: u32) -> io::Result<i32> {
    Err(super::unavailable("A file watcher is"))
}

/// `inotify_rm_watch(2)`.
///
/// # Errors
/// Propagates removal errors, including an invalid or expired watch descriptor.
// HOST(escape): drops a watch: no inverse
#[cfg(target_os = "linux")]
pub fn inotify_rm_watch(fd: BorrowedFd<'_>, wd: i32) -> io::Result<()> {
    rustix::fs::inotify::remove_watch(fd, wd).map_err(os)
}

/// No watch to drop here: ENOSYS.
///
/// # Errors
/// Returns `ENOSYS`.
// HOST(escape): drops a watch: no inverse
#[cfg(target_os = "macos")]
pub fn inotify_rm_watch(_: BorrowedFd<'_>, _: i32) -> io::Result<()> {
    Err(unavailable())
}

/// No watch to drop on Windows: refused.
///
/// # Errors
/// Always returns unavailable.
// HOST(pure): refuses: no watcher is made on Windows (`inotify_init`)
#[cfg(windows)]
pub fn inotify_rm_watch(_: &Endpoint, _: i32) -> io::Result<()> {
    Err(super::unavailable("A file watcher is"))
}

/// The `struct inotify_event` records queued on FD, as their bytes; none
/// when nothing is queued (FD is nonblocking).
///
/// # Errors
/// Propagates queue size and read errors. A nonblocking `EAGAIN` yields an
/// empty vector.
// HOST(take): the queued file-notify events, nonblocking, consumed
#[cfg(target_os = "linux")]
pub fn inotify_read(fd: BorrowedFd<'_>) -> io::Result<Vec<u8>> {
    let queued = usize::try_from(rustix::io::ioctl_fionread(fd).map_err(os)?).map_err(io::Error::other)?;
    // One record at least, whatever FIONREAD said, so a read never fails
    // with EINVAL for a buffer too small for the next record.
    let mut buffer = vec![0u8; queued.max(std::mem::size_of::<libc::inotify_event>() + 256)];
    match rustix::io::read(fd, &mut buffer[..]) {
        Ok(n) => { buffer.truncate(n); Ok(buffer) }
        Err(rustix::io::Errno::AGAIN) => Ok(Vec::new()),
        Err(e) => Err(os(e)),
    }
}

/// No events here: ENOSYS.
///
/// # Errors
/// Returns `ENOSYS`.
// HOST(take): the queued file-notify events, nonblocking, consumed
#[cfg(target_os = "macos")]
pub fn inotify_read(_: BorrowedFd<'_>) -> io::Result<Vec<u8>> {
    Err(unavailable())
}

/// No events on Windows: refused.
///
/// # Errors
/// Always returns unavailable.
// HOST(pure): refuses: no watcher is made on Windows (`inotify_init`)
#[cfg(windows)]
pub fn inotify_read(_: &Endpoint) -> io::Result<Vec<u8>> {
    Err(super::unavailable("A file watcher is"))
}

#[cfg(target_os = "macos")]
fn unavailable() -> io::Error {
    io::Error::from_raw_os_error(libc::ENOSYS)
}
