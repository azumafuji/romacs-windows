//! One folder pass: read both sides, plan, and (unless dry) carry the plan
//! out.  This is the effect edge: IMAP calls, Maildir writes, and the commit
//! to the writer thread.

use super::SyncHost;
use super::flags::Flags;
use super::local::{
    LocalFile, crlf_to_lf, download_base, file_message_id, file_subject, lf_to_crlf, list_folder,
    normalize_message_id,
};
use super::mbsync::parse_mbsync_state;
use super::plan::{
    Adoption, FolderState, Pair, Plan, PlanCounts, RemoteMsg, adopt_fresh, adopt_from_mbsync,
    adopted_mark, check_uidvalidity, match_by_message_id, plan_folder,
};
use super::store::{FlagPull, SyncCommit, load_folder};
use crate::maildir::stage_delivery;
use crate::net::imap::{FlagOp, ImapClient};
use crate::net::{ErrorKind, NetError, SyncMode};
use rusqlite::Connection;
use serde::Serialize;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::PathBuf;

/// Test-only: when set, sync STOREs flags on, and APPENDs, only messages
/// whose Subject starts with this prefix (lane tests on real accounts).
pub const TEST_SUBJECT_PREFIX_ENV: &str = "ROMACS_MAIL_TEST_STORE_ONLY_SUBJECT_PREFIX";

const UIDS_PER_FETCH: usize = 500;

/// One server folder to sync.
#[derive(Debug, Clone)]
pub struct FolderJob {
    pub account: String,
    pub server: String,
    /// Path relative to the mail root (`Work/Inbox`).
    pub local_rel: String,
    pub dir: PathBuf,
    pub mode: SyncMode,
    /// The account's IDLE folder: its downloads are announced as `arrived`.
    pub announce: bool,
}

/// How a folder pass failed.
#[derive(Debug)]
pub enum FolderError {
    /// The connection is unusable; the account pass stops.
    Net(NetError),
    /// This folder is stopped; others go on.
    Folder(String),
}

impl From<NetError> for FolderError {
    fn from(e: NetError) -> Self {
        Self::Net(e)
    }
}

impl std::fmt::Display for FolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Net(e) => write!(f, "{e}"),
            Self::Folder(m) => f.write_str(m),
        }
    }
}

fn folder_err(e: impl std::fmt::Display) -> FolderError {
    FolderError::Folder(e.to_string())
}

/// What a first pass adopted.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct AdoptCounts {
    pub from_state_file: usize,
    pub by_message_id: usize,
    pub local_only: usize,
}

/// One folder's line in a sync report.
#[derive(Debug, Clone, Serialize)]
pub struct FolderReport {
    pub folder: String,
    pub local: String,
    pub mode: SyncMode,
    pub adopted: Option<AdoptCounts>,
    #[serde(flatten)]
    pub plan: PlanCounts,
}

/// Dry run, or the real thing.
pub enum Run<'a> {
    Dry,
    Real(&'a dyn SyncHost),
}

/// Sync (or plan) one folder.
///
/// # Errors
/// `FolderError::Net` when the connection failed, `FolderError::Folder` when
/// this folder must stop (UIDVALIDITY changed, bad state file, local I/O).
pub fn sync_folder<S: Read + Write>(
    client: &mut ImapClient<S>,
    reader: &Connection,
    job: &FolderJob,
    run: &Run<'_>,
) -> Result<FolderReport, FolderError> {
    let dry = matches!(run, Run::Dry);
    let opened = if dry || job.mode == SyncMode::Pull {
        client.examine(&job.server)
    } else {
        client.select(&job.server)
    };
    // A folder the server will not open (a NO) stops only that folder.
    let sel = match opened {
        Err(e) if e.kind == ErrorKind::Imap => return Err(FolderError::Folder(e.to_string())),
        other => other?,
    };
    let uidvalidity = sel
        .uid_validity
        .ok_or_else(|| folder_err("server sent no UIDVALIDITY"))?;
    let local = list_folder(&job.dir);
    let stored = load_folder(reader, &job.account, &job.server).map_err(folder_err)?;
    let (mut state, adoption) = if let Some(st) = stored {
        check_uidvalidity(&st, uidvalidity).map_err(FolderError::Folder)?;
        (st, None)
    } else {
        let a = adopt(job, uidvalidity, &local)?;
        (a.state.clone(), Some(a))
    };

    let lo = fetch_floor(job.mode, &state);
    let remote: Vec<RemoteMsg> = if sel.exists == 0 {
        Vec::new()
    } else {
        client
            .uid_fetch_flags(&format!("{lo}:*"))?
            .into_iter()
            .map(|m| RemoteMsg {
                uid: m.uid,
                flags: Flags::from_imap(&m.flags),
            })
            .collect()
    };
    let mut adopted = adoption.as_ref().map(|a| AdoptCounts {
        from_state_file: a.from_state_file,
        by_message_id: 0,
        local_only: a.local_only,
    });
    if let Some(a) = &adoption {
        let matched = adopt_by_message_id(client, a, &remote)?;
        if let Some(c) = adopted.as_mut() {
            c.by_message_id = matched.len();
        }
        state.pairs.extend(matched);
    }

    let plan = plan_folder(job.mode, &state, &remote, &local);
    let report = FolderReport {
        folder: job.server.clone(),
        local: job.local_rel.clone(),
        mode: job.mode,
        adopted,
        plan: plan.counts(),
    };
    let Run::Real(host) = run else {
        return Ok(report);
    };

    let mut commit = build_commit(job, uidvalidity, &state, adoption.is_some(), &plan);
    let guard = WriteGuard::from_env(job.mode);
    let mut done = carry_out_incoming(client, job, &plan, &guard, &mut commit);
    if done.is_ok() && adoption.is_some() {
        commit.highest = adopted_mark(commit.highest, &state.pairs);
    }
    let highest_after_incoming = commit.highest;
    let outcome = host.commit(commit).map_err(folder_err)?;
    if done.is_ok() && !plan.uploads.is_empty() {
        done = run_uploads(client, job, &plan, &guard, uidvalidity, highest_after_incoming, *host);
    }
    done?;
    if job.announce && outcome.inbox_arrivals > 0 {
        host.arrived(
            &job.account,
            &job.local_rel,
            outcome.inbox_arrivals,
            &outcome.new_threads,
        );
    }
    Ok(report)
}

