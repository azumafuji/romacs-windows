//! Windows's side of the file layer (`fs.rs`).
//!
//! An ordinary file is made with its directory's access rules and opened for
//! all to share, as on Unix. A file whose mode shuts others out is made this
//! user's alone in the call that makes it (`identity::make_private`), or is
//! not made. What Windows has no way to do is an error, never a success.
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::ffi::{CStr, OsString};
use std::fs::{File, FileTimes, Metadata};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_EXECUTE,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
    FILE_CASE_SENSITIVE_INFO, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_DATA, FileCaseSensitiveInfo, GetFileInformationByHandleEx, READ_CONTROL, WRITE_DAC,
};

use super::super::error::{c_error, c_number};
use super::super::identity::{self, Others};
use super::super::record::{building, errno, gate, probed};
use super::super::{bytes, file_path, sys, unavailable};
use super::{FsUsage, Ids};
use crate::subprocess::endpoint::Endpoint;

/// Others may do anything with the file while it is open here.
const ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// `open_input`'s flag to refuse a link in the file's place.
pub const NO_FOLLOW: i32 = 1;

/// The path PATH's bytes are.
pub(super) fn named(path: &CStr) -> io::Result<Cow<'static, Path>> {
    file_path(path.to_bytes().to_vec()).map(Cow::Owned)
}

/// The facts of a stat that Lisp can observe.
// HOST(pure): reads a stat in memory
pub(in super::super) fn stat_facts(m: &Metadata) -> Json {
    let kind = m.file_attributes() & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
    json!({"attributes": kind, "len": m.len(), "mtime": m.last_write_time()})
}

/// What is at PATH opened for RIGHTS, a directory too; with NOFOLLOW a link
/// itself.
fn open(path: &Path, rights: u32, nofollow: bool) -> io::Result<File> {
    let link = if nofollow { FILE_FLAG_OPEN_REPARSE_POINT } else { 0 };
    std::fs::OpenOptions::new().access_mode(rights).share_mode(ALL).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link).open(path)
}

/// A directory opens, as on Unix: its callers ask what they have. Whether a
/// link was there is asked of what was opened, not of its name.
pub(super) fn open_input(path: &Path, flags: i32) -> io::Result<File> {
    let file = open(path, FILE_GENERIC_READ, flags & NO_FOLLOW != 0)?;
    if flags & NO_FOLLOW != 0 && identity::is_link(&file.metadata()?) {
        return Err(c_error(libc::ELOOP));
    }
    Ok(file)
}

/// PATH opened to be read whole: EISDIR for a directory, as read(2) says,
/// where opening it as a file would only be denied.
fn whole(path: &Path) -> io::Result<File> {
    let file = open(path, FILE_GENERIC_READ, false)?;
    if file.metadata().is_ok_and(|m| m.is_dir()) { Err(c_error(libc::EISDIR)) } else { Ok(file) }
}

pub(super) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut whole(path)?, &mut bytes).map(|_| bytes)
}

pub(super) fn read_to_string(path: &Path) -> io::Result<String> {
    io::read_to_string(whole(path)?)
}

pub(super) use identity::has_own_rules as has_acl;

/// Asked of Windows itself: the file is opened for just these rights, and
/// closed. One another program holds may still be used by its rules, which
/// is what is asked. To run a file is here the right to; that Windows also
/// goes by its name is for what runs it.
pub(super) fn access(path: &CStr, mode: i32, _: Ids) -> io::Result<()> {
    let asked = [(4, FILE_READ_DATA), (2, FILE_WRITE_DATA | FILE_APPEND_DATA), (1, FILE_EXECUTE)];
    let rights = asked.iter().filter(|(bit, _)| mode & bit != 0).fold(FILE_READ_ATTRIBUTES, |all, (_, right)| all | right);
    match open(&named(path)?, rights, false) {
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) => Ok(()),
        opened => opened.map(drop),
    }
}

