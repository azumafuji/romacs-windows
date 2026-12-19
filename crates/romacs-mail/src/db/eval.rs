//! A query's messages from the in-memory index (`FastIndex`): full text
//! through FTS5, everything else as sets in memory.  Two shapes: every
//! matching message of the index (`matching`, set algebra), or which of a
//! few messages match (`Scoped`, one message at a time, for a thread).

use crate::db::bitset::Bitset;
use crate::db::fast_index::FastIndex;
use crate::model::MailError;
use crate::query::compiler::{compute_excl_mask, try_pure_fts_match};
use crate::query::date::parse_date_range;
use crate::query::parser::{Expr, Term};
use rusqlite::{Connection, OptionalExtension};

/// When a query is evaluated: date terms resolve against it.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// Unix seconds now.
    pub now: i64,
    /// The caller's offset east of UTC, in seconds.
    pub utc_offset: i64,
}

/// Every message `expr` matches; with `exclude`, none tagged `spam`,
/// `deleted` or `muted` unless `expr` names that tag.
///
/// # Errors
/// Returns `MailError::Query` on a bad date, `MailError::Db` on `SQLite` failure.
pub fn matching(fi: &FastIndex, conn: &Connection, expr: &Expr, clock: Clock, exclude: bool) -> Result<Bitset, MailError> {
    let mut set = eval(fi, conn, expr, clock)?;
    if exclude {
        fi.remove_excluded(&mut set, compute_excl_mask(expr));
    }
    Ok(set)
}

fn eval(fi: &FastIndex, conn: &Connection, expr: &Expr, clock: Clock) -> Result<Bitset, MailError> {
    if let Some(fts) = try_pure_fts_match(expr) {
        return fts_messages(conn, &fts);
    }
    match expr {
        Expr::All => Ok(fi.all()),
        Expr::Term(term) => term_messages(fi, conn, term, clock),
        Expr::Not(inner) => {
            let mut all = fi.all();
            subtract_expr(fi, conn, &mut all, inner, clock)?;
            Ok(all)
        }
        Expr::Or(items) => {
            let mut set = Bitset::default();
            for item in items {
                union_expr(fi, conn, &mut set, item, clock)?;
            }
            Ok(set)
        }
        Expr::And(items) => eval_and(fi, conn, items, clock),
    }
}

fn validate_dates(expr: &Expr, clock: Clock) -> Result<(), MailError> {
    match expr {
        Expr::Not(inner) => validate_dates(inner, clock),
        Expr::And(items) | Expr::Or(items) => {
            for item in items {
                validate_dates(item, clock)?;
            }
            Ok(())
        }
        Expr::Term(Term::Date(spec)) => {
            parse_date_range(spec, clock.now, clock.utc_offset)?;
            Ok(())
        }
        Expr::All | Expr::Term(_) => Ok(()),
    }
}

fn positive_cost(fi: &FastIndex, expr: &Expr, clock: Clock) -> Result<usize, MailError> {
    Ok(match expr {
        Expr::All => usize::MAX,
        Expr::Term(Term::Id(_)) => 1,
        Expr::Term(Term::Thread(t)) => fi.thread_len(*t),
        Expr::Term(Term::Tag(tag)) => fi.tag_set(tag).map_or(0, Bitset::count),
        Expr::Term(Term::Folder(folder)) => fi.folder_set(folder).map_or(0, Bitset::count),
        Expr::Term(Term::Date(spec)) => {
            let range = parse_date_range(spec, clock.now, clock.utc_offset)?;
            if range.start.is_none() && range.end.is_none() {
                usize::MAX
            } else {
                fi.dated_slice(range.start, range.end).len()
            }
        }
        Expr::Term(_) => 0,
        Expr::And(_) | Expr::Or(_) | Expr::Not(_) => usize::MAX - 1,
    })
}

fn union_expr(
    fi: &FastIndex,
    conn: &Connection,
    set: &mut Bitset,
    item: &Expr,
    clock: Clock,
) -> Result<(), MailError> {
    match item {
        Expr::Term(Term::Tag(tag)) => {
            if let Some(bits) = fi.tag_set(tag) {
                set.or(bits);
            }
        }
        Expr::Term(Term::Folder(folder)) => {
            if let Some(bits) = fi.folder_set(folder) {
                set.or(bits);
            }
        }
        _ => set.or(&eval(fi, conn, item, clock)?),
    }
    Ok(())
}

