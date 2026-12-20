//! Windows stream sockets (TCP IPv4/IPv6 and `AF_UNIX`) backed by Winsock
//! and `WSAEventSelect` integrated with the wait registry's completion port.
//!
//! Each socket shares one `Arc<Entry>` between its duplicated endpoints
//! (`infd`/`outfd`), so dropping one end keeps the socket open for the other.
//! Readiness is polled with `WSAPoll` (level-triggered), while `WSAEventSelect`
//! + `RegisterWaitForSingleObject` wakes blocked `poll` waiters on edges.
use crate::subprocess::Address;
use crate::subprocess::endpoint::{BROKEN, READABLE, WRITABLE};
use romacs_core::turn::SourceKey;
use std::borrow::Cow;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener, TcpStream};
use std::os::windows::io::{FromRawHandle, IntoRawSocket, OwnedHandle};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNIX, FD_ACCEPT, FD_CLOSE, FD_CLOSE_BIT, FD_CONNECT, FD_CONNECT_BIT,
    FD_READ, FD_WRITE, IN_ADDR, IN6_ADDR, INVALID_SOCKET, POLLERR, POLLHUP, POLLRDNORM, POLLWRNORM,
    SD_SEND, SO_ERROR, SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_STORAGE,
    SOL_SOCKET, SOMAXCONN, SOCKET, SOCKET_ERROR, WSA_FLAG_NO_HANDLE_INHERIT, WSADATA,
    WSAEWOULDBLOCK, WSAEnumNetworkEvents, WSAEventSelect, WSAGetLastError, WSANETWORKEVENTS,
    WSAPOLLFD, WSAPoll, WSASocketW, WSAStartup, accept as wsa_accept, bind as wsa_bind,
    closesocket, connect as wsa_connect, getpeername, getsockname, getsockopt, listen as wsa_listen,
    recv as wsa_recv, send as wsa_send, shutdown as wsa_shutdown,
};
use windows_sys::Win32::System::IO::{OVERLAPPED, PostQueuedCompletionStatus};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEDEFAULT,
};

/// Maximum UTF-8 byte length of an `AF_UNIX` socket path (108 bytes minus NUL).
pub(crate) const LOCAL_SOCKET_PATH_MAX: usize = 107;

/// `SOCKADDR_UN` layout expected by Windows `afunix.sys`.
#[repr(C)]
struct SockAddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

/// Callback context shared with `RegisterWaitForSingleObject` until unregistered.
struct SocketWatch {
    port: usize,
    id: u64,
}

#[derive(Default)]
struct State {
    connecting: bool,
    connect_error: Option<i32>,
    closed: bool,
}

/// Owns a Winsock `SOCKET` handle and closes it on drop.
pub(super) struct OwnedSocket(SOCKET);

impl OwnedSocket {
    fn raw(&self) -> SOCKET {
        self.0
    }
}

impl Drop for OwnedSocket {
    fn drop(&mut self) {
        if self.0 != INVALID_SOCKET {
            // UNSAFE(std has no generic socket owner for AF_UNIX or raw WSASocketW handles)
            // SAFETY: this handle is owned exclusively by OwnedSocket and closed once.
            unsafe { closesocket(self.0) };
        }
    }
}

/// One registered socket shared by its `infd` and `outfd` registry slots.
pub(super) struct Entry {
    pub(super) id: u64,
    sock: OwnedSocket,
    event: OwnedHandle,
    wait: usize,
    watch: *mut SocketWatch,
    state: Mutex<State>,
}

// UNSAFE(SocketWatch is a raw pointer shared with the thread-pool wait callback)
// SAFETY: the callback only reads SocketWatch fields to post a completion packet,
// and Drop frees it only after UnregisterWaitEx returns.
unsafe impl Send for Entry {}
// UNSAFE(SocketWatch is a raw pointer shared with the thread-pool wait callback)
// SAFETY: SocketWatch is immutable after registration and all mutable state is under Mutex.
unsafe impl Sync for Entry {}