/// In bytes: Windows says no more. It asks of a directory.
pub(super) fn statvfs(path: &CStr) -> io::Result<FsUsage> {
    let path = std::path::absolute(&*named(path)?)?;
    let dir = if std::fs::metadata(&path)?.is_dir() { &*path } else { path.parent().unwrap_or(&path) };
    let [available, blocks, free] = sys::disk_space(dir)?;
    Ok(FsUsage { block: 1, fragment: 1, blocks, free, available })
}

pub(super) fn sync_all() -> io::Result<()> {
    Err(unavailable("Writing out every disk is"))
}

/// Windows flushes a directory through a handle that may write it.
pub(super) fn sync_dir(dir: &Path) -> io::Result<()> {
    open(dir, FILE_GENERIC_WRITE, false)?.sync_all()
}

/// Nothing is shared: the caller copies.
pub(super) fn clone_file(_: &File, _: &File) -> bool {
    false
}

pub(super) fn fchown(_: &File, _: Option<u32>, _: Option<u32>) -> io::Result<()> {
    Err(unavailable("Giving a file to another user is"))
}

// What new files deny, and the modes.

/// What new files deny others: kept for this process by Romacs, as Windows
/// has none.
static UMASK: AtomicU32 = AtomicU32::new(0o022);

/// The process umask.
// HOST(pure): reads a number this process keeps
pub fn umask() -> io::Result<u32> {
    Ok(UMASK.load(Ordering::SeqCst))
}

/// umask(2): replace the process's file mode creation mask with MASK.
// HOST(escape): the umask (`set-default-file-modes`)
pub fn set_umask(mask: u32) {
    UMASK.store(mask & 0o777, Ordering::SeqCst);
}

/// Whether a new file of MODE shuts others out: the umask applied, they may
/// not read it. There are no groups here, so a mode that lets one in and no
/// others in lets nobody in.
fn shuts(mode: u32) -> bool {
    mode & !UMASK.load(Ordering::SeqCst) & 0o004 == 0
}

/// How a file is opened and made: std's options, and the mode of a new file,
/// which std has none of on Windows.
#[derive(Clone, Debug)]
pub struct OpenOptions {
    std: std::fs::OpenOptions,
    make: Make,
    append: bool,
    read: bool,
    mode: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Make {
    No,
    Missing,
    New,
}

impl Default for OpenOptions {
    // HOST(pure): options in memory
    fn default() -> Self {
        Self::new()
    }
}

/// As std's of the same names.
impl OpenOptions {
    // HOST(pure): options in memory
    #[must_use]
    pub fn new() -> Self {
        Self { std: std::fs::OpenOptions::new(), make: Make::No, append: false, read: false, mode: 0o666 }
    }
    // HOST(pure): options in memory
    pub fn read(&mut self, on: bool) -> &mut Self {
        self.std.read(on);
        self.read = on;
        self
    }
    // HOST(pure): options in memory
    pub fn write(&mut self, on: bool) -> &mut Self {
        self.std.write(on);
        self
    }
    // HOST(pure): options in memory
    pub fn append(&mut self, on: bool) -> &mut Self {
        self.std.append(on);
        self.append = on;
        self
    }
    // HOST(pure): options in memory
    pub fn truncate(&mut self, on: bool) -> &mut Self {
        self.std.truncate(on);
        self
    }
    // HOST(pure): options in memory
    pub fn create(&mut self, on: bool) -> &mut Self {
        self.std.create(on);
        if self.make != Make::New { self.make = if on { Make::Missing } else { Make::No }; }
        self
    }
    // HOST(pure): options in memory
    pub fn create_new(&mut self, on: bool) -> &mut Self {
        self.std.create_new(on);
        self.make = if on { Make::New } else { Make::No };
        self
    }
    /// The mode a file is made with, before the umask. One that keeps others
    /// from reading makes it this user's alone; any other gives it the rules
    /// of its directory. A file that is there keeps its own.
    // HOST(pure): options in memory
    pub fn mode(&mut self, mode: u32) -> &mut Self {
        self.mode = mode;
        self
    }

