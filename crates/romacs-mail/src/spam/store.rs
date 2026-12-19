//! `SQLite` storage, off-writer training, idempotent retraining, and arrival scoring.

use super::bayes::{CorpusCounts, TokenCounts, combine_probabilities};
use super::tokenize::{extract_addresses, tokenize};
use crate::maildir::is_archive_export_folder;
use crate::mime::{ParsedForIndex, parse_for_index};
use crate::model::MailError;
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;

const MAX_TRAIN: usize = 30_000;
const MAX_HAM_SCAN: i64 = 250_000;
const MAX_PER_SENDER: usize = 25;

/// `SQLite` DDL for the Bayes spam classifier tables.
pub const SPAM_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spam_tokens (
    token TEXT PRIMARY KEY, spam INTEGER NOT NULL DEFAULT 0, ham INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS spam_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    nspam INTEGER NOT NULL DEFAULT 0, nham INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS spam_trained (
    message_id INTEGER PRIMARY KEY, trained_as TEXT NOT NULL CHECK (trained_as IN ('spam', 'ham'))
);
CREATE TABLE IF NOT EXISTS spam_known (addr TEXT PRIMARY KEY) WITHOUT ROWID;
";

/// Training label for a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpamClass { Spam, Ham }

/// Summary returned by training.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TrainStats {
    pub ham: u32,
    pub spam: u32,
    pub tokens: usize,
    pub known_correspondents: usize,
    pub elapsed_ms: u64,
}

/// Pre-built model computed on a reader connection for one short writer transaction.
#[derive(Debug)]
pub struct TrainedModel {
    known: FxHashSet<String>,
    counts: FxHashMap<String, (u32, u32)>,
    trained: Vec<(i64, SpamClass)>,
    nspam: u32,
    nham: u32,
    elapsed_ms: u64,
}

/// Return true if initial auto-training has not completed yet.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn needs_auto_train(conn: &Connection) -> Result<bool, MailError> {
    Ok(conn.query_row("SELECT 1 FROM config WHERE key = 'spam_auto_trained'", [], |_| Ok(())).optional()?.is_none())
}

/// Read global trained spam/ham counts from `spam_meta`.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn load_corpus_counts(conn: &Connection) -> Result<CorpusCounts, MailError> {
    let row: Option<(i64, i64)> = conn
        .query_row("SELECT nspam, nham FROM spam_meta WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.map_or(CorpusCounts::default(), |(s, h)| CorpusCounts {
        nspam: u32::try_from(s.max(0)).unwrap_or(u32::MAX),
        nham: u32::try_from(h.max(0)).unwrap_or(u32::MAX),
    }))
}

/// Record recipient addresses of a `sent` message as known correspondents.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn record_sent_recipients(tx: &Connection, to: &str, cc: &str) -> Result<(), MailError> {
    let mut stmt = tx.prepare_cached("INSERT OR IGNORE INTO spam_known (addr) VALUES (?1)")?;
    for addr in extract_addresses(to).into_iter().chain(extract_addresses(cc)) { stmt.execute([addr])?; }
    Ok(())
}

/// Score a parsed arrival against `spam_tokens` and `spam_meta`, or `None` when untrained.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn classify_parsed(conn: &Connection, parsed: &ParsedForIndex) -> Result<Option<f64>, MailError> {
    let corpus = load_corpus_counts(conn)?;
    if corpus.nspam == 0 || corpus.nham == 0 { return Ok(None); }
    let tokens = tokenize(parsed, is_known(conn, &parsed.from_addr)?);
    let mut stmt = conn.prepare_cached("SELECT spam, ham FROM spam_tokens WHERE token = ?1")?;
    let mut counts = Vec::with_capacity(tokens.len());
    for tok in &tokens {
        if let Some((s, h)) = stmt.query_row([tok], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).optional()? {
            counts.push(TokenCounts {
                spam: u32::try_from(s.max(0)).unwrap_or(u32::MAX),
                ham: u32::try_from(h.max(0)).unwrap_or(u32::MAX),
            });
        }
    }
    Ok(Some(combine_probabilities(&counts, corpus)))
}

/// Read candidates and tokenize them in parallel on a reader connection (off the writer thread).
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn build_training_model(reader: &Connection) -> Result<TrainedModel, MailError> {
    let started = Instant::now();
    let known = load_known_from_sent(reader)?;
    let spam_rows = query_spam_candidates(reader)?;
    let spam_ids: FxHashSet<i64> = spam_rows.iter().map(|(id, _)| *id).collect();
    let mut jobs: Vec<(i64, SpamClass, PathBuf)> =
        spam_rows.into_iter().map(|(id, p)| (id, SpamClass::Spam, p)).collect();
    jobs.extend(query_ham_candidates(reader, &spam_ids)?.into_iter().map(|(id, p)| (id, SpamClass::Ham, p)));
    let parsed: Vec<_> = jobs
        .par_iter()
        .filter_map(|(id, class, path)| {
            let p = parse_for_index(&std::fs::read(path).ok()?);
            let k = extract_addresses(&p.from_addr).iter().any(|a| known.contains(a));
            Some((*id, *class, tokenize(&p, k)))
        })
        .collect();
    Ok(fold_counts(known, parsed, started))
}

