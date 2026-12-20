//! Name resolution, TCP and Unix sockets, and the keeper connection.
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::path::Path;

/// Address family for [`lookup_addresses`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Any,
    V4,
    V6,
}

use super::blocking::blocking;
use super::record::gate;
#[cfg(unix)]
use super::{bytes, os, sys};

/// HOST:PORT's addresses, from the C library's resolver.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates address resolution
/// errors.
// HOST(block): asks the resolver, which can wait on a DNS server
pub fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    gate(|| format!("resolve {host}:{port}"))?;
    blocking("resolve", "block", || (host, port).to_socket_addrs().map(Iterator::collect))
}

/// NAME's IP addresses as the C library's resolver gives them, one for each
/// datagram socket address (GNU's `network-lookup-address-info`): FAMILY
/// is `AF_UNSPEC`, `AF_INET` or `AF_INET6`; NUMERIC treats NAME as a
/// numeric address (`AI_NUMERICHOST`), with no DNS.
///
/// # Errors
/// Returns the world build refusal, an embedded NUL diagnostic or the
/// resolver's `gai_strerror` message.
// HOST(block): asks the resolver, which can wait on a DNS server
#[cfg(unix)]
pub fn lookup_addresses(name: &str, family: Family, numeric: bool) -> Result<Vec<std::net::IpAddr>, String> {
    gate(|| format!("resolve {name}")).map_err(|e| e.to_string())?;
    let c_name = std::ffi::CString::new(name).map_err(|_| "Name contains a NUL".to_string())?;
    let af = match family {
        Family::Any => libc::AF_UNSPEC,
        Family::V4 => libc::AF_INET,
        Family::V6 => libc::AF_INET6,
    };
    blocking("getaddrinfo", "block", || sys::lookup_addresses(&c_name, af, numeric))
}

/// NAME's IP addresses of FAMILY as Windows's resolver gives them to std;
/// NUMERIC asks nobody.  Err is why there are none.
///
/// # Errors
/// Returns a message on world-build refusal, an invalid numeric address when
/// NUMERIC is set, a resolver error, or when no address matches FAMILY.
// HOST(block): asks the resolver, which can wait on a DNS server
#[cfg(windows)]
pub fn lookup_addresses(name: &str, family: Family, numeric: bool) -> Result<Vec<std::net::IpAddr>, String> {
    use std::net::{IpAddr, ToSocketAddrs};
    gate(|| format!("resolve {name}")).map_err(|e| e.to_string())?;
    let mut found: Vec<IpAddr> = if numeric {
        vec![name.parse().map_err(|_| "Not a numeric address".to_owned())?]
    } else {
        blocking("resolve", "block", || (name, 0).to_socket_addrs())
            .map_err(|e| e.to_string())?
            .map(|a| a.ip())
            .collect()
    };
    found.retain(|ip| match family {
        Family::V4 => ip.is_ipv4(),
        Family::V6 => ip.is_ipv6(),
        Family::Any => true,
    });
    if found.is_empty() { Err("No address of that family".into()) } else { Ok(found) }
}

/// Listen for TCP connections on ADDR.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates TCP listener creation
/// and bind errors.
// HOST(acquisition): a socket: a listener or a connection
pub fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
    gate(|| format!("listen {addr}"))?;
    TcpListener::bind(addr)
}

/// Open a blocking TCP connection to ADDR.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates TCP connection errors.
// HOST(acquisition): a socket: a listener or a connection
pub fn connect(addr: SocketAddr) -> io::Result<TcpStream> {
    gate(|| format!("connect {addr}"))?;
    TcpStream::connect(addr)
}

// sockaddr_un's sun_path holds the name and its NUL: 107 bytes of name on
// Linux, 103 on macOS.
#[cfg(unix)]
pub(crate) const LOCAL_SOCKET_PATH_MAX: usize =
    std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path) - 1;

/// A listening local (Unix domain) stream socket bound to PATH.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates socket creation and bind
/// errors, including a path already in use.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(unix)]
pub fn listen_local(path: &Path) -> io::Result<std::os::unix::net::UnixListener> {
    gate(|| format!("listen {}", bytes(path)))?;
    std::os::unix::net::UnixListener::bind(path)
}

/// Open a blocking Unix stream connection to PATH.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates local socket connection
/// errors.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(unix)]
pub fn connect_local(path: &Path) -> io::Result<std::os::unix::net::UnixStream> {
    gate(|| format!("connect {}", bytes(path)))?;
    std::os::unix::net::UnixStream::connect(path)
}

