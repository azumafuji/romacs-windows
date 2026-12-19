//! Descriptor interests, reads and writes for one process.
use super::endpoint::{Endpoint, Held, READABLE, WRITABLE, WaitSource};
use super::{dup, read, set_nonblocking, write};
use crate::framing::{Frame, Framer, Kind};
use std::io;

/// Why a descriptor is in `process_select`'s poll.
#[derive(Clone, Copy)]
pub(crate) enum Wake {
    Read,
    Write,
    /// A synchronous send's process can take more: its wait ends, for
    /// the send to write (`Writer::Send`).
    Writable,
    Connect,
    /// A non-blocking client's TLS handshake can go on.
    Handshake,
    Child,
}

/// Who writes a channel's output: a synchronous send while what it took
/// is unwritten, as GNU's `write_queue`, or else any wait.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Writer {
    /// Only a send: a send that left early, quit or thrown out of, leaves
    /// the rest for the next send to the process (romacs#427), and the
    /// send's own wait only ends once it can write (`Wake::Writable`).
    Send,
    /// Any wait, as the peer reads: what `romacs-process-send-nowait`
    /// leaves, and a TLS session's own records (`gnutls-bye`, a handshake's
    /// last flight) once no send holds the channel.
    #[default]
    Waits,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct StreamDecodeState { pub utf16_surrogate: u32, pub utf16_bom_checked: bool }

/// GNU's `open_fd[]` and infd/outfd for one process.
#[derive(Default)]
pub(crate) struct Channel {
    pub infd: Option<Endpoint>,
    pub outfd: Option<Endpoint>,
    /// `open_fd[SUBPROCESS_STDIN]`: a pipe process's unread input end.
    pub child_stdin: Option<Endpoint>,
    /// `open_fd[SUBPROCESS_STDOUT]`: write end lent to a child as stderr.
    pub child_stdout: Option<Endpoint>,
    /// A Linux pidfd: readable when the child exits (GNU's SIGCHLD wakeup).
    pub pidfd: Option<Endpoint>,
    /// The local child's PID and process group, zero for bridges and other non-children.
    pub pid: i32,
    /// GNU `decoding_buf`: undecoded bytes held over to the next read.
    pub carryover: Vec<u8>,
    /// Per-channel UTF-16 streaming decoder state across reads.
    pub decode: StreamDecodeState,
    /// GNU `write_queue`: bytes not yet written, taken as the peer reads.
    pub pending: std::collections::VecDeque<u8>,
    /// Who writes `pending` and the records behind it (`Channel::settle`).
    pub writer: Writer,
    /// `set-process-framing`: output split into frames before Lisp sees it.
    pub framer: Option<Framer>,
    /// `add_process_read_fd`: the wait polls `infd`.
    pub reading: bool,
    /// :nowait addresses still to try, next one last (`NON_BLOCKING_CONNECT_FD`).
    pub connecting: Option<Vec<std::net::SocketAddr>>,
    /// `CODING_MODE_LAST_BLOCK`: EOF was seen and the carryover flushed.
    pub last_block: bool,
    /// TLS session `gnutls-boot` started; reads/writes use it when READY.
    pub tls: Option<Box<crate::tls::Session>>,
    /// `gnutls-deinit` stage while no session is attached.
    pub tls_stage: u8,
    pub remote_proc: Option<(String, u64)>,
}

impl Channel {
    /// Whether output waits to be written: the queue, or the records a
    /// ready TLS session made of bytes it took and the socket has not.
    pub(crate) fn unwritten(&self) -> bool {
        !self.pending.is_empty()
            || self.tls.as_deref().is_some_and(|s| s.active && s.stage == crate::tls::stage::READY && s.wants_write())
    }
    /// A send's end, its writes made: whether all is written.  What is left
    /// waits for WRITER; once nothing is, any wait writes what comes next.
    pub(crate) fn settle(&mut self, writer: Writer) -> bool {
        let done = !self.unwritten();
        self.writer = if done { Writer::Waits } else { writer };
        done
    }

