//! Event-loop wait multiplexer for the GUI host: input events, native host
//! wakes (renders, image decodes, terminals, browser, background processes,
//! signals), subprocess descriptors, and deadlines.

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use romacs_core::turn::WaitSource;
use romacs_display_runtime::thread_comm::InputEvent;
use std::sync::Arc;
use std::time::Duration;

/// Coalescing wake signal shared by every native host producer.
#[derive(Clone)]
pub struct HostWake {
    signal: Sender<()>,
    ready: Receiver<()>,
}

impl Default for HostWake {
    fn default() -> Self {
        let (signal, ready) = bounded(1);
        Self { signal, ready }
    }
}

impl HostWake {
    /// Wake the host wait at most once until the waiter consumes it.
    pub fn wake(&self) {
        let _ = self.signal.try_send(());
    }

    /// Receiver polled by [`wait`].
    #[must_use]
    pub fn ready(&self) -> Receiver<()> {
        self.ready.clone()
    }

    /// Callback handle for subsystems that wake the host loop off-thread.
    #[must_use]
    pub fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let signal = self.signal.clone();
        Arc::new(move || {
            let _ = signal.try_send(());
        })
    }

    /// Consume any pending wake token.
    pub fn drain(&self) {
        while self.ready.try_recv().is_ok() {}
    }
}

/// What woke [`wait`].
pub enum Wake {
    Input(InputEvent),
    /// Any native background source signalled [`HostWake`].
    Native,
    /// One of `processes` became ready.
    Process,
    Timeout,
    Closed,
}

/// What wakes the loop now, without waiting: input first, then a native
/// wake, then process output.
pub(super) fn ready(input: &Receiver<InputEvent>, native: &Receiver<()>, processes: &[(WaitSource, i16)]) -> Option<Wake> {
    queued(input, native).or_else(|| (!processes.is_empty() && romacs_vm::ready_now(processes)).then_some(Wake::Process))
}

fn queued(input: &Receiver<InputEvent>, native: &Receiver<()>) -> Option<Wake> {
    match input.try_recv() {
        Ok(event) => return Some(Wake::Input(event)),
        Err(TryRecvError::Disconnected) => return Some(Wake::Closed),
        Err(TryRecvError::Empty) => {}
    }
    match native.try_recv() {
        Ok(()) => Some(Wake::Native),
        Err(TryRecvError::Disconnected) => Some(Wake::Closed),
        Err(TryRecvError::Empty) => None,
    }
}

/// Block for input, a native wake, one of `processes` (`Vm::process_wait_fds`),
/// or `timeout`, giving input highest priority.
pub fn wait(
    input: &Receiver<InputEvent>,
    native: &Receiver<()>,
    timeout: Option<Duration>,
    processes: &[(WaitSource, i16)],
) -> Wake {
    // A yielded command is runnable now. Sample once instead of
    // arming a process watch for each chunk.
    if timeout == Some(Duration::ZERO) {
        return watched(|| ready(input, native, processes).unwrap_or(Wake::Timeout));
    }
    let deadline = timeout.map_or_else(crossbeam_channel::never, crossbeam_channel::after);
    if !processes.is_empty() && let Some(wake) = queued(input, native) {
        return watched(|| wake);
    }
    let (signal, process) = bounded(1);
    let _watch = if processes.is_empty() {
        None
    } else {
        romacs_vm::ProcessWatch::start(processes.to_vec(), move || {
            let _ = signal.try_send(());
        })
        .ok()
    };
    watched(|| crossbeam_channel::select_biased! {
        recv(input) -> event => event.map_or(Wake::Closed, Wake::Input),
        recv(native) -> event => if event.is_ok() { Wake::Native } else { Wake::Closed },
        recv(process) -> _ => Wake::Process,
        recv(deadline) -> _ => Wake::Timeout,
    })
}

