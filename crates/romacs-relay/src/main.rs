//! `romacs-relay`: the agent session protocol (doc/agent-protocol.org) over a
//! tailnet. It holds no agent logic: it carries the protocol's messages, one
//! JSON line each, between a WebSocket and the agents service's Unix socket.
//!
//! `romacs-relay serve [--socket PATH] [--service PATH] [--page FILE]`
//! listens on a private Unix socket that `tailscale serve --https=443
//! unix:PATH` publishes on the tailnet. `GET /` serves the phone page;
//! `GET /agents` upgrades to a WebSocket. Before anything else, the request
//! must carry `Tailscale-User-Login` (Serve sets it for a user's device, and
//! strips what a caller sends) naming a login of the allowlist,
//! `$XDG_CONFIG_HOME/romacs/relay.json` (`{"allow": ["LOGIN"]}`), and an
//! `Origin`, when there is one, must be the page's own: Serve passes the
//! public authority as `X-Forwarded-Host`. The relay then connects to the
//! service's `service-relay.sock` and says first who called
//! (`agents/transport`); a caller's message naming that method is dropped.
//!
//! `romacs-relay stdio [--service PATH]` is the far end of an ssh pipe
//! (`ssh HOST romacs-relay stdio`): it says to `service-relay.sock` that
//! the caller came over ssh, then copies lines between stdin and stdout and
//! the service, until either ends.  With the default socket and nothing
//! answering there, it starts the headless service as a user unit first.
//!
//! `romacs-relay connect URL --socket PATH` runs on another machine: each
//! connection to its local socket is carried over one WebSocket to URL
//! (`wss://HOST/agents`), so a Romacs there speaks to a Unix socket, as it
//! does at home. When either end goes, so does the other.
//!
//! Its sockets are in directories of the user's alone, under
//! `$XDG_RUNTIME_DIR`, the directories between them the user's and
//! writable by no one else: only a stale socket of the user's is ever
//! replaced.
//! Every read is bounded (a request head, a line, a WebSocket message), and
//! every write is given a deadline, so a stalled peer ends its connection
//! rather than pin the relay.
#![forbid(unsafe_code)]

mod installation;
mod stdio;
mod websocket;

use serde_json::{Value as Json, json};
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

const USAGE: &str = "usage: romacs-relay serve [--socket PATH] [--service PATH] [--page FILE]\n       romacs-relay stdio [--service PATH]\n       romacs-relay connect URL --socket PATH\n       romacs-relay check [--socket PATH]";

/// The most bytes of one protocol message (Framing), a line or a WebSocket
/// message alike.
const MESSAGE_LIMIT: usize = 1024 * 1024;

/// How often the pump checks the other end or the pipe checks a stalled write.
const POLL: Duration = Duration::from_millis(25);

/// How long a connection, a handshake or a write may take before its
/// connection is given up.
const DEADLINE: Duration = Duration::from_secs(10);

/// The runtime directory, as its components spell it: a trailing `/` would
/// have its symlink followed where it is checked.
fn runtime_dir() -> Result<PathBuf, String> {
    runtime_dir_of(std::env::var_os("XDG_RUNTIME_DIR"))
}

fn runtime_dir_of(value: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
    let dir = value.map(PathBuf::from)
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set: the relay's sockets live there".to_owned())?;
    if !dir.is_absolute() { return Err(format!("{}: XDG_RUNTIME_DIR is not absolute", dir.display())) }
    Ok(dir.components().collect())
}

fn default_socket() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("romacs/relay/http.sock"))
}

fn default_service() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("romacs/agents/service/service-relay.sock"))
}

fn allowlist_file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_default()
        .join("romacs/relay.json")
}

/// The logins the allowlist file names; none when it is missing or malformed.
fn allowlist(file: &Path) -> Vec<String> {
    let config = std::fs::read_to_string(file).ok()
        .and_then(|text| serde_json::from_str::<Json>(&text).ok());
    config.as_ref().and_then(|doc| doc.get("allow")?.as_array())
        .into_iter().flatten().filter_map(|login| login.as_str().map(str::to_owned)).collect()
}

const TRANSPORT: &str = "agents/transport";

/// Both incoming transports identify the caller before forwarding any line.
fn transport(via: &str, login: &str, peer: Option<&str>) -> Json {
    json!({"jsonrpc": "2.0", "method": TRANSPORT, "params": {"via": via, "login": login, "peer": peer}})
}

fn identify(mut service: &UnixStream, caller: &Json) -> std::io::Result<()> {
    service.set_write_timeout(Some(DEADLINE))?;
    writeln!(service, "{caller}")
}

/// Whether TEXT, a caller's message, may go on to the service: one line,
/// not naming the transport method (only the relay says who called).
fn carried(text: &str) -> bool {
    !text.contains(['\n', '\r'])
        && serde_json::from_str::<Json>(text).ok()
            .is_none_or(|message| message.get("method").and_then(Json::as_str) != Some(TRANSPORT))
}

