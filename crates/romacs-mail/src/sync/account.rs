//! One account: its folder list, a full pass, the sync thread that runs
//! passes on wake-ups and polls, and the IDLE thread that wakes it.

use super::folder::{FolderError, FolderJob, FolderReport, Run, sync_folder};
use super::layout::{local_name, selectable};
use super::{Statuses, StopSignal, SyncHost, Wake, account_status};
use crate::db::schema::open_reader;
use crate::model::AccountStatus;
use crate::net::imap::ImapClient;
use crate::net::imap_parse::IdleEvent;
use crate::net::{AccountConfig, ImapConfig, NetError, NetTimeouts};
use crate::now_unix;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use rusqlite::Connection;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Folders other than the IDLE one are polled this often.
const POLL: Duration = Duration::from_mins(5);
/// One IDLE command lasts at most this long (servers drop IDLE near 30 min).
const IDLE_SLICE: Duration = Duration::from_mins(10);
const BACKOFF_FIRST: Duration = Duration::from_secs(30);
const BACKOFF_MAX: Duration = Duration::from_mins(15);

/// What an account thread needs.
#[derive(Debug, Clone)]
pub struct AccountCtx {
    pub name: String,
    pub imap: ImapConfig,
    /// The account's Maildir relative to the mail root.
    pub maildir: String,
    pub root: PathBuf,
    pub index_path: PathBuf,
}

impl AccountCtx {
    /// Build from a `configure` account; `None` when it does not sync.
    #[must_use]
    pub fn new(account: &AccountConfig, root: PathBuf, index_path: PathBuf) -> Option<Self> {
        Some(Self {
            name: account.name.clone(),
            imap: account.imap.clone()?,
            maildir: account.maildir.trim_matches('/').to_owned(),
            root,
            index_path,
        })
    }

    fn idle_folder(&self) -> Option<&str> {
        self.imap.idle.as_deref().filter(|f| !f.is_empty())
    }

    fn start_idle(&self, tx: &Sender<Wake>, stop: &Arc<StopSignal>) -> Option<JoinHandle<()>> {
        let folder = self.idle_folder()?.to_owned();
        let imap = self.imap.clone();
        let tx = tx.clone();
        let stop = Arc::clone(stop);
        Some(std::thread::spawn(move || {
            run_idle(&imap, &folder, &tx, &stop);
        }))
    }
}

/// The account's folders in pass order, starting with INBOX.
///
/// # Errors
/// `LIST` failures.
pub fn list_jobs<S: std::io::Read + std::io::Write>(
    client: &mut ImapClient<S>,
    ctx: &AccountCtx,
) -> Result<Vec<FolderJob>, NetError> {
    let mut jobs: Vec<FolderJob> = client
        .list("", "*")?
        .into_iter()
        .filter(selectable)
        .filter_map(|info| {
            let mode = ctx.imap.folder_mode(&info.name)?;
            let name = local_name(&info)?;
            let local_rel = if ctx.maildir.is_empty() {
                name
            } else {
                format!("{}/{name}", ctx.maildir)
            };
            Some(FolderJob {
                account: ctx.name.clone(),
                announce: ctx.idle_folder() == Some(info.name.as_str()),
                server: info.name,
                dir: ctx.root.join(&local_rel),
                local_rel,
                mode,
            })
        })
        .collect();
    jobs.sort_by(|a, b| pass_order(a).cmp(&pass_order(b)));
    Ok(jobs)
}

/// INBOX first in every pass, then the IDLE folder, then by name: new mail
/// is first seen in INBOX (and tagged `inbox`), not in Gmail's All Mail.
fn pass_order(job: &FolderJob) -> (bool, bool, &str) {
    (
        !job.server.eq_ignore_ascii_case("INBOX"),
        !job.announce,
        &job.server,
    )
}

/// One account's dry-run report.
#[derive(Debug, Serialize)]
pub struct AccountReport {
    pub name: String,
    pub error: Option<String>,
    pub folders: Vec<FolderResult>,
}

/// One folder's dry-run report, or why it failed.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum FolderResult {
    Ok(FolderReport),
    Failed { folder: String, error: String },
}

