//! The tailnet server and client share one bounded WebSocket pump.

use super::{
    DEADLINE, MESSAGE_LIMIT, POLL, allowlist, allowlist_file, carried, connect_within,
    identify, listen, read_line, transport, within,
};
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Instant;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// The most bytes of a request's head before the WebSocket upgrade.
const HEAD_LIMIT: usize = 64 * 1024;

/// The lines read from the Unix end and not yet sent on: past them, its
/// reader waits, and so does the end it reads from.
const QUEUE: usize = 64;

/// The most bytes a WebSocket's stream gives one turn of the pump: past
/// them its reads would block, so a message whose fragments never end
/// still lets the pump carry the local lines and see their end.
const BUDGET: usize = 64 * 1024;

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(MESSAGE_LIMIT)).max_frame_size(Some(MESSAGE_LIMIT))
}

/// The pump owns the stream throughout a turn. It resets both limits
/// before each read, including below TLS. The handshake runs unmetered.
struct Budgeted<S> {
    prefix: Cursor<Vec<u8>>,
    inner: S,
    left: usize,
    turn: Option<Instant>,
}

impl<S> Budgeted<S> {
    fn new(inner: S, prefix: Vec<u8>) -> Self {
        Self { inner, prefix: Cursor::new(prefix), left: usize::MAX, turn: None }
    }

    fn refill(&mut self) {
        self.left = BUDGET;
        self.turn = Some(Instant::now());
    }
}

impl<S: Read> Read for Budgeted<S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // Replay the bytes already read while checking the request.
        if !self.prefix.fill_buf()?.is_empty() {
            return self.prefix.read(buf);
        }
        if self.left == 0 || self.turn.is_some_and(|start| start.elapsed() > POLL) {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let most = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..most])?;
        self.left = self.left.saturating_sub(n);
        Ok(n)
    }
}

impl<S: Write> Write for Budgeted<S> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> { self.inner.write(buf) }
    fn flush(&mut self) -> std::io::Result<()> { self.inner.flush() }
}

/// A request's head: its method, path and headers (names lowercased), and
/// the bytes read, which the WebSocket handshake reads again.
struct Head {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    bytes: Vec<u8>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// Read a request's head from STREAM, none longer than `HEAD_LIMIT`.
fn read_head(stream: &mut impl Read) -> Result<Head, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 { return Err("the request ended before its head did".into()); }
        bytes.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&bytes) {
            Ok(httparse::Status::Complete(length)) if length <= HEAD_LIMIT => {
                let method = request.method.unwrap_or("").to_owned();
                let path = request.path.unwrap_or("/").to_owned();
                let headers = request.headers.iter()
                    .map(|h| (h.name.to_ascii_lowercase(), String::from_utf8_lossy(h.value).into_owned()))
                    .collect();
                return Ok(Head { method, path, headers, bytes });
            }
            Ok(httparse::Status::Partial) if bytes.len() < HEAD_LIMIT => {}
            Ok(_) => return Err("the request's head is too long".into()),
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Why HEAD may not reach the agents, or none: its caller's login must be
/// in ALLOWED, and its Origin, when it has one, the page's own (the public
/// authority, which Serve passes as X-Forwarded-Host).
fn refusal(head: &Head, allowed: &[String]) -> Option<&'static str> {
    let Some(login) = head.header("tailscale-user-login") else { return Some("no tailnet login") };
    if !allowed.iter().any(|allowed| allowed == login) { return Some("this login may not") }
    if let Some(origin) = head.header("origin") {
        let authority = head.header("x-forwarded-host").or(head.header("host")).unwrap_or("");
        if origin != format!("https://{authority}") { return Some("another site's page") }
    }
    None
}

fn respond(stream: &mut impl Write, status: &str, kind: &str, body: &[u8]) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\
                           Cache-Control: no-store\r\n\r\n", body.len());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Receive one message. A multiline text frame breaks framing and ends
/// the connection. A refused single line is simply dropped.
fn receive<S: Read + Write>(ws: &mut WebSocket<S>, local: &mut UnixStream, carry: fn(&str) -> bool) -> bool {
    match ws.read() {
        Ok(Message::Text(text)) => {
            let text = text.as_str();
            !text.contains(['\n', '\r']) && (!carry(text) || writeln!(local, "{text}").is_ok())
        }
        Ok(Message::Close(_)) => false,
        Ok(_) => true,
        Err(tungstenite::Error::Io(error)) => {
            matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        }
        Err(_) => false,
    }
}

