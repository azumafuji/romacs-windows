//! An endpoint: what a process's channel, a TLS session, a worker VM or a
//! watcher holds open, and what a wait names of it. On Unix it is a
//! descriptor, and the names here are aliases of std's and libc's.
//!
//! On Windows it is one of two things. A source: a registration in the wait
//! registry (`host::proc_windows`), which owns the pipe end or process handle
//! behind it, named by its key, and closed when the endpoint drops. Or a
//! plain handle, which no wait names: the ends a pipe process keeps for a
//! later child, and its duplicates. The code around it is the same on both.
pub use romacs_core::turn::WaitSource;

#[cfg(unix)]
pub type Endpoint = std::os::fd::OwnedFd;
#[cfg(unix)]
pub type EndpointRef<'a> = std::os::fd::BorrowedFd<'a>;

/// A wait source of the registry's, or a plain handle no wait names.
#[cfg(windows)]
#[derive(Debug)]
pub enum Endpoint {
    Source(Registration),
    Handle(std::os::windows::io::OwnedHandle),
}
#[cfg(windows)]
pub type EndpointRef<'a> = &'a Endpoint;

/// A source's registration, closed when it drops: the registry then cancels
/// a read in flight and lets a write in flight finish, as `close(2)` keeps
/// bytes written. The registry owns what is behind it.
#[cfg(windows)]
#[derive(Debug)]
pub struct Registration(pub(crate) WaitSource);

#[cfg(windows)]
impl Drop for Registration {
    fn drop(&mut self) {
        crate::host::proc_windows::close(self.0);
    }
}

// UNSAFE(Plain is romacs-brand's promise about a type, which only an unsafe impl makes)
// SAFETY: it holds a registration key or an owned handle, neither a heap
// Value, and its drop calls no Lisp.
#[cfg(windows)]
unsafe impl crate::brand::Plain for Endpoint {}

/// The key no registration ever holds: what a plain handle answers as its
/// source, should a wait ever name one (none does), so the wait wakes and
/// asks the owners again.
#[cfg(windows)]
fn no_source() -> WaitSource {
    WaitSource::new((1 << WaitSource::SLOT_BITS) - 1, u32::MAX).unwrap_or_else(|| unreachable!("a key in range"))
}

/// The event a wait asks of a source it reads, and the one of a source it
/// writes: poll(2)'s.
#[cfg(unix)]
pub(crate) const READABLE: i16 = libc::POLLIN;
#[cfg(unix)]
pub(crate) const WRITABLE: i16 = libc::POLLOUT;
/// The events of a source whose other end failed or went.
#[cfg(unix)]
pub(crate) const BROKEN: i16 = libc::POLLERR | libc::POLLHUP;
/// The event a wait asks of a source it reads, and the one of a source it
/// writes: bits of Romacs's own, which no Windows call is given. (1, 2 and 4
/// are also `WSAPoll`'s `POLLERR`, `POLLHUP` and `POLLNVAL`: a waiter that
/// asks `WSAPoll` translates them, never passes them on.)
#[cfg(windows)]
pub(crate) const READABLE: i16 = 1;
#[cfg(windows)]
pub(crate) const WRITABLE: i16 = 2;
/// The events of a source whose other end failed or went.
#[cfg(windows)]
pub const BROKEN: i16 = 4;
/// The event of a source a wait named that is gone: closed on Unix
/// (poll(2)'s `POLLNVAL`), a key no registration holds on Windows. A wait
/// answering it wakes its turn, which asks the sources' owners again.
#[cfg(unix)]
#[expect(dead_code, reason = "poll(2) sets it and a nonzero answer wakes; nothing names it until a Windows registry answers it")]
pub(crate) const INVALID: i16 = libc::POLLNVAL;
/// The event of a source a wait named that is gone: closed on Unix
/// (poll(2)'s `POLLNVAL`), a key no registration holds on Windows. A wait
/// answering it wakes its turn, which asks the sources' owners again.
#[cfg(windows)]
pub(crate) const INVALID: i16 = 8;

/// A plain handle's file. Only the file watcher and the workers turn an
/// endpoint into a file, and Windows refuses both before they make one
/// (`host::inotify_init`, `host::recv_packet`), so no source ever comes here.
#[cfg(windows)]
impl From<Endpoint> for std::fs::File {
    fn from(end: Endpoint) -> Self {
        match end {
            Endpoint::Handle(handle) => std::fs::File::from(handle),
            Endpoint::Source(_) => unreachable!("a wait source is the registry's, never a file"),
        }
    }
}

/// What shared code does with an endpoint it holds.
pub(crate) trait Held {
    /// It, lent to a call that reads or writes it.
    fn lend(&self) -> EndpointRef<'_>;
    /// Its name in a wait's set (`quit::WaitRecord`), which owns nothing.
    fn source(&self) -> WaitSource;
}

#[cfg(unix)]
impl<T: std::os::fd::AsFd> Held for T {
    #[inline]
    fn lend(&self) -> EndpointRef<'_> {
        self.as_fd()
    }
    #[inline]
    fn source(&self) -> WaitSource {
        std::os::fd::AsRawFd::as_raw_fd(&self.as_fd())
    }
}

#[cfg(windows)]
impl Held for Endpoint {
    fn lend(&self) -> EndpointRef<'_> {
        self
    }
    fn source(&self) -> WaitSource {
        match self {
            Endpoint::Source(registration) => registration.0,
            Endpoint::Handle(_) => no_source(),
        }
    }
}
