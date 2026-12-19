//! Process polls across parked turns. Rebuild interests when a turn resumes.
use super::{Leaf, Out, Result, Value, Vm, sp};
use super::super::gnutls::Handshake;
use crate::subprocess::{Channel, Wake};
use rustc_hash::{FxBuildHasher, FxHashMap};
use crate::subprocess::endpoint::{Held, READABLE, WaitSource};

/// The descriptors a process select polls, and the owner and meaning of each.
type SelectSet = (Vec<(WaitSource, i16)>, Vec<(Value, Wake)>);

/// What a process select's first half leaves (`process_select_prepare`):
/// its answer, or the descriptors to wait on until a deadline.
pub(crate) enum Select {
    Answer(Value),
    Wait(Vec<(WaitSource, i16)>, Option<std::time::Instant>),
}

impl Leaf<'_> {
    /// Avoid entering Lisp for an idle pipe. Use the same interests as
    /// the zero-time select, including connects, writes and internal TLS
    /// buffers. Leave errors and ready events to the full pass.
    pub(crate) fn process_channels_quiet(&mut self) -> bool {
        let (fds, owners) = self.select_set(Value::NIL, false, Value::NIL, None, true);
        self.decrypted(&owners).is_empty() && sp::poll_now(&fds).is_ok_and(|events| events.iter().all(|&event| event == 0))
    }

    fn decrypted(&mut self, owners: &[(Value, Wake)]) -> Vec<Value> {
        owners.iter().filter(|(_, w)| matches!(w, Wake::Read)).map(|(p, _)| *p)
            .filter(|&p| self.channel_mut(p).is_some_and(Channel::plaintext_pending))
            .collect()
    }

    /// One pass of `wait_reading_process_output`'s select, up to its wait:
    /// reap, and answer at once, or say what to wait on (`process_select_finish`
    /// then reads the wait). The answer is the process whose channel is
    /// readable (round robin), (connect PROC ERRNO REMOTE LOCAL) for a
    /// finished :nowait connection, `writable` when `SEND_PROC`, the process
    /// the waiting send writes, can take more, t when something else woke
    /// the wait or a status changed, or nil on timeout. The wait is on the
    /// descriptors `select_set` gives, for at most SECONDS (None: forever).
    /// With `READ_KBD`, as `wait_reading_process_output`'s `READ_KBD`, the
    /// keyboard's other sources wake it too: queued file notification
    /// events end it with `input`, unread, for `read_char` to handle.
    pub(crate) fn process_select_prepare(&mut self, wait_proc: Value, just_this: bool, seconds: Option<f64>,
                                         read_kbd: bool, send_proc: Value, shared: Option<WaitSource>) -> Result<Select> {
        if self.reaped_status() { return Ok(Select::Answer(Value::TRUE)); }
        let (mut fds, owners) = self.select_set(wait_proc, just_this, send_proc, shared, self.vm.process_turn());
        if read_kbd {
            fds.extend(self.vm.keyboard_notifications());
        }
        if wait_proc != Value::NIL && just_this && !self.process_infd(wait_proc) {
            return Ok(Select::Answer(self.intern("terminated")));
        }
        // Records a TLS session already decrypted wake no descriptor
        // (gnutls_record_check_pending in wait_reading_process_output).
        let decrypted = self.decrypted(&owners);
        if !decrypted.is_empty() {
            self.vm.subprocesses.activity += 1;
            return self.process_select_ready(&decrypted, Vec::new()).map(Select::Answer);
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
    /// Match WAITED and READY against the descriptors and interests
    /// the processes still hold when this turn resumes.
    pub(crate) fn process_select_finish(&mut self, wait_proc: Value, just_this: bool, read_kbd: bool, send_proc: Value,
                                        waited: &[(WaitSource, i16)], ready: std::result::Result<Vec<i16>, i32>) -> Out {
        let revents = ready.map_err(|errno| self.file_errno("Failed select", &crate::host::c_error(errno)))?;
        if let Some(quit) = self.vm.worker_quit() {
            return Err(quit);
        }
        if revents.iter().all(|&r| r == 0) {
            return Ok(Value::NIL);
        }
        if read_kbd && self.vm.keyboard_notifications().any(|watch| {
            waited.iter().zip(&revents).any(|(w, &r)| *w == watch && r != 0)
        }) {
            return Ok(self.intern("input"));
        }
        let named = self.process_read_fd(wait_proc);
        let (fds, owners) = self.select_set(wait_proc, just_this, send_proc, named, self.vm.process_turn());
        let remapped;
        let ready = if waited.starts_with(&fds) {
            &revents[..fds.len()]
        } else {
            remapped = remap_revents(waited, &revents, &fds);
            &remapped
        };
        self.vm.subprocesses.activity += 1;
        self.reap_children();
        // A peer will drain the same wake. Reading something else and
        // parking again would leave this turn asleep on an empty pipe.
        if named.is_some_and(|fd| self.vm.owner_turns.reserves_channel(fd))
            && owners.iter().zip(ready).any(|(&(p, wake), &r)| p == wait_proc && matches!(wake, Wake::Read) && r != 0) {
            return Ok(wait_proc);
        }
        self.process_select_woken(ready, &owners)
    }
    /// Flush queued writes. A finished :nowait connection takes precedence
    /// over ordinary output, which in turn precedes a send's writable event
    /// (the send's last bytes are still pending).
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
                Wake::Write => {
                    if let Some(channel) = self.channel_mut(proc) && channel.process_flush().is_err() {
                        channel.outfd = None;
                    }
                }
                Wake::Writable => writable = true,
                Wake::Connect => connected.push(proc),
                Wake::Handshake => match self.gnutls_handshake_poll(proc) {
                    Handshake::Pending => {}
                    Handshake::Ready => return Ok(self.tls_event(proc, Value::TRUE)),
                    Handshake::Failed(code) => {
                        let code = self.gnutls_make_error(code);
                        return Ok(self.tls_event(proc, code));
                    }
                },
                Wake::Child => {}
            }
        }
        if writable && readable.is_empty() {
            return Ok(self.intern("writable"));
        }
        self.process_select_ready(&readable, connected)
    }
    /// (tls PROC RESULT): PROC's handshake ended, with `gnutls_make_error`'s
    /// RESULT.
    fn tls_event(&mut self, proc: Value, result: Value) -> Value {
        let tls = self.intern("tls");
        self.list(&[tls, proc, result])
    }
    /// The descriptors the wait selects on, with what each readiness means:
    /// `WAIT_PROC`'s alone when `JUST_THIS`, else every process's.
    /// Only `SEND_PROC` polls its own `Writer::Send` queue. Only a parking
    /// wait naming the same process can share a parked wait's wake.
    fn select_set(&mut self, wait_proc: Value, just_this: bool, send_proc: Value, shared: Option<WaitSource>, idle: bool) -> SelectSet {
        let mut fds = Vec::new();
        let mut owners = Vec::new();
        let mut named = (wait_proc != Value::NIL && just_this).then_some(wait_proc);
        let mut tail = if named.is_some() { Value::NIL } else { self.process_alist() };
        while let Some(proc) = named.take().or_else(|| self.next_process(&mut tail).map(|(_, p)| p)) {
            let Some(channel) = self.channel(proc) else { continue };
            for ((fd, events), wake) in channel.interests(just_this && proc == wait_proc, proc == send_proc) {
                if Some(fd) != shared && self.vm.owner_turns.reserves_channel(fd) { continue; }
                if matches!(wake, Wake::Read) && proc != wait_proc && proc != send_proc && self.output_holder(proc, idle).is_some() {
                    continue;
                }
                fds.push((fd, events));
                owners.push((proc, wake));
            }
        }
        (fds, owners)
    }
    /// What the wait selected: a finished connection, else the readable
    /// process to read, chosen as `wait_reading_process_output` chooses.
    fn process_select_ready(&mut self, readable: &[Value], connected: Vec<Value>) -> Out {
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
        let serial = |p| self.process_if(p).map_or(0, |p| p.serial);
        let chosen = if prioritize { None } else { readable.iter().copied().find(|&p| serial(p) > last) }
            .unwrap_or(readable[0]);
        self.vm.subprocesses.last_read = serial(chosen);
        Ok(chosen)
    }
}

