//! Filesystem queries, reads (`Input`), directory listings (`ReadDir`) and
//! file write effects: what is recorded, refused and counted of each. How
//! it is asked is its system's side's (`fs_unix.rs`, `fs_windows.rs`).
//! File notifications live in `host::notify`.
use serde_json::{Value as Json, json};
use std::ffi::{CStr, OsString};
use std::fs::{File, FileType, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use super::blocking::blocking;
use super::error::{c_error, c_number};
use super::record::{
    Fact, building, capturing, encoded, errno, file_read, gate, keyed_path, p_read, path_json, probed, record, reseed_reads, stat_json, wrote,
};
use super::{bytes, sys};

#[cfg(unix)]
#[path = "fs_unix.rs"]
mod side;
#[cfg(windows)]
#[path = "fs_windows.rs"]
mod side;

pub use side::OpenOptions;
#[cfg(target_os = "linux")]
pub use side::{directory_flags, filesystem_type};
#[cfg(unix)]
pub use side::{open_child_input, posix_acl, random_source, set_posix_acl};
#[cfg(windows)]
pub use side::{NO_FOLLOW, access_rules, case_sensitive, copy_streams, replace_file_by, set_access_rules, set_umask, streams_fit, umask};
#[cfg(windows)]
pub(super) use side::is;
pub(super) use side::stat_facts;

mod chunks;

// Reads and probes.

/// Read the entire file at PATH as bytes.
///
/// # Errors
/// Propagates open and read errors. A world build refuses credential files with
/// `EPERM`.
// HOST(block): reads by path: a FIFO, socket or device can block
pub fn read_file(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    read_path(path.as_ref())
}

/// `read_file` past its count: for a host function that counts its own.
pub(super) fn read_path(path: &Path) -> io::Result<Vec<u8>> {
    credential_in_build(path)?;
    let result = crate::host_calls::counted("read-file", || blocking("read-file", "block", || side::read(path)));
    if building() {
        file_read(path, &result);
    }
    result
}

/// Read the entire file at PATH as UTF-8.
///
/// # Errors
/// Propagates open and read errors, including invalid UTF-8. A world build
/// refuses credential files with `EPERM`.
// HOST(block): reads by path: a FIFO, socket or device can block
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    credential_in_build(path.as_ref())?;
    let result = crate::host_calls::counted("read-file", || blocking("read-file", "block", || side::read_to_string(path.as_ref())));
    if building() {
        file_read(path.as_ref(), &result);
    }
    result
}

/// The boolean path probes of `std::path::Path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Exists,
    IsFile,
    IsDir,
}

// HOST(pure): a stat, a listing or a path query
pub fn probe(kind: Probe, path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    let observed = crate::host_calls::counted("probe", || match kind {
        Probe::Exists => path.exists(),
        Probe::IsFile => path.is_file(),
        Probe::IsDir => path.is_dir(),
    });
    if building() {
        probed(&format!("{kind:?}"), path, json!(observed));
    }
    observed
}

/// Read metadata for PATH, following symlinks.
///
/// # Errors
/// Propagates `stat` errors, including a missing symlink target.
// HOST(pure): a stat
pub fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    let result = crate::host_calls::counted("stat", || std::fs::metadata(&path));
    if building() {
        probed("stat", path.as_ref(), stat_json(&result));
    }
    result
}

/// Whether DIR names the directory this process runs in (`.`), by device
/// and inode, as GNU's `emacs_wd` asks it of PWD. The working directory is a
/// per-process fact, pinned in a world build ([`super::current_dir`]), and so is
/// this answer: every process asks it again (`startup_directory`), and
/// nothing of either stat is recorded, as a copy or restore of the store
/// gives the builder's pinned directory another device and inode.
// HOST(pure): stats DIR and the working directory
#[cfg(unix)]
#[must_use]
pub fn names_working_directory(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let stat = |path: &Path| {
        crate::host_calls::counted("stat", || std::fs::metadata(path))
    };
    matches!((stat(dir), stat(Path::new("."))), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
}

/// As above, by the two directories' numbers; no when that cannot be told.
// HOST(pure): stats DIR and the working directory
#[cfg(windows)]
#[must_use]
pub fn names_working_directory(dir: &Path) -> bool {
    crate::host_calls::counted("stat", || super::identity::same_directory(dir, Path::new(".")).unwrap_or(false))
}

/// Read metadata for the entry at PATH, including a symlink itself.
///
/// # Errors
/// Propagates `lstat` errors if the directory entry cannot be reached.
// HOST(pure): a stat
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    let result = crate::host_calls::counted("lstat", || std::fs::symlink_metadata(&path));
    if building() {
        probed("lstat", path.as_ref(), stat_json(&result));
    }
    result
}

