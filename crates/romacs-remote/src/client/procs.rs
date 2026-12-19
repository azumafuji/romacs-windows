//! A process may write and exit before its `ProcSpawned` reply. Keep early
//! events only during spawn, then serialize replay and live delivery on
//! the process's own pipe lock. Neither a full pipe nor a stalled replay
//! holds the manager's table lock.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use romacs_remote_proto::frame::MAX_FRAME_LEN;
use romacs_remote_proto::msg::Event;

type ProcKey = (String, u64);
pub(super) type ProcTable = Arc<Mutex<Processes>>;
pub(super) type ExitStatus = (Option<i32>, Option<i32>);

#[derive(Default)]
pub(super) struct Processes {
    pending: HashMap<String, Pending>,
    pipes: HashMap<ProcKey, Arc<Bridge>>,
}

#[derive(Default)]
struct Pending {
    spawns: usize,
    bytes: usize,
    early: HashMap<u64, Vec<Event>>,
}

struct Bridge {
    sink: Mutex<Sink>,
    exit: OnceLock<ExitStatus>,
}

struct Sink {
    stdout: Option<File>,
    stderr: Option<File>,
    early: Vec<Event>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn event_bytes(event: &Event) -> usize {
    size_of::<Event>() + match event { Event::ProcOutput { data, .. } => data.capacity(), _ => 0 }
}

/// The reader must reach the reply even when early output fills a pipe.
/// Limit all outstanding early events on a connection to one frame's
/// budget. Fail the spawn explicitly on overflow instead of losing bytes.
impl Pending {
    fn push(&mut self, id: u64, event: Event) {
        self.bytes = self.bytes.saturating_add(event_bytes(&event));
        if self.bytes <= MAX_FRAME_LEN {
            self.early.entry(id).or_default().push(event);
        }
    }

    fn take(&mut self, id: u64) -> io::Result<Vec<Event>> {
        if self.bytes > MAX_FRAME_LEN {
            return Err(io::Error::other("remote process output exceeded the pre-spawn buffer"));
        }
        let events = self.early.remove(&id).unwrap_or_default();
        self.bytes -= events.iter().map(event_bytes).sum::<usize>();
        Ok(events)
    }
}

/// Drop unclaimed events on every return path, including RPC and pipe errors.
pub(super) struct Spawn<'a>(&'a ProcTable, &'a str);

#[cfg_attr(windows, expect(dead_code, reason = "Unix bridge_pipes spawns remote processes"))]
pub(super) fn spawning<'a>(table: &'a ProcTable, conn: &'a str) -> Spawn<'a> {
    lock(table).pending.entry(conn.to_owned()).or_default().spawns += 1;
    Spawn(table, conn)
}

impl Drop for Spawn<'_> {
    fn drop(&mut self) {
        let mut table = lock(self.0);
        if let Some(pending) = table.pending.get_mut(self.1) {
            pending.spawns -= 1;
            if pending.spawns == 0 { table.pending.remove(self.1); }
        }
    }
}

pub(super) fn deliver(table: &ProcTable, key: &ProcKey, ev: Event) {
    let mut guard = lock(table);
    if let Some(sink) = guard.pipes.get(key).cloned() {
        drop(guard);
        sink.write(Some(ev));
    } else if let Some(pending) = guard.pending.get_mut(&key.0) {
        pending.push(key.1, ev);
    }
}

impl Bridge {
    /// Whichever writer gets here first must drain early events first.
    fn write(&self, live: Option<Event>) {
        let mut sink = lock(&self.sink);
        let sink = &mut *sink;
        for event in std::mem::take(&mut sink.early).into_iter().chain(live) {
            match event {
                Event::ProcOutput { stderr, data, .. } => {
                    let target = if stderr { sink.stderr.as_mut().or(sink.stdout.as_mut()) } else { sink.stdout.as_mut() };
                    if let Some(file) = target { let _ = file.write_all(&data); }
                }
                Event::ProcExit { exit_code, signal, .. } => {
                    // The VM takes the status once, as soon as it sees EOF.
                    let _ = self.exit.set((exit_code, signal));
                    sink.stdout = None;
                    sink.stderr = None;
                }
                _ => {}
            }
        }
    }
}

impl Spawn<'_> {
    /// Start replay off the caller, which has yet to receive the read end.
    #[cfg_attr(windows, expect(dead_code, reason = "Unix bridge_pipes spawns remote processes"))]
    pub(super) fn claim(self, id: u64, stdout: File, stderr: Option<File>) -> io::Result<()> {
        let mut table = lock(self.0);
        let pending = table.pending.get_mut(self.1).ok_or_else(|| io::Error::other("missing spawn"))?;
        let early = pending.take(id)?;
        let replay = !early.is_empty();
        let sink = Mutex::new(Sink { stdout: Some(stdout), stderr, early });
        let sink = Arc::new(Bridge { sink, exit: OnceLock::new() });
        if replay {
            let writer = Arc::clone(&sink);
            thread::Builder::new().name(format!("romacs-rpreplay-{id}")).spawn(move || writer.write(None))?;
        }
        table.pipes.insert((self.1.to_owned(), id), sink);
        Ok(())
    }
}