fn subtract_expr(
    fi: &FastIndex,
    conn: &Connection,
    set: &mut Bitset,
    inner: &Expr,
    clock: Clock,
) -> Result<(), MailError> {
    match inner {
        Expr::Term(Term::Tag(tag)) => {
            if let Some(bits) = fi.tag_set(tag) {
                set.and_not(bits);
            }
        }
        Expr::Term(Term::Folder(folder)) => {
            if let Some(bits) = fi.folder_set(folder) {
                set.and_not(bits);
            }
        }
        _ => set.and_not(&eval(fi, conn, inner, clock)?),
    }
    Ok(())
}

fn intersect_positive(
    fi: &FastIndex,
    conn: &Connection,
    set: &mut Bitset,
    item: &Expr,
    clock: Clock,
) -> Result<(), MailError> {
    match item {
        Expr::All => {}
        Expr::Term(Term::Tag(tag)) => match fi.tag_set(tag) {
            Some(bits) => set.and(bits),
            None => *set = Bitset::default(),
        },
        Expr::Term(Term::Folder(folder)) => match fi.folder_set(folder) {
            Some(bits) => set.and(bits),
            None => *set = Bitset::default(),
        },
        Expr::Term(Term::Date(spec)) => {
            let range = parse_date_range(spec, clock.now, clock.utc_offset)?;
            if range.start.is_none() && range.end.is_none() {
                return Ok(());
            }
            let slice = fi.dated_slice(range.start, range.end);
            if slice.len() > set.count().saturating_mul(2) {
                *set = set
                    .iter()
                    .filter(|&id| fi.date_within(id, range.start, range.end))
                    .collect();
            } else {
                let mut next = Bitset::default();
                for &(_, id) in slice.iter().rev() {
                    if set.contains(id as usize) {
                        next.insert(id as usize);
                    }
                }
                *set = next;
            }
        }
        _ => set.and(&eval(fi, conn, item, clock)?),
    }
    Ok(())
}

struct BestPositive {
    idx: usize,
    cost: usize,
    date: Option<(Option<i64>, Option<i64>)>,
}

fn eval_first_positive(
    fi: &FastIndex,
    conn: &Connection,
    items: &[Expr],
    clock: Clock,
) -> Result<Option<(Bitset, usize)>, MailError> {
    let mut best: Option<BestPositive> = None;
    let mut pos_count = 0usize;
    let mut only_idx = 0usize;
    for (idx, item) in items.iter().enumerate() {
        if !matches!(item, Expr::Not(_)) {
            pos_count += 1;
            only_idx = idx;
        }
    }
    if pos_count == 0 {
        return Ok(None);
    }
    if pos_count == 1 {
        return Ok(Some((eval(fi, conn, &items[only_idx], clock)?, only_idx)));
    }
    for (idx, item) in items.iter().enumerate() {
        if matches!(item, Expr::Not(_)) {
            continue;
        }
        let (cost, parsed_date) = match item {
            Expr::Term(Term::Date(spec)) => {
                let r = parse_date_range(spec, clock.now, clock.utc_offset)?;
                let c = if r.start.is_none() && r.end.is_none() {
                    usize::MAX
                } else {
                    fi.dated_slice(r.start, r.end).len()
                };
                (c, Some((r.start, r.end)))
            }
            _ => (positive_cost(fi, item, clock)?, None),
        };
        if best.as_ref().is_none_or(|b| cost < b.cost) {
            best = Some(BestPositive { idx, cost, date: parsed_date });
        }
    }
    let Some(best) = best else {
        return Ok(None);
    };
    let set = match best.date {
        Some((s, e)) => fi.dated(s, e),
        None => eval(fi, conn, &items[best.idx], clock)?,
    };
    Ok(Some((set, best.idx)))
}