/// fstat on an output file this module opened.
///
/// # Errors
/// Propagates `fstat` errors on FILE.
// HOST(pure): an fstat
pub fn file_metadata(file: &File) -> io::Result<Metadata> {
    crate::host_calls::counted("fstat", || file.metadata())
}

/// A file opened for reading. Its reads and queries go through this module,
/// so a recorder sees the bytes a caller consumes and each error; the
/// descriptor never leaves it. In build mode it keeps its path, and opening
/// a regular file reads its whole content from the descriptor once: that is
/// what the trace records and what every later read is served from.
pub struct Input(File, Option<PathBuf>, Option<Captured>);

/// A regular file's content as opening read it, or the errno that read
/// failed with, and the read position.
struct Captured {
    content: Result<Vec<u8>, i32>,
    at: usize,
}

impl Captured {
    /// At most LIMIT bytes from AT, moving AT past them.
    fn take(&mut self, limit: usize) -> io::Result<&[u8]> {
        let content = self.content.as_deref().map_err(|&errno| c_error(errno))?;
        let from = self.at.min(content.len());
        self.at = from + limit.min(content.len() - from);
        Ok(&content[from..self.at])
    }
}

/// open(2) of PATH for reading, with FLAGS: on Unix its own (`O_NONBLOCK`,
/// `O_NOFOLLOW` …), on Windows none or `NO_FOLLOW`.
///
/// # Errors
/// A world build refuses credential files with `EPERM`. Open errors are
/// returned here. A failed read during capture is saved for the later read
/// calls.
// HOST(block): opens by path, nonblocking only when FLAGS asks: a FIFO's open can block; a regular
// file is pure
pub fn open_input(path: impl AsRef<Path>, flags: i32) -> io::Result<Input> {
    credential_in_build(path.as_ref())?;
    let result = crate::host_calls::counted("open", || blocking("open", "block", || side::open_input(path.as_ref(), flags)));
    if !building() {
        return result.map(|file| Input(file, None, None));
    }
    let path = path.as_ref();
    match result {
        // Only a regular file's content is a fact; a FIFO's read would block.
        Ok(file) if file.metadata().is_ok_and(|m| !m.is_file()) => {
            probed("open", path, json!("special"));
            Ok(Input(file, Some(path.to_owned()), None))
        }
        Ok(file) => {
            let mut content = Vec::new();
            let read = io::Read::read_to_end(&mut &file, &mut content).map(|_| content);
            file_read(path, &read);
            let content = read.map_err(|e| c_number(&e).unwrap_or(libc::EIO));
            Ok(Input(file, Some(path.to_owned()), Some(Captured { content, at: 0 })))
        }
        Err(e) => {
            if reseed_reads("user-file") {
                return Err(e);
            }
            if keyed_path(path, "read") {
                record("file-read", json!({"path": path_json(path), "result": errno(&e)}));
            }
            Err(e)
        }
    }
}

/// Whether PATH names a credential store, read only for its secrets: an
/// authinfo or netrc file (auth-source's defaults and their variants, a
/// `.gpg` one too), a file in a password-store tree, or in a `GnuPG` home.
fn credential_path(path: &Path) -> bool {
    let name = path.file_name().map(super::os_bytes).unwrap_or_default();
    let bare = name.strip_prefix(b".").or_else(|| name.strip_prefix(b"_")).unwrap_or(&name);
    let file = [&b"authinfo"[..], b"netrc"].iter()
        .any(|stem| bare.strip_prefix(*stem).is_some_and(|rest| rest.is_empty() || rest[0] == b'.'));
    let tree = path.components().any(|c| matches!(&super::os_bytes(c.as_os_str())[..], b".password-store" | b"password-store" | b".gnupg"));
    // The GnuPG home a credential read is under: no Lisp value depends on it.
    let gnupg = std::env::var_os("GNUPGHOME").is_some_and(|home| !home.is_empty() && path.starts_with(home));
    file || tree || gnupg
}

