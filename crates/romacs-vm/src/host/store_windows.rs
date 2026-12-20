//! Windows's side of the stores' files (`store.rs`).
//!
//! A store's file is this user's alone, and is asked so each time it is
//! opened, as its directory does not answer for it. What it may be opened
//! for meanwhile is part of that: the rules of a file say nothing of a
//! program that opened it before they were tightened, and refusing to share
//! does. Nothing of a world store is here, as no image is made on Windows.
use std::fs::{File, TryLockError};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_DATA,
};

use super::super::fs::is;
use super::super::{identity, unavailable};
use super::{Flock, StoreOpen};

/// Take HOW on FILE, held until its handle closes, with its process if that
/// ends first: false when a `Try` lock is held elsewhere. While it is held
/// Windows keeps every other handle from reading or writing what is in the
/// file, so what is locked is a file made to be.
///
/// # Errors
/// What Windows reports, but a `Try` lock's refusal.
// HOST(acquisition): a lock others see, held until its file closes; a blocking HOW also waits
// (acquisition first)
pub fn lock(file: &File, how: Flock) -> io::Result<bool> {
    let tried = |taken| match taken {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    };
    match how {
        Flock::Shared => file.lock_shared().map(|()| true),
        Flock::Exclusive => file.lock().map(|()| true),
        Flock::TryShared => tried(file.try_lock_shared()),
        Flock::TryExclusive => tried(file.try_lock()),
    }
}

/// Nothing to do: no child inherits a handle of this process unless it was
/// made to be, and none is.
///
/// # Errors
/// None.
// HOST(pure): does nothing
pub fn close_on_exec(_: &File) -> io::Result<()> {
    Ok(())
}

/// What HOW opens a file for, and what others may open it for meanwhile. A
/// file that is read is not written: one that is open for writing already
/// is not opened, and none opens it so until this handle closes. A lock's
/// file is not deleted: the next would lock another of its name.
fn terms(how: StoreOpen) -> (u32, u32) {
    match how {
        StoreOpen::Read => (FILE_GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE),
        StoreOpen::New | StoreOpen::Write { truncate: true, .. } => (FILE_GENERIC_WRITE, FILE_SHARE_READ),
        StoreOpen::Write { truncate: false, .. } => (FILE_GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE),
        StoreOpen::Append => (FILE_GENERIC_WRITE & !FILE_WRITE_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE),
    }
}

/// A store's file at PATH, opened as HOW: never a link, only a regular file,
/// and only one that is this user's alone (`identity::private`), asked of
/// the open file and whoever made it; truncated only then. One made here is
/// private from the start.
///
/// # Errors
/// Returns an error if creating, opening, checking, or truncating the file
/// fails, including when PATH is a link, not a regular file, or not private
/// to this user.
// HOST(acquisition): opens a world store file as HOW, which may create it
pub fn open_store_file(path: impl AsRef<Path>, how: StoreOpen) -> io::Result<File> {
    let path = path.as_ref();
    let (rights, share) = terms(how);
    if how == StoreOpen::New { return identity::make_private(path, rights, share); }
    let makes = matches!(how, StoreOpen::Append | StoreOpen::Write { create: true, .. });
    let file = match there(path, rights, share) {
        Err(error) if makes && is(&error, libc::ENOENT) => put(path).and_then(|()| there(path, rights, share)),
        opened => opened,
    }?;
    if let StoreOpen::Write { truncate: true, .. } = how {
        file.set_len(0)?;
    }
    Ok(file)
}

/// A private file put at PATH, unless another puts one there first: made
/// under a name of its own, and renamed. Opened as it is made, it would keep
/// out who opens a lock's file at that moment, as what makes a file holds
/// the right to delete it.
fn put(path: &Path) -> io::Result<()> {
    let mut template = path.as_os_str().to_owned();
    template.push(".XXXXXX");
    let (apart, file) = super::super::fs::temp_file(Path::new(&template))?;
    drop(file);
    let put = super::super::sys::rename_noreplace(&apart, path);
    if put.is_err() { let _ = std::fs::remove_file(&apart); }
    match put {
        Err(error) if is(&error, libc::EEXIST) => Ok(()),
        put => put,
    }
}

/// The file at PATH, which is there, once it is known to be regular, this
/// user's alone, and where PATH says.
fn there(path: &Path, rights: u32, share: u32) -> io::Result<File> {
    let file = std::fs::OpenOptions::new().access_mode(rights).share_mode(share).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let attributes = file.metadata()?;
    if identity::is_link(&attributes) || !attributes.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not a regular file", path.display())));
    }
    identity::private(&file)?;
    identity::placed(&file, path)?;
    Ok(file)
}

/// The directory of a world store or of live images: refused.
///
/// # Errors
/// Always.
// HOST(pure): does nothing
pub fn open_store_dir(_: &Path, _: bool) -> io::Result<crate::subprocess::endpoint::Endpoint> {
    Err(unavailable("World stores and images are"))
}

/// Memory no one can change: refused, as Windows has none. A frozen region
/// keeps its bytes in the heap (`frozen.rs`).
///
/// # Errors
/// Always.
// HOST(pure): does nothing
pub fn sealed_memfd(_: &[u8]) -> io::Result<File> {
    Err(unavailable("Sealed memory is"))
}

/// The bytes of sealed memory another process sent: refused, as no file
/// here is sealed.
///
/// # Errors
/// Always.
// HOST(pure): does nothing
pub fn read_sealed(_: &File) -> io::Result<Vec<u8>> {
    Err(unavailable("Sealed memory is"))
}
