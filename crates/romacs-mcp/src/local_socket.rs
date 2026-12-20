//! Cross-platform `AF_UNIX` stream socket facade used by `romacs-mcp` and
//! `romacs-agent-host`.

#[cfg(unix)]
mod sys {
    use std::io;
    use std::os::unix::fs::MetadataExt;
    pub use std::os::unix::net::{Incoming, UnixListener as Listener, UnixStream as Stream};
    use std::path::{Path, PathBuf};

    /// Identity of a socket or route path: inode and change timestamp.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PathIdentity(u64, i64, i64);

    /// Resolve a socket path, following symlinks.
    ///
    /// # Errors
    /// Propagates filesystem errors from `std::fs::canonicalize`.
    pub fn resolve(path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    /// Snapshot the path's identity for change detection during reconnect.
    #[must_use]
    pub fn path_identity(path: &Path) -> Option<PathIdentity> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|m| PathIdentity(m.ino(), m.ctime(), m.ctime_nsec()))
    }

    /// Create a connected pair of local stream sockets.
    ///
    /// # Errors
    /// Propagates socketpair errors.
    pub fn pair() -> io::Result<(Stream, Stream)> {
        Stream::pair()
    }
}

#[cfg(windows)]
#[path = "local_socket_windows.rs"]
mod sys;

pub use sys::{Incoming, Listener, PathIdentity, Stream, pair, path_identity, resolve};