    /// PATH opened with these options.
    ///
    /// # Errors
    /// The call's own, and `PermissionDenied` when a file that is to shut
    /// others out would not.
    // HOST(acquisition): opens PATH, which may create it
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        if self.make != Make::No { creatable(path)?; }
        if self.make == Make::No || !shuts(self.mode) { return self.std.open(path); }
        let writing = if self.append { FILE_GENERIC_WRITE & !FILE_WRITE_DATA } else { FILE_GENERIC_WRITE };
        let made = identity::make_private(path, if self.read { writing | FILE_GENERIC_READ } else { writing }, ALL);
        match made {
            Err(error) if self.make == Make::Missing && is(&error, libc::EEXIST) => self.std.clone().create(false).open(path),
            made => made,
        }
    }
}

/// Whether ERROR is C's NUMBER.
// HOST(pure): reads an error in memory
pub(in super::super) fn is(error: &io::Error, number: i32) -> bool {
    c_number(error) == Some(number)
}

pub(super) fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    io::Write::write_all(&mut OpenOptions::new().write(true).create(true).truncate(true).open(path)?, data)
}

/// Whether what PATH names, links followed, is this user's alone, asked of
/// the open file (`identity::is_private`).
pub(super) fn private_file(path: &Path) -> io::Result<bool> {
    identity::is_private(&open(path, READ_CONTROL | FILE_READ_ATTRIBUTES, false)?)
}

/// FILE_CS_FLAG_CASE_SENSITIVE_DIR (winnt.h): the directory tells names
/// apart by case.
const CASE_SENSITIVE_DIR: u32 = 1;

/// Whether the directory DIR tells names apart by case, as a directory can
/// be set to on NTFS, and as WSL makes its own; most do not.
///
/// # Errors
/// The open's and the query's, as on a disk that keeps no such mark.
// HOST(pure): a stat, a listing or a path query
pub fn case_sensitive(dir: &Path) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    let dir = open(dir, FILE_READ_ATTRIBUTES, false)?;
    let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
    let size = std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32;
    // UNSAFE(std has no case rule of a directory: GetFileInformationByHandleEx is a system call)
    // SAFETY: DIR keeps its handle open; INFO is a live struct of the size given.
    if unsafe { GetFileInformationByHandleEx(dir.as_raw_handle(), FileCaseSensitiveInfo, (&raw mut info).cast(), size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.Flags & CASE_SENSITIVE_DIR != 0)
}

/// An error when Romacs should not make the last name of PATH, saying
/// why (`file_names::creatable`): a name that is there may still be opened
/// and deleted. The null device's path passes: it is opened, never made.
pub(super) fn creatable(path: &Path) -> io::Result<()> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.starts_with(&[0x5c, 0x5c, 0x2e, 0x5c]) { return Ok(()); }
    let Some(name) = path.file_name() else { return Ok(()) };
    crate::host::file_names::creatable(&crate::host::file_names::wtf8(&name.encode_wide().collect::<Vec<_>>()))
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why.to_string()))
}

pub(super) fn create_dir(path: &Path, mode: u32) -> io::Result<()> {
    creatable(path)?;
    if shuts(mode) { identity::make_private_dir(path) } else { std::fs::create_dir(path) }
}

/// As `mkdir -p`: a directory that is there will do, whosever it is, so this
/// says nothing of one it did not make. Who needs a private one asks of it
/// (`identity::hold_private_dir`). One that was made and is not private is
/// an error, though it is there by now.
pub(super) fn create_dir_all(path: &Path) -> io::Result<()> {
    if path.is_dir() { return Ok(()); }
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) { create_dir_all(parent)?; }
    match create_dir(path, 0o777) {
        Err(error) if is(&error, libc::EEXIST) && path.is_dir() => Ok(()),
        made => made,
    }
}