/// Plan every folder of the account without writing anything anywhere.
#[must_use]
pub fn dry_run(ctx: &AccountCtx) -> AccountReport {
    let mut report = AccountReport {
        name: ctx.name.clone(),
        error: None,
        folders: Vec::new(),
    };
    let result = (|| -> Result<(), String> {
        let reader = open_reader(&ctx.index_path).map_err(|e| e.to_string())?;
        let mut client =
            ImapClient::connect(&ctx.imap, NetTimeouts::default()).map_err(|e| e.to_string())?;
        for job in list_jobs(&mut client, ctx).map_err(|e| e.to_string())? {
            report
                .folders
                .push(run_job(&mut client, &reader, job, &Run::Dry)?);
        }
        let _ = client.logout();
        Ok(())
    })();
    report.error = result.err();
    report
}

/// A folder failure is a result. A broken connection ends either kind of pass.
fn run_job(
    client: &mut ImapClient,
    reader: &Connection,
    job: FolderJob,
    run: &Run<'_>,
) -> Result<FolderResult, String> {
    match sync_folder(client, reader, &job, run) {
        Ok(report) => Ok(FolderResult::Ok(report)),
        Err(FolderError::Folder(error)) => Ok(FolderResult::Failed {
            folder: job.server,
            error,
        }),
        Err(FolderError::Net(error)) => Err(format!("{}: {error}", job.server)),
    }
}

/// Run the account until told to stop: a pass at start, then one per wake-up
/// or poll, with backoff after failures.
pub fn run_account(
    ctx: &AccountCtx,
    rx: &Receiver<Wake>,
    tx: &Sender<Wake>,
    stop: &Arc<StopSignal>,
    host: &dyn SyncHost,
    statuses: &Statuses,
) {
    let idle = account_loop(ctx, rx, tx, stop, host, statuses);
    stop.set();
    if let Some(idle) = idle {
        let _ = idle.join();
    }
}

fn account_loop(
    ctx: &AccountCtx,
    rx: &Receiver<Wake>,
    tx: &Sender<Wake>,
    stop: &Arc<StopSignal>,
    host: &dyn SyncHost,
    statuses: &Statuses,
) -> Option<JoinHandle<()>> {
    let mut idle = None;
    let mut client = None;
    let mut reader = None;
    let mut failures = 0u32;
    let mut wake = Wake::All;
    let mut last = None;
    // A stopped thread's last word would overwrite what replaced it.
    let set_status = |s: AccountStatus| {
        if let Ok(mut map) = statuses.lock()
            && !stop.is_set()
        {
            map.insert(s.name.clone(), s);
        }
        host.status_changed();
    };
    while wake != Wake::Stop && !stop.is_set() {
        set_status(account_status(&ctx.name, "syncing", None, last));
        let error = match pass(&mut client, &mut reader, ctx, &wake, host, stop) {
            Ok(errors) => {
                failures = 0;
                last = Some(now_unix());
                (!errors.is_empty()).then(|| errors.join("; "))
            }
            Err(e) => {
                client = None;
                failures += 1;
                Some(e)
            }
        };
        let state = if error.is_some() { "failed" } else { "idle" };
        set_status(account_status(&ctx.name, state, error, last));
        if idle.is_none() && client.as_ref().is_some_and(|c| c.has_capability("IDLE")) {
            idle = ctx.start_idle(tx, stop);
        }
        wake = next_wake(rx, failures);
    }
    idle
}

fn next_wake(rx: &Receiver<Wake>, failures: u32) -> Wake {
    let wait = if failures == 0 {
        POLL
    } else {
        backoff(failures)
    };
    match rx.recv_timeout(wait) {
        Ok(Wake::Stop) | Err(RecvTimeoutError::Disconnected) => Wake::Stop,
        Ok(wake) => rx.try_iter().fold(wake, Wake::merge),
        Err(RecvTimeoutError::Timeout) => Wake::All,
    }
}

