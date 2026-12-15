//! GNU process.c and callproc.c state for prims/process.rs: process objects,
//! Vprocess_alist, channels, status conversion and output decoding. Nothing
//! here calls Lisp; lisp/vm/subprocess.el composes these with filters,
//! sentinels and timers.
use super::*;
use romacs_store::Bias;
use crate::annotations::Marker;
use crate::prim::Out;
use crate::subprocess::{self as sp, Channel, Process, Slot};
use crate::subprocess::endpoint::{Held, READABLE, WRITABLE, WaitSource};

#[cfg(unix)]
#[path = "process/make_unix.rs"]
mod make;
#[cfg(windows)]
#[path = "process/make_windows.rs"]
mod make;

type Result<T> = std::result::Result<T, Fault>;

/// Vprocess_alist: ((NAME . PROCESS) ...), newest first.
const ALIST: &str = crate::subprocess::PROCESS_ALIST;

fn fixnum(n: i64) -> Value {
    Value::integer(n).expect("process integer is a fixnum")
}

impl Leaf<'_> {
    fn process_if(&self, v: Value) -> Option<&Process> {
        match self.vm.object_if(v) {
            Some(data::Object::Process(p)) => Some(p),
            _ => None,
        }
    }
    /// CHECK_PROCESS, then the process.
    pub(crate) fn process(&self, v: Value) -> Result<&Process> {
        self.process_if(v).ok_or_else(|| Fault::Wrong("processp", v))
    }
    pub(super) fn process_mut(&mut self, v: Value) -> &mut Process {
        let index = v.index(0).expect("checked process") - 1;
        match self.vm.objects.entry_mut(index) {
            data::Object::Process(p) => p,
            _ => unreachable!("checked process"),
        }
    }
    pub(crate) fn processp(&self, v: Value) -> bool {
        self.process_if(v).is_some()
    }
    pub(crate) fn process_slot(&self, v: Value, slot: Slot) -> Out {
        Ok(self.process(v)?.get(slot))
    }
    pub(crate) fn set_process_slot(&mut self, v: Value, slot: Slot, value: Value) -> Out {
        self.process(v)?;
        self.process_mut(v).set(slot, value);
        Ok(value)
    }
    pub(super) fn channel(&self, v: Value) -> Option<&Channel> {
        let serial = self.process_if(v)?.serial;
        self.vm.subprocesses.get(serial)
    }
    pub(super) fn channel_mut(&mut self, v: Value) -> Option<&mut Channel> {
        let serial = self.process_if(v)?.serial;
        self.vm.subprocesses.get_mut(serial)
    }
    /// How many selects have found something ready.
    pub(crate) fn process_activity(&self) -> u64 {
        self.vm.subprocesses.activity
    }
    /// p->infd >= 0.
    pub(crate) fn process_infd(&self, v: Value) -> bool {
        self.process_read_fd(v).is_some()
    }
    /// The descriptor V's output is read from, if it has one.
    pub(crate) fn process_read_fd(&self, v: Value) -> Option<WaitSource> {
        self.channel(v)?.infd.as_ref().map(Held::source)
    }
    pub(super) fn sym(&mut self, name: &str) -> Value {
        self.intern(name)
    }
    pub(super) fn list(&mut self, items: &[Value]) -> Value {
        items.iter().rev().fold(Value::NIL, |tail, &v| self.cons(v, tail))
    }

    /// FOR_EACH_PROCESS: the processes of Vprocess_alist, in order.
    pub(crate) fn process_values(&mut self) -> Vec<Value> {
        let slot = self.vm.known_slot(crate::known::Known::ProcessAlist);
        let mut tail = match self.vm.var(slot) { Value::UNBOUND => Value::NIL, value => value };
        let mut out = Vec::new();
        while let Some((pair, rest)) = self.pair(tail) {
            if let Some((_, process)) = self.pair(pair) {
                out.push(process);
            }
            tail = rest;
        }
        out
    }
    pub(crate) fn process_list(&mut self) -> Value {
        let processes = self.process_values();
        self.list(&processes)
    }
    /// Fget_process on a string: (cdr (assoc NAME Vprocess_alist)).
    pub(crate) fn process_named(&mut self, name: Value) -> Result<Value> {
        let wanted = self.string_view(name)?;
        let mut tail = self.hidden_value(ALIST);
        while let Some((pair, rest)) = self.pair(tail) {
            if let Some((key, process)) = self.pair(pair)
                && self.string_view(key).is_ok_and(|k| k.bytes() == wanted.bytes())
            {
                return Ok(process);
            }
            tail = rest;
        }
        Ok(Value::NIL)
    }
    /// Fget_buffer_process: the first process of Vprocess_alist on BUFFER.
    pub(crate) fn buffer_process(&mut self, buffer: Value) -> Value {
        self.process_values().into_iter()
            .find(|&p| self.process_if(p).is_some_and(|p| p.get(Slot::Buffer) == buffer))
            .unwrap_or(Value::NIL)
    }

    /// make_process: a running process named NAME, made unique, with the
    /// default filter and sentinel, pushed onto Vprocess_alist.
    pub(crate) fn make_process(&mut self, name: Value) -> Out {
        let base = self.string_view(name)?;
        let mut unique = name;
        let mut i = 1;
        while self.process_named(unique)? != Value::NIL {
            let mut bytes = base.bytes().to_vec();
            bytes.extend_from_slice(format!("<{i}>").as_bytes());
            unique = self.make_string(bytes, base.is_multibyte());
            i += 1;
        }
        let readmax = {
            let symbol = self.intern("read-process-output-max");
            self.variable_value(symbol)?.and_then(|v| v.integer_value()).unwrap_or(65536)
        };
        let mut process = Process::new(0, readmax.clamp(1, i64::from(i32::MAX)) as usize);
        let mark = self.vm.allocate_object(data::Object::Marker(Box::new(Marker {
            buffer: Value::NIL, anchor: None, bias: Bias::Left, last_position: 0
        })));
        process.set(Slot::Name, unique);
        process.set(Slot::Status, self.sym("run"));
        process.set(Slot::Mark, mark);
        process.set(Slot::Filter, self.sym("internal-default-process-filter"));
        process.set(Slot::Sentinel, self.sym("internal-default-process-sentinel"));
        let value = self.vm.allocate_object(data::Object::Process(Box::new(process)));
        let pair = self.cons(unique, value);
        let alist = self.hidden_value(ALIST);
        let alist = self.cons(pair, alist);
        self.set_hidden_value(ALIST, alist);
        Ok(value)
    }
    /// remove_process: drop PROC from Vprocess_alist and deactivate it.
    pub(crate) fn remove_process(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        let mut kept = Vec::new();
        let mut tail = self.hidden_value(ALIST);
        let mut removed = false;
        while let Some((pair, rest)) = self.pair(tail) {
            if !removed && self.pair(pair).is_some_and(|(_, p)| p == proc) {
                removed = true;
            } else {
                kept.push(pair);
            }
            tail = rest;
        }
        let alist = self.list(&kept);
        self.set_hidden_value(ALIST, alist);
        self.deactivate_process(proc);
        Ok(Value::NIL)
    }
    /// deactivate_process: close every descriptor.
    pub(crate) fn deactivate_process(&mut self, proc: Value) {
        let serial = self.process_mut(proc).serial;
        self.vm.subprocesses.remove(serial);
        self.process_mut(proc).serial = 0;
    }
    #[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows makes a channel yet"))]
    pub(super) fn attach_channel(&mut self, proc: Value, channel: Channel) {
        let serial = self.vm.subprocesses.insert(channel);
        self.process_mut(proc).serial = serial;
    }

    /// The process `kind' predicates of GNU: NETCONN1_P, PIPECONN1_P ...
    fn process_type_is(&mut self, proc: Value, name: &str) -> bool {
        let wanted = self.intern(name);
        self.process_if(proc).is_some_and(|p| p.get(Slot::Type) == wanted)
    }
    pub(crate) fn connection_p(&mut self, proc: Value) -> bool {
        self.process_type_is(proc, "network") || self.process_type_is(proc, "serial") || self.process_type_is(proc, "pipe")
    }

    /// update_status.
    pub(crate) fn update_status(&mut self, proc: Value) {
        if let Some(raw) = self.process_mut(proc).raw_status.take() {
            let status = self.status_convert(raw);
            self.process_mut(proc).set(Slot::Status, status);
        }
    }
    /// status_convert.
    fn status_convert(&mut self, w: i32) -> Value {
        match sp::change(w) {
            sp::Change::Stopped(signal) => {
                let stop = self.sym("stop");
                self.list(&[stop, fixnum(signal.into())])
            }
            sp::Change::Exited(code) => {
                let exit = self.sym("exit");
                self.list(&[exit, fixnum(code.into())])
            }
            sp::Change::Signaled { signal: number, core } => {
                let signal = self.sym("signal");
                let core = if core { Value::TRUE } else { Value::NIL };
                let tail = self.cons(fixnum(number.into()), core);
                self.cons(signal, tail)
            }
            sp::Change::Unknown => self.sym("run"),
        }
    }
    /// decode_status: (SYMBOL CODE CORE).
    fn decode_status(&mut self, status: Value) -> (Value, Value, bool) {
        let mut l = status;
        if let Some((head, _)) = self.pair(l)
            && head == self.intern("connect")
        {
            l = head;
        }
        match self.pair(l) {
            None => (l, fixnum(0), false),
            Some((symbol, tail)) => {
                let (code, rest) = self.pair(tail).unwrap_or((Value::NIL, Value::NIL));
                (symbol, code, rest != Value::NIL)
            }
        }
    }
    /// status_message.
    pub(crate) fn status_message(&mut self, proc: Value) -> Out {
        let status = self.process(proc)?.get(Slot::Status);
        let (symbol, code, core) = self.decode_status(status);
        let name = self.symbol_name(symbol)?;
        let suffix = if core { " (core dumped)\n" } else { "\n" };
        let text = match name.as_str() {
            "signal" | "stop" => {
                let signal = code.integer_value().unwrap_or(0) as i32;
                let mut text = sp::signal_description(signal).unwrap_or_else(|| "unknown".into());
                if let Some(first) = text.chars().next() {
                    let lower: String = first.to_lowercase().collect();
                    text.replace_range(..first.len_utf8(), &lower);
                }
                // Decoded by locale-coding-system: multibyte.
                return Ok(self.make_string((text + suffix).into_bytes(), true));
            }
            "exit" => {
                let code = code.integer_value().unwrap_or(0);
                if self.process_type_is(proc, "network") {
                    if code == 0 { "deleted\n".into() } else { "connection broken by remote peer\n".into() }
                } else if code == 0 {
                    "finished\n".into()
                } else {
                    format!("exited abnormally with code {code}{suffix}")
                }
            }
            "failed" => {
                // Fformat's %s of CODE: an errno, or a creation failure's error data.
                let printed = self.print_string(code, false, Value::NIL, Value::NIL)?;
                let code = self.string_text(printed)?;
                format!("failed with code {code}\n")
            }
            _ => return Ok(self.make_string(name.into_bytes(), false)),
        };
        let multibyte = !text.is_ascii();
        Ok(self.make_string(text.into_bytes(), multibyte))
    }
    /// Fprocess_status, for a process object.
    pub(crate) fn process_status(&mut self, proc: Value) -> Out {
        self.update_status(proc);
        let status = self.process(proc)?.get(Slot::Status);
        let mut symbol = self.pair(status).map_or(status, |(head, _)| head);
        if self.connection_p(proc) {
            let command = self.process(proc)?.get(Slot::Command);
            if symbol == self.intern("exit") {
                symbol = self.sym("closed");
            } else if command == Value::TRUE {
                symbol = self.sym("stop");
            } else if symbol == self.intern("run") {
                symbol = self.sym("open");
            }
        }
        Ok(symbol)
    }
    pub(crate) fn process_exit_status(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        self.update_status(proc);
        let status = self.process(proc)?.get(Slot::Status);
        Ok(match self.pair(status) {
            Some((_, tail)) => self.pair(tail).map_or(Value::NIL, |(code, _)| code),
            None => fixnum(0),
        })
    }
    pub(crate) fn process_numeric(&mut self, proc: Value, field: &str) -> Out {
        let p = self.process(proc)?;
        Ok(match field {
            "pid" => if p.pid != 0 { fixnum(p.pid) } else { Value::NIL },
            "kill-without-query" => if p.kill_without_query { Value::TRUE } else { Value::NIL },
            "inherit-coding" => if p.inherit_coding { Value::TRUE } else { Value::NIL },
            "pty-in" => if p.pty_in { Value::TRUE } else { Value::NIL },
            "pty-out" => if p.pty_out { Value::TRUE } else { Value::NIL },
            "alive" => if p.alive { Value::TRUE } else { Value::NIL },
            "nbytes-read" => fixnum(p.nbytes_read as i64),
            "infd" => if self.process_infd(proc) { Value::TRUE } else { Value::NIL },
            "outfd" => if self.channel(proc).is_some_and(|c| c.outfd.is_some()) { Value::TRUE } else { Value::NIL },
            "raw-status-new" => if p.raw_status.is_some() { Value::TRUE } else { Value::NIL },
            _ => return Err(Fault::Error(format!("unknown process field {field}"))),
        })
    }
    pub(crate) fn set_process_flag(&mut self, proc: Value, field: &str, on: bool) -> Result<()> {
        self.process(proc)?;
        let p = self.process_mut(proc);
        match field {
            "kill-without-query" => p.kill_without_query = on,
            "inherit-coding" => p.inherit_coding = on,
            "pty-in" => p.pty_in = on,
            "pty-out" => p.pty_out = on,
            _ => return Err(Fault::Error(format!("unknown process flag {field}"))),
        }
        Ok(())
    }
    /// add_process_read_fd / delete_read_fd.
    pub(crate) fn set_process_reading(&mut self, proc: Value, on: bool) {
        if let Some(c) = self.channel_mut(proc) {
            c.reading = on;
        }
    }

    /// GNU p->tick = ++process_tick.
    pub(crate) fn process_tick(&mut self, proc: Value) {
        self.vm.subprocesses.tick += 1;
        let tick = self.vm.subprocesses.tick;
        self.process_mut(proc).tick = tick;
    }
    /// status_notify's per-process test: true, and acknowledged, when PROC's
    /// tick moved.
    pub(crate) fn process_changed(&mut self, proc: Value) -> bool {
        let p = self.process_mut(proc);
        if p.tick == p.update_tick {
            return false;
        }
        p.update_tick = p.tick;
        true
    }
    pub(crate) fn process_ticks_pending(&self) -> bool {
        self.vm.subprocesses.tick != self.vm.subprocesses.update_tick
    }
    pub(crate) fn process_ticks_acknowledge(&mut self) {
        self.vm.subprocesses.update_tick = self.vm.subprocesses.tick;
    }
    /// Make the global tick pending again, no process's own tick moved.
    pub(crate) fn process_ticks_raise(&mut self) {
        self.vm.subprocesses.tick += 1;
    }
    /// status_notify after the drain: update the status, deactivate or
    /// remove a finished process, and return the sentinel's message.
    pub(crate) fn process_status_finish(&mut self, proc: Value) -> Out {
        self.update_status(proc);
        let message = self.status_message(proc)?;
        let status = self.process(proc)?.get(Slot::Status);
        let symbol = self.pair(status).map_or(status, |(head, _)| head);
        if [self.intern("signal"), self.intern("exit"), self.intern("closed")].contains(&symbol) {
            let symbol = self.intern("delete-exited-processes");
            if self.variable_value(symbol)?.unwrap_or(Value::NIL) != Value::NIL {
                self.remove_process(proc)?;
            } else {
                self.deactivate_process(proc);
            }
        }
        let p = self.process_mut(proc);
        p.update_tick = p.tick;
        Ok(message)
    }

    /// GNU maybe_quit: a quit `quit-flag' holds, raised.
    pub(crate) fn maybe_quit(&mut self) -> Result<()> {
        self.vm.quit_fault()
    }

    /// handle_child_signal, polled: record every live child's status change.
    pub(crate) fn reap_children(&mut self) {
        // With no deleted child and no process, there is nothing to reap:
        // every wait for input comes here.
        if !self.vm.subprocesses.has_deleted() && self.hidden_value(ALIST) == Value::NIL { return }
        self.vm.subprocesses.reap_deleted();
        self.reap_live_children();
    }

    /// `reap_children`'s live children: each status change recorded.
    fn reap_live_children(&mut self) {
        for proc in self.process_values() {
            let Some(p) = self.process_if(proc) else { continue };
            if !p.alive || p.pid <= 0 {
                continue;
            }
            let Some(status) = sp::wait_status(p.pid as i32, true) else { continue };
            self.process_tick(proc);
            let p = self.process_mut(proc);
            p.raw_status = Some(status);
            if matches!(sp::change(status), sp::Change::Signaled { .. } | sp::Change::Exited(_)) {
                p.alive = false;
                self.set_process_reading(proc, false);
                if let Some(c) = self.channel_mut(proc) {
                    c.pidfd = None;
                }
            }
        }
    }

    /// One pass of wait_reading_process_output's select, up to its wait:
    /// reap, and answer at once, or say what to wait on (`process_select_finish'
    /// then reads the wait). The answer is the process whose channel is
    /// readable (round robin), (connect PROC ERRNO REMOTE LOCAL) for a
    /// finished :nowait connection, `writable' when SEND_PROC, the process
    /// the waiting send writes, can take more, t when something else woke
    /// the wait or a status changed, or nil on timeout. The wait is on the
    /// descriptors `select_set' gives, for at most SECONDS (None: forever).
    /// With READ_KBD, as wait_reading_process_output's READ_KBD, the
    /// keyboard's other sources wake it too: queued file notification
    /// events end it with `input', unread, for read_char to handle.
    pub(crate) fn process_select_prepare(&mut self, wait_proc: Value, just_this: bool, seconds: Option<f64>, read_kbd: bool, send_proc: Value) -> Result<Select> {
        // Reaping closes a child's pidfd and stops reading it, so nothing
        // would wake the poll for its status change: hand that change to
        // status_notify before blocking, as GNU's SIGCHLD wakeup does.
        let tick = self.vm.subprocesses.tick;
        self.reap_children();
        if self.vm.subprocesses.tick != tick {
            self.vm.subprocesses.activity += 1;
            return Ok(Select::Answer(Value::TRUE));
        }
        let (mut fds, owners) = self.select_set(wait_proc, just_this, send_proc);
        if read_kbd {
            for fd in self.vm.keyboard_notify_fds().into_iter().flatten() {
                fds.push((fd, READABLE));
            }
        }
        if wait_proc != Value::NIL && just_this && !self.process_infd(wait_proc) {
            return Ok(Select::Answer(self.sym("terminated")));
        }
        // Records a TLS session already decrypted wake no descriptor
        // (gnutls_record_check_pending in wait_reading_process_output).
        let decrypted: Vec<Value> = owners.iter().filter(|(_, w)| matches!(w, Wake::Read)).map(|(p, _)| *p)
            .filter(|&p| self.channel_mut(p).and_then(|c| c.tls.as_deref_mut()).is_some_and(|s| s.active && s.plaintext_pending()))
            .collect();
        if !decrypted.is_empty() {
            self.vm.subprocesses.activity += 1;
            return self.process_select_ready(decrypted, Vec::new()).map(Select::Answer);
        }
        // A C-g this round's timers took into `quit-flag' quits at the
        // next round's top (`romacs--maybe-quit'), after what is ready now
        // is read, as GNU's does; the poll wakes only for a press still
        // counted, so it does not wait for it. A reader's wait (GNU's
        // READ_KBD -1) leaves it to read_char.
        let held = !read_kbd && self.vm.quit_held();
        let timeout = if held { Some(0.0) } else { seconds }.map(crate::prim::prims::process::select_timeout);
        // A worker's interrupt or termination is its quit before the wait
        // blocks (one an `inhibit-quit' since unbound held) and once it ended
        // the wait; one still held leaves the events to dispatch.
        if let Some(quit) = self.vm.worker_quit() {
            return Err(quit);
        }
        // Nothing is ready later on Windows yet, so only a press ends a wait
        // with no end: one that nobody can press is refused, not begun.
        #[cfg(windows)]
        if timeout.is_none() && fds.is_empty() {
            let quit = &self.vm.mutator.quit;
            if std::sync::Arc::strong_count(quit) == 1 && std::sync::Arc::weak_count(quit) == 0 {
                return Err(self.file_errno("Failed select", &crate::host::unavailable("Waiting without an end is")));
            }
        }
        Ok(Select::Wait(fds, crate::quit::deadline_after(timeout)))
    }
    /// The select's answer once its wait on WAITED (`process_select_prepare')
    /// returned READY, its events or errno. The descriptors are asked again
    /// of the processes as they are now: an owner's readiness counts only for
    /// a descriptor, with its events, that the wait watched and the owner
    /// still holds, so one closed or reused meanwhile is no news.
    pub(crate) fn process_select_finish(&mut self, wait_proc: Value, just_this: bool, read_kbd: bool, send_proc: Value,
                                        waited: &[(WaitSource, i16)], ready: std::result::Result<Vec<i16>, i32>) -> Out {
        let revents = ready.map_err(|errno| self.file_errno("Failed select", &crate::host::c_error(errno)))?;
        if let Some(quit) = self.vm.worker_quit() {
            return Err(quit);
        }
        if revents.iter().all(|&r| r == 0) {
            return Ok(Value::NIL);
        }
        if read_kbd {
            for fd in self.vm.keyboard_notify_fds().into_iter().flatten() {
                if waited.iter().zip(&revents).any(|(w, &r)| *w == (fd, READABLE) && r != 0) {
                    return Ok(self.sym("input"));
                }
            }
        }
        let (fds, owners) = self.select_set(wait_proc, just_this, send_proc);
        let ready: Vec<i16> = if waited.starts_with(&fds) {
            revents[..fds.len()].to_vec()
        } else {
            fds.iter().map(|fd| waited.iter().position(|w| w == fd).map_or(0, |i| revents[i])).collect()
        };
        self.vm.subprocesses.activity += 1;
        self.reap_children();
        self.process_select_woken(&ready, &owners)
    }
    /// What the poll's REVENTS woke for OWNERS: queued writes flushed, and
    /// process_select's answer.  Output ready is read before the send's
    /// process is answered `writable', as GNU's wait reads it while a send
    /// waits: the send's last bytes are not written yet.  A :nowait
    /// connection finished in the same poll is answered before both, and
    /// its output can then come after the send returns (a known limit: no
    /// caller relies on that order).
    fn process_select_woken(&mut self, revents: &[i16], owners: &[(Value, Wake)]) -> Out {
        let mut writable = false;
        let mut readable = Vec::new();
        let mut connected = Vec::new();
        for (&r, &(proc, wake)) in revents.iter().zip(owners) {
            if r == 0 {
                continue;
            }
            match wake {
                Wake::Read => readable.push(proc),
                Wake::Write => self.process_flush_waited(proc),
                Wake::Writable => writable = true,
                Wake::Connect => connected.push(proc),
                Wake::Handshake => match self.gnutls_handshake_poll(proc) {
                    super::gnutls::Handshake::Pending => {}
                    super::gnutls::Handshake::Ready => return Ok(self.tls_event(proc, Value::TRUE)),
                    super::gnutls::Handshake::Failed(code) => {
                        let code = self.gnutls_make_error(code);
                        return Ok(self.tls_event(proc, code));
                    }
                },
                Wake::Child => {}
            }
        }
        if writable && readable.is_empty() {
            return Ok(self.sym("writable"));
        }
        self.process_select_ready(readable, connected)
    }
    /// (tls PROC RESULT): PROC's handshake ended, with gnutls_make_error's
    /// RESULT.
    fn tls_event(&mut self, proc: Value, result: Value) -> Value {
        let tls = self.sym("tls");
        self.list(&[tls, proc, result])
    }
    /// The descriptors the wait selects on, with what each readiness means:
    /// WAIT_PROC's alone when JUST_THIS, else every process's.
    /// A process a synchronous send is writing (`romacs--sending-processes')
    /// is left to that send: its queue is not the wait's to write, and only
    /// the send's own wait, given it as SEND_PROC, polls it, to end once it
    /// can take more.
    fn select_set(&mut self, wait_proc: Value, just_this: bool, send_proc: Value) -> (Vec<(WaitSource, i16)>, Vec<(Value, Wake)>) {
        let mut fds: Vec<(WaitSource, i16)> = Vec::new();
        let mut owners: Vec<(Value, Wake)> = Vec::new();
        let candidates = if wait_proc != Value::NIL && just_this { vec![wait_proc] } else { self.process_values() };
        let sending = self.intern("romacs--sending-processes");
        let sending = self.variable_value(sending).ok().flatten().unwrap_or(Value::NIL);
        for proc in candidates {
            let synchronous = self.list_has(sending, proc);
            let Some(channel) = self.channel(proc) else { continue };
            let connecting = channel.connecting.is_some();
            if connecting && let Some(fd) = &channel.infd {
                fds.push((fd.source(), WRITABLE));
                owners.push((proc, Wake::Connect));
            }
            let handshaking = channel.tls.as_deref().is_some_and(|s| s.active && s.stage == crate::tls::stage::HANDSHAKE_TRIED);
            if !connecting && handshaking && let Some(fd) = &channel.infd {
                let out = if channel.tls.as_deref().is_some_and(|s| s.wants_write()) { WRITABLE } else { 0 };
                fds.push((fd.source(), READABLE | out));
                owners.push((proc, Wake::Handshake));
            } else if !connecting && (channel.reading || (just_this && proc == wait_proc)) && let Some(fd) = &channel.infd {
                fds.push((fd.source(), READABLE));
                owners.push((proc, Wake::Read));
            }
            let records = channel.tls.as_deref().is_some_and(|s| s.active && s.stage == crate::tls::stage::READY && s.wants_write());
            let wake = if !synchronous { Some(Wake::Write) } else { (proc == send_proc).then_some(Wake::Writable) };
            if let Some(wake) = wake && (!channel.pending.is_empty() || records) && let Some(fd) = &channel.outfd {
                fds.push((fd.source(), WRITABLE));
                owners.push((proc, wake));
            }
            if let Some(fd) = &channel.pidfd {
                fds.push((fd.source(), READABLE));
                owners.push((proc, Wake::Child));
            }
        }
        // A parked turn's own process is its wait's alone (`WaitRecord::held`).
        fds.into_iter().zip(owners).filter(|((fd, _), _)| !self.vm.held_by_parked_turn(*fd)).unzip()
    }
    /// Whether LIST holds ITEM (`memq').
    fn list_has(&self, mut list: Value, item: Value) -> bool {
        while let Some((car, rest)) = self.pair(list) {
            if car == item {
                return true;
            }
            list = rest;
        }
        false
    }
    /// What the wait selected: a finished connection, else the readable
    /// process to read, chosen as wait_reading_process_output chooses.
    fn process_select_ready(&mut self, readable: Vec<Value>, connected: Vec<Value>) -> Out {
        for proc in connected {
            if let Some(ready) = self.process_connect_poll(proc) {
                return Ok(ready);
            }
        }
        if readable.is_empty() {
            return Ok(Value::TRUE);
        }
        let last = self.vm.subprocesses.last_read;
        let prioritize = {
            let symbol = self.intern("process-prioritize-lower-fds");
            self.variable_value(symbol)?.unwrap_or(Value::NIL) != Value::NIL
        };
        let serial = |cx: &Self, p: Value| cx.process_if(p).map_or(0, |p| p.serial);
        let chosen = if prioritize { None } else { readable.iter().copied().find(|&p| serial(self, p) > last) }
            .unwrap_or(readable[0]);
        self.vm.subprocesses.last_read = serial(self, chosen);
        Ok(chosen)
    }
    /// The wait's handling of PROC's writable NON_BLOCKING_CONNECT_FD:
    /// SO_ERROR, and on failure GNU's retry of the next address. Returns
    /// (connect PROC ERRNO REMOTE LOCAL) once the connection is done, with
    /// the connected addresses when ERRNO is 0, or None while the next
    /// address is connecting.
    fn process_connect_poll(&mut self, proc: Value) -> Option<Value> {
        let channel = self.channel_mut(proc)?;
        let fd = channel.infd.as_ref()?.lend();
        let mut errno = sp::socket_error(fd);
        while errno != 0 && let Some(next) = self.channel_mut(proc)?.connecting.as_mut().filter(|rest| !rest.is_empty()).map(|rest| rest.remove(0)) {
            match crate::host::connect_nonblocking(next).and_then(|fd| Ok((sp::dup(&fd)?, fd))) {
                Ok((outfd, infd)) => {
                    let channel = self.channel_mut(proc)?;
                    channel.infd = Some(infd);
                    channel.outfd = Some(outfd);
                    return None;
                }
                Err(error) => errno = error.raw_os_error().unwrap_or(libc::ECONNREFUSED),
            }
        }
        let channel = self.channel_mut(proc)?;
        channel.connecting = None;
        let fd = channel.infd.as_ref()?.lend();
        let address = |local| (errno == 0).then(|| sp::socket_address(fd, local).ok().flatten()).flatten();
        let (remote, local) = (address(false), address(true));
        let remote = remote.map_or(Value::NIL, |a| self.address_lisp(&a));
        let local = local.map_or(Value::NIL, |a| self.address_lisp(&a));
        let connect = self.sym("connect");
        Some(self.list(&[connect, proc, fixnum(errno.into()), remote, local]))
    }
    /// A zero-timeout poll of every reading channel: is any input waiting?
    pub(crate) fn process_input_pending(&mut self) -> Result<bool> {
        let procs = self.process_values();
        if procs.into_iter().any(|p| self.channel_mut(p).filter(|c| c.reading).and_then(|c| c.tls.as_deref_mut()).is_some_and(|s| s.active && s.plaintext_pending())) {
            return Ok(true);
        }
        let fds: Vec<(WaitSource, i16)> = self.process_values().into_iter()
            .filter_map(|p| self.channel(p).filter(|c| c.reading).and_then(|c| c.infd.as_ref()).map(|fd| (fd.source(), READABLE)))
            .collect();
        let revents = sp::poll_now(&fds).map_err(|e| self.file_errno("Failed select", &e))?;
        Ok(revents.iter().any(|&r| r != 0))
    }

    /// read_process_output's read and decode: (NBYTES . TEXT), NBYTES < 0
    /// with TEXT the errno when the read failed, NBYTES = 0 at end of file.
    pub(crate) fn process_read(&mut self, proc: Value) -> Out {
        let mut buf = std::mem::take(&mut self.vm.subprocesses.read_buffer);
        let out = self.process_read_into(proc, &mut buf);
        self.vm.subprocesses.read_buffer = buf;
        out
    }

    /// process_read through BUF, whose contents and length mean nothing
    /// before or after: the carryover, then at most READMAX bytes read.
    fn process_read_into(&mut self, proc: Value, buf: &mut Vec<u8>) -> Out {
        let readmax = self.process(proc)?.readmax;
        let Some(channel) = self.channel_mut(proc) else { return Ok(self.cons(fixnum(-1), fixnum(libc::EBADF.into()))) };
        let Some(fd) = channel.infd.as_ref().map(Held::lend) else { return Ok(self.cons(fixnum(-1), fixnum(libc::EBADF.into()))) };
        let carried = channel.carryover.len();
        if buf.len() < carried + readmax {
            buf.resize(carried + readmax, 0);
        }
        buf[..carried].copy_from_slice(&channel.carryover);
        let space = &mut buf[carried..carried + readmax];
        let read = match channel.tls.as_deref_mut().filter(|s| s.active) {
            Some(session) => session.read(fd, space),
            None => sp::read(fd, space),
        };
        let nbytes = match read {
            Ok(n) => n,
            Err(error) => {
                let errno = crate::host::c_number(&error).unwrap_or(libc::EIO);
                return Ok(self.cons(fixnum(-1), fixnum(errno.into())));
            }
        };
        if self.channel(proc).is_some_and(|c| c.framer.is_some()) {
            return self.process_read_framed(proc, &buf[carried..carried + nbytes]);
        }
        let channel = self.channel_mut(proc).expect("read channel");
        channel.carryover.clear();
        if nbytes == 0 {
            if channel.last_block {
                return Ok(self.cons(fixnum(0), Value::NIL));
            }
            channel.last_block = true;
        }
        let last = channel.last_block;
        self.process_mut(proc).nbytes_read += nbytes as u64;
        let text = self.process_decode(proc, &buf[..carried + nbytes], last)?;
        Ok(self.cons(fixnum((nbytes + carried) as i64), text))
    }
    /// decode_coding_c_string into a string with PROC's decoding coding
    /// system, holding as carryover unless LAST an incomplete UTF-8 tail or
    /// the CR a DOS end of line may continue; then
    /// read_process_output_set_last_coding_system.
    fn process_decode(&mut self, proc: Value, mut bytes: &[u8], last: bool) -> Out {
        let process = self.process(proc)?;
        let decoder = process.get(Slot::Decoder);
        let coding = if decoder == Value::NIL { process.get(Slot::Decode) } else { decoder };
        let mut pre_tail: &[u8] = &[];
        if !last {
            let mut keep = if self.coding_utf8_family(coding)? { coding_safe::incomplete_utf8_tail(bytes) } else { 0 };
            if keep == 0 && bytes.last() == Some(&b'\r') && self.coding_eol_dos(coding)? { keep = 1; }
            let (whole, tail) = bytes.split_at(bytes.len() - keep);
            (bytes, pre_tail) = (whole, tail);
        }
        let state = self.channel(proc).map_or_else(sp::StreamDecodeState::default, |c| c.decode);
        let (text, sp) = self.decode_output_stream(bytes, coding, state, last)?;
        if let Some(ch) = self.channel_mut(proc) {
            ch.decode = sp.state;
            if sp.carryover > 0 { ch.carryover.extend_from_slice(&bytes[bytes.len() - sp.carryover..]); }
            ch.carryover.extend_from_slice(pre_tail);
        }
        let last_used = self.intern("last-coding-system-used");
        let used = self.variable_value(last_used)?.unwrap_or(Value::NIL);
        // What detection found decodes the next read too.
        self.process_mut(proc).set(Slot::Decoder, used);
        if self.process(proc)?.get(Slot::Decode) != used {
            self.process_mut(proc).set(Slot::Decode, used);
            if self.process(proc)?.get(Slot::Encode) == Value::NIL && self.channel(proc).is_some_and(|c| c.outfd.is_some()) {
                self.process_mut(proc).set(Slot::Encode, used);
            }
        }
        Ok(text)
    }
    /// The error, without the coding system, that inserting TEXT at
    /// position AT of a multibyte buffer would signal (a five-byte
    /// character, text.rs `Unheld'), or None: the default filter's check
    /// before it changes the buffer. A string flagged UTF-8 is held without
    /// a scan.
    pub(crate) fn unheld_text(&self, text: Value, at: usize) -> Result<Option<String>> {
        if self.vm.string_flagged_utf8(text) {
            return Ok(None);
        }
        let view = self.vm.str_view(text).ok_or_else(|| Fault::Wrong("stringp", text))?;
        Ok(crate::text::check_held(view.bytes(), at).err())
    }

    /// setup_process_coding_systems: decode PROC's output with its decoding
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
    pub(super) fn coding_spec_checked(&mut self, coding: Value) -> Result<Value> {
        let coding = if coding == Value::NIL { self.sym("no-conversion") } else { coding };
        let spec = self.coding_spec(coding)?;
        if spec == Value::NIL {
            return Err(Fault::Wrong("coding-system-p", coding));
        }
        Ok(spec)
    }
    /// Whether CODING decodes UTF-8 (or detects it, for `undecided').
    fn coding_utf8_family(&mut self, coding: Value) -> Result<bool> {
        let spec = self.coding_spec_checked(coding)?;
        let attrs = self.vector_get(spec, fixnum(0))?;
        let kind = self.vector_get(attrs, fixnum(3))?;
        Ok(kind == self.intern("undecided") || kind == self.intern("utf-8"))
    }
    /// Whether CODING's end of line is DOS (not undetermined: GNU detects
    /// that from what has arrived).
    fn coding_eol_dos(&mut self, coding: Value) -> Result<bool> {
        let spec = self.coding_spec_checked(coding)?;
        let eol = self.vector_get(spec, fixnum(2))?;
        Ok(eol == self.intern("dos"))
    }
    /// decode_coding_c_string of BYTES with CODING (nil: no-conversion),
    /// setting `last-coding-system-used'. `undecided' runs the coding
    /// owner's detection (detect_coding), as insert-file-contents does.
    pub(crate) fn decode_output(&mut self, bytes: &[u8], coding: Value) -> Out {
        self.decode_output_stream(bytes, coding, sp::StreamDecodeState::default(), true).map(|(v, _)| v)
    }
    fn decode_output_stream(&mut self, bytes: &[u8], coding: Value, state: sp::StreamDecodeState, last: bool) -> Result<(Value, coding_safe::StreamPass)> {
        let coding = if coding == Value::NIL { self.sym("no-conversion") } else { coding };
        let spec = self.coding_spec_checked(coding)?;
        let attrs = self.vector_get(spec, fixnum(0))?;
        let kind = self.vector_get(attrs, fixnum(3))?;
        let eol = self.vector_get(spec, fixnum(2))?;
        let last_used = self.intern("last-coding-system-used");
        let name = if kind == self.intern("undecided") {
            if bytes.is_ascii() && !bytes.contains(&b'\r') {
                let text = self.make_string(bytes.to_vec(), true);
                self.store_variable(last_used, coding)?;
                return Ok((text, coding_safe::StreamPass { state, last, carryover: 0 }));
            }
            match self.coding_detected_system(spec, attrs, bytes)? {
                Some(found) => found,
                None => {
                    let suffix = if eol == self.intern("unix") { "-unix" } else if eol == self.intern("dos") { "-dos" } else if eol == self.intern("mac") { "-mac" } else { "" };
                    self.sym(&format!("utf-8{suffix}"))
                }
            }
        } else { coding };
        self.coding_decode_bytes_stream(bytes, name, state, last)
    }
    /// wait_reading_process_output's handling of a read of NREAD bytes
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
                let failed = self.sym("failed");
                self.process_mut(proc).set(Slot::Status, failed);
            }
        } else if nread == 0 && !network && !pipe {
            self.set_process_reading(proc, false);
            self.remote_finish_if_eof(proc)?;
        } else if nread == 0 && pipe {
            self.process_tick(proc);
            self.deactivate_process(proc);
            if self.process(proc)?.get(Slot::Status) == run {
                let exit = self.sym("exit");
                let status = self.list(&[exit, fixnum(0)]);
                self.process_mut(proc).set(Slot::Status, status);
            }
        } else {
            self.process_tick(proc);
            self.deactivate_process(proc);
            self.update_status(proc);
            if self.process(proc)?.get(Slot::Status) == run {
                let exit = self.sym("exit");
                let status = self.list(&[exit, fixnum(256)]);
                self.process_mut(proc).set(Slot::Status, status);
            }
        }
        Ok(())
    }

    /// send_process's writes of BYTES (nil: only the queue): t when all was
    /// written, nil when the rest is queued because the channel is full.
    pub(crate) fn process_send(&mut self, proc: Value, bytes: Option<Vec<u8>>) -> Out {
        self.update_status(proc);
        let status = self.process(proc)?.get(Slot::Status);
        if status != self.intern("run") {
            let name = self.string_text(self.process(proc)?.get(Slot::Name))?;
            let message = self.status_message(proc)?;
            let message = self.string_text(message)?;
            return Err(Fault::Error(format!("Process {name} not running: {message}")));
        }
        let name = self.string_text(self.process(proc)?.get(Slot::Name))?;
        let Some(channel) = self.channel_mut(proc).filter(|c| c.outfd.is_some()) else {
            return Err(Fault::Error(format!("Output file descriptor of {name} is closed")));
        };
        if let Some(bytes) = bytes {
            channel.pending.extend(&bytes);
        }
        self.process_flush(proc)?;
        Ok(if self.channel(proc).is_some_and(|c| c.pending.is_empty()) { Value::TRUE } else { Value::NIL })
    }
    pub(super) fn process_flush(&mut self, proc: Value) -> Result<()> {
        let Some(channel) = self.channel_mut(proc) else { return Ok(()) };
        let Some(fd) = channel.outfd.as_ref().map(Held::lend) else { return Ok(()) };
        if let Some(session) = channel.tls.as_deref_mut().filter(|s| s.active) {
            // emacs_gnutls_write: the session takes the bytes into records
            // and holds what the socket does not take yet; before READY it
            // takes nothing, and the bytes wait for the handshake.
            let written = session.flush(fd).and_then(|()| if channel.pending.is_empty() { Ok(0) } else { session.write(fd, channel.pending.make_contiguous()) });
            return match written {
                Ok(n) => { channel.pending.drain(..n); Ok(()) }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                Err(error) => {
                    channel.pending.clear();
                    Err(self.file_errno_value("Writing to process", &error, proc))
                }
            };
        }
        while !channel.pending.is_empty() {
            match sp::write(fd, channel.pending.as_slices().0) {
                Ok(0) => break,
                Ok(n) => { channel.pending.drain(..n); }
                Err(error) if crate::host::c_number(&error) == Some(libc::EPIPE) => {
                    channel.outfd = None;
                    channel.pending.clear();
                    let name = self.string_text(self.process(proc)?.get(Slot::Name))?;
                    return Err(Fault::Error(format!("Process {name} no longer connected to pipe; closed it")));
                }
                Err(error) => {
                    channel.pending.clear();
                    return Err(self.file_errno_value("Writing to process", &error, proc));
                }
            }
        }
        Ok(())
    }
    /// Fprocess_send_eof's channel work, after the status check.
    pub(crate) fn process_send_eof(&mut self, proc: Value) -> Result<()> {
        if self.process(proc)?.pty_in {
            let eof = self.channel(proc).and_then(|c| c.outfd.as_ref()).map_or(4, |fd| sp::tty_eof_char(fd.lend()));
            self.process_send(proc, Some(vec![eof]))?;
            return Ok(());
        }
        let network = self.process_type_is(proc, "network");
        let null = sp::null_end()
            .map_err(|e| self.file_errno("Opening null device", &e))?;
        // The peer sees the end of input: a shutdown for a network peer,
        // the old output end closed for any other.
        if let Some(channel) = self.channel_mut(proc) {
            if let Some(fd) = &channel.outfd
                && network
            {
                sp::end_output(fd.lend());
            }
            channel.pending.clear();
            channel.outfd = Some(null);
        }
        Ok(())
    }

    /// report_file_errno: (file-error STRING STRERROR) or file-missing.
    pub(crate) fn file_errno(&mut self, string: &str, error: &std::io::Error) -> Fault {
        self.file_errno_data(string, error, Value::NIL)
    }
    fn file_errno_value(&mut self, string: &str, error: &std::io::Error, data: Value) -> Fault {
        let data = self.cons(data, Value::NIL);
        self.file_errno_data(string, error, data)
    }
    /// report_file_errno with DATA, a list spliced after the error text.
    pub(crate) fn file_errno_data(&mut self, string: &str, error: &std::io::Error, data: Value) -> Fault {
        let errno = crate::host::c_number(error).unwrap_or(0);
        let condition = match errno {
            libc::ENOENT => "file-missing",
            libc::EEXIST => "file-already-exists",
            libc::EACCES => "permission-denied",
            _ => "file-error",
        };
        let text = strerror(errno);
        // An error of no number: a refusal, which says why in its own words.
        #[cfg(windows)]
        let (condition, text) = if crate::host::c_number(error).is_some() { (condition, text) } else {
            (match error.kind() {
                std::io::ErrorKind::NotFound => "file-missing",
                std::io::ErrorKind::AlreadyExists => "file-already-exists",
                std::io::ErrorKind::PermissionDenied => "permission-denied",
                _ => "file-error",
            }, crate::host::words(error))
        };
        let message = self.string(string);
        let text = self.make_string(text.clone().into_bytes(), !text.is_ascii());
        let tail = self.cons(text, data);
        let data = self.cons(message, tail);
        Fault::Signal(self.intern(condition), data)
    }

    /// The pid of a live real process (process_send_signal's checks).
    fn signal_target(&mut self, proc: Value) -> Result<()> {
        let name = self.string_text(self.process(proc)?.get(Slot::Name))?;
        if !self.process_type_is(proc, "real") {
            return Err(Fault::Error(format!("Process {name} is not a subprocess")));
        }
        if !self.process_infd(proc) {
            return Err(Fault::Error(format!("Process {name} is not active")));
        }
        Ok(())
    }
    /// Fprocess_running_child_p.
    pub(crate) fn process_running_child(&mut self, proc: Value) -> Out {
        self.signal_target(proc)?;
        let pid = self.process(proc)?.pid as i32;
        let gid = self.channel(proc).and_then(|c| c.infd.as_ref()).and_then(|fd| sp::tty_pgrp(fd.lend())).unwrap_or(-1);
        Ok(if gid == pid { Value::NIL } else if gid != -1 { fixnum(gid.into()) } else { Value::TRUE })
    }
    /// conv_sockaddr_to_lisp: [A B C D PORT], [X1 ... X8 PORT], or a local
    /// socket's path as a unibyte string.
    fn address_lisp(&mut self, address: &sp::Address) -> Value {
        let (mut items, port): (Vec<Value>, u16) = match address {
            sp::Address::V4(octets, port) => (octets.iter().map(|&b| fixnum(b.into())).collect(), *port),
            sp::Address::V6(segments, port) => (segments.iter().map(|&s| fixnum(s.into())).collect(), *port),
            sp::Address::Local(path) => return self.make_string(path.clone(), false),
        };
        items.push(fixnum(port.into()));
        self.vector(&items)
    }
    /// server_accept_connection's accept: nil when it would block,
    /// (error . ERRNO), or (CONNECTION HOST SERVICE REMOTE LOCAL SUFFIX),
    /// where CONNECTION is a channel handle for `romacs--process-attach',
    /// HOST and SERVICE the peer's (t and nil for a local socket) and
    /// SUFFIX what the server's name gains for the connection's.
    pub(crate) fn process_accept(&mut self, server: Value) -> Out {
        let Some(accepted) = self.channel(server).and_then(|c| c.infd.as_ref()).map(|f| sp::accept(f.lend())) else { return Ok(Value::NIL) };
        let (fd, remote) = match accepted {
            Ok(accepted) => accepted,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(Value::NIL),
            Err(error) => {
                let error_symbol = self.sym("error");
                return Ok(self.cons(error_symbol, fixnum(error.raw_os_error().unwrap_or(0).into())));
            }
        };
        sp::set_nonblocking(fd.lend()).map_err(|e| self.file_errno("Setting socket", &e))?;
        let local = sp::socket_address(fd.lend(), true).ok().flatten();
        let mut channel = Channel::default();
        channel.outfd = Some(sp::dup(&fd).map_err(|e| self.file_errno("Setting socket", &e))?);
        channel.infd = Some(fd);
        let serial = self.vm.subprocesses.insert(channel);
        self.vm.subprocesses.connect_counter += 1;
        let (host, service, suffix) = match &remote {
            Some(sp::Address::V4(octets, port)) => {
                let host = octets.iter().map(u8::to_string).collect::<Vec<_>>().join(".");
                (self.string(&host), fixnum((*port).into()), format!(" <{host}:{port}>"))
            }
            Some(sp::Address::V6(segments, port)) => {
                let host = segments.iter().map(|s| format!("{s:x}")).collect::<Vec<_>>().join(":");
                (self.string(&host), fixnum((*port).into()), format!(" <[{host}]:{port}>"))
            }
            _ => (Value::TRUE, Value::NIL, format!(" <{}>", self.vm.subprocesses.connect_counter)),
        };
        let remote = remote.map_or(Value::NIL, |a| self.address_lisp(&a));
        let local = local.map_or(Value::NIL, |a| self.address_lisp(&a));
        let suffix = self.string(&suffix);
        Ok(self.list(&[fixnum(serial as i64), host, service, remote, local, suffix]))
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

    /// The outcome of a call-process wait that QUIT ended with BYTES read:
    /// ((quit . TOKEN) . BYTES), TOKEN then outstanding, or the quit.
    pub(crate) fn call_process_quit_result(&mut self, bytes: Vec<u8>, quit: Fault, token: Value) -> Out {
        // What the child wrote before the quit is the caller's to insert,
        // all of it, where GNU's call_process can drop a partly filled
        // block (VM2-CALLPROC-QUIT-OUTPUT): ((quit . TOKEN) . BYTES), after
        // which the caller raises the quit again with its TOKEN
        // (`romacs--call-process-quit`). Until then it is no quit
        // unwinding: the Lisp that inserts the output runs as any other,
        // a catch in it takes nothing, and a call-process it runs has
        // tokens of its own.
        let quit_symbol = self.sym("quit");
        match quit {
            Fault::Signal(condition, _) if condition == quit_symbol && !bytes.is_empty() => {
                self.vm.mutator.quit_unwinding = false;
                self.issue_requit(token);
                let quit = self.cons(quit_symbol, token);
                let text = self.make_string(bytes, false);
                Ok(self.cons(quit, text))
            }
            quit => Err(quit),
        }
    }
}

