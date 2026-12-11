//! The agents' state directory as the rows are read from it (`rows.rs`): the
//! directory opened once, its files by their names under it, and the lock of
//! its one owner.
//!
//! Windows reads none of it yet. The watermark of the rows since a moment
//! holds a file's number, which std has no name for there, and no agent runs
//! there to have written one. A directory that is not there has no rows, as
//! anywhere; one that is there is an error, never no rows.
use super::Stamp;
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;

/// The directory, open.
#[cfg(unix)]
pub(super) type Root = rustix::fd::OwnedFd;

/// The directory, open: there is no value of it.
#[cfg(windows)]
pub(super) struct Root(std::convert::Infallible);

/// Open `root` as a directory fd, or `None` when `root` does not exist.
#[cfg(unix)]
pub(super) fn open_root(root: &Path) -> io::Result<Option<Root>> {
    let flags = rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC;
    // HOST(rustix::file, acquisition): open agent state root directory for relative statx and reads
    match rustix::fs::open(root, flags, rustix::fs::Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => Ok(None),
        Err(err) => Err(io::Error::from(err)),
    }
}

/// Read the `mtime` of `rel` under `root_fd` using `statx`, or `None` if absent.
#[cfg(unix)]
pub(super) fn statx_mtime(root_fd: &Root, rel: &str) -> Option<Stamp> {
    // HOST(rustix::file, pure): read session metadata mtime without opening the file
    let st = rustix::fs::statx(root_fd, rel, rustix::fs::AtFlags::empty(), rustix::fs::StatxFlags::MTIME).ok()?;
    Some((st.stx_mtime.tv_sec, i64::from(st.stx_mtime.tv_nsec)))
}

/// Whether `rel` exists under `root_fd`.
#[cfg(unix)]
pub(super) fn statx_exists(root_fd: &Root, rel: &str) -> bool {
    // HOST(rustix::file, pure): check presence of session marker file without opening it
    rustix::fs::statx(root_fd, rel, rustix::fs::AtFlags::empty(), rustix::fs::StatxFlags::TYPE).is_ok()
}

/// Read raw bytes of `rel` under `root_fd` into `buf`, returning true on success.
#[cfg(unix)]
pub(super) fn read_bytes_at(root_fd: &Root, rel: &str, buf: &mut Vec<u8>) -> bool {
    let flags = rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NONBLOCK;
    // HOST(rustix::file, acquisition): open session metadata file non-blocking relative to root fd
    let Ok(fd) = rustix::fs::openat(root_fd, rel, flags, rustix::fs::Mode::empty()) else {
        return false;
    };
    buf.clear();
    File::from(fd).read_to_end(buf).is_ok()
}

/// Read `(mtime, ino, size)` of `rel` under `root_fd` in one `statx` call.
#[cfg(unix)]
pub(super) fn statx_meta(root_fd: &Root, rel: &str) -> Option<(Stamp, u64, u64)> {
    let mask = rustix::fs::StatxFlags::MTIME | rustix::fs::StatxFlags::INO | rustix::fs::StatxFlags::SIZE;
    // HOST(rustix::file, pure): read session metadata mtime, inode and size without opening the file
    let st = rustix::fs::statx(root_fd, rel, rustix::fs::AtFlags::empty(), mask).ok()?;
    Some(((st.stx_mtime.tv_sec, i64::from(st.stx_mtime.tv_nsec)), st.stx_ino, st.stx_size))
}

/// Acquire a non-blocking exclusive `flock` on `root/owner.lock` (`0o600`).
/// Returns `Ok(Some(file))` when acquired, or `Ok(None)` when another process holds it.
///
/// # Errors
/// Returns an I/O error if `root` cannot be created or `owner.lock` cannot be opened.
#[cfg(unix)]
pub fn try_lock_owner(root: &Path) -> io::Result<Option<File>> {
    // HOST(std::fs, escape): ensure agents state root exists before opening owner.lock
    std::fs::create_dir_all(root)?;
    let lock_path = root.join("owner.lock");
    let flags = rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CREATE | rustix::fs::OFlags::CLOEXEC;
    let mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
    // HOST(rustix::file, acquisition): open agents state root owner.lock for exclusive flock
    let fd = rustix::fs::open(&lock_path, flags, mode).map_err(io::Error::from)?;
    match rustix::fs::flock(&fd, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(File::from(fd))),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(err) => Err(io::Error::from(err)),
    }
}

/// `None` when `root` does not exist; one that does is refused.
#[cfg(windows)]
pub(super) fn open_root(root: &Path) -> io::Result<Option<Root>> {
    match crate::host::metadata(root) {
        Ok(meta) if meta.file_type().is_dir() => Err(crate::host::unavailable("Agent sessions are")),
        Ok(_) => Ok(None),
        Err(err) if matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
pub(super) fn statx_mtime(root: &Root, _: &str) -> Option<Stamp> {
    match root.0 {}
}

#[cfg(windows)]
pub(super) fn statx_exists(root: &Root, _: &str) -> bool {
    match root.0 {}
}

#[cfg(windows)]
pub(super) fn read_bytes_at(root: &Root, _: &str, _: &mut Vec<u8>) -> bool {
    match root.0 {}
}

#[cfg(windows)]
pub(super) fn statx_meta(root: &Root, _: &str) -> Option<(Stamp, u64, u64)> {
    match root.0 {}
}

/// Acquire the owner's lock, `root/owner.lock`: `Ok(None)` when another
/// process holds it. It ends with the file returned, or its process. ROOT
/// must be this user's alone and no link, and is held while the file is
/// opened in it; the file too, and while it is open nobody can delete it or
/// take ROOT's name for another directory.
///
/// # Errors
/// Returns an I/O error if `root` cannot be created or is open to others, or
/// `owner.lock` cannot be opened or is.
#[cfg(windows)]
pub fn try_lock_owner(root: &Path) -> io::Result<Option<File>> {
    use crate::host;
    if let Some(parent) = root.parent() {
        host::create_dir_all(parent)?;
    }
    match host::create_dir(root, 0o700) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let held = host::hold_private_dir(root)?;
    let file = host::open_store_file(held.join("owner.lock"), host::StoreOpen::Write { create: true, truncate: false })?;
    Ok(host::lock(&file, host::Flock::TryExclusive)?.then_some(file))
}
