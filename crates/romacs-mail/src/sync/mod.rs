//! IMAP sync (replaces mbsync): one thread per account, IDLE on its inbox,
//! a pure planner between server, Maildir and the remembered pairs, and
//! one-time adoption of the Maildirs mbsync kept.  See doc/mail-protocol.org
//! (`sync`) and the planner's rules in [`plan`].

pub mod account;
pub mod flags;
pub mod folder;
pub mod layout;
pub mod local;
pub mod mbsync;
pub mod plan;
pub mod store;

use crate::db::schema::expand_tilde;
use crate::model::{AccountStatus, MailConfig, MailError};
use crate::net::AccountConfig;
use account::{AccountCtx, AccountReport, dry_run, run_account};
use crossbeam_channel::{Sender, unbounded};
use std::collections::BTreeMap;
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use store::{CommitOutcome, SyncCommit};

/// What sync needs from the daemon.
pub trait SyncHost: Send + Sync {
    /// Run a folder pass's commit on the writer thread and wait for it.
    ///
    /// # Errors
    /// The writer's failure.
    fn commit(&self, commit: SyncCommit) -> Result<CommitOutcome, MailError>;
    /// An account's status changed (read it with [`SyncManager::status`]).
    fn status_changed(&self);
    /// New mail in an account's IDLE folder.
    fn arrived(&self, account: &str, folder: &str, count: usize, threads: &[i64]);
}

/// Why an account thread wakes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wake {
    All,
    Folder(String),
    Stop,
}

impl Wake {
    /// Coalesce queued wake-ups into one pass.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Stop, _) | (_, Self::Stop) => Self::Stop,
            (Self::Folder(a), Self::Folder(b)) if a == b => Self::Folder(a),
            _ => Self::All,
        }
    }
}

/// Account name → its latest sync status; account threads write it.
pub type Statuses = Arc<Mutex<BTreeMap<String, AccountStatus>>>;

/// An account's stop signal: a flag its threads poll, and the IDLE
/// connection's socket, shut down so a blocked IDLE returns at once.
#[derive(Debug, Default)]
pub struct StopSignal {
    flag: AtomicBool,
    idle: Mutex<Option<TcpStream>>,
}

impl StopSignal {
    #[must_use]
    pub fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Ok(mut idle) = self.idle.lock()
            && let Some(sock) = idle.take()
        {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }

    /// Keep the IDLE connection's socket (`None` lets it go) so [`set`]
    /// can cut it; false when already stopped.
    ///
    /// [`set`]: Self::set
    pub fn hold_idle(&self, sock: Option<TcpStream>) -> bool {
        let Ok(mut idle) = self.idle.lock() else {
            return false;
        };
        if self.is_set() {
            return false;
        }
        *idle = sock;
        true
    }
}

struct Running {
    root: String,
    account: AccountConfig,
    tx: Sender<Wake>,
    stop: Arc<StopSignal>,
    thread: JoinHandle<()>,
}

/// Account threads: the running ones, and stopped ones a replacement must
/// wait for, so two threads never sync the same folders.
#[derive(Default)]
struct Threads {
    running: BTreeMap<String, Running>,
    stopping: BTreeMap<String, JoinHandle<()>>,
}

impl Threads {
    fn stop(&mut self, name: &str) {
        if let Some(r) = self.running.remove(name) {
            r.stop.set();
            let _ = r.tx.send(Wake::Stop);
            self.stopping.insert(name.to_owned(), r.thread);
        }
    }
}

/// The daemon's account threads and their status.
pub struct SyncManager {
    host: Arc<dyn SyncHost>,
    index_path: PathBuf,
    threads: Mutex<Threads>,
    status: Statuses,
}

impl SyncManager {
    #[must_use]
    pub fn new(host: Arc<dyn SyncHost>, index_path: PathBuf) -> Self {
        Self {
            host,
            index_path,
            threads: Mutex::new(Threads::default()),
            status: Statuses::default(),
        }
    }

