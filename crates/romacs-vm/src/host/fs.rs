//! Filesystem queries, reads (`Input`), directory listings (`ReadDir`),
//! and Linux inotify watches. File writes live in `output`.
use serde_json::{Value as Json, json};
use std::ffi::{CStr, OsStr, OsString};
use std::fs::{File, FileType, Metadata, OpenOptions};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::blocking::blocking;
use super::record::{
    Fact, building, capturing, encoded, errno, file_read, gate, keyed_path, p_read, path_json, probed, record, reseed_reads, stat_json,
};
use super::{bytes, os, sys};

mod chunks;
pub(super) mod output;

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
    let result = crate::host_calls::counted("read-file", || blocking("read-file", "block", || std::fs::read(path)));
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
    let result = crate::host_calls::counted("read-file", || blocking("read-file", "block", || std::fs::read_to_string(&path)));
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
#[must_use]
pub fn names_working_directory(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let stat = |path: &Path| {
        crate::host_calls::counted("stat", || std::fs::metadata(path))
    };
    matches!((stat(dir), stat(Path::new("."))), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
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
        let content = self.content.as_deref().map_err(|&errno| io::Error::from_raw_os_error(errno))?;
        let from = self.at.min(content.len());
        self.at = from + limit.min(content.len() - from);
        Ok(&content[from..self.at])
    }
}

/// open(2) of PATH for reading, with FLAGS (`O_NONBLOCK`, `O_NOFOLLOW` …).
///
/// # Errors
/// A world build refuses credential files with `EPERM`. Open errors are
/// returned here. A failed read during capture is saved for the later read
/// calls.
// HOST(block): opens by path, nonblocking only when FLAGS asks: a FIFO's open can block; a regular
// file is pure
pub fn open_input(path: impl AsRef<Path>, flags: i32) -> io::Result<Input> {
    use std::os::unix::fs::OpenOptionsExt;
    credential_in_build(path.as_ref())?;
    let result = crate::host_calls::counted("open", || blocking("open", "block", || OpenOptions::new().read(true).custom_flags(flags).open(&path)));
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
            let content = read.map_err(|e| e.raw_os_error().unwrap_or(libc::EIO));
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
    let name = path.file_name().map_or(&b""[..], OsStr::as_bytes);
    let bare = name.strip_prefix(b".").or_else(|| name.strip_prefix(b"_")).unwrap_or(name);
    let file = [&b"authinfo"[..], b"netrc"].iter()
        .any(|stem| bare.strip_prefix(*stem).is_some_and(|rest| rest.is_empty() || rest[0] == b'.'));
    let tree = path.components().any(|c| matches!(c.as_os_str().as_bytes(), b".password-store" | b"password-store" | b".gnupg"));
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
    Err(io::Error::from_raw_os_error(libc::EPERM))
}

