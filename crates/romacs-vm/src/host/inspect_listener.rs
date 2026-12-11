//! The listener that answers a client's inspection (`inspect.rs`) on a Unix
//! socket, and the store that keeps the answers.
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use super::super::record::gate;
use super::{INSPECT_ENABLED, INSPECT_REQUESTED, INSPECT_SERVED, INSPECT_SLOT, InspectSnapshot, inspect_lock, inspect_target_here};

static INSPECT_LISTENER: Mutex<Option<InspectListener>> = Mutex::new(None);
/// How long a client waits for the evaluator's next safe point.
const INSPECT_WAIT: Duration = Duration::from_secs(2);
/// How long a client has to send its line, and to take the reply. Absolute,
/// as one client at a time is served.
const INSPECT_IO: Duration = Duration::from_millis(500);
/// Snapshots waiting for the store; past it the oldest goes.
const INSPECT_PENDING: usize = 4;
/// The snapshot files kept.
const INSPECT_KEEP: usize = 8;
/// How long a stop waits for the store's writer, well inside the one-second
/// rule: on a sound disk it ends in milliseconds ([`inspect_stop`]).
const INSPECT_STOP_WAIT: Duration = Duration::from_millis(500);

/// One listener's store queue, so a stopped writer never takes a later
/// listener's snapshots.
#[derive(Default)]
struct InspectStore {
    // CELL(Plain)
    queue: Mutex<InspectQueue>,
    changed: Condvar,
}

#[derive(Default)]
struct InspectQueue {
    pending: VecDeque<InspectSnapshot>,
    stopped: bool,
    /// The writer has ended: it makes no file call any more.
    ended: bool,
}