    /// The input descriptor has just one role at a time. Even an explicit
    /// read must finish the connect and handshake first.
    fn input_interest(&self, explicit: bool) -> Option<((WaitSource, i16), Wake)> {
        let fd = self.infd.as_ref()?.source();
        if self.connecting.is_some() {
            return Some(((fd, WRITABLE), Wake::Connect));
        }
        if let Some(tls) = self.tls.as_deref().filter(|s| s.active && s.stage == crate::tls::stage::HANDSHAKE_TRIED) {
            let out = if tls.wants_write() { WRITABLE } else { 0 };
            return Some(((fd, READABLE | out), Wake::Handshake));
        }
        (self.reading || explicit).then_some(((fd, READABLE), Wake::Read))
    }

    /// Only a synchronous sender can wake to drain its own queue.
    pub(crate) fn interests(&self, explicit: bool, sending: bool) -> impl Iterator<Item = ((WaitSource, i16), Wake)> + use<> {
        let output = self.outfd.as_ref().and_then(|fd| {
            let wake = if sending { Wake::Writable } else if self.writer == Writer::Waits { Wake::Write } else { return None };
            self.unwritten().then_some(((fd.source(), WRITABLE), wake))
        });
        let exit = self.pidfd.as_ref().map(|fd| ((fd.source(), READABLE), Wake::Child));
        [self.input_interest(explicit), output, exit].into_iter().flatten()
    }

    pub(crate) fn plaintext_pending(&mut self) -> bool {
        self.tls.as_deref_mut().is_some_and(|s| s.active && s.plaintext_pending())
    }

