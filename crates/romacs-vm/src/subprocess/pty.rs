//! Parent and child ends of a process connection, with optional PTY.
use super::{Channel, ChildFds, dup, platform, set_nonblocking};
use rustix::termios::Termios;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

pub(crate) struct Pty {
    master: OwnedFd,
    tty: OwnedFd,
    pub name: Vec<u8>,
}

impl Pty {
    /// Allocation failure falls back to pipes. An allocated but unopenable
    /// terminal is an error.
    pub(crate) fn open() -> io::Result<Option<Self>> {
        let Ok((master, name)) = crate::host::allocate_pty() else { return Ok(None) };
        let tty = crate::host::open_tty(&name)?;
        Ok(Some(Self { master, tty, name }))
    }

    fn ends(&self) -> io::Result<(OwnedFd, OwnedFd)> {
        Ok((dup(&self.master)?, dup(&self.tty)?))
    }

    pub(crate) fn into_channel(self) -> io::Result<(Channel, Vec<u8>)> {
        set_nonblocking(self.master.as_fd())?;
        let channel = Channel {
            outfd: Some(dup(&self.master)?), infd: Some(self.master),
            child_stdin: Some(self.tty), ..Channel::default()
        };
        Ok((channel, self.name))
    }
}

impl Channel {
    /// A pipe in each direction unless that direction uses the PTY.
    /// A separate stderr process lends its child end until spawn succeeds.
    pub(crate) fn child_pipes(input: Option<&Pty>, output: Option<&Pty>, stderr: Option<&mut Self>) -> io::Result<(Self, ChildFds)> {
        let (outfd, stdin) = if let Some(pty) = input {
            pty.ends()?
        } else {
            let (read, write) = crate::host::pipe()?;
            (write, read)
        };
        let (infd, stdout) = output.map_or_else(crate::host::pipe, Pty::ends)?;
        let stderr = if let Some(channel) = stderr {
            channel.outfd = None;
            channel.child_stdin = None;
            channel.child_stdout.as_ref().map(dup).transpose()?
        } else { None };
        for fd in [&infd, &outfd] { set_nonblocking(fd.as_fd())?; }
        if let Some(pty) = output { child_setup_tty(pty.tty.as_fd()); }
        let channel = Self { infd: Some(infd), outfd: Some(outfd), ..Self::default() };
        Ok((channel, ChildFds { stdin, stdout, stderr }))
    }
}

/// The terminal modes of the pty on FD, or None if it is not one.
fn terminal_modes(fd: BorrowedFd<'_>) -> Option<Termios> {
    // HOST(pure): a terminal's modes: a query
    rustix::termios::tcgetattr(fd).ok()
}

/// sysdep.c `child_setup_tty`: the terminal modes a pty child starts with.
fn child_setup_tty(fd: BorrowedFd<'_>) {
    use rustix::termios::{ControlModes, InputModes, LocalModes, OptionalActions, OutputModes, SpecialCodeIndex};
    let Some(mut s) = terminal_modes(fd) else { return };
    s.output_modes |= OutputModes::OPOST;
    s.output_modes &= !OutputModes::ONLCR;
    s.output_modes &= !(OutputModes::NLDLY | OutputModes::CRDLY | OutputModes::TABDLY | OutputModes::BSDLY
        | OutputModes::VTDLY | OutputModes::FFDLY);
    s.local_modes &= !LocalModes::ECHO;
    s.local_modes |= LocalModes::ISIG;
    s.input_modes &= !(platform::IUCLC | InputModes::ISTRIP);
    s.output_modes &= !(platform::OLCUC | OutputModes::TAB3);
    s.control_modes = (s.control_modes & !ControlModes::CSIZE) | ControlModes::CS8;
    s.special_codes[SpecialCodeIndex::VERASE] = 0xff;
    s.special_codes[SpecialCodeIndex::VKILL] = 0xff;
    // GNU keeps ICANON on and sets VEOF to C-d (sysdep.c:588-606).
    s.local_modes |= LocalModes::ICANON;
    s.special_codes[SpecialCodeIndex::VEOF] = 4;
    s.special_codes[SpecialCodeIndex::VEOL] = 0xff;
    // HOST(pure): in-process: the modes of a pty this session made, before any child has it
    let _ = rustix::termios::tcsetattr(fd, OptionalActions::Now, &s);
}

/// The pty's end-of-file character (`process_send_eof` sends it).
pub(crate) fn tty_eof_char(fd: BorrowedFd<'_>) -> u8 {
    terminal_modes(fd).map_or(4, |s| s.special_codes[rustix::termios::SpecialCodeIndex::VEOF])
}

/// `emacs_get_tty_pgrp`: the foreground group of the pty on FD.
pub(crate) fn tty_pgrp(fd: BorrowedFd<'_>) -> Option<i32> {
    // HOST(pure): a terminal's foreground process group: a query
    rustix::termios::tcgetpgrp(fd).ok().map(rustix::process::Pid::as_raw_nonzero).map(std::num::NonZeroI32::get)
}

/// A terminal signal first tries the configured control character.
pub(crate) fn terminal_signal(fd: BorrowedFd<'_>, signo: i32) -> Option<u8> {
    use rustix::termios::SpecialCodeIndex;
    let index = match signo {
        libc::SIGINT => SpecialCodeIndex::VINTR,
        libc::SIGQUIT => SpecialCodeIndex::VQUIT,
        libc::SIGTSTP => SpecialCodeIndex::VSUSP,
        _ => return None,
    };
    let ch = terminal_modes(fd)?.special_codes[index];
    (ch != 0xff && ch != 0).then_some(ch)
}