impl Vm {

    /// Both keyboard waits watch inotify and the native file watcher.
    fn keyboard_notifications(&self) -> impl Iterator<Item = (WaitSource, i16)> {
        [self.inotify.as_ref().map(Held::source), self.file_watch.wake_fd()]
            .into_iter().flatten().map(|fd| (fd, READABLE))
    }

    /// The descriptors of every process the wait selects on, each with the
    /// poll events it waits for: what an owner's loop waits on beside its
    /// spawner (`romacs--isolate-wait`).
    pub(crate) fn process_fds(&mut self) -> Vec<(WaitSource, i16)> {
        let idle = self.process_turn();
        Leaf::new(self).select_set(Value::NIL, false, Value::NIL, None, idle).0
    }

    /// The descriptors the command loop's idle wait watches with the
    /// keyboard, as `wait_reading_process_output` selects on every process's
    /// (process.c:5358), each with the poll events it waits for.  They stay
    /// open while the VM runs no Lisp.
    pub fn process_wait_fds(&mut self) -> Vec<(WaitSource, i16)> {
        // The host also watches parked turns' polls. Only include channels
        // the idle pass can actually service here.
        self.input_wait_fds(true)
    }

    pub(crate) fn input_wait_fds(&mut self, idle: bool) -> Vec<(WaitSource, i16)> {
        let mut fds = Leaf::new(self).select_set(Value::NIL, false, Value::NIL, None, idle).0;
        // The isolates' sockets and workers' pidfds wake the same wait,
        // and so do file notification events, the keyboard's.
        fds.extend(self.isolate_fds());
        fds.extend(self.keyboard_notifications());
        fds
    }
}

