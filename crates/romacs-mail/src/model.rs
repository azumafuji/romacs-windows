//! Core domain types, configuration, protocol payloads, and errors.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum NDJSON line size on the Unix socket (1 MiB).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Bodies larger than this threshold are written to a temp file for `show`.
pub const MAX_INLINE_BODY_BYTES: usize = 256 * 1024;

/// Maximum decoded body text stored in FTS5 per message (256 KiB).
pub const MAX_FTS_BODY_BYTES: usize = 256 * 1024;

/// Default excluded tags unless named in a query.
pub const EXCLUDED_TAGS: [&str; 3] = ["spam", "deleted", "muted"];

/// Bitmask bit for an excluded tag (`spam` = 1, `deleted` = 2, `muted` = 4, other = 0).
#[must_use]
pub fn excluded_tag_bit(tag: &str) -> u8 {
    match tag {
        "spam" => 1,
        "deleted" => 2,
        "muted" => 4,
        _ => 0,
    }
}

/// Compute the combined `excluded_mask` bitmask for a slice of tags.
#[must_use]
pub fn excluded_mask_for_tags<S: AsRef<str>>(tags: &[S]) -> u8 {
    tags.iter()
        .fold(0u8, |acc, t| acc | excluded_tag_bit(t.as_ref()))
}

/// Error type with a stable protocol `kind`.
#[derive(Debug, Error)]
pub enum MailError {
    /// Query parse or compile error (`kind: "query"`).
    #[error("{0}")]
    Query(String),
    /// Requested resource (thread, message, part) does not exist (`kind: "not_found"`).
    #[error("{0}")]
    NotFound(String),
    /// Invalid request arguments (`kind: "invalid"`).
    #[error("{0}")]
    Invalid(String),
    /// Unsupported RPC method (`kind: "unsupported"`).
    #[error("{0}")]
    Unsupported(String),
    /// Recipient blocked by `ROMACS_MAIL_ALLOW_RCPT` (`kind: "refused"`).
    #[error("{0}")]
    Refused(String),
    /// Credential or authentication failure (`kind: "auth"`).
    #[error("{0}")]
    Auth(String),
    /// Network or TLS transport failure (`kind: "network"`).
    #[error("{0}")]
    Network(String),
    /// SMTP protocol rejection (`kind: "smtp"`).
    #[error("{0}")]
    Smtp(String),
    /// Filesystem I/O failure (`kind: "io"`).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// `SQLite` failure (`kind: "db"`).
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    /// JSON serialization/deserialization failure (`kind: "invalid"`).
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Generic internal failure (`kind: "internal"`).
    #[error("{0}")]
    Internal(String),
}

impl From<crate::net::NetError> for MailError {
    fn from(err: crate::net::NetError) -> Self {
        match err.kind {
            crate::net::ErrorKind::Refused => Self::Refused(err.message),
            crate::net::ErrorKind::Auth => Self::Auth(err.message),
            crate::net::ErrorKind::Network => Self::Network(err.message),
            crate::net::ErrorKind::Smtp => Self::Smtp(err.message),
            crate::net::ErrorKind::Config => Self::Invalid(err.message),
            crate::net::ErrorKind::Imap => Self::Internal(err.message),
        }
    }
}

impl MailError {
    /// Stable protocol error kind string.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Query(_) => "query",
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) | Self::Json(_) => "invalid",
            Self::Unsupported(_) => "unsupported",
            Self::Refused(_) => "refused",
            Self::Auth(_) => "auth",
            Self::Network(_) => "network",
            Self::Smtp(_) => "smtp",
            Self::Io(_) => "io",
            Self::Db(_) => "db",
            Self::Internal(_) => "internal",
        }
    }

    /// JSON-RPC numeric error code.
    #[must_use]
    pub const fn rpc_code(&self) -> i32 {
        match self {
            Self::Invalid(_) | Self::Json(_) | Self::Query(_) => -32602,
            Self::Unsupported(_) => -32601,
            Self::NotFound(_) => -32004,
            Self::Refused(_) => -32003,
            Self::Auth(_) => -32001,
            Self::Network(_) => -32002,
            Self::Smtp(_) => -32005,
            Self::Io(_) | Self::Db(_) | Self::Internal(_) => -32000,
        }
    }
}

