use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Chromium may open a connection before it has a request. A timeout
/// on that socket must never produce a response for the next navigation.
fn request_head(mut stream: impl Read) -> Option<String> {
    let mut buf = [0u8; 4096];
    let mut used = 0;
    loop {
        let count = stream.read(&mut buf[used..]).ok()?;
        if count == 0 { return None }
        let start = used.saturating_sub(3);
        used += count;
        if buf[start..used].windows(4).any(|w| w == b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&buf[..used]).into_owned());
        }
    }
}

/// A loopback HTTP server that answers each request with what RESPOND
/// makes of its head, until `stop` is set.
pub(super) fn http_serve(respond: fn(&str) -> String) -> (String, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    if let Some(head) = request_head(&mut stream) {
                        let _ = stream.write_all(respond(&head).as_bytes());
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    });
    (format!("http://127.0.0.1:{port}/"), stop)
}

#[test]
fn only_complete_requests_receive_a_response() {
    let first = &b"GET /popup HTTP/1.1\r\n\r"[..];
    assert_eq!(request_head(std::io::empty()), None);
    assert_eq!(request_head(first), None);
    assert_eq!(request_head(first.chain(&b"\n"[..])).as_deref(), Some("GET /popup HTTP/1.1\r\n\r\n"));
}
