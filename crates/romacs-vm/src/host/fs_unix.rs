//! Unix's side of the file layer (`fs.rs`): its calls, with std's errors,
//! and the host functions Windows has no side of.
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::ffi::{CStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::super::error::c_error;
use super::super::record::{Fact, building, encoded, errno, gate, p_read, probed};
use super::super::{bytes, os, sys};
use super::{FsUsage, Ids, Input};

pub use std::fs::OpenOptions;
pub(super) use std::fs::{create_dir_all, read, read_to_string, remove_dir, remove_file, write};
pub(super) use std::os::unix::fs::{fchown, symlink};
pub(super) use sys::chmod;

/// The path PATH's bytes are.
#[expect(clippy::unnecessary_wraps, reason = "Windows refuses some names")]
pub(super) fn named(path: &CStr) -> io::Result<Cow<'_, Path>> {
    Ok(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes())).into())
}

/// The facts of a stat that Lisp can observe.
// HOST(pure): reads a stat in memory
pub(in super::super) fn stat_facts(m: &Metadata) -> Json {
    use std::os::unix::fs::MetadataExt;
    json!({"mode": m.mode(), "len": m.len(), "mtime": [m.mtime(), m.mtime_nsec()],
           "dev": m.dev(), "ino": m.ino(), "nlink": m.nlink(), "uid": m.uid(), "gid": m.gid()})
}

pub(super) fn open_input(path: &Path, flags: i32) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

pub(super) fn has_acl(file: &File) -> bool {
    [c"system.posix_acl_access", c"system.nfs4_acl"].iter().any(|attribute| {
        rustix::fs::fgetxattr(file, *attribute, &mut [0u8; 0][..]).is_ok()
    })
}

pub(super) fn access(path: &CStr, mode: i32, ids: Ids) -> io::Result<()> {
    let flags = match ids { Ids::Effective => rustix::fs::AtFlags::EACCESS, Ids::Real => rustix::fs::AtFlags::empty() };
    rustix::fs::accessat(rustix::fs::CWD, path, rustix::fs::Access::from_bits_retain(mode as u32), flags).map_err(os)
}

pub(super) fn statvfs(path: &CStr) -> io::Result<FsUsage> {
    rustix::fs::statvfs(path).map_err(os)
        .map(|u| FsUsage { block: u.f_bsize, fragment: u.f_frsize, blocks: u.f_blocks, free: u.f_bfree, available: u.f_bavail })
}

#[expect(clippy::unnecessary_wraps, reason = "Windows refuses")]
pub(super) fn sync_all() -> io::Result<()> {
    rustix::fs::sync();
    Ok(())
}

pub(super) fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub(super) fn clone_file(dest: &File, source: &File) -> bool {
    if rustix::fs::ioctl_ficlone(dest, source).is_ok() {
        return true;
    }
    const COPY_MAX: usize = (isize::MAX as usize) >> 30 << 30;
    while rustix::fs::copy_file_range(source, None, dest, None, COPY_MAX).is_ok_and(|n| n > 0) {}
    false
}

/// Whether what PATH names, links followed, is this user's alone, asked of
/// the open file: the effective user owns it, its mode gives its group and
/// others nothing, and no access list gives anyone more (`has_acl`).
#[expect(clippy::verbose_bit_mask, reason = "the group's and others' bits, as a mode is written in octal")]
pub(super) fn private_file(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let file = File::open(path)?;
    let meta = file.metadata()?;
    Ok(meta.uid() == super::super::euid() && meta.mode() & 0o077 == 0 && !has_acl(&file))
}

/// PATH's mode bits, a symlink's own unless FOLLOW, by the stat a build
/// records (`super::metadata`).
pub(super) fn file_mode(path: &Path, follow: bool) -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    Ok(if follow { super::metadata(path) } else { super::symlink_metadata(path) }?.mode() & 0o7777)
}