/// A new file named TEMPLATE with its trailing XXXXXX replaced, this user's
/// alone, and that name.
pub(super) fn temp_file(template: &Path) -> io::Result<(PathBuf, File)> {
    creatable(template)?;
    const LETTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut name: Vec<u16> = template.as_os_str().encode_wide().collect();
    let Some(stem) = name.len().checked_sub(6).filter(|&stem| name[stem..].iter().all(|&unit| unit == u16::from(b'X'))) else {
        return Err(c_error(libc::EINVAL));
    };
    for _ in 0..62_u32.pow(3) {
        let mut random = [0; 6];
        sys::random(&mut random)?;
        for (slot, byte) in name[stem..].iter_mut().zip(random) {
            *slot = u16::from(LETTERS[usize::from(byte) % LETTERS.len()]);
        }
        let path = PathBuf::from(OsString::from_wide(&name));
        match identity::make_private(&path, FILE_GENERIC_READ | FILE_GENERIC_WRITE, ALL) {
            Err(error) if is(&error, libc::EEXIST) => {}
            made => return made.map(|file| (path, file)),
        }
    }
    Err(c_error(libc::EEXIST))
}

/// chmod, which only ever takes rights away: from all but this user, SYSTEM
/// and Administrators, what MODE withholds from others (`identity::withhold`),
/// now and whatever the directory's rules become; and from everyone the writing of a file its owner may not write, by its
/// read-only mark. What the mode has of these and the file has not is
/// refused, as is what Windows cannot say: no success is given that is none.
/// Nor is a directory shut that has something in it: on Windows it does not
/// keep others from what it holds. Whether a file may be run is not changed.
pub(super) fn chmod(path: &CStr, mode: u32, nofollow: bool) -> io::Result<()> {
    let others = match mode & 0o007 {
        0 => Others::Nothing,
        4 | 5 => Others::Read,
        6 | 7 => Others::Write,
        _ => return Err(unavailable("A mode that lets others in and not read is")),
    };
    if mode & 0o7400 != 0o400 { return Err(unavailable("A mode of this kind is")); }
    let rights = READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
    let path = named(path)?;
    let file = open(&path, rights, nofollow)?;
    let now = file.metadata()?;
    let (closing, closed) = (mode & 0o200 == 0, now.permissions().readonly() && !now.is_dir());
    if closing && now.is_dir() { return Err(unavailable("A directory its owner may not write is")); }
    if closed && !closing {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "read-only, which a file mode never undoes on Windows"));
    }
    let full = || Ok::<_, io::Error>(others == Others::Nothing && now.is_dir() && std::fs::read_dir(&path)?.next().is_some());
    let before = full()?;
    identity::withhold(&file, others, !closing, before)?;
    // One made meanwhile may have the old rules.
    if !before && full()? { return Err(io::Error::other("something was put in the directory as it was shut")); }
    if closing && !closed {
        let mut permissions = now.permissions();
        permissions.set_readonly(true);
        file.set_permissions(permissions)?;
        if !file.metadata()?.permissions().readonly() { return Err(io::Error::other("the file was not made read-only")); }
    }
    Ok(())
}

/// Both of PATH's times set to TIME (seconds, nanoseconds), to the 100 ns
/// Windows keeps, or now; a link's own under NOFOLLOW.
pub(super) fn set_times(path: &CStr, time: Option<(i64, i64)>, nofollow: bool) -> io::Result<()> {
    let at = match time {
        Some((seconds, nanos)) => moment(seconds, nanos).ok_or_else(|| c_error(libc::EINVAL))?,
        None => SystemTime::now(),
    };
    open(&named(path)?, FILE_WRITE_ATTRIBUTES, nofollow)?.set_times(FileTimes::new().set_accessed(at).set_modified(at))
}

