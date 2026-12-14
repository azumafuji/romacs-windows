//! Reading message files: a file's head, and many files at once, as a
//! cold page cache waits on the disk once per file.

use crate::maildir::{MaildirSubdir, is_archive_export_folder};
use crate::model::MailError;
use rusqlite::{Connection, params};
use rustc_hash::{FxHashMap, FxHashSet};
use std::io::Read;
use std::path::Path;

/// Threads reading files at once.
const READERS: usize = 16;

/// The first `max` bytes of the file at `path`; empty when it cannot be read.
#[must_use]
pub fn head(path: &str, max: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(4096);
    if path.is_empty() || std::fs::File::open(path).and_then(|f| f.take(max).read_to_end(&mut out)).is_err() {
        out.clear();
    }
    out
}

/// Return true if every indexed file of `msg_id` lives in a standalone
/// top-level `*-archive` export folder.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn only_in_archive_export_folders(conn: &Connection, msg_id: i64) -> Result<bool, MailError> {
    let mut stmt = conn.prepare_cached("SELECT folder FROM files WHERE message_id = ?1")?;
    let folders = stmt
        .query_map([msg_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(!folders.is_empty() && folders.iter().all(|f| is_archive_export_folder(f)))
}

/// Return true when `msg_id` has managed copies, all in `Spam` or `Junk`.
/// Standalone archive exports do not participate in server-side moves.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn only_in_spam_folders(conn: &Connection, msg_id: i64) -> Result<bool, MailError> {
    let mut stmt = conn.prepare_cached("SELECT folder FROM files WHERE message_id = ?1")?;
    let mut found = false;
    let mut rows = stmt.query([msg_id])?;
    while let Some(row) = rows.next()? {
        let folder: String = row.get(0)?;
        if is_archive_export_folder(&folder) {
            continue;
        }
        let leaf = folder.rsplit('/').next().unwrap_or(&folder);
        if !leaf.eq_ignore_ascii_case("spam") && !leaf.eq_ignore_ascii_case("junk") {
            return Ok(false);
        }
        found = true;
    }
    Ok(found)
}

/// Load saved Maildir subdirectory mtimes from `dirs`.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn load_dir_mtimes(conn: &Connection) -> Result<FxHashMap<String, (i64, i64)>, MailError> {
    let mut map = FxHashMap::default();
    let mut stmt = conn.prepare("SELECT path, mtime_sec, mtime_nsec FROM dirs")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        map.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
    }
    Ok(map)
}

/// Persist discovered Maildir subdirectory mtimes into `dirs`.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn save_dir_mtimes(conn: &mut Connection, subdirs: &[MaildirSubdir]) -> Result<(), MailError> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO dirs (path, mtime_sec, mtime_nsec) VALUES (?1, ?2, ?3)",
        )?;
        for sub in subdirs {
            stmt.execute(params![
                sub.dir_path.to_string_lossy().as_ref(),
                sub.mtime_sec,
                sub.mtime_nsec
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Load indexed file paths directly inside Maildir subdirectory `dir`.
///
/// # Errors
/// Returns `MailError::Db` on `SQLite` failure.
pub fn load_files_in_dir(conn: &Connection, dir: &Path) -> Result<FxHashSet<String>, MailError> {
    let prefix = format!("{}/", dir.to_string_lossy());
    let upper = format!("{}0", &prefix[..prefix.len() - 1]);
    let mut stmt = conn.prepare("SELECT path FROM files WHERE path >= ?1 AND path < ?2")?;
    let rows = stmt.query_map(params![prefix, upper], |r| r.get::<_, String>(0))?;
    let mut set = FxHashSet::default();
    for r in rows {
        set.insert(r?);
    }
    Ok(set)
}

/// The id notmuch gives a message without a Message-ID: the SHA-1 of the file.
/// Stable across flag renames, and it matches a notmuch dump.
#[must_use]
pub fn content_message_id(bytes: &[u8]) -> String {
    use sha1::Digest;
    let mut id = String::with_capacity(13 + 40);
    id.push_str("notmuch-sha1-");
    data_encoding::HEXLOWER.encode_append(&sha1::Sha1::digest(bytes), &mut id);
    id
}

/// `f` over `items` on up to `READERS` threads, results in order.
pub fn par_map<T: Sync, R: Send + Default + Clone>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let per = items.len().div_ceil(READERS).max(1);
    std::thread::scope(|scope| {
        let chunks: Vec<_> = items
            .chunks(per)
            .map(|chunk| (chunk.len(), scope.spawn(|| chunk.iter().map(&f).collect::<Vec<R>>())))
            .collect();
        chunks
            .into_iter()
            .flat_map(|(len, h)| h.join().unwrap_or_else(|_| vec![R::default(); len]))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn content_message_id_matches_notmuch() {
        assert_eq!(
            super::content_message_id(b"abc"),
            "notmuch-sha1-a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
}