impl Drop for Entry {
    fn drop(&mut self) {
        // UNSAFE(std has no thread-pool wait on a Winsock event handle)
        // SAFETY: INVALID_HANDLE_VALUE waits for any running callback before returning.
        if unsafe { UnregisterWaitEx(self.wait as HANDLE, INVALID_HANDLE_VALUE) } != 0 {
            // UNSAFE(SocketWatch ownership returns once UnregisterWaitEx succeeds)
            // SAFETY: no callback can access self.watch after UnregisterWaitEx succeeded.
            drop(unsafe { Box::from_raw(self.watch) });
        }
        // UNSAFE(std has no WSAEventSelect binding)
        // SAFETY: detaches event notifications before dropping event and socket.
        unsafe { WSAEventSelect(self.sock.raw(), 0, 0) };
    }
}

/// Initialize Winsock 2.2 once per process.
fn ensure_winsock() -> io::Result<()> {
    static INIT: OnceLock<Result<(), i32>> = OnceLock::new();
    let res = INIT.get_or_init(|| {
        let mut data = WSADATA::default();
        // UNSAFE(std initializes Winsock privately only on first std::net use; AF_UNIX needs it first)
        // SAFETY: data is a valid writable WSADATA buffer.
        let rc = unsafe { WSAStartup(0x0202, &raw mut data) };
        if rc == 0 { Ok(()) } else { Err(rc) }
    });
    res.map_err(io::Error::from_raw_os_error)
}

fn wsa_error() -> io::Error {
    // UNSAFE(Winsock reports per-thread errors via WSAGetLastError)
    // SAFETY: stateless thread-local error query.
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}

fn clear_inherit(sock: SOCKET) {
    // UNSAFE(std has no handle inheritance flag API on raw sockets)
    // SAFETY: sock is a live socket handle owned by the caller.
    unsafe { SetHandleInformation(sock as HANDLE, HANDLE_FLAG_INHERIT, 0) };
}

fn create_socket(af: i32) -> io::Result<OwnedSocket> {
    ensure_winsock()?;
    // UNSAFE(std has no AF_UNIX or non-inheritable WSASocketW constructor)
    // SAFETY: creates a standalone stream socket with no protocol info or group.
    let sock = unsafe { WSASocketW(af, SOCK_STREAM, 0, std::ptr::null(), 0, WSA_FLAG_NO_HANDLE_INHERIT) };
    if sock == INVALID_SOCKET {
        return Err(wsa_error());
    }
    Ok(OwnedSocket(sock))
}

/// Strip Windows extended-length prefixes that `afunix.sys` rejects.
pub(crate) fn strip_extended(path: &str) -> Cow<'_, str> {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        Cow::Owned(format!(r"\\{rest}"))
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        Cow::Borrowed(rest)
    } else {
        Cow::Borrowed(path)
    }
}

fn local_sockaddr(path: &Path) -> io::Result<(SockAddrUn, i32)> {
    let raw = path.to_str().ok_or_else(|| crate::host::c_error(libc::EINVAL))?;
    let clean = strip_extended(raw);
    let bytes = clean.as_bytes();
    if bytes.len() > LOCAL_SOCKET_PATH_MAX {
        return Err(crate::host::c_error(libc::ENAMETOOLONG));
    }
    let mut addr = SockAddrUn { sun_family: AF_UNIX, sun_path: [0; 108] };
    addr.sun_path[..bytes.len()].copy_from_slice(bytes);
    let len = i32::try_from(std::mem::offset_of!(SockAddrUn, sun_path) + bytes.len() + 1)
        .map_err(|_| crate::host::c_error(libc::ENAMETOOLONG))?;
    Ok((addr, len))
}

fn inet_sockaddr(addr: SocketAddr) -> (SOCKADDR_STORAGE, i32) {
    let mut storage = SOCKADDR_STORAGE::default();
    match addr {
        SocketAddr::V4(v4) => {
            let sa = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: v4.port().to_be(),
                sin_addr: IN_ADDR { S_un: windows_sys::Win32::Networking::WinSock::IN_ADDR_0 { S_addr: u32::from_ne_bytes(v4.ip().octets()) } },
                sin_zero: [0; 8],
            };
            // UNSAFE(std has no sockaddr_storage conversion helper)
            // SAFETY: SOCKADDR_IN is smaller than and fits inside SOCKADDR_STORAGE.
            unsafe { std::ptr::write((&raw mut storage).cast::<SOCKADDR_IN>(), sa) };
            (storage, i32::try_from(size_of::<SOCKADDR_IN>()).expect("SOCKADDR_IN fits i32"))
        }
        SocketAddr::V6(v6) => {
            let sa = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                sin6_addr: IN6_ADDR { u: windows_sys::Win32::Networking::WinSock::IN6_ADDR_0 { Byte: v6.ip().octets() } },
                Anonymous: windows_sys::Win32::Networking::WinSock::SOCKADDR_IN6_0 { sin6_scope_id: v6.scope_id() },
            };
            // UNSAFE(std has no sockaddr_storage conversion helper)
            // SAFETY: SOCKADDR_IN6 is smaller than and fits inside SOCKADDR_STORAGE.
            unsafe { std::ptr::write((&raw mut storage).cast::<SOCKADDR_IN6>(), sa) };
            (storage, i32::try_from(size_of::<SOCKADDR_IN6>()).expect("SOCKADDR_IN6 fits i32"))
        }
    }
}

