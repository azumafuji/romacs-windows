//! The agents' state directory as the rows are read from it (`rows.rs`): the
//! directory opened once, its files by their names under it, and the lock of
//! its one owner.
//!
//! On Windows the directory is held open, so it is neither renamed nor
//! deleted while it is read, and its files are read by their names under it;
//! a file's number is its whole 128-bit one (`host::file_id`), which the
//! watermark of the rows since a moment holds.
use super::Stamp;
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;

/// The directory, open.
#[cfg(unix)]
pub(super) type Root = rustix::fd::OwnedFd;

/// The directory, held open (no sharing of its deletion, so no rename), and
/// the name its files are read under.
#[cfg(windows)]
pub(super) struct Root {
    _held: File,
    path: std::path::PathBuf,
}

/// A file's number on its file system, as `statx_meta` gives it.
#[cfg(unix)]
pub(super) type FileNumber = u64;
/// A file's number on its file system, as `statx_meta` gives it: all of it.
#[cfg(windows)]
pub(super) type FileNumber = u128;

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
pub(super) fn statx_meta(root_fd: &Root, rel: &str) -> Option<(Stamp, FileNumber, u64)> {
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

/// Hold `root` open as a directory, or `None` when it does not exist (nor is
/// a directory). A link in its place is refused, as no directory to read.
#[cfg(windows)]
pub(super) fn open_root(root: &Path) -> io::Result<Option<Root>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // HOST(std::fs, OpenOptions, acquisition): hold the agent state root open while its files are read: as a
    // directory, a link itself, shared but for its deletion
    let opened = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(root);
    let held = match opened {
        Ok(held) => held,
        Err(err) if matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
        Err(err) => return Err(err),
    };
    // HOST(metadata, pure): what the held root is
    let meta = held.metadata()?;
    if !meta.file_type().is_dir() { return Ok(None); }
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is a link, not the agents' directory", root.display())));
    }
    Ok(Some(Root { _held: held, path: root.to_path_buf() }))
}

/// A modification time as a `statx` one: seconds and nanoseconds since 1970.
#[cfg(windows)]
fn stamp(time: std::time::SystemTime) -> Stamp {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => (i64::try_from(since.as_secs()).unwrap_or(i64::MAX), i64::from(since.subsec_nanos())),
        Err(before) => {
            let before = before.duration();
            let (secs, nanos) = (i64::try_from(before.as_secs()).unwrap_or(i64::MAX), i64::from(before.subsec_nanos()));
            if nanos == 0 { (-secs, 0) } else { (-secs - 1, 1_000_000_000 - nanos) }
        }
    }
}

#[cfg(windows)]
pub(super) fn statx_mtime(root: &Root, rel: &str) -> Option<Stamp> {
    let modified = crate::host::metadata(root.path.join(rel)).ok()?.modified().ok()?;
    Some(stamp(modified))
}

#[cfg(windows)]
pub(super) fn statx_exists(root: &Root, rel: &str) -> bool {
    crate::host::metadata(root.path.join(rel)).is_ok()
}

#[cfg(windows)]
pub(super) fn read_bytes_at(root: &Root, rel: &str, buf: &mut Vec<u8>) -> bool {
    match crate::host::read_file(root.path.join(rel)) {
        Ok(bytes) => { *buf = bytes; true }
        Err(_) => false,
    }
}

/// `(mtime, number, size)` of `rel` under `root`, its number asked of the
/// file open.
#[cfg(windows)]
pub(super) fn statx_meta(root: &Root, rel: &str) -> Option<(Stamp, FileNumber, u64)> {
    // HOST(File::open, acquisition): open session metadata file to read its number
    let file = File::open(root.path.join(rel)).ok()?;
    // HOST(metadata, pure): mtime and size of the open file
    let meta = file.metadata().ok()?;
    let number = crate::host::file_id(&file).ok()?.number();
    Some((stamp(meta.modified().ok()?), number, meta.len()))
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
