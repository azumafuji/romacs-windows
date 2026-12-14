//! The index's non-text facts in memory, by message id: thread, excluded
//! tags, date, and a set of messages per tag and per folder; and each
//! thread's newest date.  Every predicate but full text is a set
//! operation here (`query::eval`), never a read of `messages`, whose wide
//! rows make random reads the cost of a composite query.

use crate::db::bitset::Bitset;
use crate::model::MailError;
use rusqlite::Connection;
use rustc_hash::{FxHashMap, FxHashSet};

/// In-memory lookup tables indexed by integer `messages.id` and `threads.id`.
#[derive(Debug, Default)]
pub struct FastIndex {
    msg_thread: Vec<u32>,
    msg_excl: Vec<u8>,
    msg_date: Vec<i64>,
    live: Bitset,
    tags: FxHashMap<String, Bitset>,
    folders: FxHashMap<String, Bitset>,
    thread_newest: Vec<i64>,
}

impl FastIndex {
    /// Load every table from `SQLite`.
    ///
    /// # Errors
    /// Returns `MailError::Db` on `SQLite` failure.
    pub fn load(conn: &Connection) -> Result<Self, MailError> {
        let mut fi = Self::default();
        {
            let mut stmt = conn.prepare("SELECT id, thread_id, excluded_mask, date FROM messages")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                fi.set_message(row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            }
        }
        {
            let mut stmt = conn.prepare("SELECT message_id, tag FROM tags")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                insert_named(&mut fi.tags, &row.get::<_, String>(1)?, row.get(0)?);
            }
        }
        {
            let mut stmt = conn.prepare("SELECT message_id, folder FROM files")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                insert_named(&mut fi.folders, &row.get::<_, String>(1)?, row.get(0)?);
            }
        }
        let mut stmt = conn.prepare("SELECT id, newest FROM threads")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            fi.set_newest(row.get(0)?, row.get(1)?);
        }
        Ok(fi)
    }

    fn set_message(&mut self, id: i64, thread: i64, excl: i64, date: i64) {
        let Ok(i) = usize::try_from(id) else { return };
        if i >= self.msg_thread.len() {
            self.msg_thread.resize(i + 1, 0);
            self.msg_excl.resize(i + 1, 0);
            self.msg_date.resize(i + 1, 0);
        }
        self.msg_thread[i] = u32::try_from(thread).unwrap_or(0);
        self.msg_excl[i] = u8::try_from(excl).unwrap_or(0);
        self.msg_date[i] = date;
        self.live.insert(i);
    }

    fn set_newest(&mut self, thread: i64, newest: i64) {
        let Ok(t) = usize::try_from(thread) else { return };
        if t >= self.thread_newest.len() {
            self.thread_newest.resize(t + 1, i64::MIN);
        }
        self.thread_newest[t] = newest;
    }

    /// Read again every message of `thread_ids` and those threads' newest
    /// dates: what tagging, sync or a sent copy changed.  A message that
    /// left one of them (deleted, rethreaded) is forgotten first.
    ///
    /// # Errors
    /// Returns `MailError::Db` on `SQLite` failure.
    pub fn refresh_threads(&mut self, conn: &Connection, thread_ids: &[i64]) -> Result<(), MailError> {
        let wanted: FxHashSet<u32> = thread_ids.iter().filter_map(|&t| u32::try_from(t).ok()).collect();
        let stale: Vec<usize> = self.live.iter().filter(|&i| wanted.contains(&self.msg_thread[i])).collect();
        for &i in &stale {
            self.live.remove(i);
            for set in self.tags.values_mut().chain(self.folders.values_mut()) {
                set.remove(i);
            }
        }
        let mut msgs = conn.prepare_cached(
            "SELECT id, thread_id, excluded_mask, date FROM messages WHERE thread_id = ?1",
        )?;
        let mut tags = conn.prepare_cached(
            "SELECT t.message_id, t.tag FROM tags t JOIN messages m ON m.id = t.message_id WHERE m.thread_id = ?1",
        )?;
        let mut files = conn.prepare_cached(
            "SELECT f.message_id, f.folder FROM files f JOIN messages m ON m.id = f.message_id WHERE m.thread_id = ?1",
        )?;
        let mut newest = conn.prepare_cached("SELECT newest FROM threads WHERE id = ?1")?;
        for &tid in thread_ids {
            let mut rows = msgs.query([tid])?;
            while let Some(row) = rows.next()? {
                self.set_message(row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            }
            let mut rows = tags.query([tid])?;
            while let Some(row) = rows.next()? {
                insert_named(&mut self.tags, &row.get::<_, String>(1)?, row.get(0)?);
            }
            let mut rows = files.query([tid])?;
            while let Some(row) = rows.next()? {
                insert_named(&mut self.folders, &row.get::<_, String>(1)?, row.get(0)?);
            }
            let n = newest.query_row([tid], |r| r.get::<_, i64>(0)).unwrap_or(i64::MIN);
            self.set_newest(tid, n);
        }
        Ok(())
    }

    /// Every message there is.
    #[must_use]
    pub fn all(&self) -> Bitset {
        self.live.clone()
    }

    /// The messages tagged `tag`.
    #[must_use]
    pub fn tagged(&self, tag: &str) -> Bitset {
        self.tags.get(tag).cloned().unwrap_or_default()
    }

    /// Whether message `id` is tagged `tag`.
    #[must_use]
    pub fn has_tag(&self, id: usize, tag: &str) -> bool {
        self.tags.get(tag).is_some_and(|s| s.contains(id))
    }

    /// The messages with a file in `folder`.
    #[must_use]
    pub fn in_folder(&self, folder: &str) -> Bitset {
        self.folders.get(folder).cloned().unwrap_or_default()
    }

    /// Whether message `id` has a file in `folder`.
    #[must_use]
    pub fn has_folder(&self, id: usize, folder: &str) -> bool {
        self.folders.get(folder).is_some_and(|s| s.contains(id))
    }

    /// The messages dated within `start..=end`, either end open.
    #[must_use]
    pub fn dated(&self, start: Option<i64>, end: Option<i64>) -> Bitset {
        self.live.iter().filter(|&i| self.date_within(i, start, end)).collect()
    }

    /// Whether message `id`'s date lies within `start..=end`.
    #[must_use]
    pub fn date_within(&self, id: usize, start: Option<i64>, end: Option<i64>) -> bool {
        let date = self.msg_date.get(id).copied().unwrap_or(i64::MIN);
        start.is_none_or(|s| date >= s) && end.is_none_or(|e| date <= e)
    }

    /// The messages of thread `thread`.
    #[must_use]
    pub fn in_thread(&self, thread: i64) -> Bitset {
        let Ok(t) = u32::try_from(thread) else { return Bitset::default() };
        self.live.iter().filter(|&i| self.msg_thread[i] == t).collect()
    }

    /// Message `id`'s thread, or 0 when unknown.
    #[must_use]
    pub fn thread_of(&self, id: usize) -> i64 {
        i64::from(self.msg_thread.get(id).copied().unwrap_or(0))
    }

    /// The messages that carry one of the excluded tags in `mask`.
    #[must_use]
    pub fn excluded(&self, mask: u8) -> Bitset {
        self.live.iter().filter(|&i| self.msg_excl[i] & mask != 0).collect()
    }

    /// Whether message `id` carries one of the excluded tags in `mask`.
    #[must_use]
    pub fn is_excluded(&self, id: usize, mask: u8) -> bool {
        self.msg_excl.get(id).is_some_and(|e| e & mask != 0)
    }

    /// The threads of `messages`, as (newest, thread) newest first then by
    /// id, at most `limit` of them; and how many threads there are.
    #[must_use]
    pub fn newest_threads(&self, messages: &Bitset, limit: Option<usize>) -> (Vec<(i64, i64)>, usize) {
        let threads = self.threads_of(messages);
        let mut pairs: Vec<(i64, i64)> =
            threads.iter().map(|t| (self.thread_newest[t], i64::try_from(t).unwrap_or(0))).collect();
        let total = pairs.len();
        let order = |a: &(i64, i64), b: &(i64, i64)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
        if let Some(n) = limit.filter(|&n| n < total) {
            pairs.select_nth_unstable_by(n, order);
            pairs.truncate(n);
        }
        pairs.sort_unstable_by(order);
        (pairs, total)
    }

    /// The threads `messages` are in.
    #[must_use]
    pub fn threads_of(&self, messages: &Bitset) -> Bitset {
        messages
            .iter()
            .filter_map(|i| self.msg_thread.get(i).map(|&t| t as usize))
            .filter(|&t| t > 0 && self.thread_newest.get(t).is_some_and(|&n| n != i64::MIN))
            .collect()
    }
}

fn insert_named(sets: &mut FxHashMap<String, Bitset>, name: &str, id: i64) {
    let Ok(i) = usize::try_from(id) else { return };
    if let Some(set) = sets.get_mut(name) {
        set.insert(i);
    } else {
        let mut set = Bitset::default();
        set.insert(i);
        sets.insert(name.to_owned(), set);
    }
}
