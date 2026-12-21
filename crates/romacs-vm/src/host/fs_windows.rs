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
use windows_sys::Win32::Foundation::{ERROR_CANT_ACCESS_FILE, ERROR_SHARING_VIOLATION};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_EXECUTE,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
    FILE_CASE_SENSITIVE_INFO, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    DELETE, FILE_WRITE_DATA, FileCaseSensitiveInfo, GetFileInformationByHandleEx, READ_CONTROL, WRITE_DAC,
};

use super::super::error::{c_error, c_number, symlink_error};
use super::super::identity::{self, Others};
use super::super::record::{building, errno, gate, probed};
use super::super::{bytes, file_path, sys, unavailable};
use super::{Failed, Found, FsUsage, Ids, Left, Recovery, recovery};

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

/// Retry opening an `AF_UNIX` reparse point with `FILE_FLAG_OPEN_REPARSE_POINT`
/// when Windows refuses normal traversal with `ERROR_CANT_ACCESS_FILE`.
fn open_socket_fallback(path: &Path, rights: u32, err: io::Error) -> io::Result<File> {
    if err.raw_os_error() != Some(ERROR_CANT_ACCESS_FILE.cast_signed()) { return Err(err); }
    match open(path, rights, true) {
        Ok(file) if identity::is_af_unix(&file) => Ok(file),
        _ => Err(err),
    }
}

/// Asked of Windows itself: the file is opened for just these rights, and
/// closed. One another program holds may still be used by its rules, which
/// is what is asked. To run a file is here the right to; that Windows also
/// goes by its name is for what runs it.
pub(super) fn access(path: &CStr, mode: i32, _: Ids) -> io::Result<()> {
    let asked = [(4, FILE_READ_DATA), (2, FILE_WRITE_DATA | FILE_APPEND_DATA), (1, FILE_EXECUTE)];
    let rights = asked.iter().filter(|(bit, _)| mode & bit != 0).fold(FILE_READ_ATTRIBUTES, |all, (_, right)| all | right);
    let path = named(path)?;
    match open(&path, rights, false) {
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) => Ok(()),
        Err(error) => open_socket_fallback(&path, rights, error).map(drop),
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
///
/// # Errors
/// Never fails on Windows: the mask is held by this process.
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

/// `FILE_CS_FLAG_CASE_SENSITIVE_DIR` (winnt.h): the directory tells names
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
    #[expect(clippy::cast_possible_truncation, reason = "FILE_CASE_SENSITIVE_INFO is a small fixed Windows struct")]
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
    const LETTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    creatable(template)?;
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
/// read-only mark. That mark it clears only where nobody but the owner
/// gains (`identity::may_clear_read_only`). What else the mode has that the
/// file has not is refused, as is what Windows cannot say: no success is given that is none.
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
    if closed && !closing { identity::may_clear_read_only(&file)?; }
    let full = || Ok::<_, io::Error>(others == Others::Nothing && now.is_dir() && std::fs::read_dir(&path)?.next().is_some());
    let before = full()?;
    identity::withhold(&file, others, !closing, before)?;
    // One made meanwhile may have the old rules.
    if !before && full()? { return Err(io::Error::other("something was put in the directory as it was shut")); }
    if closing != closed {
        let mut permissions = now.permissions();
        permissions.set_readonly(closing);
        file.set_permissions(permissions)?;
        if file.metadata()?.permissions().readonly() != closing { return Err(io::Error::other("the file's read-only mark did not change")); }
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
    let made = if there.is_dir() { std::os::windows::fs::symlink_dir(text, link) } else { std::os::windows::fs::symlink_file(text, link) };
    made.map_err(symlink_error)
}

// Modes and identity of open files.

/// Whether A and B are one file: one volume, one file number.
pub(super) fn same_open(a: &File, b: &File) -> io::Result<bool> {
    identity::same_file(a, b)
}

/// The open FILE's mode bits, worked out (`identity::mode_of`).
pub(super) fn open_mode(file: &File, path: &Path) -> io::Result<u32> {
    identity::mode_of(file, path)
}

/// PATH's mode bits, worked out; a link's own unless FOLLOW.
pub(super) fn file_mode(path: &Path, follow: bool) -> io::Result<u32> {
    let rights = READ_CONTROL | FILE_READ_ATTRIBUTES;
    crate::host_calls::counted("mode", || {
        let opened = open(path, rights, !follow).or_else(|e| if follow { open_socket_fallback(path, rights, e) } else { Err(e) })?;
        identity::mode_of(&opened, path)
    })
}

// Replacing a file whole.

/// PATH as Lisp writes it, for a message.
fn shown(path: &Path) -> String {
    String::from_utf8_lossy(&crate::host::lisp_name(path.as_os_str())).into_owned()
}

/// The identity of the open NEW, if it is a plain file of this user's: what
/// a replacement may be made of.
fn ours(new: &File) -> io::Result<identity::FileId> {
    let meta = new.metadata()?;
    if !meta.is_file() || identity::is_link(&meta) { return Err(c_error(libc::EINVAL)); }
    if identity::owner(new)? != identity::me()? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the new file is not this user's"));
    }
    identity::file_id(new)
}

