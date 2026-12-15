//! A pipe for a child's standard stream, pipe(2)'s counterpart: our end
//! overlapped, for the wait registry; the child's synchronous. Anonymous
//! pipes cannot be overlapped, so it is a named pipe, as std and libuv make
//! one: a name with a random part, one instance, the first-instance flag,
//! remote clients refused, and the child's end opened here at once, so no
//! other process can be its client. Neither end is inheritable: a child gets
//! its end only through an inheritable duplicate made for its spawn alone
//! (`spawn::inheritable`).
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND};
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};

/// A pipe's two ends.
pub(crate) struct Pipe {
    /// Ours: overlapped, for the registry.
    pub ours: OwnedHandle,
    /// The child's: synchronous, not inheritable.
    pub theirs: OwnedHandle,
}

/// The bytes each direction of a pipe buffers: a Linux pipe's.
const BUFFER: u32 = 64 * 1024;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A pipe whose bytes flow to us when `ours_reads`, else to the child.
///
/// # Errors
/// Windows's, as `CreateNamedPipeW` or `CreateFileW` gives it.
// HOST(acquisition): makes a pipe for a child's standard stream
pub(crate) fn pipe(ours_reads: bool) -> io::Result<Pipe> {
    // A random part (std's randomly keyed hasher), so no other process can
    // guess the name and take the one instance first.
    let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let name = format!(r"\\.\pipe\romacs-{}-{}-{random:016x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let access = if ours_reads { PIPE_ACCESS_INBOUND } else { PIPE_ACCESS_OUTBOUND };
    // UNSAFE(std has no named pipe; the locked crates' pipes are not overlapped on our end)
    // SAFETY: a NUL-terminated name; no security attributes: the default
    // descriptor of this process's token, and not inheritable.
    let ours = unsafe {
        CreateNamedPipeW(wide.as_ptr(), access | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                         PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, BUFFER, BUFFER, 0,
                         std::ptr::null())
    };
    if ours == INVALID_HANDLE_VALUE { return Err(io::Error::last_os_error()); }
    // UNSAFE(std owns a handle only from a raw one)
    // SAFETY: a handle CreateNamedPipeW returned, owned from here.
    let ours = unsafe { OwnedHandle::from_raw_handle(ours) };
    let theirs_access = if ours_reads { GENERIC_WRITE } else { GENERIC_READ | FILE_WRITE_ATTRIBUTES };
    // UNSAFE(std's File::open cannot open a pipe's client end without sharing it)
    // SAFETY: the same NUL-terminated name; no sharing, no security
    // attributes (not inheritable), synchronous.
    let theirs = unsafe { CreateFileW(wide.as_ptr(), theirs_access, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    if theirs == INVALID_HANDLE_VALUE { return Err(io::Error::last_os_error()); }
    // UNSAFE(std owns a handle only from a raw one)
    // SAFETY: a handle CreateFileW returned, owned from here.
    let theirs = unsafe { OwnedHandle::from_raw_handle(theirs) };
    Ok(Pipe { ours, theirs })
}

/// A file a child reads as its standard input, PATH (`host::file_path`'s):
/// this process reads none of it, as Unix's `open_child_input`. Not
/// inheritable, as every handle Romacs keeps: the spawn gives the child its
/// own duplicate.
// HOST(acquisition): opens a file a child reads as its standard input
pub(crate) fn child_input(path: &std::path::Path) -> io::Result<OwnedHandle> {
    crate::host::record::gate(|| format!("child input {}", path.display()))?;
    std::fs::File::open(path).map(OwnedHandle::from)
}
