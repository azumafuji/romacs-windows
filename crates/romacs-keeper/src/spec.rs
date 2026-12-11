//! What a spawn is asked for and what becomes of the child, as records
//! carry them: plain data, read and written alike on every system.
//! [`crate::spawn`], which acts on them, needs Unix.

use romacs_record::{Error, Reader, Writer};

use crate::proto::count;

/// What a child's descriptor is, and so what the spawner keeps of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// `/dev/null`; nothing is kept.
    Null,
    /// The read end of a pipe; the spawner keeps the write end.
    Reads,
    /// The write end of a pipe; the spawner keeps the read end.
    Writes,
    /// One end of a stream socketpair; the spawner keeps the other.
    Socket,
    /// The spec's one pty, as the child's controlling terminal when the
    /// spec asks for a session. The spawner keeps the master, once, at the
    /// first such slot.
    Pty,
}

/// Everything a child's start depends on.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Spec {
    /// The program (looked up in no path) and its arguments.
    pub argv: Vec<Vec<u8>>,
    /// The whole environment, `NAME=value` each.
    pub env: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    pub umask: u32,
    /// `(resource, soft, hard)` for `setrlimit`.
    pub limits: Vec<(u32, u64, u64)>,
    /// The blocked signals: bit N-1 for signal N.
    pub sigmask: u64,
    /// Whether the child leads a new session (and takes the pty as its
    /// controlling terminal).
    pub setsid: bool,
    /// The child's descriptors, by number. Every other one is closed.
    pub fds: Vec<(u32, End)>,
    /// The pty's columns and rows.
    pub pty_size: (u16, u16),
}

impl Spec {
    #[must_use]
    pub fn write(&self, mut w: Writer) -> Writer {
        let list = |mut w: Writer, items: &[Vec<u8>]| {
            w = w.u32(count(items.len()));
            items.iter().fold(w, |w, item| w.bytes(item))
        };
        w = list(w, &self.argv);
        w = list(w, &self.env);
        w = w.bytes(&self.cwd).u32(self.umask).u32(count(self.limits.len()));
        for &(resource, soft, hard) in &self.limits {
            w = w.u32(resource).u64(soft).u64(hard);
        }
        w = w.u64(self.sigmask).u8(u8::from(self.setsid)).u32(count(self.fds.len()));
        for &(fd, end) in &self.fds {
            w = w.u32(fd).u8(end as u8);
        }
        w.u16(self.pty_size.0).u16(self.pty_size.1)
    }

    /// # Errors
    /// [`Error::Truncated`], also for an end this build does not know.
    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        fn list(r: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, Error> {
            (0..r.u32()?).map(|_| r.bytes().map(<[u8]>::to_vec)).collect()
        }
        let (argv, env) = (list(r)?, list(r)?);
        let (cwd, umask) = (r.bytes()?.to_vec(), r.u32()?);
        let limits = (0..r.u32()?).map(|_| Ok((r.u32()?, r.u64()?, r.u64()?))).collect::<Result<_, Error>>()?;
        let (sigmask, setsid) = (r.u64()?, r.u8()? != 0);
        let fds = (0..r.u32()?).map(|_| {
            let (fd, end) = (r.u32()?, r.u8()?);
            let end = [End::Null, End::Reads, End::Writes, End::Socket, End::Pty].into_iter().find(|e| *e as u8 == end).ok_or(Error::Truncated)?;
            Ok((fd, end))
        }).collect::<Result<_, Error>>()?;
        Ok(Self { argv, env, cwd, umask, limits, sigmask, setsid, fds, pty_size: (r.u16()?, r.u16()?) })
    }
}

/// What a parent last learned of a child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Exited(i32),
    /// Killed by this signal.
    Signaled(i32),
    /// Stopped by this signal.
    Stopped(i32),
    Continued,
}

impl Status {
    #[must_use]
    pub fn ended(self) -> bool { matches!(self, Status::Exited(_) | Status::Signaled(_)) }