/// One line from READER, its newline left out: none at its end, past
/// `MESSAGE_LIMIT`, or unended (a line cut short is no message).
fn read_line(reader: &mut impl BufRead) -> Option<String> {
    let mut line = Vec::new();
    reader.by_ref().take(MESSAGE_LIMIT as u64 + 2).read_until(b'\n', &mut line).ok()?;
    if line.pop()? != b'\n' { return None }
    if line.last() == Some(&b'\r') { line.pop(); }
    if line.len() > MESSAGE_LIMIT { return None }
    String::from_utf8(line).ok()
}

/// What F gives, run on a thread of its own, if it is done within LIMIT:
/// a step that cannot be interrupted (a name looked up, a connection made)
/// is waited for no longer; its thread ends when it does.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(f()); });
    rx.recv_timeout(limit).ok().flatten()
}

/// A connection to SERVICE, made within LIMIT (a listener whose backlog
/// is full makes a connect wait), or none.
fn connect_within(service: &Path, limit: Duration) -> Option<UnixStream> {
    let service = service.to_owned();
    within(limit, move || UnixStream::connect(service).ok())
}

/// This process's user: the owner of its /proc entry.
fn own_uid() -> Result<u32, String> {
    std::fs::metadata("/proc/self").map(|meta| meta.uid()).map_err(|e| format!("/proc/self: {e}"))
}

/// Whether META is a directory of UID's alone.
fn private(meta: &std::fs::Metadata, uid: u32) -> bool {
    const GROUP_AND_OTHER: u32 = 0o077;
    meta.is_dir() && meta.uid() == uid && meta.mode() & GROUP_AND_OTHER == 0
}

/// Whether META is a directory of UID's that no one else may change: an
/// editor's own (`romacs/`, `romacs/agents/`) is made 0755.
fn closed(meta: &std::fs::Metadata, uid: u32) -> bool {
    meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0
}

/// Make SOCKET's directory one of the user's alone, under RUNTIME, itself
/// the user's alone: each directory below it made so when missing, one there
/// already between them refused unless no one else may change it, and
/// SOCKET's own refused unless it is the user's alone; none changed.
fn private_dir_in(runtime: PathBuf, socket: &Path, uid: u32) -> Result<PathBuf, String> {
    let meta = std::fs::symlink_metadata(&runtime).map_err(|e| format!("{}: {e}", runtime.display()))?;
    if !private(&meta, uid) { return Err(format!("{}: the runtime directory is not the user's alone", runtime.display())) }
    // No one else may replace it: each directory above it the user's or
    // root's, and writable by others only when sticky.
    for above in runtime.ancestors().skip(1) {
        let meta = std::fs::symlink_metadata(above).map_err(|e| format!("{}: {e}", above.display()))?;
        if !meta.is_dir() || (meta.uid() != uid && meta.uid() != 0) || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0) {
            return Err(format!("{}: others could replace the runtime directory there", above.display()));
        }
    }
    let below = socket.parent().and_then(|dir| dir.strip_prefix(&runtime).ok())
        .ok_or_else(|| format!("{}: a socket lives under {}", socket.display(), runtime.display()))?;
    let mut dir = runtime;
    let mut parts = below.components().peekable();
    while let Some(part) = parts.next() {
        dir.push(part);
        if std::fs::symlink_metadata(&dir).is_err() {
            std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let meta = std::fs::symlink_metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if parts.peek().is_some() {
            if !closed(&meta, uid) { return Err(format!("{}: a directory others may change", dir.display())) }
        } else if !private(&meta, uid) {
            return Err(format!("{}: not a directory of the user's alone", dir.display()));
        }
    }
    Ok(dir)
}

/// Listen on SOCKET, in a directory of the user's alone, holding its lock
/// for the life of the process: one relay a socket, and a stale socket of
/// the user's that refuses connections replaced only under it.
fn listen(socket: &Path) -> Result<(UnixListener, std::fs::File), String> {
    const PATH_MAX: usize = 107;
    let len = socket.as_os_str().len();
    if len > PATH_MAX {
        return Err(format!("{}: Unix socket path is {len} bytes (maximum {PATH_MAX})", socket.display()));
    }
    let runtime = runtime_dir()?;
    let uid = own_uid()?;
    private_dir_in(runtime, socket, uid)?;
    let lock_path = { let mut path = socket.as_os_str().to_owned(); path.push(".lock"); PathBuf::from(path) };
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    lock.try_lock().map_err(|_| format!("{}: another relay holds it", socket.display()))?;
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        if !meta.file_type().is_socket() || meta.uid() != uid {
            return Err(format!("{}: there, and no socket of the user's", socket.display()));
        }
        match UnixStream::connect(socket) {
            Ok(_) => return Err(format!("{}: something answers there", socket.display())),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
            }
            Err(error) => return Err(format!("{}: {error}", socket.display())),
        }
    }
    let listener = UnixListener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    Ok((listener, lock))
}

