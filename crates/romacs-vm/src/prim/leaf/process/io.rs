//! Process output decoding and the Lisp side of channel I/O.
use super::{Fault, Leaf, Out, Result, Slot, Value, Vm, Writer, sp};
use super::super::coding_safe;
use std::os::fd::AsFd;

impl Leaf<'_> {
    /// `read_process_output`'s read and decode: (NBYTES . TEXT), NBYTES < 0
    /// with TEXT the errno when the read failed, NBYTES = 0 at end of file.
    pub(crate) fn process_read(&mut self, proc: Value) -> Out {
        let mut buf = std::mem::take(&mut self.vm.subprocesses.read_buffer);
        let out = self.process_read_into(proc, &mut buf);
        self.vm.subprocesses.read_buffer = buf;
        out
    }

    /// `process_read` through BUF, whose contents and length mean nothing
    /// before or after: the carryover, then at most READMAX bytes read.
    fn process_read_into(&mut self, proc: Value, buf: &mut Vec<u8>) -> Out {
        let readmax = self.process(proc)?.readmax;
        let Some(channel) = self.channel_mut(proc) else { return Ok(self.cons(Value::expect_fixnum(-1), Value::expect_fixnum(libc::EBADF))) };
        let bytes = match channel.read_output(buf, readmax) {
            Ok(bytes) => bytes,
            Err(error) => {
                let errno = error.raw_os_error().unwrap_or(libc::EIO);
                return Ok(self.cons(Value::expect_fixnum(-1), Value::expect_fixnum(errno)));
            }
        };
        let carried = channel.carryover.len();
        let nbytes = bytes.len() - carried;
        if let Some((delivered, frames)) = channel.frame_output(&bytes[carried..]) {
            self.process_mut(proc).nbytes_read += nbytes as u64;
            let list = self.frames_list(proc, frames)?;
            let delivered = Value::integer(delivered).map_err(Fault::Error)?;
            return Ok(self.cons(delivered, list));
        }
        channel.carryover.clear();
        if nbytes == 0 {
            if channel.last_block {
                return Ok(self.cons(Value::expect_fixnum(0), Value::NIL));
            }
            channel.last_block = true;
        }
        let last = channel.last_block;
        self.process_mut(proc).nbytes_read += nbytes as u64;
        let text = self.process_decode(proc, bytes, last)?;
        Ok(self.cons(Value::expect_fixnum(bytes.len()), text))
    }
    /// `decode_coding_c_string` into a string with PROC's decoding coding
    /// system, holding as carryover unless LAST an incomplete UTF-8 tail or
    /// the CR a DOS end of line may continue; then
    /// `read_process_output_set_last_coding_system`.
    fn process_decode(&mut self, proc: Value, bytes: &[u8], last: bool) -> Out {
        let process = self.process(proc)?;
        let decoder = process.get(Slot::Decoder);
        let coding = if decoder == Value::NIL { process.get(Slot::Decode) } else { decoder };
        let state = self.channel(proc).map_or_else(sp::StreamDecodeState::default, |c| c.decode);
        let (text, sp) = self.decode_output_stream(bytes, coding, state, last)?;
        if let Some(ch) = self.channel_mut(proc) {
            ch.decode = sp.state;
            if sp.carryover > 0 { ch.carryover.extend_from_slice(&bytes[bytes.len() - sp.carryover..]); }
        }
        let last_used = self.intern("last-coding-system-used");
        let used = self.variable_value(last_used)?.unwrap_or(Value::NIL);
        // What detection found decodes the next read too.
        let writable = self.channel(proc).is_some_and(|c| c.outfd.is_some());
        let process = self.process_mut(proc);
        process.set(Slot::Decoder, used);
        if process.get(Slot::Decode) != used {
            process.set(Slot::Decode, used);
            if writable && process.get(Slot::Encode) == Value::NIL {
                process.set(Slot::Encode, used);
            }
        }
        Ok(text)
    }
    /// The error, without the coding system, that inserting TEXT at
    /// position AT of a multibyte buffer would signal (a five-byte
    /// character, text.rs `Unheld`), or None: the default filter's check
    /// before it changes the buffer. A string flagged UTF-8 is held without
    /// a scan.
    pub(crate) fn unheld_text(&self, text: Value, at: usize) -> Result<Option<String>> {
        if self.vm.string_flagged_utf8(text) {
            return Ok(None);
        }
        let view = self.vm.str_view(text).ok_or_else(|| Fault::Wrong("stringp", text))?;
        Ok(crate::text::check_held(view.bytes(), at).err())
    }

    /// `setup_process_coding_systems`: decode PROC's output with its decoding
    /// coding system, made raw-text (keeping its EOL) when the default filter
    /// inserts into a unibyte buffer, which takes the output as bytes. GNU
    /// skips a process without descriptors, whose decoder they index;
    /// PROC's own slot needs no descriptor, so a process is set up before
    /// it is spawned.
    pub(crate) fn setup_process_decoder(&mut self, proc: Value) -> Result<()> {
        let process = self.process(proc)?;
        let (coding, filter, buffer) = (process.get(Slot::Decode), process.get(Slot::Filter), process.get(Slot::Buffer));
        let unibyte = filter == self.intern("internal-default-process-filter")
            && self.buffer_state(buffer).is_some_and(|b| b.live)
            && { let multibyte = self.intern("enable-multibyte-characters"); self.buffer_local_read(multibyte, buffer)? == Value::NIL };
        let decoder = if unibyte {
            crate::prim::prims::write_coding::raw_text_coding_system(self, coding)?.map_err(|lazy| Fault::Wrong("coding-system-p", lazy))?
        } else {
            coding
        };
        self.process_mut(proc).set(Slot::Decoder, decoder);
        if let Some(ch) = self.channel_mut(proc) { ch.decode = sp::StreamDecodeState::default(); }
        Ok(())
    }
    pub(in crate::prim::leaf) fn coding_spec_checked(&mut self, coding: Value) -> Result<Value> {
        let coding = if coding == Value::NIL { self.intern("no-conversion") } else { coding };
        let spec = self.coding_spec(coding)?;
        if spec == Value::NIL {
            return Err(Fault::Wrong("coding-system-p", coding));
        }
        Ok(spec)
    }
    /// `decode_coding_c_string` of BYTES with CODING (nil: no-conversion),
    /// setting `last-coding-system-used`. `undecided` runs the coding
    /// owner's detection (`detect_coding`), as insert-file-contents does.
    pub(crate) fn decode_output(&mut self, bytes: &[u8], coding: Value) -> Out {
        self.decode_output_stream(bytes, coding, sp::StreamDecodeState::default(), true).map(|(v, _)| v)
    }
    fn decode_output_stream(&mut self, bytes: &[u8], coding: Value, state: sp::StreamDecodeState, last: bool) -> Result<(Value, coding_safe::StreamPass)> {
        let coding = if coding == Value::NIL { self.intern("no-conversion") } else { coding };
        let spec = self.coding_spec_checked(coding)?;
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        let kind = self.vector_get(attrs, Value::expect_fixnum(3))?;
        let eol = self.vector_get(spec, Value::expect_fixnum(2))?;
        let undecided = kind == self.intern("undecided");
        // Preserve both the coding owner's undecoded suffix and any UTF-8
        // or DOS prefix that must not be passed to detection yet.
        let mut keep = 0;
        if !last {
            if undecided || kind == self.intern("utf-8") { keep = coding_safe::incomplete_utf8_tail(bytes); }
            if keep == 0 && bytes.last() == Some(&b'\r') && eol == self.intern("dos") { keep = 1; }
        }
        let bytes = &bytes[..bytes.len() - keep];
        let last_used = self.intern("last-coding-system-used");
        let name = if undecided {
            if bytes.is_ascii() && !bytes.contains(&b'\r') {
                let text = self.make_string(bytes.to_vec(), true);
                self.store_variable(last_used, coding)?;
                return Ok((text, coding_safe::StreamPass { state, last, carryover: keep }));
            }
            if let Some(found) = self.coding_detected_system(spec, attrs, bytes)? {
                found
            } else {
                let suffix = if eol == self.intern("unix") { "-unix" } else if eol == self.intern("dos") { "-dos" } else if eol == self.intern("mac") { "-mac" } else { "" };
                self.intern(&format!("utf-8{suffix}"))
            }
        } else { coding };
        let (text, mut pass) = self.coding_decode_bytes_stream(bytes, name, state, last)?;
        pass.carryover += keep;
        Ok((text, pass))
    }
    /// `wait_reading_process_output`'s handling of a read of NREAD bytes
    /// (ERRNO when negative) from PROC's channel.
    pub(crate) fn process_read_done(&mut self, proc: Value, nread: i64, errno: i64) -> Result<()> {
        if nread > 0 || (nread < 0 && (errno == i64::from(libc::EAGAIN) || errno == i64::from(libc::EINTR))) {
            return Ok(());
        }
        let network = self.process_type_is(proc, "network") || self.process_type_is(proc, "serial");
        let pipe = self.process_type_is(proc, "pipe");
        let run = self.intern("run");
        if nread < 0 && errno == i64::from(libc::EIO) {
            self.set_process_reading(proc, false);
            if self.process(proc)?.pid == -2 {
                self.process_tick(proc);
                let failed = self.intern("failed");
                self.process_mut(proc).set(Slot::Status, failed);
            }
        } else if nread == 0 && !network && !pipe {
            self.set_process_reading(proc, false);
            self.remote_finish_if_eof(proc);
        } else {
            self.process_tick(proc);
            self.deactivate_process(proc);
            let pipe_eof = nread == 0 && pipe;
            let status = if pipe_eof { self.process_slot(proc, Slot::Status)? } else { self.update_status(proc)? };
            if status == run {
                let exit = self.intern("exit");
                let code = if pipe_eof { 0 } else { 256 };
                let status = self.list(&[exit, Value::expect_fixnum(code)]);
                self.process_mut(proc).set(Slot::Status, status);
            }
        }
        Ok(())
    }

    /// `send_process`'s writes of BYTES (nil: only the queue): t when all was
    /// written, a TLS session's records included, nil when the rest waits
    /// because the channel is full (`Channel::unwritten`), for WRITER to
    /// write.
    pub(crate) fn process_send(&mut self, proc: Value, bytes: Vec<u8>, writer: Writer) -> Out {
        let status = self.update_status(proc)?;
        let name = self.string_text(self.process(proc)?.get(Slot::Name))?;
        if status != self.intern("run") {
            let message = self.status_message(proc, status)?;
            let message = self.string_text(message)?;
            return Err(Fault::Error(format!("Process {name} not running: {message}")));
        }
        let Some(channel) = self.channel_mut(proc).filter(|c| c.outfd.is_some()) else {
            return Err(Fault::Error(format!("Output file descriptor of {name} is closed")));
        };
        match channel.send(bytes, writer) {
            Ok(done) => Ok(Value::from_bool(done)),
            Err(_) if channel.outfd.is_none() => Err(Fault::Error(format!("Process {name} no longer connected to pipe; closed it"))),
            Err(error) => Err(self.file_errno_value("Writing to process", &error, proc)),
        }
    }
    /// `Fprocess_send_eof`'s channel work, after the status check.
    pub(crate) fn process_send_eof(&mut self, proc: Value) -> Result<()> {
        if self.process(proc)?.pty_in {
            let eof = self.channel(proc).and_then(|c| c.outfd.as_ref()).map_or(4, |fd| sp::tty_eof_char(fd.as_fd()));
            self.process_send(proc, vec![eof], Writer::Waits)?;
            return Ok(());
        }
        let network = self.process_type_is(proc, "network");
        let null = self.open_null()?;
        // The peer sees the end of input: a shutdown for a network peer,
        // the old output end closed for any other.
        if let Some(channel) = self.channel_mut(proc) {
            if let Some(fd) = &channel.outfd
                && network
            {
                // HOST(escape): the peer sees the end of input (`process-send-eof`)
                let _ = rustix::net::shutdown(fd, rustix::net::Shutdown::Write);
            }
            channel.pending.clear();
            channel.outfd = Some(null);
        }
        Ok(())
    }
}

impl Vm {
    /// buffer.c `Fset_buffer_multibyte`'s last step: `setup_process_coding_systems`
    /// for BUFFER's process, if it has one.
    pub(crate) fn setup_buffer_process_decoder(&mut self, buffer: Value) -> std::result::Result<(), String> {
        let mut cx = Leaf::new(self);
        let process = cx.buffer_process(buffer);
        if process == Value::NIL { return Ok(()); }
        cx.setup_process_decoder(process).map_err(|fault| match fault {
            Fault::Error(text) => text,
            _ => "set-buffer-multibyte cannot set up its process's decoding".into(),
        })
    }
}