    /// The previous incomplete tail followed by at most READMAX new bytes.
    /// On a failed read the channel still owns the tail.
    pub(crate) fn read_output<'a>(&mut self, buf: &'a mut Vec<u8>, readmax: usize) -> io::Result<&'a [u8]> {
        let fd = self.infd.as_ref().ok_or_else(|| crate::host::c_error(libc::EBADF))?.lend();
        let carried = self.carryover.len();
        if buf.len() < carried + readmax {
            buf.resize(carried + readmax, 0);
        }
        buf[..carried].copy_from_slice(&self.carryover);
        let space = &mut buf[carried..carried + readmax];
        let count = match self.tls.as_deref_mut().filter(|s| s.active) {
            Some(session) => session.read(fd, space),
            None => read(fd, space),
        }?;
        Ok(&buf[..carried + count])
    }

    /// Hand incomplete input between the decoder and the framer. A limit
    /// change keeps the current frame and its parsing state.
    pub(crate) fn set_framing(&mut self, kind: Option<Kind>, limit: Option<usize>) {
        if let (Some(kind), Some(framer)) = (kind, self.framer.as_mut()) && framer.kind() == kind {
            framer.set_limit(limit);
            return;
        }
        let rest = if let Some(framer) = self.framer.take() {
            let mut rest = framer.into_rest();
            rest.append(&mut self.carryover);
            rest
        } else {
            std::mem::take(&mut self.carryover)
        };
        match kind {
            Some(kind) => self.framer = Some(Framer::with_rest(kind, limit, rest)),
            None => self.carryover = rest,
        }
    }

    /// The last, unterminated line still wakes the reader. At EOF count
    /// each frame as at least a byte, even an empty line or a skipped frame.
    pub(crate) fn frame_output(&mut self, bytes: &[u8]) -> Option<(usize, Vec<Frame>)> {
        let framer = self.framer.as_mut()?;
        let mut messages = Vec::new();
        if bytes.is_empty() && self.last_block { return Some((0, messages)); }
        framer.push(bytes, &mut messages);
        if !bytes.is_empty() { return Some((bytes.len(), messages)); }
        framer.finish(&mut messages);
        self.last_block = true;
        let count = messages.iter().map(|f| if let Frame::Bytes(b) = f { b.len().max(1) } else { 1 }).sum();
        Some((count, messages))
    }

    /// Take a sender's bytes, reusing their allocation on an empty queue.
    pub(crate) fn send(&mut self, bytes: Vec<u8>, writer: Writer) -> io::Result<bool> {
        if self.pending.is_empty() && !bytes.is_empty() {
            self.pending = bytes.into();
        } else {
            self.pending.extend(bytes);
        }
        self.process_flush()?;
        Ok(self.settle(writer))
    }

    /// Stop at backpressure. A broken pipe closes the output immediately.
    /// A wait has no caller to signal, so it closes on any write error.
    pub(crate) fn process_flush(&mut self) -> io::Result<()> {
        let Some(fd) = self.outfd.as_ref().map(Held::lend) else { return Ok(()) };
        let result = if let Some(session) = self.tls.as_deref_mut().filter(|s| s.active) {
            // The session keeps records the socket has yet to take. Before
            // READY the handshake has to finish before it can take bytes.
            session.flush(fd).and_then(|()| {
                if self.pending.is_empty() { return Ok(()); }
                let n = session.write(fd, self.pending.make_contiguous())?;
                self.pending.drain(..n);
                Ok(())
            })
        } else {
            while !self.pending.is_empty() {
                match write(fd, self.pending.as_slices().0) {
                    Ok(0) => break,
                    Ok(n) => { self.pending.drain(..n); }
                    Err(error) => {
                        if crate::host::c_number(&error) == Some(libc::EPIPE) { self.outfd = None; }
                        self.pending.clear();
                        return Err(error);
                    }
                }
            }
            return Ok(());
        };
        match result {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => { self.pending.clear(); Err(error) }
            Ok(()) => Ok(()),
        }
    }

    /// Both accepted and newly created stream sockets split a single
    /// nonblocking descriptor into independent read and write handles.
    pub(crate) fn socket(fd: Endpoint) -> io::Result<(Self, Option<super::Address>)> {
        set_nonblocking(fd.lend())?;
        let local = super::socket_address(fd.lend(), true).ok().flatten();
        let outfd = Some(dup(&fd)?);
        Ok((Self { outfd, infd: Some(fd), ..Self::default() }, local))
    }

    /// Finish a nonblocking connection. A retry swaps in both new
    /// descriptors together and leaves the remaining addresses pending.
    pub(crate) fn connect_poll(&mut self) -> Option<(i32, Option<super::Address>, Option<super::Address>)> {
        let fd = self.infd.as_ref()?.lend();
        let mut errno = super::socket_error(fd);
        let mut rest = self.connecting.take()?;
        while errno != 0 && let Some(next) = rest.pop() {
            match crate::host::connect_nonblocking(next).and_then(|fd| Ok((dup(&fd)?, fd))) {
                Ok((outfd, infd)) => {
                    self.infd = Some(infd);
                    self.outfd = Some(outfd);
                    self.connecting = Some(rest);
                    return None;
                }
                Err(error) => errno = crate::host::c_number(&error).unwrap_or(libc::ECONNREFUSED),
            }
        }
        let address = |local| if errno == 0 { super::socket_address(fd, local).ok().flatten() } else { None };
        Some((errno, address(false), address(true)))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Channel, Frame, Kind, Wake, Writer};
    use crate::subprocess as sp;
    use std::os::fd::AsFd;

    #[test]
    fn interrupted_send_and_partial_input_stay_with_their_owners() -> std::io::Result<()> {
        let (mut channel, child) = Channel::child_pipes(None, None, None)?;
        channel.pending.push_back(b'x');
        assert!(!channel.settle(Writer::Send));
        assert_eq!(channel.interests(false, false).count(), 0);
        let mut interests = channel.interests(true, true);
        assert!(matches!(interests.next(), Some(((_, libc::POLLIN), Wake::Read))));
        assert!(matches!(interests.next(), Some(((_, libc::POLLOUT), Wake::Writable))));
        channel.process_flush()?;
        assert!(channel.settle(Writer::Send));
        assert_eq!(channel.interests(false, true).count(), 0);

        channel.carryover.push(0xce);
        let mut buf = Vec::new();
        let partial = channel.read_output(&mut buf, 1);
        assert!(partial.is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock));
        assert_eq!(sp::write(child.stdout.as_fd(), &[0xbb])?, 1);
        assert_eq!(channel.read_output(&mut buf, 1)?, "λ".as_bytes());
        Ok(())
    }

    #[test]
    fn framing_transfers_the_partial_line_and_delivers_it_once_at_eof() {
        let mut channel = Channel { carryover: b"one".to_vec(), ..Channel::default() };
        channel.set_framing(Some(Kind::Lines), None);
        assert_eq!(channel.frame_output(b" two"), Some((4, vec![])));
        channel.set_framing(None, None);
        assert_eq!(channel.carryover, b"one two");
        channel.set_framing(Some(Kind::Lines), Some(7));
        assert_eq!(channel.frame_output(b""), Some((7, vec![Frame::Bytes(b"one two".to_vec())])));
        assert_eq!(channel.frame_output(b""), Some((0, vec![])));
    }
}