/// The lowest UID to fetch flags from: every pair in `two-way`, only new
/// mail otherwise.
fn fetch_floor(mode: SyncMode, state: &FolderState) -> u32 {
    let above = state.highest.saturating_add(1);
    if mode != SyncMode::TwoWay {
        return above;
    }
    state
        .pairs
        .iter()
        .filter(|p| p.uid != 0)
        .map(|p| p.uid)
        .min()
        .map_or(above, |m| m.min(above))
}

fn adopt(job: &FolderJob, uidvalidity: u32, local: &[LocalFile]) -> Result<Adoption, FolderError> {
    let path = job.dir.join(".mbsyncstate");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let st = parse_mbsync_state(&text)
                .map_err(|e| FolderError::Folder(format!("{}: {e}", path.display())))?;
            adopt_from_mbsync(&st, uidvalidity, local).map_err(FolderError::Folder)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(adopt_fresh(uidvalidity, local)),
        Err(e) => Err(folder_err(e)),
    }
}

/// Pair leftover local files with new server UIDs by Message-ID.
fn adopt_by_message_id<S: Read + Write>(
    client: &mut ImapClient<S>,
    a: &Adoption,
    remote: &[RemoteMsg],
) -> Result<Vec<Pair>, FolderError> {
    if a.leftovers.is_empty() {
        return Ok(Vec::new());
    }
    let mapped: rustc_hash::FxHashSet<u32> = a.state.pairs.iter().map(|p| p.uid).collect();
    let candidates: Vec<u32> = remote
        .iter()
        .map(|r| r.uid)
        .filter(|u| *u > a.state.highest && !mapped.contains(u))
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut server_ids = Vec::with_capacity(candidates.len());
    for chunk in candidates.chunks(UIDS_PER_FETCH) {
        for h in client.uid_fetch_headers(&uid_set(chunk))? {
            server_ids.push((
                h.uid,
                h.message_id.as_deref().and_then(normalize_message_id),
            ));
        }
    }
    let leftovers: Vec<(LocalFile, Option<String>)> = a
        .leftovers
        .iter()
        .map(|f| (f.clone(), file_message_id(&f.path)))
        .collect();
    Ok(match_by_message_id(&leftovers, &server_ids))
}

/// Compact UID set syntax: `1:3,7,9:10`.
fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        let _ = write!(out, "{start}");
        if start != end {
            let _ = write!(out, ":{end}");
        }
        i += 1;
    }
    out
}

/// The one choke point for server writes: the mode must allow it, and under
/// the test-only prefix only lane test messages pass.
struct WriteGuard {
    mode: SyncMode,
    subject_prefix: Option<String>,
}

impl WriteGuard {
    fn from_env(mode: SyncMode) -> Self {
        Self {
            mode,
            subject_prefix: std::env::var(TEST_SUBJECT_PREFIX_ENV)
                .ok()
                .filter(|p| !p.is_empty()),
        }
    }

    fn allows(&self, path: &std::path::Path) -> bool {
        self.subject_prefix
            .as_deref()
            .is_none_or(|p| file_subject(path).starts_with(p))
    }

    fn may_store(&self, path: &std::path::Path) -> bool {
        self.mode == SyncMode::TwoWay && self.allows(path)
    }

    fn may_append(&self, path: &std::path::Path) -> bool {
        self.mode == SyncMode::PullPush && self.allows(path)
    }
}

fn build_commit(
    job: &FolderJob,
    uidvalidity: u32,
    state: &FolderState,
    adopted: bool,
    plan: &Plan,
) -> SyncCommit {
    let mut rows = if adopted { state.pairs.clone() } else { Vec::new() };
    rows.extend(plan.rows.iter().cloned());
    SyncCommit {
        account: job.account.clone(),
        folder: job.server.clone(),
        local_folder: job.local_rel.clone(),
        uidvalidity,
        highest: state.highest,
        rows,
        drop_rows: plan.drop_rows.clone(),
        ..SyncCommit::default()
    }
}