/// FILE's identity and rules, read before its replacement, and the names
/// that take part.
struct Ready {
    old_id: identity::FileId,
    new_id: identity::FileId,
    rules: String,
    backup: PathBuf,
    /// The backup's name is one of ours (`spare_name`), to be removed.
    spare: bool,
    /// FILE has the read-only mark, lifted for the replacement.
    closed: bool,
    /// An old backup with the read-only mark there, lifted for the
    /// replacement: put back if it was not replaced.
    old_backup: Option<identity::FileId>,
    /// FILE's folder, held from the identity check on so that it cannot be
    /// renamed or replaced: only entries in it can change meanwhile.
    _dir: File,
}

/// What `prepare` found at FILE's name.
enum Prepared {
    /// Nothing: the new file, open, is to take the name; the folder held.
    Absent(File, File),
    Ready(Ready),
}

fn failed(left: Left, error: io::Error) -> Failed {
    Failed { left, error }
}

fn unchanged(error: io::Error) -> Failed {
    failed(Left::Unchanged, error)
}

pub(super) fn replace_file(new: &Path, file: &Path, backup: Option<&Path>, read_only_ok: bool) -> Result<Option<PathBuf>, Failed> {
    replace_file_by(new, file, backup, read_only_ok, &sys::replace_file)
}

/// `replace_file`, with REPLACE making the replacement as `ReplaceFileW`
/// does, so that Windows's rarer failures can be made to happen.
///
/// # Errors
/// As `replace_file`.
// HOST(escape): a rename or delete others see
pub fn replace_file_by(new: &Path, file: &Path, backup: Option<&Path>, read_only_ok: bool, replace: &dyn Fn(&Path, &Path, &Path) -> io::Result<()>)
    -> Result<Option<PathBuf>, Failed> {
    let ready = match prepare(new, file, backup, read_only_ok).map_err(unchanged)? {
        Prepared::Absent(fresh, _dir) => return placed(&fresh, file).map(|()| None),
        Prepared::Ready(ready) => ready,
    };
    // The marks ReplaceFileW would stop at are lifted, the old backup's first; whatever happens next, each comes back.
    let lifted = ready.old_backup.map_or(Ok(()), |id| sys::mark(&ready.backup, id, false))
        .and_then(|()| if ready.closed { sys::mark(file, ready.old_id, false) } else { Ok(()) });
    let outcome = if let Err(error) = lifted { Err(unchanged(error)) } else {
        let tried = replace(file, new, &ready.backup);
        let seen = [file, ready.backup.as_path(), new].map(|path| sys::found(path, ready.old_id, ready.new_id));
        settle(file, new, &ready, seen, tried)
    };
    // A spare backup that is to go once all is done is not marked first; every other surviving file is, each tried.
    let spare_goes = outcome.is_ok() && ready.spare;
    let mut failures = restore_backup(&ready);
    if ready.closed { failures.extend(remark(&ready, file, !spare_goes)); }
    match merged(outcome, &failures, file) {
        // Only now: Windows said it was done, the file at its name was checked, every mark is back.
        Ok(()) if ready.spare => remove_spare(&ready),
        Ok(()) => Ok(None),
        Err(Failed { left, mut error }) => {
            if spare_goes && ready.closed { failures = remark(&ready, &ready.backup, false); }
            if !failures.is_empty() && spare_goes { error = io::Error::other(format!("{error}; {}", failures.join("; "))); }
            Err(failed(left, kept(error, &ready, file)))
        }
    }
}

/// ERROR, saying where the old file is when it waits at the backup's name,
/// or, for a read-only one at neither name, that its mark may stay lifted.
fn kept(error: io::Error, ready: &Ready, file: &Path) -> io::Error {
    let at = |path: &Path| sys::identity_at(path).ok().flatten() == Some(ready.old_id);
    if at(&ready.backup) { return io::Error::other(format!("{error}. The old file is kept at {}", shown(&ready.backup))); }
    if ready.closed && !at(file) { return io::Error::other(format!("{error}. The old file is at neither name: its read-only mark may still be lifted")); }
    error
}