/// A build reads no credential file: it fails with EPERM, as an effect
/// does, so no secret reaches a builder's heap, log or manifest. Ok outside
/// a build or for any other file.
fn credential_in_build(path: &Path) -> io::Result<()> {
    if !capturing() || !credential_path(path) {
        return Ok(());
    }
    record("secret-read", json!({"path": path_json(path)}));
    Err(c_error(libc::EPERM))
}

impl Input {
    /// fstat.
    ///
    /// # Errors
    /// Propagates `fstat` errors on the open input.
    // HOST(pure): an fstat
    pub fn stat(&self) -> io::Result<Metadata> {
        let result = crate::host_calls::counted("fstat", || self.0.metadata());
        if let Some(path) = &self.1 {
            probed("fstat", path, stat_json(&result));
        }
        result
    }

    /// At most LIMIT bytes from OFFSET: a seek, then reads until LIMIT or the
    /// end.
    ///
    /// # Errors
    /// Returns the seek or read error, discarding any partial data.
    // HOST(block): reads what open_input opened: blocks on a FIFO, socket or device, pure on a regular file
    pub fn read_range(&mut self, offset: u64, limit: u64) -> io::Result<Vec<u8>> {
        let read = blocking("read-range", "block", || self.live_read_range(offset, limit));
        crate::host_calls::count("read-range");
        read
    }

    fn live_read_range(&mut self, offset: u64, limit: u64) -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        if let Some(captured) = &mut self.2 {
            captured.at = usize::try_from(offset).unwrap_or(usize::MAX);
            return captured.take(usize::try_from(limit).unwrap_or(usize::MAX)).map(<[u8]>::to_vec);
        }
        self.0.seek(SeekFrom::Start(offset))?;
        // Sized for the file: growing by doubling copies it and faults its
        // pages in again.
        let size = self.0.metadata().map_or(0, |m| m.len()).saturating_sub(offset).min(limit);
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        (&mut self.0).take(limit).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// At most LIMIT bytes from OFFSET, read directly into CHUNK_BYTES-sized
    /// buffers so the buffer store can take them without copying.
    ///
    /// # Errors
    /// Returns the seek or read error, discarding all chunks read so far.
    // HOST(block): reads what open_input opened: blocks on a FIFO, socket or device, pure on a regular file
    pub fn read_range_chunks(&mut self, offset: u64, limit: u64, chunk_bytes: usize) -> io::Result<Vec<Vec<u8>>> {
        let read = blocking("read-range", "block", || self.live_read_range_chunks(offset, limit, chunk_bytes));
        crate::host_calls::count("read-range");
        read
    }

    fn live_read_range_chunks(&mut self, offset: u64, limit: u64, chunk_bytes: usize) -> io::Result<Vec<Vec<u8>>> {
        use std::io::{Seek, SeekFrom};
        let step = chunk_bytes.max(1);
        if let Some(captured) = &mut self.2 {
            captured.at = usize::try_from(offset).unwrap_or(usize::MAX);
            return Ok(captured.take(usize::try_from(limit).unwrap_or(usize::MAX))?.chunks(step).map(<[u8]>::to_vec).collect());
        }
        self.0.seek(SeekFrom::Start(offset))?;
        let size_left = self.0.metadata().map_or(0, |m| m.len()).saturating_sub(offset);
        chunks::read(&mut self.0, size_left, limit, step)
    }