/// The kernel's random source, `/dev/urandom`.
///
/// # Errors
/// Returns the error from opening `/dev/urandom`.
// HOST(pure): opens /dev/urandom, which never blocks
pub fn random_source() -> io::Result<Input> {
    if building() {
        p_read(Fact::Seed, "random source".into());
    }
    File::open("/dev/urandom").map(|file| Input(file, None, None))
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

    /// Whether the file carries an extended (POSIX or `NFSv4`) ACL.
    // HOST(pure): a stat, a listing or a path query
    #[must_use]
    pub fn has_acl(&self) -> bool {
        crate::host_calls::counted("has-acl", || [c"system.posix_acl_access", c"system.nfs4_acl"].iter().any(|attribute| {
            rustix::fs::fgetxattr_query(&self.0, *attribute).is_ok()
        }))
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

/// A file a child process reads as its standard input: this process reads
/// none of it.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates the open error.
// HOST(acquisition): opens a file a child reads as its standard input: a descriptor made
pub fn open_child_input(path: impl AsRef<Path>) -> io::Result<OwnedFd> {
    gate(|| format!("child input {}", bytes(path.as_ref())))?;
    File::open(path).map(OwnedFd::from)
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
                Some(Ok(entry)) => listing.names.push(encoded(entry.file_name().as_bytes())),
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
        p_read(Fact::CurrentDir, format!("working directory, for {}", bytes(path.as_ref())));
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
    let flags = match ids { Ids::Effective => rustix::fs::AtFlags::EACCESS, Ids::Real => rustix::fs::AtFlags::empty() };
    let access = || rustix::fs::accessat(rustix::fs::CWD, path, rustix::fs::Access::from_bits_retain(mode.cast_unsigned()), flags).map_err(os);
    let result = crate::host_calls::counted("access", access);
    if building() {
        let observed = match &result { Ok(()) => json!("ok"), Err(e) => errno(e) };
        probed(&format!("access {mode} {ids:?}"), Path::new(OsStr::from_bytes(path.to_bytes())), observed);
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
    let result = crate::host_calls::counted("statvfs", || {
        rustix::fs::statvfs(path).map_err(os)
            .map(|u| FsUsage { block: u.f_bsize, fragment: u.f_frsize, blocks: u.f_blocks, free: u.f_bfree, available: u.f_bavail })
    });
    if building() {
        let observed = match &result {
            Ok(u) => json!([u.block, u.blocks, u.free, u.available]),
            Err(e) => errno(e),
        };
        probed("statvfs", Path::new(OsStr::from_bytes(path.to_bytes())), observed);
    }
    result
}

/// The type of the filesystem holding PATH: statfs's `f_type`, a magic
/// number of linux/magic.h. A keyed probe.
///
/// # Errors
/// Returns `EINVAL` for an embedded NUL or propagates the `statfs` error.
// HOST(pure): a stat, a listing or a path query
pub fn filesystem_type(path: &Path) -> io::Result<u32> {
    let result = crate::host_calls::counted("fs-type", || {
        let name = path_c_string(path)?;
        let stat = rustix::fs::statfs(&*name).map_err(os)?;
        Ok(super::low_word(stat.f_type.cast_unsigned()))
    });
    if building() {
        probed("fs-type", path, result.as_ref().map_or_else(errno, |t| json!(t)));
    }
    result
}

/// The inode flags of DIRECTORY, opened without following a symlink
/// (`FS_IOC_GETFLAGS`, linux/fs.h). A keyed probe.
///
/// # Errors
/// Rejects embedded NULs and returns errors opening the directory or querying
/// its inode flags.
// HOST(pure): a stat, a listing or a path query
pub fn directory_flags(directory: &Path) -> io::Result<u32> {
    let result = crate::host_calls::counted("dir-flags", || read_directory_flags(directory));
    if building() {
        probed("dir-flags", directory, result.as_ref().map_or_else(errno, |f| json!(f)));
    }
    result
}

/// The POSIX access ACL of the file PATH names, following a symlink: its
/// `system.posix_acl_access` attribute, or None when it has none (its
/// mode bits are then its ACL). A keyed probe.
///
/// # Errors
/// Returns path conversion or extended attribute errors. An absent attribute at
/// the size query yields `Ok(None)`.
// HOST(pure): a stat, a listing or a path query
pub fn posix_acl(path: &Path) -> io::Result<Option<Vec<u8>>> {
    const NAME: &CStr = c"system.posix_acl_access";
    let result = (|| {
        let name = path_c_string(path)?;
        loop {
            let size = match rustix::fs::getxattr_query(&*name, NAME) {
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
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

// File notification (`prim/leaf/inotify.rs`): GNU inotify.c's one
// instance per Emacs, whose descriptor the keyboard waits poll.

/// `inotify_init1(2)`, close-on-exec and nonblocking.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise returns the error creating the
/// inotify instance.
// HOST(acquisition): a file-notify descriptor or watch
pub fn inotify_init() -> io::Result<OwnedFd> {
    use rustix::fs::inotify::CreateFlags;
    gate(|| "inotify".into())?;
    rustix::fs::inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(os)
}

/// `inotify_add_watch(2)`: PATH's watch descriptor on FD with MASK.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates watch errors, including
/// an invalid mask or an exhausted watch limit.
// HOST(acquisition): a file-notify descriptor or watch
pub fn inotify_add_watch(fd: std::os::fd::BorrowedFd<'_>, path: &CStr, mask: u32) -> io::Result<i32> {
    gate(|| format!("inotify watch {}", path.to_string_lossy()))?;
    rustix::fs::inotify::add_watch(fd, path, rustix::fs::inotify::WatchFlags::from_bits_retain(mask)).map_err(os)
}

/// `inotify_rm_watch(2)`.
///
/// # Errors
/// Propagates removal errors, including an invalid or expired watch descriptor.
// HOST(escape): drops a watch: no inverse
pub fn inotify_rm_watch(fd: std::os::fd::BorrowedFd<'_>, wd: i32) -> io::Result<()> {
    rustix::fs::inotify::remove_watch(fd, wd).map_err(os)
}

/// The `struct inotify_event` records queued on FD, as their bytes; none
/// when nothing is queued (FD is nonblocking).
///
/// # Errors
/// Propagates queue size and read errors. A nonblocking `EAGAIN` yields an
/// empty vector.
// HOST(take): the queued file-notify events, nonblocking, consumed
pub fn inotify_read(fd: std::os::fd::BorrowedFd<'_>) -> io::Result<Vec<u8>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use super::super::record::{Pinned, begin_recipe, enter_build, leave_build};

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
