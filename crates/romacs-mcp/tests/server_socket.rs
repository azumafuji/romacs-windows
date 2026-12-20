//! Without `XDG_RUNTIME_DIR`, `--server NAME` looks for the socket under
//! `$TMPDIR/romacsUID` on Linux, `/tmp/romacsUID` on macOS, and
//! `std::env::temp_dir()` on Windows.
//! Answer inspection requests at the endpoint beside the server socket.

#[cfg(unix)]
#[test]
fn a_server_is_found_without_a_runtime_dir() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::Command;

    let name = format!("mcp-test-{}", std::process::id());
    let temporary = PathBuf::from(format!("/tmp/{name}"));
    let mut private = std::fs::DirBuilder::new();
    private.mode(0o700);
    private.create(&temporary).unwrap();
    let root = if cfg!(target_os = "macos") { PathBuf::from("/tmp") } else { temporary.clone() };
    let base = root.join(format!("romacs{}", rustix::process::geteuid().as_raw()));
    let servers = base.join("romacs");
    let directory = servers.join(&name);
    let made_base = private.create(&base).is_ok();
    let made_servers = private.create(&servers).is_ok();
    private.create(&directory).unwrap();
    let _server = UnixListener::bind(directory.join("server.sock")).unwrap();
    let inspect = UnixListener::bind(directory.join("inspect.sock")).unwrap();
    let answer = std::thread::spawn(move || {
        let (mut stream, _) = inspect.accept().unwrap();
        let mut asked = String::new();
        let _ = BufReader::new(&stream).read_line(&mut asked);
        let _ = stream.write_all(b"the stack\n");
        asked
    });
    let output = Command::new(env!("CARGO_BIN_EXE_romacs-mcp"))
        .args(["--inspect", "--server", &name])
        .env_remove("XDG_RUNTIME_DIR")
        .env("TMPDIR", &temporary)
        .output()
        .unwrap();
    // A relay that looked elsewhere never asked: end the fixture's wait.
    if !output.status.success() { let _ = std::os::unix::net::UnixStream::connect(directory.join("inspect.sock")); }
    let asked = answer.join().unwrap();
    std::fs::remove_file(directory.join("inspect.sock")).unwrap();
    std::fs::remove_file(directory.join("server.sock")).unwrap();
    std::fs::remove_dir(directory).unwrap();
    if made_servers { let _ = std::fs::remove_dir(servers); }
    if made_base { let _ = std::fs::remove_dir(base); }
    std::fs::remove_dir(temporary).unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(asked, "inspect\n");
    assert_eq!(output.stdout, b"the stack\n");
}

#[cfg(windows)]
#[test]
fn windows_inspect_finds_server_and_follows_route_pointer() {
    use romacs_mcp::local_socket::{Listener, Stream};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Command;

    let name = format!("mcp-win-{}", std::process::id());
    let runtime = std::env::temp_dir().join(format!("romacs-mcp-int-{}", std::process::id()));
    let directory = runtime.join("romacs").join(&name);
    std::fs::create_dir_all(&directory).unwrap();
    let server_sock = directory.join("server.sock");
    let inspect_sock = directory.join("inspect.sock");
    let _ = std::fs::remove_file(&server_sock);
    let _ = std::fs::remove_file(&inspect_sock);
    let _server = Listener::bind(&server_sock).unwrap();
    let inspect = Listener::bind(&inspect_sock).unwrap();
    let route = runtime.join("route.sock");
    std::fs::write(&route, format!("romacs-route\n{}\n", server_sock.display())).unwrap();

    let answer = std::thread::spawn(move || {
        let mut received = Vec::new();
        for _ in 0..2 {
            let (mut stream, ()) = inspect.accept().unwrap();
            let mut asked = String::new();
            let _ = BufReader::new(&stream).read_line(&mut asked);
            let _ = stream.write_all(b"the stack\n");
            received.push(asked);
        }
        received
    });

    let by_server = Command::new(env!("CARGO_BIN_EXE_romacs-mcp"))
        .args(["--inspect", "--server", &name])
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .unwrap();
    let by_route = Command::new(env!("CARGO_BIN_EXE_romacs-mcp"))
        .args(["--inspect", "--socket", route.to_str().unwrap()])
        .output()
        .unwrap();
    if !by_server.status.success() { let _ = Stream::connect(&inspect_sock); }
    if !by_route.status.success() { let _ = Stream::connect(&inspect_sock); }
    let asked = answer.join().unwrap();
    let _ = std::fs::remove_dir_all(&runtime);

    assert!(by_server.status.success(), "{}", String::from_utf8_lossy(&by_server.stderr));
    assert!(by_route.status.success(), "{}", String::from_utf8_lossy(&by_route.stderr));
    assert_eq!(asked, ["inspect\n", "inspect\n"]);
    assert_eq!(by_server.stdout, b"the stack\n");
    assert_eq!(by_route.stdout, b"the stack\n");
}
