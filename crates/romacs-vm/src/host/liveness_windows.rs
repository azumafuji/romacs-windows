//! What an editor's file lock needs of Windows (`prims/filelock.rs`): whether
//! the process a lock names lives, and the lock file itself, made whole
//! before it has its name, and held by one handle from its reading to its
//! removal, so that no lock but the one judged is ever removed.
//!
//! A lock is this process's only while it is the very file this process made,
//! with the text it wrote (`MADE`): never by its host and number alone, which
//! another machine of the same name, or an earlier process of the same number,
//! writes too. A process number is looked up among this Windows's
//! processes alone, to tell the user, never to let a lock go. These name
//! nothing of the VM, so that a small program can ask them on Windows.
use super::error::{c_error, c_number};
use super::identity::{FileId, file_id};
use super::record::{gate, wrote};
use super::sys;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, STILL_ACTIVE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// This machine's own name, the namespace of its processes for its file
/// locks: never a cluster's virtual name, which the environment can give
/// `system-name`; an error, never a stand-in, when Windows gives none.
///
/// # Errors
/// Windows's, when it gives no name.
// HOST(pure): a process, user or system query
pub fn machine_name() -> io::Result<String> {
    sys::physical_host_name()
}

/// What Windows tells of a process number. None lets a lock go: another
/// machine of this name has its own numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    /// The process with exactly that number has not ended.
    Alive,
    /// No process has the number, or the one that has it has ended: while
    /// an ended one is held open, its number is given to no other.
    Dead,
    /// One is there, and Windows tells this user nothing of it.
    Denied,
    /// Any other answer, or the process of another number.
    Unknown,
    /// No number Windows gives a process: 0, below it, or past 2³²−1.
    Unsupported,
}

/// Whether the process PID of this Windows lives. A failure to open it is
/// `Dead` only where Windows answers "invalid parameter", its answer for a
/// number no process has; and a process opened is asked for its own number,
/// as Windows opens one for a number off by its last two bits.
// HOST(pure): a process, user or system query
#[must_use]
pub fn process_state(pid: i64) -> Liveness {
    let Some(pid) = u32::try_from(pid).ok().filter(|&pid| pid != 0) else { return Liveness::Unsupported };
    let denied = |error: &io::Error| error.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed());
    match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Ok(process) => state_of(&process, pid, true),
        Err(error) if denied(&error) => match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(process) => state_of(&process, pid, false),
            Err(error) if denied(&error) => Liveness::Denied,
            Err(_) => Liveness::Unknown,
        },
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER.cast_signed()) => Liveness::Dead,
        Err(_) => Liveness::Unknown,
    }
}

