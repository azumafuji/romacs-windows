//! Stream socket creation and the Lisp forms returned by process select.
use super::{Channel, Fault, Held, Leaf, Out, Slot, Value, sp};
use crate::host;
use crate::subprocess::Address;
use crate::subprocess::endpoint::Endpoint;
use std::io;
// HOST(use-host): Only the address values returned by the host's resolvers.
use std::net::{IpAddr, SocketAddr};

/// What make-network-process listens on or connects to.
pub(crate) enum Target {
    /// HOST:PORT, in one Internet family (Some(true) for IPv6) or either.
    Inet { host: String, port: u16, family: Option<bool> },
    /// A local (Unix domain) socket's path.
    Local(Vec<u8>),
}

/// The connected (or attempted) peer and the remaining addresses in
/// reverse order, for `Channel::connect_poll` to pop on retry.
struct Socket {
    fd: Endpoint,
    remote: Option<Address>,
    rest: Vec<SocketAddr>,
}

enum OpenError {
    Name(String),
    Bind(io::Error),
    Unresolved,
    Failed(io::Error),
}

fn wrap_listener(listener: std::net::TcpListener) -> io::Result<Endpoint> {
    #[cfg(unix)]
    { Ok(std::os::fd::OwnedFd::from(listener)) }
    #[cfg(windows)]
    { host::proc_windows::add_tcp_listener(listener).map(|k| Endpoint::Source(crate::subprocess::endpoint::Registration(k))) }
}

fn wrap_stream(stream: std::net::TcpStream) -> io::Result<Endpoint> {
    #[cfg(unix)]
    { Ok(std::os::fd::OwnedFd::from(stream)) }
    #[cfg(windows)]
    { host::proc_windows::add_tcp_stream(stream).map(|k| Endpoint::Source(crate::subprocess::endpoint::Registration(k))) }
}

impl Target {
    fn open(self, server: bool, nowait: bool) -> Result<Socket, OpenError> {
        match self {
            Self::Local(path) => local_socket(path, server, nowait),
            Self::Inet { host, port, family } => {
                let mut addrs = host::resolve(&host, port).map_err(|_| OpenError::Unresolved)?;
                if let Some(v6) = family { addrs.retain(|a| a.is_ipv6() == v6); }
                addrs.reverse();
                let mut last = OpenError::Unresolved;
                while let Some(addr) = addrs.pop() {
                    let result = if server {
                        host::listen(addr).and_then(wrap_listener).map(|fd| (fd, None))
                    } else if nowait {
                        host::connect_nonblocking(addr).map(|fd| (fd, Some(Address::Inet(addr))))
                    } else {
                        host::connect(addr).and_then(|s| {
                            let fd = wrap_stream(s)?;
                            let peer = sp::socket_address(fd.lend(), false)?
                                .ok_or_else(|| host::c_error(libc::ENOTCONN))?;
                            Ok((fd, Some(peer)))
                        })
                    };
                    match result {
                        Ok((fd, remote)) => return Ok(Socket { fd, remote, rest: addrs }),
                        Err(error) => last = OpenError::Failed(error),
                    }
                }
                Err(last)
            }
        }
    }
}

fn local_socket(path: Vec<u8>, server: bool, nowait: bool) -> Result<Socket, OpenError> {
    use host::LOCAL_SOCKET_PATH_MAX;
    #[cfg(unix)]
    let file_buf = {
        use std::os::unix::ffi::OsStrExt;
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&path))
    };
    #[cfg(windows)]
    let file_buf = host::file_path(path.clone()).map_err(OpenError::Failed)?;
    let file = file_buf.as_path();
    #[cfg(unix)]
    let path_len = path.len();
    #[cfg(windows)]
    let path_len = file.to_str().map_or(LOCAL_SOCKET_PATH_MAX + 1, |s| host::proc_windows::strip_extended(s).len());
    if path_len > LOCAL_SOCKET_PATH_MAX {
        return Err(OpenError::Name(format!("Service name too long: {} ({path_len} bytes, maximum {LOCAL_SOCKET_PATH_MAX})",
                                           host::lisp_text(file.as_os_str()))));
    }
    let (fd, remote) = if server {
        let listener = host::listen_local(file).map_err(OpenError::Bind)?;
        #[cfg(unix)]
        let listener = Endpoint::from(listener);
        (listener, None)
    } else {
        let fd = if nowait {
            host::connect_local_nonblocking(file)
        } else {
            let stream = host::connect_local(file);
            #[cfg(unix)]
            let stream = stream.map(Endpoint::from);
            stream
        };
        (fd.map_err(OpenError::Failed)?, Some(Address::Local(path)))
    };
    Ok(Socket { fd, remote, rest: Vec::new() })
}

