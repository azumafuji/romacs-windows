//! Windows `AF_UNIX` stream sockets backed by Winsock (`afunix.sys`).
//!
//! All `unsafe` Winsock calls are confined to this module.
use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows_sys::Win32::Networking::WinSock::{
    AF_UNIX, FIONBIO, INVALID_SOCKET, POLLERR, POLLHUP, POLLRDNORM, POLLWRNORM, SD_BOTH,
    SD_RECEIVE, SD_SEND, SOCK_STREAM, SOCKADDR, SOCKET, SOCKET_ERROR, SOMAXCONN,
    WSA_FLAG_NO_HANDLE_INHERIT, WSADATA, WSAEWOULDBLOCK, WSAGetLastError, WSAPOLLFD, WSAPoll,
    WSASocketW, WSAStartup, accept as wsa_accept, bind as wsa_bind, closesocket,
    connect as wsa_connect, ioctlsocket, listen as wsa_listen, recv as wsa_recv, send as wsa_send,
    shutdown as wsa_shutdown,
};

/// Maximum UTF-8 byte length of an `AF_UNIX` path (108 bytes minus NUL).
const LOCAL_SOCKET_PATH_MAX: usize = 107;
/// `FILE_ATTRIBUTE_REPARSE_POINT` (winnt.h).
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
/// Maximum size of a text route pointer file (`romacs-route\n<target>\n`).
const ROUTE_POINTER_MAX: u64 = 4096;
/// Header line identifying a Windows route pointer file.
const ROUTE_HEADER: &[u8] = b"romacs-route\n";
/// Maximum symlink / route-pointer hops followed by `resolve`.
const MAX_RESOLVE_HOPS: usize = 4;

/// `SOCKADDR_UN` layout expected by Windows `afunix.sys`.
#[repr(C)]
struct SockAddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

/// Identity of a socket or route path on Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathIdentity(u64, u64, u64, Option<PathBuf>);

/// Initialize Winsock 2.2 once per process.
fn ensure_winsock() -> io::Result<()> {
    static INIT: OnceLock<Result<(), i32>> = OnceLock::new();
    let res = INIT.get_or_init(|| {
        let mut data = WSADATA::default();
        // UNSAFE(std initializes Winsock privately only on std::net use; AF_UNIX needs it first)
        // SAFETY: data is a valid writable WSADATA buffer.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { WSAStartup(0x0202, &raw mut data) };
        if rc == 0 { Ok(()) } else { Err(rc) }
    });
    res.map_err(io::Error::from_raw_os_error)
}

fn last_wsa_error() -> io::Error {
    // UNSAFE(Winsock reports per-thread socket errors via WSAGetLastError)
    // SAFETY: WSAGetLastError takes no pointers and has no preconditions.
    #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
    let code = unsafe { WSAGetLastError() };
    io::Error::from_raw_os_error(code)
}

/// Strip Windows extended-length verbatim prefixes (`\\?\` and `\\?\UNC\`).
fn strip_verbatim(path: &Path) -> Cow<'_, Path> {
    let Some(text) = path.to_str() else {
        return Cow::Borrowed(path);
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Cow::Owned(PathBuf::from(rest));
    }
    Cow::Borrowed(path)
}

/// Parse a small regular file containing `romacs-route\n<target>\n`.
fn read_route_pointer(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.file_size() > ROUTE_POINTER_MAX
    {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let rest = bytes.strip_prefix(ROUTE_HEADER)?;
    let line = rest.split(|&b| b == b'\n').next()?;
    let target = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
    (!target.is_empty()).then(|| PathBuf::from(target))
}

/// Resolve symlinks and `romacs-route` pointer files without calling
/// `std::fs::canonicalize` (which fails on Windows `AF_UNIX` reparse points).
///
/// # Errors
/// Returns `NotFound` or other metadata errors on non-socket paths that cannot be inspected.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut cur = path.to_path_buf();
    for _ in 0..MAX_RESOLVE_HOPS {
        let meta = std::fs::symlink_metadata(&cur)?;
        if meta.file_type().is_symlink() {
            let link = std::fs::read_link(&cur)?;
            cur = if link.is_absolute() {
                link
            } else {
                cur.parent().map_or(link.clone(), |p| p.join(&link))
            };
            continue;
        }
        if let Some(next) = read_route_pointer(&cur) {
            cur = next;
            continue;
        }
        break;
    }
    Ok(strip_verbatim(&cur).into_owned())
}