/// OUTCOME, with every failure to put a read-only mark back said in it.
fn merged(outcome: Result<(), Failed>, failures: &[String], file: &Path) -> Result<(), Failed> {
    if failures.is_empty() { return outcome; }
    let also = failures.join("; ");
    match outcome {
        Ok(()) => Err(failed(Left::Replaced, io::Error::other(format!("{} was replaced, but read-only marks are not back: {also}", shown(file))))),
        Err(Failed { left, error }) => Err(failed(left, io::Error::other(format!("{error}; nor are read-only marks back: {also}")))),
    }
}

/// Everything asked before the replacement; each refusal leaves all as it was.
fn prepare(new: &Path, file: &Path, backup: Option<&Path>, read_only_ok: bool) -> io::Result<Prepared> {
    let fresh = open(new, READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES | DELETE, true)?;
    let new_id = ours(&fresh)?;
    // Held to list it (an open for attributes alone shares nothing), denying deletes: no rename of it or above.
    let dir = std::fs::OpenOptions::new().access_mode(FILE_READ_DATA | FILE_READ_ATTRIBUTES).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(file.parent().ok_or_else(|| c_error(libc::EINVAL))?)?;
    // Then, of a folder that can no longer change: FILE's rules go on the new text where FILE is, never elsewhere.
    if new.parent().zip(file.parent()).map(|(a, b)| identity::same_directory(a, b)).transpose()? != Some(true) {
        return Err(io::Error::other(format!("{} is not beside {}, so it is not given its rules", shown(new), shown(file))));
    }
    let old = match open(file, READ_CONTROL | FILE_READ_ATTRIBUTES, true) {
        Ok(old) => old,
        // A file that cannot be opened is not a missing one.
        Err(error) if is(&error, libc::ENOENT) => return Ok(Prepared::Absent(fresh, dir)),
        Err(error) => return Err(error),
    };
    let meta = old.metadata()?;
    if identity::is_link(&meta) { return Err(io::Error::other(format!("{} is a link: its target, or the link, is to be named", shown(file)))); }
    if meta.is_dir() { return Err(c_error(libc::EISDIR)); }
    let closed = meta.permissions().readonly();
    if (closed || !writable(file)) && !read_only_ok {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is read-only, or not this user's to write", shown(file))));
    }
    // Replacing a file would make it this user's: another's is not replaced.
    if identity::owner(&old)? != identity::me()? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is another's: replacing it would make it this user's", shown(file))));
    }
    // ReplaceFileW refuses a read-only file: its mark is lifted only where that gives nobody else anything.
    if closed { identity::may_clear_read_only(&old)?; }
    let (old_id, rules) = (identity::file_id(&old)?, identity::rules_text(&old)?);
    // The new text becomes readable by just those who may read FILE, before it has FILE's name.
    identity::set_rules_text(&fresh, &rules)?;
    let (backup, spare) = match backup { Some(backup) => (backup.to_owned(), false), None => (sys::spare_name(file)?, true) };
    let old_backup = read_only_backup(&backup)?;
    if sys::identity_at(file)? != Some(old_id) { return Err(io::Error::other(format!("{} was replaced by another meanwhile: nothing was done", shown(file)))); }
    Ok(Prepared::Ready(Ready { old_id, new_id, rules, backup, spare, closed, old_backup, _dir: dir }))
}

/// The identity of an older backup at BACKUP with the read-only mark, which
/// `ReplaceFileW` would not replace: Some where its mark may be lifted, as
/// any other (`may_clear_read_only`); an error where it may not.
fn read_only_backup(backup: &Path) -> io::Result<Option<identity::FileId>> {
    let held = match open(backup, READ_CONTROL | FILE_READ_ATTRIBUTES, true) {
        Ok(held) => held,
        Err(error) if is(&error, libc::ENOENT) => return Ok(None),
        Err(error) => return Err(error),
    };
    if !held.metadata()?.permissions().readonly() { return Ok(None); }
    identity::may_clear_read_only(&held).map_err(|e| io::Error::new(e.kind(), format!("the old backup {}: {e}", shown(backup))))?;
    identity::file_id(&held).map(Some)
}

/// The read-only mark back on the old or the new file at FILE's name, and at
/// the backup's unless not `BACKUP_TOO`; each tried. What fails, or whose
/// identity cannot be told, is said.
fn remark(ready: &Ready, file: &Path, backup_too: bool) -> Vec<String> {
    let names: &[&Path] = if backup_too { &[file, ready.backup.as_path()] } else { &[file] };
    names.iter().filter_map(|&path| match sys::identity_at(path) {
        Ok(Some(id)) if id == ready.old_id || id == ready.new_id => sys::mark(path, id, true).err().map(|e| format!("{}: {e}", shown(path))),
        Ok(_) => None,
        Err(e) => Some(format!("{}: what is there cannot be told: {e}", shown(path))),
    }).collect()
}