fn fold_counts(
    known: FxHashSet<String>,
    parsed: Vec<(i64, SpamClass, FxHashSet<String>)>,
    started: Instant,
) -> TrainedModel {
    let (mut counts, mut trained) = (FxHashMap::default(), Vec::with_capacity(parsed.len()));
    let (mut nspam, mut nham) = (0u32, 0u32);
    for (id, class, toks) in parsed {
        trained.push((id, class));
        let is_spam = class == SpamClass::Spam;
        if is_spam { nspam = nspam.saturating_add(1); } else { nham = nham.saturating_add(1); }
        for tok in toks {
            let e = counts.entry(tok).or_insert((0u32, 0u32));
            if is_spam { e.0 = e.0.saturating_add(1); } else { e.1 = e.1.saturating_add(1); }
        }
    }
    TrainedModel {
        known, counts, trained, nspam, nham,
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    }
}

/// Write a pre-built [`TrainedModel`] into `SQLite` in one short transaction.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn apply_trained_model(conn: &mut Connection, model: &TrainedModel) -> Result<TrainStats, MailError> {
    let tx = conn.transaction()?;
    tx.execute_batch("DELETE FROM spam_tokens; DELETE FROM spam_meta; DELETE FROM spam_trained; DELETE FROM spam_known;")?;
    {
        let mut ins_k = tx.prepare_cached("INSERT INTO spam_known (addr) VALUES (?1)")?;
        for addr in &model.known { ins_k.execute([addr])?; }
        let mut ins_t = tx.prepare_cached("INSERT INTO spam_tokens (token, spam, ham) VALUES (?1, ?2, ?3)")?;
        for (tok, &(s, h)) in &model.counts { ins_t.execute(params![tok, i64::from(s), i64::from(h)])?; }
        let mut ins_r = tx.prepare_cached("INSERT INTO spam_trained (message_id, trained_as) VALUES (?1, ?2)")?;
        for &(id, c) in &model.trained { ins_r.execute(params![id, if c == SpamClass::Spam { "spam" } else { "ham" }])?; }
        tx.execute("INSERT INTO spam_meta (id, nspam, nham) VALUES (1, ?1, ?2)", params![i64::from(model.nspam), i64::from(model.nham)])?;
        tx.execute("INSERT OR REPLACE INTO config (key, value) VALUES ('spam_auto_trained', '1')", [])?;
    }
    tx.commit()?;
    Ok(TrainStats {
        ham: model.nham, spam: model.nspam, tokens: model.counts.len(),
        known_correspondents: model.known.len(), elapsed_ms: model.elapsed_ms,
    })
}

/// Build and apply the initial spam model synchronously (CLI `train` and tests).
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn train_initial(conn: &mut Connection) -> Result<TrainStats, MailError> {
    let model = build_training_model(conn)?;
    apply_trained_model(conn, &model)
}

/// Idempotently train or move `msg_ids` into `target` (`Spam` or `Ham`).
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn retrain_messages(conn: &mut Connection, msg_ids: &[i64], target: SpamClass) -> Result<usize, MailError> {
    let label = if target == SpamClass::Spam { "spam" } else { "ham" };
    let (mut seen, mut updates) = (FxHashSet::default(), Vec::new());
    for &id in msg_ids {
        if !seen.insert(id) { continue; }
        let prev: Option<String> = conn
            .query_row("SELECT trained_as FROM spam_trained WHERE message_id = ?1", [id], |r| r.get(0))
            .optional()?;
        let delta = match (prev.as_deref(), target) {
            (None, SpamClass::Spam) => (1i64, 0i64),
            (None, SpamClass::Ham) => (0, 1),
            (Some("ham"), SpamClass::Spam) => (1, -1),
            (Some("spam"), SpamClass::Ham) => (-1, 1),
            _ => continue,
        };
        let Some(p) = preferred_training_path(conn, id)? else { continue };
        let Ok(bytes) = std::fs::read(&p) else { continue };
        let parsed = parse_for_index(&bytes);
        updates.push((id, delta, tokenize(&parsed, is_known(conn, &parsed.from_addr)?)));
    }
    if updates.is_empty() { return Ok(0); }
    let tx = conn.transaction()?;
    tx.execute("INSERT OR IGNORE INTO spam_meta (id, nspam, nham) VALUES (1, 0, 0)", [])?;
    {
        let mut up = tx.prepare_cached(
            "INSERT INTO spam_tokens (token, spam, ham) VALUES (?1, MAX(0, ?2), MAX(0, ?3))
             ON CONFLICT(token) DO UPDATE SET spam = MAX(0, spam + ?2), ham = MAX(0, ham + ?3)",
        )?;
        for (id, (ds, dh), toks) in &updates {
            tx.execute("UPDATE spam_meta SET nspam = MAX(0, nspam + ?1), nham = MAX(0, nham + ?2) WHERE id = 1", params![ds, dh])?;
            for tok in toks { up.execute(params![tok, ds, dh])?; }
            tx.execute("INSERT OR REPLACE INTO spam_trained (message_id, trained_as) VALUES (?1, ?2)", params![id, label])?;
        }
    }
    tx.commit()?;
    Ok(updates.len())
}