/// The text terms of an `and` go to FTS5 as one `MATCH`; a `not` item
/// removes its messages instead of adding its complement.
fn eval_and(fi: &FastIndex, conn: &Connection, items: &[Expr], clock: Clock) -> Result<Bitset, MailError> {
    let has_fts = items.iter().any(|e| try_pure_fts_match(e).is_some());
    let (mut set, skip_idx) = if has_fts {
        let fts: Vec<String> = items
            .iter()
            .filter_map(try_pure_fts_match)
            .map(|m| format!("({m})"))
            .collect();
        (fts_messages(conn, &fts.join(" AND "))?, None)
    } else if let Some((s, idx)) = eval_first_positive(fi, conn, items, clock)? {
        (s, Some(idx))
    } else {
        (fi.all(), None)
    };
    for (idx, item) in items.iter().enumerate() {
        if skip_idx == Some(idx) || (has_fts && try_pure_fts_match(item).is_some()) {
            continue;
        }
        if matches!(item, Expr::Not(_)) {
            continue;
        }
        if set.count() == 0 {
            validate_dates(item, clock)?;
            continue;
        }
        intersect_positive(fi, conn, &mut set, item, clock)?;
    }
    for item in items {
        let Expr::Not(inner) = item else { continue };
        if set.count() == 0 {
            validate_dates(inner, clock)?;
            continue;
        }
        subtract_expr(fi, conn, &mut set, inner, clock)?;
    }
    Ok(set)
}

fn term_messages(fi: &FastIndex, conn: &Connection, term: &Term, clock: Clock) -> Result<Bitset, MailError> {
    Ok(match term {
        Term::Tag(tag) => fi.tagged(tag),
        Term::Folder(folder) => fi.in_folder(folder),
        Term::Thread(thread) => fi.in_thread(*thread),
        Term::Date(spec) => {
            let range = parse_date_range(spec, clock.now, clock.utc_offset)?;
            fi.dated(range.start, range.end)
        }
        Term::Id(mid) => message_by_id(conn, mid)?.into_iter().collect(),
        // A text term with no word in it finds nothing.
        Term::From(_) | Term::To(_) | Term::Subject(_) | Term::Text(_) | Term::Phrase(_) => Bitset::default(),
    })
}

fn fts_messages(conn: &Connection, fts: &str) -> Result<Bitset, MailError> {
    let mut stmt = conn.prepare_cached("SELECT rowid FROM fts WHERE fts MATCH ?1")?;
    let mut rows = stmt.query([fts])?;
    let mut set = Bitset::default();
    while let Some(row) = rows.next()? {
        if let Ok(id) = usize::try_from(row.get::<_, i64>(0)?) {
            set.insert(id);
        }
    }
    Ok(set)
}

fn message_by_id(conn: &Connection, mid: &str) -> Result<Option<usize>, MailError> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM messages WHERE message_id = ?1", [mid], |r| r.get(0))
        .optional()?;
    Ok(id.and_then(|i| usize::try_from(i).ok()))
}

/// Which of a few messages a query matches, each asked alone: full text
/// with the message's rowid, so FTS5 seeks it instead of listing every
/// match in the index (`emacs` has 560K).
pub struct Scoped<'a> {
    fi: &'a FastIndex,
    conn: &'a Connection,
    expr: &'a Expr,
    clock: Clock,
    excl_mask: u8,
}

impl<'a> Scoped<'a> {
    /// Ask about `expr`, excluding as `matching` does with `exclude`.
    #[must_use]
    pub fn new(fi: &'a FastIndex, conn: &'a Connection, expr: &'a Expr, clock: Clock, exclude: bool) -> Self {
        let excl_mask = if exclude { compute_excl_mask(expr) } else { 0 };
        Self { fi, conn, expr, clock, excl_mask }
    }

    /// Whether message `id` matches.
    ///
    /// # Errors
    /// Returns `MailError::Query` on a bad date, `MailError::Db` on `SQLite` failure.
    pub fn matches(&self, id: i64) -> Result<bool, MailError> {
        let Ok(i) = usize::try_from(id) else { return Ok(false) };
        if self.fi.is_excluded(i, self.excl_mask) {
            return Ok(false);
        }
        self.test(self.expr, id, i)
    }

    fn test(&self, expr: &Expr, id: i64, i: usize) -> Result<bool, MailError> {
        if let Some(fts) = try_pure_fts_match(expr) {
            return self.fts_has(&fts, id);
        }
        Ok(match expr {
            Expr::All => true,
            Expr::Not(inner) => !self.test(inner, id, i)?,
            Expr::Or(items) => {
                for item in items {
                    if self.test(item, id, i)? {
                        return Ok(true);
                    }
                }
                false
            }
            Expr::And(items) => {
                for item in items {
                    if !self.test(item, id, i)? {
                        return Ok(false);
                    }
                }
                true
            }
            Expr::Term(term) => self.term_has(term, i)?,
        })
    }

