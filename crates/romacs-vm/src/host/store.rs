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
// HOST(block): a bare open by path, with no O_NONBLOCK: a FIFO there blocks; a regular file is pure
pub fn open_world_file(path: impl AsRef<Path>) -> io::Result<File> {
    blocking("open", "block", || File::open(path))
}

/// How `open_store_file` opens a world store's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreOpen {
    /// To read it.
    Read,
    /// To write it: made if missing (CREATE, readable and writable by its
    /// owner only), emptied with TRUNCATE.
    Write { create: bool, truncate: bool },
    /// To make it where none is (O_CREAT|O_EXCL), and write it.
    New,
    /// To append to it (O_APPEND), made if missing: concurrent writers'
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
// HOST(pure): reads a world store's regular file or directory, never blocking on what is no file
pub fn read_store_file(path: impl AsRef<Path>) -> io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    open_store_file(path, StoreOpen::Read)?.read_to_string(&mut text)?;
    Ok(text)
}

/// Write BYTES as the world store's regular file at PATH, made or
/// emptied first (`open_store_file`).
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
