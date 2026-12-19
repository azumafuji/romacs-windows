//! GNU process.c and callproc.c state for prims/process.rs: process objects,
//! `Vprocess_alist`, channels, status conversion and output decoding. Nothing
//! here calls Lisp; lisp/vm/subprocess.el composes these with filters,
//! sentinels and timers.
use super::{Fault, Leaf, Value, Vm, data};
use romacs_store::Bias;
use crate::annotations::Marker;
use crate::prim::Out;
use crate::subprocess::{self as sp, Channel, Process, Slot, Writer};
use crate::subprocess::endpoint::{Held, WaitSource};

#[cfg(windows)]
#[path = "process/make_windows.rs"]
mod make;

type Result<T> = std::result::Result<T, Fault>;

mod io;
mod network;
mod select;
mod spawn;

pub(crate) use network::Target;
pub(crate) use select::Select;
pub(crate) use spawn::{CallOutput, CallSpec};

/// `Vprocess_alist`: ((NAME . PROCESS) ...), newest first.
const ALIST: &str = crate::subprocess::PROCESS_ALIST;

impl Leaf<'_> {
    fn process_if(&self, v: Value) -> Option<&Process> {
        match self.vm.object_if(v) {
            Some(data::Object::Process(p)) => Some(p),
            _ => None,
        }
    }
    /// `CHECK_PROCESS`, then the process.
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
        let process = self.process(v)?;
        // A pending exit might now drain to an unclaimed destination.
        if matches!(slot, Slot::Buffer | Slot::Filter) && process.tick != process.update_tick && process.get(slot) != value {
            self.process_ticks_raise();
        }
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

    /// Cursor over the live process alist. These leaves do not call Lisp
    /// or change the list during a pass.
    pub(super) fn process_alist(&mut self) -> Value {
        let slot = self.vm.known_slot(crate::known::Known::ProcessAlist);
        self.vm.var(slot)
    }
    pub(super) fn next_process(&self, tail: &mut Value) -> Option<(Value, Value)> {
        while let Some((pair, rest)) = self.pair(*tail) {
            *tail = rest;
            if let Some(entry) = self.pair(pair) { return Some(entry); }
        }
        None
    }
    pub(crate) fn process_list(&mut self) -> Value {
        let mut tail = self.process_alist();
        let mut processes = Vec::new();
        while let Some((_, proc)) = self.next_process(&mut tail) { processes.push(proc); }
        self.list(&processes)
    }
    /// `Fget_process` compares the original storage bytes, including
    /// unibyte names that have no Unicode representation.
    pub(crate) fn process_named(&mut self, name: Value) -> Out {
        let mut tail = self.process_alist();
        let wanted = self.string_ref(name).ok_or_else(|| Fault::Wrong("stringp", name))?;
        while let Some((key, proc)) = self.next_process(&mut tail) {
            if self.string_ref(key).is_some_and(|k| k.bytes() == wanted.bytes()) {
                return Ok(proc);
            }
        }
        Ok(Value::NIL)
    }
    /// `Fget_buffer_process`: the first process of `Vprocess_alist` on BUFFER.
    pub(crate) fn buffer_process(&mut self, buffer: Value) -> Value {
        let mut tail = self.process_alist();
        while let Some((_, proc)) = self.next_process(&mut tail) {
            if self.process_if(proc).is_some_and(|p| p.get(Slot::Buffer) == buffer) { return proc; }
        }
        Value::NIL
    }

    /// `make_process`: a running process named NAME, made unique, with the
    /// default filter and sentinel, pushed onto `Vprocess_alist`.
    pub(crate) fn make_process(&mut self, name: Value) -> Out {
        let unique = self.unique_process_name(name)?;
        let readmax = {
            let symbol = self.intern("read-process-output-max");
            self.variable_value(symbol)?.and_then(Value::integer_value).unwrap_or(65536)
        };
        let readmax = usize::try_from(readmax.clamp(1, i64::from(i32::MAX))).unwrap_or(usize::MAX);
        let mut process = Process::new(0, readmax);
        let mark = self.vm.allocate_object(data::Object::Marker(Box::new(Marker {
            buffer: Value::NIL, anchor: None, bias: Bias::Left, last_position: 0
        })));
        process.set(Slot::Name, unique);
        process.set(Slot::Status, self.intern("run"));
        process.set(Slot::Mark, mark);
        process.set(Slot::Filter, self.intern("internal-default-process-filter"));
        process.set(Slot::Sentinel, self.intern("internal-default-process-sentinel"));
        let value = self.vm.allocate_object(data::Object::Process(Box::new(process)));
        let pair = self.cons(unique, value);
        let alist = self.hidden_value(ALIST);
        let alist = self.cons(pair, alist);
        self.set_hidden_value(ALIST, alist);
        Ok(value)
    }
    /// `name` if unused in `Vprocess_alist`, else `name<N>` for the smallest
    /// positive `N` not in `Vprocess_alist`, preserving `name`'s representation.
    fn unique_process_name(&mut self, name: Value) -> Out {
        let mut tail = self.process_alist();
        let base = self.string_ref(name).ok_or_else(|| Fault::Wrong("stringp", name))?;
        let mut collided = false;
        let mut suffixes = Vec::new();
        while let Some((key, proc)) = self.next_process(&mut tail) {
            if proc == Value::NIL {
                continue;
            }
            let Some(rest) = self.string_ref(key).and_then(|k| k.bytes().strip_prefix(base.bytes())) else {
                continue;
            };
            if rest.is_empty() {
                collided = true;
            } else if let Some(n) = parse_angle_suffix(rest) {
                suffixes.push(n);
            }
        }
        if !collided {
            return Ok(name);
        }
        let next = smallest_unused_suffix(&suffixes);
        let suffix = format!("<{next}>");
        let mut bytes = Vec::with_capacity(base.bytes().len() + suffix.len());
        bytes.extend_from_slice(base.bytes());
        bytes.extend_from_slice(suffix.as_bytes());
        let multibyte = base.is_multibyte();
        Ok(self.make_string(bytes, multibyte))
    }
    /// `remove_process`: drop PROC from `Vprocess_alist` and deactivate it.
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
    /// `deactivate_process`: close every descriptor.
    pub(crate) fn deactivate_process(&mut self, proc: Value) {
        let serial = std::mem::take(&mut self.process_mut(proc).serial);
        // After a read error only a local child can still report an exit.
        if self.vm.subprocesses.remove(serial).is_some_and(|c| c.remote_proc.is_some()) {
            self.process_mut(proc).alive = false;
        }
    }
    pub(super) fn attach_channel(&mut self, proc: Value, channel: Channel) {
        let serial = self.vm.subprocesses.insert(channel);
        self.process_mut(proc).serial = serial;
    }

    /// The process `kind` predicates of GNU: `NETCONN1_P`, `PIPECONN1_P` ...
    fn process_type_is(&mut self, proc: Value, name: &str) -> bool {
        let wanted = self.intern(name);
        self.process_if(proc).is_some_and(|p| p.get(Slot::Type) == wanted)
    }
    pub(crate) fn connection_p(&mut self, proc: Value) -> bool {
        self.process_type_is(proc, "network") || self.process_type_is(proc, "serial") || self.process_type_is(proc, "pipe")
    }

    /// Convert a pending wait status exactly once, returning the slot
    /// value used by both the wait loop and `process-status`.
    pub(crate) fn update_status(&mut self, proc: Value) -> Out {
        let process = self.process(proc)?;
        let Some(raw) = process.raw_status else { return Ok(process.get(Slot::Status)) };
        let status = self.status_convert(raw);
        let process = self.process_mut(proc);
        process.raw_status = None;
        process.set(Slot::Status, status);
        Ok(status)
    }
    /// `status_convert`.
    fn status_convert(&mut self, w: i32) -> Value {
        match sp::change(w) {
            sp::Change::Stopped(signal) => {
                let stop = self.intern("stop");
                self.list(&[stop, Value::expect_fixnum(signal)])
            }
            sp::Change::Exited(code) => {
                let exit = self.intern("exit");
                self.list(&[exit, Value::expect_fixnum(code)])
            }
            sp::Change::Signaled { signal: number, core } => {
                let signal = self.intern("signal");
                let core = Value::from_bool(core);
                let tail = self.cons(Value::expect_fixnum(number), core);
                self.cons(signal, tail)
            }
            sp::Change::Unknown => self.intern("run"),
        }
    }
    /// `decode_status`: (SYMBOL CODE CORE).
    fn decode_status(&mut self, status: Value) -> (Value, Value, bool) {
        match self.pair(status) {
            None => (status, Value::expect_fixnum(0), false),
            Some((head, _)) if head == self.intern("connect") => (head, Value::expect_fixnum(0), false),
            Some((symbol, tail)) => {
                let (code, rest) = self.pair(tail).unwrap_or((Value::NIL, Value::NIL));
                (symbol, code, rest != Value::NIL)
            }
        }
    }
    /// Format the supplied status. The caller decides when to consume a
    /// pending child status, so a plain message lookup leaves it alone.
    pub(crate) fn status_message(&mut self, proc: Value, status: Value) -> Out {
        let (symbol, code, dumped) = self.decode_status(status);
        let name = self.symbol_name_ref(symbol)?;
        let suffix = if dumped { " (core dumped)\n" } else { "\n" };
        let text = match name {
            "signal" | "stop" => {
                let signal = code.integer_value().unwrap_or(0);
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
            _ => return Ok(self.make_string(name.as_bytes().to_vec(), false)),
        };
        let multibyte = !text.is_ascii();
        Ok(self.make_string(text.into_bytes(), multibyte))
    }
    /// `Fprocess_status`, for a process object.
    pub(crate) fn process_status(&mut self, proc: Value) -> Out {
        let status = self.update_status(proc)?;
        let mut symbol = self.pair(status).map_or(status, |(head, _)| head);
        if self.connection_p(proc) {
            let command = self.process(proc)?.get(Slot::Command);
            if symbol == self.intern("exit") {
                symbol = self.intern("closed");
            } else if command == Value::TRUE {
                symbol = self.intern("stop");
            } else if symbol == self.intern("run") {
                symbol = self.intern("open");
            }
        }
        Ok(symbol)
    }
    pub(crate) fn process_exit_status(&mut self, proc: Value) -> Out {
        let status = self.update_status(proc)?;
        Ok(match self.pair(status) {
            Some((_, tail)) => self.pair(tail).map_or(Value::NIL, |(code, _)| code),
            None => Value::expect_fixnum(0),
        })
    }
    pub(crate) fn process_numeric(&self, proc: Value, field: &str) -> Out {
        let p = self.process(proc)?;
        Ok(match field {
            "pid" => if p.pid != 0 { Value::expect_fixnum(p.pid) } else { Value::NIL },
            "kill-without-query" => Value::from_bool(p.kill_without_query),
            "inherit-coding" => Value::from_bool(p.inherit_coding),
            "pty-in" => Value::from_bool(p.pty_in),
            "pty-out" => Value::from_bool(p.pty_out),
            "alive" => Value::from_bool(p.alive),
            "nbytes-read" => Value::expect_fixnum(p.nbytes_read.cast_signed()),
            "infd" => Value::from_bool(self.process_infd(proc)),
            "outfd" => Value::from_bool(self.channel(proc).is_some_and(|c| c.outfd.is_some())),
            "raw-status-new" => Value::from_bool(p.raw_status.is_some()),
            _ => return Err(Fault::Error(format!("unknown process field {field}"))),
        })
    }
    pub(crate) fn set_process_flag(&mut self, proc: Value, field: &str, on: bool) -> Result<()> {
        self.process(proc)?;
        match field {
            "reading" => self.set_process_reading(proc, on),
            "kill-without-query" => self.process_mut(proc).kill_without_query = on,
            "inherit-coding" => self.process_mut(proc).inherit_coding = on,
            "pty-in" => self.process_mut(proc).pty_in = on,
            "pty-out" => self.process_mut(proc).pty_out = on,
            _ => return Err(Fault::Error(format!("unknown process flag {field}"))),
        }
        Ok(())
    }
    /// `add_process_read_fd` / `delete_read_fd`.
    pub(crate) fn set_process_reading(&mut self, proc: Value, on: bool) {
        if let Some(c) = self.channel_mut(proc) {
            c.reading = on;
        }
    }

    /// `status_notify` after the drain: update the status, deactivate or
    /// remove a finished process, and return the sentinel's message.
    pub(crate) fn process_status_finish(&mut self, proc: Value) -> Out {
        let status = self.update_status(proc)?;
        let message = self.status_message(proc, status)?;
        let symbol = self.pair(status).map_or(status, |(head, _)| head);
        if [self.intern("signal"), self.intern("exit"), self.intern("closed")].contains(&symbol) {
            let symbol = self.intern("delete-exited-processes");
            if self.variable_value(symbol)?.unwrap_or(Value::NIL) == Value::NIL {
                self.deactivate_process(proc);
            } else {
                self.remove_process(proc)?;
            }
        }
        let p = self.process_mut(proc);
        p.update_tick = p.tick;
        Ok(message)
    }

    /// GNU `maybe_quit`: a quit `quit-flag` holds, raised.
    pub(crate) fn maybe_quit(&mut self) -> Result<()> {
        self.vm.quit_fault()
    }

    /// `handle_child_signal`, polled: record every live child's status change.
    pub(crate) fn reap_children(&mut self) {
        self.vm.subprocesses.reap_deleted();
        let mut tail = self.process_alist();
        while let Some((_, proc)) = self.next_process(&mut tail) {
            let Some(p) = self.process_if(proc) else { continue };
            if !p.alive || p.pid <= 0 { continue; }
            let Ok(pid) = i32::try_from(p.pid) else { continue };
            // Bridges expose a remote PID to Lisp. Only the local channel
            // owns a waitable child, even if its descriptors later close.
            if p.serial != 0 && self.vm.subprocesses.get(p.serial).is_none_or(|c| c.pid != pid) { continue; }
            let Some(status) = sp::wait_status(pid, true) else { continue };
            self.process_tick(proc);
            let p = self.process_mut(proc);
            p.raw_status = Some(status);
            if matches!(sp::change(status), sp::Change::Signaled { .. } | sp::Change::Exited(_)) {
                p.alive = false;
                if let Some(c) = self.channel_mut(proc) {
                    c.reading = false;
                    c.pidfd = None;
                }
            }
        }
    }

    /// `report_file_errno`: (file-error STRING STRERROR) or file-missing.
    pub(crate) fn file_errno(&mut self, string: &str, error: &std::io::Error) -> Fault {
        self.file_errno_data(string, error, Value::NIL)
    }
    fn file_errno_value(&mut self, string: &str, error: &std::io::Error, data: Value) -> Fault {
        let data = self.cons(data, Value::NIL);
        self.file_errno_data(string, error, data)
    }
    /// `report_file_errno` with DATA, a list spliced after the error text.
    pub(crate) fn file_errno_data(&mut self, string: &str, error: &std::io::Error, data: Value) -> Fault {
        let errno = crate::host::c_number(error).unwrap_or(0);
        let condition = match errno {
            libc::ENOENT => "file-missing",
            libc::EEXIST => "file-already-exists",
            libc::EACCES => "permission-denied",
            _ => "file-error",
        };
        let text = crate::host::error_text(errno);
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
        let multibyte = !text.is_ascii();
        let text = self.make_string(text.into_bytes(), multibyte);
        let tail = self.cons(text, data);
        let data = self.cons(message, tail);
        Fault::Signal(self.intern(condition), data)
    }

    /// The pid of a live real process (`process_send_signal`'s checks).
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
    /// `process_send_signal`. `CURRENT_GROUP` is nil, t or `lambda`. Returns t
    /// when SIGCONT made the status `run` (the caller runs `status_notify`).
    #[cfg(unix)]
    pub(crate) fn process_send_signal(&mut self, proc: Value, signo: i32, current_group: Value) -> Out {
        self.signal_target(proc)?;
        let (pid, pty_in) = { let p = self.process(proc)?; (p.pid, p.pty_in) };
        let mut gid = pid;
        if pty_in && current_group != Value::NIL {
            if let Some(fd) = self.channel(proc).and_then(|c| c.infd.as_ref()) {
                if let Some(ch) = sp::terminal_signal(fd.lend(), signo) {
                    self.process_send(proc, vec![ch], Writer::Waits)?;
                    return Ok(Value::NIL);
                }
                gid = sp::tty_pgrp(fd.lend()).map_or(pid, i64::from);
            }
            if current_group == self.intern("lambda") && gid == pid {
                return Ok(Value::NIL);
            }
        }
        let continued = signo == libc::SIGCONT;
        if continued {
            let run = self.intern("run");
            let p = self.process_mut(proc);
            p.raw_status = None;
            p.set(Slot::Status, run);
            self.process_tick(proc);
        }
        if self.remote_try_signal(proc, signo).is_none() && self.process(proc)?.alive {
            let gid = i32::try_from(gid).map_err(|_| Fault::Error("Invalid process group".into()))?;
            let _ = crate::host::kill(-gid, signo);
        }
        Ok(Value::from_bool(continued))
    }
    /// `Fprocess_running_child_p`.
    pub(crate) fn process_running_child(&mut self, proc: Value) -> Out {
        self.signal_target(proc)?;
        let pid = self.process(proc)?.pid;
        let gid = self.channel(proc).and_then(|c| c.infd.as_ref()).and_then(|fd| sp::tty_pgrp(fd.lend())).unwrap_or(-1);
        Ok(if i64::from(gid) == pid { Value::NIL } else if gid != -1 { Value::expect_fixnum(gid) } else { Value::TRUE })
    }
    /// delete-process's kill of a real process.
    #[cfg(unix)]
    pub(crate) fn process_kill_for_delete(&mut self, proc: Value) -> Result<bool> {
        let p = self.process_mut(proc);
        p.raw_status = None;
        let pid = p.pid;
        if std::mem::take(&mut p.alive) && self.remote_try_signal(proc, libc::SIGKILL).is_none() {
            let pid = i32::try_from(pid).map_err(|_| Fault::Error("Invalid process ID".into()))?;
            let _ = crate::host::kill(-pid, libc::SIGKILL);
            self.vm.subprocesses.deleted.push((pid, None));
        }
        if !self.process_infd(proc) { return Ok(false); }
        let status = self.process(proc)?.get(Slot::Status);
        let symbol = self.pair(status).map_or(status, |(head, _)| head);
        if symbol != self.intern("signal") && symbol != self.intern("exit") {
            let signal = self.intern("signal");
            let status = self.list(&[signal, Value::expect_fixnum(libc::SIGKILL)]);
            self.process_mut(proc).set(Slot::Status, status);
        }
        self.process_tick(proc);
        Ok(true)
    }
    /// `Fset_process_window_size`.
    #[cfg(unix)]
    pub(crate) fn process_window_size(&mut self, proc: Value, height: u16, width: u16) -> Out {
        self.process(proc)?;
        if self.process_type_is(proc, "network") { return Ok(Value::NIL); }
        if let Some(res) = self.remote_try_window_size(proc, width, height) { return Ok(res); }
        let size = rustix::termios::Winsize { ws_row: height, ws_col: width, ws_xpixel: 0, ws_ypixel: 0 };
        let set = match self.channel(proc).and_then(|c| c.infd.as_ref()) {
            // HOST(escape): a pty's window size, which the child sees (`set-process-window-size`)
            Some(fd) => rustix::termios::tcsetwinsize(fd, size),
            None => Err(rustix::io::Errno::BADF),
        };
        Ok(Value::from_bool(set.is_ok()))
    }
}