// Even a zero-time poll ends the work span that delayed a queued key.
fn watched(receive: impl FnOnce() -> Wake) -> Wake {
    crate::watchdog::waiting();
    let wake = receive();
    crate::watchdog::working();
    wake
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescing_wakes_once_and_rearms_after_consume() {
        let wake = HostWake::default();
        let ready = wake.ready();
        for _ in 0..100 {
            wake.wake();
        }
        assert_eq!(ready.len(), 1);
        ready.recv().unwrap();
        assert!(ready.is_empty());
        wake.wake();
        assert!(ready.try_recv().is_ok(), "rearmed after drain");
    }

    #[cfg(unix)]
    #[test]
    fn expired_wait_samples_keys_then_native_then_process_output() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let _guard = crate::watchdog::lock_tests();
        let wake = HostWake::default();
        let ready = wake.ready();
        let (keys, input) = bounded(1);
        let (read, mut write) = std::os::unix::net::UnixStream::pair().unwrap();
        let sample = || wait(&input, &ready, Some(Duration::ZERO), &[(read.as_raw_fd(), libc::POLLIN)]);
        assert!(matches!(sample(), Wake::Timeout));
        write.write_all(b"x").unwrap();
        wake.wake();
        keys.send(InputEvent::WindowClose { emacs_frame_id: 0 }).unwrap();
        assert!(matches!(sample(), Wake::Input(_)));
        assert!(matches!(sample(), Wake::Native));
        assert!(matches!(sample(), Wake::Process));
    }

    #[cfg(unix)]
    #[test]
    fn blocking_wait_preserves_priority_and_rearms_after_cancel_and_eof() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let _guard = crate::watchdog::lock_tests();
        let wake = HostWake::default();
        let ready = wake.ready();
        let (keys, input) = bounded(1);
        let (mut read, mut write) = std::os::unix::net::UnixStream::pair().unwrap();
        let fds = [(read.as_raw_fd(), libc::POLLIN)];
        let sample = |millis| wait(&input, &ready, Some(Duration::from_millis(millis)), &fds);
        assert!(matches!(sample(1), Wake::Timeout));
        write.write_all(b"x").unwrap();
        wake.wake();
        keys.send(InputEvent::WindowClose { emacs_frame_id: 0 }).unwrap();
        assert!(matches!(sample(3000), Wake::Input(_)));
        assert!(matches!(sample(3000), Wake::Native));
        assert!(matches!(sample(3000), Wake::Process));
        read.read_exact(&mut [0]).unwrap();
        assert!(matches!(sample(1), Wake::Timeout));
        drop(write);
        assert!(matches!(sample(3000), Wake::Process));
        drop(keys);
        assert!(matches!(sample(3000), Wake::Closed));
    }

    #[cfg(unix)]
    #[test]
    fn input_during_a_watch_leaves_concurrent_process_output_ready() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let _guard = crate::watchdog::lock_tests();
        let (keys, input) = bounded(0);
        let (read, mut write) = std::os::unix::net::UnixStream::pair().unwrap();
        let fds = [(read.as_raw_fd(), libc::POLLIN)];
        let limit = Duration::from_secs(3);
        let sample = || wait(&input, &crossbeam_channel::never(), Some(limit), &fds);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Only a blocked select can accept this rendezvous. Make
                // output ready before completing the selected key send.
                let mut key = crossbeam_channel::Select::new();
                key.send(&keys);
                let start = std::time::Instant::now();
                loop {
                    if let Ok(send) = key.try_select() {
                        write.write_all(b"x").unwrap();
                        send.send(&keys, InputEvent::WindowClose { emacs_frame_id: 0 }).unwrap();
                        return;
                    }
                    assert!(start.elapsed() < limit);
                    std::thread::yield_now();
                }
            });
            assert!(matches!(sample(), Wake::Input(_)));
        });
        assert!(matches!(sample(), Wake::Process));
    }

    #[test]
    fn input_has_priority_and_idle_waits_timeout_cleanly() {
        let _guard = crate::watchdog::lock_tests();
        let wake = HostWake::default();
        let ready = wake.ready();
        let (keys, input) = bounded(1);
        assert!(matches!(wait(&input, &ready, Some(Duration::ZERO), &[]), Wake::Timeout));
        wake.wake();
        keys.send(InputEvent::WindowClose { emacs_frame_id: 0 }).unwrap();
        assert!(matches!(wait(&input, &ready, None, &[]), Wake::Input(InputEvent::WindowClose { .. })));
        assert!(matches!(wait(&input, &ready, None, &[]), Wake::Native));
        assert!(matches!(wait(&input, &ready, Some(Duration::ZERO), &[]), Wake::Timeout));
        drop(keys);
        assert!(matches!(wait(&input, &ready, None, &[]), Wake::Closed));
    }
}
