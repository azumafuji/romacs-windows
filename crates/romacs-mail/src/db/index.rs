//! Parallel initial Maildir indexer and fast mtime-based incremental rescan.

use crate::mime::normalize_address;
use crate::db::authors::{drop_authors, drop_stored_authors};
use crate::db::files::{
    content_message_id, load_dir_mtimes, load_files_in_dir, only_in_archive_export_folders,
    save_dir_mtimes,
};
use crate::db::schema::{SECONDARY_INDEXES, expand_tilde};
use crate::db::threads::{rebuild_all_threads_in, refresh_one_thread, resolve_incremental_thread};
use crate::maildir::{
    IgnoreSet, MaildirSubdir, defer_stale_removals, discover_maildir_dirs, indexer_tags,
    is_archive_export_folder, stale_sibling_dirs, tags_from_maildir_flags, try_list_maildir_files,
};
use crate::mime::{ParsedForIndex, parse_for_index};
use crate::model::{MailConfig, MailError, excluded_mask_for_tags};
use crossbeam_channel::bounded;
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const PARSE_CHUNK_SIZE: usize = 1024;
const COMMIT_BATCH_SIZE: usize = 4096;

/// Summary returned by an index or rescan pass.
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    /// Total files scanned.
    pub files_scanned: u64,
    /// New messages inserted.
    pub messages_added: u64,
    /// Removed file entries cleaned up.
    pub files_removed: u64,
    /// Thread ids affected (populated for incremental rescans).
    pub changed_threads: Vec<i64>,
}

struct ParsedFile {
    path: String,
    folder: String,
    mtime: i64,
    size: i64,
    flag_tags: Vec<&'static str>,
    parsed: ParsedForIndex,
}

/// Index or incrementally rescan `config.root` into `conn`, calling `on_progress`.
///
/// # Errors
/// Returns `MailError::Db` or `MailError::Io` on failure.
pub fn index_maildir<F: Fn(u64, u64) + Sync>(
    conn: &mut Connection,
    config: &MailConfig,
    on_progress: F,
) -> Result<IndexStats, MailError> {
    let root = expand_tilde(&config.root);
    if !root.is_dir() {
        return Ok(IndexStats::default());
    }
    let has_msgs: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM messages)", [], |r| r.get(0))?;
    if has_msgs {
        incremental_rescan(conn, &root, config, &on_progress)
    } else {
        bulk_initial_index(conn, &root, config, &on_progress)
    }
}

fn bulk_initial_index<F: Fn(u64, u64) + Sync>(
    conn: &mut Connection,
    root: &Path,
    config: &MailConfig,
    on_progress: &F,
) -> Result<IndexStats, MailError> {
    let ignores = IgnoreSet::new(&config.ignore);
    let subdirs = discover_maildir_dirs(root, &ignores);
    let tagger = Tagger::new(config, indexer_tags);

    let listed: Vec<_> = subdirs
        .into_par_iter()
        .filter_map(|sub| try_list_maildir_files(&sub.dir_path, &ignores).ok().map(|f| (sub, f)))
        .collect();
    let ok_subdirs: Vec<MaildirSubdir> = listed.iter().map(|(s, _)| s.clone()).collect();
    let file_jobs: Vec<(String, PathBuf)> = listed
        .into_iter()
        .flat_map(|(sub, paths)| paths.into_iter().map(move |p| (sub.folder.clone(), p)))
        .collect();
    if file_jobs.is_empty() {
        return Ok(IndexStats::default());
    }

    let total = u64::try_from(file_jobs.len()).unwrap_or(0);
    on_progress(0, total);
    drop_secondary_indexes(conn)?;

    let (tx_chan, rx_chan) = bounded::<Vec<ParsedFile>>(8);
    let stats = std::thread::scope(|scope| -> Result<IndexStats, MailError> {
        let producer = scope.spawn(|| {
            for chunk in file_jobs.chunks(PARSE_CHUNK_SIZE) {
                let parsed: Vec<ParsedFile> = chunk
                    .par_iter()
                    .filter_map(|(folder, path)| parse_one_file(folder, path))
                    .collect();
                if tx_chan.send(parsed).is_err() {
                    break;
                }
            }
            drop(tx_chan);
        });
        let result = write_bulk_batches(conn, rx_chan, &tagger, total, on_progress);
        producer
            .join()
            .map_err(|_| MailError::Internal("indexer producer thread panicked".into()))?;
        result
    })?;

    save_dir_mtimes(conn, &ok_subdirs)?;
    conn.execute_batch(SECONDARY_INDEXES)?;
    let tx = conn.transaction()?;
    drop_stored_authors(&tx)?;
    rebuild_all_threads_in(&tx)?;
    tx.commit()?;
    on_progress(total, total);
    Ok(stats)
}