/// A status poll must never wait for the caller to drain its own pipe.
pub(super) fn take_exit(table: &ProcTable, key: &ProcKey) -> Option<ExitStatus> {
    let mut guard = lock(table);
    let status = *guard.pipes.get(key)?.exit.get()?;
    guard.pipes.remove(key);
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn output(data: &[u8]) -> Event {
        Event::ProcOutput { proc_id: 1, stderr: false, data: data.to_vec() }
    }

    fn exit(code: i32) -> Event {
        Event::ProcExit { proc_id: 1, exit_code: Some(code), signal: None }
    }

    fn key() -> ProcKey {
        ("mock".to_owned(), 1)
    }

    /// A pipe's read end and its write end as a File.
    fn pipe() -> (std::io::PipeReader, File) {
        let (read, write) = std::io::pipe().unwrap();
        (read, File::from(std::os::fd::OwnedFd::from(write)))
    }

    #[test]
    fn output_and_exit_before_the_claim_reach_its_pipe_and_close_it() {
        let table = ProcTable::default();
        let spawn = spawning(&table, "mock");
        deliver(&table, &key(), output(b"40 120\n"));
        deliver(&table, &key(), output(b"PTY_OK\n"));
        deliver(&table, &key(), exit(7));
        let (mut read, write) = pipe();
        spawn.claim(1, write, None).unwrap();
        let mut text = String::new();
        read.read_to_string(&mut text).unwrap();
        assert_eq!(text, "40 120\nPTY_OK\n", "every early output, in order, then end of file");
        let bridge = Arc::clone(&lock(&table).pipes[&key()]);
        let _still_writing = lock(&bridge.sink);
        assert_eq!(take_exit(&table, &key()), Some((Some(7), None)));
    }

    #[test]
    fn early_output_beyond_a_pipe_neither_blocks_the_claim_nor_passes_later_output() {
        let table = ProcTable::default();
        let spawn = spawning(&table, "mock");
        let chunk = vec![b'x'; 16 * 1024];
        for _ in 0..64 {
            deliver(&table, &key(), output(&chunk));
        }
        let (mut read, write) = pipe();
        spawn.claim(1, write, None).unwrap();
        let sender = Arc::clone(&table);
        let producer = thread::spawn(move || {
            for _ in 0..64 { deliver(&sender, &key(), output(&[b'y'; 16 * 1024])); }
            deliver(&sender, &key(), output(b"tail"));
            deliver(&sender, &key(), exit(3));
        });
        assert_eq!(take_exit(&table, &key()), None);
        assert!(!producer.is_finished());
        let other = spawning(&table, "mock");
        drop(other);
        assert!(lock(&table).pending.is_empty());
        let mut bytes = Vec::new();
        read.read_to_end(&mut bytes).unwrap();
        producer.join().unwrap();
        assert_eq!(bytes.len(), 128 * chunk.len() + 4);
        assert!(bytes[..64 * chunk.len()].iter().all(|&b| b == b'x'));
        assert!(bytes.ends_with(b"ytail"), "output after the claim follows the early output");
        assert_eq!(take_exit(&table, &key()), Some((Some(3), None)));
    }

    #[test]
    fn failed_spawns_leave_no_buffer_for_late_events() {
        let table = ProcTable::default();
        let spawn = spawning(&table, "mock");
        deliver(&table, &key(), output(&vec![0; MAX_FRAME_LEN]));
        let (_read, write) = pipe();
        assert!(spawn.claim(1, write, None).is_err());
        deliver(&table, &key(), output(b"late"));
        assert!(lock(&table).pending.is_empty());
        assert!(lock(&table).pipes.is_empty());
    }

    #[test]
    fn output_after_the_claim_goes_straight_to_its_pipe() {
        let table = ProcTable::default();
        let spawn = spawning(&table, "mock");
        let (mut read, write) = pipe();
        spawn.claim(1, write, None).unwrap();
        deliver(&table, &key(), output(b"live"));
        assert_eq!(take_exit(&table, &key()), None, "no exit yet");
        deliver(&table, &key(), exit(0));
        let mut text = String::new();
        read.read_to_string(&mut text).unwrap();
        assert_eq!(text, "live");
        assert_eq!(take_exit(&table, &key()), Some((Some(0), None)));
    }
}