    /// One read into BUFFER: the count, 0 at the end.
    ///
    /// # Errors
    /// Returns the underlying read error or the error saved at capture.
    // HOST(block): reads what open_input opened: blocks on a FIFO, socket or device, pure on a regular file
    pub fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = blocking("read", "block", || self.live_read(buffer));
        crate::host_calls::count("read");
        read
    }

    fn live_read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(captured) = &mut self.2 else { return io::Read::read(&mut self.0, buffer) };
        let bytes = captured.take(buffer.len())?;
        buffer[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }

    /// Fill BUFFER from the current input position.
    ///
    /// # Errors
    /// Returns `UnexpectedEof` for a short input or propagates the read error.
    // HOST(block): reads what open_input opened: blocks on a FIFO, socket or device, pure on a regular file
    pub fn read_exact(&mut self, buffer: &mut [u8]) -> io::Result<()> {
        let read = blocking("read-exact", "block", || self.live_read_exact(buffer));
        crate::host_calls::count("read-exact");
        read
    }

    fn live_read_exact(&mut self, buffer: &mut [u8]) -> io::Result<()> {
        let Some(captured) = &mut self.2 else { return io::Read::read_exact(&mut self.0, buffer) };
        let bytes = captured.take(buffer.len())?;
        if bytes.len() < buffer.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buffer.copy_from_slice(bytes);
        Ok(())
    }

    /// Whether this file is FILE: the same volume and file number. Unix asks
    /// device and inode of `stat`.
    ///
    /// # Errors
    /// Returns any error querying the identity of either file.
    // HOST(pure): an fstat of each
    #[cfg(windows)]
    pub fn same_as(&self, file: &File) -> io::Result<bool> {
        side::same_open(&self.0, file)
    }

    /// This file's mode bits, as `file-modes` gives them, worked out from its
    /// rules (`identity::mode_of`), PATH its name. Unix reads `stat`'s.
    ///
    /// # Errors
    /// Returns any error querying the file's access rules.
    // HOST(pure): an fstat
    #[cfg(windows)]
    pub fn mode(&self, path: &Path) -> io::Result<u32> {
        side::open_mode(&self.0, path)
    }

    /// Whether the file carries an extended (POSIX or `NFSv4`) ACL; on
    /// Windows, access rules of its own.
    // HOST(pure): a stat, a listing or a path query
    #[must_use]
    pub fn has_acl(&self) -> bool {
        crate::host_calls::counted("has-acl", || side::has_acl(&self.0))
    }

    /// close(2), with its error.
    ///
    /// # Errors
    /// Returns any error from `close`. The descriptor is consumed even on
    /// error.
    // HOST(escape): closes a descriptor, with no inverse (the closing rule); a regular file's read
    // end refines to pure
    pub fn close(self) -> io::Result<()> {
        sys::close_owned(self.0.into())
    }
}

/// Read the target stored in a symlink without resolving it.
///
/// # Errors
/// Returns the `readlink` error, including `EINVAL` for a non-symlink.
// HOST(pure): a stat, a listing or a path query
pub fn read_link(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let result = crate::host_calls::counted("readlink", || std::fs::read_link(&path));
    if building() {
        let observed = match &result { Ok(target) => path_json(target), Err(e) => errno(e) };
        probed("readlink", path.as_ref(), observed);
    }
    result
}

/// The entries of PATH, as the host yields them. In build mode the listing
/// records the names in enumeration order and how it ended (§6.3 `DirList`).
///
/// # Errors
/// Returns the directory open error. Later enumeration errors appear as items
/// of the iterator.
// HOST(pure): a stat, a listing or a path query
pub fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    let result = crate::host_calls::counted("opendir", || std::fs::read_dir(&path));
    if !building() {
        return result.map(|entries| ReadDir(entries, None));
    }
    let path = path.as_ref();
    match result {
        Ok(entries) if keyed_path(path, "listing") => Ok(ReadDir(entries, Some(Listing { path: path_json(path), names: Vec::new(), end: None }))),
        Ok(entries) => Ok(ReadDir(entries, None)),
        Err(e) => {
            if keyed_path(path, "listing") {
                record("dir-list", json!({"path": path_json(path), "open": errno(&e)}));
            }
            Err(e)
        }
    }
}

/// A directory listing whose entries answer their queries here.
pub struct ReadDir(std::fs::ReadDir, Option<Listing>);

/// A listing as far as it was read: `end` is None while it may continue.
struct Listing {
    path: Json,
    names: Vec<Json>,
    end: Option<Json>,
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;
    // HOST(pure): a stat, a listing or a path query
    fn next(&mut self) -> Option<Self::Item> {
        let next = crate::host_calls::counted("readdir", || self.0.next());
        if let Some(listing) = self.1.as_mut().filter(|l| l.end.is_none()) {
            match &next {
                Some(Ok(entry)) => listing.names.push(encoded(entry.file_name().as_encoded_bytes())),
                Some(Err(e)) => listing.end = Some(errno(e)),
                None => listing.end = Some(json!("end")),
            }
        }
        next.map(|entry| entry.map(|entry| DirEntry(entry, self.1.is_some())))
    }
}

impl Drop for ReadDir {
    // HOST(escape): ends a directory stream, which std's own drop closes: no inverse (the closing rule)
    fn drop(&mut self) {
        if let Some(listing) = self.1.take() {
            let terminal = listing.end.unwrap_or_else(|| json!("stopped"));
            record("dir-list", json!({"path": listing.path, "open": "ok", "names": listing.names, "terminal": terminal}));
        }
    }
}