impl Leaf<'_> {
    /// The network half of make-network-process for a stream socket:
    /// listen (SERVER) or connect to TARGET. Returns (LOCAL REMOTE PORT),
    /// the addresses as `process-contact` holds them and the port a server
    /// got, or (failed . ERROR) for a :nowait connection that failed at
    /// once, ERROR the file error's data (GNU's status); signals GNU's
    /// file-error with CONTACT.
    pub(crate) fn process_network(&mut self, proc: Value, server: bool, nowait: bool, target: Target, contact: Value) -> Out {
        let Socket { fd, remote, rest } = match target.open(server, nowait) {
            Ok(socket) => socket,
            Err(OpenError::Name(message)) => return Err(Fault::Error(message)),
            Err(OpenError::Bind(e)) => return Err(self.file_errno("Cannot bind server socket", &e)),
            Err(OpenError::Unresolved) => {
                let message = self.string(if server { "make server process failed" } else { "make client process failed" });
                let text = self.string("Name or service not known");
                let tail = self.cons(text, contact);
                let data = self.cons(message, tail);
                return Err(Fault::Signal(self.intern("file-error"), data));
            }
            Err(OpenError::Failed(e)) if server => return Err(self.file_errno_data("make server process failed", &e, contact)),
            Err(OpenError::Failed(e)) => {
                let fault = self.file_errno_data("make client process failed", &e, contact);
                if nowait && let Fault::Signal(condition, data) = fault {
                    let failed = self.intern("failed");
                    let error = self.cons(condition, data);
                    return Ok(self.cons(failed, error));
                }
                return Err(fault);
            }
        };
        let (mut channel, local) = Channel::socket(fd).map_err(|e| self.file_errno("Setting socket", &e))?;
        let filter = self.process(proc)?.get(Slot::Filter);
        channel.reading = server || (filter != Value::TRUE && !nowait);
        channel.connecting = nowait.then_some(rest);
        self.attach_channel(proc, channel);
        let port = match local { Some(Address::Inet(addr)) => Value::expect_fixnum(addr.port()), _ => Value::NIL };
        let local = self.address_lisp(local);
        let remote = self.address_lisp(remote);
        Ok(self.list(&[local, remote, port]))
    }

    /// `conv_sockaddr_to_lisp`: [A B C D PORT] or [X1 ... X8 PORT].
    pub(crate) fn ip_address(&mut self, ip: IpAddr, port: u16) -> Value {
        let mut items = [Value::NIL; 9];
        let last = match ip {
            IpAddr::V4(ip) => { items[..4].copy_from_slice(&ip.octets().map(Value::expect_fixnum)); 4 }
            IpAddr::V6(ip) => { items[..8].copy_from_slice(&ip.segments().map(Value::expect_fixnum)); 8 }
        };
        items[last] = Value::expect_fixnum(port);
        self.vector(&items[..=last])
    }

    fn address_lisp(&mut self, address: Option<Address>) -> Value {
        match address {
            Some(Address::Inet(addr)) => self.ip_address(addr.ip(), addr.port()),
            Some(Address::Local(path)) => self.make_string(path, false),
            None => Value::NIL,
        }
    }

    /// (connect PROC ERRNO REMOTE LOCAL), or None during a retry.
    pub(super) fn process_connect_poll(&mut self, proc: Value) -> Option<Value> {
        let (errno, remote, local) = self.channel_mut(proc)?.connect_poll()?;
        let remote = self.address_lisp(remote);
        let local = self.address_lisp(local);
        let connect = self.intern("connect");
        Some(self.list(&[connect, proc, Value::expect_fixnum(errno), remote, local]))
    }

    /// `server_accept_connection`'s accept: nil when it would block,
    /// (error . ERRNO), or (CONNECTION HOST SERVICE REMOTE LOCAL SUFFIX),
    /// where CONNECTION is a channel handle for `romacs--process-attach`,
    /// HOST and SERVICE the peer's (t and nil for a local socket) and
    /// SUFFIX what the server's name gains for the connection's.
    pub(crate) fn process_accept(&mut self, server: Value) -> Out {
        let Some(accepted) = self.channel(server).and_then(|c| c.infd.as_ref()).map(|f| sp::accept(f.lend())) else { return Ok(Value::NIL) };
        let (fd, remote) = match accepted {
            Ok(accepted) => accepted,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(Value::NIL),
            Err(error) => {
                let error_symbol = self.intern("error");
                return Ok(self.cons(error_symbol, Value::expect_fixnum(crate::host::c_number(&error).unwrap_or(0))));
            }
        };
        let (channel, local) = Channel::socket(fd).map_err(|e| self.file_errno("Setting socket", &e))?;
        let serial = self.vm.subprocesses.insert(channel);
        self.vm.subprocesses.connect_counter += 1;
        let (host, service, suffix) = match &remote {
            Some(Address::Inet(SocketAddr::V4(addr))) => {
                let host = addr.ip().to_string();
                (self.string(&host), Value::expect_fixnum(addr.port()), format!(" <{addr}>"))
            }
            Some(Address::Inet(SocketAddr::V6(addr))) => {
                // GNU prints all eight groups, even for the loopback address.
                let host = addr.ip().segments().map(|s| format!("{s:x}")).join(":");
                (self.string(&host), Value::expect_fixnum(addr.port()), format!(" <[{host}]:{}>", addr.port()))
            }
            _ => (Value::TRUE, Value::NIL, format!(" <{}>", self.vm.subprocesses.connect_counter)),
        };
        let remote = self.address_lisp(remote);
        let local = self.address_lisp(local);
        let suffix = self.string(&suffix);
        Ok(self.list(&[Value::expect_fixnum(serial.cast_signed()), host, service, remote, local, suffix]))
    }
    /// Give PROC the accepted channel CONNECTION.
    pub(crate) fn process_attach(&mut self, proc: Value, connection: i64) -> Out {
        self.process(proc)?;
        let serial = u64::try_from(connection).map_err(|_| Fault::Error("invalid connection".into()))?;
        if self.vm.subprocesses.get(serial).is_none() {
            return Err(Fault::Error("invalid connection".into()));
        }
        self.deactivate_process(proc);
        self.process_mut(proc).serial = serial;
        let filter = self.process(proc)?.get(Slot::Filter);
        self.set_process_reading(proc, filter != Value::TRUE);
        Ok(proc)
    }
}
