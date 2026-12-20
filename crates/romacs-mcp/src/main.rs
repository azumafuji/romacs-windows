#![forbid(unsafe_code)]
mod relay;
mod reconnect;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--inspect") {
        std::process::exit(inspect(&args));
    }
    if args.iter().any(|arg| arg == "--reconnect") {
        let Some(config) = reconnecting(&args) else {
            eprintln!("usage: romacs-mcp (--socket ABSOLUTE-PATH | --server NAME) --reconnect --session ID [--reply-timeout SECONDS] [--restart-pending FILE]");
            std::process::exit(1);
        };
        reconnect::main(config);
    }
    relay::main();
}

/// `--inspect (--socket PATH | --server NAME)`: ask a session for a snapshot
/// of its call stack and print the answer. The endpoint beside the session's
/// socket is served off its evaluator, so this answers while MCP cannot.
fn inspect(args: &[String]) -> i32 {
    use std::io::Write;
    let mut socket = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(std::path::PathBuf::from),
            "--server" => socket = args.next().and_then(|name| server_socket(name)),
            _ => {}
        }
    }
    let Some(socket) = socket else {
        eprintln!("usage: romacs-mcp --inspect (--socket ABSOLUTE-PATH | --server NAME)");
        return 2;
    };
    let answer = inspect_answer(&socket);
    match answer {
        Ok(answer) if !answer.is_empty() => { let _ = std::io::stdout().write_all(&answer); 0 }
        Ok(_) => { eprintln!("romacs-mcp: the session gave no answer"); 1 }
        Err(error) => { eprintln!("romacs-mcp: {error}"); 1 }
    }
}

/// What the session beside SOCKET says about its call stack. Bounded by
/// the session's own deadlines, and past them by these.
pub(crate) fn inspect_answer(socket: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Write};
    // Beside the socket itself: SOCKET may be a route, retargeted at any time.
    let socket = romacs_mcp::local_socket::resolve(socket)?;
    let mut stream = romacs_mcp::local_socket::Stream::connect(socket.with_file_name("inspect.sock"))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(8)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(8)))?;
    stream.write_all(b"inspect\n")?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    Ok(answer)
}

/// The native socket `romacs/NAME/server.sock` under `$XDG_RUNTIME_DIR`.
/// Without it, Unix uses `romacsUID` under `$TMPDIR` or `/tmp` (always `/tmp`
/// on macOS), and Windows uses `std::env::temp_dir()`. Returns `None` for an
/// invalid name.
pub(crate) fn server_socket(name: &str) -> Option<std::path::PathBuf> {
    let valid = (1..=32).contains(&name.len()) && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let var = |key| std::env::var_os(key).map(std::path::PathBuf::from);
    #[cfg(unix)]
    let runtime = runtime_base(var("XDG_RUNTIME_DIR"), var("TMPDIR"), rustix::process::geteuid().as_raw());
    #[cfg(windows)]
    let runtime = var("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
    valid.then(|| runtime.join("romacs").join(name).join("server.sock"))
}

/// Match the keeper's fallback. macOS's `$TMPDIR` leaves little room for socket names.
#[cfg(unix)]
fn runtime_base(runtime: Option<std::path::PathBuf>, temporary: Option<std::path::PathBuf>, uid: u32) -> std::path::PathBuf {
    let temporary = temporary.filter(|_| !cfg!(target_os = "macos"));
    runtime.unwrap_or_else(|| temporary.unwrap_or_else(|| std::path::PathBuf::from("/tmp")).join(format!("romacs{uid}")))
}

/// `--socket PATH | --server NAME', `--reconnect --session ID [--reply-timeout S] [--restart-pending FILE]',
/// in any order.
fn reconnecting(args: &[String]) -> Option<reconnect::Config> {
    let (mut socket, mut session, mut restart_pending) = (None, None, None);
    let mut reply_timeout = std::time::Duration::from_mins(2);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(std::path::PathBuf::from),
            "--server" => socket = server_socket(args.next()?),
            "--session" => session = args.next().cloned(),
            "--reply-timeout" => reply_timeout = std::time::Duration::from_secs_f64(
                args.next()?.parse::<f64>().ok().filter(|s| *s > 0.0)?),
            "--restart-pending" => restart_pending = args.next().map(std::path::PathBuf::from),
            "--reconnect" => {}
            _ => return None,
        }
    }
    let socket = socket.filter(|s| s.is_absolute())?;
    Some(reconnect::Config { socket, session: session.filter(|s| !s.is_empty())?, reply_timeout, restart_pending })
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;

    #[test]
    fn the_runtime_directory_uses_the_platform_fallback() {
        let (runtime, temporary) = (Some(PathBuf::from("/run/user/7")), Some(PathBuf::from("/var/folders/x/T")));
        assert_eq!(super::runtime_base(runtime, temporary.clone(), 7), PathBuf::from("/run/user/7"));
        let fallback = if cfg!(target_os = "macos") { "/tmp/romacs7" } else { "/var/folders/x/T/romacs7" };
        assert_eq!(super::runtime_base(None, temporary, 7), PathBuf::from(fallback));
        assert_eq!(super::runtime_base(None, None, 7), PathBuf::from("/tmp/romacs7"));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    #[test]
    fn server_socket_validates_names_and_uses_runtime_or_temp() {
        assert!(super::server_socket("..bad").is_none());
        assert!(super::server_socket("").is_none());
        let path = super::server_socket("test-srv").unwrap();
        assert!(path.ends_with(std::path::Path::new("romacs").join("test-srv").join("server.sock")));
    }
}