/// Daemon configuration persisted in the `SQLite` `config` table.
///
/// Account objects are stored verbatim as JSON (writer C owns typed account/credential
/// handling in `src/net/`); passwords are never stored.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MailConfig {
    /// Maildir root directory (may begin with `~/`).
    #[serde(default)]
    pub root: String,
    /// Directory/file ignore patterns under `root`.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// When true, never create, rename, or delete files under `root`.
    #[serde(default)]
    pub readonly: bool,
    /// Raw account JSON objects as sent by `configure`.
    #[serde(default)]
    pub accounts: Vec<serde_json::Value>,
    /// Any additional top-level fields preserved verbatim.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl MailConfig {
    /// Parse configured account JSON objects using `net::config::AccountConfig`.
    #[must_use]
    pub fn parsed_accounts(&self) -> Vec<crate::net::AccountConfig> {
        self.accounts
            .iter()
            .filter_map(|v| serde_json::from_value::<crate::net::AccountConfig>(v.clone()).ok())
            .collect()
    }

    /// Find the typed `net::AccountConfig` whose `address` matches `from`.
    ///
    /// # Errors
    /// Returns `MailError::Invalid` if `from` is invalid, an account fails to parse,
    /// or no configured account owns `from`.
    pub fn find_account_by_from(&self, from: &str) -> Result<crate::net::AccountConfig, MailError> {
        let target = crate::mime::normalize_address(from)
            .ok_or_else(|| MailError::Invalid(format!("invalid sender address: {from:?}")))?;
        for raw in &self.accounts {
            let acc: crate::net::AccountConfig = serde_json::from_value(raw.clone())?;
            if crate::mime::normalize_address(&acc.address).as_deref() == Some(&target) {
                return Ok(acc);
            }
        }
        Err(MailError::Invalid(format!(
            "no configured account for sender '{target}'"
        )))
    }

    /// Account `"name"` strings from `accounts` for `status`.
    #[must_use]
    pub fn account_names(&self) -> Vec<String> {
        self.parsed_accounts().into_iter().map(|a| a.name).collect()
    }

    /// Account `"address"` strings from `accounts` for own-sender tagging.
    #[must_use]
    pub fn account_addresses(&self) -> Vec<String> {
        self.parsed_accounts()
            .into_iter()
            .map(|a| a.address)
            .filter(|a| !a.is_empty())
            .collect()
    }
}

/// Search SQL result returned to Lisp for `romacs-rows-sql`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchReply {
    /// `SQLite` table or view name.
    pub from: String,
    /// `SQLite` `WHERE` clause (without leading `WHERE`), or empty string.
    #[serde(rename = "where")]
    pub where_clause: String,
    /// Positional `?` arguments for `where`.
    pub args: Vec<serde_json::Value>,
    /// Materialized `search_results` slot id, or `None` for direct queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<i64>,
    /// Threads the query matches, when only the newest `limit` were materialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    /// The query's text terms, for showing why a message matched (`Expr::text_terms`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terms: Vec<String>,
}

/// One row from the threads relation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadRow {
    /// Thread id.
    pub id: i64,
    /// Newest message date in Unix seconds.
    pub newest: i64,
    /// Subject of the thread's first message.
    pub subject: String,
    /// Senders' display names, oldest first, `", "` between.
    pub authors: String,
    /// Number of messages in the thread.
    pub total: i64,
    /// Number of messages tagged `unread`.
    pub unread: i64,
    /// Sorted space-separated union of the thread's tags.
    pub tags: String,
    /// `1` when any message in the thread has an attachment, else `0`.
    pub attach: i64,
}

/// Attachment metadata in a `show` reply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentMeta {
    /// 1-based MIME part number for `part {message, part}`.
    pub part: usize,
    /// Filename if declared, or fallback name.
    pub name: String,
    /// MIME media type (lowercase `type/subtype`).
    #[serde(rename = "type")]
    pub mime_type: String,
    /// Decoded byte size.
    pub size: usize,
}

/// Message payload in a `show` reply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShowMessage {
    /// Database message id.
    pub id: i64,
    /// Normalized `Message-ID` (without angle brackets).
    pub message_id: String,
    /// Unix timestamp in seconds.
    pub date: i64,
    /// Decoded `From` header.
    pub from: String,
    /// Decoded `To` header.
    pub to: String,
    /// Decoded `Cc` header.
    pub cc: String,
    /// Decoded `Subject` header.
    pub subject: String,
    /// Sorted tags on this message.
    pub tags: Vec<String>,
    /// Filesystem path to one Maildir file for this message.
    pub path: String,
    /// Inline body text, or `None` when written to `body_file`.
    pub body: Option<String>,
    /// Temp file path holding body when larger than 256 KiB.
    pub body_file: Option<String>,
    /// True if message is `multipart/encrypted` or PGP-armored encrypted.
    pub encrypted: bool,
    /// True if message is `multipart/signed` or PGP clearsigned.
    pub signed: bool,
    /// True if the message has an HTML part, which `html` renders.
    #[serde(default)]
    pub has_html: bool,
    /// Attachment list.
    pub attachments: Vec<AttachmentMeta>,
}

/// Progress snapshot while indexing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexingProgress {
    /// Files processed so far.
    pub done: u64,
    /// Total files discovered.
    pub total: u64,
}

/// Index summary in `status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexStatus {
    /// Total indexed messages.
    pub messages: i64,
    /// Total threads.
    pub threads: i64,
    /// Active indexing progress, or `None` when idle.
    pub indexing: Option<IndexingProgress>,
}

/// Per-account sync state in `status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountStatus {
    /// Account name.
    pub name: String,
    /// `"idle"`, `"syncing"`, or `"failed"`.
    pub state: String,
    /// Last error message if failed.
    pub error: Option<String>,
    /// Last sync Unix timestamp, if any.
    pub last: Option<i64>,
}

/// Payload of the `status` request and `status` event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatusPayload {
    /// Per-account status entries.
    pub accounts: Vec<AccountStatus>,
    /// Index statistics and active progress.
    pub index: IndexStatus,
}