/// Whether tailscale serves SOCKET: what `tailscale serve status` says.
fn check(socket: &Path) -> Result<(), String> {
    let status = std::process::Command::new("tailscale").args(["serve", "status"]).output()
        .map_err(|e| format!("tailscale: {e}"))?;
    let text = String::from_utf8_lossy(&status.stdout);
    let target = format!("unix:{}", socket.display());
    let file = allowlist_file();
    let allowed = allowlist(&file);
    println!("socket: {}", socket.display());
    println!("allowlist: {} ({} login{})", file.display(), allowed.len(), if allowed.len() == 1 { "" } else { "s" });
    if text.split_whitespace().any(|word| word == target) {
        println!("tailscale serves it:\n{text}");
        Ok(())
    } else {
        Err(format!("tailscale does not serve it: run\n  tailscale serve --bg --https=443 {target}"))
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let mut rest: Vec<String> = args.collect();
    let mut option = |name: &str| {
        let at = rest.iter().position(|arg| arg == name)?;
        let value = rest.get(at + 1).map(PathBuf::from);
        rest.drain(at..(at + 2).min(rest.len()));
        value
    };
    let socket = option("--socket");
    match command.as_str() {
        "serve" => websocket::serve(
            &socket.map_or_else(default_socket, Ok)?,
            &option("--service").map_or_else(default_service, Ok)?,
            option("--page").as_deref(),
        ),
        "stdio" => {
            stdio::run(option("--service"))?;
            // A thread may still be reading stdin. Exit with the bridge.
            std::process::exit(0)
        }
        "connect" => websocket::connect(rest.first().ok_or(USAGE)?, &socket.ok_or(USAGE)?),
        "check" => check(&socket.map_or_else(default_socket, Ok)?),
        _ => Err(USAGE.into()),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("romacs-relay: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn the_runtime_directory_is_read_as_its_components_spell_it() {
        assert_eq!(runtime_dir_of(Some("/run/user/1000/".into())).unwrap().as_os_str(), "/run/user/1000");
        assert!(runtime_dir_of(Some("relative".into())).is_err());
        assert!(runtime_dir_of(None).is_err());
    }

    #[test]
    fn a_long_listener_path_reports_its_byte_length() {
        let socket = PathBuf::from(format!("/tmp/{}/socket", "é".repeat(48)));
        assert_eq!(listen(&socket).unwrap_err(),
                   format!("{}: Unix socket path is 108 bytes (maximum 107)", socket.display()));
    }

    #[test]
    fn a_socket_has_a_directory_of_its_own_below_an_editors() {
        let mode = |dir: &Path, mode| std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        let uid = own_uid().unwrap();
        let runtime = std::env::temp_dir().join(format!("romacs-relay-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runtime);
        std::fs::create_dir_all(runtime.join("romacs/agents")).unwrap();
        mode(&runtime, 0o700);
        // As an editor makes them: 0755.
        mode(&runtime.join("romacs"), 0o755);
        mode(&runtime.join("romacs/agents"), 0o755);
        let private_dir = private_dir_in(runtime.clone(), &runtime.join("romacs/agents/remote/remote.sock"), uid).unwrap();
        assert_eq!(std::fs::metadata(&private_dir).unwrap().mode() & 0o777, 0o700);
        // The socket's own directory open to others: refused, not changed.
        assert!(private_dir_in(runtime.clone(), &runtime.join("romacs/agents/remote.sock"), uid).is_err());
        assert_eq!(std::fs::metadata(runtime.join("romacs/agents")).unwrap().mode() & 0o777, 0o755);
        // One between that others may write to: refused.
        mode(&runtime.join("romacs"), 0o775);
        assert!(private_dir_in(runtime.clone(), &runtime.join("romacs/agents/remote/remote.sock"), uid).is_err());
        // A runtime directory open to others: refused.
        mode(&runtime.join("romacs"), 0o755);
        mode(&runtime, 0o755);
        assert!(private_dir_in(runtime.clone(), &runtime.join("romacs/agents/remote/remote.sock"), uid).is_err());
        std::fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn only_the_relay_says_who_called_and_a_message_is_one_line() {
        assert!(!carried(r#"{"jsonrpc":"2.0","method":"agents/transport","params":{"login":"x"}}"#));
        assert!(carried(r#"{"jsonrpc":"2.0","id":1,"method":"agents/hello","params":{}}"#));
        assert!(!carried("{\"jsonrpc\":\"2.0\"}\n{\"method\":\"agents/transport\"}"));
    }

    #[test]
    fn only_complete_lines_within_the_byte_limit_are_forwarded() {
        let limit = "x".repeat(MESSAGE_LIMIT);
        let wire = format!("{limit}\r\n{limit}x\n");
        let mut input = wire.as_bytes();
        assert_eq!(read_line(&mut input).as_deref(), Some(limit.as_str()));
        assert!(read_line(&mut input).is_none());
        assert!(read_line(&mut b"truncated".as_slice()).is_none());
        assert!(read_line(&mut b"\xff\n".as_slice()).is_none());
    }

    /// A fake agents service: its socket, and the lines it was sent, each
    /// answered with an echo.
    pub(super) fn fake_service(dir: &Path) -> (PathBuf, mpsc::Receiver<String>) {
        let socket = dir.join("service-relay.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writing = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let _ = writeln!(writing, r#"{{"echo":{line}}}"#);
                if tx.send(line).is_err() { break }
            }
        });
        (socket, rx)
    }
}