/// An older backup whose mark was lifted has it back if it is still at its
/// name; one that cannot be told of is said.
fn restore_backup(ready: &Ready) -> Vec<String> {
    let Some(id) = ready.old_backup else { return Vec::new() };
    match sys::identity_at(&ready.backup) {
        Ok(Some(at)) if at == id => sys::mark(&ready.backup, id, true).err().map(|e| format!("the old backup {}: {e}", shown(&ready.backup))).into_iter().collect(),
        Ok(_) => Vec::new(),
        Err(e) => vec![format!("the old backup {}: what is there cannot be told: {e}", shown(&ready.backup))],
    }
}

/// What a replacement tried leaves, by what was SEEN (`recovery`).
fn settle(file: &Path, new: &Path, ready: &Ready, seen: [Found; 3], tried: io::Result<()>) -> Result<(), Failed> {
    match recovery(seen) {
        Recovery::Replaced => {
            // Checked first, then Windows's own word: either failing keeps the old file.
            keep_rules(file, ready).map_err(|error| failed(Left::Replaced, error))?;
            // The files are where success puts them, yet Windows said otherwise: its streams and marks are not sure.
            tried.map_err(|error| failed(Left::Replaced, io::Error::other(format!("{} was replaced, but Windows reported {error}", shown(file)))))
        }
        Recovery::Unchanged => Err(unchanged(tried.err().unwrap_or_else(|| io::Error::other("Windows said it replaced the file, and nothing moved")))),
        Recovery::PutBack => Err(put_back(file, ready, &tried)),
        Recovery::Stuck => {
            // The new text over another file there keeps FILE's rules, not that one's.
            let (left, kept) = match seen[0] {
                Found::New => (Left::Replaced, keep_rules(file, ready).err().map_or_else(String::new, |e| format!("; its rules could not be put back: {e}"))),
                // The old file is at its name as it was, whatever became of the others.
                Found::Old => (Left::Unchanged, String::new()),
                _ => (Left::Elsewhere, String::new()),
            };
            let why = tried.err().map_or_else(|| "no error".to_owned(), |e| e.to_string());
            Err(failed(left, io::Error::other(format!("{} was not cleanly replaced ({why}); nothing more was done: at its name {:?}, at {} {:?}, at {} {:?}{kept}",
                shown(file), seen[0], shown(&ready.backup), seen[1], shown(new), seen[2]))))
        }
    }
}

/// Whether this user may write FILE now, as `access` asks: by opening it to.
fn writable(file: &Path) -> bool {
    match open(file, FILE_READ_ATTRIBUTES | FILE_WRITE_DATA, true) {
        Err(error) => error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()),
        Ok(_) => true,
    }
}

/// The new file, open and checked, takes the name FILE, where nothing is,
/// by its handle; then the rules a file made there gets, unless the umask
/// shuts others out, when it stays private as it was written.
fn placed(fresh: &File, file: &Path) -> Result<(), Failed> {
    sys::rename_open(fresh, file).map_err(unchanged)?;
    if shuts(0o666) { return Ok(()); }
    identity::take_folder_rules(fresh).map_err(|error| failed(Left::Replaced, error))
}

/// The new file at FILE's name, by its handle, has FILE's owner (this user)
/// and rules: put back if it has others, an error if they will not be.
fn keep_rules(file: &Path, ready: &Ready) -> io::Result<()> {
    let now = open(file, READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES, true)?;
    if identity::file_id(&now)? != ready.new_id { return Err(io::Error::other("another file has its name")); }
    if identity::owner(&now)? != identity::me()? { return Err(io::Error::other("its owner is not the old file's")); }
    if identity::rules_text(&now)? != ready.rules { identity::set_rules_text(&now, &ready.rules)?; }
    Ok(())
}

/// After a replacement that worked and was checked: the backup that was only
/// a place to wait goes, through the handle that showed it is the old file.
/// Some name if it stays, then with its read-only mark back where it had
/// one; an error if that mark is not back.
fn remove_spare(ready: &Ready) -> Result<Option<PathBuf>, Failed> {
    let removed = open(&ready.backup, DELETE | FILE_READ_ATTRIBUTES, true)
        .and_then(|held| if identity::file_id(&held)? == ready.old_id { sys::delete(&held) } else { Err(c_error(libc::EEXIST)) });
    if removed.is_ok() { return Ok(None); }
    let marked = if ready.closed { remark(ready, &ready.backup, false) } else { Vec::new() };
    if marked.is_empty() { return Ok(Some(ready.backup.clone())); }
    Err(failed(Left::Replaced, io::Error::other(format!("replaced; the old file is left at {} without its read-only mark: {}", shown(&ready.backup), marked.join("; ")))))
}

