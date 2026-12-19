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
    Adoption, FlagSync, FolderState, NewMsg, Pair, Plan, PlanCounts, RemoteMsg, adopt_fresh,
    adopt_from_mbsync, adopted_mark, check_uidvalidity, match_by_message_id, plan_folder,
};
use super::store::{FlagPull, SyncCommit, load_folder};
use crate::maildir::stage_delivery;
use crate::net::imap::{FlagOp, ImapClient};
use crate::net::imap_parse::SelectedMailbox;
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
const MAX_STORE_UID_SET_BYTES: usize = 7_500;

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
    let selected = job.open(client, run)?;
    let uidvalidity = selected
        .uid_validity
        .ok_or_else(|| folder_err("server sent no UIDVALIDITY"))?;
    let local = list_folder(&job.dir);
    let stored = load_folder(reader, &job.account, &job.server).map_err(folder_err)?;
    let (state, remote, adopted) = if let Some(state) = stored {
        check_uidvalidity(&state, uidvalidity).map_err(FolderError::Folder)?;
        let remote = fetch_flags(client, selected.exists, state.fetch_floor(job.mode))?;
        (state, remote, None)
    } else {
        let a = adopt(job, uidvalidity, &local)?;
        let remote = fetch_flags(client, selected.exists, a.state.fetch_floor(job.mode))?;
        let (state, counts) = complete_adoption(client, a, &remote)?;
        (state, remote, Some(counts))
    };

    let plan = plan_folder(job.mode, &state, &remote, &local);
    let report = FolderReport {
        folder: job.server.clone(),
        local: job.local_rel.clone(),
        mode: job.mode,
        adopted,
        plan: plan.counts(),
    };
    if let Run::Real(host) = run {
        let mut incoming = job.commit(uidvalidity, state.highest);
        if adopted.is_some() {
            incoming.rows = state.pairs;
        }
        job.execute(client, *host, incoming, plan)?;
    }
    Ok(report)
}

impl FolderJob {
    fn open<S: Read + Write>(
        &self,
        client: &mut ImapClient<S>,
        run: &Run<'_>,
    ) -> Result<SelectedMailbox, FolderError> {
        let opened = if matches!(run, Run::Dry) || self.mode == SyncMode::Pull {
            client.examine(&self.server)
        } else {
            client.select(&self.server)
        };
        // A server refusal stops only this folder.
        match opened {
            Err(e) if e.kind == ErrorKind::Imap => Err(folder_err(e)),
            other => other.map_err(FolderError::Net),
        }
    }

    fn commit(&self, uidvalidity: u32, highest: u32) -> SyncCommit {
        SyncCommit {
            account: self.account.clone(),
            folder: self.server.clone(),
            local_folder: self.local_rel.clone(),
            uidvalidity,
            highest,
            ..SyncCommit::default()
        }
    }

    fn execute<S: Read + Write>(
        &self,
        client: &mut ImapClient<S>,
        host: &dyn SyncHost,
        mut incoming: SyncCommit,
        plan: Plan,
    ) -> Result<(), FolderError> {
        // Only first-pass adoptions are in the commit before the plan runs.
        let mark = adopted_mark(incoming.highest, &incoming.rows);
        incoming.rows.extend(plan.rows);
        incoming.drop_rows = plan.drop_rows;
        let guard = WriteGuard::from_env(self.mode);
        let done = stage_new_messages(client, self, plan.new, &mut incoming)
            .and_then(|()| push_flag_batches(client, &plan.flags, &guard, &mut incoming));
        if done.is_ok() {
            incoming.highest = incoming.highest.max(mark);
        }
        // Publish even a partial pass, but only upload after incoming publication succeeds.
        let (uidvalidity, highest) = (incoming.uidvalidity, incoming.highest);
        let outcome = host.commit(incoming).map_err(folder_err)?;
        done?;
        if !plan.uploads.is_empty() {
            let mut outgoing = self.commit(uidvalidity, highest);
            let uploaded = carry_out_uploads(client, self, plan.uploads, &guard, &mut outgoing);
            if !outgoing.rows.is_empty() {
                host.commit(outgoing).map_err(folder_err)?;
            }
            uploaded?;
        }
        if self.announce && outcome.inbox_arrivals > 0 {
            host.arrived(
                &self.account,
                &self.local_rel,
                outcome.inbox_arrivals,
                &outcome.new_threads,
            );
        }
        Ok(())
    }
}

