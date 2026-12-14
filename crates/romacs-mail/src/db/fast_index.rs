//! The index's non-text facts in memory, by message id: thread, excluded
//! tags, date, and a set of messages per tag and per folder; and each
//! thread's newest date.  Every predicate but full text is a set
//! operation here (`query::eval`), never a read of `messages`, whose wide
//! rows make random reads the cost of a composite query.

use crate::db::bitset::Bitset;
use crate::model::MailError;
use rusqlite::Connection;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::OnceLock;

/// Interned named bitsets with a reverse per-message membership index so
/// clearing one message touches only its own sets, not every name in the DB.
#[derive(Debug, Default)]
struct NamedSets {
    by_name: FxHashMap<String, u32>,
    sets: Vec<Bitset>,
    msg_members: Vec<Vec<u32>>,
}

impl NamedSets {
    fn insert(&mut self, name: &str, id: i64) {
        let Ok(msg_id) = usize::try_from(id) else { return };
        let set_id = match self.by_name.get(name) {
            Some(&idx) => idx,
            None => {
                let Ok(idx) = u32::try_from(self.sets.len()) else { return };
                self.sets.push(Bitset::default());
                self.by_name.insert(name.to_owned(), idx);
                idx
            }
        };
        let set = &mut self.sets[set_id as usize];
        if set.contains(msg_id) {
            return;
        }
        set.insert(msg_id);
        if msg_id >= self.msg_members.len() {
            self.msg_members.resize_with(msg_id + 1, Vec::new);
        }
        self.msg_members[msg_id].push(set_id);
    }

    fn clear_message(&mut self, msg_id: usize) {
        let Some(members) = self.msg_members.get_mut(msg_id) else { return };
        for set_id in members.drain(..) {
            self.sets[set_id as usize].remove(msg_id);
        }
    }

    fn get(&self, name: &str) -> Option<&Bitset> {
        self.by_name.get(name).map(|&idx| &self.sets[idx as usize])
    }

    fn cloned_or_default(&self, name: &str) -> Bitset {
        self.get(name).cloned().unwrap_or_default()
    }

    fn contains(&self, id: usize, name: &str) -> bool {
        self.get(name).is_some_and(|s| s.contains(id))
    }
}

