//! Unix-socket NDJSON daemon (`romacs-mail serve`), client sessions and notifications.

use crate::db::eval::Clock;
use crate::db::fast_index::FastIndex;
use crate::db::schema::{expand_tilde, load_config, open_reader, open_writer};
use crate::db::search::{clear_search_results, execute_count};
use crate::db::tags::{folders, tag_counts};
use crate::maildir::{resolve_sent_folder, write_sent_maildir_copy};
use crate::model::{
    AccountStatus, IndexStatus, IndexingProgress, MAX_LINE_BYTES, MailConfig, MailError,
    SearchReply, StatusPayload,
};
use crate::net::{AccountConfig, send_message};
use crate::now_unix;
use crate::proto::{
    ReadLineResult, RpcRequest, format_arrived_event, format_error_line, format_event_line,
    format_result_line, make_hello, read_bounded_line,
};
use crate::query::compiler::{CompiledSearch, compile_search};
use crate::sync::store::{CommitOutcome, SyncCommit};
use crate::sync::{SyncHost, SyncManager, dry_run_accounts};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::{BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod find;
mod parts;
mod rescan;
#[cfg(test)]
mod tests;
mod writer;

const TREE_PAYLOAD: usize = MAX_LINE_BYTES - 4096;
const STATUS_THROTTLE: Duration = Duration::from_millis(250);

/// Runtime paths for starting the daemon.
#[derive(Debug, Clone)]
pub struct ServerPaths {
    /// Path to `index.sqlite`.
    pub index_path: PathBuf,
    /// Path to `mail.sock`.
    pub socket_path: PathBuf,
    /// Directory for large bodies and extracted parts.
    pub tmp_dir: PathBuf,
}

/// Handle to a running server (used in tests for clean shutdown).
pub struct ServerHandle {
    accept_thread: JoinHandle<()>,
    writer_thread: JoinHandle<()>,
    shared: Arc<SharedState>,
}

impl ServerHandle {
    /// Signal shutdown and wait for the server threads to finish.
    pub fn stop(self) {
        let shared = Arc::clone(&self.shared);
        shared.shutdown.store(true, Ordering::SeqCst);
        shared.sync.stop_all();
        let _ = UnixStream::connect(&shared.paths.socket_path);
        let _ = shared.writer_tx.send(WriteCmd::Shutdown);
        self.join();
        let _ = std::fs::remove_file(&shared.paths.socket_path);
    }

    fn join(self) {
        let _ = self.accept_thread.join();
        let _ = self.writer_thread.join();
    }
}

type Reply<T> = Sender<Result<T, MailError>>;

enum WriteCmd {
    Configure {
        config: MailConfig,
        reply: Reply<()>,
    },
    MaterializeSearch(SearchCmd),
    DropSearch(i64),
    Tag(TagCmd),
    IndexSentFile {
        path: PathBuf,
        folder: String,
        reply: Reply<()>,
    },
    TriggerIndex,
    SyncCommit {
        commit: SyncCommit,
        reply: Reply<CommitOutcome>,
    },
    ApplySpamModel(Result<crate::spam::TrainedModel, MailError>),
    Shutdown,
}

struct SearchCmd {
    query: String,
    clock: Clock,
    replace: Option<i64>,
    limit: Option<usize>,
    reply: Reply<SearchReply>,
}

struct TagCmd {
    query: String,
    /// Only what a search shows: less the default exclusions.
    shown: bool,
    add: Vec<String>,
    remove: Vec<String>,
    clock: Clock,
    reply: Reply<u64>,
}

struct SharedState {
    paths: ServerPaths,
    writer_tx: Sender<WriteCmd>,
    clients: Mutex<Vec<Sender<String>>>,
    config: Mutex<MailConfig>,
    indexing: Mutex<Option<IndexingProgress>>,
    msg_count: AtomicI64,
    thread_count: AtomicI64,
    last_status_emit: Mutex<Option<Instant>>,
    fast_index: RwLock<FastIndex>,
    shutdown: AtomicBool,
    spam_training: AtomicBool,
    index_queued: AtomicBool,
    sync: SyncManager,
    find: find::FindState,
}

// Every client and the writer keep the daemon alive. The account callbacks
// must not keep their own manager (and the entire index) alive after stop.
impl SyncHost for Weak<SharedState> {
    fn commit(&self, commit: SyncCommit) -> Result<CommitOutcome, MailError> {
        self.upgrade()
            .ok_or_else(writer_unavailable)?
            .write(|reply| WriteCmd::SyncCommit { commit, reply })
    }

    fn status_changed(&self) {
        if let Some(shared) = self.upgrade() {
            shared.emit_status(true);
        }
    }

    fn arrived(&self, account: &str, folder: &str, count: usize, threads: &[i64]) {
        if let Some(shared) = self.upgrade() {
            shared.broadcast(&format_arrived_event(account, folder, count, threads));
        }
    }
}

fn writer_unavailable() -> MailError {
    MailError::Internal("writer thread unavailable".into())
}

impl SharedState {
    fn new(
        paths: ServerPaths,
        writer_tx: Sender<WriteCmd>,
        config: MailConfig,
        counts: (i64, i64),
        fast_index: FastIndex,
    ) -> Arc<Self> {
        Arc::new_cyclic(|host: &Weak<Self>| Self {
            sync: SyncManager::new(Arc::new(host.clone()), paths.index_path.clone()),
            paths,
            writer_tx,
            clients: Mutex::new(Vec::new()),
            config: Mutex::new(config),
            indexing: Mutex::new(None),
            msg_count: AtomicI64::new(counts.0),
            thread_count: AtomicI64::new(counts.1),
            last_status_emit: Mutex::new(None),
            fast_index: RwLock::new(fast_index),
            shutdown: AtomicBool::new(false),
            spam_training: AtomicBool::new(false),
            index_queued: AtomicBool::new(false),
            find: find::FindState::default(),
        })
    }

    fn write<T>(&self, command: impl FnOnce(Reply<T>) -> WriteCmd) -> Result<T, MailError> {
        let (reply, result) = bounded(1);
        self.writer_tx
            .send(command(reply))
            .map_err(|_| writer_unavailable())?;
        result
            .recv()
            .map_err(|_| MailError::Internal("writer dropped reply".into()))?
    }

    fn config(&self) -> Result<MailConfig, MailError> {
        self.config
            .lock()
            .map(|cfg| cfg.clone())
            .map_err(|_| MailError::Internal("config lock poisoned".into()))
    }

    fn refresh_counts(&self, conn: &Connection) -> i64 {
        let (messages, threads) = rescan::read_counts(conn);
        self.msg_count.store(messages, Ordering::Relaxed);
        self.thread_count.store(threads, Ordering::Relaxed);
        messages
    }

    /// Queue at most one incremental local Maildir rescan pass on the writer thread.
    fn queue_index(&self) {
        if !self.index_queued.swap(true, Ordering::SeqCst) {
            let _ = self.writer_tx.send(WriteCmd::TriggerIndex);
        }
    }

    fn snapshot_status(&self) -> StatusPayload {
        let accounts = self
            .config
            .lock()
            .map(|c| {
                c.account_names()
                    .into_iter()
                    .map(|name| {
                        self.sync.status(&name).unwrap_or(AccountStatus {
                            name,
                            state: "idle".into(),
                            error: None,
                            last: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let indexing = self.indexing.lock().ok().and_then(|g| g.clone());
        StatusPayload {
            accounts,
            index: IndexStatus {
                messages: self.msg_count.load(Ordering::Relaxed),
                threads: self.thread_count.load(Ordering::Relaxed),
                indexing,
            },
        }
    }

    fn broadcast(&self, line: &str) {
        let Ok(mut guard) = self.clients.lock() else {
            return;
        };
        // Never drop a live client on a full event queue; drop the redundant event instead.
        guard.retain(|tx| {
            !matches!(
                tx.try_send(line.to_owned()),
                Err(TrySendError::Disconnected(_))
            )
        });
    }

    fn emit_status(&self, force: bool) {
        let should_emit = self.last_status_emit.lock().is_ok_and(|mut last| {
            let now = Instant::now();
            if force || last.is_none_or(|t| now.duration_since(t) >= STATUS_THROTTLE) {
                *last = Some(now);
                true
            } else {
                false
            }
        });
        if should_emit {
            let payload = self.snapshot_status();
            if let Ok(val) = serde_json::to_value(payload) {
                self.broadcast(&format_event_line("status", &val));
            }
        }
    }

    fn emit_changed(&self, threads: &[i64]) {
        let mut batch = threads.to_vec();
        batch.sort_unstable();
        batch.dedup();
        self.broadcast(&format_event_line("changed", &json!({ "threads": batch })));
    }
}

/// An exclusive lock on `<index>.lock`, held until the file is dropped.
fn lock_beside(index: &Path) -> Result<std::fs::File, MailError> {
    if let Some(parent) = index.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = index.as_os_str().to_owned();
    name.push(".lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(name)?;
    file.lock()?;
    Ok(file)
}

/// Start the daemon in background threads (returns `None` if an existing daemon already answers).
///
/// # Errors
/// Returns `MailError::Io` or `MailError::Db` if binding or DB setup fails.
pub fn start_server(paths: ServerPaths) -> Result<Option<ServerHandle>, MailError> {
    start_server_with_rescan(paths, rescan::LOCAL_RESCAN_INTERVAL)
}

/// Start the daemon with a custom local Maildir rescan interval.
///
/// # Errors
/// Returns `MailError::Io` or `MailError::Db` if binding or DB setup fails.
pub fn start_server_with_rescan(
    paths: ServerPaths,
    rescan_interval: Duration,
) -> Result<Option<ServerHandle>, MailError> {
    // A second `serve` waits here until the first has migrated and bound,
    // then finds its socket alive.
    let startup = lock_beside(&paths.index_path)?;
    if UnixStream::connect(&paths.socket_path).is_ok() {
        return Ok(None);
    }
    ensure_socket_dir(&paths.socket_path)?;
    if paths.socket_path.exists() {
        let _ = std::fs::remove_file(&paths.socket_path);
    }
    let conn = open_writer(&paths.index_path)?;
    clear_search_results(&conn)?;
    let initial_cfg = load_config(&conn)?.unwrap_or_default();
    let counts = rescan::read_counts(&conn);
    let fast_index = FastIndex::load(&conn)?;
    let listener = UnixListener::bind(&paths.socket_path)?;
    drop(startup);
    crate::warm::spawn(&paths.index_path);

    let (writer_tx, writer_rx) = unbounded();
    let shared = SharedState::new(paths, writer_tx, initial_cfg.clone(), counts, fast_index);
    shared.sync.configure(&initial_cfg);
    shared.find.refresh_book(&shared.paths.index_path);
    if !initial_cfg.root.is_empty() {
        shared.queue_index();
    }
    let writer = writer::Writer::new(conn, Arc::clone(&shared));
    let writer_thread = thread::spawn(move || writer.run(writer_rx, rescan_interval));
    let accept_shared = Arc::clone(&shared);
    let accept_thread = thread::spawn(move || accept_loop(&listener, &accept_shared));
    Ok(Some(ServerHandle {
        accept_thread,
        writer_thread,
        shared,
    }))
}

/// Run the daemon in the foreground until interrupted (exits `Ok(())` if already running).
///
/// # Errors
/// Returns `MailError::Io` or `MailError::Db` on startup failure.
pub fn run_serve(paths: ServerPaths) -> Result<(), MailError> {
    if let Some(handle) = start_server(paths)? {
        handle.join();
    }
    Ok(())
}

fn ensure_socket_dir(socket_path: &Path) -> Result<(), MailError> {
    if let Some(parent) = socket_path.parent()
        && !parent.exists()
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    Ok(())
}

fn accept_loop(listener: &UnixListener, shared: &Arc<SharedState>) {
    for stream in listener.incoming() {
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let state = Arc::clone(shared);
        thread::spawn(move || handle_client(stream, state));
    }
}

fn handle_client(stream: UnixStream, shared: Arc<SharedState>) {
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    let (out, rx) = bounded(256);
    let hello = make_hello(&shared.paths.index_path.to_string_lossy());
    if let Ok(mut banner) = serde_json::to_string(&hello) {
        banner.push('\n');
        let _ = out.send(banner);
    }
    if let Ok(mut clients) = shared.clients.lock() {
        clients.push(out.clone());
    }
    let writer = thread::spawn(move || client_write_loop(writer_stream, &rx));
    let reader = open_reader(&shared.paths.index_path).ok();
    let client = Client {
        shared,
        out,
        reader,
    };
    client.serve(stream);
    if let Ok(mut clients) = client.shared.clients.lock() {
        clients.retain(|other| !other.same_channel(&client.out));
    }
    drop(client);
    let _ = writer.join();
}

fn client_write_loop(mut stream: UnixStream, rx: &Receiver<String>) {
    for line in rx {
        if stream.write_all(line.as_bytes()).is_err() || stream.flush().is_err() {
            break;
        }
    }
}

fn reply(out: &Sender<String>, id: &Value, result: Result<Value, MailError>) -> bool {
    let line = match result {
        Ok(value) => format_result_line(id, &value),
        Err(error) => format_error_line(id, &error),
    };
    out.send(line).is_ok()
}

/// The read-only connection belongs to this socket's request thread.
/// Only the output queue and shared daemon state go to background work.
struct Client {
    shared: Arc<SharedState>,
    out: Sender<String>,
    reader: Option<Connection>,
}

impl Client {
    fn serve(&self, stream: UnixStream) {
        let mut input = BufReader::new(stream);
        loop {
            let request = match read_bounded_line(&mut input, MAX_LINE_BYTES) {
                Ok(ReadLineResult::Eof) | Err(_) => break,
                Ok(ReadLineResult::TooLong) => Err(MailError::Invalid(
                    "request line exceeds 1 MiB limit".into(),
                )),
                Ok(ReadLineResult::Line(line)) if line.trim().is_empty() => continue,
                Ok(ReadLineResult::Line(line)) => {
                    serde_json::from_str(&line).map_err(MailError::Json)
                }
            };
            let connected = match request {
                Ok(req) => self.dispatch(req),
                Err(err) => reply(&self.out, &Value::Null, Err(err)),
            };
            if !connected {
                break;
            }
        }
    }

    fn dispatch(&self, req: RpcRequest) -> bool {
        let params = &req.params;
        let shared = &self.shared;
        let result = match req.method.as_str() {
            "hello" => serde_json::to_value(make_hello(&shared.paths.index_path.to_string_lossy()))
                .map_err(MailError::Json),
            "status" => serde_json::to_value(shared.snapshot_status()).map_err(MailError::Json),
            "search" => handle_search(params, shared),
            "count" => self.count(params),
            "show" => parts::show(params, self),
            "tree" => return self.tree(&req),
            "hits" => return self.background(req, find::handle_hits),
            "filter" => return self.background(req, find::handle_filter),
            "addresses" => Ok(find::handle_addresses(params, shared)),
            "tags" => self.tags(params),
            "part" => parts::part(params, self),
            "html" => parts::html(params, self),
            "tag" => handle_tag(params, shared),
            "send" => return self.background(req, handle_send),
            "configure" => handle_configure(req.params, shared),
            "sync" => handle_sync(params, shared),
            other => Err(MailError::Unsupported(format!("unknown method: {other}"))),
        };
        reply(&self.out, &req.id, result)
    }

    // A slow file or network must not hold up the next request.
    fn background(
        &self,
        req: RpcRequest,
        handler: fn(&Value, &SharedState) -> Result<Value, MailError>,
    ) -> bool {
        let shared = Arc::clone(&self.shared);
        let out = self.out.clone();
        thread::spawn(move || {
            reply(&out, &req.id, handler(&req.params, &shared));
        });
        true
    }

    /// If opening at accept failed, retry just for this request.
    fn with_reader<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T, MailError>,
    ) -> Result<T, MailError> {
        match &self.reader {
            Some(conn) => read(conn),
            None => read(&open_reader(&self.shared.paths.index_path)?),
        }
    }

    fn count(&self, params: &Value) -> Result<Value, MailError> {
        let query = req_str(params, "query")?;
        let count = self.with_reader(|conn| {
            execute_count(
                conn,
                self.shared.fast_index.read().ok().as_deref(),
                query,
                clock(params),
            )
        })?;
        Ok(json!({ "count": count }))
    }

    fn tags(&self, params: &Value) -> Result<Value, MailError> {
        self.with_reader(|conn| {
            let index = self.shared.fast_index.read().ok();
            let clock = clock(params);
            let tags = tag_counts(conn, index.as_deref(), clock.now, clock.utc_offset)?;
            drop(index);
            Ok(json!({ "tags": tags, "folders": folders(conn)? }))
        })
    }

    /// Rows go first, then snippets to this socket alone. Warm its filter
    /// after the snippets, off the request thread.
    fn tree(&self, req: &RpcRequest) -> bool {
        let (thread, rows, files) = match find::tree(&req.params, self) {
            Ok(tree) => tree,
            Err(err) => return reply(&self.out, &req.id, Err(err)),
        };
        if !reply(&self.out, &req.id, Ok(rows)) {
            return false;
        }
        let out = self.out.clone();
        let state = Arc::clone(&self.shared);
        thread::spawn(move || {
            let snippets = crate::db::tree::read_snippets(&files, TREE_PAYLOAD);
            let event = json!({ "thread": thread, "snippets": snippets });
            let _ = out.send(format_event_line("snippets", &event));
            if let Ok(conn) = open_reader(&state.paths.index_path) {
                let _ = state.find.thread_words(&conn, thread);
            }
        });
        true
    }
}

fn limit(params: &Value) -> Option<usize> {
    usize::try_from(params["limit"].as_u64()?).ok()
}

fn clock(params: &Value) -> Clock {
    Clock {
        now: now_unix(),
        utc_offset: params["utc_offset"].as_i64().unwrap_or(0),
    }
}

fn handle_send(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let path_str = req_str(params, "path")?;
    let from = req_str(params, "from")?;
    let cfg = shared.config()?;
    let account = cfg.find_account_by_from(from)?;
    let spool_path = Path::new(path_str);
    let receipt = send_message(&account, spool_path)?;
    handle_sent_copy(&cfg, &account, spool_path, shared)?;
    let _ = std::fs::remove_file(spool_path);
    Ok(json!({ "message_id": receipt.message_id.unwrap_or_default() }))
}

fn handle_sent_copy(
    cfg: &MailConfig,
    account: &AccountConfig,
    spool_path: &Path,
    shared: &SharedState,
) -> Result<(), MailError> {
    if cfg.readonly {
        return Ok(());
    }
    if !account.saves_local_sent() {
        let _ = shared.sync.request(Some(&account.name));
        return Ok(());
    }
    if cfg.root.is_empty() {
        return Ok(());
    }
    let raw = std::fs::read(spool_path)?;
    let root = expand_tilde(&cfg.root);
    let (sent_dir, folder) = resolve_sent_folder(&root, &account.maildir, account.sent_folder());
    let cur_path = write_sent_maildir_copy(&sent_dir, &raw)?;
    shared.write(|reply| WriteCmd::IndexSentFile {
        path: cur_path,
        folder,
        reply,
    })
}

fn handle_search(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let query = req_str(params, "query")?;
    let replace = params.get("replace").and_then(Value::as_i64);
    let clock = clock(params);
    let result = if let CompiledSearch::Direct(reply) =
        compile_search(query, clock.now, clock.utc_offset)?
    {
        if let Some(old) = replace {
            let _ = shared.writer_tx.send(WriteCmd::DropSearch(old));
        }
        reply
    } else {
        shared.write(|reply| {
            WriteCmd::MaterializeSearch(SearchCmd {
                query: query.to_owned(),
                clock,
                replace,
                limit: limit(params),
                reply,
            })
        })?
    };
    Ok(serde_json::to_value(result)?)
}

fn handle_tag(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let query = req_str(params, "query")?.to_owned();
    let add = opt_str_list(params, "add")?;
    let remove = opt_str_list(params, "remove")?;
    let count = shared.write(|reply| {
        WriteCmd::Tag(TagCmd {
            query,
            shown: params["shown"] == true,
            add,
            remove,
            clock: clock(params),
            reply,
        })
    })?;
    Ok(json!({ "messages": count }))
}

fn handle_configure(params: Value, shared: &SharedState) -> Result<Value, MailError> {
    let config = serde_json::from_value(params)?;
    shared.write(|reply| WriteCmd::Configure { config, reply })?;
    Ok(json!({}))
}

fn handle_sync(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let account = params.get("account").and_then(Value::as_str);
    if params["dry_run"] == true {
        let cfg = shared.config().unwrap_or_default();
        let reports = dry_run_accounts(&cfg, &shared.paths.index_path, account)?;
        return Ok(json!({ "accounts": reports }));
    }
    shared.sync.request(account)?;
    if account.is_none() {
        shared.queue_index();
    }
    Ok(json!({}))
}

fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, MailError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| MailError::Invalid(format!("missing string parameter '{key}'")))
}

fn req_i64(params: &Value, key: &str) -> Result<i64, MailError> {
    params
        .get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| MailError::Invalid(format!("missing integer parameter '{key}'")))
}

fn opt_str_list(params: &Value, key: &str) -> Result<Vec<String>, MailError> {
    let Some(val) = params.get(key) else {
        return Ok(Vec::new());
    };
    let arr = val
        .as_array()
        .ok_or_else(|| MailError::Invalid(format!("parameter '{key}' must be an array")))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| MailError::Invalid(format!("'{key}' items must be strings")))?;
        out.push(s.to_owned());
    }
    Ok(out)
}
