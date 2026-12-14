//! Exercise a helper on its wire, bypassing the GUI service.

use romacs_keeper::spawn::{self, End, Spec};
use romacs_record::{Decoder, Hello, channel, record};
use romacs_vm_gui::terminal::proto;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub(super) struct Helper {
    child: spawn::Child,
    // Keep the control channel open for the entire terminal session.
    _control: UnixStream,
    stream: UnixStream,
    decoder: Decoder,
}

impl Helper {
    pub(super) fn open(cols: u16, rows: u16) -> Self {
        let binary = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("romacs-vm-gui");
        let spec = Spec {
            argv: vec![
                binary.as_os_str().as_bytes().to_vec(),
                b"--terminal-helper".to_vec(),
                b"/bin/sh".to_vec(),
            ],
            env: vec![b"PATH=/usr/bin:/bin".to_vec()],
            cwd: b"/tmp".to_vec(),
            umask: 0o022,
            setsid: true,
            fds: vec![(0, End::Null), (1, End::Null), (2, End::Null), (3, End::Socket)],
            ..Spec::default()
        };
        let mut child = spawn::spawn(&spec).unwrap();
        let our_ctrl = UnixStream::from(child.fds.remove(0));

        let (mut talk, helper_end) = UnixStream::pair().unwrap();
        channel::send_all(&our_ctrl, b"c", &[helper_end.as_fd()]).unwrap();
        #[cfg(target_os = "linux")]
        drop(helper_end);

        let mut wire = Vec::new();
        Hello { epoch: 0, pid: std::process::id(), classes: vec![proto::session_class()] }
            .record()
            .encode_into(&mut wire);
        talk.write_all(&wire).unwrap();
        talk.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let mut helper = Self { child, _control: our_ctrl, stream: talk, decoder: Decoder::default() };
        assert!(Hello::read(&helper.read()).is_ok());
        // macOS can flush a socket closed in flight. Keep it until the reply.
        #[cfg(target_os = "macos")]
        drop(helper_end);
        helper.send(proto::kind::OPEN, &[cols.to_le_bytes(), rows.to_le_bytes()].concat());
        helper
    }

    pub(super) fn send(&mut self, kind: u16, payload: &[u8]) {
        let mut buf = Vec::new();
        record::encode(0, proto::CLASS, kind, payload, &mut buf);
        self.stream.write_all(&buf).unwrap();
    }

    pub(super) fn input(&mut self, generation: u64, bytes: &[u8]) {
        let mut payload = generation.to_le_bytes().to_vec();
        payload.extend_from_slice(bytes);
        self.send(proto::kind::INPUT_GEN, &payload);
    }

    fn read(&mut self) -> record::Record {
        let mut buf = [0; 8192];
        loop {
            if let Some(record) = self.decoder.pop().unwrap() { return record; }
            let n = channel::receive(&self.stream, &mut buf, &mut Vec::new()).unwrap();
            assert!(n > 0, "helper closed unexpectedly");
            self.decoder.push(&buf[..n]);
        }
    }

    pub(super) fn damage(&mut self, deadline: Instant) -> Option<proto::Damage> {
        let mut parts = Vec::new();
        while Instant::now() < deadline {
            let record = self.read();
            match record.kind {
                proto::kind::PART => parts.extend_from_slice(&record.payload),
                proto::kind::DAMAGE => {
                    parts.extend_from_slice(&record.payload);
                    let damage = self.rows(&parts);
                    self.send(proto::kind::ACK, &damage.state.revision.to_le_bytes());
                    return Some(damage);
                }
                _ => {}
            }
        }
        None
    }

    fn rows(&mut self, header: &[u8]) -> proto::Damage {
        let mut incoming = proto::Incoming::start(header).unwrap();
        loop {
            let record = self.read();
            match record.kind {
                proto::kind::ROWS => incoming.push(&record.payload).unwrap(),
                proto::kind::COMMIT => return incoming.finish().unwrap(),
                _ => {}
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = spawn::signal(&self.child.pidfd, Some(self.child.pid), libc::SIGTERM);
    }
}