fn decode_sockaddr(storage: &SOCKADDR_STORAGE, len: i32) -> Option<Address> {
    let len = usize::try_from(len).ok()?;
    match storage.ss_family {
        AF_INET if len >= size_of::<SOCKADDR_IN>() => {
            // UNSAFE(reading initialized SOCKADDR_IN from kernel-populated SOCKADDR_STORAGE)
            // SAFETY: ss_family is AF_INET and len covers SOCKADDR_IN.
            let sa = unsafe { std::ptr::read((&raw const *storage).cast::<SOCKADDR_IN>()) };
            // UNSAFE(accessing IN_ADDR union byte representation)
            // SAFETY: IPv4 address bytes are plain integers with identical layout.
            let octets = unsafe { sa.sin_addr.S_un.S_addr }.to_ne_bytes();
            Some(Address::Inet(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(octets), u16::from_be(sa.sin_port)))))
        }
        AF_INET6 if len >= size_of::<SOCKADDR_IN6>() => {
            // UNSAFE(reading initialized SOCKADDR_IN6 from kernel-populated SOCKADDR_STORAGE)
            // SAFETY: ss_family is AF_INET6 and len covers SOCKADDR_IN6.
            let sa = unsafe { std::ptr::read((&raw const *storage).cast::<SOCKADDR_IN6>()) };
            // UNSAFE(accessing IN6_ADDR union byte representation)
            // SAFETY: IPv6 address bytes are plain integers.
            let ip = Ipv6Addr::from(unsafe { sa.sin6_addr.u.Byte });
            // UNSAFE(accessing SOCKADDR_IN6 scope id union)
            // SAFETY: plain u32 field.
            let scope = unsafe { sa.Anonymous.sin6_scope_id };
            Some(Address::Inet(SocketAddr::V6(SocketAddrV6::new(ip, u16::from_be(sa.sin6_port), sa.sin6_flowinfo, scope))))
        }
        AF_UNIX => {
            let offset = std::mem::offset_of!(SockAddrUn, sun_path);
            let max = len.min(size_of::<SockAddrUn>());
            // UNSAFE(reading initialized AF_UNIX path bytes from SOCKADDR_STORAGE)
            // SAFETY: max <= len and max <= size_of::<SockAddrUn>().
            let bytes = unsafe { std::slice::from_raw_parts((&raw const *storage).cast::<u8>(), max) };
            let path = bytes.get(offset..).unwrap_or_default();
            let raw = path.split(|&b| b == 0).next().unwrap_or(path);
            Some(Address::Local(crate::host::file_names::lisp_form(raw)))
        }
        _ => None,
    }
}

/// Thread-pool callback for a socket's auto-reset `WSAEventSelect` event.
// UNSAFE(std has no thread-pool wait on a Winsock event handle)
// SAFETY: invoked by Windows with the SocketWatch registered in Entry::new.
unsafe extern "system" fn socket_event(context: *mut core::ffi::c_void, _: bool) {
    // UNSAFE(SocketWatch stays live until UnregisterWaitEx returns in Entry::drop)
    // SAFETY: context points to a valid immutable SocketWatch.
    let watch = unsafe { &*context.cast::<SocketWatch>() };
    #[expect(clippy::cast_possible_truncation, reason = "id is split into two 32-bit halves")]
    let lo = watch.id as u32;
    let hi = (watch.id >> 32) as usize;
    // UNSAFE(posting a socket wakeup packet to the wait registry's completion port)
    // SAFETY: watch.port stays valid for the lifetime of the registry; hi is never dereferenced.
    unsafe { PostQueuedCompletionStatus(watch.port as HANDLE, lo, super::registry::CK_SOCKET, hi as *const OVERLAPPED) };
}

