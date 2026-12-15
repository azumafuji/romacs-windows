//! What makes a process, a terminal, a pipe or a socket, and signals or ends
//! one: Unix's (`process.rs` holds what Lisp sees of them).
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use std::os::fd::{AsFd, OwnedFd};

impl Leaf<'_> {
    /// create_process: spawn ARGV (encoded strings) with ENV in DIR, wiring
    /// pipes or a pty per PROC's pty flags and STDERRPROC's pipe. A child
    /// takes its arguments as a vector here: Windows's verbatim shell line
    /// (the last argument) has no Unix counterpart.
    // SMELL(long-function): GNU's create_process, as it was before it moved here
    pub(crate) fn process_spawn(&mut self, proc: Value, argv: &[Vec<u8>], env: &[Vec<u8>], dir: &[u8], stderrproc: Value, _: bool) -> Out {
        let (pty_in, pty_out) = { let p = self.process(proc)?; (p.pty_in, p.pty_out) };
        let mut pty = None;
        if pty_in || pty_out {
            // allocate_pty failing leaves pipes for both directions.
            if let Ok((master, name)) = crate::host::allocate_pty() {
                let tty = crate::host::open_tty(&name).map_err(|e| self.file_errno("Opening pty", &e))?;
                pty = Some((master, tty, name));
            }
        }
        let (pty_in, pty_out) = if pty.is_some() { (pty_in, pty_out) } else { (false, false) };
        let mut channel = Channel::default();
        // The child's standard input and output, closed here once it has
        // them: a pipe's other end, or a duplicate of the pty's tty.
        let child_in = if let (true, Some((master, tty, _))) = (pty_in, &pty) {
            channel.outfd = Some(sp::dup(master).map_err(|e| self.file_errno("Creating pipe", &e))?);
            sp::dup(tty).map_err(|e| self.file_errno("Creating pipe", &e))?
        } else {
            let (read, write) = crate::host::pipe().map_err(|e| self.file_errno("Creating pipe", &e))?;
            channel.outfd = Some(write);
            read
        };
        let child_out = if let (true, Some((master, tty, _))) = (pty_out, &pty) {
            channel.infd = Some(sp::dup(master).map_err(|e| self.file_errno("Creating pipe", &e))?);
            sp::dup(tty).map_err(|e| self.file_errno("Creating pipe", &e))?
        } else {
            let (read, write) = crate::host::pipe().map_err(|e| self.file_errno("Creating pipe", &e))?;
            channel.infd = Some(read);
            write
        };
        // STDERRPROC's pipe takes the child's standard error, else its output.
        let child_err = if stderrproc == Value::NIL { None } else {
            self.channel_mut(stderrproc).and_then(|c| {
                c.outfd = None;
                c.child_stdin = None;
                c.child_stdout.as_ref().map(sp::dup)
            }).transpose().map_err(|e| self.file_errno("Creating pipe", &e))?
        };
        for fd in [&channel.infd, &channel.outfd].into_iter().flatten() {
            sp::set_nonblocking(fd.as_fd()).map_err(|e| self.file_errno("Creating pipe", &e))?;
        }
        if pty_out && let Some((_, tty, _)) = &pty {
            sp::child_setup_tty(tty.as_fd());
        }
        let run = self.sym("run");
        self.process_mut(proc).set(Slot::Status, run);
        let spawn = sp::Spawn {
            argv, env, dir, stdin: child_in.as_fd(), stdout: child_out.as_fd(),
            stderr: child_err.as_ref().map_or(child_out.as_fd(), |f| f.as_fd()), controlling_tty: pty_in,
        };
        let pid = sp::spawn(&spawn).map_err(|e| self.file_errno("Doing vfork", &e))?;
        drop((child_in, child_out, child_err));
        channel.pidfd = crate::host::pidfd_open(pid);
        channel.pid = pid;
        let filter = self.process(proc)?.get(Slot::Filter);
        let command = self.process(proc)?.get(Slot::Command);
        channel.reading = filter != Value::TRUE && command != Value::TRUE;
        if let Some((_, _, name)) = pty {
            let name = self.make_string(name, false);
            self.process_mut(proc).set(Slot::TtyName, name);
        }
        let p = self.process_mut(proc);
        p.pid = i64::from(pid);
        p.alive = true;
        p.pty_in = pty_in;
        p.pty_out = pty_out;
        self.attach_channel(proc, channel);
        if stderrproc != Value::NIL && let Some(c) = self.channel_mut(stderrproc) {
            c.child_stdout = None;
        }
        Ok(proc)
    }
    /// create_pty: a pty-only process (make-process without :command).
    pub(crate) fn process_pty_only(&mut self, proc: Value) -> Out {
        let (pty_in, pty_out) = { let p = self.process(proc)?; (p.pty_in, p.pty_out) };
        if (pty_in || pty_out) && let Ok((master, name)) = crate::host::allocate_pty() {
            let tty = crate::host::open_tty(&name).map_err(|e| self.file_errno("Opening pty", &e))?;
            sp::set_nonblocking(master.as_fd()).map_err(|e| self.file_errno("Opening pty", &e))?;
            let mut channel = Channel::default();
            channel.outfd = Some(sp::dup(&master).map_err(|e| self.file_errno("Opening pty", &e))?);
            channel.infd = Some(master);
            channel.child_stdin = Some(tty);
            channel.reading = self.process(proc)?.get(Slot::Filter) != Value::TRUE;
            let name = self.make_string(name, false);
            let run = self.sym("run");
            let p = self.process_mut(proc);
            p.pty_in = true;
            p.pty_out = true;
            p.set(Slot::Status, run);
            p.set(Slot::TtyName, name);
            self.attach_channel(proc, channel);
        }
        self.process_mut(proc).pid = -2;
        Ok(proc)
    }
    /// make-pipe-process's two pipes.
    pub(crate) fn process_pipe(&mut self, proc: Value) -> Out {
        let (stdin_read, outfd) = crate::host::pipe().map_err(|e| self.file_errno("Creating pipe", &e))?;
        let (infd, stdout_write) = crate::host::pipe().map_err(|e| self.file_errno("Creating pipe", &e))?;
        for fd in [&infd, &outfd] {
            sp::set_nonblocking(fd.as_fd()).map_err(|e| self.file_errno("Creating pipe", &e))?;
        }
        let channel = Channel { infd: Some(infd), outfd: Some(outfd), child_stdin: Some(stdin_read), child_stdout: Some(stdout_write), ..Channel::default() };
        self.attach_channel(proc, channel);
        Ok(proc)
    }
    /// process_send_signal. CURRENT_GROUP is nil, t or `lambda'. Returns t
    /// when SIGCONT made the status `run' (the caller runs status_notify).
    pub(crate) fn process_send_signal(&mut self, proc: Value, signo: i32, current_group: Value) -> Out {
        self.signal_target(proc)?;
        let (pid, pty_in) = { let p = self.process(proc)?; (p.pid as i32, p.pty_in) };
        let current_group = if pty_in { current_group } else { Value::NIL };
        let mut gid = pid;
        if current_group != Value::NIL {
            let terminal = self.channel(proc).and_then(|c| c.infd.as_ref()).map(|fd| {
                let modes = sp::terminal_modes(fd.as_fd());
                let code = |index| modes.as_ref().map_or(0, |t| t.special_codes[index]);
                let ch = match signo {
                    libc::SIGINT => Some(code(rustix::termios::SpecialCodeIndex::VINTR)),
                    libc::SIGQUIT => Some(code(rustix::termios::SpecialCodeIndex::VQUIT)),
                    libc::SIGTSTP => Some(code(rustix::termios::SpecialCodeIndex::VSUSP)),
                    _ => None,
                };
                (ch, sp::tty_pgrp(fd.as_fd()))
            });
            if let Some((ch, group)) = terminal {
                if let Some(ch) = ch.filter(|&c| c != 0xff && c != 0) {
                    self.process_send(proc, Some(vec![ch]))?;
                    return Ok(Value::NIL);
                }
                gid = group.unwrap_or(pid);
            }
            if current_group == self.intern("lambda") && gid == pid {
                return Ok(Value::NIL);
            }
        }
        let mut continued = Value::NIL;
        if signo == libc::SIGCONT {
            let run = self.sym("run");
            let p = self.process_mut(proc);
            p.raw_status = None;
            p.set(Slot::Status, run);
            self.process_tick(proc);
            continued = Value::TRUE;
        }
        if self.remote_try_signal(proc, signo)? { return Ok(continued); }
        if self.process(proc)?.alive {
            let _ = crate::host::kill(-gid, signo);
        }
        Ok(continued)
    }
    /// delete-process's kill of a real process.
    pub(crate) fn process_kill_for_delete(&mut self, proc: Value) -> Result<bool> {
        self.process_mut(proc).raw_status = None;
        let (alive, pid) = { let p = self.process(proc)?; (p.alive, p.pid as i32) };
        if alive {
            self.process_mut(proc).alive = false;
            if !self.remote_try_signal(proc, libc::SIGKILL)? {
                let _ = crate::host::kill(-pid, libc::SIGKILL);
                self.vm.subprocesses.deleted.push((pid, None));
            }
        }
        if !self.process_infd(proc) { return Ok(false); }
        let status = self.process(proc)?.get(Slot::Status);
        let symbol = self.pair(status).map_or(status, |(head, _)| head);
        if symbol != self.intern("signal") && symbol != self.intern("exit") {
            let signal = self.sym("signal");
            let status = self.list(&[signal, fixnum(libc::SIGKILL.into())]);
            self.process_mut(proc).set(Slot::Status, status);
        }
        self.process_tick(proc);
        Ok(true)
    }
    /// Fset_process_window_size.
    pub(crate) fn process_window_size(&mut self, proc: Value, height: u16, width: u16) -> Out {
        self.process(proc)?;
        if self.process_type_is(proc, "network") { return Ok(Value::NIL); }
        if let Some(res) = self.remote_try_window_size(proc, width, height)? { return Ok(res); }
        let size = rustix::termios::Winsize { ws_row: height, ws_col: width, ws_xpixel: 0, ws_ypixel: 0 };
        let set = match self.channel(proc).and_then(|c| c.infd.as_ref()) {
            // HOST(escape): a pty's window size, which the child sees (`set-process-window-size`)
            Some(fd) => rustix::termios::tcsetwinsize(fd, size),
            None => Err(rustix::io::Errno::BADF),
        };
        Ok(if set.is_ok() { Value::TRUE } else { Value::NIL })
    }

    /// The network half of make-network-process for a stream socket:
    /// listen (SERVER) or connect to TARGET. Returns (LOCAL REMOTE PORT),
    /// the addresses as `process-contact' holds them and the port a server
    /// got, or (failed . ERROR) for a :nowait connection that failed at
    /// once, ERROR the file error's data (GNU's status); signals GNU's
    /// file-error with CONTACT.
    pub(crate) fn process_network(&mut self, proc: Value, server: bool, nowait: bool, target: Target, contact: Value) -> Out {
        let socket = match target {
            Target::Local(path) => self.local_socket(server, nowait, &path, contact)?,
            Target::Inet { host, port, family } => self.inet_socket(server, nowait, &host, port, family, contact)?,
        };
        let (fd, remote, rest) = match socket {
            Made::Socket(fd, remote, rest) => (fd, remote, rest),
            Made::Failed(Fault::Signal(condition, data)) => {
                let failed = self.sym("failed");
                let error = self.cons(condition, data);
                return Ok(self.cons(failed, error));
            }
            Made::Failed(fault) => return Err(fault),
        };
        sp::set_nonblocking(fd.as_fd()).map_err(|e| self.file_errno("Setting socket", &e))?;
        let local = sp::socket_address(fd.as_fd(), true).ok().flatten();
        let mut channel = Channel::default();
        channel.outfd = Some(sp::dup(&fd).map_err(|e| self.file_errno("Setting socket", &e))?);
        channel.infd = Some(fd);
        let filter = self.process(proc)?.get(Slot::Filter);
        channel.reading = server || (filter != Value::TRUE && !nowait);
        if nowait {
            channel.connecting = Some(rest);
        }
        self.attach_channel(proc, channel);
        let port = match local {
            Some(sp::Address::V4(_, port) | sp::Address::V6(_, port)) => fixnum(port.into()),
            _ => Value::NIL,
        };
        let local = local.map_or(Value::NIL, |a| self.address_lisp(&a));
        let remote = remote.map_or(Value::NIL, |a| self.address_lisp(&a));
        Ok(self.list(&[local, remote, port]))
    }
    /// A local (Unix domain) socket at PATH: the socket, the remote address
    /// a client connects to, and no further addresses.
    fn local_socket(&mut self, server: bool, nowait: bool, path: &[u8], contact: Value) -> Result<Made> {
        use crate::host::LOCAL_SOCKET_PATH_MAX;
        use std::os::unix::ffi::OsStrExt;
        let file = std::path::Path::new(std::ffi::OsStr::from_bytes(path));
        if server && path.len() > LOCAL_SOCKET_PATH_MAX {
            return Err(Fault::Error(format!("Service name too long: {} ({} bytes, maximum {LOCAL_SOCKET_PATH_MAX})",
                                            file.display(), path.len())));
        }
        let remote = sp::Address::Local(path.to_vec());
        let result = if server {
            crate::host::listen_local(file).map(|l| (OwnedFd::from(l), None))
        } else if nowait {
            crate::host::connect_local_nonblocking(file).map(|fd| (fd, Some(remote)))
        } else {
            crate::host::connect_local(file).map(|s| (OwnedFd::from(s), Some(remote)))
        };
        match result {
            Ok((fd, remote)) => Ok(Made::Socket(fd, remote, Vec::new())),
            Err(error) if server => Err(self.file_errno("Cannot bind server socket", &error)),
            Err(error) => self.client_failed(nowait, &error, contact),
        }
    }
    /// An Internet socket listening on or connected to HOST:PORT in FAMILY
    /// (None: either): the socket, the address connected (or, for :nowait,
    /// tried) and the addresses left to try.
    fn inet_socket(&mut self, server: bool, nowait: bool, host: &str, port: u16, family: Option<bool>, contact: Value) -> Result<Made> {
        let addrs: Vec<std::net::SocketAddr> = match crate::host::resolve(host, port) {
            Ok(addrs) => addrs.into_iter().filter(|a| family.is_none_or(|v6| a.is_ipv6() == v6)).collect(),
            Err(_) => Vec::new(),
        };
        if addrs.is_empty() {
            let message = self.string(if server { "make server process failed" } else { "make client process failed" });
            let text = self.string("Name or service not known");
            let tail = self.cons(text, contact);
            let data = self.cons(message, tail);
            return Err(Fault::Signal(self.intern("file-error"), data));
        }
        let mut last_error = None;
        let mut addrs = addrs.into_iter();
        for addr in addrs.by_ref() {
            let result = if server {
                crate::host::listen(addr).map(|l| (OwnedFd::from(l), None))
            } else if nowait {
                // GNU's remote is the address tried; the peer is not known yet.
                crate::host::connect_nonblocking(addr).map(|fd| (fd, Some(inet_address(addr))))
            } else {
                crate::host::connect(addr)
                    .and_then(|s| { let peer = s.peer_addr()?; Ok((OwnedFd::from(s), Some(inet_address(peer)))) })
            };
            match result {
                Ok((fd, remote)) => return Ok(Made::Socket(fd, remote, addrs.collect())),
                Err(error) => last_error = Some(error),
            }
        }
        let error = last_error.expect("an address was tried");
        if server {
            return Err(self.file_errno_data("make server process failed", &error, contact));
        }
        self.client_failed(nowait, &error, contact)
    }
    /// A client connection that failed with ERROR: GNU's file error, which
    /// a :nowait connection takes as its `failed' status and another signals.
    fn client_failed(&mut self, nowait: bool, error: &std::io::Error, contact: Value) -> Result<Made> {
        let fault = self.file_errno_data("make client process failed", error, contact);
        if nowait { Ok(Made::Failed(fault)) } else { Err(fault) }
    }
    /// call_process's child: run ARGV synchronously with INFILE on stdin.
    /// OUTPUT is `pipe' (collect), `discard', or a file; ERROR is t (as
    /// output), nil (discard) or a file. With WAIT nil, record the child
    /// for reaping and return None; else its pid and the pipe its output
    /// comes from (OUTPUT `pipe'), for `call_process_wait'.
    /// Windows's verbatim shell line (the last argument) has no counterpart.
    #[expect(clippy::too_many_arguments, reason = "the call's own: Windows also takes its shell line")]
    pub(crate) fn call_process_spawn(&mut self, argv: &[Vec<u8>], env: &[Vec<u8>], dir: &[u8], infile: &[u8],
                                     output: CallOutput, error: CallOutput, wait: bool, _: bool) -> Result<Option<(i32, Option<OwnedFd>)>> {
        use std::os::unix::ffi::OsStrExt;
        let path = |b: &[u8]| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b));
        let input = crate::host::open_child_input(path(infile)).map_err(|e| {
            let name = self.make_string(infile.to_vec(), false);
            self.file_errno_value("Opening process input file", &e, name)
        })?;
        let open_out = |cx: &mut Self, spec: &CallOutput, what: &str| -> Result<Option<OwnedFd>> {
            Ok(match spec {
                CallOutput::Discard => Some(crate::host::open_output("/dev/null", crate::host::OpenOptions::new().write(true))
                    .map_err(|e| cx.file_errno("Opening null device", &e))?.into()),
                CallOutput::File(name) => Some(crate::host::open_output(path(name), crate::host::OpenOptions::new().write(true).create(true).truncate(true))
                    .map_err(|e| { let file = cx.make_string(name.clone(), false); cx.file_errno_value(what, &e, file) })?.into()),
                CallOutput::Pipe | CallOutput::Same => None,
            })
        };
        let mut reader = None;
        let out_fd = match open_out(self, &output, "Opening process output file")? {
            Some(fd) => fd,
            None => {
                let (read, write) = crate::host::pipe().map_err(|e| self.file_errno("Creating process pipe", &e))?;
                reader = Some(read);
                write
            }
        };
        let err_fd = match error {
            CallOutput::Same => None,
            ref spec => open_out(self, spec, "Cannot redirect stderr")?,
        };
        let spawn = sp::Spawn {
            argv, env, dir, stdin: input.as_fd(), stdout: out_fd.as_fd(),
            stderr: err_fd.as_ref().map_or(out_fd.as_fd(), |f| f.as_fd()), controlling_tty: false,
        };
        let pid = sp::spawn(&spawn).map_err(|e| self.file_errno("Doing vfork", &e))?;
        drop((input, out_fd, err_fd));
        if !wait {
            self.vm.subprocesses.deleted.push((pid, None));
            return Ok(None);
        }
        Ok(Some((pid, reader)))
    }
}

/// What making a socket came to: one, with its remote address (a client's)
/// and the addresses left to try, or the file error a :nowait connection
/// failed with at once, which is its status rather than a signal.
enum Made {
    Socket(OwnedFd, Option<sp::Address>, Vec<std::net::SocketAddr>),
    Failed(Fault),
}

fn inet_address(addr: std::net::SocketAddr) -> sp::Address {
    match addr.ip() {
        std::net::IpAddr::V4(ip) => sp::Address::V4(ip.octets(), addr.port()),
        std::net::IpAddr::V6(ip) => sp::Address::V6(ip.segments(), addr.port()),
    }
}
