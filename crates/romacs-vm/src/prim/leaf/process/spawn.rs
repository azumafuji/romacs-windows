//! Asynchronous and synchronous process creation. The native spawn takes
//! ownership of the child's descriptors in either case.
#[cfg(unix)]
use super::{Channel, Leaf, Out, Result, Slot, Value, sp};
#[cfg(unix)]
use crate::host;
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;

/// Where `call_process` sends a child stream.
pub(crate) enum CallOutput {
    /// Use the normal output stream: a pipe for stdout, stdout for stderr.
    Output,
    Discard,
    File(Vec<u8>),
}

/// `call_process`'s child: ARGV run in DIR with ENV and INFILE on its stdin.
/// OUTPUT is `pipe' (collect), `discard', or a file; ERROR is t (as output),
/// nil (discard) or a file. WAIT: the caller waits for the child.
pub(crate) struct CallSpec { pub argv: Vec<Vec<u8>>, pub env: Vec<Vec<u8>>, pub dir: Vec<u8>, pub infile: Vec<u8>,
                             pub output: CallOutput, pub error: CallOutput, pub wait: bool, pub verbatim: bool }

#[cfg(unix)]
impl Leaf<'_> {
    /// `create_process`: spawn ARGV (encoded strings) with ENV in DIR, wiring
    /// pipes or a pty per PROC's pty flags and STDERRPROC's pipe.
    pub(crate) fn process_spawn(&mut self, proc: Value, argv: &[Vec<u8>], env: &[Vec<u8>], dir: &[u8], stderrproc: Value, _verbatim: bool) -> Out {
        let process = self.process(proc)?;
        let (pty_in, pty_out) = (process.pty_in, process.pty_out);
        let pty = if pty_in || pty_out {
            sp::Pty::open().map_err(|e| self.file_errno("Opening pty", &e))?
        } else { None };
        let input = pty.as_ref().filter(|_| pty_in);
        let output = pty.as_ref().filter(|_| pty_out);
        let (mut channel, child) = Channel::child_pipes(input, output, self.channel_mut(stderrproc))
            .map_err(|e| self.file_errno("Creating pipe", &e))?;
        let run = self.intern("run");
        self.process_mut(proc).set(Slot::Status, run);
        let pid = sp::spawn(argv, env, dir, child, input.is_some()).map_err(|e| self.file_errno("Doing vfork", &e))?;
        channel.pidfd = host::pidfd_open(pid);
        channel.pid = pid;
        let name = pty.map(|pty| self.make_string(pty.name, false));
        self.process_mut(proc).started(&mut channel, i64::from(pid), name, pty_in && name.is_some(), pty_out && name.is_some());
        self.attach_channel(proc, channel);
        if let Some(c) = self.channel_mut(stderrproc) { c.child_stdout = None; }
        Ok(proc)
    }

    /// `create_pty`: a pty-only process (make-process without :command).
    pub(crate) fn process_pty_only(&mut self, proc: Value) -> Out {
        let p = self.process(proc)?;
        if (p.pty_in || p.pty_out) && let Some(pty) = sp::Pty::open().map_err(|e| self.file_errno("Opening pty", &e))? {
            let (mut channel, name) = pty.into_channel().map_err(|e| self.file_errno("Opening pty", &e))?;
            let name = self.make_string(name, false);
            let run = self.intern("run");
            let p = self.process_mut(proc);
            channel.reading = p.get(Slot::Filter) != Value::TRUE;
            p.pty_in = true;
            p.pty_out = true;
            p.set(Slot::Status, run);
            p.set(Slot::TtyName, name);
            self.attach_channel(proc, channel);
        }
        self.process_mut(proc).pid = -2;
        Ok(proc)
    }

    /// A pipe process keeps the ends that a child would have taken.
    pub(crate) fn process_pipe(&mut self, proc: Value) -> Out {
        let (mut channel, child) = Channel::child_pipes(None, None, None).map_err(|e| self.file_errno("Creating pipe", &e))?;
        channel.child_stdin = Some(child.stdin);
        channel.child_stdout = Some(child.stdout);
        self.attach_channel(proc, channel);
        Ok(proc)
    }

    pub(super) fn open_null(&mut self) -> Result<OwnedFd> {
        host::open_output("/dev/null", host::OpenOptions::new().write(true))
            .map(OwnedFd::from).map_err(|e| self.file_errno("Opening null device", &e))
    }

    fn call_output(&mut self, spec: CallOutput, what: &str) -> Result<Option<OwnedFd>> {
        match spec {
            CallOutput::Discard => self.open_null().map(Some),
            CallOutput::File(name) => {
                let file = host::open_output(OsStr::from_bytes(&name), host::OpenOptions::new().write(true).create(true).truncate(true))
                    .map_err(|e| { let name = self.make_string(name, false); self.file_errno_value(what, &e, name) })?;
                Ok(Some(file.into()))
            }
            CallOutput::Output => Ok(None),
        }
    }

    /// `call_process`'s child CALL, run synchronously. With WAIT nil, record
    /// the child for reaping and return None; else its pid and the pipe its
    /// output comes from (OUTPUT `pipe`), for `call_process_wait`.
    pub(in crate::prim::leaf) fn call_process_spawn(&mut self, call: CallSpec) -> Result<Option<(i32, Option<OwnedFd>)>> {
        let CallSpec { argv, env, dir, infile, output, error, wait, verbatim: _ } = call;
        let stdin = host::open_child_input(OsStr::from_bytes(&infile)).map_err(|e| {
            let name = self.make_string(infile, false);
            self.file_errno_value("Opening process input file", &e, name)
        })?;
        let (reader, stdout) = if let Some(fd) = self.call_output(output, "Opening process output file")? {
            (None, fd)
        } else {
            let (read, write) = host::pipe().map_err(|e| self.file_errno("Creating process pipe", &e))?;
            (Some(read), write)
        };
        let stderr = self.call_output(error, "Cannot redirect stderr")?;
        let child = sp::ChildFds { stdin, stdout, stderr };
        let pid = sp::spawn(&argv, &env, &dir, child, false).map_err(|e| self.file_errno("Doing vfork", &e))?;
        if !wait {
            self.vm.subprocesses.deleted.push((pid, None));
            return Ok(None);
        }
        Ok(Some((pid, reader)))
    }
}