    #[must_use]
    pub fn write(self, w: Writer) -> Writer {
        let (tag, value) = match self {
            Status::Running => (0, 0),
            Status::Exited(code) => (1, code),
            Status::Signaled(signal) => (2, signal),
            Status::Stopped(signal) => (3, signal),
            Status::Continued => (4, 0),
        };
        w.u8(tag).u32(value.cast_unsigned())
    }

    /// # Errors
    /// [`Error::Truncated`].
    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let (tag, value) = (r.u8()?, r.u32()?.cast_signed());
        Ok(match tag {
            1 => Status::Exited(value),
            2 => Status::Signaled(value),
            3 => Status::Stopped(value),
            4 => Status::Continued,
            _ => Status::Running,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec {
            argv: vec![b"sh".to_vec(), b"-c".to_vec()], env: vec![b"A=\xff".to_vec()], cwd: b"/".to_vec(), umask: 0o22,
            limits: vec![(7, 1, u64::MAX)], sigmask: 1 << 63, setsid: true,
            fds: vec![(0, End::Null), (1, End::Reads), (2, End::Writes), (3, End::Socket), (9, End::Pty)], pty_size: (80, 24),
        }
    }

    /// The bytes themselves: a keeper and a session of different builds, or
    /// systems, must agree on them.
    #[test]
    fn a_spec_is_the_same_bytes_everywhere_and_reads_back() {
        let bytes = spec().write(Writer::default()).finish();
        let expected: &[&[u8]] = &[
            &[2, 0, 0, 0], &[2, 0, 0, 0], b"sh", &[2, 0, 0, 0], b"-c", // argv
            &[1, 0, 0, 0], &[3, 0, 0, 0], b"A=\xff", // env
            &[1, 0, 0, 0], b"/", &[18, 0, 0, 0], // cwd, umask
            &[1, 0, 0, 0], &[7, 0, 0, 0], &[1, 0, 0, 0, 0, 0, 0, 0], &[0xff; 8], // limits
            &[0, 0, 0, 0, 0, 0, 0, 0x80], &[1], // sigmask, setsid
            &[5, 0, 0, 0], &[0, 0, 0, 0, 0], &[1, 0, 0, 0, 1], &[2, 0, 0, 0, 2], &[3, 0, 0, 0, 3], &[9, 0, 0, 0, 4], // fds
            &[80, 0, 24, 0], // the pty's size
        ];
        assert_eq!(bytes, expected.concat());
        let mut reader = Reader(&bytes);
        assert_eq!(Spec::read(&mut reader), Ok(spec()));
        assert!(reader.is_empty());
    }

    #[test]
    fn a_short_spec_or_an_unknown_end_is_an_error() {
        let mut bytes = spec().write(Writer::default()).finish();
        for cut in 0..bytes.len() {
            assert_eq!(Spec::read(&mut Reader(&bytes[..cut])), Err(Error::Truncated), "cut at {cut}");
        }
        let last_end = bytes.len() - 5;
        assert_eq!(bytes[last_end], End::Pty as u8);
        bytes[last_end] = 5;
        assert_eq!(Spec::read(&mut Reader(&bytes)), Err(Error::Truncated));
    }

    #[test]
    fn every_status_is_the_same_bytes_everywhere_and_reads_back() {
        for (status, bytes, ended) in [
            (Status::Running, [0, 0, 0, 0, 0], false), (Status::Exited(3), [1, 3, 0, 0, 0], true), (Status::Exited(-1), [1, 255, 255, 255, 255], true),
            (Status::Signaled(9), [2, 9, 0, 0, 0], true), (Status::Stopped(19), [3, 19, 0, 0, 0], false), (Status::Continued, [4, 0, 0, 0, 0], false),
        ] {
            assert_eq!(status.write(Writer::default()).finish(), bytes);
            assert_eq!((Status::read(&mut Reader(&bytes)), status.ended()), (Ok(status), ended));
        }
    }
}