/// In-memory lookup tables indexed by integer `messages.id` and `threads.id`.
#[derive(Debug, Default)]
pub struct FastIndex {
    msg_thread: Vec<u32>,
    msg_excl: Vec<u8>,
    msg_date: Vec<i64>,
    live: Bitset,
    excl_sets: [Bitset; 3],
    by_date: OnceLock<Vec<(i64, u32)>>,
    thread_msgs: Vec<Vec<u32>>,
    tags: NamedSets,
    folders: NamedSets,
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
                fi.tags.insert(&row.get::<_, String>(1)?, row.get(0)?);
            }
        }
        {
            let mut stmt = conn.prepare("SELECT message_id, folder FROM files")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                fi.folders.insert(&row.get::<_, String>(1)?, row.get(0)?);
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
        let Ok(msg_u32) = u32::try_from(i) else { return };
        if i >= self.msg_thread.len() {
            self.msg_thread.resize(i + 1, 0);
            self.msg_excl.resize(i + 1, 0);
            self.msg_date.resize(i + 1, 0);
        }
        let new_t = u32::try_from(thread).unwrap_or(0);
        let new_excl = u8::try_from(excl).unwrap_or(0);
        let was_live = self.live.contains(i);
        let old_t = self.msg_thread[i];
        let old_excl = if was_live { self.msg_excl[i] } else { 0 };
        if was_live && old_t != new_t {
            self.detach_from_thread(old_t as usize, msg_u32);
        }
        self.msg_thread[i] = new_t;
        self.msg_excl[i] = new_excl;
        if old_excl != new_excl {
            self.update_excl_bits(i, old_excl, new_excl);
        }
        self.msg_date[i] = date;
        self.live.insert(i);
        if !was_live || old_t != new_t {
            let t_idx = new_t as usize;
            if t_idx >= self.thread_msgs.len() {
                self.thread_msgs.resize_with(t_idx + 1, Vec::new);
            }
            self.thread_msgs[t_idx].push(msg_u32);
        }
    }

    fn update_excl_bits(&mut self, i: usize, old: u8, new: u8) {
        let diff = old ^ new;
        for bit in 0..3 {
            let flag = 1u8 << bit;
            if diff & flag != 0 {
                if new & flag != 0 {
                    self.excl_sets[bit].insert(i);
                } else {
                    self.excl_sets[bit].remove(i);
                }
            }
        }
    }

    fn detach_from_thread(&mut self, thread: usize, msg_id: u32) {
        let Some(list) = self.thread_msgs.get_mut(thread) else { return };
        if let Some(pos) = list.iter().position(|&m| m == msg_id) {
            list.swap_remove(pos);
        }
    }

    fn clear_stale_threads(&mut self, thread_ids: &[i64]) {
        for &tid in thread_ids {
            let Ok(t) = usize::try_from(tid) else { continue };
            let Some(slot) = self.thread_msgs.get_mut(t) else { continue };
            let stale = std::mem::take(slot);
            for msg_u32 in stale {
                let i = msg_u32 as usize;
                self.live.remove(i);
                let old_excl = self.msg_excl[i];
                if old_excl != 0 {
                    self.update_excl_bits(i, old_excl, 0);
                    self.msg_excl[i] = 0;
                }
                self.msg_thread[i] = 0;
                self.tags.clear_message(i);
                self.folders.clear_message(i);
            }
        }
    }

    fn collect_thread_dates(&self, unique: &[i64]) -> FxHashMap<u32, i64> {
        let mut map = FxHashMap::default();
        for &tid in unique {
            if let Ok(t) = usize::try_from(tid)
                && let Some(slot) = self.thread_msgs.get(t)
            {
                for &m in slot {
                    map.insert(m, self.msg_date[m as usize]);
                }
            }
        }
        map
    }

    fn note_date_change(
        &self,
        removed: &mut FxHashMap<u32, i64>,
        id: i64,
        date: i64,
    ) -> bool {
        let Ok(msg_u32) = u32::try_from(id) else { return false };
        let i = msg_u32 as usize;
        match removed.remove(&msg_u32) {
            Some(old_date) => old_date != date,
            None => !self.live.contains(i) || self.msg_date.get(i).copied() != Some(date),
        }
    }

    fn build_by_date(&self) -> Vec<(i64, u32)> {
        let mut pairs: Vec<(i64, u32)> = self
            .live
            .iter()
            .filter_map(|i| u32::try_from(i).ok().map(|id| (self.msg_date[i], id)))
            .collect();
        pairs.sort_unstable();
        pairs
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
        let unique = unique_threads(thread_ids);
        let cached_dates = self.by_date.take();
        let mut removed_dates = cached_dates.as_ref().map(|_| self.collect_thread_dates(&unique));
        let mut dates_dirty = false;
        self.clear_stale_threads(&unique);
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
        for &tid in &unique {
            let mut rows = msgs.query([tid])?;
            while let Some(row) = rows.next()? {
                let (id, date): (i64, i64) = (row.get(0)?, row.get(3)?);
                if let Some(removed) = removed_dates.as_mut() {
                    dates_dirty |= self.note_date_change(removed, id, date);
                }
                if let Ok(i) = usize::try_from(id)
                    && self.live.contains(i)
                {
                    self.tags.clear_message(i);
                    self.folders.clear_message(i);
                }
                self.set_message(id, row.get(1)?, row.get(2)?, date);
            }
            let mut rows = tags.query([tid])?;
            while let Some(row) = rows.next()? {
                self.tags.insert(&row.get::<_, String>(1)?, row.get(0)?);
            }
            let mut rows = files.query([tid])?;
            while let Some(row) = rows.next()? {
                self.folders.insert(&row.get::<_, String>(1)?, row.get(0)?);
            }
            let n = newest.query_row([tid], |r| r.get::<_, i64>(0)).unwrap_or(i64::MIN);
            self.set_newest(tid, n);
        }
        if !dates_dirty
            && removed_dates.is_none_or(|m| m.is_empty())
            && let Some(cached) = cached_dates
        {
            let _ = self.by_date.set(cached);
        }
        Ok(())
    }

    /// Every message there is.
    #[must_use]
    pub fn all(&self) -> Bitset {
        self.live.clone()
    }

    /// Whether message `id` is live in the index.
    #[must_use]
    pub fn is_live(&self, id: usize) -> bool {
        self.live.contains(id)
    }

    /// The messages tagged `tag`.
    #[must_use]
    pub fn tagged(&self, tag: &str) -> Bitset {
        self.tags.cloned_or_default(tag)
    }

    /// Borrowed bitset of messages tagged `tag`, if any exist.
    #[must_use]
    pub fn tag_set(&self, tag: &str) -> Option<&Bitset> {
        self.tags.get(tag)
    }

    /// Whether message `id` is tagged `tag`.
    #[must_use]
    pub fn has_tag(&self, id: usize, tag: &str) -> bool {
        self.tags.contains(id, tag)
    }

    /// The messages with a file in `folder`.
    #[must_use]
    pub fn in_folder(&self, folder: &str) -> Bitset {
        self.folders.cloned_or_default(folder)
    }

    /// Borrowed bitset of messages with a file in `folder`, if any exist.
    #[must_use]
    pub fn folder_set(&self, folder: &str) -> Option<&Bitset> {
        self.folders.get(folder)
    }

    /// Whether message `id` has a file in `folder`.
    #[must_use]
    pub fn has_folder(&self, id: usize, folder: &str) -> bool {
        self.folders.contains(id, folder)
    }

    /// Sorted `(date, msg_id)` slice of live messages within `start..=end`.
    #[must_use]
    pub fn dated_slice(&self, start: Option<i64>, end: Option<i64>) -> &[(i64, u32)] {
        if let (Some(s), Some(e)) = (start, end)
            && s > e
        {
            return &[];
        }
        let sorted = self.by_date.get_or_init(|| self.build_by_date());
        let lo = start.map_or(0, |s| sorted.partition_point(|&(d, _)| d < s));
        let hi = end.map_or(sorted.len(), |e| sorted.partition_point(|&(d, _)| d <= e));
        if lo >= hi { &[] } else { &sorted[lo..hi] }
    }

    /// The messages dated within `start..=end`, either end open.
    #[must_use]
    pub fn dated(&self, start: Option<i64>, end: Option<i64>) -> Bitset {
        if start.is_none() && end.is_none() {
            return self.live.clone();
        }
        let slice = self.dated_slice(start, end);
        let mut out = Bitset::default();
        for &(_, id) in slice.iter().rev() {
            out.insert(id as usize);
        }
        out
    }

    /// Whether message `id`'s date lies within `start..=end`.
    #[must_use]
    pub fn date_within(&self, id: usize, start: Option<i64>, end: Option<i64>) -> bool {
        let date = self.msg_date.get(id).copied().unwrap_or(i64::MIN);
        start.is_none_or(|s| date >= s) && end.is_none_or(|e| date <= e)
    }

    /// Number of messages in `thread`.
    #[must_use]
    pub fn thread_len(&self, thread: i64) -> usize {
        usize::try_from(thread)
            .ok()
            .and_then(|t| self.thread_msgs.get(t))
            .map_or(0, Vec::len)
    }

    /// The messages of thread `thread`.
    #[must_use]
    pub fn in_thread(&self, thread: i64) -> Bitset {
        let Ok(t) = usize::try_from(thread) else { return Bitset::default() };
        let Some(msgs) = self.thread_msgs.get(t) else { return Bitset::default() };
        msgs.iter().map(|&id| id as usize).collect()
    }

    /// Message `id`'s thread, or 0 when unknown.
    #[must_use]
    pub fn thread_of(&self, id: usize) -> i64 {
        i64::from(self.msg_thread.get(id).copied().unwrap_or(0))
    }

    /// The messages that carry one of the excluded tags in `mask`.
    #[must_use]
    pub fn excluded(&self, mask: u8) -> Bitset {
        if mask == 0 {
            return Bitset::default();
        }
        let mut out = Bitset::default();
        for bit in 0..3 {
            if mask & (1 << bit) != 0 {
                out.or(&self.excl_sets[bit]);
            }
        }
        let extra = mask & !0x7;
        if extra != 0 {
            for i in self.live.iter().filter(|&i| self.msg_excl[i] & extra != 0) {
                out.insert(i);
            }
        }
        out
    }

    /// Remove from `set` every message carrying one of the excluded tags in `mask`.
    pub fn remove_excluded(&self, set: &mut Bitset, mask: u8) {
        if mask == 0 {
            return;
        }
        for bit in 0..3 {
            if mask & (1 << bit) != 0 {
                set.and_not(&self.excl_sets[bit]);
            }
        }
        let extra = mask & !0x7;
        if extra != 0 {
            let rest = self.excluded(extra);
            set.and_not(&rest);
        }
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

fn unique_threads(thread_ids: &[i64]) -> Vec<i64> {
    if thread_ids.len() <= 1 {
        return thread_ids.to_vec();
    }
    let mut seen = FxHashSet::with_capacity_and_hasher(thread_ids.len(), rustc_hash::FxBuildHasher);
    thread_ids.iter().copied().filter(|&t| seen.insert(t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, thread_id INTEGER, excluded_mask INTEGER, date INTEGER);
             CREATE TABLE tags (message_id INTEGER, tag TEXT);
             CREATE TABLE files (message_id INTEGER, folder TEXT);
             CREATE TABLE threads (id INTEGER PRIMARY KEY, newest INTEGER);",
        )
        .expect("schema");
        conn
    }

    #[test]
    fn in_thread_and_refresh_handle_delete_retag_rethread_and_duplicates() {
        let conn = test_conn();
        conn.execute_batch(
            "INSERT INTO threads VALUES (1, 100), (2, 200);
             INSERT INTO messages VALUES (10, 1, 0, 100), (11, 1, 0, 90), (20, 2, 0, 200);
             INSERT INTO tags VALUES (10, 'inbox'), (10, 'unread'), (11, 'inbox'), (20, 'work');
             INSERT INTO files VALUES (10, 'INBOX'), (11, 'INBOX'), (20, 'Archive');",
        )
        .expect("seed");
        let mut fi = FastIndex::load(&conn).expect("load");
        assert_eq!(fi.in_thread(1).iter().collect::<Vec<_>>(), [10, 11]);
        assert_eq!(fi.in_thread(2).iter().collect::<Vec<_>>(), [20]);
        assert_eq!(fi.in_thread(99).count(), 0);
        assert_eq!(fi.in_thread(-1).count(), 0);

        // Delete msg 11, retag msg 10, move msg 20 into thread 1 without refreshing thread 2.
        conn.execute_batch(
            "DELETE FROM messages WHERE id = 11;
             DELETE FROM tags WHERE message_id = 11 OR (message_id = 10 AND tag = 'unread');
             DELETE FROM files WHERE message_id = 11;
             UPDATE messages SET thread_id = 1 WHERE id = 20;
             DELETE FROM tags WHERE message_id = 20;
             INSERT INTO tags VALUES (20, 'moved');
             UPDATE threads SET newest = 250 WHERE id = 1;",
        )
        .expect("mutate");
        fi.refresh_threads(&conn, &[1, 1]).expect("refresh");

        assert_eq!(fi.in_thread(1).iter().collect::<Vec<_>>(), [10, 20]);
        assert_eq!(fi.in_thread(2).count(), 0);
        assert!(fi.has_tag(10, "inbox") && !fi.has_tag(10, "unread"));
        assert!(!fi.has_tag(11, "inbox") && !fi.has_folder(11, "INBOX"));
        assert!(fi.has_tag(20, "moved") && !fi.has_tag(20, "work"));
        assert_eq!(fi.all().iter().collect::<Vec<_>>(), [10, 20]);
    }

    #[test]
    fn excluded_and_dated_match_linear_scan_across_mutations() {
        let conn = test_conn();
        conn.execute_batch(
            "INSERT INTO threads VALUES (1, 300), (2, 200), (3, 150);
             INSERT INTO messages VALUES
               (1, 1, 0, 100), (2, 1, 1, 200), (3, 2, 2, 200),
               (4, 2, 4, 300), (5, 3, 5, 150), (6, 3, 3, 50);",
        )
        .expect("seed");
        let mut fi = FastIndex::load(&conn).expect("load");
        let check_all = |fi: &FastIndex| {
            for mask in 0u8..=7 {
                let expected: Bitset = fi.live.iter().filter(|&i| fi.msg_excl[i] & mask != 0).collect();
                assert_eq!(fi.excluded(mask), expected, "excluded({mask})");
                let mut filtered = fi.all();
                fi.remove_excluded(&mut filtered, mask);
                let mut ref_filtered = fi.all();
                ref_filtered.and_not(&expected);
                assert_eq!(filtered, ref_filtered, "remove_excluded({mask})");
            }
            for &(s, e) in &[
                (None, None),
                (Some(100), None),
                (None, Some(200)),
                (Some(100), Some(200)),
                (Some(200), Some(200)),
                (Some(250), Some(150)),
                (Some(i64::MIN), Some(i64::MAX)),
            ] {
                let expected: Bitset = fi.live.iter().filter(|&i| fi.date_within(i, s, e)).collect();
                assert_eq!(fi.dated(s, e), expected, "dated({s:?}, {e:?})");
            }
        };
        check_all(&fi);
        // Tag-only refresh (dates unchanged) keeps by_date warm.
        assert!(fi.by_date.get().is_some());
        conn.execute_batch("UPDATE messages SET excluded_mask = 2 WHERE id = 1;").expect("retag");
        fi.refresh_threads(&conn, &[1]).expect("refresh tag");
        assert!(fi.by_date.get().is_some(), "tag-only refresh must preserve by_date cache");
        check_all(&fi);

        // Date change + delete + insert invalidates by_date and stays exact.
        conn.execute_batch(
            "DELETE FROM messages WHERE id = 6;
             UPDATE messages SET date = 400 WHERE id = 5;
             INSERT INTO messages VALUES (7, 3, 4, 125);",
        )
        .expect("mutate dates");
        fi.refresh_threads(&conn, &[3]).expect("refresh dates");
        assert!(fi.by_date.get().is_none(), "date/live change must invalidate by_date");
        check_all(&fi);
    }
}