fn write_bulk_batches<F>(
    conn: &mut Connection,
    rx: crossbeam_channel::Receiver<Vec<ParsedFile>>,
    tagger: &Tagger,
    total: u64,
    on_progress: &F,
) -> Result<IndexStats, MailError>
where
    F: Fn(u64, u64),
{
    let mut stats = IndexStats::default();
    let mut seen_mids: FxHashMap<String, (i64, bool)> = FxHashMap::default();
    let mut next_msg_id = 1i64;
    let mut pending: Vec<ParsedFile> = Vec::with_capacity(COMMIT_BATCH_SIZE);

    for batch in rx {
        pending.extend(batch);
        if pending.len() >= COMMIT_BATCH_SIZE {
            flush_bulk_batch(conn, &mut pending, &mut seen_mids, &mut next_msg_id, tagger, &mut stats)?;
            on_progress(stats.files_scanned, total);
        }
    }
    if !pending.is_empty() {
        flush_bulk_batch(conn, &mut pending, &mut seen_mids, &mut next_msg_id, tagger, &mut stats)?;
    }
    Ok(stats)
}

fn flush_bulk_batch(
    conn: &mut Connection,
    batch: &mut Vec<ParsedFile>,
    seen_mids: &mut FxHashMap<String, (i64, bool)>,
    next_msg_id: &mut i64,
    tagger: &Tagger,
    stats: &mut IndexStats,
) -> Result<(), MailError> {
    let tx = conn.transaction()?;
    for item in batch.drain(..) {
        stats.files_scanned += 1;
        let mid = effective_message_id(&item);
        let is_archive = is_archive_export_folder(&item.folder);
        if let Some((existing_id, archive_only)) = seen_mids.get_mut(&mid) {
            let msg_id = *existing_id;
            insert_file_row(&tx, &item, msg_id)?;
            if *archive_only && !is_archive {
                *archive_only = false;
                add_tags_and_flags(&tx, msg_id, &tagger.tags(&item), &item.flag_tags)?;
            }
            continue;
        }
        let db_id = *next_msg_id;
        *next_msg_id += 1;
        seen_mids.insert(mid.clone(), (db_id, is_archive));
        stats.messages_added += 1;
        insert_new_message_rows(&tx, db_id, &mid, &item, tagger)?;
    }
    tx.commit()?;
    Ok(())
}

fn insert_file_row(tx: &Connection, item: &ParsedFile, msg_id: i64) -> Result<(), MailError> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR REPLACE INTO files (path, message_id, folder, mtime, size)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    stmt.execute(params![item.path, msg_id, item.folder, item.mtime, item.size])?;
    Ok(())
}

fn insert_new_message_rows(
    tx: &Connection,
    db_id: i64,
    mid: &str,
    item: &ParsedFile,
    tagger: &Tagger,
) -> Result<(), MailError> {
    let tags = tagger.tags(item);
    insert_message_with_tags(tx, db_id, mid, item, &tags)
}