impl Vm {
    /// buffer.c Fset_buffer_multibyte's last step: setup_process_coding_systems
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

    /// The descriptors of every process the wait selects on, each with the
    /// poll events it waits for: what an owner's loop waits on beside its
    /// spawner (`romacs--isolate-wait`).
    pub(crate) fn process_fds(&mut self) -> Vec<(WaitSource, i16)> {
        Leaf::new(self).select_set(Value::NIL, false, Value::NIL).0
    }

    /// The descriptors the command loop's idle wait watches with the
    /// keyboard, as wait_reading_process_output selects on every process's
    /// (process.c:5358), each with the poll events it waits for.  They stay
    /// open while the VM runs no Lisp.
    pub fn process_wait_fds(&mut self) -> Vec<(WaitSource, i16)> {
        let mut fds = self.process_fds();
        // The isolates' sockets and workers' pidfds wake the same wait,
        // and so do file notification events, the keyboard's.
        fds.extend(self.isolate_fds());
        for fd in self.keyboard_notify_fds().into_iter().flatten() {
            fds.push((fd, READABLE));
        }
        fds
    }
}

/// What make-network-process listens on or connects to.
#[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows connects yet"))]
pub(crate) enum Target {
    /// HOST:PORT, in one Internet family (Some(true) for IPv6) or either.
    Inet { host: String, port: u16, family: Option<bool> },
    /// A local (Unix domain) socket's path.
    Local(Vec<u8>),
}

/// Why a descriptor is in process_select's poll.
#[derive(Clone, Copy)]
enum Wake {
    Read,
    Write,
    /// A synchronous send's process can take more: its wait ends, for
    /// the send to write (`romacs--sending-processes').
    Writable,
    Connect,
    /// A non-blocking client's TLS handshake can go on.
    Handshake,
    Child,
}

/// What a process select's first half leaves (`process_select_prepare`):
/// its answer, or the descriptors to wait on until a deadline.
pub(crate) enum Select {
    Answer(Value),
    Wait(Vec<(WaitSource, i16)>, Option<std::time::Instant>),
}

/// Where call_process sends a child stream.
#[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows makes a child yet"))]
pub(crate) enum CallOutput {
    Pipe,
    Discard,
    Same,
    File(Vec<u8>),
}

/// emacs_strerror.
pub(crate) fn strerror(errno: i32) -> String {
    crate::host::error_text(errno)
}