/// Snapshot path metadata and route target so retargets always change identity.
#[must_use]
pub fn path_identity(path: &Path) -> Option<PathIdentity> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let target = if meta.file_type().is_symlink() {
        std::fs::read_link(path).ok()
    } else {
        read_route_pointer(path)
    };
    Some(PathIdentity(
        meta.creation_time(),
        meta.last_write_time(),
        meta.file_size(),
        target,
    ))
}

fn encode_unix_addr(path: &Path) -> io::Result<(SockAddrUn, i32)> {
    let stripped = strip_verbatim(path);
    let text = stripped
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket path is not UTF-8"))?;
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > LOCAL_SOCKET_PATH_MAX || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "socket path length must be 1..=107 UTF-8 bytes with no NUL",
        ));
    }
    let mut addr = SockAddrUn { sun_family: AF_UNIX, sun_path: [0; 108] };
    addr.sun_path[..bytes.len()].copy_from_slice(bytes);
    let len = i32::try_from(size_of::<SockAddrUn>())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "address size overflow"))?;
    Ok((addr, len))
}

fn create_socket() -> io::Result<OwnedSocket> {
    ensure_winsock()?;
    // UNSAFE(std has no AF_UNIX socket creation on Windows)
    // SAFETY: Winsock is initialized; null protocol info and default group are valid.
    #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
    let sock = unsafe {
        WSASocketW(
            i32::from(AF_UNIX),
            SOCK_STREAM,
            0,
            std::ptr::null(),
            0,
            WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if sock == INVALID_SOCKET {
        return Err(last_wsa_error());
    }
    Ok(OwnedSocket(sock))
}

/// Slice for `WSAPoll` so local `shutdown()` unblocks peer-quiet readers/writers
/// on Windows `afunix.sys` (where `shutdown(SD_BOTH)` alone does not wake `recv`).
const SHUTDOWN_POLL_SLICE_MS: i32 = 25;

fn set_nonblocking(sock: SOCKET, nonblocking: bool) -> io::Result<()> {
    let mut mode: u32 = u32::from(nonblocking);
    // UNSAFE(std has no ioctlsocket wrapper for raw AF_UNIX sockets)
    // SAFETY: sock is live; mode is a valid writable u32 FIONBIO flag.
    #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
    let rc = unsafe { ioctlsocket(sock, FIONBIO, &raw mut mode) };
    if rc == SOCKET_ERROR { Err(last_wsa_error()) } else { Ok(()) }
}

fn duration_to_ms(dur: Option<Duration>) -> io::Result<u32> {
    match dur {
        None => Ok(0),
        Some(d) if d.is_zero() => {
            Err(io::Error::new(io::ErrorKind::InvalidInput, "zero socket timeout"))
        }
        Some(d) => Ok(u32::try_from(d.as_millis().max(1)).unwrap_or(u32::MAX)),
    }
}

/// Wait until `sock` is ready for read/write, timed out, or `shut` is set.
fn wait_ready(sock: SOCKET, events: i16, timeout_ms: u32, shut: &AtomicBool) -> io::Result<bool> {
    let deadline = (timeout_ms != 0).then(|| Instant::now() + Duration::from_millis(u64::from(timeout_ms)));
    loop {
        if shut.load(Ordering::Acquire) {
            return Ok(false);
        }
        let slice = match deadline {
            None => SHUTDOWN_POLL_SLICE_MS,
            Some(end) => {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "socket operation timed out"));
                }
                i32::try_from(left.as_millis().max(1)).unwrap_or(i32::MAX).min(SHUTDOWN_POLL_SLICE_MS)
            }
        };
        let mut pfd = WSAPOLLFD { fd: sock, events, revents: 0 };
        // UNSAFE(std has no WSAPoll wrapper for raw AF_UNIX sockets)
        // SAFETY: pfd is a valid writable 1-element WSAPOLLFD array and sock is live.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { WSAPoll(&raw mut pfd, 1, slice) };
        if rc == SOCKET_ERROR {
            return Err(last_wsa_error());
        }
        if rc > 0 && pfd.revents & (events | POLLERR | POLLHUP) != 0 {
            return Ok(true);
        }
    }
}

/// Shared state for a connected `AF_UNIX` stream so `shutdown` wakes clones.
struct SharedSocket {
    sock: OwnedSocket,
    shut_read: AtomicBool,
    shut_write: AtomicBool,
    read_timeout_ms: AtomicU32,
    write_timeout_ms: AtomicU32,
}

