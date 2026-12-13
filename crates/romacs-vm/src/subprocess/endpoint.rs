//! An endpoint: what a process's channel, a TLS session, a worker VM or a
//! watcher holds open, and what a wait names of it. On Unix it is a
//! descriptor, and the names here are aliases of std's and libc's.
//!
//! Windows has nothing to hold yet, so there an endpoint is a type without
//! values: an `Option` of one is None, and what takes one cannot be called
//! (`Endpoint::none`). The code around it is the same on both, and none of it
//! can act on an endpoint that is not there. What an endpoint will be on Windows, where a
//! pipe's end is a file handle and a connection's a socket, is not decided.
pub use romacs_core::turn::WaitSource;

#[cfg(unix)]
pub type Endpoint = std::os::fd::OwnedFd;
#[cfg(unix)]
pub type EndpointRef<'a> = std::os::fd::BorrowedFd<'a>;

/// Nothing: there is no value of it. The field says so and is private, so
/// the code that passes endpoints along is compiled as any other.
#[cfg(windows)]
#[derive(Debug)]
pub struct Endpoint(std::convert::Infallible);
#[cfg(windows)]
pub type EndpointRef<'a> = &'a Endpoint;

// UNSAFE(Plain is romacs-brand's promise about a type, which only an unsafe impl makes)
// SAFETY: it has no values, so none holds a heap Value.
#[cfg(windows)]
unsafe impl crate::brand::Plain for Endpoint {}

#[cfg(windows)]
impl Endpoint {
    /// The body of what takes an endpoint, where there is none to take.
    pub(crate) fn none(&self) -> ! {
        match self.0 {}
    }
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
/// are also WSAPoll's `POLLERR`, `POLLHUP` and `POLLNVAL`: a waiter that
/// asks WSAPoll translates them, never passes them on.)
#[cfg(windows)]
pub(crate) const READABLE: i16 = 1;
#[cfg(windows)]
pub(crate) const WRITABLE: i16 = 2;
/// The events of a source whose other end failed or went.
#[cfg(windows)]
pub(crate) const BROKEN: i16 = 4;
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
#[expect(dead_code, reason = "the Windows waiter's registry answers it; it comes with the first source (Task 007-D1)")]
pub(crate) const INVALID: i16 = 8;

#[cfg(windows)]
impl From<Endpoint> for std::fs::File {
    fn from(end: Endpoint) -> Self {
        end.none()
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
        self.none()
    }
}