/// An entry of a listing; it records its type query when its listing does.
pub struct DirEntry(std::fs::DirEntry, bool);

impl DirEntry {
    // HOST(pure): a stat, a listing or a path query
    #[must_use]
    pub fn file_name(&self) -> OsString {
        self.0.file_name()
    }

    // HOST(pure): a stat, a listing or a path query
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.0.path()
    }

    /// The type the listing gave, else an lstat's.
    ///
    /// # Errors
    /// Returns the metadata error if the directory entry lacks type information
    /// and the lookup fails.
    // HOST(pure): a stat, a listing or a path query
    pub fn file_type(&self) -> io::Result<FileType> {
        let result = crate::host_calls::counted("entry-type", || self.0.file_type());
        if self.1 {
            probed("entry-type", &self.0.path(), entry_type_json(&result));
        }
        result
    }
}

/// The type of the entry PATH names, not following a symlink: an lstat
/// whose record is only the type, so the entry's times and size are not
/// keyed facts.
///
/// # Errors
/// Returns the `lstat` error if the entry cannot be reached.
// HOST(pure): a stat, a listing or a path query
pub fn entry_type(path: &Path) -> io::Result<FileType> {
    let result = crate::host_calls::counted("entry-type", || std::fs::symlink_metadata(path).map(|m| m.file_type()));
    if building() {
        probed("entry-type", path, entry_type_json(&result));
    }
    result
}

fn entry_type_json(result: &io::Result<FileType>) -> Json {
    match result {
        Ok(t) => json!(if t.is_dir() { "dir" } else if t.is_file() { "file" } else if t.is_symlink() { "symlink" } else { "other" }),
        Err(e) => errno(e),
    }
}

/// Resolve PATH to an absolute path, following symlinks.
///
/// # Errors
/// Returns the resolution error, including missing components and symlink
/// loops.
// HOST(pure): a stat, a listing or a path query
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let result = crate::host_calls::counted("canonicalize", || std::fs::canonicalize(&path));
    if building() {
        let observed = match &result { Ok(p) => path_json(p), Err(e) => errno(e) };
        if keyed_path(path.as_ref(), "canonicalize") {
            record("canon", json!({"path": path_json(path.as_ref()), "result": observed}));
        }
    }
    result
}

/// PATH made absolute against the working directory, lexically. A relative
/// PATH reads the working directory, a P fact.
///
/// # Errors
/// Rejects an empty path and propagates errors obtaining the working directory
/// for a relative path.
// HOST(pure): a stat, a listing or a path query
pub fn absolute(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    if building() && path.as_ref().is_relative() {
        p_read(Fact::CurrentDir, &format!("working directory, for {}", bytes(path.as_ref())));
    }
    crate::host_calls::counted("absolute", || std::path::absolute(&path))
}

/// Whose ids an access check uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ids {
    Effective,
    Real,
}

/// faccessat: whether IDS may access PATH in MODE.
///
/// # Errors
/// Returns the `faccessat` error for denied access, invalid flags or an
/// inaccessible path.
// HOST(pure): a stat, a listing or a path query
pub fn access(path: &CStr, mode: i32, ids: Ids) -> io::Result<()> {
    let named = side::named(path)?;
    let result = crate::host_calls::counted("access", || side::access(path, mode, ids));
    if building() {
        let observed = match &result { Ok(()) => json!("ok"), Err(e) => errno(e) };
        probed(&format!("access {mode} {ids:?}"), &named, observed);
    }
    result
}

/// A filesystem's size and free space (statvfs(3)), in fragments of
/// `fragment` bytes. `available` is the kernel's word as is: GNU reads it
/// signed, so a filesystem reporting a negative count reports one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsUsage {
    pub block: u64,
    pub fragment: u64,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
}

/// Read space usage for the filesystem containing PATH.
///
/// # Errors
/// Returns the `statvfs` error if the filesystem cannot be queried.
// HOST(pure): a stat, a listing or a path query
pub fn statvfs(path: &CStr) -> io::Result<FsUsage> {
    let named = side::named(path)?;
    let result = crate::host_calls::counted("statvfs", || side::statvfs(path));
    if building() {
        let observed = match &result {
            Ok(u) => json!([u.block, u.blocks, u.free, u.available]),
            Err(e) => errno(e),
        };
        probed("statvfs", &named, observed);
    }
    result
}

