//! Sync state in the index database, and the writer-thread side of a folder
//! pass: index its downloads, apply its flag renames, remember its pairs.

use super::flags::Flags;
use super::plan::{FolderState, Pair};
use crate::db::files::{only_in_archive_export_folders, only_in_spam_folders};
use crate::db::index::{index_files, indexed_message_of};
use crate::db::tag::apply_tags_to;
use crate::maildir::{StagedDelivery, apply_flag_rename, plan_flag_rename};
use crate::model::{MailConfig, MailError};
use rusqlite::{Connection, OptionalExtension, params};
use rustc_hash::FxHashSet;
use std::path::{Path, PathBuf};

/// Sync tables: one row per folder, one per paired (or local-only) file.
pub const SYNC_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sync_folders (
    account     TEXT NOT NULL,
    folder      TEXT NOT NULL,
    uidvalidity INTEGER NOT NULL,
    highest     INTEGER NOT NULL,
    PRIMARY KEY (account, folder)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS sync_files (
    account TEXT NOT NULL,
    folder  TEXT NOT NULL,
    base    TEXT NOT NULL,
    uid     INTEGER NOT NULL,
    flags   TEXT NOT NULL,
    PRIMARY KEY (account, folder, base)
) WITHOUT ROWID;
";

/// Load a folder's state; `None` before its first (adopting) pass.
///
/// # Errors
/// `MailError::Db` on failure.
pub fn load_folder(
    conn: &Connection,
    account: &str,
    folder: &str,
) -> Result<Option<FolderState>, MailError> {
    let head: Option<(u32, u32)> = conn
        .query_row(
            "SELECT uidvalidity, highest FROM sync_folders WHERE account = ?1 AND folder = ?2",
            params![account, folder],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((uidvalidity, highest)) = head else {
        return Ok(None);
    };
    let mut stmt =
        conn.prepare("SELECT uid, base, flags FROM sync_files WHERE account = ?1 AND folder = ?2")?;
    let pairs = stmt
        .query_map(params![account, folder], |r| {
            Ok(Pair {
                uid: r.get(0)?,
                base: r.get(1)?,
                flags: Flags::from_letters(&r.get::<_, String>(2)?),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(FolderState {
        uidvalidity,
        highest,
        pairs,
    }))
}

/// What one folder pass hands the writer thread.
#[derive(Debug, Default)]
pub struct SyncCommit {
    pub account: String,
    /// Server folder name.
    pub folder: String,
    /// Folder path relative to the mail root, as the index names folders.
    pub local_folder: String,
    pub uidvalidity: u32,
    pub highest: u32,
    pub rows: Vec<Pair>,
    pub drop_rows: Vec<String>,
    /// Files delivered (or recovered) by this pass, to index.
    pub new_files: Vec<PathBuf>,
    /// Files downloaded into `tmp/` by this pass, published into `cur/`/`new/` on the writer thread.
    pub staged_files: Vec<StagedDelivery>,
    /// Local files whose flags change to the server's.
    pub flag_pulls: Vec<FlagPull>,
}

/// A server flag change for one paired local file.
#[derive(Debug, Clone)]
pub struct FlagPull {
    pub base: String,
    pub path: PathBuf,
    pub flags: Flags,
}

/// Threads the commit touched.
#[derive(Debug, Clone, Default)]
pub struct CommitOutcome {
    pub changed_threads: Vec<i64>,
    /// Threads of `new_files` still tagged `inbox` after spam classification.
    pub new_threads: Vec<i64>,
    /// Count of `new_files` still tagged `inbox` (for `arrived` toast).
    pub inbox_arrivals: usize,
}

struct PublishResult {
    all_new: Vec<PathBuf>,
    unpublished_bases: FxHashSet<String>,
    err: Option<MailError>,
}

fn publish_staged(commit: &mut SyncCommit) -> PublishResult {
    let mut all_new = commit.new_files.clone();
    let mut unpublished_bases = FxHashSet::default();
    let mut err = None;
    for (idx, staged) in commit.staged_files.iter_mut().enumerate() {
        match staged.publish() {
            Ok(dest) => all_new.push(dest),
            Err(io_err) => {
                for rest in &commit.staged_files[idx..] {
                    if let Some(name) = rest.tmp.file_name().and_then(|n| n.to_str()) {
                        unpublished_bases.insert(name.to_owned());
                    }
                }
                err = Some(io_err.into());
                break;
            }
        }
    }
    PublishResult {
        all_new,
        unpublished_bases,
        err,
    }
}

fn index_commit_files(
    conn: &mut Connection,
    config: &MailConfig,
    local_folder: &str,
    all_new: &[PathBuf],
    out: &mut CommitOutcome,
) -> Result<(), MailError> {
    if all_new.is_empty() {
        return Ok(());
    }
    let mut files: Vec<(String, PathBuf)> = Vec::with_capacity(all_new.len());
    let mut known = Vec::new();
    let mut rescued = Vec::new();
    for path in all_new {
        let path = match indexed_message_of(conn, path)? {
            Some(msg) if only_in_archive_export_folders(conn, msg.0)? => path.clone(),
            Some(msg) => {
                if is_inbox_folder(local_folder) && only_in_spam_folders(conn, msg.0)? {
                    rescued.push(msg);
                } else {
                    known.push(msg);
                }
                match_message_flags(conn, path, msg.0)?
            }
            None => path.clone(),
        };
        files.push((local_folder.to_owned(), path));
    }
    out.changed_threads = index_files(conn, config, &files, sync_tags)?.changed_threads;
    if is_inbox_folder(local_folder) && (!known.is_empty() || !rescued.is_empty()) {
        let inbox = ["inbox".to_owned()];
        if !known.is_empty() {
            out.changed_threads
                .extend(apply_tags_to(conn, known, &inbox, &[], false)?.changed_threads);
        }
        if !rescued.is_empty() {
            let spam = ["spam".to_owned()];
            out.changed_threads
                .extend(apply_tags_to(conn, rescued, &inbox, &spam, false)?.changed_threads);
        }
        out.changed_threads.sort_unstable();
        out.changed_threads.dedup();
    }
    let paths: Vec<PathBuf> = files.into_iter().map(|(_, p)| p).collect();
    (out.inbox_arrivals, out.new_threads) = inbox_arrivals(conn, &paths)?;
    Ok(())
}

/// Apply a folder pass on the writer thread.
///
/// # Errors
/// `MailError::Db` or `MailError::Io`.
pub fn apply_commit(
    conn: &mut Connection,
    config: &MailConfig,
    commit: &mut SyncCommit,
) -> Result<CommitOutcome, MailError> {
    let (out, res) = apply_commit_with_partial(conn, config, commit);
    res.map(|()| out)
}

/// Apply a folder pass, returning any committed prefix `CommitOutcome` alongside a
/// partial delivery error so the server can still publish counts and `changed` events.
pub fn apply_commit_with_partial(
    conn: &mut Connection,
    config: &MailConfig,
    commit: &mut SyncCommit,
) -> (CommitOutcome, Result<(), MailError>) {
    let mut out = CommitOutcome::default();
    let res = (|| -> Result<(), MailError> {
        let published = publish_staged(commit);
        index_commit_files(conn, config, &commit.local_folder, &published.all_new, &mut out)?;
        // A file renamed since the pass listed it (the user retagged it) keeps
        // its old agreed flags, so the next pass merges both changes.
        let mut stale: Vec<&str> = Vec::new();
        if published.err.is_none() {
            for pull in &commit.flag_pulls {
                match pull_flags(conn, &pull.path, pull.flags)? {
                    Some(threads) => out.changed_threads.extend(threads),
                    None => stale.push(&pull.base),
                }
            }
        } else {
            for pull in &commit.flag_pulls {
                stale.push(&pull.base);
            }
        }
        out.changed_threads.sort_unstable();
        out.changed_threads.dedup();
        persist_sync_rows(conn, commit, &stale, &published.unpublished_bases, published.err.is_none())?;
        if let Some(err) = published.err {
            return Err(err);
        }
        Ok(())
    })();
    (out, res)
}

fn persist_sync_rows(
    conn: &mut Connection,
    commit: &SyncCommit,
    stale: &[&str],
    unpublished_bases: &FxHashSet<String>,
    advance_highest: bool,
) -> Result<(), MailError> {
    let tx = conn.transaction()?;
    {
        if advance_highest {
            let mut del = tx.prepare_cached(
                "DELETE FROM sync_files WHERE account = ?1 AND folder = ?2 AND base = ?3",
            )?;
            for base in &commit.drop_rows {
                del.execute(params![commit.account, commit.folder, base])?;
            }
        }
        let mut up = tx.prepare_cached(
            "INSERT OR REPLACE INTO sync_files (account, folder, base, uid, flags)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for row in commit
            .rows
            .iter()
            .filter(|r| !stale.contains(&r.base.as_str()) && !unpublished_bases.contains(&r.base))
        {
            up.execute(params![
                commit.account,
                commit.folder,
                row.base,
                row.uid,
                row.flags.letters()
            ])?;
        }
        if advance_highest {
            tx.execute(
                "INSERT OR REPLACE INTO sync_folders (account, folder, uidvalidity, highest)
                 VALUES (?1, ?2, ?3, ?4)",
                params![commit.account, commit.folder, commit.uidvalidity, commit.highest],
            )?;
        } else {
            tx.execute(
                "INSERT OR IGNORE INTO sync_folders (account, folder, uidvalidity, highest)
                 VALUES (?1, ?2, ?3, 0)",
                params![commit.account, commit.folder, commit.uidvalidity],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// First tags of a message sync brings in: its flags' tags, `sent` when
/// it is from one of the accounts' addresses, and `inbox` unless it is
/// one's own mail first seen outside an Inbox (Gmail's sent mail in All
/// Mail).  Mail between one's own accounts thus lands in the inbox too.
/// Spam and Drafts folders tag `spam` and `draft` instead of `inbox`.
fn sync_tags(folder: &str, from_own: bool, flag_tags: &[&'static str]) -> Vec<&'static str> {
    let mut tags = flag_tags.to_vec();
    let lower = folder.to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or("");
    if from_own {
        tags.push("sent");
    }
    if leaf == "spam" || leaf == "junk" {
        tags.push("spam");
    } else if leaf == "drafts" || leaf == "draft" {
        tags.push("draft");
    } else if !from_own || is_inbox_folder(folder) {
        tags.push("inbox");
    }
    tags.sort_unstable();
    tags.dedup();
    tags
}

fn is_inbox_folder(folder: &str) -> bool {
    folder
        .rsplit('/')
        .next()
        .is_some_and(|leaf| leaf.eq_ignore_ascii_case("inbox"))
}

/// A new file of a message the index already has takes the message's flags
/// (its tags win over the copy's), so later two-way passes agree.  Returns
/// the file's path after the rename.
fn match_message_flags(conn: &Connection, path: &Path, message: i64) -> Result<PathBuf, MailError> {
    let mut stmt = conn.prepare_cached("SELECT tag FROM tags WHERE message_id = ?1")?;
    let tags = stmt
        .query_map([message], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    match plan_flag_rename(path, &tags) {
        Some(to) => {
            apply_flag_rename(path, &to)?;
            Ok(to)
        }
        None => Ok(path.to_path_buf()),
    }
}

fn inbox_arrivals(conn: &Connection, paths: &[PathBuf]) -> Result<(usize, Vec<i64>), MailError> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.thread_id
         FROM files f
         JOIN messages m ON m.id = f.message_id
         JOIN tags t ON t.message_id = m.id AND t.tag = 'inbox'
         WHERE f.path = ?1",
    )?;
    let mut count = 0usize;
    let mut threads = Vec::new();
    for p in paths {
        if let Some(t) = stmt
            .query_row([p.to_string_lossy().as_ref()], |r| r.get::<_, i64>(0))
            .optional()?
        {
            count += 1;
            threads.push(t);
        }
    }
    threads.sort_unstable();
    threads.dedup();
    Ok((count, threads))
}

/// Take a server flag change into the index (its tags, and every file of the
/// message renamed to match), or just rename the file the index lacks.
/// `None` when the file is no longer there.
fn pull_flags(
    conn: &mut Connection,
    path: &Path,
    flags: Flags,
) -> Result<Option<Vec<i64>>, MailError> {
    if !path.is_file() {
        return Ok(None);
    }
    let key = path.to_string_lossy().into_owned();
    let target: Option<(i64, i64)> = conn
        .query_row(
            "SELECT f.message_id, m.thread_id FROM files f JOIN messages m ON m.id = f.message_id
             WHERE f.path = ?1",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let mut threads = Vec::new();
    if let Some(t) = target {
        let (add, remove) = flag_tag_edits(flags);
        threads = apply_tags_to(conn, vec![t], &add, &remove, false)?.changed_threads;
    }
    if path.is_file() {
        let tags = flag_tags(flags);
        if let Some(new_path) = plan_flag_rename(path, &tags) {
            apply_flag_rename(path, &new_path)?;
            conn.execute(
                "UPDATE files SET path = ?1 WHERE path = ?2",
                params![new_path.to_string_lossy().as_ref(), key],
            )?;
        }
    }
    Ok(Some(threads))
}

fn flag_tag_edits(flags: Flags) -> (Vec<String>, Vec<String>) {
    let mut add = Vec::new();
    let mut remove = Vec::new();
    for (tag, on) in [
        ("unread", !flags.contains(Flags::SEEN)),
        ("flagged", flags.contains(Flags::FLAGGED)),
        ("replied", flags.contains(Flags::ANSWERED)),
    ] {
        if on { &mut add } else { &mut remove }.push(tag.to_owned());
    }
    (add, remove)
}

/// The tags `plan_flag_rename` reads the `S F R T` letters from.
fn flag_tags(flags: Flags) -> Vec<String> {
    let mut tags = flag_tag_edits(flags).0;
    if flags.contains(Flags::from_letters("T")) {
        tags.push("deleted".into());
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema::open_writer;

    #[test]
    fn sync_tags_put_self_mail_in_the_inbox_and_own_sent_mail_out() {
        let unread = ["unread"];
        assert_eq!(
            sync_tags("Acct/Inbox", false, &unread),
            vec!["inbox", "unread"]
        );
        assert_eq!(
            sync_tags("Acct/Inbox", true, &unread),
            vec!["inbox", "sent", "unread"]
        );
        assert_eq!(sync_tags("Acct/[Gmail]/All Mail", true, &[]), vec!["sent"]);
        assert_eq!(sync_tags("Acct/[Gmail]/Sent Mail", true, &[]), vec!["sent"]);
        assert_eq!(
            sync_tags("Acct/[Gmail]/All Mail", false, &unread),
            vec!["inbox", "unread"]
        );
        assert_eq!(
            sync_tags("Acct/[Gmail]/Spam", false, &unread),
            vec!["spam", "unread"]
        );
        assert_eq!(
            sync_tags("Acct/[Gmail]/Drafts", true, &[]),
            vec!["draft", "sent"]
        );
    }

    #[test]
    fn commit_round_trips_folder_state() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut conn = open_writer(&dir.path().join("i.sqlite")).expect("open");
        assert_eq!(load_folder(&conn, "A", "INBOX").expect("load"), None);
        let mut commit = SyncCommit {
            account: "A".into(),
            folder: "INBOX".into(),
            uidvalidity: 9,
            highest: 12,
            rows: vec![
                Pair {
                    uid: 3,
                    base: "a".into(),
                    flags: Flags::from_letters("FS"),
                },
                Pair {
                    uid: 0,
                    base: "b".into(),
                    flags: Flags::EMPTY,
                },
            ],
            ..SyncCommit::default()
        };
        apply_commit(&mut conn, &MailConfig::default(), &mut commit).expect("commit");
        let mut again = SyncCommit {
            drop_rows: vec!["b".into()],
            highest: 13,
            rows: Vec::new(),
            ..commit
        };
        apply_commit(&mut conn, &MailConfig::default(), &mut again).expect("commit");
        let st = load_folder(&conn, "A", "INBOX")
            .expect("load")
            .expect("state");
        assert_eq!((st.uidvalidity, st.highest), (9, 13));
        assert_eq!(
            st.pairs,
            vec![Pair {
                uid: 3,
                base: "a".into(),
                flags: Flags::from_letters("FS")
            }]
        );
    }

    #[test]
    fn commit_indexes_new_mail_and_retags_on_a_flag_pull() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut conn = open_writer(&dir.path().join("i.sqlite")).expect("open");
        let new = dir.path().join("Acct/Inbox/new");
        std::fs::create_dir_all(&new).expect("new");
        std::fs::create_dir_all(dir.path().join("Acct/Inbox/cur")).expect("cur");
        let path = new.join("b1:2,");
        std::fs::write(
            &path,
            "Message-ID: <p1@example.org>\r\nFrom: a@example.org\r\nSubject: s\r\n\r\nbody\r\n",
        )
        .expect("write");
        let mut commit = SyncCommit {
            account: "A".into(),
            folder: "INBOX".into(),
            local_folder: "Acct/Inbox".into(),
            uidvalidity: 1,
            highest: 7,
            rows: vec![Pair {
                uid: 7,
                base: "b1".into(),
                flags: Flags::EMPTY,
            }],
            new_files: vec![path.clone()],
            ..SyncCommit::default()
        };
        let out = apply_commit(&mut conn, &MailConfig::default(), &mut commit).expect("commit");
        assert_eq!(out.new_threads.len(), 1);
        let tags = |conn: &Connection| -> String {
            conn.query_row(
                "SELECT group_concat(tag, ' ') FROM (SELECT tag FROM tags ORDER BY tag)",
                [],
                |r| r.get(0),
            )
            .expect("tags")
        };
        assert_eq!(tags(&conn), "inbox unread");

        // The server flagged and read it: retagged, renamed into cur/, row moved on.
        commit.new_files.clear();
        commit.rows = vec![Pair {
            uid: 7,
            base: "b1".into(),
            flags: Flags::from_letters("FS"),
        }];
        commit.flag_pulls = vec![FlagPull {
            base: "b1".into(),
            path,
            flags: Flags::from_letters("FS"),
        }];
        let out = apply_commit(&mut conn, &MailConfig::default(), &mut commit).expect("commit");
        assert_eq!(out.changed_threads.len(), 1);
        assert_eq!(tags(&conn), "flagged inbox");
        let moved = dir.path().join("Acct/Inbox/cur/b1:2,FS");
        assert!(moved.is_file());
        let indexed: String = conn
            .query_row("SELECT path FROM files", [], |r| r.get(0))
            .expect("path");
        assert_eq!(indexed, moved.to_string_lossy());
        assert_eq!(
            load_folder(&conn, "A", "INBOX")
                .expect("load")
                .expect("st")
                .pairs,
            commit.rows
        );

        // Retagged locally since the pass listed it: the agreed flags stay.
        commit.rows = vec![Pair {
            uid: 7,
            base: "b1".into(),
            flags: Flags::from_letters("S"),
        }];
        commit.flag_pulls[0].flags = Flags::from_letters("S");
        apply_commit(&mut conn, &MailConfig::default(), &mut commit).expect("commit");
        let st = load_folder(&conn, "A", "INBOX").expect("load").expect("st");
        assert_eq!(st.pairs[0].flags, Flags::from_letters("FS"));
        assert!(moved.is_file());
    }

    #[test]
    fn flag_pull_renames_an_unindexed_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut conn = open_writer(&dir.path().join("i.sqlite")).expect("open");
        let cur = dir.path().join("m/cur");
        std::fs::create_dir_all(&cur).expect("cur");
        let path = cur.join("b1:2,PS");
        std::fs::write(&path, "x").expect("write");
        pull_flags(&mut conn, &path, Flags::from_letters("FP")).expect("pull");
        assert!(cur.join("b1:2,FP").is_file());
    }

    #[test]
    fn a_new_copy_of_a_known_message_keeps_its_tags() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut conn = open_writer(&dir.path().join("i.sqlite")).expect("open");
        let msg = "Message-ID: <k1@example.org>\nFrom: a@example.org\nSubject: s\n\nbody\n";
        let put = |folder: &str, name: &str| {
            let new = dir.path().join(folder).join("new");
            std::fs::create_dir_all(&new).expect("new");
            let path = new.join(name);
            std::fs::write(&path, msg).expect("write");
            path
        };
        let commit = |folder: &str, path: PathBuf| SyncCommit {
            account: "A".into(),
            folder: folder.into(),
            local_folder: format!("Acct/{folder}"),
            uidvalidity: 1,
            highest: 1,
            new_files: vec![path],
            ..SyncCommit::default()
        };
        let tags = |conn: &Connection| -> String {
            conn.query_row(
                "SELECT group_concat(tag, ' ') FROM (SELECT tag FROM tags ORDER BY tag)",
                [],
                |r| r.get(0),
            )
            .expect("tags")
        };
        // Indexed from All Mail first, then read, flagged and archived.
        let all = put("All", "a1:2,");
        apply_commit(&mut conn, &MailConfig::default(), &mut commit("All", all)).expect("commit");
        conn.execute_batch(
            "DELETE FROM tags WHERE tag IN ('unread', 'inbox');
             INSERT INTO tags (message_id, tag) SELECT id, 'flagged' FROM messages;",
        )
        .expect("retag");

        // Another unread copy in All Mail: tags stay, the file takes them.
        let again = put("All", "a2:2,");
        apply_commit(&mut conn, &MailConfig::default(), &mut commit("All", again)).expect("commit");
        assert_eq!(tags(&conn), "flagged");
        assert!(dir.path().join("All/cur/a2:2,FS").is_file());

        // The same message arriving in the Inbox: back in the inbox, still read.
        let inbox = put("Inbox", "i1:2,");
        let out = apply_commit(&mut conn, &MailConfig::default(), &mut commit("Inbox", inbox))
            .expect("commit");
        assert_eq!(tags(&conn), "flagged inbox");
        assert_eq!(out.changed_threads.len(), 1);
        assert!(dir.path().join("Inbox/cur/i1:2,FS").is_file());
    }
}
