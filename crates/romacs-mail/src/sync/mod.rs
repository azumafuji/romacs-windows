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
    account: AccountConfig,
    tx: Sender<Wake>,
    stop: Arc<StopSignal>,
    thread: JoinHandle<()>,
}

/// Account threads: the running ones, and stopped ones a replacement must
/// wait for, so two threads never sync the same folders.
#[derive(Default)]
struct Threads {
    root: String,
    running: BTreeMap<String, Running>,
    stopping: BTreeMap<String, JoinHandle<()>>,
}

impl Threads {
    fn retain(&mut self, keep: impl Fn(&str, &Running) -> bool) {
        for (name, r) in self.running.extract_if(.., |name, r| !keep(name, r)) {
            r.stop.set();
            let _ = r.tx.send(Wake::Stop);
            self.stopping.insert(name, r.thread);
        }
    }
}

type Accounts = BTreeMap<String, (AccountConfig, AccountCtx)>;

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
        let (wanted, notes) = self.accounts(cfg);
        let Ok(mut threads) = self.threads.lock() else {
            return;
        };
        let same_root = threads.root == cfg.root;
        threads.retain(|name, r| {
            same_root
                && wanted
                    .get(name)
                    .is_some_and(|(account, _)| r.account == *account)
        });
        threads.root.clone_from(&cfg.root);
        if let Ok(mut status) = self.status.lock() {
            status.retain(|name, _| threads.running.contains_key(name));
            for note in notes {
                status.insert(note.name.clone(), note);
            }
        }
        for (name, (account, ctx)) in wanted {
            if !threads.running.contains_key(&name) {
                let before = threads.stopping.remove(&name);
                let running = self.start(account, ctx, before);
                threads.running.insert(name, running);
            }
        }
    }

    fn accounts(&self, cfg: &MailConfig) -> (Accounts, Vec<AccountStatus>) {
        let root = expand_tilde(&cfg.root);
        let mut wanted = BTreeMap::new();
        let mut notes = Vec::new();
        for raw in &cfg.accounts {
            let account: AccountConfig = match serde_json::from_value(raw.clone()) {
                Ok(a) => a,
                Err(e) => {
                    if let Some(name) = raw.get("name").and_then(serde_json::Value::as_str) {
                        let error = format!("bad account: {e}");
                        notes.push(account_status(name, "failed", Some(error), None));
                    }
                    continue;
                }
            };
            let Some(ctx) = AccountCtx::new(&account, root.clone(), self.index_path.clone()) else {
                continue;
            };
            if cfg.readonly || cfg.root.is_empty() {
                let error = "readonly: sync is off".into();
                notes.push(account_status(&ctx.name, "idle", Some(error), None));
                continue;
            }
            wanted.insert(ctx.name.clone(), (account, ctx));
        }
        (wanted, notes)
    }

    fn start(
        &self,
        account: AccountConfig,
        ctx: AccountCtx,
        before: Option<JoinHandle<()>>,
    ) -> Running {
        let (tx, rx) = unbounded();
        let stop = Arc::new(StopSignal::default());
        let host = Arc::clone(&self.host);
        let status = Arc::clone(&self.status);
        let thread = {
            let tx = tx.clone();
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                if let Some(before) = before {
                    let _ = before.join();
                }
                run_account(&ctx, &rx, &tx, &stop, host.as_ref(), &status);
            })
        };
        Running {
            account,
            tx,
            stop,
            thread,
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
        let wake = |r: &Running| {
            let _ = r.tx.send(Wake::All);
        };
        if let Some(name) = account {
            let Some(r) = threads.running.get(name) else {
                return Err(unknown_account(name));
            };
            wake(r);
        } else {
            for r in threads.running.values() {
                wake(r);
            }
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
            threads.retain(|_, _| false);
        }
    }
}

fn account_status(
    name: &str,
    state: &str,
    error: Option<String>,
    last: Option<i64>,
) -> AccountStatus {
    AccountStatus {
        name: name.to_owned(),
        state: state.to_owned(),
        error,
        last,
    }
}

fn unknown_account(name: &str) -> MailError {
    MailError::Invalid(format!("account '{name}' does not sync here"))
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
    let reports: Vec<_> = cfg
        .parsed_accounts()
        .into_iter()
        .filter(|a| account.is_none_or(|n| n == a.name))
        .filter_map(|a| AccountCtx::new(&a, root.clone(), index_path.to_path_buf()))
        .map(|ctx| dry_run(&ctx))
        .collect();
    if let Some(name) = account
        && reports.is_empty()
    {
        return Err(unknown_account(name));
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[derive(Default)]
    struct Offline(AtomicBool);

    impl SyncHost for Offline {
        fn status_changed(&self) {
            self.0.store(true, Ordering::SeqCst);
            panic!("a stopped replacement must not start a pass");
        }

        fn commit(&self, _: SyncCommit) -> Result<CommitOutcome, MailError> {
            panic!("unexpected commit")
        }

        fn arrived(&self, _: &str, _: &str, _: usize, _: &[i64]) {
            panic!("unexpected arrival")
        }
    }

    #[test]
    fn reconfigure_keeps_or_replaces_without_waiting_for_the_previous_thread() {
        let host = Arc::new(Offline::default());
        let manager = SyncManager::new(host.clone(), PathBuf::new());
        // Every replacement must wait for this thread. The writer must stay free.
        let (release, blocked) = unbounded();
        let before = std::thread::spawn(move || {
            blocked
                .recv_timeout(Duration::from_secs(10))
                .expect("writer blocked");
        });
        let threads = || manager.threads.lock().expect("threads");
        threads().stopping.insert("A".into(), before);
        let mut cfg = MailConfig {
            root: "Mail".into(),
            accounts: vec![
                serde_json::json!({"name": "A", "imap": {"host": "127.0.0.1", "port": 0, "user": "fake"}}),
                serde_json::json!({"name": "local"}),
                serde_json::json!({"name": "bad", "imap": false}),
            ],
            ..MailConfig::default()
        };
        manager.configure(&cfg);
        let first = Arc::clone(&threads().running["A"].stop);
        manager.configure(&cfg);
        assert!(Arc::ptr_eq(&first, &threads().running["A"].stop));
        manager.request(Some("A")).expect("queue sync");

        cfg.root = "Other".into();
        manager.configure(&cfg);
        assert!(first.is_set());
        let second = Arc::clone(&threads().running["A"].stop);
        assert!(!second.is_set());
        cfg.readonly = true;
        manager.configure(&cfg);
        assert!(second.is_set());
        assert!(manager.request(Some("A")).is_err());
        let last = threads().stopping.remove("A").expect("stopping");
        release.send(()).expect("release predecessor");
        last.join().expect("stopped replacement");
        assert!(!host.0.load(Ordering::SeqCst));
        let status = manager.status("A").expect("disabled");
        assert_eq!(status.state, "idle");
        assert_eq!(status.error.as_deref(), Some("readonly: sync is off"));
        assert!(manager.status("local").is_none());
        assert_eq!(manager.status("bad").expect("invalid").state, "failed");
    }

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
