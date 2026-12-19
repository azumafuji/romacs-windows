//! JSON-RPC 2.0 NDJSON framing types and bounded line reader (`doc/mail-protocol.org`).

use crate::model::{MAX_LINE_BYTES, MailError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::BufRead;

/// Capabilities advertised in the daemon's `hello` handshake.
pub const CAPABILITIES: &[&str] = &[
    "hello",
    "search",
    "count",
    "show",
    "tree",
    "hits",
    "filter",
    "addresses",
    "tags",
    "part",
    "html",
    "tag",
    "send",
    "configure",
    "status",
    "sync",
];

/// Incoming JSON-RPC 2.0 request.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcRequest {
    /// Request id (number, string, or null).
    #[serde(default)]
    pub id: Value,
    /// Method name.
    pub method: String,
    /// Optional parameters object.
    #[serde(default)]
    pub params: Value,
}

/// Handshake line sent immediately on socket accept.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloBanner {
    /// Service name (`"romacs-mail"`).
    pub hello: String,
    /// Supported `[min, max]` protocol version.
    pub version: [u32; 2],
    /// Supported request methods.
    pub capabilities: Vec<String>,
    /// Maximum NDJSON line size in bytes.
    pub max_line: usize,
    /// Path to the `SQLite` index file.
    pub index: String,
}

/// Construct the standard `HelloBanner` for `index_path`.
#[must_use]
pub fn make_hello(index_path: &str) -> HelloBanner {
    HelloBanner {
        hello: "romacs-mail".into(),
        version: [1, 1],
        capabilities: CAPABILITIES.iter().map(|&s| s.to_owned()).collect(),
        max_line: MAX_LINE_BYTES,
        index: index_path.to_owned(),
    }
}

/// Format a JSON-RPC 2.0 success reply line (with trailing newline).
#[must_use]
pub fn format_result_line(id: &Value, result: &Value) -> String {
    let mut line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
    .to_string();
    line.push('\n');
    line
}

/// Format a JSON-RPC 2.0 error reply line (with trailing newline).
#[must_use]
pub fn format_error_line(id: &Value, err: &MailError) -> String {
    let mut line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": err.rpc_code(),
            "message": err.to_string(),
            "data": { "kind": err.kind() }
        }
    })
    .to_string();
    line.push('\n');
    line
}

/// Format a JSON-RPC 2.0 notification/event line (no `id`, with trailing newline).
#[must_use]
pub fn format_event_line(method: &str, params: &Value) -> String {
    let mut line = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
    .to_string();
    line.push('\n');
    line
}

/// Format an `arrived` event line.
#[must_use]
pub fn format_arrived_event(account: &str, folder: &str, count: usize, threads: &[i64]) -> String {
    format_event_line(
        "arrived",
        &json!({
            "account": account,
            "folder": folder,
            "count": count,
            "threads": threads,
        }),
    )
}

/// Outcome of reading a bounded NDJSON line.
#[derive(Debug)]
pub enum ReadLineResult {
    /// Clean EOF.
    Eof,
    /// One line (without trailing `\n` or `\r\n`).
    Line(String),
    /// Line exceeded `max_bytes`; remainder up to `\n` was discarded.
    TooLong,
}

/// Read one `\n`-delimited line from `reader` without allocating past `max_bytes`.
///
/// # Errors
/// Returns `std::io::Error` on underlying socket read failure.
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<ReadLineResult> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(ReadLineResult::Eof);
            }
            break;
        }
        if let Some(nl) = memchr::memchr(b'\n', available) {
            let chunk = &available[..nl];
            if !too_long && buf.len() + chunk.len() <= max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                too_long = true;
            }
            reader.consume(nl + 1);
            break;
        }
        let len = available.len();
        if !too_long && buf.len() + len <= max_bytes {
            buf.extend_from_slice(available);
        } else {
            too_long = true;
            buf.clear();
        }
        reader.consume(len);
    }
    if too_long {
        return Ok(ReadLineResult::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let text = String::from_utf8(buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(ReadLineResult::Line(text))
}