/// Parse a canonical `<N>` suffix (`N >= 1`, no leading zeros or sign).
fn parse_angle_suffix(rest: &[u8]) -> Option<usize> {
    let digits = rest.strip_prefix(b"<")?.strip_suffix(b">")?;
    if !matches!(digits.first(), Some(b'1'..=b'9')) { return None; }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Smallest `n >= 1` not present in `suffixes`.
fn smallest_unused_suffix(suffixes: &[usize]) -> usize {
    let mut seen = vec![false; suffixes.len()];
    for &n in suffixes {
        if let Some(slot) = seen.get_mut(n - 1) { *slot = true; }
    }
    1 + seen.iter().position(|&used| !used).unwrap_or(seen.len())
}

#[cfg(test)]
mod tests {
    use super::{Fault, Leaf, Slot, Value, Vm};

    fn make_named(cx: &mut Leaf<'_>, bytes: &[u8], multibyte: bool) -> (Value, Vec<u8>, bool) {
        let name = cx.make_string(bytes.to_vec(), multibyte);
        let Ok(proc) = cx.make_process(name) else { panic!("make-process") };
        let Ok(actual) = cx.process_slot(proc, Slot::Name) else { panic!("process-name") };
        let Some(view) = cx.string_ref(actual) else { panic!("name view") };
        (proc, view.bytes().to_vec(), view.is_multibyte())
    }

    #[test]
    fn formatting_a_status_preserves_the_pending_child_exit() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let name = cx.string("pending");
        let Ok(proc) = cx.make_process(name) else { panic!("make-process") };
        cx.process_mut(proc).raw_status = Some(if cfg!(windows) { 7 } else { 7 << 8 });
        let result = vm.eval_source(r#"(let ((p (get-process "pending")))
            (list (romacs--proc-status-message p)
                  (romacs--proc-get p 'raw-status-new)
                  (process-exit-status p)
                  (romacs--proc-get p 'raw-status-new)))"#).and_then(crate::Local::display);
        assert_eq!(result.as_deref(), Ok(r#"("run" t 7 nil)"#));
    }

    #[test]
    fn make_process_suffix_seeks_gaps_and_ignores_non_canonical_spellings() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let (base, bytes, _) = make_named(&mut cx, b"p", true);
        assert_eq!(bytes, b"p");
        for decoy in [
            &b"p<0>"[..],
            b"p<01>",
            b"p<+1>",
            b"p<-1>",
            b"p<>",
            b"p<1a>",
            b"p<2>",
            b"p<99999999999999999999999999999>",
        ] {
            let (_, got, _) = make_named(&mut cx, decoy, true);
            assert_eq!(got, decoy);
        }
        let (_, first, _) = make_named(&mut cx, b"p", true);
        assert_eq!(first, b"p<1>");
        let (_, third, _) = make_named(&mut cx, b"p", true);
        assert_eq!(third, b"p<3>");
        let (_, nested, _) = make_named(&mut cx, b"p<1>", true);
        assert_eq!(nested, b"p<1><1>");
        let (_, empty0, _) = make_named(&mut cx, b"", true);
        assert_eq!(empty0, b"");
        let (_, empty1, _) = make_named(&mut cx, b"", true);
        assert_eq!(empty1, b"<1>");
        assert!(cx.remove_process(base).is_ok());
        let fresh_name = cx.string("p");
        let Ok(reused) = cx.make_process(fresh_name) else { panic!("reuse base") };
        assert_eq!(cx.process_slot(reused, Slot::Name).ok(), Some(fresh_name));
    }

    #[test]
    fn make_process_preserves_unibyte_and_multibyte_representation() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        assert!(matches!(cx.make_process(Value::NIL), Err(Fault::Wrong("stringp", Value::NIL))));
        for (name, multibyte) in [(&b"\xffa"[..], false), ("café".as_bytes(), true)] {
            make_named(&mut cx, name, multibyte);
            let (_, actual, mode) = make_named(&mut cx, name, multibyte);
            assert_eq!(actual, [name, b"<1>"].concat());
            assert_eq!(mode, multibyte);
        }
        make_named(&mut cx, b"asc", false);
        let (_, actual, mode) = make_named(&mut cx, b"asc", true);
        assert!(mode);
        assert_eq!(actual, b"asc<1>");
    }
}