    fn term_has(&self, term: &Term, i: usize) -> Result<bool, MailError> {
        Ok(match term {
            Term::Tag(tag) => self.fi.has_tag(i, tag),
            Term::Folder(folder) => self.fi.has_folder(i, folder),
            Term::Thread(thread) => self.fi.thread_of(i) == *thread,
            Term::Date(spec) => {
                let range = parse_date_range(spec, self.clock.now, self.clock.utc_offset)?;
                self.fi.date_within(i, range.start, range.end)
            }
            Term::Id(mid) => message_by_id(self.conn, mid)? == Some(i),
            Term::From(_) | Term::To(_) | Term::Subject(_) | Term::Text(_) | Term::Phrase(_) => false,
        })
    }

    fn fts_has(&self, fts: &str, id: i64) -> Result<bool, MailError> {
        let mut stmt = self.conn.prepare_cached("SELECT 1 FROM fts WHERE fts MATCH ?1 AND rowid = ?2")?;
        Ok(stmt.exists(rusqlite::params![fts, id])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::parser::parse_query;

    fn seed_db() -> (Connection, FastIndex) {
        let conn = Connection::open_in_memory().expect("sqlite");
        conn.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, thread_id INTEGER, excluded_mask INTEGER, date INTEGER, message_id TEXT);
             CREATE TABLE tags (message_id INTEGER, tag TEXT);
             CREATE TABLE files (message_id INTEGER, folder TEXT);
             CREATE TABLE threads (id INTEGER PRIMARY KEY, newest INTEGER);
             INSERT INTO threads VALUES (1, 1700001000), (2, 1700002000), (3, 1700003000);
             INSERT INTO messages VALUES
               (1, 1, 0, 1700001000, 'm1'),
               (2, 1, 1, 1700001500, 'm2'),
               (3, 2, 0, 1700002000, 'm3'),
               (4, 3, 0, 1700003000, 'm4');
             INSERT INTO tags VALUES
               (1, 'inbox'), (1, 'unread'),
               (2, 'inbox'), (2, 'spam'),
               (3, 'inbox'), (3, 'rare'),
               (4, 'archive');
             INSERT INTO files VALUES
               (1, 'INBOX'), (2, 'INBOX'), (3, 'INBOX'), (4, 'Archive');",
        )
        .expect("seed");
        let fi = FastIndex::load(&conn).expect("load");
        (conn, fi)
    }

    #[test]
    fn eval_and_or_not_and_error_validation() {
        let (conn, fi) = seed_db();
        // 2023-11-14T00:00:00Z = 1699920000, 2023-11-15 = 1700006400, 2023-11-16 = 1700092800
        let clock = Clock { now: 1_700_050_000, utc_offset: 0 };

        let q = parse_query("tag:inbox and date:2023-11-14..2023-11-15").expect("parse");
        let got: Vec<usize> = matching(&fi, &conn, &q, clock, true).expect("eval").iter().collect();
        assert_eq!(got, vec![1, 3]);
        let got_unexcl: Vec<usize> = matching(&fi, &conn, &q, clock, false).expect("eval").iter().collect();
        assert_eq!(got_unexcl, vec![1, 2, 3]);

        // Narrow tag + wide date
        let q = parse_query("tag:rare and date:2020-01-01..2030-01-01").expect("parse");
        assert_eq!(matching(&fi, &conn, &q, clock, true).expect("eval").iter().collect::<Vec<_>>(), vec![3]);

        // Negation + OR without cloning all unnecessarily
        let q = parse_query("(tag:inbox or tag:archive) and not tag:unread").expect("parse");
        assert_eq!(matching(&fi, &conn, &q, clock, true).expect("eval").iter().collect::<Vec<_>>(), vec![3, 4]);

        // Empty tag AND bad date must still report MailError::Query
        let bad = parse_query("tag:nonexistent and date:not-a-date").expect("parse");
        assert!(matches!(matching(&fi, &conn, &bad, clock, true), Err(MailError::Query(_))));
        let bad_neg = parse_query("tag:nonexistent and not date:not-a-date").expect("parse");
        assert!(matches!(matching(&fi, &conn, &bad_neg, clock, true), Err(MailError::Query(_))));
    }
}
