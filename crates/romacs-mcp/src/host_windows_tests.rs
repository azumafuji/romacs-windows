//! The stdio transport's queue (`host_windows.rs`): what reaches stdout, in
//! what order, and what waits on what. Its sink here is memory, or one held.
//! And the editor's pipes kept from the processes the host starts.
use super::{LocalStream, Outgoing, QUEUED, Stream, close_endpoint, inherit_flag, keep_editor_pipes, listen};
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
    (outgoing.clone(), Stream::Stdio(outgoing), writer)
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

fn temp_socket_path(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("romacs-host-win-{label}-{}.sock", std::process::id()))
}

#[test]
fn socket_listen_echo_and_close_endpoint() {
    let path = temp_socket_path("echo");
    let _ = std::fs::remove_file(&path);
    let listener = listen(Some(&path)).unwrap();
    let server_thread = std::thread::spawn(move || {
        let mut stream = listener.incoming().next().unwrap().unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0_u8; 5];
        stream.read_exact(&mut buf).unwrap();
        stream.write_all(&buf).unwrap();
        stream
    });
    let mut client = LocalStream::connect(&path).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    client.write_all(b"hello").unwrap();
    let mut reply = [0_u8; 5];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"hello");
    drop(server_thread.join().unwrap());
    close_endpoint(Some(&path));
    assert!(std::fs::symlink_metadata(&path).is_err());
}

#[test]
fn socket_try_clone_shutdown_unblocks_reader() {
    let path = temp_socket_path("shutdown");
    let _ = std::fs::remove_file(&path);
    let listener = listen(Some(&path)).unwrap();
    let server = std::thread::spawn(move || listener.incoming().next().unwrap().unwrap());
    let client = LocalStream::connect(&path).unwrap();
    let control = client.try_clone().unwrap();
    let mut reader = client;
    let reading = std::thread::spawn(move || {
        let mut buf = [0_u8; 16];
        reader.read(&mut buf)
    });
    let _accepted = server.join().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    control.shutdown(std::net::Shutdown::Both).unwrap();
    let res = reading.join().unwrap();
    assert!(res.as_ref().is_ok_and(|&n| n == 0) || res.is_err());
    close_endpoint(Some(&path));
}

#[test]
fn socket_listen_refuses_live_and_replaces_stale() {
    let path = temp_socket_path("stale");
    let _ = std::fs::remove_file(&path);
    let live = listen(Some(&path)).unwrap();
    let err = listen(Some(&path)).err().expect("live socket must be refused");
    assert!(err.contains("is live"), "{err}");
    drop(live);
    assert!(std::fs::symlink_metadata(&path).is_ok());
    let rebound = listen(Some(&path)).unwrap();
    drop(rebound);
    close_endpoint(Some(&path));
}

#[test]
fn socket_connect_follows_route_pointer_file() {
    let path = temp_socket_path("target");
    let route = temp_socket_path("route");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&route);
    let listener = listen(Some(&path)).unwrap();
    std::fs::write(&route, format!("romacs-route\n{}\n", path.display())).unwrap();
    assert_eq!(romacs_mcp::local_socket::resolve(&route).unwrap(), path);
    let server = std::thread::spawn(move || {
        let mut stream = listener.incoming().next().unwrap().unwrap();
        let mut buf = [0_u8; 2];
        stream.read_exact(&mut buf).unwrap();
        buf
    });
    let mut client = LocalStream::connect(&route).unwrap();
    client.write_all(b"ok").unwrap();
    assert_eq!(&server.join().unwrap(), b"ok");
    let _ = std::fs::remove_file(&route);
    close_endpoint(Some(&path));
}