fn insert_message_with_tags(
    tx: &Connection,
    db_id: i64,
    mid: &str,
    item: &ParsedFile,
    tags: &[&str],
) -> Result<(), MailError> {
    let excl_mask = i64::from(excluded_mask_for_tags(tags));
    let date = item.parsed.date.unwrap_or(item.mtime);
    let irt = item.parsed.in_reply_to.join(" ");
    let refs = item.parsed.references.join(" ");
    let mut ins_msg = tx.prepare_cached(
        "INSERT INTO messages
         (id, message_id, thread_id, date, from_addr, from_name, to_addr, cc_addr,
          subject, in_reply_to, references_ids, has_attach, encrypted, signed, size, excluded_mask)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;
    ins_msg.execute(params![
        db_id,
        mid,
        db_id,
        date,
        item.parsed.from_addr,
        item.parsed.from_name,
        item.parsed.to_addr,
        item.parsed.cc_addr,
        item.parsed.subject,
        irt,
        refs,
        i64::from(item.parsed.has_attach),
        i64::from(item.parsed.encrypted),
        i64::from(item.parsed.signed),
        item.size,
        excl_mask
    ])?;
    insert_file_row(tx, item, db_id)?;
    insert_fts_row(tx, db_id, &item.parsed)?;
    let mut ins_tag =
        tx.prepare_cached("INSERT OR IGNORE INTO tags (message_id, tag) VALUES (?1, ?2)")?;
    for tag in tags {
        ins_tag.execute(params![db_id, tag])?;
    }
    Ok(())
}

fn insert_fts_row(tx: &Connection, msg_id: i64, parsed: &ParsedForIndex) -> Result<(), MailError> {
    let to_all = if parsed.cc_addr.is_empty() {
        parsed.to_addr.as_str()
    } else {
        ""
    };
    let combined;
    let to_indexed = if to_all.is_empty() && !parsed.cc_addr.is_empty() {
        combined = format!("{} {}", parsed.to_addr, parsed.cc_addr);
        combined.as_str()
    } else {
        to_all
    };
    let mut ins_fts = tx.prepare_cached(
        "INSERT INTO fts (rowid, subject, from_addr, to_addr, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    ins_fts.execute(params![
        msg_id,
        parsed.subject,
        parsed.from_addr,
        to_indexed,
        parsed.body_text
    ])?;
    Ok(())
}

fn collect_stable_diff(
    conn: &Connection,
    root: &Path,
    ignores: &IgnoreSet,
    saved_dirs: &FxHashMap<String, (i64, i64)>,
) -> Result<Option<(Vec<MaildirSubdir>, DirDiff)>, MailError> {
    for attempt in 0..2 {
        let subdirs = discover_maildir_dirs(root, ignores);
        let changed: Vec<&MaildirSubdir> = subdirs
            .iter()
            .filter(|d| saved_dirs.get(d.dir_path.to_string_lossy().as_ref()) != Some(&(d.mtime_sec, d.mtime_nsec)))
            .collect();
        if changed.is_empty() {
            return Ok(None);
        }
        let mut diff = diff_changed_dirs(conn, &changed, ignores)?;
        if !diff.failed_dirs.is_empty() {
            let failed = diff.failed_dirs.clone();
            defer_stale_removals(&mut diff.removed_paths, &mut diff.failed_dirs, &failed);
        }
        let stale = stale_sibling_dirs(&diff.removed_paths, &subdirs, ignores);
        if stale.is_empty() {
            return Ok(Some((subdirs, diff)));
        }
        if attempt == 1 {
            defer_stale_removals(&mut diff.removed_paths, &mut diff.failed_dirs, &stale);
            return Ok(Some((subdirs, diff)));
        }
    }
    Ok(None)
}