/// Remap poll `revents` from `waited` descriptors to `fds`, taking the
/// first matching `(fd, events)` entry in `waited` for each element of `fds`.
fn remap_revents(waited: &[(WaitSource, i16)], revents: &[i16], fds: &[(WaitSource, i16)]) -> Vec<i16> {
    let mut first = FxHashMap::with_capacity_and_hasher(waited.len(), FxBuildHasher);
    for (&key, &event) in waited.iter().zip(revents) {
        first.entry(key).or_insert(event);
    }
    fds.iter().map(|fd| first.get(fd).copied().unwrap_or(0)).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Leaf, Value, Vm, remap_revents, sp};
    use std::os::fd::AsFd;

    fn pipe(cx: &mut Leaf<'_>) -> Value {
        let name = cx.string("pipe");
        let Ok(proc) = cx.make_process(name) else { panic!("make-process") };
        assert!(cx.process_pipe(proc).is_ok());
        cx.set_process_reading(proc, true);
        proc
    }

    #[test]
    fn remap_revents_uses_first_position_and_preserves_order_and_duplicates() {
        let waited = [
            (10, libc::POLLIN),
            (11, libc::POLLIN),
            (10, libc::POLLIN),
            (11, libc::POLLOUT),
            (12, libc::POLLIN),
            (12, libc::POLLIN),
        ];
        let revents = [
            0,
            libc::POLLIN,
            libc::POLLHUP,
            libc::POLLOUT,
            libc::POLLIN,
            libc::POLLERR,
        ];
        let fds = [
            (12, libc::POLLIN),
            (99, libc::POLLIN),
            (10, libc::POLLIN),
            (11, libc::POLLOUT),
            (12, libc::POLLIN),
            (11, libc::POLLIN),
        ];
        assert_eq!(
            remap_revents(&waited, &revents, &fds),
            vec![libc::POLLIN, 0, 0, libc::POLLOUT, libc::POLLIN, libc::POLLIN]
        );
        assert_eq!(remap_revents(&[], &[], &[(10, libc::POLLIN)]), vec![0]);
    }

    #[test]
    fn resumed_wait_matches_the_ready_descriptor_after_interests_change() -> std::io::Result<()> {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let ready = pipe(&mut cx);
        let other = pipe(&mut cx);
        let nil = Value::NIL;
        let (waited, _) = cx.select_set(nil, false, nil, None, false);
        assert!(cx.process_channels_quiet());
        let Some(writer) = cx.channel(ready).and_then(|c| c.child_stdout.as_ref()) else { panic!("pipe writer") };
        assert_eq!(sp::write(writer.as_fd(), b"x")?, 1);
        assert!(!cx.process_channels_quiet());
        let events = sp::poll_now(&waited)?;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], 0);
        // The second descriptor is now first. A positional zip loses its wake.
        cx.set_process_reading(other, false);
        assert_eq!(cx.process_select_finish(nil, false, false, nil, &waited, Ok(events)).ok(), Some(ready));
        cx.set_process_reading(ready, false);
        assert!(cx.process_channels_quiet());
        Ok(())
    }

    #[test]
    fn resumed_wait_uses_first_matching_waited_entry_on_duplicate() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let ready = pipe(&mut cx);
        let other = pipe(&mut cx);
        let nil = Value::NIL;
        let (mut waited, _) = cx.select_set(nil, false, nil, None, false);
        let Some(ready_fd) = cx.process_read_fd(ready) else { panic!("pipe fd") };
        let ready_entry = (ready_fd, libc::POLLIN);
        let Some(first_pos) = waited.iter().position(|&w| w == ready_entry) else { panic!("ready entry") };
        waited.push(ready_entry);
        cx.set_process_reading(other, false);

        let mut events = vec![0; waited.len()];
        let last = events.len() - 1;
        events[last] = libc::POLLIN;
        assert_eq!(cx.process_select_finish(nil, false, false, nil, &waited, Ok(events)).ok(), Some(Value::TRUE));

        let mut events = vec![0; waited.len()];
        events[first_pos] = libc::POLLIN;
        assert_eq!(cx.process_select_finish(nil, false, false, nil, &waited, Ok(events)).ok(), Some(ready));
    }
}