/// One text message per local line. Poll the socket within a read budget
/// so a fragmented message cannot starve the local queue or hide EOF.
fn pump<S: Read + Write>(ws: &mut WebSocket<S>, mut local: UnixStream, carry: fn(&str) -> bool, refill: impl Fn(&mut S)) {
    let (lines_tx, lines) = mpsc::sync_channel::<String>(QUEUE);
    let (Ok(reading), Ok(())) = (local.try_clone(), local.set_write_timeout(Some(DEADLINE))) else { return };
    std::thread::spawn(move || {
        let mut reader = BufReader::new(reading);
        while let Some(line) = read_line(&mut reader) {
            if lines_tx.send(line).is_err() { return }
        }
    });
    'carrying: loop {
        refill(ws.get_mut());
        if !receive(ws, &mut local, carry) { break }
        loop {
            match lines.try_recv() {
                Ok(line) => { if ws.send(Message::text(line)).is_err() { break 'carrying } }
                Err(mpsc::TryRecvError::Disconnected) => break 'carrying,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
    // Drain at most one queue, even when the local end keeps sending.
    refill(ws.get_mut());
    for _ in 0..QUEUE {
        let Ok(line) = lines.recv_timeout(POLL) else { break };
        if ws.send(Message::text(line)).is_err() { break }
    }
    let _ = local.shutdown(std::net::Shutdown::Both);
    drop(lines);
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// Serve one connection from tailscale's Serve on STREAM.
fn serve_one(mut stream: UnixStream, service: &Path, page: Option<&Path>, allowed: &[String]) {
    if stream.set_read_timeout(Some(DEADLINE)).is_err() || stream.set_write_timeout(Some(DEADLINE)).is_err() { return }
    let Ok(head) = read_head(&mut stream) else {
        return respond(&mut stream, "400 Bad Request", "text/plain", b"bad request\n");
    };
    if let Some(why) = refusal(&head, allowed) {
        return respond(&mut stream, "403 Forbidden", "text/plain", format!("{why}\n").as_bytes());
    }
    if head.method != "GET" {
        return respond(&mut stream, "405 Method Not Allowed", "text/plain", b"GET only\n");
    }
    match head.path.split('?').next().unwrap_or("") {
        "/" => match page.and_then(|page| std::fs::read(page).ok()) {
            Some(body) => respond(&mut stream, "200 OK", "text/html; charset=utf-8", &body),
            None => respond(&mut stream, "404 Not Found", "text/plain", b"no page here yet\n"),
        },
        "/agents" => serve_agents(stream, service, head),
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found\n"),
    }
}

fn serve_agents(stream: UnixStream, service: &Path, head: Head) {
    let login = head.header("tailscale-user-login").unwrap_or("");
    let peer = head.header("tailscale-user-name").unwrap_or("");
    let caller = transport("tailnet", login, Some(peer));
    let stream = Budgeted::new(stream, head.bytes);
    let Ok(mut ws) = tungstenite::accept_with_config(stream, Some(ws_config())) else { return };
    let Some(agents) = connect_within(service, DEADLINE) else {
        let _ = ws.close(Some(tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::Again,
            reason: "the agents service is not running".into(),
        }));
        let _ = ws.flush();
        return;
    };
    if identify(&agents, &caller).is_err() || ws.get_ref().inner.set_read_timeout(Some(POLL)).is_err() {
        return;
    }
    pump(&mut ws, agents, carried, Budgeted::refill);
}

pub(super) fn serve(socket: &Path, service: &Path, page: Option<&Path>) -> Result<(), String> {
    let (listener, _lock) = listen(socket)?;
    let file = allowlist_file();
    for stream in listener.incoming().map_while(Result::ok) {
        // Read anew for each caller: an edited allowlist counts at once.
        let allowed = allowlist(&file);
        let (service, page) = (service.to_owned(), page.map(Path::to_owned));
        std::thread::spawn(move || serve_one(stream, &service, page.as_deref(), &allowed));
    }
    Ok(())
}

/// A TLS client configuration trusting the web's roots: tailscale's Serve
/// certificates are Let's Encrypt's.
fn tls() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring offers the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// URL's host and port, a wss:// URL's.
fn endpoint(url: &str) -> Result<(String, u16), String> {
    let uri: tungstenite::http::Uri = url.parse().map_err(|e| format!("{url}: {e}"))?;
    if uri.scheme_str() != Some("wss") { return Err(format!("{url}: a wss:// URL")) }
    let host = uri.host().ok_or_else(|| format!("{url}: no host"))?.to_owned();
    Ok((host, uri.port_u16().unwrap_or(443)))
}

type ClientWs = WebSocket<MaybeTlsStream<Budgeted<std::net::TcpStream>>>;

/// Bound DNS, connect and the handshake together. Poll only after the handshake.
fn open(url: String, (host, port): (String, u16), tls: Arc<rustls::ClientConfig>) -> Option<ClientWs> {
    use std::net::ToSocketAddrs;
    within(DEADLINE, move || {
        let address = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
        let tcp = std::net::TcpStream::connect_timeout(&address, DEADLINE).ok()?;
        tcp.set_read_timeout(Some(DEADLINE)).ok()?;
        tcp.set_write_timeout(Some(DEADLINE)).ok()?;
        let budgeted = Budgeted::new(tcp, Vec::new());
        let (ws, _) = tungstenite::client_tls_with_config(url.as_str(), budgeted, Some(ws_config()),
                                                          Some(tungstenite::Connector::Rustls(tls))).ok()?;
        let MaybeTlsStream::Rustls(client) = ws.get_ref() else { return None };
        client.get_ref().inner.set_read_timeout(Some(POLL)).ok()?;
        Some(ws)
    })
}

/// Carry LOCAL, one connection to the local socket, over a WebSocket to URL.
fn connect_one(local: UnixStream, url: String, endpoint: (String, u16), tls: Arc<rustls::ClientConfig>) {
    let Some(mut ws) = open(url, endpoint, tls) else { return };
    pump(&mut ws, local, |_| true, |stream| {
        if let MaybeTlsStream::Rustls(client) = stream {
            client.get_mut().refill();
        }
    });
}

pub(super) fn connect(url: &str, socket: &Path) -> Result<(), String> {
    let endpoint = endpoint(url)?;
    let (listener, _lock) = listen(socket)?;
    let tls = tls();
    for local in listener.incoming().map_while(Result::ok) {
        let (url, endpoint, tls) = (url.to_owned(), endpoint.clone(), tls.clone());
        std::thread::spawn(move || connect_one(local, url, endpoint, tls));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fake_service;
    use serde_json::{Value as Json, json};
    use std::time::Duration;

    #[test]
    fn local_eof_delivers_every_queued_line_before_closing() {
        use tungstenite::protocol::Role;
        let (server, client) = UnixStream::pair().unwrap();
        server.set_read_timeout(Some(POLL)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (local, mut sender) = UnixStream::pair().unwrap();
        let worker = std::thread::spawn(move || {
            let stream = Budgeted::new(server, Vec::new());
            let mut ws = WebSocket::from_raw_socket(stream, Role::Server, Some(ws_config()));
            pump(&mut ws, local, carried, Budgeted::refill);
        });
        let mut ws = WebSocket::from_raw_socket(client, Role::Client, Some(ws_config()));
        for index in 0..QUEUE * 2 {
            writeln!(sender, "{index}").unwrap();
        }
        sender.shutdown(std::net::Shutdown::Write).unwrap();
        for index in 0..QUEUE * 2 {
            assert_eq!(ws.read().unwrap(), Message::text(index.to_string()));
        }
        assert!(matches!(ws.read().unwrap(), Message::Close(None)));
        worker.join().unwrap();
    }

    #[test]
    fn a_budgeted_stream_gives_its_budget_a_turn() {
        let mut stream = Budgeted::new(std::io::repeat(7), Vec::new());
        let mut buf = vec![0; 3 * BUDGET];
        // Unbounded until first refilled (a handshake).
        assert_eq!(stream.read(&mut buf).unwrap(), 3 * BUDGET);
        stream.refill();
        assert_eq!(stream.read(&mut buf).unwrap(), BUDGET);
        assert_eq!(stream.read(&mut buf).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        stream.refill();
        assert_eq!(stream.read(&mut buf[..10]).unwrap(), 10);
        // A turn's time spent, its bytes left whatever: it gives way.
        std::thread::sleep(POLL + Duration::from_millis(5));
        assert_eq!(stream.read(&mut buf[..10]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    fn head(lines: &[&str]) -> Head {
        let text = format!("GET /agents HTTP/1.1\r\n{}\r\n\r\n", lines.join("\r\n"));
        read_head(&mut text.as_bytes()).unwrap()
    }

    #[test]
    fn a_caller_needs_an_allowed_login_and_its_own_origin() {
        let allowed = vec!["me@example".to_owned()];
        assert_eq!(refusal(&head(&["Host: box.ts.net"]), &allowed), Some("no tailnet login"));
        assert_eq!(refusal(&head(&["Host: box.ts.net", "Tailscale-User-Login: other@example"]), &allowed),
                   Some("this login may not"));
        assert_eq!(refusal(&head(&["Host: box.ts.net", "Tailscale-User-Login: me@example",
                                   "Origin: https://evil.example"]), &allowed),
                   Some("another site's page"));
        // As Serve passes it: Host rewritten, the public authority forwarded.
        assert_eq!(refusal(&head(&["Host: localhost", "X-Forwarded-Host: box.ts.net",
                                   "Tailscale-User-Login: me@example", "Origin: https://box.ts.net"]), &allowed), None);
        assert_eq!(refusal(&head(&["Host: localhost", "X-Forwarded-Host: box.ts.net",
                                   "Tailscale-User-Login: me@example", "Origin: https://localhost"]), &allowed),
                   Some("another site's page"));
        // A native client sends no Origin.
        assert_eq!(refusal(&head(&["Host: box.ts.net", "Tailscale-User-Login: me@example"]), &allowed), None);
    }

    #[test]
    fn a_head_past_its_limit_is_refused() {
        let text = format!("GET / HTTP/1.1\r\nX-Pad: {}\r\n\r\n", "x".repeat(HEAD_LIMIT));
        assert!(read_head(&mut text.as_bytes()).is_err());
    }

    #[test]
    fn only_a_wss_url_is_connected_to() {
        assert_eq!(endpoint("wss://box.ts.net/agents"), Ok(("box.ts.net".to_owned(), 443)));
        assert_eq!(endpoint("wss://box.ts.net:8443/agents"), Ok(("box.ts.net".to_owned(), 8443)));
        assert!(endpoint("ws://box.ts.net/agents").is_err());
    }

    fn upgrade(client_end: UnixStream) -> WebSocket<UnixStream> {
        let request = tungstenite::http::Request::builder()
            .uri("ws://box.ts.net/agents").header("Host", "localhost").header("X-Forwarded-Host", "box.ts.net")
            .header("Origin", "https://box.ts.net")
            .header("Tailscale-User-Login", "me@example").header("Tailscale-User-Name", "Me")
            .header("Connection", "Upgrade").header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
            .body(()).unwrap();
        tungstenite::client(request, client_end).unwrap().0
    }

    #[test]
    fn a_websocket_reaches_the_service_after_its_caller_is_named() {
        let dir = std::env::temp_dir().join(format!("romacs-relay-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (service, said) = fake_service(&dir);
        let (relay_end, client_end) = UnixStream::pair().unwrap();
        let allowed = vec!["me@example".to_owned()];
        std::thread::spawn(move || serve_one(relay_end, &service, None, &allowed));
        let mut ws = upgrade(client_end);
        // Who called comes first, from the relay; a caller's own is dropped.
        let first: Json = serde_json::from_str(&said.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!(first["method"], "agents/transport");
        assert_eq!(first["params"], json!({"via": "tailnet", "login": "me@example", "peer": "Me"}));
        ws.send(Message::text(r#"{"jsonrpc":"2.0","method":"agents/transport","params":{"login":"forged"}}"#)).unwrap();
        ws.send(Message::text(r#"{"jsonrpc":"2.0","id":1,"method":"agents/hello"}"#)).unwrap();
        let next: Json = serde_json::from_str(&said.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!(next["method"], "agents/hello");
        // The service's lines come back as messages: the echo of the transport
        // line, then the hello's.
        let mut echoes = Vec::new();
        while echoes.len() < 2 {
            if let Message::Text(text) = ws.read().unwrap() { echoes.push(text.as_str().to_owned()) }
        }
        assert!(echoes[1].contains("agents/hello"));
        // A message of two lines ends the connection: neither reaches the service.
        ws.send(Message::text("{\"id\":2,\"method\":\"agents/hello\"}\n{\"id\":3}")).unwrap();
        assert!(said.recv_timeout(Duration::from_millis(500)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_caller_not_allowed_is_refused_before_anything() {
        let (relay_end, mut client_end) = UnixStream::pair().unwrap();
        std::thread::spawn(move || serve_one(relay_end, Path::new("/nonexistent"), None, &[]));
        write!(client_end, "GET /agents HTTP/1.1\r\nHost: box.ts.net\r\nTailscale-User-Login: me@example\r\n\r\n").unwrap();
        let mut reply = String::new();
        client_end.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
    }

    #[test]
    fn the_page_is_served_at_the_root_to_a_get() {
        let dir = std::env::temp_dir().join(format!("romacs-relay-page-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("index.html");
        std::fs::write(&page, "<p>agents</p>").unwrap();
        for (method, status) in [("GET", "200"), ("POST", "405")] {
            let (relay_end, mut client_end) = UnixStream::pair().unwrap();
            let (allowed, page) = (vec!["me@example".to_owned()], page.clone());
            std::thread::spawn(move || serve_one(relay_end, Path::new("/nonexistent"), Some(&page), &allowed));
            write!(client_end, "{method} / HTTP/1.1\r\nHost: box.ts.net\r\nTailscale-User-Login: me@example\r\n\r\n").unwrap();
            let mut reply = String::new();
            client_end.read_to_string(&mut reply).unwrap();
            assert!(reply.starts_with(&format!("HTTP/1.1 {status}")), "{reply}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
