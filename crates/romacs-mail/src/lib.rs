//! `romacs-mail`: built-in mail indexer, search engine, and NDJSON service for Romacs.
#![forbid(unsafe_code)]

pub mod client;
pub mod db;
pub mod maildir;
pub mod mime;
pub mod model;
pub mod net;
pub mod proto;
pub mod query;
pub mod server;
pub mod spam;
pub mod sync;
pub mod warm;

fn now_unix() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    // HOST(SystemTime::now, pure): timestamp for mail queries and account sync.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