/// Unix needs none: a rename is the replacement, and the Lisp that asked
/// puts the modes and access list back.
pub(super) fn replace_file(_: &Path, _: &Path, _: Option<&Path>, _: bool) -> Result<Option<PathBuf>, super::Failed> {
    let error = io::Error::new(io::ErrorKind::Unsupported, "A replacement that keeps a file's access rules is Windows's; here a rename is");
    Err(super::Failed { left: super::Left::Unchanged, error })
}

/// Unix makes any name a path can hold.
#[expect(clippy::unnecessary_wraps, reason = "Windows refuses some names")]
pub(super) fn creatable(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn create_dir(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(mode).create(path)
}

pub(super) fn rename_noreplace(from: &CStr, to: &CStr) -> io::Result<()> {
    rustix::fs::renameat_with(rustix::fs::CWD, from, rustix::fs::CWD, to, rustix::fs::RenameFlags::NOREPLACE).map_err(os)
}

pub(super) fn set_times(path: &CStr, time: Option<(i64, i64)>, nofollow: bool) -> io::Result<()> {
    let stamp = match time {
        Some((seconds, nanos)) => rustix::fs::Timespec { tv_sec: seconds, tv_nsec: nanos },
        None => rustix::fs::Timespec { tv_sec: 0, tv_nsec: rustix::fs::UTIME_NOW },
    };
    let flags = if nofollow { rustix::fs::AtFlags::SYMLINK_NOFOLLOW } else { rustix::fs::AtFlags::empty() };
    let times = rustix::fs::Timestamps { last_access: stamp, last_modification: stamp };
    rustix::fs::utimensat(rustix::fs::CWD, path, &times, flags).map_err(os)
}

pub(super) fn temp_file(template: &Path) -> io::Result<(PathBuf, File)> {
    let (name, file) = sys::temp_file(template.as_os_str().as_bytes())?;
    Ok((PathBuf::from(OsString::from_vec(name)), file))
}

/// The kernel's random source, `/dev/urandom`.
// HOST(pure): opens /dev/urandom, which never blocks
pub fn random_source() -> io::Result<Input> {
    if building() {
        p_read(Fact::Seed, "random source".into());
    }
    File::open("/dev/urandom").map(|file| Input(file, None, None))
}

/// A file a child process reads as its standard input: this process reads
/// none of it.
// HOST(acquisition): opens a file a child reads as its standard input: a descriptor made
pub fn open_child_input(path: impl AsRef<Path>) -> io::Result<OwnedFd> {
    gate(|| format!("child input {}", bytes(path.as_ref())))?;
    File::open(path).map(OwnedFd::from)
}

/// The type of the filesystem holding PATH: statfs's `f_type`, a magic
/// number of linux/magic.h. A keyed probe.
// HOST(pure): a stat, a listing or a path query
pub fn filesystem_type(path: &Path) -> io::Result<u32> {
    // f_type is a signed word; the magic numbers are 32 bits.
    let result = crate::host_calls::counted("fs-type", || path_c_string(path).and_then(|name| rustix::fs::statfs(&*name).map_err(os).map(|s| s.f_type as u32)));
    if building() {
        probed("fs-type", path, result.as_ref().map_or_else(errno, |t| json!(t)));
    }
    result
}

/// The inode flags of DIRECTORY, opened without following a symlink
/// (FS_IOC_GETFLAGS, linux/fs.h). A keyed probe.
// HOST(pure): a stat, a listing or a path query
pub fn directory_flags(directory: &Path) -> io::Result<u32> {
    let result = crate::host_calls::counted("dir-flags", || read_directory_flags(directory));
    if building() {
        probed("dir-flags", directory, result.as_ref().map_or_else(errno, |f| json!(f)));
    }
    result
}

/// The POSIX access ACL of the file PATH names, following a symlink: its
/// `system.posix_acl_access' attribute, or None when it has none (its
/// mode bits are then its ACL). A keyed probe.
// HOST(pure): a stat, a listing or a path query
pub fn posix_acl(path: &Path) -> io::Result<Option<Vec<u8>>> {
    const NAME: &CStr = c"system.posix_acl_access";
    let result = (|| {
        let name = path_c_string(path)?;
        loop {
            let size = match rustix::fs::getxattr(&*name, NAME, &mut [0u8; 0][..]) {
                Ok(size) => size,
                Err(rustix::io::Errno::NODATA) => return Ok(None),
                Err(error) => return Err(os(error)),
            };
            let mut value = vec![0u8; size];
            match rustix::fs::getxattr(&*name, NAME, &mut value[..]) {
                Ok(read) => { value.truncate(read); return Ok(Some(value)); }
                // The attribute grew between the two calls: ask its size again.
                Err(rustix::io::Errno::RANGE) => {}
                Err(error) => return Err(os(error)),
            }
        }
    })();
    if building() {
        let observed = match &result { Ok(Some(value)) => encoded(value), Ok(None) => json!(null), Err(e) => errno(e) };
        probed("acl", path, observed);
    }
    crate::host_calls::counted("acl", || result)
}

fn read_directory_flags(directory: &Path) -> io::Result<u32> {
    use rustix::fs::OFlags;
    let name = path_c_string(directory)?;
    let fd = rustix::fs::open(&*name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, rustix::fs::Mode::empty()).map_err(os)?;
    rustix::fs::ioctl_getflags(&fd).map(|flags| flags.bits()).map_err(os)
}

fn path_c_string(path: &Path) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| c_error(libc::EINVAL))
}