fn stage_new_messages<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    plan: &Plan,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    for n in &plan.new {
        let (base, flags) = if let Some(f) = &n.present {
            commit.new_files.push(f.path.clone());
            (f.base.clone(), f.flags)
        } else {
            let body = client.uid_fetch_body(n.uid)?;
            let base = download_base(commit.uidvalidity, n.uid);
            let staged = stage_delivery(&job.dir, &base, &n.flags.letters(), &crlf_to_lf(&body))
                .map_err(folder_err)?;
            commit.staged_files.push(staged);
            (base, n.flags)
        };
        commit.rows.push(Pair {
            uid: n.uid,
            base,
            flags,
        });
        commit.highest = commit.highest.max(n.uid);
    }
    Ok(())
}

/// Carry out incoming downloads and flag updates, recording progress in `commit`
/// so a failure part way still commits what was done.
fn carry_out_incoming<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    plan: &Plan,
    guard: &WriteGuard,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    stage_new_messages(client, job, plan, commit)?;
    for fs in &plan.flags {
        if fs.pushes() {
            if !guard.may_store(&fs.path) {
                continue;
            }
            let uid = fs.uid.to_string();
            if !fs.push_add.is_empty() {
                client.uid_store_flags(&uid, FlagOp::Add, &fs.push_add.imap_names())?;
            }
            if !fs.push_remove.is_empty() {
                client.uid_store_flags(&uid, FlagOp::Remove, &fs.push_remove.imap_names())?;
            }
        }
        if let Some(local) = fs.local {
            commit.flag_pulls.push(FlagPull {
                base: fs.base.clone(),
                path: fs.path.clone(),
                flags: local,
            });
        }
        commit.rows.push(Pair {
            uid: fs.uid,
            base: fs.base.clone(),
            flags: fs.merged,
        });
    }
    Ok(())
}

/// Carry out `APPEND` uploads after incoming publication succeeded, and persist
/// any completed upload pairings (even if a later upload fails).
fn run_uploads<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    plan: &Plan,
    guard: &WriteGuard,
    uidvalidity: u32,
    highest: u32,
    host: &dyn SyncHost,
) -> Result<(), FolderError> {
    let mut commit = SyncCommit {
        account: job.account.clone(),
        folder: job.server.clone(),
        local_folder: job.local_rel.clone(),
        uidvalidity,
        highest,
        ..SyncCommit::default()
    };
    let done = carry_out_uploads(client, job, plan, guard, &mut commit);
    if !commit.rows.is_empty() {
        host.commit(commit).map_err(folder_err)?;
    }
    done
}

/// Carry out `APPEND` uploads into `commit.rows`.
fn carry_out_uploads<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    plan: &Plan,
    guard: &WriteGuard,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    for f in &plan.uploads {
        if !guard.may_append(&f.path) {
            continue;
        }
        let uid = upload(client, job, commit.uidvalidity, f)?;
        commit.rows.push(Pair {
            uid,
            base: f.base.clone(),
            flags: f.flags,
        });
    }
    Ok(())
}

/// Upload one local file unless the server already has its Message-ID.
/// Returns its server UID, or 0 when the server would not say (the row then
/// keeps it from being uploaded twice).  The high-water mark stays put.
fn upload<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    uidvalidity: u32,
    f: &LocalFile,
) -> Result<u32, FolderError> {
    let mid = file_message_id(&f.path);
    if let Some(uid) = find_by_message_id(client, mid.as_deref())? {
        return Ok(uid);
    }
    let bytes = lf_to_crlf(&std::fs::read(&f.path).map_err(folder_err)?);
    let flags = f.flags.intersect(Flags::PULLED).imap_names();
    let appended = client.append(&job.server, &flags, None, &bytes)?;
    if let Some(au) = appended.filter(|au| au.uid_validity == uidvalidity) {
        return Ok(au.uid);
    }
    Ok(find_by_message_id(client, mid.as_deref())?.unwrap_or(0))
}

fn find_by_message_id<S: Read + Write>(
    client: &mut ImapClient<S>,
    mid: Option<&str>,
) -> Result<Option<u32>, FolderError> {
    let Some(mid) = mid.filter(|m| !m.contains(['"', '\\'])) else {
        return Ok(None);
    };
    let hits = client.uid_search(&format!("HEADER Message-ID \"{mid}\""))?;
    if hits.is_empty() {
        return Ok(None);
    }
    Ok(client
        .uid_fetch_headers(&uid_set(&hits))?
        .into_iter()
        .find(|h| {
            h.message_id
                .as_deref()
                .and_then(normalize_message_id)
                .as_deref()
                == Some(mid)
        })
        .map(|h| h.uid))
}

#[cfg(test)]
mod tests {
    use super::uid_set;

    #[test]
    fn uid_sets_compress_runs() {
        assert_eq!(uid_set(&[9, 1, 2, 3, 7, 10, 2]), "1:3,7,9:10");
        assert_eq!(uid_set(&[4]), "4");
    }
}