fn is_known(conn: &Connection, from_header: &str) -> Result<bool, MailError> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM spam_known WHERE addr = ?1")?;
    for addr in extract_addresses(from_header) {
        if stmt.query_row([&addr], |_| Ok(())).optional()?.is_some() { return Ok(true); }
    }
    Ok(false)
}

fn load_known_from_sent(conn: &Connection) -> Result<FxHashSet<String>, MailError> {
    let mut stmt = conn.prepare("SELECT m.to_addr, m.cc_addr FROM tags t JOIN messages m ON m.id = t.message_id WHERE t.tag = 'sent'")?;
    let mut known = FxHashSet::default();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        known.extend(extract_addresses(&row.get::<_, String>(0)?));
        known.extend(extract_addresses(&row.get::<_, String>(1)?));
    }
    Ok(known)
}

fn query_spam_candidates(conn: &Connection) -> Result<Vec<(i64, PathBuf)>, MailError> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.from_addr
         FROM messages m
         WHERE m.id IN (
             SELECT message_id FROM tags WHERE tag = 'spam'
             UNION
             SELECT f.message_id FROM files f
             WHERE f.folder IN (
                 SELECT DISTINCT folder FROM files
                 WHERE lower(folder) LIKE '%/spam' OR lower(folder) = 'spam'
                    OR lower(folder) LIKE '%/junk' OR lower(folder) = 'junk'
             )
               AND NOT EXISTS (SELECT 1 FROM tags t WHERE t.message_id = f.message_id AND t.tag = 'sent')
         )
         ORDER BY m.date DESC, m.id ASC LIMIT ?1",
    )?;
    cap_rows(conn, stmt.query([i64::try_from(MAX_TRAIN).unwrap_or(i64::MAX)])?, None)
}

fn is_ham_excluded_folder(folder: &str) -> bool {
    if is_archive_export_folder(folder) {
        return true;
    }
    let leaf = folder.rsplit('/').next().unwrap_or(folder).to_ascii_lowercase();
    matches!(leaf.as_str(), "trash" | "draft" | "drafts" | "spam" | "junk")
}

