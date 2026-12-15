//! What makes a process or a pipe on Windows, and signals or ends one: a
//! child started with `CreateProcessW` on pipes, as Unix's
//! (`make_unix.rs`) on its descriptors. A terminal, a socket and
//! `call-process` are refused yet, with the `file-error` a failed one
//! signals.
//!
//! A process asked for with a pseudoterminal gets pipes, as on Unix when no
//! pty can be allocated: `process-tty-name` then says nil.
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use crate::host::proc_windows;
use crate::subprocess::endpoint::{Endpoint, Registration};
use std::os::windows::io::OwnedHandle;

/// SIGKILL's number, which Windows's C library does not define.
const KILL: i32 = 9;

impl Leaf<'_> {
    /// WHAT, as "Processes are", refused as DOING, with DATA after the text.
    fn refused(&mut self, doing: &str, what: &str, data: Value) -> Fault {
        self.file_errno_data(doing, &crate::host::unavailable(what), data)
    }
    /// A source made of the registry's KEY, or the error of DOING.
    fn source(&mut self, key: std::io::Result<crate::subprocess::endpoint::WaitSource>, doing: &str) -> Result<Endpoint> {
        key.map(|key| Endpoint::Source(Registration(key))).map_err(|e| self.file_errno(doing, &e))
    }
    /// create_process: spawn ARGV (encoded strings, the program's absolute
    /// name first) with ENV in DIR, on pipes; STDERRPROC's pipe takes the
    /// child's standard error, else its output does.
    pub(crate) fn process_spawn(&mut self, proc: Value, argv: &[Vec<u8>], env: &[Vec<u8>], dir: &[u8], stderrproc: Value) -> Out {
        self.process(proc)?;
        let Some((program, args)) = argv.split_first() else { return Err(Fault::Error("No program to run".into())) };
        let input = proc_windows::pipe(false).map_err(|e| self.file_errno("Creating pipe", &e))?;
        let output = proc_windows::pipe(true).map_err(|e| self.file_errno("Creating pipe", &e))?;
        let error = self.stderr_end(stderrproc)?;
        let mut channel = Channel::default();
        channel.infd = Some(self.source(proc_windows::add_reader(output.ours), "Creating pipe")?);
        channel.outfd = Some(self.source(proc_windows::add_writer(input.ours), "Creating pipe")?);
        let run = self.sym("run");
        self.process_mut(proc).set(Slot::Status, run);
        let stdio = [&input.theirs, &output.theirs, error.as_ref().unwrap_or(&output.theirs)];
        let spec = proc_windows::Spawn { program, args, env, dir, stdio };
        let (pid, exit) = proc_windows::spawn(&spec).map_err(|e| self.file_errno("Spawning child process", &e))?;
        // The child's ends close here once it has its own, so the end of its output can come.
        drop((input.theirs, output.theirs, error));
        let exit = Registration(exit);
        let Ok(pid) = i32::try_from(pid) else {
            proc_windows::forget(pid);
            return Err(Fault::Error("A child's process id out of range".into()));
        };
        channel.pidfd = Some(Endpoint::Source(exit));
        channel.pid = pid;
        let filter = self.process(proc)?.get(Slot::Filter);
        let command = self.process(proc)?.get(Slot::Command);
        channel.reading = filter != Value::TRUE && command != Value::TRUE;
        let p = self.process_mut(proc);
        p.pid = i64::from(pid);
        p.alive = true;
        p.pty_in = false;
        p.pty_out = false;
        self.attach_channel(proc, channel);
        if stderrproc != Value::NIL && let Some(c) = self.channel_mut(stderrproc) {
            c.child_stdout = None;
        }
        Ok(proc)
    }
    /// STDERRPROC's pipe's write end, a duplicate for the child, as Unix's
    /// spawn takes it: its own output end closed first.
    fn stderr_end(&mut self, stderrproc: Value) -> Result<Option<OwnedHandle>> {
        if stderrproc == Value::NIL { return Ok(None); }
        let end = self.channel_mut(stderrproc).and_then(|c| {
            c.outfd = None;
            c.child_stdin = None;
            c.child_stdout.as_ref().map(sp::dup)
        }).transpose().map_err(|e| self.file_errno("Creating pipe", &e))?;
        Ok(match end { Some(Endpoint::Handle(handle)) => Some(handle), _ => None })
    }
    /// create_pty: refused. Where Unix has no terminal to give, the process
    /// is made without one; here that would pass for a process.
    pub(crate) fn process_pty_only(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        Err(self.refused("Opening pty", "Terminals are", Value::NIL))
    }
    /// make-pipe-process's two pipes: ours registered, the child's ends kept
    /// as plain handles (not inheritable) for a later child.
    pub(crate) fn process_pipe(&mut self, proc: Value) -> Out {
        let input = proc_windows::pipe(false).map_err(|e| self.file_errno("Creating pipe", &e))?;
        let output = proc_windows::pipe(true).map_err(|e| self.file_errno("Creating pipe", &e))?;
        let infd = self.source(proc_windows::add_reader(output.ours), "Creating pipe")?;
        let outfd = self.source(proc_windows::add_writer(input.ours), "Creating pipe")?;
        let channel = Channel {
            infd: Some(infd), outfd: Some(outfd),
            child_stdin: Some(Endpoint::Handle(input.theirs)), child_stdout: Some(Endpoint::Handle(output.theirs)),
            ..Channel::default()
        };
        self.attach_channel(proc, channel);
        Ok(proc)
    }
    /// make-network-process's socket: refused, a :nowait one too, which a
    /// `failed' status would pass off as a connection that was tried.
    pub(crate) fn process_network(&mut self, proc: Value, server: bool, _: bool, _: Target, contact: Value) -> Out {
        self.process(proc)?;
        Err(self.refused(if server { "make server process failed" } else { "make client process failed" }, "Network connections are", contact))
    }
    /// call_process's child: refused yet.
    #[expect(clippy::too_many_arguments, reason = "Unix's, which takes them all")]
    pub(crate) fn call_process_spawn(&mut self, _: &[Vec<u8>], _: &[Vec<u8>], _: &[u8], _: &[u8],
                                     _: CallOutput, _: CallOutput, _: bool) -> Result<Option<(i32, Option<Endpoint>)>> {
        Err(self.refused("Spawning child process", "Synchronous processes are", Value::NIL))
    }
    /// process_send_signal: SIGNO to PROC's child, if it runs, through what
    /// Windows has for it (`subprocess::signal`); a signal with no
    /// counterpart, or an interrupt no console carries, is an error, never
    /// done another way.
    pub(crate) fn process_send_signal(&mut self, proc: Value, signo: i32, _: Value) -> Out {
        self.signal_target(proc)?;
        let (pid, alive) = { let p = self.process(proc)?; (p.pid as i32, p.alive) };
        if alive && let Err(error) = sp::signal(pid, signo) {
            if error.kind() == std::io::ErrorKind::Unsupported { return Err(Fault::Error(error.to_string())); }
            return Err(self.file_errno("Signalling a process", &error));
        }
        Ok(Value::NIL)
    }
    /// delete-process's kill of a real process: its job ended, its input
    /// aborted (a write in flight cancelled), its exit left to the reaper.
    pub(crate) fn process_kill_for_delete(&mut self, proc: Value) -> Result<bool> {
        self.process_mut(proc).raw_status = None;
        let (alive, pid) = { let p = self.process(proc)?; (p.alive, p.pid as i32) };
        if alive {
            self.process_mut(proc).alive = false;
            let _ = sp::signal(pid, KILL);
            if let Some(Some(Endpoint::Source(input))) = self.channel_mut(proc).map(|c| c.outfd.take()) {
                proc_windows::abort(input.0);
            }
            self.vm.subprocesses.deleted.push((pid, None));
        }
        if !self.process_infd(proc) { return Ok(false); }
        let status = self.process(proc)?.get(Slot::Status);
        let symbol = self.pair(status).map_or(status, |(head, _)| head);
        if symbol != self.intern("signal") && symbol != self.intern("exit") {
            let signal = self.sym("signal");
            let status = self.list(&[signal, fixnum(KILL.into())]);
            self.process_mut(proc).set(Slot::Status, status);
        }
        self.process_tick(proc);
        Ok(true)
    }
    /// Fset_process_window_size: nil, as on Unix for a process with no
    /// terminal.
    pub(crate) fn process_window_size(&mut self, proc: Value, _: u16, _: u16) -> Out {
        self.process(proc)?;
        Ok(Value::NIL)
    }
}