fn lock_state(entry: &Entry) -> MutexGuard<'_, State> {
    entry.state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn poll_level(sock: SOCKET, asked: i16) -> i16 {
    let mut events = 0i16;
    if asked & READABLE != 0 {
        events |= POLLRDNORM;
    }
    if asked & WRITABLE != 0 {
        events |= POLLWRNORM;
    }
    let mut pfd = WSAPOLLFD { fd: sock, events, revents: 0 };
    // UNSAFE(std has no nonblocking WSAPoll wrapper)
    // SAFETY: pfd is a valid single-element array for the live socket.
    let rc = unsafe { WSAPoll(&raw mut pfd, 1, 0) };
    if rc <= 0 {
        return 0;
    }
    let mut out = 0i16;
    if asked & READABLE != 0 && pfd.revents & POLLRDNORM != 0 {
        out |= READABLE;
    }
    if asked & WRITABLE != 0 && pfd.revents & POLLWRNORM != 0 {
        out |= WRITABLE;
    }
    if pfd.revents & (POLLERR | POLLHUP) != 0 {
        out |= BROKEN;
    }
    out
}

impl Entry {
    fn new(sock: OwnedSocket, connecting: bool, port: usize, id: u64) -> io::Result<Arc<Self>> {
        // UNSAFE(std has no Win32 event handle constructor)
        // SAFETY: creates an unnamed auto-reset unsignaled event.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // UNSAFE(std owns a handle only via from_raw_handle)
        // SAFETY: event was just returned by CreateEventW and is exclusively owned here.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let mask = (FD_READ | FD_WRITE | FD_ACCEPT | FD_CONNECT | FD_CLOSE).cast_signed();
        // UNSAFE(std has no WSAEventSelect binding)
        // SAFETY: sock and event are valid live handles; mask is valid network events.
        if unsafe { WSAEventSelect(sock.raw(), event.as_raw_handle() as isize, mask) } == SOCKET_ERROR {
            return Err(wsa_error());
        }
        let watch = Box::into_raw(Box::new(SocketWatch { port, id }));
        let mut wait: HANDLE = std::ptr::null_mut();
        // UNSAFE(std has no thread-pool wait on a Winsock event handle)
        // SAFETY: watch remains alive until UnregisterWaitEx completes in Entry::drop.
        let ok = unsafe { RegisterWaitForSingleObject(&raw mut wait, event.as_raw_handle(), Some(socket_event), watch.cast(), INFINITE, WT_EXECUTEDEFAULT) };
        if ok == 0 {
            let error = io::Error::last_os_error();
            // UNSAFE(SocketWatch was never registered so it is exclusively ours)
            // SAFETY: RegisterWaitForSingleObject failed; no callback exists.
            drop(unsafe { Box::from_raw(watch) });
            // UNSAFE(std has no WSAEventSelect binding)
            // SAFETY: clean up event association before dropping handles.
            unsafe { WSAEventSelect(sock.raw(), 0, 0) };
            return Err(error);
        }
        Ok(Arc::new(Self {
            id,
            sock,
            event,
            wait: wait as usize,
            watch,
            state: Mutex::new(State { connecting, connect_error: None, closed: false }),
        }))
    }

    /// Consume pending `WSAEventSelect` flags and record connect/close state.
    pub(super) fn drain_events(&self) {
        let mut net = WSANETWORKEVENTS::default();
        // UNSAFE(std has no WSAEnumNetworkEvents binding)
        // SAFETY: sock and event are valid live handles and net is writable.
        if unsafe { WSAEnumNetworkEvents(self.sock.raw(), self.event.as_raw_handle() as isize, &raw mut net) } == SOCKET_ERROR {
            return;
        }
        let mut state = lock_state(self);
        if net.lNetworkEvents & FD_CONNECT.cast_signed() != 0 {
            state.connecting = false;
            state.connect_error = Some(net.iErrorCode[FD_CONNECT_BIT as usize]);
        }
        if net.lNetworkEvents & FD_CLOSE.cast_signed() != 0 {
            state.closed = true;
            let code = net.iErrorCode[FD_CLOSE_BIT as usize];
            if code != 0 && state.connect_error.is_none() {
                state.connect_error = Some(code);
            }
        }
    }