fn fetch_flags<S: Read + Write>(
    client: &mut ImapClient<S>,
    exists: u32,
    floor: u32,
) -> Result<Vec<RemoteMsg>, NetError> {
    if exists == 0 {
        return Ok(Vec::new());
    }
    Ok(client
        .uid_fetch_flags(&format!("{floor}:*"))?
        .into_iter()
        .map(|m| RemoteMsg {
            uid: m.uid,
            flags: Flags::from_imap(&m.flags),
        })
        .collect())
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
fn complete_adoption<S: Read + Write>(
    client: &mut ImapClient<S>,
    mut adoption: Adoption,
    remote: &[RemoteMsg],
) -> Result<(FolderState, AdoptCounts), FolderError> {
    let mut counts = AdoptCounts {
        from_state_file: adoption.from_state_file,
        by_message_id: 0,
        local_only: adoption.local_only,
    };
    if adoption.leftovers.is_empty() {
        return Ok((adoption.state, counts));
    }
    let candidates: Vec<_> = adoption
        .state
        .unpaired(remote)
        .map(|r| r.uid)
        .filter(|&uid| uid > adoption.state.highest)
        .collect();
    if candidates.is_empty() {
        return Ok((adoption.state, counts));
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
    let leftovers: Vec<_> = adoption
        .leftovers
        .into_iter()
        .map(|f| {
            let id = file_message_id(&f.path);
            (f, id)
        })
        .collect();
    let matched = match_by_message_id(&leftovers, &server_ids);
    counts.by_message_id = matched.len();
    adoption.state.pairs.extend(matched);
    Ok((adoption.state, counts))
}

/// Compact UID set syntax: `1:3,7,9:10`.
fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    let mut out = String::new();
    for run in sorted.chunk_by(|a, b| *b <= a.saturating_add(1)) {
        append_uid_token(&mut out, run[0], run[run.len() - 1]);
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

fn stage_new_messages<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    new: Vec<NewMsg>,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    for n in new {
        let (base, flags) = if let Some(f) = n.present {
            commit.new_files.push(f.path);
            (f.base, f.flags)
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

struct StoreBatch {
    op: FlagOp,
    flags: Flags,
    entries: Vec<(u32, usize)>,
}

fn record_flag_sync(fs: &FlagSync, commit: &mut SyncCommit) {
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

fn append_uid_token(buf: &mut String, start: u32, end: u32) {
    if !buf.is_empty() {
        buf.push(',');
    }
    if start == end {
        let _ = write!(buf, "{start}");
    } else {
        let _ = write!(buf, "{start}:{end}");
    }
}

fn uid_token_len(start: u32, end: u32) -> usize {
    let digits = |n: u32| n.max(1).ilog10() as usize + 1;
    if start == end {
        digits(start)
    } else {
        digits(start) + 1 + digits(end)
    }
}

fn chunk_uid_runs(entries: &[(u32, usize)], max_bytes: usize) -> Vec<(String, Vec<usize>)> {
    let mut chunks = Vec::new();
    let mut seq = String::new();
    let mut idxs = Vec::new();
    for run in entries.chunk_by(|a, b| b.0 <= a.0.saturating_add(1)) {
        let start = run[0].0;
        let end = run[run.len() - 1].0;
        let need = uid_token_len(start, end) + usize::from(!seq.is_empty());
        if !seq.is_empty() && seq.len() + need > max_bytes {
            chunks.push((std::mem::take(&mut seq), std::mem::take(&mut idxs)));
        }
        append_uid_token(&mut seq, start, end);
        idxs.extend(run.iter().map(|&(_, idx)| idx));
    }
    if !seq.is_empty() {
        chunks.push((seq, idxs));
    }
    chunks
}

fn collect_flag_batches(
    flags: &[FlagSync],
    guard: &WriteGuard,
    commit: &mut SyncCommit,
) -> (Vec<u8>, Vec<StoreBatch>) {
    let mut remaining = vec![0u8; flags.len()];
    let mut batches: Vec<StoreBatch> = Vec::new();
    for (idx, fs) in flags.iter().enumerate() {
        if !fs.pushes() {
            record_flag_sync(fs, commit);
            continue;
        }
        if !guard.may_store(&fs.path) {
            continue;
        }
        for (op, set) in [(FlagOp::Add, fs.push_add), (FlagOp::Remove, fs.push_remove)] {
            if set.is_empty() {
                continue;
            }
            remaining[idx] += 1;
            let entry = (fs.uid, idx);
            if let Some(batch) = batches.iter_mut().find(|b| b.op == op && b.flags == set) {
                batch.entries.push(entry);
            } else {
                batches.push(StoreBatch {
                    op,
                    flags: set,
                    entries: vec![entry],
                });
            }
        }
    }
    for batch in &mut batches {
        batch.entries.sort_unstable();
    }
    (remaining, batches)
}

fn push_flag_batches<S: Read + Write>(
    client: &mut ImapClient<S>,
    flags: &[FlagSync],
    guard: &WriteGuard,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    let (mut remaining, batches) = collect_flag_batches(flags, guard, commit);
    for batch in batches {
        let names = batch.flags.imap_names();
        for (seq_set, idxs) in chunk_uid_runs(&batch.entries, MAX_STORE_UID_SET_BYTES) {
            client.uid_store_flags(&seq_set, batch.op, &names)?;
            for idx in idxs {
                remaining[idx] -= 1;
                if remaining[idx] == 0 {
                    record_flag_sync(&flags[idx], commit);
                }
            }
        }
    }
    Ok(())
}

/// Carry out `APPEND` uploads into `commit.rows`.
fn carry_out_uploads<S: Read + Write>(
    client: &mut ImapClient<S>,
    job: &FolderJob,
    uploads: Vec<LocalFile>,
    guard: &WriteGuard,
    commit: &mut SyncCommit,
) -> Result<(), FolderError> {
    for f in uploads {
        if !guard.may_append(&f.path) {
            continue;
        }
        let uid = upload(client, job, commit.uidvalidity, &f)?;
        commit.rows.push(Pair {
            uid,
            base: f.base,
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
    use super::*;
    use crate::model::MailError;
    use crate::sync::store::{CommitOutcome, SYNC_SCHEMA};
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[derive(Debug, PartialEq, Eq)]
    enum Effect {
        Commit { highest: u32, rows: Vec<u32> },
        Arrived(usize),
    }

    #[derive(Default)]
    struct Recorder(std::sync::Mutex<Vec<Effect>>);

    impl SyncHost for Recorder {
        fn commit(&self, commit: SyncCommit) -> Result<CommitOutcome, MailError> {
            self.0.lock().expect("log").push(Effect::Commit {
                highest: commit.highest,
                rows: commit.rows.iter().map(|p| p.uid).collect(),
            });
            Ok(CommitOutcome {
                inbox_arrivals: commit.staged_files.len(),
                ..Default::default()
            })
        }

        fn arrived(&self, _: &str, _: &str, count: usize, _: &[i64]) {
            self.0.lock().expect("log").push(Effect::Arrived(count));
        }

        fn status_changed(&self) {}
    }

    fn first_pass(job: &FolderJob, run: &Run<'_>, last: &str) -> Result<FolderReport, FolderError> {
        let db = Connection::open_in_memory().expect("db");
        db.execute_batch(SYNC_SCHEMA).expect("schema");
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().expect("pair");
        let replies = format!(
            "* OK Ready\r\n* 3 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\nA0001 OK opened\r\n\
             * 1 FETCH (UID 4 FLAGS ())\r\n* 2 FETCH (UID 5 FLAGS ())\r\n\
             * 3 FETCH (UID 10 FLAGS ())\r\nA0002 OK flags\r\n\
             * 1 FETCH (UID 4 BODY[] {{3}}\r\none)\r\nA0003 OK body\r\n{last}"
        );
        peer.write_all(replies.as_bytes()).expect("replies");
        peer.shutdown(std::net::Shutdown::Write).expect("end");
        let (mut client, _) =
            ImapClient::from_connected_stream(stream, Duration::from_secs(5)).expect("client");
        sync_folder(&mut client, &db, job, run)
    }

    #[test]
    fn only_a_complete_first_pass_advances_past_adopted_mail_and_announces() {
        let tmp = tempfile::tempdir().expect("tmp");
        let job = FolderJob {
            account: "A".into(),
            server: "INBOX".into(),
            local_rel: "Inbox".into(),
            dir: tmp.path().to_owned(),
            mode: SyncMode::Pull,
            announce: true,
        };
        std::fs::write(
            job.dir.join(".mbsyncstate"),
            "FarUidValidity 7\nMaxPulledUid 3\n\n10 1 S\n",
        )
        .expect("state");
        crate::maildir::deliver(&job.dir, "old,U=1", "S", b"old").expect("old");
        let report = first_pass(&job, &Run::Dry, "").expect("dry");
        assert_eq!(report.adopted.expect("adopting").from_state_file, 1);
        assert_eq!(report.plan.downloads, 2);

        let host = Recorder::default();
        let failed = first_pass(&job, &Run::Real(&host), "A0004 NO failed\r\n");
        assert!(matches!(failed, Err(FolderError::Net(_))));
        let body = "* 2 FETCH (UID 5 BODY[] {3}\r\ntwo)\r\nA0004 OK body\r\n";
        first_pass(&job, &Run::Real(&host), body).expect("complete");
        assert_eq!(
            host.0.into_inner().expect("log"),
            [
                Effect::Commit {
                    highest: 4,
                    rows: vec![10, 4]
                },
                Effect::Commit {
                    highest: 10,
                    rows: vec![10, 4, 5]
                },
                Effect::Arrived(2),
            ]
        );
    }

    fn mk_flag(uid: u32, add: &str, rem: &str, local: Option<&str>, path: PathBuf) -> FlagSync {
        FlagSync {
            uid,
            base: format!("b{uid}"),
            path,
            push_add: Flags::from_letters(add),
            push_remove: Flags::from_letters(rem),
            local: local.map(Flags::from_letters),
            merged: Flags::from_letters("S"),
        }
    }

    fn spawn_mock_store(fail_on_cmd: Option<usize>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream.write_all(b"* OK Ready\r\n").expect("greet");
            stream.flush().expect("flush");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut cmds = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
                let tag = trimmed.split_whitespace().next().unwrap_or("A").to_owned();
                let idx = cmds.len();
                cmds.push(trimmed);
                let resp = if fail_on_cmd == Some(idx) {
                    format!("{tag} NO store failed\r\n")
                } else {
                    format!("{tag} OK done\r\n")
                };
                if stream.write_all(resp.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
            }
            cmds
        });
        (port, handle)
    }

    #[test]
    fn uid_sets_compress_runs_and_chunks() {
        assert_eq!(uid_set(&[9, 1, 2, 3, 7, 10, 2]), "1:3,7,9:10");
        assert_eq!(uid_set(&[4]), "4");
        assert_eq!(uid_set(&[u32::MAX, u32::MAX, 0]), "0,4294967295");
        assert_eq!(
            chunk_uid_runs(&[(9, 0), (9, 1), (10, 2), (13, 3)], 5),
            [("9:10".into(), vec![0, 1, 2]), ("13".into(), vec![3])]
        );
        let entries = vec![(1, 0), (2, 1), (3, 2), (5, 3), (7, 4), (8, 5), (10, 6)];
        let chunks = chunk_uid_runs(&entries, 8);
        assert_eq!(
            chunks,
            vec![
                ("1:3,5".to_owned(), vec![0, 1, 2, 3]),
                ("7:8,10".to_owned(), vec![4, 5, 6]),
            ]
        );
    }

    #[test]
    fn push_flag_batches_groups_guards_chunks_and_preserves_partial_progress() {
        let tmp = tempfile::TempDir::new().expect("tmp");
        let ok_file = tmp.path().join("ok");
        let skip_file = tmp.path().join("skip");
        std::fs::write(&ok_file, "Subject: ALLOW: hi\r\n\r\nbody").expect("write ok");
        std::fs::write(&skip_file, "Subject: OTHER: no\r\n\r\nbody").expect("write skip");
        let guard = WriteGuard {
            mode: SyncMode::TwoWay,
            subject_prefix: Some("ALLOW:".into()),
        };
        let flags = vec![
            // Pull-only (no push, unaffected by guard)
            mk_flag(10, "", "", Some("S"), skip_file.clone()),
            // Guard-rejected push
            mk_flag(11, "S", "", None, skip_file),
            // Contiguous Add \Seen (UIDs 1,2,3) + gap (UID 5) + UID 6 with BOTH Add \Seen & Remove \Flagged
            mk_flag(3, "S", "", None, ok_file.clone()),
            mk_flag(1, "S", "", None, ok_file.clone()),
            mk_flag(2, "S", "", None, ok_file.clone()),
            mk_flag(5, "S", "", None, ok_file.clone()),
            mk_flag(6, "S", "F", Some("S"), ok_file),
        ];

        // Full success: 2 batched UID STORE commands total (1 Add, 1 Remove)
        let (port, srv) = spawn_mock_store(None);
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let (mut client, _) = ImapClient::from_connected_stream(stream, Duration::from_secs(5)).expect("hi");
        let mut commit = SyncCommit::default();
        push_flag_batches(&mut client, &flags, &guard, &mut commit).expect("ok");
        drop(client);
        let cmds = srv.join().expect("srv");
        assert_eq!(cmds.len(), 2);
        assert!(cmds[0].ends_with("UID STORE 1:3,5:6 +FLAGS.SILENT (\\Seen)"));
        assert!(cmds[1].ends_with("UID STORE 6 -FLAGS.SILENT (\\Flagged)"));
        let mut committed_uids: Vec<u32> = commit.rows.iter().map(|r| r.uid).collect();
        committed_uids.sort_unstable();
        assert_eq!(committed_uids, vec![1, 2, 3, 5, 6, 10]);
        assert_eq!(commit.flag_pulls.len(), 2);

        // Mid-batch failure on command #1 (Remove \Flagged):
        // Add \Seen succeeded for 1,2,3,5,6 -> 1,2,3,5 are complete and committed;
        // UID 6 still needed Remove \Flagged, so UID 6 must NOT be committed!
        let (port2, srv2) = spawn_mock_store(Some(1));
        let stream2 = TcpStream::connect(("127.0.0.1", port2)).expect("connect2");
        let (mut client2, _) = ImapClient::from_connected_stream(stream2, Duration::from_secs(5)).expect("hi2");
        let mut partial = SyncCommit::default();
        assert!(push_flag_batches(&mut client2, &flags, &guard, &mut partial).is_err());
        drop(client2);
        let cmds2 = srv2.join().expect("srv2");
        assert_eq!(cmds2.len(), 2);
        let mut partial_uids: Vec<u32> = partial.rows.iter().map(|r| r.uid).collect();
        partial_uids.sort_unstable();
        assert_eq!(partial_uids, vec![1, 2, 3, 5, 10]);
        assert_eq!(partial.flag_pulls.len(), 1);
    }
}