fn incremental_rescan<F: Fn(u64, u64) + Sync>(
    conn: &mut Connection,
    root: &Path,
    config: &MailConfig,
    on_progress: &F,
) -> Result<IndexStats, MailError> {
    let ignores = IgnoreSet::new(&config.ignore);
    let saved_dirs = load_dir_mtimes(conn)?;
    let Some((subdirs, mut diff)) = collect_stable_diff(conn, root, &ignores, &saved_dirs)? else {
        return Ok(IndexStats::default());
    };
    let tagger = Tagger::new(config, indexer_tags);
    let total = u64::try_from(diff.new_files.len()).unwrap_or(0);
    on_progress(0, total);
    let parsed_or_err: Vec<Result<ParsedFile, PathBuf>> = diff
        .new_files
        .par_iter()
        .map(|(folder, path)| parse_one_file(folder, path).ok_or_else(|| path.clone()))
        .collect();
    let mut parsed = Vec::with_capacity(parsed_or_err.len());
    let mut parse_failed = FxHashSet::default();
    for item in parsed_or_err {
        match item {
            Ok(p) => parsed.push(p),
            Err(path) => parse_failed.extend(path.parent().map(Path::to_path_buf)),
        }
    }
    if !parse_failed.is_empty() {
        defer_stale_removals(&mut diff.removed_paths, &mut diff.failed_dirs, &parse_failed);
    }
    let post_stale = stale_sibling_dirs(&diff.removed_paths, &subdirs, &ignores);
    if !post_stale.is_empty() {
        defer_stale_removals(&mut diff.removed_paths, &mut diff.failed_dirs, &post_stale);
    }
    let mut stats = IndexStats::default();
    let affected =
        apply_incremental_changes(conn, parsed, &diff.removed_paths, &tagger, false, &mut stats)?;
    let ok_subdirs: Vec<MaildirSubdir> =
        subdirs.into_iter().filter(|d| !diff.failed_dirs.contains(&d.dir_path)).collect();
    save_dir_mtimes(conn, &ok_subdirs)?;
    stats.changed_threads = affected;
    on_progress(total, total);
    Ok(stats)
}