    /// Start, keep or stop account threads for a new configuration: an
    /// account whose settings did not change keeps running.  A replacement
    /// thread first waits for the one it replaces; nothing here blocks, as
    /// this runs on the writer thread an account thread may be waiting on.
    pub fn configure(&self, cfg: &MailConfig) {
        let root = expand_tilde(&cfg.root);
        let mut wanted: BTreeMap<String, (AccountConfig, AccountCtx)> = BTreeMap::new();
        let mut notes: Vec<AccountStatus> = Vec::new();
        for raw in &cfg.accounts {
            let account: AccountConfig = match serde_json::from_value(raw.clone()) {
                Ok(a) => a,
                Err(e) => {
                    if let Some(name) = raw.get("name").and_then(serde_json::Value::as_str) {
                        notes.push(note(name, "failed", format!("bad account: {e}")));
                    }
                    continue;
                }
            };
            let Some(ctx) = AccountCtx::new(&account, root.clone(), self.index_path.clone()) else {
                continue;
            };
            if cfg.readonly || cfg.root.is_empty() {
                notes.push(note(&ctx.name, "idle", "readonly: sync is off".into()));
                continue;
            }
            wanted.insert(ctx.name.clone(), (account, ctx));
        }
        let Ok(mut threads) = self.threads.lock() else {
            return;
        };
        let changed: Vec<String> = threads
            .running
            .iter()
            .filter(|(name, r)| {
                wanted
                    .get(*name)
                    .is_none_or(|(account, _)| r.root != cfg.root || r.account != *account)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in &changed {
            threads.stop(name);
        }
        if let Ok(mut status) = self.status.lock() {
            status.retain(|name, _| threads.running.contains_key(name));
            for n in notes {
                status.insert(n.name.clone(), n);
            }
        }
        for (name, (account, ctx)) in wanted {
            if threads.running.contains_key(&name) {
                continue;
            }
            let before = threads.stopping.remove(&name);
            let (tx, rx) = unbounded();
            let stop = Arc::new(StopSignal::default());
            let (host, status, tx2, stop2) = (
                Arc::clone(&self.host),
                Arc::clone(&self.status),
                tx.clone(),
                Arc::clone(&stop),
            );
            let thread = std::thread::spawn(move || {
                if let Some(before) = before {
                    let _ = before.join();
                }
                run_account(&ctx, &rx, &tx2, &stop2, host.as_ref(), &status);
            });
            let root = cfg.root.clone();
            threads.running.insert(
                name,
                Running {
                    root,
                    account,
                    tx,
                    stop,
                    thread,
                },
            );
        }
    }

    /// Sync an account (all when `None`) now.
    ///
    /// # Errors
    /// `MailError::Invalid` for an account that does not sync here.
    pub fn request(&self, account: Option<&str>) -> Result<(), MailError> {
        let threads = self
            .threads
            .lock()
            .map_err(|_| MailError::Internal("sync state poisoned".into()))?;
        let mut hit = false;
        for (name, r) in &threads.running {
            if account.is_none_or(|a| a == name) {
                hit = true;
                let _ = r.tx.send(Wake::All);
            }
        }
        if let Some(a) = account
            && !hit
        {
            return Err(MailError::Invalid(format!(
                "account '{a}' does not sync here"
            )));
        }
        Ok(())
    }

    /// The account's sync status, if sync knows it.
    #[must_use]
    pub fn status(&self, account: &str) -> Option<AccountStatus> {
        self.status.lock().ok()?.get(account).cloned()
    }

    /// Stop every account thread (without waiting: see [`Self::configure`]).
    pub fn stop_all(&self) {
        if let Ok(mut threads) = self.threads.lock() {
            let names: Vec<String> = threads.running.keys().cloned().collect();
            for name in names {
                threads.stop(&name);
            }
        }
    }
}

fn note(name: &str, state: &str, error: String) -> AccountStatus {
    AccountStatus {
        name: name.to_owned(),
        state: state.to_owned(),
        error: Some(error),
        last: None,
    }
}

/// Plan every configured account (or one) against its server and print what
/// a pass would do; writes nothing, so it runs under `readonly` too.
///
/// # Errors
/// `MailError::Invalid` for an unknown account name.
pub fn dry_run_accounts(
    cfg: &MailConfig,
    index_path: &std::path::Path,
    account: Option<&str>,
) -> Result<Vec<AccountReport>, MailError> {
    let root = expand_tilde(&cfg.root);
    let ctxs: Vec<AccountCtx> = cfg
        .parsed_accounts()
        .into_iter()
        .filter(|a| account.is_none_or(|n| n == a.name))
        .filter_map(|a| AccountCtx::new(&a, root.clone(), index_path.to_path_buf()))
        .collect();
    if let Some(a) = account
        && ctxs.is_empty()
    {
        return Err(MailError::Invalid(format!(
            "account '{a}' does not sync here"
        )));
    }
    Ok(ctxs.iter().map(dry_run).collect())
}

#[cfg(test)]
mod tests {
    use super::{StopSignal, Wake};
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[test]
    fn stopping_cuts_a_blocked_idle_read() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let _server = listener.accept().expect("accept");
        client
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("timeout");
        let stop = std::sync::Arc::new(StopSignal::default());
        assert!(stop.hold_idle(Some(client.try_clone().expect("clone"))));
        let reader = std::thread::spawn(move || client.read(&mut [0u8; 8]));
        std::thread::sleep(Duration::from_millis(50));
        let start = std::time::Instant::now();
        stop.set();
        let read = reader.join().expect("join");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(matches!(read, Ok(0) | Err(_)));
        assert!(!stop.hold_idle(None));
    }

    #[test]
    fn wakes_coalesce() {
        let f = |s: &str| Wake::Folder(s.into());
        assert_eq!(f("INBOX").merge(f("INBOX")), f("INBOX"));
        assert_eq!(f("INBOX").merge(f("Sent")), Wake::All);
        assert_eq!(Wake::All.merge(Wake::Stop), Wake::Stop);
    }
}
