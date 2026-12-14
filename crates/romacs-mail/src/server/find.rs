//! Requests that show why mail matched: `hits` (a list row's hit line),
//! `filter` (a thread narrowed by words as they are typed), `addresses`
//! (people for `from:`/`to:`), and a `tree`'s query matches.  What they
//! keep between requests: the last threads' words and the address book.

use super::{SharedState, now_unix};
use crate::db::addresses::Book;
use crate::db::eval::Clock;
use crate::db::hits::{thread_hits, thread_matches};
use crate::db::schema::open_reader;
use crate::db::thread_text::{self, ThreadText};
use crate::model::MailError;
use crate::query::parser::parse_query;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Threads whose words are kept for `filter`.
const KEPT_THREADS: usize = 4;

/// Most people an `addresses` reply holds.
const MAX_ADDRESSES: usize = 50;

/// What the find requests keep.
#[derive(Default)]
pub(super) struct FindState {
    texts: Mutex<Vec<Arc<ThreadText>>>,
    book: Arc<RwLock<Option<Arc<Book>>>>,
    /// Whether a book is being read, one at a time, and whether new
    /// people came while it was, so it is read once more.
    reading_book: Arc<Mutex<BookRead>>,
}

#[derive(Default)]
struct BookRead {
    reading: bool,
    again: bool,
}

impl FindState {
    /// Read the address book anew in the background, from the index at
    /// `index`: new people came.  Lookups answer from the book there is
    /// until the new one replaces it; asked during a read, the book is
    /// read once more after it.
    pub(super) fn refresh_book(&self, index: &Path) {
        {
            let mut state = self.reading_book.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.reading {
                state.again = true;
                return;
            }
            state.reading = true;
        }
        let (slot, state, index) = (Arc::clone(&self.book), Arc::clone(&self.reading_book), PathBuf::from(index));
        std::thread::spawn(move || {
            loop {
                if let Ok(book) = open_reader(&index).and_then(|conn| Book::load(&conn))
                    && let Ok(mut kept) = slot.write()
                {
                    *kept = Some(Arc::new(book));
                }
                let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !std::mem::take(&mut state.again) {
                    state.reading = false;
                    return;
                }
            }
        });
    }
}

fn clock(params: &Value) -> Clock {
    Clock { now: now_unix(), utc_offset: params.get("utc_offset").and_then(Value::as_i64).unwrap_or(0) }
}

fn ids(params: &Value, key: &str) -> Result<Vec<i64>, MailError> {
    params
        .get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .ok_or_else(|| MailError::Invalid(format!("missing or invalid '{key}'")))
}

/// `hits {query, threads, utc_offset?}`: each thread's newest matching
/// message and its hit line.
pub(super) fn handle_hits(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let expr = parse_query(super::req_str(params, "query")?)?;
    let threads = ids(params, "threads")?;
    let conn = open_reader(&shared.paths.index_path)?;
    let hits = thread_hits(&shared.fast_index, &conn, &expr, clock(params), &threads)?;
    Ok(json!({ "hits": hits }))
}

/// The `tree` reply's `matches` and `terms` for `params`' `query`, if any.
pub(super) fn tree_query(params: &Value, conn: &Connection, ids: &[i64], shared: &SharedState) -> Result<Option<Value>, MailError> {
    let Some(query) = params.get("query").and_then(Value::as_str).filter(|q| !q.trim().is_empty()) else {
        return Ok(None);
    };
    let expr = parse_query(query)?;
    let fi = shared.fast_index.read().map_err(|_| MailError::Internal("index lock poisoned".into()))?;
    let matches = thread_matches(&fi, conn, &expr, clock(params), ids)?;
    Ok(Some(json!({ "matches": matches, "terms": expr.text_terms() })))
}

/// `filter {thread, words}`: the thread's messages holding every word.
pub(super) fn handle_filter(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let thread = super::req_i64(params, "thread")?;
    let words: Vec<String> = params
        .get("words")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let conn = open_reader(&shared.paths.index_path)?;
    let text = thread_words(&conn, thread, shared)?;
    Ok(json!({ "thread": thread, "matches": thread_text::filter(&text, &words) }))
}

/// `thread`'s words, read now unless kept and its messages unchanged.
pub(super) fn thread_words(conn: &Connection, thread: i64, shared: &SharedState) -> Result<Arc<ThreadText>, MailError> {
    let ids = thread_text::thread_ids(conn, thread)?;
    let kept = shared.find.texts.lock().ok().and_then(|texts| {
        texts.iter().find(|t| t.thread == thread && t.ids == ids).cloned()
    });
    if let Some(text) = kept {
        return Ok(text);
    }
    let text = Arc::new(thread_text::load(conn, thread)?);
    if let Ok(mut texts) = shared.find.texts.lock() {
        texts.retain(|t| t.thread != thread);
        texts.insert(0, Arc::clone(&text));
        texts.truncate(KEPT_THREADS);
    }
    Ok(text)
}

/// `addresses {text, limit?}`: the most used people whose name or address holds `text`.
pub(super) fn handle_addresses(params: &Value, shared: &SharedState) -> Value {
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(MAX_ADDRESSES)
        .min(MAX_ADDRESSES);
    // Never read on a client's thread: until the book is read, nobody.
    let kept = shared.find.book.read().ok().and_then(|b| b.clone());
    let people = if let Some(book) = kept {
        book.lookup(text, limit)
    } else {
        shared.find.refresh_book(&shared.paths.index_path);
        Vec::new()
    };
    json!({ "addresses": people })
}
