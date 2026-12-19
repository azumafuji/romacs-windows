//! World-store and live-image files and directories, advisory locks,
//! descriptor flags, sealed memfds, and the agent-log gate. How a store's
//! file is opened and kept private is its system's side's (`store_unix.rs`,
//! `store_windows.rs`).
use std::fs::File;
use std::io;
use std::path::Path;

use super::blocking::blocking;
use super::record::gate;

#[cfg(unix)]
#[path = "store_unix.rs"]
mod side;
#[cfg(windows)]
#[path = "store_windows.rs"]
mod side;

pub use side::{close_on_exec, lock, open_store_dir, open_store_file, read_sealed, sealed_memfd};
#[cfg(unix)]
pub use side::{make_store_private, open_store_file_at, store_dir_is_empty};
#[cfg(unix)]
pub(super) use side::set_blocking;

/// A file of a world store, opened for reading: the store's own, never a
/// fact of a build.
///
/// # Errors
/// Propagates the error opening PATH for reading.
// HOST(block): a bare open by path, with no O_NONBLOCK: a FIFO there blocks; a regular file is pure
pub fn open_world_file(path: impl AsRef<Path>) -> io::Result<File> {
    blocking("open", "block", || File::open(path))
}

/// This process's executable, opened for reading, for a world's key.
///
/// # Errors
///
/// The open's error, as `open_world_file` gives it.
// HOST(block): a bare open by path, with no O_NONBLOCK: a FIFO there blocks; a regular file is pure
#[cfg(target_os = "linux")]
pub fn open_own_executable() -> io::Result<File> { open_world_file("/proc/self/exe") }

/// A world's key names this process's executable by /proc, which non-Linux
/// systems lack: world images are not available there, and a world says so.
///
/// # Errors
///
/// Always `Unsupported`.
// HOST(pure): refuses, touching nothing
#[cfg(not(target_os = "linux"))]
pub fn open_own_executable() -> io::Result<File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "world images are not available on this system"))
}

/// Whether this system can key a world, and so build or restore one: where
/// `open_own_executable` opens this process's executable.
// HOST(pure): which system calls this build makes
#[must_use]
pub fn world_images_possible() -> bool { cfg!(target_os = "linux") }

/// How `open_store_file` opens a world store's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreOpen {
    /// To read it.
    Read,
    /// To write it: made if missing (CREATE, readable and writable by its
    /// owner only), emptied with TRUNCATE.
    Write { create: bool, truncate: bool },
    /// To make it where none is (`O_CREAT|O_EXCL`), and write it.
    New,
    /// To append to it (`O_APPEND`), made if missing: concurrent writers'
    /// lines never overwrite each other.
    Append,
}

/// How a lock is taken on a file or directory: flock(2). A `Try` lock does
/// not wait for a holder.
// CELL(Plain)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flock {
    Shared,
    Exclusive,
    TryShared,
    TryExclusive,
}

/// A world store's regular file at PATH, read whole (`open_store_file`).
///
/// # Errors
/// Returns `open_store_file` errors or a read error, including invalid UTF-8.
// HOST(pure): reads a world store's regular file or directory, never blocking on what is no file
pub fn read_store_file(path: impl AsRef<Path>) -> io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    open_store_file(path, StoreOpen::Read)?.read_to_string(&mut text)?;
    Ok(text)
}

/// Write BYTES as the world store's regular file at PATH, made or
/// emptied first (`open_store_file`).
///
/// # Errors
/// Returns `open_store_file` errors or a write error. The file may already be
/// truncated or partially written.
// HOST(acquisition): writes a whole file, creating it when absent (`write-region` to a new file)
pub fn write_store_file(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    use std::io::Write;
    open_store_file(path, StoreOpen::Write { create: true, truncate: true })?.write_all(bytes.as_ref())
}

/// Whether harness logs may be read (`prim/leaf/agent_log.rs`):
/// `crate::agent_log` opens and reads them itself, a page at a time,
/// an effect a build does not perform.
///
/// # Errors
///
/// `PermissionDenied` in a world build.
// HOST(acquisition): stands for the crate's opens of harness logs: descriptors made
pub fn agent_log_gate() -> io::Result<()> {
    gate(|| "agent log".into())
}

#[cfg(test)]
mod tests {
    /// A world's key reads the executable by /proc: macOS refuses it,
    /// saying world images are not available, rather than a missing file.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_world_key_is_refused_without_proc() {
        let error = super::open_own_executable().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    }
}