impl InspectStore {
    fn lock(&self) -> MutexGuard<'_, InspectQueue> {
        self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    fn push(&self, snapshot: InspectSnapshot) {
        let mut queue = self.lock();
        if queue.pending.len() >= INSPECT_PENDING { queue.pending.pop_front(); }
        queue.pending.push_back(snapshot);
        self.changed.notify_one();
    }
    fn stopped(&self) -> bool {
        self.lock().stopped
    }
    fn end(&self) {
        self.lock().ended = true;
        self.changed.notify_all();
    }
    /// Stop the writer, and wait up to WAIT for it to end: whether it did.
    fn stop(&self, wait: Duration) -> bool {
        let mut queue = self.lock();
        queue.stopped = true;
        self.changed.notify_all();
        queue = self.changed.wait_timeout_while(queue, wait, |queue| !queue.ended)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(queue, _)| queue);
        queue.ended
    }
    /// The next snapshot to save, or None once stopped.
    fn next(&self) -> Option<InspectSnapshot> {
        let mut queue = self.lock();
        loop {
            if queue.stopped { return None; }
            if let Some(snapshot) = queue.pending.pop_front() { return Some(snapshot); }
            queue = self.changed.wait(queue).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

struct InspectListener {
    path: PathBuf,
    /// The socket's device and inode: a path another process has since
    /// taken is not unlinked.
    identity: (u64, u64),
    stop: Arc<AtomicBool>,
    store: Option<Arc<InspectStore>>,
}

/// Queue SNAPSHOT for the listener's store, if it has one.
pub(super) fn keep(snapshot: InspectSnapshot) {
    if let Some(store) = inspect_lock(&INSPECT_LISTENER).as_ref().and_then(|listener| listener.store.as_ref()) {
        store.push(snapshot);
    }
}

fn inspect_reply(answered: bool) -> String {
    let status = if answered { r#""status":"ok""# } else { r#""status":"busy","detail":"no safe point""# };
    match &*inspect_lock(&INSPECT_SLOT) {
        Some(s) => format!(r#"{{"v":1,{status},"generation":{},"age_ms":{},"snapshot":{}}}"#, s.generation, s.at.elapsed().as_millis(), s.json),
        None => format!(r#"{{"v":1,{status},"snapshot":null}}"#),
    }
}

/// The peer's uid, from the kernel's record of who connected.
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    rustix::net::sockopt::socket_peercred(stream).ok().map(|credentials| credentials.uid.as_raw())
}

/// The client's line, within DEADLINE however slowly it comes.
fn inspect_line(stream: &mut std::os::unix::net::UnixStream, deadline: Instant) -> Option<([u8; 16], usize)> {
    use std::io::Read;
    let mut line = [0u8; 16];
    let mut length = 0;
    while length < line.len() && !line[..length].contains(&b'\n') {
        let left = deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut line[length..]) {
            Ok(n) if n > 0 => length += n,
            _ => return None,
        }
    }
    Some((line, length))
}

/// BYTES to the client, within DEADLINE however slowly it reads.
fn inspect_write(stream: &mut std::os::unix::net::UnixStream, mut bytes: &[u8], deadline: Instant) {
    use std::io::Write;
    while !bytes.is_empty() {
        let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) else { return };
        if stream.set_write_timeout(Some(left)).is_err() { return; }
        match stream.write(bytes) {
            Ok(n) if n > 0 => bytes = &bytes[n..],
            _ => return,
        }
    }
}

/// One client: the line `inspect', answered once. STOP ends the wait.
fn inspect_serve(mut stream: std::os::unix::net::UnixStream, stop: &AtomicBool) {
    if peer_uid(&stream) != Some(rustix::process::geteuid().as_raw()) { return; }
    let Some((line, length)) = inspect_line(&mut stream, Instant::now() + INSPECT_IO) else { return };
    if &line[..length] != b"inspect\n" { return; }
    let generation = INSPECT_REQUESTED.fetch_add(1, Ordering::SeqCst) + 1;
    let deadline = Instant::now() + INSPECT_WAIT;
    while INSPECT_SERVED.load(Ordering::SeqCst) < generation && Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut reply = inspect_reply(INSPECT_SERVED.load(Ordering::SeqCst) >= generation);
    reply.push('\n');
    inspect_write(&mut stream, reply.as_bytes(), Instant::now() + INSPECT_IO);
}

/// A store directory is used only if it is a real directory of ours that
/// no one else may read.
fn inspect_store_ready(store: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(store).is_err() { return false; }
    std::fs::symlink_metadata(store).is_ok_and(|meta| {
        meta.is_dir() && meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0
    })
}

/// Save SNAPSHOT in STORE, then keep the newest [`INSPECT_KEEP`]. Each file
/// call after the first looks at LIVE first: stopped, none follows, and an
/// unfinished snapshot's temporary file goes.
fn inspect_save(store: &Path, snapshot: &InspectSnapshot, live: &InspectStore) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let pid = std::process::id();
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let name = format!("inspect-{pid}-{}.json", snapshot.generation);
    let temporary = store.join(format!(".{name}.tmp"));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    write!(file, r#"{{"v":1,"pid":{pid},"time":{time},"generation":{},"snapshot":{}}}"#, snapshot.generation, snapshot.json)?;
    file.sync_all()?;
    if live.stopped() { return std::fs::remove_file(&temporary); }
    std::fs::rename(&temporary, store.join(name))?;
    let mut saved: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(store)?.filter_map(Result::ok)
        .take_while(|_| !live.stopped())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("inspect-"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    saved.sort();
    let surplus = saved.len().saturating_sub(INSPECT_KEEP);
    for (_, path) in &saved[..surplus] {
        if live.stopped() { break; }
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

fn inspect_store_thread(directory: &Path, store: &InspectStore) {
    if !store.stopped() && inspect_store_ready(directory) {
        while let Some(snapshot) = store.next() {
            let _ = inspect_save(directory, &snapshot, store);
        }
    }
    store.end();
}

/// Listen for inspect requests at DIRECTORY/inspect.sock, and keep snapshots
/// in STORE when given. DIRECTORY is private to this user (`romacs-mcp-start'
/// checks it). A socket no one answers on is a dead session's and is replaced.
// HOST(acquisition): a listening socket and its store
pub fn inspect_listen(directory: &str, store: Option<&str>) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    gate(|| "inspect listener".into())?;
    inspect_stop();
    let path = Path::new(directory).join("inspect.sock");
    match UnixStream::connect(&path) {
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AddrInUse)),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => std::fs::remove_file(&path)?,
        Err(_) => {}
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let meta = std::fs::symlink_metadata(&path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let accepting = stop.clone();
    std::thread::Builder::new().name("romacs-inspect".into()).spawn(move || {
        for stream in listener.incoming() {
            if accepting.load(Ordering::SeqCst) { return; }
            if let Ok(stream) = stream { inspect_serve(stream, &accepting); }
        }
    })?;
    let store = match store.map(PathBuf::from) {
        Some(directory) => {
            let store = Arc::<InspectStore>::default();
            let storing = store.clone();
            std::thread::Builder::new().name("romacs-inspect-store".into())
                .spawn(move || inspect_store_thread(&directory, &storing))?;
            Some(store)
        }
        None => None,
    };
    *inspect_lock(&INSPECT_LISTENER) = Some(InspectListener { path, identity: (meta.dev(), meta.ino()), stop, store });
    inspect_target_here();
    INSPECT_ENABLED.store(true, Ordering::SeqCst);
    Ok(())
}

/// Stop listening: the threads end and the socket goes, if it is still ours.
/// The store's writer has ended when this returns, so its directory can be
/// removed (a test's private state is, at once): it looks at its stop before
/// each file call, and this waits for it at most [`INSPECT_STOP_WAIT`]. Past
/// that, a file system stalled in the one call under way, this returns anyway;
/// that call may still complete, and the writer then ends making nothing more
/// (it removes its own unfinished temporary file).
// HOST(acquisition): connects to the listener to wake it (a socket, rule 1: acquisition first),
// then removes its file
pub fn inspect_stop() {
    use std::os::unix::fs::MetadataExt;
    let Some(listener) = inspect_lock(&INSPECT_LISTENER).take() else { return };
    INSPECT_ENABLED.store(false, Ordering::SeqCst);
    listener.stop.store(true, Ordering::SeqCst);
    if let Some(store) = &listener.store { store.stop(INSPECT_STOP_WAIT); }
    // The accept loop looks at its flag once a connection wakes it.
    let _ = std::os::unix::net::UnixStream::connect(&listener.path);
    let ours = std::fs::symlink_metadata(&listener.path).is_ok_and(|meta| (meta.dev(), meta.ino()) == listener.identity);
    if ours { let _ = std::fs::remove_file(&listener.path); }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer that never ends holds a stop for its bound, and no longer.
    #[test]
    fn a_stop_waits_for_the_store_writer_at_most_its_bound() {
        let store = InspectStore::default();
        let started = Instant::now();
        assert!(!store.stop(INSPECT_STOP_WAIT), "no writer said it ended");
        let waited = started.elapsed();
        eprintln!("a stop past its bound took {waited:?}");
        assert!(waited >= INSPECT_STOP_WAIT && waited < Duration::from_secs(1), "{waited:?}");
        store.end();
        assert!(store.stop(INSPECT_STOP_WAIT), "an ended writer is seen at once");
    }
}
