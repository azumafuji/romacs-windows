//! Requests that show why mail matched: `hits` (a list row's hit line),
//! `filter` (a thread narrowed by words as they are typed), `addresses`
//! (people for `from:`/`to:`), and a `tree`'s query matches.  What they
//! keep between requests: the last threads' words and the address book.

use super::{Client, SharedState, TREE_PAYLOAD, clock, limit, req_i64, req_str};
use crate::db::addresses::Book;
use crate::db::hits::{thread_hits, thread_matches};
use crate::db::schema::open_reader;
use crate::db::thread_text::{self, ThreadText};
use crate::db::tree::{Files, fit_reply, thread_tree};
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

    /// `thread`'s words, read now unless kept and its messages unchanged.
    pub(super) fn thread_words(&self, conn: &Connection, thread: i64) -> Result<Arc<ThreadText>, MailError> {
        let ids = thread_text::thread_ids(conn, thread)?;
        let kept = self.texts.lock().ok().and_then(|texts| {
            texts.iter().find(|t| t.thread == thread && t.ids == ids).cloned()
        });
        if let Some(text) = kept {
            return Ok(text);
        }
        let text = Arc::new(thread_text::load(conn, thread)?);
        if let Ok(mut texts) = self.texts.lock() {
            texts.retain(|t| t.thread != thread);
            texts.insert(0, Arc::clone(&text));
            texts.truncate(KEPT_THREADS);
        }
        Ok(text)
    }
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
    let expr = parse_query(req_str(params, "query")?)?;
    let threads = ids(params, "threads")?;
    let conn = open_reader(&shared.paths.index_path)?;
    let hits = thread_hits(&shared.fast_index, &conn, &expr, clock(params), &threads)?;
    Ok(json!({ "hits": hits }))
}

/// Rows come from the index. The client reads their files only after replying.
pub(super) fn tree(params: &Value, client: &Client) -> Result<(i64, Value, Files), MailError> {
    let thread = req_i64(params, "thread")?;
    client.with_reader(|conn| {
        let mut tree = thread_tree(conn, thread)?;
        let query = params["query"].as_str().filter(|q| !q.trim().is_empty());
        let found = if let Some(query) = query {
            let expr = parse_query(query)?;
            let ids: Vec<_> = tree.rows.iter().map(|row| row.id).collect();
            let index = client.shared.fast_index.read()
                .map_err(|_| MailError::Internal("index lock poisoned".into()))?;
            let matches = thread_matches(&index, conn, &expr, clock(params), &ids)?;
            drop(index);
            Some((matches, expr.text_terms()))
        } else {
            None
        };
        // Leave room for the reply envelope and matches.
        let budget = TREE_PAYLOAD - tree.rows.len() * 12;
        let truncated = fit_reply(&mut tree.rows, budget);
        tree.files.truncate(tree.rows.len());
        let mut result = json!({ "rows": tree.rows, "truncated": truncated });
        if let Some((matches, terms)) = found {
            result["matches"] = matches.into();
            result["terms"] = terms.into();
        }
        Ok((thread, result, tree.files))
    })
}

/// `filter {thread, words}`: the thread's messages holding every word.
pub(super) fn handle_filter(params: &Value, shared: &SharedState) -> Result<Value, MailError> {
    let thread = req_i64(params, "thread")?;
    let words: Vec<String> = params
        .get("words")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let conn = open_reader(&shared.paths.index_path)?;
    let text = shared.find.thread_words(&conn, thread)?;
    Ok(json!({ "thread": thread, "matches": thread_text::filter(&text, &words) }))
}

/// `addresses {text, limit?}`: the most used people whose name or address holds `text`.
pub(super) fn handle_addresses(params: &Value, shared: &SharedState) -> Value {
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let limit = limit(params).unwrap_or(MAX_ADDRESSES).min(MAX_ADDRESSES);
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