/// `connect_network_socket`'s nonblocking connect to the local socket PATH:
/// a close-on-exec stream socket, connected or (EINPROGRESS) connecting.
///
/// # Errors
/// A world build returns `EPERM`. A path over the socket limit gives
/// `ENAMETOOLONG`. Propagates address, socket and connect errors except
/// `EINPROGRESS` and `EINTR`.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(unix)]
pub fn connect_local_nonblocking(path: &Path) -> io::Result<OwnedFd> {
    gate(|| format!("connect {}", bytes(path)))?;
    if path.as_os_str().len() > LOCAL_SOCKET_PATH_MAX {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    let address = rustix::net::SocketAddrUnix::new(path).map_err(os)?;
    connect_in_progress(rustix::net::AddressFamily::UNIX, &address)
}

/// A close-on-exec, nonblocking stream socket of FAMILY to ADDRESS,
/// connected or (EINPROGRESS, or EINTR, which leaves a nonblocking connect
/// in progress) connecting.
#[cfg(unix)]
fn connect_in_progress(family: rustix::net::AddressFamily, address: &impl rustix::net::addr::SocketAddrArg) -> io::Result<OwnedFd> {
    let socket = super::platform::socket(family, rustix::net::SocketType::STREAM, true).map_err(os)?;
    match rustix::net::connect(&socket, address) {
        Ok(()) | Err(rustix::io::Errno::INPROGRESS | rustix::io::Errno::INTR) => Ok(socket),
        Err(error) => Err(os(error)),
    }
}

/// Accept on the listening socket LISTENER: the connection, close-on-exec,
/// and the peer's address, if the kernel names one.
///
/// # Errors
/// A refused effect or an error accepting or configuring the connection.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(unix)]
pub fn accept(listener: std::os::fd::BorrowedFd<'_>) -> io::Result<(OwnedFd, Option<rustix::net::SocketAddrAny>)> {
    gate(|| format!("accept on {}", std::os::fd::AsRawFd::as_raw_fd(&listener)))?;
    super::platform::accept(listener).map_err(os)
}

/// `connect_network_socket`'s nonblocking connect: a close-on-exec stream
/// socket to ADDR, connected or (EINPROGRESS) connecting.
///
/// # Errors
/// A world build returns `EPERM`. Propagates socket and connect errors except
/// `EINPROGRESS` and `EINTR`, which leave the connection pending.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(unix)]
pub fn connect_nonblocking(addr: SocketAddr) -> io::Result<OwnedFd> {
    gate(|| format!("connect {addr}"))?;
    let family = match addr { SocketAddr::V4(_) => rustix::net::AddressFamily::INET, SocketAddr::V6(_) => rustix::net::AddressFamily::INET6 };
    connect_in_progress(family, &addr)
}

#[cfg(windows)]
pub(crate) const LOCAL_SOCKET_PATH_MAX: usize = super::proc_windows::LOCAL_SOCKET_PATH_MAX;

/// A listening local (`AF_UNIX`) stream socket bound to PATH.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates socket creation and bind
/// errors.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(windows)]
pub fn listen_local(path: &std::path::Path) -> io::Result<crate::subprocess::endpoint::Endpoint> {
    use crate::subprocess::endpoint::{Endpoint, Registration};
    gate(|| format!("listen {}", super::bytes(path)))?;
    super::proc_windows::listen_local(path).map(|key| Endpoint::Source(Registration(key)))
}

/// Open a blocking local (`AF_UNIX`) stream connection to PATH.
///
/// # Errors
/// A world build returns `EPERM`. Otherwise propagates local socket connection
/// errors.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(windows)]
pub fn connect_local(path: &std::path::Path) -> io::Result<crate::subprocess::endpoint::Endpoint> {
    use crate::subprocess::endpoint::{Endpoint, Registration};
    gate(|| format!("connect {}", super::bytes(path)))?;
    super::proc_windows::connect_local(path).map(|key| Endpoint::Source(Registration(key)))
}

/// `connect_network_socket`'s nonblocking connect to the local socket PATH.
///
/// # Errors
/// A world build returns `EPERM`. A path over the socket limit gives
/// `ENAMETOOLONG`. Propagates address, socket and connect errors.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(windows)]
pub fn connect_local_nonblocking(path: &std::path::Path) -> io::Result<crate::subprocess::endpoint::Endpoint> {
    use crate::subprocess::endpoint::{Endpoint, Registration};
    gate(|| format!("connect {}", super::bytes(path)))?;
    super::proc_windows::connect_local_nonblocking(path).map(|key| Endpoint::Source(Registration(key)))
}

/// Accept on the listening socket LISTENER: the connection and the peer's address.
///
/// # Errors
/// A refused effect or an error accepting the connection.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(windows)]
pub(crate) fn accept(listener: crate::subprocess::endpoint::EndpointRef<'_>) -> io::Result<(crate::subprocess::endpoint::Endpoint, Option<crate::subprocess::Address>)> {
    use crate::subprocess::endpoint::{Endpoint, Registration};
    match listener {
        Endpoint::Source(source) => {
            gate(|| format!("accept on {}", source.0.slot()))?;
            super::proc_windows::accept_socket(source.0).map(|(key, addr)| (Endpoint::Source(Registration(key)), addr))
        }
        Endpoint::Handle(_) => Err(super::c_error(libc::EBADF)),
    }
}

/// `connect_network_socket`'s nonblocking connect to ADDR on Windows.
///
/// # Errors
/// A world build returns `EPERM`. Propagates socket and connect errors.
// HOST(acquisition): a socket: a listener or a connection
#[cfg(windows)]
pub fn connect_nonblocking(addr: SocketAddr) -> io::Result<crate::subprocess::endpoint::Endpoint> {
    use crate::subprocess::endpoint::{Endpoint, Registration};
    gate(|| format!("connect {addr}"))?;
    super::proc_windows::connect_inet_nonblocking(addr).map(|key| Endpoint::Source(Registration(key)))
}

// The keeper (crate romacs-keeper): the process that holds this session's
// kept descriptors and is its kept children's parent (`keeper.rs`).

/// Attach to the keeper listening at PATH, its handshake's waits ended by STOP.
///
/// # Errors
/// An effect a build did not perform, the keeper's own refusal, in words, or STOP.
// HOST(acquisition): a connection to the keeper
#[cfg(unix)]
pub fn keeper_attach(path: &Path, stop: &mut dyn FnMut() -> bool) -> Result<romacs_keeper::Client, romacs_keeper::client::WaitError> {
    gate(|| format!("keeper {}", bytes(path))).map_err(|e| e.to_string())?;
    romacs_keeper::Client::connect_with(path, vec![romacs_keeper::proto::class()], stop)
}

/// Link CLIENT to its keeper again, one try, after a wait broke the link.
///
/// # Errors
/// An effect a build did not perform, or no keeper of the same epoch there, in words.
// HOST(acquisition): a new connection to the keeper
#[cfg(unix)]
pub fn keeper_heal(client: &mut romacs_keeper::Client) -> Result<(), String> {
    gate(|| format!("keeper {}", bytes(client.path()))).map_err(|e| e.to_string())?;
    client.heal()
}

/// Find CLIENT's keeper again where it listens, after its exec in place.
///
/// # Errors
/// An effect a build did not perform, or no keeper of the same epoch there, in words.
// HOST(acquisition): a connection to the keeper
#[cfg(unix)]
pub fn keeper_reconnect(client: &mut romacs_keeper::Client) -> Result<(), String> {
    gate(|| format!("keeper {}", bytes(client.path()))).map_err(|e| e.to_string())?;
    client.reconnect()
}

/// Have CLIENT's keeper exec the binary at PROGRAM in place, and find it
/// again where it listens.
///
/// # Errors
/// An effect a build did not perform, the keeper's refusal of PROGRAM, or no keeper of the
/// same epoch after it, in words.
// HOST(acquisition): has the keeper exec in place, then reconnects to it (rule 1: acquisition first)
#[cfg(unix)]
pub fn keeper_exec(client: &mut romacs_keeper::Client, program: &Path) -> Result<(), String> {
    gate(|| format!("keeper {} exec {}", bytes(client.path()), bytes(program))).map_err(|e| e.to_string())?;
    client.exec(program)
}

#[cfg(all(test, unix))]
mod tests {
    use super::LOCAL_SOCKET_PATH_MAX;

    /// The longest local socket name is `sun_path`'s, less its NUL.
    #[test]
    fn a_local_socket_name_fits_sun_path() {
        assert_eq!(LOCAL_SOCKET_PATH_MAX, if cfg!(target_os = "macos") { 103 } else { 107 });
    }

    /// A local socket's name past `sun_path` is "Service name too long" to a
    /// server, a client and a client that does not wait alike; one that
    /// fits is bound and reached.
    #[test]
    fn a_local_socket_name_past_sun_path_is_too_long() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let name = |n: usize| { let d = dir.path().to_str().unwrap(); format!("{d}/{}", "a".repeat(n - d.len() - 1)) };
        let mut vm = crate::Vm::new();
        vm.install_lisp_prelude().unwrap();
        let mut made = |args: &str, path: &str| vm.eval_source(&format!(
            r#"(condition-case e (progn (make-network-process :name "t" :family 'local :noquery t {args} {path:?}) 'made)
                 (error (if (string-match "\\`Service name too long" (car (cdr e))) 'too-long e)))"#))
            .and_then(crate::Local::display).unwrap();
        let (fits, past) = (name(LOCAL_SOCKET_PATH_MAX), name(LOCAL_SOCKET_PATH_MAX + 1));
        for args in [":server t :service", ":service", ":nowait t :service", ":remote", ":nowait t :remote"] {
            assert_eq!(made(args, &past), "too-long", "{args}");
        }
        assert_eq!(made(":server t :service", &fits), "made");
        assert_eq!(made(":service", &fits), "made");
    }
}
