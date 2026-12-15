//! The stdio transport's queue (`host_windows.rs`): what reaches stdout, in
//! what order, and what waits on what. Its sink here is memory, or one held.
//! And the editor's pipes kept from the processes the host starts.
use super::{Outgoing, QUEUED, Stream, inherit_flag, keep_editor_pipes};
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// What a sink was given, and whether it is held.
type Held = Mutex<(Vec<u8>, bool)>;

/// A sink that keeps what it is given, and blocks while it is held.
#[derive(Clone, Default)]
struct Sink(Arc<(Held, Condvar)>);

impl Sink {
    fn hold(&self, held: bool) {
        self.0.0.lock().unwrap().1 = held;
        self.0.1.notify_all();
    }
    fn bytes(&self) -> Vec<u8> {
        self.0.0.lock().unwrap().0.clone()
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.0.0.lock().unwrap();
        while state.1 { state = self.0.1.wait(state).unwrap(); }
        state.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn started(sink: &Sink) -> (Arc<Outgoing>, Stream, std::thread::JoinHandle<()>) {
    let outgoing = Arc::new(Outgoing::default());
    let (writing, sink) = (outgoing.clone(), sink.clone());
    let writer = std::thread::spawn(move || writing.write_out(sink));
    (outgoing.clone(), Stream(outgoing), writer)
}

#[test]
fn lines_reach_the_sink_whole_and_in_order() {
    let sink = Sink::default();
    let (outgoing, mut stream, writer) = started(&sink);
    for n in 0..1000 { writeln!(stream, "{{\"seq\":{n}}}").unwrap(); }
    outgoing.drain(Duration::from_secs(5));
    stream.shutdown(std::net::Shutdown::Both).unwrap();
    writer.join().unwrap();
    let text = String::from_utf8(sink.bytes()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1000);
    assert!(lines.iter().enumerate().all(|(n, line)| *line == format!("{{\"seq\":{n}}}")));
}

#[test]
fn a_write_never_waits_on_a_stalled_editor() {
    let sink = Sink::default();
    sink.hold(true);
    let (_, mut stream, _writer) = started(&sink);
    let at = Instant::now();
    let block = vec![b'x'; 65536];
    for _ in 0..100 { stream.write_all(&block).unwrap(); }
    assert!(at.elapsed() < Duration::from_secs(10), "6 MiB queued in {:?}", at.elapsed());
    sink.hold(false);
}

#[test]
fn the_harness_waits_while_too_much_is_queued_until_it_ends() {
    let sink = Sink::default();
    sink.hold(true);
    let (outgoing, mut stream, _writer) = started(&sink);
    stream.write_all(&vec![b'x'; QUEUED + 1]).unwrap();
    let waiting = outgoing.clone();
    let throttled = std::thread::spawn(move || waiting.throttle());
    std::thread::sleep(Duration::from_millis(200));
    assert!(!throttled.is_finished(), "the harness's output goes on while the editor reads nothing");
    outgoing.end_harness();
    throttled.join().unwrap();
    sink.hold(false);
}

#[test]
fn a_shut_attachment_drops_what_waits_and_takes_nothing() {
    let sink = Sink::default();
    sink.hold(true);
    let (outgoing, mut stream, writer) = started(&sink);
    stream.write_all(b"one\n").unwrap();
    // The first chunk is in flight, held at the sink; the next waits behind it.
    while !outgoing.lock().writing { std::thread::yield_now(); }
    stream.write_all(&[b'x'; 1000]).unwrap();
    stream.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(stream.write(b"after\n").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    outgoing.throttle();
    sink.hold(false);
    writer.join().unwrap();
    assert_eq!(sink.bytes(), b"one\n", "only the chunk already in flight");
}

#[test]
fn the_end_waits_for_the_editor_a_bounded_time() {
    let sink = Sink::default();
    sink.hold(true);
    let (outgoing, mut stream, _writer) = started(&sink);
    stream.write_all(b"{\"exit\":0}\n").unwrap();
    let at = Instant::now();
    outgoing.drain(Duration::from_millis(300));
    let waited = at.elapsed();
    assert!(waited >= Duration::from_millis(250) && waited < Duration::from_secs(10), "waited {waited:?}");
    sink.hold(false);
    outgoing.drain(Duration::from_secs(5));
    assert_eq!(sink.bytes(), b"{\"exit\":0}\n");
}

#[test]
fn kept_pipes_are_inheritable_no_more_and_still_open() {
    // This process's standard handles, as the host's: after keeping, none
    // is inherited, and each still writes.
    keep_editor_pipes().unwrap();
    for handle in [io::stdin().as_raw_handle(), io::stdout().as_raw_handle(), io::stderr().as_raw_handle()] {
        if handle.is_null() { continue; }
        assert!(!inherit_flag(handle, false).unwrap(), "{handle:?} is still inherited");
    }
    io::stderr().write_all(b"kept\n").unwrap();
    io::stdout().flush().unwrap();
}

#[test]
fn clearing_the_flag_neither_closes_nor_makes_a_handle() {
    // A pipe std made: never inherited; clearing again is no error, and
    // the handle still carries its bytes.
    let (mut reader, mut writer) = io::pipe().unwrap();
    assert!(!inherit_flag(writer.as_raw_handle(), false).unwrap());
    assert!(!inherit_flag(writer.as_raw_handle(), true).unwrap());
    writer.write_all(b"still open").unwrap();
    drop(writer);
    let mut got = String::new();
    reader.read_to_string(&mut got).unwrap();
    assert_eq!(got, "still open");
}