impl SharedSocket {
    fn new(sock: OwnedSocket) -> io::Result<Self> {
        set_nonblocking(sock.raw(), true)?;
        Ok(Self {
            sock,
            shut_read: AtomicBool::new(false),
            shut_write: AtomicBool::new(false),
            read_timeout_ms: AtomicU32::new(0),
            write_timeout_ms: AtomicU32::new(0),
        })
    }

    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = i32::try_from(buf.len().min(i32::MAX as usize)).unwrap_or(i32::MAX);
        let timeout_ms = self.read_timeout_ms.load(Ordering::Relaxed);
        loop {
            if self.shut_read.load(Ordering::Acquire) {
                return Ok(0);
            }
            // UNSAFE(std has no recv for raw AF_UNIX sockets)
            // SAFETY: sock is live; buf is writable for len bytes.
            #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
            let rc = unsafe { wsa_recv(self.sock.raw(), buf.as_mut_ptr(), len, 0) };
            if rc != SOCKET_ERROR {
                return usize::try_from(rc).map_err(|_| io::Error::other("negative recv count"));
            }
            let err = last_wsa_error();
            if err.raw_os_error() != Some(WSAEWOULDBLOCK) {
                return Err(err);
            }
            if !wait_ready(self.sock.raw(), POLLRDNORM, timeout_ms, &self.shut_read)? {
                return Ok(0);
            }
        }
    }

    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = i32::try_from(buf.len().min(i32::MAX as usize)).unwrap_or(i32::MAX);
        let timeout_ms = self.write_timeout_ms.load(Ordering::Relaxed);
        loop {
            if self.shut_write.load(Ordering::Acquire) {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            // UNSAFE(std has no send for raw AF_UNIX sockets)
            // SAFETY: sock is live; buf is readable for len bytes.
            #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
            let rc = unsafe { wsa_send(self.sock.raw(), buf.as_ptr(), len, 0) };
            if rc != SOCKET_ERROR {
                return usize::try_from(rc).map_err(|_| io::Error::other("negative send count"));
            }
            let err = last_wsa_error();
            if err.raw_os_error() != Some(WSAEWOULDBLOCK) {
                return Err(err);
            }
            if !wait_ready(self.sock.raw(), POLLWRNORM, timeout_ms, &self.shut_write)? {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
        }
    }
}

/// Owns a Winsock `SOCKET` handle and closes it on drop.
struct OwnedSocket(SOCKET);

impl OwnedSocket {
    fn raw(&self) -> SOCKET {
        self.0
    }
}

impl Drop for OwnedSocket {
    fn drop(&mut self) {
        if self.0 != INVALID_SOCKET {
            // UNSAFE(std has no AF_UNIX socket owner on Windows)
            // SAFETY: this handle is owned exclusively by OwnedSocket and closed once.
            #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
            unsafe {
                closesocket(self.0);
            }
        }
    }
}

/// A connected Windows `AF_UNIX` stream socket.
///
/// Cloning shares the underlying [`SharedSocket`] so `shutdown` from one clone
/// wakes threads blocked in `read` or `write` on another.
#[derive(Clone)]
pub struct Stream(Arc<SharedSocket>);

impl Stream {
    /// Connect to the `AF_UNIX` socket at `path`, following symlinks and
    /// `romacs-route` pointer files.
    ///
    /// # Errors
    /// Propagates Winsock, path validation, or connection errors.
    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let target = match resolve(path.as_ref()) {
            Ok(resolved) => resolved,
            Err(err) if err.kind() == io::ErrorKind::NotFound => path.as_ref().to_path_buf(),
            Err(err) => return Err(err),
        };
        let (addr, len) = encode_unix_addr(&target)?;
        let sock = create_socket()?;
        // UNSAFE(std has no AF_UNIX connect on Windows)
        // SAFETY: sock is live; addr is a valid initialized SockAddrUn of size len.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { wsa_connect(sock.raw(), (&raw const addr).cast::<SOCKADDR>(), len) };
        if rc == SOCKET_ERROR {
            return Err(last_wsa_error());
        }
        Ok(Self(Arc::new(SharedSocket::new(sock)?)))
    }

    /// Return a handle sharing the same underlying socket.
    ///
    /// # Errors
    /// Infallible on Windows; returns `io::Result` to match `UnixStream::try_clone`.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(self.clone())
    }

    /// Shut down the read, write, or both halves of the socket.
    ///
    /// # Errors
    /// Propagates Winsock shutdown errors.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let flag = match how {
            Shutdown::Read => {
                self.0.shut_read.store(true, Ordering::Release);
                SD_RECEIVE
            }
            Shutdown::Write => {
                self.0.shut_write.store(true, Ordering::Release);
                SD_SEND
            }
            Shutdown::Both => {
                self.0.shut_read.store(true, Ordering::Release);
                self.0.shut_write.store(true, Ordering::Release);
                SD_BOTH
            }
        };
        // UNSAFE(std has no shutdown for raw AF_UNIX sockets)
        // SAFETY: self.0 keeps the socket open for the duration of the call.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { wsa_shutdown(self.0.sock.raw(), flag) };
        if rc == SOCKET_ERROR { Err(last_wsa_error()) } else { Ok(()) }
    }

    /// Set the blocking read timeout (`None` clears it).
    ///
    /// # Errors
    /// Returns `InvalidInput` for zero duration.
    pub fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.0.read_timeout_ms.store(duration_to_ms(dur)?, Ordering::Relaxed);
        Ok(())
    }

    /// Set the blocking write timeout (`None` clears it).
    ///
    /// # Errors
    /// Returns `InvalidInput` for zero duration.
    pub fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.0.write_timeout_ms.store(duration_to_ms(dur)?, Ordering::Relaxed);
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.recv(buf)
    }
}

impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.recv(buf)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.send(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.send(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A listening Windows `AF_UNIX` stream socket.
pub struct Listener(OwnedSocket);

impl Listener {
    /// Bind and listen on an `AF_UNIX` socket at `path`.
    ///
    /// # Errors
    /// Propagates Winsock, path validation, bind, or listen errors.
    pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
        let (addr, len) = encode_unix_addr(path.as_ref())?;
        let sock = create_socket()?;
        // UNSAFE(std has no AF_UNIX bind on Windows)
        // SAFETY: sock is live; addr is a valid initialized SockAddrUn of size len.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { wsa_bind(sock.raw(), (&raw const addr).cast::<SOCKADDR>(), len) };
        if rc == SOCKET_ERROR {
            return Err(last_wsa_error());
        }
        // UNSAFE(std has no AF_UNIX listen on Windows)
        // SAFETY: sock is bound and live.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let rc = unsafe { wsa_listen(sock.raw(), SOMAXCONN.cast_signed()) };
        if rc == SOCKET_ERROR {
            return Err(last_wsa_error());
        }
        Ok(Self(sock))
    }

    /// Accept a single incoming stream connection with handle inheritance disabled.
    ///
    /// # Errors
    /// Propagates Winsock accept or `SetHandleInformation` errors.
    pub fn accept(&self) -> io::Result<(Stream, ())> {
        // UNSAFE(std has no AF_UNIX accept on Windows)
        // SAFETY: self.0 is a listening socket; null output address pointers are allowed.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock wraps AF_UNIX on Windows")]
        let sock = unsafe { wsa_accept(self.0.raw(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if sock == INVALID_SOCKET {
            return Err(last_wsa_error());
        }
        let owned = OwnedSocket(sock);
        let handle = std::ptr::without_provenance_mut(sock);
        // UNSAFE(accepted Winsock sockets may inherit; clear HANDLE_FLAG_INHERIT)
        // SAFETY: owned holds the live socket handle and clears only its inherit flag.
        #[expect(unsafe_code, reason = "no crate in Cargo.lock clears a handle inherit flag")]
        let cleared = unsafe { SetHandleInformation(handle as HANDLE, HANDLE_FLAG_INHERIT, 0) };
        if cleared == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((Stream(Arc::new(SharedSocket::new(owned)?)), ()))
    }

    /// Iterator yielding accepted connections.
    #[must_use]
    pub fn incoming(&self) -> Incoming<'_> {
        Incoming { listener: self }
    }
}

/// Iterator over incoming connections from [`Listener`].
pub struct Incoming<'a> {
    listener: &'a Listener,
}

impl Iterator for Incoming<'_> {
    type Item = io::Result<Stream>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.listener.accept().map(|(stream, ())| stream))
    }
}

/// Create a connected pair of Windows `AF_UNIX` stream sockets via a temporary
/// socket file in `std::env::temp_dir()`.
///
/// # Errors
/// Propagates bind, connect, or accept errors.
pub fn pair() -> io::Result<(Stream, Stream)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("romacs-pair-{}-{id}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = Listener::bind(&path)?;
    let client = Stream::connect(&path);
    let result = match client {
        Ok(client) => listener.accept().map(|(server, ())| (server, client)),
        Err(err) => Err(err),
    };
    let _ = std::fs::remove_file(&path);
    result
}