    pub(super) fn poll_events(&self, asked: i16) -> i16 {
        self.drain_events();
        let state = lock_state(self);
        if state.connecting {
            return 0;
        }
        if let Some(code) = state.connect_error.filter(|&c| c != 0) {
            let _ = code;
            return BROKEN;
        }
        let mut level = poll_level(self.sock.raw(), asked);
        if state.connect_error == Some(0) && asked & WRITABLE != 0 {
            level |= WRITABLE;
        }
        if state.closed && level == 0 {
            return if asked & READABLE != 0 { READABLE | BROKEN } else { BROKEN };
        }
        level
    }

    fn begin_connect(&self, addr: *const SOCKADDR, len: i32) -> io::Result<()> {
        // UNSAFE(std has no nonblocking connect over raw socket with WSAEventSelect attached)
        // SAFETY: addr points to len initialized sockaddr bytes for the live socket.
        if unsafe { wsa_connect(self.sock.raw(), addr, len) } == 0 {
            let mut state = lock_state(self);
            state.connecting = false;
            state.connect_error = Some(0);
            return Ok(());
        }
        let error = wsa_error();
        if error.raw_os_error() == Some(WSAEWOULDBLOCK) {
            return Ok(());
        }
        Err(error)
    }

    pub(super) fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = i32::try_from(buf.len()).unwrap_or(i32::MAX);
        // UNSAFE(std has no raw nonblocking recv wrapper)
        // SAFETY: buf is writable for len bytes and sock is live.
        let n = unsafe { wsa_recv(self.sock.raw(), buf.as_mut_ptr(), len, 0) };
        if n == SOCKET_ERROR {
            let error = wsa_error();
            return if error.raw_os_error() == Some(WSAEWOULDBLOCK) {
                Err(crate::host::c_error(libc::EAGAIN))
            } else {
                Err(error)
            };
        }
        Ok(usize::try_from(n).unwrap_or(0))
    }

    pub(super) fn send(&self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = i32::try_from(buf.len()).unwrap_or(i32::MAX);
        // UNSAFE(std has no raw nonblocking send wrapper)
        // SAFETY: buf is readable for len bytes and sock is live.
        let n = unsafe { wsa_send(self.sock.raw(), buf.as_ptr(), len, 0) };
        if n == SOCKET_ERROR {
            let error = wsa_error();
            return if error.raw_os_error() == Some(WSAEWOULDBLOCK) { Ok(0) } else { Err(error) };
        }
        Ok(usize::try_from(n).unwrap_or(0))
    }

    fn accept(&self) -> io::Result<(OwnedSocket, Option<Address>)> {
        let mut storage = SOCKADDR_STORAGE::default();
        let mut len = i32::try_from(size_of::<SOCKADDR_STORAGE>()).expect("SOCKADDR_STORAGE fits i32");
        // UNSAFE(std has no raw nonblocking accept wrapper for AF_UNIX and TCP)
        // SAFETY: storage is writable for len bytes and sock is a live listening socket.
        let accepted = unsafe { wsa_accept(self.sock.raw(), (&raw mut storage).cast::<SOCKADDR>(), &raw mut len) };
        if accepted == INVALID_SOCKET {
            let error = wsa_error();
            return if error.raw_os_error() == Some(WSAEWOULDBLOCK) {
                Err(crate::host::c_error(libc::EAGAIN))
            } else {
                Err(error)
            };
        }
        clear_inherit(accepted);
        Ok((OwnedSocket(accepted), decode_sockaddr(&storage, len)))
    }

    fn shutdown_write(&self) {
        // UNSAFE(std has no raw socket shutdown wrapper)
        // SAFETY: sock is a live socket handle.
        unsafe { wsa_shutdown(self.sock.raw(), SD_SEND) };
    }

    fn address(&self, local: bool) -> io::Result<Option<Address>> {
        let mut storage = SOCKADDR_STORAGE::default();
        let mut len = i32::try_from(size_of::<SOCKADDR_STORAGE>()).expect("SOCKADDR_STORAGE fits i32");
        // UNSAFE(std has no getsockname/getpeername wrapper for AF_UNIX or raw sockets)
        // SAFETY: storage is writable for len bytes and sock is live.
        let rc = unsafe {
            if local {
                getsockname(self.sock.raw(), (&raw mut storage).cast::<SOCKADDR>(), &raw mut len)
            } else {
                getpeername(self.sock.raw(), (&raw mut storage).cast::<SOCKADDR>(), &raw mut len)
            }
        };
        if rc == SOCKET_ERROR {
            return Err(wsa_error());
        }
        Ok(decode_sockaddr(&storage, len))
    }

    fn take_error(&self) -> i32 {
        self.drain_events();
        if let Some(code) = lock_state(self).connect_error.take() {
            return if code == 0 {
                0
            } else {
                let err = io::Error::from_raw_os_error(code);
                crate::host::c_number(&err).unwrap_or(libc::ECONNREFUSED)
            };
        }
        let mut code = 0i32;
        let mut len = i32::try_from(size_of::<i32>()).expect("i32 fits i32");
        // UNSAFE(std has no getsockopt(SO_ERROR) wrapper)
        // SAFETY: code is writable for len bytes and sock is live.
        if unsafe { getsockopt(self.sock.raw(), SOL_SOCKET, SO_ERROR, (&raw mut code).cast::<u8>(), &raw mut len) } == SOCKET_ERROR {
            return crate::host::c_number(&wsa_error()).unwrap_or(libc::EIO);
        }
        if code == 0 {
            0
        } else {
            let err = io::Error::from_raw_os_error(code);
            crate::host::c_number(&err).unwrap_or(libc::ECONNREFUSED)
        }
    }
}