/// Set the POSIX access ACL of the file PATH names to VALUE, in its
/// `system.posix_acl_access' form.
// HOST(escape): changes a file's metadata others see
pub fn set_posix_acl(path: &Path, value: &[u8]) -> io::Result<()> {
    gate(|| format!("set ACL of {}", bytes(path)))?;
    let name = path_c_string(path)?;
    crate::host_calls::counted("set-acl", || rustix::fs::setxattr(&*name, c"system.posix_acl_access", value, rustix::fs::XattrFlags::empty()).map_err(os))
}

// File notification (`prim/leaf/inotify.rs`): GNU inotify.c's one
// instance per Emacs, whose descriptor the keyboard waits poll.

/// inotify_init1(2), close-on-exec and nonblocking.
// HOST(acquisition): a file-notify descriptor or watch
pub fn inotify_init() -> io::Result<OwnedFd> {
    use rustix::fs::inotify::CreateFlags;
    gate(|| "inotify".into())?;
    rustix::fs::inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(os)
}

/// inotify_add_watch(2): PATH's watch descriptor on FD with MASK.
// HOST(acquisition): a file-notify descriptor or watch
pub fn inotify_add_watch(fd: std::os::fd::BorrowedFd<'_>, path: &CStr, mask: u32) -> io::Result<i32> {
    gate(|| format!("inotify watch {}", path.to_string_lossy()))?;
    rustix::fs::inotify::add_watch(fd, path, rustix::fs::inotify::WatchFlags::from_bits_retain(mask)).map_err(os)
}

/// inotify_rm_watch(2).
// HOST(escape): drops a watch: no inverse
pub fn inotify_rm_watch(fd: std::os::fd::BorrowedFd<'_>, wd: i32) -> io::Result<()> {
    rustix::fs::inotify::remove_watch(fd, wd).map_err(os)
}

/// The `struct inotify_event' records queued on FD, as their bytes; none
/// when nothing is queued (FD is nonblocking).
// HOST(take): the queued file-notify events, nonblocking, consumed
pub fn inotify_read(fd: std::os::fd::BorrowedFd<'_>) -> io::Result<Vec<u8>> {
    let queued = rustix::io::ioctl_fionread(fd).map_err(os)?;
    // One record at least, whatever FIONREAD said, so a read never fails
    // with EINVAL for a buffer too small for the next record.
    let mut buffer = vec![0u8; (queued as usize).max(std::mem::size_of::<libc::inotify_event>() + 256)];
    match rustix::io::read(fd, &mut buffer[..]) {
        Ok(n) => { buffer.truncate(n); Ok(buffer) }
        Err(rustix::io::Errno::AGAIN) => Ok(Vec::new()),
        Err(e) => Err(os(e)),
    }
}