/// After a replacement that left FILE's name empty: the old file, at the
/// backup's name by the identity of the handle that moves it, back to its
/// name, over nothing.
fn put_back(file: &Path, ready: &Ready, tried: &io::Result<()>) -> Failed {
    let why = tried.as_ref().err().map_or_else(|| "no error".to_owned(), ToString::to_string);
    let back = open(&ready.backup, DELETE | FILE_READ_ATTRIBUTES, true)
        .and_then(|held| if identity::file_id(&held)? == ready.old_id { sys::rename_open(&held, file) } else { Err(c_error(libc::EEXIST)) });
    match back {
        Ok(()) => unchanged(io::Error::other(format!("{} was not replaced ({why}); the old file was put back", shown(file)))),
        Err(error) => failed(Left::Elsewhere, io::Error::other(format!(
            "{} was not replaced ({why}), and the old file could not be put back ({error}): it is {}", shown(file), shown(&ready.backup)))),
    }
}

/// Whether a copy of the open SOURCE, named `SOURCE_PATH`, to TARGET can keep
/// its named streams: an error, before anything is written, where SOURCE has
/// some and TARGET's folder's volume keeps none. No stream is dropped in
/// silence.
///
/// # Errors
/// That refusal; the listing's and the queries' own.
// HOST(pure): a stat of each
pub fn streams_fit(source: &super::Input, source_path: &Path, target: &Path) -> io::Result<()> {
    let names = sys::streams_of(&source.0, source_path)?;
    if names.is_empty() { return Ok(()); }
    let folder = open(target.parent().ok_or_else(|| c_error(libc::EINVAL))?, FILE_READ_ATTRIBUTES, false)?;
    if sys::holds_streams(&folder)? { return Ok(()); }
    let listed: Vec<String> = names.iter().map(|name| String::from_utf16_lossy(name)).collect();
    Err(io::Error::other(format!("{} has named streams ({}), which the volume of {} cannot keep: nothing was copied",
        shown(source_path), listed.join(", "), shown(target))))
}

/// The named streams of the open SOURCE, named `SOURCE_PATH`, written to the
/// open TARGET, named `TARGET_PATH`, each whole, as Windows's own copy carries
/// them (the mark of a download among them). Each is opened by its name and
/// then shown, by identity, to be a stream of the very file already open,
/// before it is read or emptied.
///
/// # Errors
/// Where TARGET's volume keeps no streams and SOURCE has some (after the
/// bytes: the error says so); a stream of another file; the calls' own.
// HOST(escape): writes a file others see
pub fn copy_streams(source: &super::Input, source_path: &Path, target: &File, target_path: &Path) -> io::Result<()> {
    let names = sys::streams_of(&source.0, source_path)?;
    if names.is_empty() { return Ok(()); }
    if !sys::holds_streams(target)? {
        return Err(io::Error::other(format!("{} is copied, but not its named streams: its volume keeps none", shown(target_path))));
    }
    let (from_id, to_id) = (identity::file_id(&source.0)?, identity::file_id(target)?);
    let another = |path: &Path| io::Error::other(format!("{} is a stream of another file than the one copied", shown(path)));
    for name in names {
        let (from_path, to_path) = (sys::stream_path(source_path, &name), sys::stream_path(target_path, &name));
        let mut from = File::open(&from_path)?;
        if identity::file_id(&from)? != from_id { return Err(another(&from_path)); }
        let mut to = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&to_path)?;
        if identity::file_id(&to)? != to_id { return Err(another(&to_path)); }
        to.set_len(0)?;
        io::copy(&mut from, &mut to)?;
    }
    Ok(())
}

// Access rules as text.

/// The access rules of the file PATH names, following a link, as text
/// (`identity::rules_text`), for `set_access_rules` to put on another. A
/// keyed probe, the place of `posix_acl`.
///
/// # Errors
/// The open's and the query's own.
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
///
/// # Errors
/// The gate's, the open's, and `identity::set_rules_text`'s own.
// HOST(escape): changes a file's metadata others see
pub fn set_access_rules(path: &Path, rules: &str) -> io::Result<()> {
    gate(|| format!("set ACL of {}", bytes(path)))?;
    crate::host_calls::counted("set-acl", || open(path, READ_CONTROL | WRITE_DAC, false).and_then(|file| identity::set_rules_text(&file, rules)))
}