use std::os::windows::io::AsRawHandle;

fn register_owned(sock: OwnedSocket, connecting: bool) -> io::Result<(SourceKey, Arc<Entry>)> {
    let (port, id) = super::registry::next_socket_slot()?;
    let entry = Entry::new(sock, connecting, port, id)?;
    let key = super::registry::insert_socket(id, Arc::clone(&entry))?;
    Ok((key, entry))
}

/// Register a `TcpListener` in the wait registry.
pub(crate) fn add_tcp_listener(listener: TcpListener) -> io::Result<SourceKey> {
    let raw = SOCKET::try_from(listener.into_raw_socket()).map_err(|_| crate::host::c_error(libc::EINVAL))?;
    clear_inherit(raw);
    register_owned(OwnedSocket(raw), false).map(|(key, _)| key)
}

/// Register a `TcpStream` in the wait registry.
pub(crate) fn add_tcp_stream(stream: TcpStream) -> io::Result<SourceKey> {
    let raw = SOCKET::try_from(stream.into_raw_socket()).map_err(|_| crate::host::c_error(libc::EINVAL))?;
    clear_inherit(raw);
    register_owned(OwnedSocket(raw), false).map(|(key, _)| key)
}

/// Bind and listen on an `AF_UNIX` local socket and register it.
pub(crate) fn listen_local(path: &Path) -> io::Result<SourceKey> {
    let (addr, len) = local_sockaddr(path)?;
    let sock = create_socket(i32::from(AF_UNIX))?;
    // UNSAFE(std has no AF_UNIX bind on Windows)
    // SAFETY: addr holds len initialized SockAddrUn bytes and sock is live.
    if unsafe { wsa_bind(sock.raw(), (&raw const addr).cast::<SOCKADDR>(), len) } == SOCKET_ERROR {
        return Err(wsa_error());
    }
    // UNSAFE(std has no AF_UNIX listen on Windows)
    // SAFETY: sock is bound and live.
    if unsafe { wsa_listen(sock.raw(), SOMAXCONN.cast_signed()) } == SOCKET_ERROR {
        return Err(wsa_error());
    }
    register_owned(sock, false).map(|(key, _)| key)
}