fn preferred_training_path(conn: &Connection, msg_id: i64) -> Result<Option<String>, MailError> {
    let mut stmt = conn.prepare_cached("SELECT folder, path FROM files WHERE message_id = ?1 ORDER BY path ASC")?;
    let rows = stmt.query_map([msg_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut fallback = None;
    for row in rows {
        let (folder, path) = row?;
        if !is_ham_excluded_folder(&folder) {
            return Ok(Some(path));
        }
        if fallback.is_none() {
            fallback = Some(path);
        }
    }
    Ok(fallback)
}

fn eligible_ham_folders(conn: &Connection) -> Result<Vec<String>, MailError> {
    let mut stmt = conn.prepare("SELECT DISTINCT folder FROM files")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for folder in rows {
        let folder = folder?;
        if !is_ham_excluded_folder(&folder) {
            out.push(folder);
        }
    }
    Ok(out)
}

fn query_ham_candidates(conn: &Connection, spam_ids: &FxHashSet<i64>) -> Result<Vec<(i64, PathBuf)>, MailError> {
    let folders = eligible_ham_folders(conn)?;
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let ph: String = (1..=folders.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let limit_idx = folders.len() + 1;
    let sql = format!(
        "SELECT m.id,
                CASE WHEN EXISTS (SELECT 1 FROM tags t WHERE t.message_id = m.id AND t.tag = 'sent')
                     THEN NULL ELSE m.from_addr END,
                (SELECT f.path FROM files f
                 WHERE f.message_id = m.id AND f.folder IN ({ph})
                 ORDER BY f.path ASC LIMIT 1)
         FROM messages m
         WHERE m.excluded_mask = 0
           AND m.id IN (
               SELECT f.message_id FROM files f
               WHERE f.folder IN ({ph})
                 AND (EXISTS (SELECT 1 FROM tags t WHERE t.message_id = f.message_id AND t.tag = 'sent')
                      OR NOT EXISTS (SELECT 1 FROM tags t WHERE t.message_id = f.message_id AND t.tag = 'unread'))
           )
         ORDER BY m.date DESC, m.id ASC LIMIT ?{limit_idx}"
    );
    let mut bind: Vec<Value> = folders.into_iter().map(Value::Text).collect();
    bind.push(Value::Integer(MAX_HAM_SCAN));
    let mut stmt = conn.prepare(&sql)?;
    cap_rows_with_path(stmt.query(params_from_iter(bind))?, Some(spam_ids))
}

fn cap_rows_with_path(
    mut rows: rusqlite::Rows<'_>,
    skip: Option<&FxHashSet<i64>>,
) -> Result<Vec<(i64, PathBuf)>, MailError> {
    let (mut per_sender, mut out) = (FxHashMap::<String, usize>::default(), Vec::new());
    while out.len() < MAX_TRAIN && let Some(row) = rows.next()? {
        let (id, from, path): (i64, Option<String>, Option<String>) = (row.get(0)?, row.get(1)?, row.get(2)?);
        if skip.is_some_and(|s| s.contains(&id)) { continue; }
        if let Some(f) = from {
            let c = per_sender.entry(extract_addresses(&f).into_iter().next().unwrap_or_default()).or_insert(0);
            if *c >= MAX_PER_SENDER { continue; }
            *c += 1;
        }
        if let Some(p) = path {
            out.push((id, PathBuf::from(p)));
        }
    }
    Ok(out)
}

fn cap_rows(
    conn: &Connection,
    mut rows: rusqlite::Rows<'_>,
    skip: Option<&FxHashSet<i64>>,
) -> Result<Vec<(i64, PathBuf)>, MailError> {
    let (mut per_sender, mut out) = (FxHashMap::<String, usize>::default(), Vec::new());
    while out.len() < MAX_TRAIN && let Some(row) = rows.next()? {
        let (id, from): (i64, Option<String>) = (row.get(0)?, row.get(1)?);
        if skip.is_some_and(|s| s.contains(&id)) { continue; }
        if let Some(f) = from {
            let c = per_sender.entry(extract_addresses(&f).into_iter().next().unwrap_or_default()).or_insert(0);
            if *c >= MAX_PER_SENDER { continue; }
            *c += 1;
        }
        if let Some(p) = preferred_training_path(conn, id)? {
            out.push((id, PathBuf::from(p)));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::index::index_maildir;
    use crate::db::schema::open_writer;
    use crate::model::MailConfig;

    #[test]
    fn retrain_is_idempotent_moves_counts_and_keeps_auto_train_pending() {
        let dir = tempfile::tempdir().expect("tmp");
        let cur = dir.path().join("Inbox/cur");
        std::fs::create_dir_all(&cur).expect("cur");
        std::fs::write(
            cur.join("1000.1:2,S"),
            "Message-ID: <idem1@example.test>\r\nFrom: a@example.test\r\nTo: b@example.test\r\nSubject: Lottery Winner\r\n\r\nClaim prize jackpot immediately.\r\n",
        )
        .expect("write");

        let mut conn = open_writer(&dir.path().join("idx.sqlite")).expect("open");
        let cfg = MailConfig {
            root: dir.path().to_string_lossy().into_owned(),
            readonly: true,
            ..MailConfig::default()
        };
        index_maildir(&mut conn, &cfg, |_, _| {}).expect("index");
        let msg_id: i64 = conn
            .query_row("SELECT id FROM messages WHERE message_id = 'idem1@example.test'", [], |r| r.get(0))
            .expect("id");

        assert!(needs_auto_train(&conn).unwrap());
        assert_eq!(retrain_messages(&mut conn, &[msg_id], SpamClass::Spam).unwrap(), 1);
        assert!(needs_auto_train(&conn).unwrap(), "retrain before initial train must not disable auto-train");
        assert_eq!(load_corpus_counts(&conn).unwrap(), CorpusCounts { nspam: 1, nham: 0 });
        assert_eq!(retrain_messages(&mut conn, &[msg_id], SpamClass::Spam).unwrap(), 0);

        let tok = |c: &Connection| -> (i64, i64) {
            c.query_row("SELECT spam, ham FROM spam_tokens WHERE token = 'b:jackpot'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("tok")
        };
        assert_eq!(tok(&conn), (1, 0));
        assert_eq!(retrain_messages(&mut conn, &[msg_id], SpamClass::Ham).unwrap(), 1);
        assert_eq!(load_corpus_counts(&conn).unwrap(), CorpusCounts { nspam: 0, nham: 1 });
        assert_eq!(tok(&conn), (0, 1));
        assert_eq!(retrain_messages(&mut conn, &[msg_id], SpamClass::Ham).unwrap(), 0);
        assert_eq!(tok(&conn), (0, 1));
    }
}