/// How a new message's first tags are chosen: from its folder (relative to
/// the root), whether it is from one of the accounts' addresses, and the
/// tags its Maildir flags imply.
pub type TagRule = fn(folder: &str, from_own: bool, flag_tags: &[&'static str]) -> Vec<&'static str>;

/// The accounts' addresses and the rule that tags new messages.
pub struct Tagger {
    own_addrs: FxHashSet<String>,
    rule: TagRule,
}

impl Tagger {
    fn new(config: &MailConfig, rule: TagRule) -> Self {
        Self {
            own_addrs: collect_own_addresses(config),
            rule,
        }
    }

    fn tags(&self, item: &ParsedFile) -> Vec<&'static str> {
        let from_own = normalize_address(&item.parsed.from_addr)
            .is_some_and(|addr| self.own_addrs.contains(&addr));
        (self.rule)(&item.folder, from_own, &item.flag_tags)
    }
}

/// Index exactly these `(folder, path)` files (sync's downloads), skipping
/// paths the index already has; new messages are tagged by `rule`.
///
/// # Errors
/// Returns `MailError::Db` on failure.
pub fn index_files(
    conn: &mut Connection,
    config: &MailConfig,
    files: &[(String, PathBuf)],
    rule: TagRule,
) -> Result<IndexStats, MailError> {
    let tagger = Tagger::new(config, rule);
    let mut fresh = Vec::with_capacity(files.len());
    for (folder, path) in files {
        let key = path.to_string_lossy();
        let known: bool = conn
            .query_row("SELECT 1 FROM files WHERE path = ?1", [key.as_ref()], |_| Ok(()))
            .is_ok();
        if !known {
            fresh.push((folder, path));
        }
    }
    let parsed: Vec<ParsedFile> = fresh
        .par_iter()
        .filter_map(|(folder, path)| parse_one_file(folder, path))
        .collect();
    let mut stats = IndexStats::default();
    stats.changed_threads = apply_incremental_changes(conn, parsed, &[], &tagger, true, &mut stats)?;
    Ok(stats)
}

/// The indexed `(message, thread)` a message file belongs to, by its
/// Message-ID, if the index has it already.
///
/// # Errors
/// Returns `MailError::Db` on failure.
pub fn indexed_message_of(conn: &Connection, path: &Path) -> Result<Option<(i64, i64)>, MailError> {
    let Some(item) = parse_one_file("", path) else {
        return Ok(None);
    };
    let mid = effective_message_id(&item);
    Ok(conn
        .query_row(
            "SELECT id, thread_id FROM messages WHERE message_id = ?1",
            [&mid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

struct DirDiff {
    new_files: Vec<(String, PathBuf)>,
    removed_paths: Vec<String>,
    failed_dirs: FxHashSet<PathBuf>,
}

fn diff_changed_dirs(
    conn: &Connection,
    changed_dirs: &[&MaildirSubdir],
    ignores: &IgnoreSet,
) -> Result<DirDiff, MailError> {
    let mut new_files = Vec::new();
    let mut removed_paths = Vec::new();
    let mut failed_dirs = FxHashSet::default();
    for sub in changed_dirs {
        let Ok(listed) = try_list_maildir_files(&sub.dir_path, ignores) else {
            failed_dirs.insert(sub.dir_path.clone());
            continue;
        };
        let on_disk: FxHashSet<String> = listed
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let in_db = load_files_in_dir(conn, &sub.dir_path)?;
        for path in &on_disk {
            if !in_db.contains(path) {
                new_files.push((sub.folder.clone(), PathBuf::from(path)));
            }
        }
        for path in in_db {
            if !on_disk.contains(&path) {
                removed_paths.push(path);
            }
        }
    }
    Ok(DirDiff {
        new_files,
        removed_paths,
        failed_dirs,
    })
}

fn apply_incremental_changes(
    conn: &mut Connection,
    parsed: Vec<ParsedFile>,
    removed_paths: &[String],
    tagger: &Tagger,
    from_sync: bool,
    stats: &mut IndexStats,
) -> Result<Vec<i64>, MailError> {
    let mut affected_threads: FxHashSet<i64> = FxHashSet::default();
    let tx = conn.transaction()?;

    // Insert new/renamed paths before removing old ones so a renamed file matches
    // its existing message_id and preserves messages.id and all non-flag user tags.
    for mut item in parsed {
        stats.files_scanned += 1;
        let tids = insert_incremental_file(&tx, &mut item, tagger, from_sync, stats)?;
        affected_threads.extend(tids);
    }
    for path in removed_paths {
        if let Some(tid) = remove_file_entry(&tx, path)? {
            affected_threads.insert(tid);
        }
        stats.files_removed += 1;
    }

    let mut changed: Vec<i64> = affected_threads.into_iter().collect();
    changed.sort_unstable();
    for &tid in &changed {
        refresh_one_thread(&tx, tid)?;
    }
    tx.commit()?;
    Ok(changed)
}

fn remove_file_entry(tx: &Connection, path: &str) -> Result<Option<i64>, MailError> {
    let msg_id: Option<i64> = tx
        .query_row("SELECT message_id FROM files WHERE path = ?1", [path], |r| r.get(0))
        .ok();
    let Some(msg_id) = msg_id else {
        return Ok(None);
    };
    let thread_id: Option<i64> = tx
        .query_row("SELECT thread_id FROM messages WHERE id = ?1", [msg_id], |r| r.get(0))
        .ok();
    tx.execute("DELETE FROM files WHERE path = ?1", [path])?;
    let remaining: i64 =
        tx.query_row("SELECT COUNT(*) FROM files WHERE message_id = ?1", [msg_id], |r| r.get(0))?;
    if remaining == 0 {
        tx.execute("DELETE FROM message_refs WHERE message_id = ?1", [msg_id])?;
        tx.execute("DELETE FROM tags WHERE message_id = ?1", [msg_id])?;
        tx.execute("DELETE FROM spam_trained WHERE message_id = ?1", [msg_id])?;
        tx.execute("DELETE FROM fts WHERE rowid = ?1", [msg_id])?;
        tx.execute("DELETE FROM messages WHERE id = ?1", [msg_id])?;
    }
    Ok(thread_id)
}

fn add_tags_and_flags(
    tx: &Connection,
    msg_id: i64,
    tags: &[&str],
    flag_tags: &[&'static str],
) -> Result<(), MailError> {
    let mut ins = tx.prepare_cached("INSERT OR IGNORE INTO tags (message_id, tag) VALUES (?1, ?2)")?;
    for tag in tags {
        ins.execute(params![msg_id, tag])?;
    }
    sync_maildir_flag_tags(tx, msg_id, flag_tags)
}

fn insert_incremental_file(
    tx: &Connection,
    item: &mut ParsedFile,
    tagger: &Tagger,
    from_sync: bool,
    stats: &mut IndexStats,
) -> Result<Vec<i64>, MailError> {
    let mid = effective_message_id(item);
    let existing: Option<(i64, i64)> = tx
        .query_row(
            "SELECT id, thread_id FROM messages WHERE message_id = ?1",
            [&mid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    if let Some((msg_id, thread_id)) = existing {
        let was_archive_only = only_in_archive_export_folders(tx, msg_id)?;
        let is_export = !from_sync && is_archive_export_folder(&item.folder);
        insert_file_row(tx, item, msg_id)?;
        if is_export {
            if was_archive_only {
                sync_maildir_flag_tags(tx, msg_id, &item.flag_tags)?;
            }
            return Ok(vec![thread_id]);
        }
        if was_archive_only {
            let tags = arrival_tags(tx, item, tagger)?;
            add_tags_and_flags(tx, msg_id, &tags, &item.flag_tags)?;
            if tags.contains(&"sent") {
                crate::spam::record_sent_recipients(tx, &item.parsed.to_addr, &item.parsed.cc_addr)?;
            }
        } else {
            sync_maildir_flag_tags(tx, msg_id, &item.flag_tags)?;
        }
        return Ok(vec![thread_id]);
    }
    drop_authors(tx, &mut item.parsed)?;
    let next_id: i64 =
        tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM messages", [], |r| r.get(0))?;
    let tags = arrival_tags(tx, item, tagger)?;
    insert_message_with_tags(tx, next_id, &mid, item, &tags)?;
    if tags.contains(&"sent") {
        crate::spam::record_sent_recipients(tx, &item.parsed.to_addr, &item.parsed.cc_addr)?;
    }
    stats.messages_added += 1;

    let (winner, mut merged) = resolve_incremental_thread(
        tx,
        next_id,
        &mid,
        &item.parsed.in_reply_to,
        &item.parsed.references,
    )?;
    merged.push(winner);
    Ok(merged)
}

/// Index one freshly written sent copy with tag `sent` (never `inbox` or `unread`).
///
/// # Errors
/// Returns `MailError::Io` or `MailError::Db` on failure.
pub fn index_sent_file(
    conn: &mut Connection,
    path: &Path,
    folder: &str,
) -> Result<Vec<i64>, MailError> {
    let Some(mut item) = parse_one_file(folder, path) else {
        return Err(MailError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("cannot read sent message {}", path.display()),
        )));
    };
    let tx = conn.transaction()?;
    let mut changed = insert_sent_file_tx(&tx, &mut item)?;
    changed.sort_unstable();
    changed.dedup();
    for &tid in &changed {
        refresh_one_thread(&tx, tid)?;
    }
    tx.commit()?;
    Ok(changed)
}

fn insert_sent_file_tx(tx: &Connection, item: &mut ParsedFile) -> Result<Vec<i64>, MailError> {
    let mid = effective_message_id(item);
    let existing: Option<(i64, i64)> = tx
        .query_row(
            "SELECT id, thread_id FROM messages WHERE message_id = ?1",
            [&mid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    if let Some((msg_id, thread_id)) = existing {
        insert_file_row(tx, item, msg_id)?;
        tx.execute(
            "INSERT OR IGNORE INTO tags (message_id, tag) VALUES (?1, 'sent')",
            [msg_id],
        )?;
        tx.execute(
            "DELETE FROM tags WHERE message_id = ?1 AND tag IN ('inbox', 'unread')",
            [msg_id],
        )?;
        update_message_excluded_mask(tx, msg_id)?;
        return Ok(vec![thread_id]);
    }
    drop_authors(tx, &mut item.parsed)?;
    let next_id: i64 =
        tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM messages", [], |r| r.get(0))?;
    insert_message_with_tags(tx, next_id, &mid, item, &["sent"])?;
    crate::spam::record_sent_recipients(tx, &item.parsed.to_addr, &item.parsed.cc_addr)?;
    let (winner, mut merged) = resolve_incremental_thread(
        tx,
        next_id,
        &mid,
        &item.parsed.in_reply_to,
        &item.parsed.references,
    )?;
    merged.push(winner);
    Ok(merged)
}

/// Compute initial tags for an arriving message, applying the Bayes spam filter
/// (`+spam -inbox`) to incoming inbox mail when the classifier is trained.
fn arrival_tags(
    tx: &Connection,
    item: &ParsedFile,
    tagger: &Tagger,
) -> Result<Vec<&'static str>, MailError> {
    let mut tags = tagger.tags(item);
    let classifiable = tags.contains(&"inbox")
        && !tags.contains(&"sent")
        && !tags.contains(&"draft")
        && !tags.contains(&"spam");
    if classifiable && crate::spam::is_arrival_spam(tx, &item.parsed)? {
        tags.retain(|&t| t != "inbox");
        tags.push("spam");
    }
    Ok(tags)
}

fn sync_maildir_flag_tags(
    tx: &Connection,
    msg_id: i64,
    flag_tags: &[&'static str],
) -> Result<(), MailError> {
    for synced in ["unread", "flagged", "replied", "deleted"] {
        if flag_tags.contains(&synced) {
            tx.execute(
                "INSERT OR IGNORE INTO tags (message_id, tag) VALUES (?1, ?2)",
                params![msg_id, synced],
            )?;
        } else {
            tx.execute(
                "DELETE FROM tags WHERE message_id = ?1 AND tag = ?2",
                params![msg_id, synced],
            )?;
        }
    }
    update_message_excluded_mask(tx, msg_id)
}

/// Recompute `messages.excluded_mask` for a single message from its current tags.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn update_message_excluded_mask(tx: &Connection, msg_id: i64) -> Result<(), MailError> {
    let mut stmt = tx.prepare_cached("SELECT tag FROM tags WHERE message_id = ?1")?;
    let rows = stmt.query_map([msg_id], |r| r.get::<_, String>(0))?;
    let mut tags = Vec::new();
    for t in rows {
        tags.push(t?);
    }
    let mask = i64::from(excluded_mask_for_tags(&tags));
    tx.execute(
        "UPDATE messages SET excluded_mask = ?1 WHERE id = ?2",
        params![mask, msg_id],
    )?;
    Ok(())
}

fn parse_one_file(folder: &str, path: &Path) -> Option<ParsedFile> {
    let meta = std::fs::metadata(path).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    let size = i64::try_from(bytes.len()).unwrap_or(0);
    let flag_tags = tags_from_maildir_flags(path);
    let mut parsed = parse_for_index(&bytes);
    if parsed.message_id.is_empty() {
        parsed.message_id = content_message_id(&bytes);
    }
    Some(ParsedFile {
        path: path.to_string_lossy().into_owned(),
        folder: folder.to_owned(),
        mtime,
        size,
        flag_tags,
        parsed,
    })
}

fn effective_message_id(item: &ParsedFile) -> String {
    item.parsed.message_id.clone()
}

fn collect_own_addresses(config: &MailConfig) -> FxHashSet<String> {
    config
        .account_addresses()
        .iter()
        .filter_map(|addr| normalize_address(addr))
        .collect()
}

fn drop_secondary_indexes(conn: &Connection) -> Result<(), MailError> {
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_messages_thread;
         DROP INDEX IF EXISTS idx_messages_date;
         DROP INDEX IF EXISTS idx_files_message;
         DROP INDEX IF EXISTS idx_files_folder;
         DROP INDEX IF EXISTS idx_tags_tag_msg;
         DROP INDEX IF EXISTS idx_message_refs_msg;",
    )?;
    Ok(())
}