/// Follow symlinks and Windows `romacs-route\n<target>\n` pointer files up to 4 hops.
fn resolve_unix_connect_path(path: &Path) -> Cow<'_, Path> {
    let mut cur = path.to_path_buf();
    let mut changed = false;
    for _ in 0..4 {
        let Ok(meta) = std::fs::symlink_metadata(&cur) else { break };
        if meta.file_type().is_symlink() {
            let Ok(link) = std::fs::read_link(&cur) else { break };
            cur = if link.is_absolute() { link } else { cur.parent().map_or(link.clone(), |p| p.join(&link)) };
            changed = true;
            continue;
        }
        if meta.is_dir() || std::os::windows::fs::MetadataExt::file_size(&meta) > 4096 { break; }
        let Ok(bytes) = std::fs::read(&cur) else { break };
        let Some(rest) = bytes.strip_prefix(b"romacs-route\n") else { break };
        let Some(line) = rest.split(|&b| b == b'\n').next() else { break };
        let Ok(target) = std::str::from_utf8(line) else { break };
        let target = target.trim_end_matches('\r');
        if target.is_empty() { break; }
        cur = std::path::PathBuf::from(target);
        changed = true;
    }
    if changed { Cow::Owned(cur) } else { Cow::Borrowed(path) }
}

/// Connect to an `AF_UNIX` local socket and register it.
pub(crate) fn connect_local(path: &Path) -> io::Result<SourceKey> {
    let resolved = resolve_unix_connect_path(path);
    let (addr, len) = local_sockaddr(&resolved)?;
    let sock = create_socket(i32::from(AF_UNIX))?;
    // UNSAFE(std has no AF_UNIX connect on Windows)
    // SAFETY: addr holds len initialized SockAddrUn bytes and sock is live.
    if unsafe { wsa_connect(sock.raw(), (&raw const addr).cast::<SOCKADDR>(), len) } == SOCKET_ERROR {
        return Err(wsa_error());
    }
    register_owned(sock, false).map(|(key, _)| key)
}

/// Start a nonblocking `AF_UNIX` connect with `WSAEventSelect` attached first.
pub(crate) fn connect_local_nonblocking(path: &Path) -> io::Result<SourceKey> {
    let resolved = resolve_unix_connect_path(path);
    let (addr, len) = local_sockaddr(&resolved)?;
    let sock = create_socket(i32::from(AF_UNIX))?;
    let (key, entry) = register_owned(sock, true)?;
    if let Err(error) = entry.begin_connect((&raw const addr).cast::<SOCKADDR>(), len) {
        super::registry::close(key);
        return Err(error);
    }
    Ok(key)
}

/// Start a nonblocking TCP connect with `WSAEventSelect` attached first.
pub(crate) fn connect_inet_nonblocking(addr: SocketAddr) -> io::Result<SourceKey> {
    let af = if addr.is_ipv6() { AF_INET6 } else { AF_INET };
    let (storage, len) = inet_sockaddr(addr);
    let sock = create_socket(i32::from(af))?;
    let (key, entry) = register_owned(sock, true)?;
    if let Err(error) = entry.begin_connect((&raw const storage).cast::<SOCKADDR>(), len) {
        super::registry::close(key);
        return Err(error);
    }
    Ok(key)
}

/// Share KEY's socket in a new registry slot (used for `infd`/`outfd` splitting).
pub(crate) fn dup_socket(key: SourceKey) -> io::Result<SourceKey> {
    let entry = super::registry::socket_entry(key)
        .ok_or_else(|| crate::host::unavailable("Duplicating a wait source is"))?;
    super::registry::insert_socket(entry.id, entry)
}

/// Accept a connection on listening socket KEY and register the new socket.
pub(crate) fn accept_socket(key: SourceKey) -> io::Result<(SourceKey, Option<Address>)> {
    let entry = super::registry::socket_entry(key).ok_or_else(|| crate::host::c_error(libc::EBADF))?;
    let (accepted, remote) = entry.accept()?;
    let (accepted_key, _) = register_owned(accepted, false)?;
    Ok((accepted_key, remote))
}

/// Query local or peer address of socket KEY.
pub(crate) fn socket_address(key: SourceKey, local: bool) -> io::Result<Option<Address>> {
    super::registry::socket_entry(key)
        .ok_or_else(|| crate::host::c_error(libc::EBADF))?
        .address(local)
}

/// Consume and return the C errno for socket KEY's pending connect or `SO_ERROR`.
pub(crate) fn socket_error(key: SourceKey) -> i32 {
    super::registry::socket_entry(key).map_or(libc::EBADF, |entry| entry.take_error())
}

/// Shut down the write half of socket KEY (`SD_SEND`).
pub(crate) fn shutdown_write(key: SourceKey) {
    if let Some(entry) = super::registry::socket_entry(key) {
        entry.shutdown_write();
    }
}

#[cfg(test)]
#[path = "socket_tests.rs"]
mod tests;