/// Whether the filesystem holding DIRECTORY tells names apart by case
/// (macOS's pathconf `_PC_CASE_SENSITIVE`, as GNU asks there).
///
/// # Errors
/// Returns `EINVAL` for an embedded NUL or propagates the `pathconf` error.
// HOST(pure): a stat, a listing or a path query
#[cfg(target_os = "macos")]
pub fn case_sensitive(directory: &Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let result = crate::host_calls::counted("case-sensitive", || {
        let name = std::ffi::CString::new(directory.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        sys::case_sensitive(&name)
    });
    if building() {
        probed("case-sensitive", directory, result.as_ref().map_or_else(errno, |f| json!(f)));
    }
    result
}

/// sync(2): every pending disk update, the whole system's.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error from syncing
/// disks.
// HOST(escape): forces disk writes (sync, fsync): a host write with no inverse
pub fn sync_all() -> io::Result<()> {
    gate(|| "sync".into())?;
    side::sync_all()
}

// File write effects.

/// PATH opened with OPTIONS for writing only: reads go through `Input`.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error opening PATH
/// for writing.
// HOST(acquisition): opens PATH for writing, which may create it
pub fn open_output(path: impl AsRef<Path>, options: &OpenOptions) -> io::Result<File> {
    wrote(path.as_ref());
    gate(|| format!("write {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("open-output", || options.clone().read(false).write(true).open(&path))
}

/// GNU copy-file's fast paths: share SOURCE's extents with DEST, else
/// `copy_file_range` until it stops. False leaves the rest to read+write.
// HOST(escape): changes an output file's content
#[must_use]
pub fn clone_file(dest: &File, source: &Input) -> bool {
    side::clone_file(dest, &source.0)
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error creating or
/// writing the file.
// HOST(acquisition): writes a whole file, creating it when absent (`write-region` to a new file)
pub fn write(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
    wrote(path.as_ref());
    gate(|| format!("write {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("write", || side::write(path.as_ref(), data.as_ref()))
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error checking the
/// destination or renaming.
// HOST(escape): a rename or delete others see
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    wrote(from.as_ref());
    wrote(to.as_ref());
    gate(|| format!("rename {} {}", bytes(from.as_ref()), bytes(to.as_ref())))?;
    side::creatable(to.as_ref())?;
    crate::host_calls::counted("rename", || std::fs::rename(&from, &to))
}

/// fsync the directory DIR, so a rename into it survives a host crash.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error opening or
/// syncing DIR.
// HOST(escape): forces disk writes (sync, fsync): a host write with no inverse
pub fn sync_dir(dir: impl AsRef<Path>) -> io::Result<()> {
    gate(|| format!("sync directory {}", bytes(dir.as_ref())))?;
    side::sync_dir(dir.as_ref())
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error removing the
/// file.
// HOST(escape): a rename or delete others see
pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    wrote(path.as_ref());
    gate(|| format!("delete {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("remove-file", || side::remove_file(path.as_ref()))
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error removing the
/// directory.
// HOST(escape): a rename or delete others see
pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
    wrote(path.as_ref());
    gate(|| format!("delete directory {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("remove-dir", || side::remove_dir(path.as_ref()))
}

/// mkdir with MODE before the umask.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error creating the
/// directory or applying MODE.
// HOST(acquisition): makes a file or directory name
pub fn create_dir(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    wrote(path.as_ref());
    gate(|| format!("make directory {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("mkdir", || side::create_dir(path.as_ref(), mode))
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error creating any
/// missing directory component.
// HOST(acquisition): makes a file or directory name
pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    wrote(path.as_ref());
    gate(|| format!("make directory {}", bytes(path.as_ref())))?;
    crate::host_calls::counted("mkdir-all", || side::create_dir_all(path.as_ref()))
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error checking the
/// destination or creating the hard link.
// HOST(acquisition): makes a file or directory name
pub fn hard_link(original: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    wrote(link.as_ref());
    gate(|| format!("link {}", bytes(link.as_ref())))?;
    side::creatable(link.as_ref())?;
    crate::host_calls::counted("link", || std::fs::hard_link(&original, &link))
}

/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error checking the
/// destination or creating the symlink.
// HOST(acquisition): makes a file or directory name
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    wrote(link.as_ref());
    gate(|| format!("symlink {}", bytes(link.as_ref())))?;
    side::creatable(link.as_ref())?;
    crate::host_calls::counted("symlink", || side::symlink(target.as_ref(), link.as_ref()))
}

/// ftruncate FILE to empty: `copy-file`'s replacement of an existing
/// output, through the descriptor its caller checked (not the path).
///
/// # Errors
/// Returns any error truncating FILE.
// HOST(escape): changes an output file's content
pub fn truncate(file: &File) -> io::Result<()> {
    crate::host_calls::counted("ftruncate", || file.set_len(0))
}

/// # Errors
/// Returns any error from `fchown`.
// HOST(escape): changes a file's metadata others see
pub fn fchown(file: &File, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
    crate::host_calls::counted("fchown", || side::fchown(file, uid, gid))
}

/// fchmodat: PATH's mode bits, a symlink's own under NOFOLLOW. On Windows a
/// mode only ever takes rights away (`fs_windows.rs`).
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error decoding PATH
/// or changing its mode.
// HOST(escape): changes a file's metadata others see
pub fn chmod(path: &CStr, mode: u32, nofollow: bool) -> io::Result<()> {
    wrote(&side::named(path)?);
    gate(|| format!("chmod {}", String::from_utf8_lossy(path.to_bytes())))?;
    crate::host_calls::counted("chmod", || side::chmod(path, mode, nofollow))
}

/// Whether the file PATH names, links followed, is this user's alone,
/// asked of the one open file: owned by the effective user and open to
/// nobody else (on Unix by its mode and access list; on Windows by its
/// rules, SYSTEM and Administrators aside). Who owns it is not enough.
///
/// # Errors
/// The open's and the queries': it cannot be told, which is never false.
// HOST(pure): a stat of one open file
pub fn private_file(path: &Path) -> io::Result<bool> {
    crate::host_calls::counted("private", || side::private_file(path))
}

/// renameat2 with `RENAME_NOREPLACE`: EEXIST rather than replace TO.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error decoding or
/// checking TO, or renaming (including `EEXIST` if TO exists).
// HOST(escape): a rename or delete others see
pub fn rename_noreplace(from: &CStr, to: &CStr) -> io::Result<()> {
    wrote(&side::named(to)?);
    gate(|| format!("rename {}", String::from_utf8_lossy(to.to_bytes())))?;
    side::creatable(&side::named(to)?)?;
    crate::host_calls::counted("rename", || side::rename_noreplace(from, to))
}

/// utimensat: both of PATH's times set to TIME (seconds, nanoseconds), or
/// now; a symlink's own under NOFOLLOW.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error decoding PATH
/// or setting its times.
// HOST(escape): changes a file's metadata others see
pub fn set_times(path: &CStr, time: Option<(i64, i64)>, nofollow: bool) -> io::Result<()> {
    wrote(&side::named(path)?);
    gate(|| format!("set times {}", String::from_utf8_lossy(path.to_bytes())))?;
    crate::host_calls::counted("set-times", || side::set_times(path, time, nofollow))
}

/// mkostemp: a new close-on-exec file named TEMPLATE with its trailing
/// XXXXXX replaced, and that name.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates any error creating the
/// temporary file.
// HOST(acquisition): makes a file or directory name
pub fn temp_file(template: &Path) -> io::Result<(PathBuf, File)> {
    gate(|| format!("temporary file {}", bytes(template)))?;
    side::temp_file(template)
}

/// The mode bits of what PATH names, a link followed under FOLLOW: Unix's
/// own; on Windows worked out from its rules (`identity::mode_of`).
///
/// # Errors
/// The stat's; on Windows also where the rules cannot be read.
// HOST(pure): a stat of one open file
pub fn file_mode(path: &Path, follow: bool) -> io::Result<u32> {
    side::file_mode(path, follow)
}

// Replacing a file whole (Windows's `ReplaceFileW`).

/// What stands at one of a replacement's names after it, by the identities
/// read before; `Other` is another file, or one that cannot be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Missing,
    Old,
    New,
    Other,
}

/// What is done once a replacement was tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// The new file has the name, the old one the backup's: done.
    Replaced,
    /// Nothing moved: the old file has its name, the new one its own.
    Unchanged,
    /// The name is empty, the old file at the backup's: back, replacing nothing.
    PutBack,
    /// Anything else: nothing touched, and where each is said.
    Stuck,
}

/// What to do after a replacement, from what was FOUND at the file's name,
/// the backup's and the new file's, in that order. Only the one undoing that
/// is sure is made (`Recovery::PutBack`); no file is deleted to tidy up.
// HOST(pure): decides in memory, from what was seen
#[must_use]
pub fn recovery(found: [Found; 3]) -> Recovery {
    use Found::{Missing, New, Old};
    match found {
        [New, Old, Missing] => Recovery::Replaced,
        [Old, _, New] => Recovery::Unchanged,
        [Missing, Old, New | Missing] => Recovery::PutBack,
        _ => Recovery::Stuck,
    }
}

/// What a replacement that failed left at FILE's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// The old file, as before; nothing changed for good.
    Unchanged,
    /// The new text, with something after it gone wrong.
    Replaced,
    /// Neither, or not known: the old file may be at the backup's name.
    Elsewhere,
}

/// A replacement that failed: what it LEFT, and why.
#[derive(Debug)]
pub struct Failed {
    pub left: Left,
    pub error: io::Error,
}

/// Replace FILE by the file named NEW, this user's and beside it, so that
/// FILE keeps its owner, access rules, marks and named streams
/// (`ReplaceFileW`); the old file goes to BACKUP, or to a name of its own
/// that is then removed by its identity. A FILE that is read-only, or that
/// this user may not write, is replaced only with `read_only_ok`; one that
/// is another's, never. Where there is no FILE, NEW takes its name, and its
/// directory's rules unless the umask shuts others out. A failure is undone
/// only where that is sure (`recovery`); what it left at FILE's name is told
/// (`Left`), and its error says where each file is. Some: a name that holds
/// the old file and could not be removed. On Unix: unsupported, as a rename
/// does this there.
///
/// # Errors
/// Each step's, and each refusal above.
// HOST(escape): a rename or delete others see
pub fn replace_file(new: &Path, file: &Path, backup: Option<&Path>, read_only_ok: bool) -> Result<Option<PathBuf>, Failed> {
    wrote(file);
    gate(|| format!("replace {}", bytes(file))).map_err(|error| Failed { left: Left::Unchanged, error })?;
    crate::host_calls::counted("replace", || side::replace_file(new, file, backup, read_only_ok))
}

/// close(2) of FILE, with its error, which dropping it discards.
///
/// # Errors
/// What close(2) reports.
// HOST(escape): closes a descriptor, with no inverse (the closing rule)
pub fn close_file(file: File) -> io::Result<()> {
    sys::close_owned(file.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use super::super::record::{Pinned, begin_recipe, enter_build, leave_build};

    /// After a replacement only the old file at the backup's name, with its
    /// own name empty, is moved; everything else is left as it stands.
    #[test]
    fn a_failed_replacement_is_undone_only_where_that_is_sure() {
        use Found::{Missing, New, Old, Other};
        assert_eq!(recovery([New, Old, Missing]), Recovery::Replaced);
        // 1175, 1176 with a backup name, a file in use: nothing moved.
        assert_eq!(recovery([Old, Missing, New]), Recovery::Unchanged);
        assert_eq!(recovery([Old, Other, New]), Recovery::Unchanged);
        // 1177: the old file under the backup's name, the new one where it was.
        assert_eq!(recovery([Missing, Old, New]), Recovery::PutBack);
        assert_eq!(recovery([Missing, Old, Missing]), Recovery::PutBack);
        // Another file at the name, or the old one gone: touch nothing.
        for found in [[Other, Old, New], [Missing, Missing, New], [Missing, Other, New], [New, Missing, Missing], [New, Other, Missing],
                      [Old, Old, Missing], [Missing, Missing, Missing], [Other, Other, Other]] {
            assert_eq!(recovery(found), Recovery::Stuck, "{found:?}");
        }
    }

    /// Whether PWD names the working directory is asked of the host, and
    /// a build records nothing of it: the builder's pinned directory is
    /// another file in every copy of its store.
    #[test]
    fn whether_pwd_names_the_working_directory_is_no_input() {
        let here = std::env::current_dir().unwrap();
        enter_build(Pinned { clock: SystemTime::UNIX_EPOCH, pid: 0, seed: [0; 4] });
        begin_recipe();
        let same = names_working_directory(&here);
        let other = names_working_directory(Path::new("/"));
        let trace = leave_build().expect("a build trace");
        assert!(same && (other == (here == Path::new("/"))));
        let probes: Vec<_> = trace["records"].as_array().unwrap().iter().filter(|r| r["kind"] == "probe").collect();
        assert!(probes.is_empty(), "{probes:?}");
    }
}