/// The process PID, opened for RIGHTS.
fn open_process(pid: u32, rights: u32) -> io::Result<OwnedHandle> {
    // UNSAFE(std opens no process by its number: OpenProcess is a system call)
    // SAFETY: plain values in; a handle returned is a process's, which nothing else owns.
    unsafe {
        let handle = OpenProcess(rights, 0, pid);
        if handle.is_null() { return Err(io::Error::last_os_error()); }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

/// Whether PROCESS, opened for the number PID, is that number's and runs:
/// waited on for no time when WAIT, else by its exit code, which a process
/// that ended with 259 shares with a living one, so taken for alive.
fn state_of(process: &OwnedHandle, pid: u32, wait: bool) -> Liveness {
    let handle = process.as_raw_handle();
    let mut code = 0_u32;
    // UNSAFE(std asks nothing of a process not its child: these are system calls)
    // SAFETY: PROCESS keeps HANDLE open through the calls; CODE is a live local the call fills.
    let (own, ended) = unsafe {
        let ended = if wait {
            match WaitForSingleObject(handle, 0) {
                WAIT_OBJECT_0 => Some(true),
                WAIT_TIMEOUT => Some(false),
                _ => None,
            }
        } else if GetExitCodeProcess(handle, &raw mut code) != 0 {
            Some(code != STILL_ACTIVE as u32)
        } else {
            None
        };
        (GetProcessId(handle), ended)
    };
    match (own == pid, ended) {
        (true, Some(true)) => Liveness::Dead,
        (true, Some(false)) => Liveness::Alive,
        _ => Liveness::Unknown,
    }
}

/// What a lock file is, read through its handle.
#[derive(Debug, PartialEq, Eq)]
pub enum LockText {
    /// A plain file's bytes, up to the limit asked and one more.
    Text(Vec<u8>),
    /// A link or a junction (a reparse point that stands for another name),
    /// not followed: WSL makes its locks as links Windows cannot read.
    Link,
    /// A directory.
    Directory,
}

/// A lock this process made: the name it was made at (as `make_lock` was
/// given it), its text, when its file was made, and which making it was.
struct Made {
    path: PathBuf,
    text: Vec<u8>,
    created: SystemTime,
    serial: u64,
}

/// The locks this process made and still holds, by their files' volume and
/// number: a file is this process's lock under any spelling of its name. The
/// process's, not a VM's, as a lock's text names the process, which all its
/// VMs share; never in a world or an image, as it lasts as long as the process.
static MADE: Mutex<BTreeMap<(u64, u128), Made>> = Mutex::new(BTreeMap::new());
static MAKINGS: AtomicU64 = AtomicU64::new(1);

fn made() -> MutexGuard<'static, BTreeMap<(u64, u128), Made>> {
    // A panic while it was held leaves a whole map: each change is one call.
    MADE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(id: FileId) -> (u64, u128) {
    (id.volume(), id.number())
}

/// When FILE was made. Windows tells it of every file; an error is a
/// failure to ask, never a file without one.
fn created(file: &File) -> io::Result<SystemTime> {
    file.metadata()?.created()
}

/// An editor's lock file, open: which file it is and when it was made, read
/// when it was opened; and whether it can be removed through this handle.
#[derive(Debug)]
pub struct HeldLock {
    file: File,
    path: PathBuf,
    id: Option<FileId>,
    created: SystemTime,
    /// Why it cannot be removed through this handle (`EACCES`, `EBUSY`), if not.
    kept: Option<i32>,
}

/// The lock file at PATH (as `file_path` gives it, exact), opened to be
/// read, without following a link, letting others do anything meanwhile: a
/// look, which never keeps its owner from removing it, and never removes it.
/// None where nothing is there.
///
/// # Errors
/// Opening's: a network name not reached is an error, not "nothing there".
// HOST(pure): opens one file to read it, others free to do anything meanwhile
pub fn read_lock(path: &Path) -> io::Result<Option<HeldLock>> {
    lock_file(path, open_lock(path, FILE_READ_DATA | FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE), Some(libc::EACCES))
}

/// The lock file at PATH, held to be removed: opened without following a
/// link, letting others only read it, so that no one writes, renames or
/// deletes it while it is judged, and what is removed is the file that was
/// read. Where this user may not delete it, it is held without that right
/// (kept: `EACCES`); where another program has it open to change or delete
/// it, opened to be read alone (kept: `EBUSY`). None where nothing is there.
///
/// # Errors
/// Opening's: a network name not reached is an error, not "nothing there".
// HOST(acquisition): opens a file, others kept from changing it while it is held
pub fn hold_lock(path: &Path) -> io::Result<Option<HeldLock>> {
    gate(|| format!("hold lock {}", super::bytes(path)))?;
    let read = FILE_READ_DATA | FILE_READ_ATTRIBUTES;
    let is = |opened: &io::Result<File>, code: u32| opened.as_ref().err().and_then(io::Error::raw_os_error) == Some(code.cast_signed());
    let (mut opened, mut kept) = (open_lock(path, read | DELETE, FILE_SHARE_READ), None);
    if is(&opened, ERROR_ACCESS_DENIED) { (opened, kept) = (open_lock(path, read, FILE_SHARE_READ), Some(libc::EACCES)); }
    if is(&opened, ERROR_SHARING_VIOLATION) {
        (opened, kept) = (open_lock(path, read, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE), Some(libc::EBUSY));
    }
    lock_file(path, opened, kept)
}

/// PATH opened for RIGHTS, letting others SHARE, never through a link.
fn open_lock(path: &Path, rights: u32, share: u32) -> io::Result<File> {
    std::fs::OpenOptions::new().access_mode(rights).share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(path)
}

/// What OPENED is as a lock at PATH, KEPT why it cannot be removed through
/// it; None where nothing is there. When it was made must be told, or which
/// lock it is could not be: an error then.
fn lock_file(path: &Path, opened: io::Result<File>, kept: Option<i32>) -> io::Result<Option<HeldLock>> {
    match opened {
        Ok(file) => Ok(Some(HeldLock { id: file_id(&file).ok(), created: created(&file)?, file, path: path.to_owned(), kept })),
        Err(error) if matches!(error.raw_os_error(), Some(n) if n == ERROR_FILE_NOT_FOUND.cast_signed() || n == ERROR_PATH_NOT_FOUND.cast_signed()) => Ok(None),
        Err(error) if c_number(&error) == Some(libc::ENOTDIR) => Ok(None),
        Err(error) => Err(error),
    }
}

impl HeldLock {
    /// Which file it is, where its file system numbers files.
    // HOST(pure): reads a number in memory
    #[must_use]
    pub fn id(&self) -> Option<FileId> {
        self.id
    }

    /// Whether this process made it (`make_lock`) and holds it still: the
    /// very file it made, under any name, made when that one was, and TEXT,
    /// what it holds now, what was written. Never where its file system
    /// numbers no files.
    // HOST(pure): reads this process's record of its locks: no host access
    #[must_use]
    pub fn made_here(&self, text: &[u8]) -> bool {
        let Some(id) = self.id else { return false };
        made().get(&key(id)).is_some_and(|made| made.text == text && made.created == self.created)
    }

    /// What it holds: a plain file's bytes, up to LIMIT and one more. A
    /// reparse point that stands for another name (a link, a junction,
    /// WSL's link) is a link; any other (a cloud file's, a compressed or
    /// deduplicated one's) holds its own bytes, read through the handle.
    ///
    /// # Errors
    /// The reading's.
    // HOST(pure): reads one open file
    pub fn text(&self, limit: usize) -> io::Result<LockText> {
        /// A tag of a reparse point that stands for another name (`IsReparseTagNameSurrogate`).
        const NAME_SURROGATE: u32 = 0x2000_0000;
        let (attributes, tag) = sys::attribute_tag(&self.file)?;
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && tag & NAME_SURROGATE != 0 { return Ok(LockText::Link); }
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 { return Ok(LockText::Directory); }
        let mut bytes = Vec::new();
        (&self.file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
        Ok(LockText::Text(bytes))
    }

    /// Remove it: the file this handle is, never one that has its name by
    /// then, and its name at once where the file system can. This process's
    /// record of it, if it made it, goes with it.
    ///
    /// # Errors
    /// `EACCES` (by `c_number`) when this user may not delete it, `EBUSY`
    /// when another program had it open to change it (`hold_lock`); the
    /// deleting's.
    // HOST(escape): a rename or delete others see
    pub fn remove(&self) -> io::Result<()> {
        wrote(&self.path);
        gate(|| format!("delete lock {}", super::bytes(&self.path)))?;
        if let Some(why) = self.kept { return Err(c_error(why)); }
        sys::delete_now(&self.file)?;
        if let Some(id) = self.id { made().remove(&key(id)); }
        Ok(())
    }
}

/// Which makings of this process's the locks it made at PATH (spelt so) and
/// holds still are: to forget them later only if they are still those
/// (`lock_gone`), whatever another VM of this process does meanwhile.
// HOST(pure): reads this process's record of its locks: no host access
#[must_use]
pub fn lock_made_at(path: &Path) -> Vec<u64> {
    made().values().filter(|made| made.path == path).map(|made| made.serial).collect()
}

/// That this process no longer holds the locks of its makings SERIALS
/// (`lock_made_at`): their files are gone, or others are in their place. No
/// file is touched.
// HOST(pure): keeps this process's record of its locks: no host access
pub fn lock_gone(serials: &[u64]) {
    made().retain(|_, made| !serials.contains(&made.serial));
}

/// A lock file made at PATH holding TEXT, whole before it has the name: TEXT
/// written to a new file beside it (`.#-emacsXXXXXX`), with its folder's
/// rules, not private, as it must warn others; then that file, by its handle,
/// given PATH, never over a file there; then kept as this process's
/// (`made_here`): which file, made when, and TEXT.
///
/// # Errors
/// "There already" (`EEXIST` by `c_number`) when PATH names a file; a name
/// Romacs does not make; the making's, the file beside first; and
/// `Unsupported` where the file system numbers no files, as a lock there
/// could never be shown to be this process's to remove; a failure to read
/// its number or when it was made. On a failure seen,
/// the file made is removed by its handle, wherever it is (if that removal
/// fails, or the process dies first, it is left, as GNU's is).
// HOST(acquisition): makes a file name others see
pub fn make_lock(path: &Path, text: &[u8]) -> io::Result<()> {
    wrote(path);
    gate(|| format!("make lock {}", super::bytes(path)))?;
    if let Some(name) = path.file_name() {
        super::file_names::creatable(&super::file_names::wtf8(&name.encode_wide().collect::<Vec<_>>()))
            .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why.to_string()))?;
    }
    let file = beside(path)?;
    // Its number read once it has its name: some file systems change it then.
    let result = (&file).write_all(text).and_then(|()| sys::rename_open(&file, path)).and_then(|()| Ok((file_id(&file)?, created(&file)?)));
    match result {
        Ok((id, created)) => {
            let serial = MAKINGS.fetch_add(1, Ordering::Relaxed);
            made().insert(key(id), Made { path: path.to_owned(), text: text.to_vec(), created, serial });
            Ok(())
        }
        Err(error) => {
            let _ = sys::delete_now(&file);
            Err(error)
        }
    }
}

/// A new file beside PATH, named `.#-emacs` and six random letters, open to
/// be written, renamed and deleted, others only reading it.
fn beside(path: &Path) -> io::Result<File> {
    const LETTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let dir = path.parent().ok_or_else(|| c_error(libc::EINVAL))?;
    for _ in 0..64 {
        let mut random = [0_u8; 6];
        sys::random(&mut random)?;
        let mut name: Vec<u16> = ".#-emacs".encode_utf16().collect();
        name.extend(random.iter().map(|&byte| u16::from(LETTERS[usize::from(byte) % LETTERS.len()])));
        let made = std::fs::OpenOptions::new().write(true).create_new(true).access_mode(FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | DELETE)
            .share_mode(FILE_SHARE_READ).open(dir.join(OsString::from_wide(&name)));
        match made {
            Err(error) if c_number(&error) == Some(libc::EEXIST) => {}
            made => return made,
        }
    }
    // Not "there already", which would say the lock is.
    Err(io::Error::other("no free name for a lock's file beside it"))
}