/// One pass over the woken folders; folder errors are collected, a
/// connection error ends the pass.
fn pass(
    client: &mut Option<ImapClient>,
    reader: &mut Option<Connection>,
    ctx: &AccountCtx,
    wake: &Wake,
    host: &dyn SyncHost,
    stop: &StopSignal,
) -> Result<Vec<String>, String> {
    if client.as_mut().is_some_and(|c| c.noop().is_err()) {
        *client = None;
    }
    let c = match client {
        Some(c) => c,
        None => client.insert(
            ImapClient::connect(&ctx.imap, NetTimeouts::default()).map_err(|e| e.to_string())?,
        ),
    };
    let r = match reader {
        Some(r) => &*r,
        None => reader.insert(open_reader(&ctx.index_path).map_err(|e| e.to_string())?),
    };
    let mut errors = Vec::new();
    for job in list_jobs(c, ctx).map_err(|e| e.to_string())? {
        if stop.is_set() {
            break;
        }
        if let Wake::Folder(only) = wake
            && *only != job.server
        {
            continue;
        }
        if let FolderResult::Failed { folder, error } = run_job(c, r, job, &Run::Real(host))? {
            errors.push(format!("{folder}: {error}"));
        }
    }
    Ok(errors)
}

/// Hold IDLE on `folder` (read-only) on its own connection and wake the
/// account thread on any mailbox event.  Ends when stopped (which cuts its
/// socket) or the account thread is gone.  Failures count until an IDLE
/// round completes, so a server that refuses IDLE is retried ever later.
fn run_idle(imap: &ImapConfig, folder: &str, tx: &Sender<Wake>, stop: &StopSignal) {
    let mut failures = 0u32;
    while !stop.is_set() {
        if let Ok(mut client) = ImapClient::connect(imap, NetTimeouts::default())
            && stop.hold_idle(client.socket().ok())
            && client.examine(folder).is_ok()
        {
            loop {
                if stop.is_set() {
                    return;
                }
                match client.idle(IDLE_SLICE) {
                    Ok(IdleEvent::Timeout) => failures = 0,
                    Ok(IdleEvent::Event(crate::net::imap_parse::UntaggedEvent::Bye(_)))
                    | Err(_) => break,
                    Ok(IdleEvent::Event(_)) => {
                        failures = 0;
                        if tx.send(Wake::Folder(folder.to_owned())).is_err() {
                            return;
                        }
                    }
                }
            }
        }
        stop.hold_idle(None);
        failures += 1;
        sleep_unless_stopped(backoff(failures), stop);
    }
}

fn sleep_unless_stopped(d: Duration, stop: &StopSignal) {
    let end = Instant::now() + d;
    while Instant::now() < end && !stop.is_set() {
        std::thread::sleep(
            Duration::from_secs(1).min(end.saturating_duration_since(Instant::now())),
        );
    }
}

fn backoff(failures: u32) -> Duration {
    BACKOFF_FIRST
        .saturating_mul(1 << failures.saturating_sub(1).min(8))
        .min(BACKOFF_MAX)
}

#[cfg(test)]
mod tests {
    use super::{FolderJob, Wake, backoff, next_wake, pass_order};
    use std::time::Duration;

    #[test]
    fn inbox_syncs_first() {
        let job = |server: &str, announce: bool| FolderJob {
            account: "A".into(),
            server: server.into(),
            local_rel: String::new(),
            dir: std::path::PathBuf::new(),
            mode: crate::net::SyncMode::TwoWay,
            announce,
        };
        let mut jobs = [
            job("[Gmail]/All Mail", false),
            job("Archive", true),
            job("INBOX", false),
            job("[Gmail]/Spam", false),
        ];
        jobs.sort_by(|a, b| pass_order(a).cmp(&pass_order(b)));
        let order: Vec<&str> = jobs.iter().map(|j| j.server.as_str()).collect();
        assert_eq!(
            order,
            vec!["INBOX", "Archive", "[Gmail]/All Mail", "[Gmail]/Spam"]
        );
    }

    #[test]
    fn queued_stop_and_disconnect_both_end_backoff() {
        let (tx, rx) = crossbeam_channel::unbounded();
        tx.send(Wake::Folder("Sent".into())).expect("folder");
        tx.send(Wake::Stop).expect("stop");
        assert_eq!(next_wake(&rx, 4), Wake::Stop);
        drop(tx);
        assert_eq!(next_wake(&rx, 4), Wake::Stop);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(1), Duration::from_secs(30));
        assert_eq!(backoff(2), Duration::from_mins(1));
        assert_eq!(backoff(40), Duration::from_mins(15));
    }
}
