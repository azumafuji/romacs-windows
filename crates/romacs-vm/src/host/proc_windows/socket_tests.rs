//! Unit tests for Windows stream sockets (TCP IPv4/IPv6 and `AF_UNIX`).
use super::super::registry::{close, poll, read, write};
use super::*;
use std::net::{TcpListener, TcpStream};

fn tcp_loopback() -> (SourceKey, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let key = add_tcp_listener(listener).unwrap();
    (key, addr)
}

fn read_all_until_eof(key: SourceKey) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let ev = poll(&[(key, READABLE)], 5_000);
        assert_ne!(ev, [0], "timed out waiting for readable data or EOF");
        match read(key, &mut buf) {
            Ok(0) => break out,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if crate::host::c_number(&e) == Some(libc::EAGAIN) => {}
            Err(e) => panic!("unexpected read error: {e}"),
        }
    }
}

#[test]
fn tcp_server_client_dup_and_shutdown_eof() {
    let (server, addr) = tcp_loopback();
    let client_stream = TcpStream::connect(addr).unwrap();
    let client_in = add_tcp_stream(client_stream).unwrap();
    let client_out = dup_socket(client_in).unwrap();

    assert_ne!(poll(&[(server, READABLE)], 5_000)[0] & READABLE, 0);
    let (peer, remote) = accept_socket(server).unwrap();
    assert!(matches!(remote, Some(Address::Inet(_))));
    assert!(matches!(socket_address(client_in, false).unwrap(), Some(Address::Inet(a)) if a == addr));
    assert!(matches!(socket_address(client_in, true).unwrap(), Some(Address::Inet(_))));

    assert_eq!(write(client_out, b"hello tcp").unwrap(), 9);
    shutdown_write(client_out);
    close(client_out);

    let got = read_all_until_eof(peer);
    assert_eq!(got, b"hello tcp");
    assert_eq!(write(peer, b"reply").unwrap(), 5);
    shutdown_write(peer);
    assert_eq!(read_all_until_eof(client_in), b"reply");

    close(peer);
    close(client_in);
    close(server);
}

#[test]
fn tcp_nowait_connect_succeeds_and_reports_refused() {
    let (server, addr) = tcp_loopback();
    let client = connect_inet_nonblocking(addr).unwrap();
    let ev = poll(&[(client, WRITABLE)], 5_000);
    assert_ne!(ev[0] & WRITABLE, 0, "connect should become writable: {ev:?}");
    assert_eq!(socket_error(client), 0);
    assert!(matches!(socket_address(client, false).unwrap(), Some(Address::Inet(a)) if a == addr));
    close(client);
    close(server);

    // Bind then drop an ephemeral port so nothing listens on it.
    let closed_addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let refused = connect_inet_nonblocking(closed_addr).unwrap();
    let ev = poll(&[(refused, WRITABLE)], 5_000);
    assert_ne!(ev[0] & BROKEN, 0, "refused connect should report BROKEN: {ev:?}");
    assert_eq!(socket_error(refused), libc::ECONNREFUSED);
    close(refused);
}

#[test]
fn local_af_unix_server_clients_eof_and_path_limit() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("s.sock");
    let server = listen_local(&sock_path).unwrap();

    // Blocking AF_UNIX client.
    let client = connect_local(&sock_path).unwrap();
    assert_ne!(poll(&[(server, READABLE)], 5_000)[0] & READABLE, 0);
    let (peer, _) = accept_socket(server).unwrap();
    assert!(matches!(socket_address(client, false).unwrap(), Some(Address::Local(_))));
    assert_eq!(write(client, b"ping").unwrap(), 4);
    shutdown_write(client);
    assert_eq!(read_all_until_eof(peer), b"ping");
    close(peer);
    close(client);

    // Nonblocking AF_UNIX client.
    let nb = connect_local_nonblocking(&sock_path).unwrap();
    let ev = poll(&[(nb, WRITABLE)], 5_000);
    assert_ne!(ev[0] & WRITABLE, 0, "nonblocking AF_UNIX connect should complete: {ev:?}");
    assert_eq!(socket_error(nb), 0);
    assert_ne!(poll(&[(server, READABLE)], 5_000)[0] & READABLE, 0);
    let (peer2, _) = accept_socket(server).unwrap();
    assert_eq!(write(nb, b"nb-unix").unwrap(), 7);
    shutdown_write(nb);
    assert_eq!(read_all_until_eof(peer2), b"nb-unix");
    close(peer2);
    close(nb);
    close(server);

    // Path exceeding LOCAL_SOCKET_PATH_MAX (107 bytes) gives ENAMETOOLONG.
    let too_long = std::path::PathBuf::from(format!("C:\\{}", "a".repeat(LOCAL_SOCKET_PATH_MAX + 1)));
    let err = listen_local(&too_long).unwrap_err();
    assert_eq!(crate::host::c_number(&err), Some(libc::ENAMETOOLONG));
}

#[test]
fn local_af_unix_facts_access_and_route_pointer() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("stat.sock");
    let route_path = dir.path().join("route.sock");
    let server = listen_local(&sock_path).unwrap();

    let facts = crate::host::facts(&sock_path).unwrap();
    assert_eq!(facts.kind, crate::host::FileKind::Socket);
    assert!(facts.modes.starts_with('s'), "expected socket mode, got {}", facts.modes);

    let c_path = std::ffi::CString::new(sock_path.to_str().unwrap()).unwrap();
    assert!(crate::host::access(&c_path, crate::host::F_OK, crate::host::Ids::Effective).is_ok());

    std::fs::write(&route_path, format!("romacs-route\n{}\n", sock_path.display())).unwrap();
    let client = connect_local(&route_path).unwrap();
    assert_ne!(poll(&[(server, READABLE)], 5_000)[0] & READABLE, 0);
    let (peer, _) = accept_socket(server).unwrap();
    assert_eq!(write(client, b"route").unwrap(), 5);
    shutdown_write(client);
    assert_eq!(read_all_until_eof(peer), b"route");
    close(peer);
    close(client);
    close(server);
}