/// SECONDS and NANOS from 1970 on, or before it; None past what Windows has.
fn moment(seconds: i64, nanos: i64) -> Option<SystemTime> {
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let second = if seconds < 0 { SystemTime::UNIX_EPOCH.checked_sub(whole) } else { SystemTime::UNIX_EPOCH.checked_add(whole) };
    second?.checked_add(Duration::from_nanos(u64::try_from(nanos).ok()?))
}

// Names.

pub(super) fn rename_noreplace(from: &CStr, to: &CStr) -> io::Result<()> {
    sys::rename_noreplace(&named(from)?, &named(to)?)
}

/// Whether PATH names a link or a junction, and to a directory.
fn links(path: &Path) -> io::Result<(bool, bool)> {
    let here = std::fs::symlink_metadata(path)?;
    Ok((here.file_type().is_symlink(), here.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0))
}

/// A link goes, to a directory too, and what it names stays.
pub(super) fn remove_file(path: &Path) -> io::Result<()> {
    if links(path)? == (true, true) { std::fs::remove_dir(path) } else { std::fs::remove_file(path) }
}

/// A link to a directory is none, as on Unix.
pub(super) fn remove_dir(path: &Path) -> io::Result<()> {
    if links(path)?.0 { Err(c_error(libc::ENOTDIR)) } else { std::fs::remove_dir(path) }
}

/// A link of the kind of what TARGET names now, a file's when it names
/// nothing. Windows follows the text itself, and there `/` parts no names.
pub(super) fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    let parted = |unit: u16| if unit == u16::from(b'/') { u16::from(b'\\') } else { unit };
    let text = PathBuf::from(OsString::from_wide(&target.as_os_str().encode_wide().map(parted).collect::<Vec<_>>()));
    let there = link.parent().map_or_else(|| text.clone(), |dir| dir.join(&text));
    if there.is_dir() { std::os::windows::fs::symlink_dir(text, link) } else { std::os::windows::fs::symlink_file(text, link) }
}

// File notification: nothing watches files on Windows yet, so there is no
// watcher to give the rest.

/// A watcher: refused.
// HOST(pure): does nothing
pub fn inotify_init() -> io::Result<Endpoint> {
    Err(unavailable("A file watcher is"))
}

// HOST(pure): cannot be called
pub fn inotify_add_watch(watcher: &Endpoint, _: &CStr, _: u32) -> io::Result<i32> {
    watcher.none()
}

// HOST(pure): cannot be called
pub fn inotify_rm_watch(watcher: &Endpoint, _: i32) -> io::Result<()> {
    watcher.none()
}

// HOST(pure): cannot be called
pub fn inotify_read(watcher: &Endpoint) -> io::Result<Vec<u8>> {
    watcher.none()
}

// Access rules as text.

/// The access rules of the file PATH names, following a link, as text
/// (`identity::rules_text`), for `set_access_rules` to put on another. A
/// keyed probe, the place of `posix_acl`.
// HOST(pure): a stat, a listing or a path query
pub fn access_rules(path: &Path) -> io::Result<String> {
    let result = crate::host_calls::counted("acl", || open(path, READ_CONTROL, false).and_then(|file| identity::rules_text(&file)));
    if building() {
        probed("acl", path, result.as_ref().map_or_else(errno, |text| json!(text)));
    }
    result
}

/// Give the file PATH names the access rules RULES, which `access_rules`
/// read: just these, be they wider than its own. An error unless it then
/// has them.
// HOST(escape): changes a file's metadata others see
pub fn set_access_rules(path: &Path, rules: &str) -> io::Result<()> {
    gate(|| format!("set ACL of {}", bytes(path)))?;
    crate::host_calls::counted("set-acl", || open(path, READ_CONTROL | WRITE_DAC, false).and_then(|file| identity::set_rules_text(&file, rules)))
}
