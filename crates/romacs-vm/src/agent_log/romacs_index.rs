//! Incremental bounded lookup over a session's append-only `romacs.jsonl`.
//!
//! Each cached file tracks an indexed byte window `[scanned_from..scanned_to)`:
//! - A cold tail-page query expands `scanned_from` backwards in 64 KiB chunks
//!   only until every requested turn UUID's `"sent"` record is found (or offset
//!   0 is reached). Because Romacs always writes `"sent"` before any `"answer"`
//!   for that turn UUID, all answers for a found UUID lie within the already
//!   scanned suffix.
//! - Subsequent pages (including absent UUIDs once `scanned_from == 0`) hit the
//!   in-memory cache with zero file reads after one metadata check.
//! - New appends advance `scanned_to` forwards over only the newly added bytes.
//! - Cache size is strictly bounded by file count and approximate byte budget.

use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use serde_json::Value as Json;

const CHUNK: u64 = 64 * 1024;
const MAX_CACHED_FILES: usize = 32;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// A `"sent"` record's non-null, non-false `"request"` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestVal {
    Int(i64),
    Str(String),
    Json(String),
}

impl RequestVal {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::Int(_) => 16,
            Self::Str(s) | Self::Json(s) => s.len() + 24,
        }
    }
}

/// Answer summary for one turn UUID: total count plus up to `limit` raw lines in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnswerBucket {
    pub total: usize,
    pub lines: Vec<String>,
}

impl AnswerBucket {
    fn approx_bytes(&self) -> usize {
        self.lines.iter().map(|s| s.len() + 24).sum::<usize>() + 32
    }

    /// Merge an earlier segment's bucket BEFORE `self` (associative first-K monoid).
    fn prepend(&mut self, mut earlier: Self, limit: usize) {
        self.total += earlier.total;
        if earlier.lines.len() >= limit {
            earlier.lines.truncate(limit);
            self.lines = earlier.lines;
            return;
        }
        let need = limit - earlier.lines.len();
        earlier.lines.extend(self.lines.drain(..).take(need));
        self.lines = earlier.lines;
    }

    /// Merge a later appended segment's bucket AFTER `self`.
    fn append(&mut self, later: Self, limit: usize) {
        self.total += later.total;
        if self.lines.len() < limit {
            let need = limit - self.lines.len();
            self.lines.extend(later.lines.into_iter().take(need));
        }
    }
}

/// Result of one `romacs.jsonl` lookup.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LookupResult {
    pub requests: Vec<(String, RequestVal)>,
    pub answers: Vec<(String, AnswerBucket)>,
    pub scanned: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
}

impl FileStamp {
    #[cfg(unix)]
    fn from_meta(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
        }
    }

    #[cfg(windows)]
    fn from_meta(meta: &Metadata) -> Self {
        let mtime = meta.modified().ok().map_or((0, 0), |t| match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => (d.as_secs().cast_signed(), i64::from(d.subsec_nanos())),
            Err(e) => {
                let d = e.duration();
                let secs = d.as_secs().cast_signed();
                let nanos = i64::from(d.subsec_nanos());
                if nanos == 0 { (-secs, 0) } else { (-secs - 1, 1_000_000_000 - nanos) }
            }
        });
        Self {
            dev: 0,
            ino: 0,
            size: meta.len(),
            mtime,
        }
    }
}

struct CachedIndex {
    stamp: FileStamp,
    limit: usize,
    scanned_from: u64,
    scanned_to: u64,
    tail_complete: bool,
    oversized: bool,
    // A present key marks a sent record even when it carries no request.
    requests: HashMap<String, Option<RequestVal>>,
    answers: HashMap<String, AnswerBucket>,
    approx_bytes: usize,
    last_used: u64,
}

impl CachedIndex {
    fn fresh(stamp: FileStamp, limit: usize, tick: u64) -> Self {
        Self {
            stamp,
            limit,
            scanned_from: stamp.size,
            scanned_to: stamp.size,
            tail_complete: true,
            oversized: false,
            requests: HashMap::new(),
            answers: HashMap::new(),
            approx_bytes: 0,
            last_used: tick,
        }
    }

    fn prune_non_targets(&mut self, targets: &[String]) {
        self.oversized = true;
        self.requests.retain(|k, _| targets.iter().any(|t| t == k));
        self.answers.retain(|k, _| targets.iter().any(|t| t == k));
        let req_bytes: usize = self
            .requests
            .iter()
            .map(|(k, v)| k.len() + v.as_ref().map_or(0, RequestVal::approx_bytes) + 32)
            .sum();
        let ans_bytes: usize = self
            .answers
            .iter()
            .map(|(k, v)| k.len() + v.approx_bytes() + 32)
            .sum();
        self.approx_bytes = req_bytes + ans_bytes;
    }

    fn matches_exact(&self, stamp: FileStamp, limit: usize) -> bool {
        self.stamp == stamp && limit <= self.limit
    }

    fn can_extend_append(&self, stamp: FileStamp, limit: usize) -> bool {
        self.stamp.dev == stamp.dev
            && self.stamp.ino == stamp.ino
            && stamp.size > self.scanned_to
            && self.tail_complete
            && limit <= self.limit
    }

    fn has_all(&self, uuids: Option<&[String]>) -> bool {
        match uuids {
            None => self.scanned_from == 0,
            Some(ids) => {
                self.scanned_from == 0 || ids.iter().all(|u| self.requests.contains_key(u))
            }
        }
    }

    fn merge_earlier(&mut self, chunk: ParsedChunk) {
        for (uuid, req) in chunk.requests {
            if !self.requests.contains_key(&uuid) {
                self.approx_bytes +=
                    uuid.len() + req.as_ref().map_or(0, RequestVal::approx_bytes) + 32;
                self.requests.insert(uuid, req);
            }
        }
        for (uuid, bucket) in chunk.answers {
            let is_new = !self.answers.contains_key(&uuid);
            let entry = self.answers.entry(uuid.clone()).or_default();
            let before = if is_new { 0 } else { entry.approx_bytes() };
            entry.prepend(bucket, self.limit);
            let after = entry.approx_bytes();
            self.approx_bytes = self
                .approx_bytes
                .saturating_sub(before)
                .saturating_add(after);
            if is_new {
                self.approx_bytes += uuid.len() + 32;
            }
        }
    }

    fn merge_later(&mut self, chunk: ParsedChunk) {
        for (uuid, req) in chunk.requests {
            let added = req.as_ref().map_or(0, RequestVal::approx_bytes);
            if let Some(prev) = self.requests.insert(uuid.clone(), req) {
                self.approx_bytes = self
                    .approx_bytes
                    .saturating_sub(prev.as_ref().map_or(0, RequestVal::approx_bytes))
                    .saturating_add(added);
            } else {
                self.approx_bytes += uuid.len() + added + 32;
            }
        }
        for (uuid, bucket) in chunk.answers {
            let is_new = !self.answers.contains_key(&uuid);
            let entry = self.answers.entry(uuid.clone()).or_default();
            let before = if is_new { 0 } else { entry.approx_bytes() };
            entry.append(bucket, self.limit);
            let after = entry.approx_bytes();
            self.approx_bytes = self
                .approx_bytes
                .saturating_sub(before)
                .saturating_add(after);
            if is_new {
                self.approx_bytes += uuid.len() + 32;
            }
        }
    }

    fn project(&self, uuids: Option<&[String]>, limit: usize, scanned: u64) -> LookupResult {
        let mut requests = Vec::new();
        let mut answers = Vec::new();
        let clip = |b: &AnswerBucket| AnswerBucket {
            total: b.total,
            lines: b.lines.iter().take(limit).cloned().collect(),
        };
        if let Some(ids) = uuids {
            for id in ids {
                if let Some(Some(req)) = self.requests.get(id) {
                    requests.push((id.clone(), req.clone()));
                }
                if let Some(ans) = self.answers.get(id) {
                    answers.push((id.clone(), clip(ans)));
                }
            }
        } else {
            for (id, req) in &self.requests {
                if let Some(req) = req {
                    requests.push((id.clone(), req.clone()));
                }
            }
            for (id, ans) in &self.answers {
                answers.push((id.clone(), clip(ans)));
            }
        }
        LookupResult {
            requests,
            answers,
            scanned,
        }
    }
}

#[derive(Default)]
struct ParsedChunk {
    requests: HashMap<String, Option<RequestVal>>,
    answers: HashMap<String, AnswerBucket>,
}

/// Per-VM bounded LRU cache of incremental `romacs.jsonl` indices.
pub(crate) struct RomacsIndexCache {
    entries: HashMap<PathBuf, CachedIndex>,
    tick: u64,
    total_bytes: usize,
    max_total_bytes: usize,
}

impl Default for RomacsIndexCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            total_bytes: 0,
            max_total_bytes: MAX_TOTAL_BYTES,
        }
    }
}

impl RomacsIndexCache {
    #[cfg(test)]
    fn with_budget(max_total_bytes: usize) -> Self {
        Self {
            max_total_bytes,
            ..Self::default()
        }
    }
    /// Look up `uuids` (`None` for all entries) in `path`, keeping at most `limit`
    /// raw answer lines per turn UUID. Returns `Ok(None)` when `path` is absent or empty.
    pub(crate) fn lookup<E>(
        &mut self,
        path: &Path,
        uuids: Option<&[String]>,
        limit: usize,
        poll: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<LookupResult>, E> {
        let Some(stamp) = stat_file(path) else {
            self.remove_entry(path);
            return Ok(None);
        };
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(entry) = self.entries.get_mut(path)
            && entry.matches_exact(stamp, limit)
            && entry.has_all(uuids)
        {
            entry.last_used = tick;
            return Ok(Some(entry.project(uuids, limit, 0)));
        }
        self.load_and_scan(path, uuids, limit, tick, poll)
    }

    fn load_and_scan<E>(
        &mut self,
        path: &Path,
        uuids: Option<&[String]>,
        limit: usize,
        tick: u64,
        mut poll: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<LookupResult>, E> {
        // HOST(File::open, block): open session romacs.jsonl for bounded chunk reads
        let Ok(file) = File::open(path) else {
            self.remove_entry(path);
            return Ok(None);
        };
        // HOST(metadata, pure): confirm opened file size and identity match stat
        let Ok(open_meta) = file.metadata() else {
            self.remove_entry(path);
            return Ok(None);
        };
        let stamp = FileStamp::from_meta(&open_meta);
        if stamp.size == 0 {
            self.remove_entry(path);
            return Ok(None);
        }
        let mut entry = self.take_or_fresh(path, stamp, limit, tick);
        let mut scanned = 0u64;
        if stamp.size > entry.scanned_to
            && let Err(err) = scan_forward(&file, &mut entry, stamp.size, &mut scanned, &mut poll)
        {
            return handle_scan_err(err);
        }
        entry.stamp = stamp;
        while !entry.has_all(uuids) {
            if let Err(err) = scan_backward_step(&file, &mut entry, &mut scanned, &mut poll) {
                return handle_scan_err(err);
            }
            if entry.approx_bytes > self.max_total_bytes
                && let Some(targets) = uuids
            {
                entry.prune_non_targets(targets);
            }
        }
        let result = entry.project(uuids, limit, scanned);
        self.put_entry(path.to_path_buf(), entry);
        Ok(Some(result))
    }

    fn take_or_fresh(
        &mut self,
        path: &Path,
        stamp: FileStamp,
        limit: usize,
        tick: u64,
    ) -> CachedIndex {
        if let Some(mut entry) = self.entries.remove(path) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.approx_bytes);
            if entry.matches_exact(stamp, limit) || entry.can_extend_append(stamp, limit) {
                entry.last_used = tick;
                return entry;
            }
        }
        CachedIndex::fresh(stamp, limit, tick)
    }

    fn remove_entry(&mut self, path: &Path) {
        if let Some(old) = self.entries.remove(path) {
            self.total_bytes = self.total_bytes.saturating_sub(old.approx_bytes);
        }
    }

    fn put_entry(&mut self, path: PathBuf, entry: CachedIndex) {
        if entry.oversized || entry.approx_bytes > self.max_total_bytes {
            return;
        }
        while self.entries.len() >= MAX_CACHED_FILES
            || (!self.entries.is_empty()
                && self.total_bytes.saturating_add(entry.approx_bytes) > self.max_total_bytes)
        {
            let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.remove_entry(&victim);
        }
        self.total_bytes = self.total_bytes.saturating_add(entry.approx_bytes);
        self.entries.insert(path, entry);
    }
}

enum ScanErr<E> {
    Io,
    Quit(E),
}

fn stat_file(path: &Path) -> Option<FileStamp> {
    // HOST(std::fs, metadata, pure): check romacs.jsonl inode, size, and mtime for cache validation
    let meta = std::fs::metadata(path).ok()?;
    // HOST(Path::is_dir, pure): reject directory path
    if meta.is_dir() || meta.len() == 0 {
        return None;
    }
    Some(FileStamp::from_meta(&meta))
}

fn handle_scan_err<E>(err: ScanErr<E>) -> Result<Option<LookupResult>, E> {
    match err {
        ScanErr::Quit(q) => Err(q),
        ScanErr::Io => Ok(None),
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    file.read_exact_at(buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

fn read_chunk(file: &File, offset: u64, len: u64, scanned: &mut u64) -> io::Result<Vec<u8>> {
    let size = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    let mut buf = vec![0u8; size];
    // HOST(pure): positional read of a romacs.jsonl chunk from an opened file
    read_exact_at(file, &mut buf, offset)?;
    *scanned += len;
    Ok(buf)
}

fn scan_forward<E>(
    file: &File,
    entry: &mut CachedIndex,
    target_end: u64,
    scanned: &mut u64,
    poll: &mut impl FnMut() -> Result<(), E>,
) -> Result<(), ScanErr<E>> {
    let mut pos = entry.scanned_to;
    let mut carry = Vec::new();
    while pos < target_end {
        poll().map_err(ScanErr::Quit)?;
        let take = (target_end - pos).min(CHUNK);
        let buf = read_chunk(file, pos, take, scanned).map_err(|_| ScanErr::Io)?;
        pos += take;
        if carry.is_empty() {
            if let Some(last_nl) = memchr::memrchr(b'\n', &buf) {
                entry.merge_later(parse_lines(&buf[..=last_nl], entry.limit));
                carry.extend_from_slice(&buf[last_nl + 1..]);
            } else {
                carry = buf;
            }
        } else {
            carry.extend_from_slice(&buf);
            if let Some(last_nl) = memchr::memrchr(b'\n', &carry) {
                entry.merge_later(parse_lines(&carry[..=last_nl], entry.limit));
                carry.drain(..=last_nl);
            }
        }
    }
    entry.tail_complete = carry.is_empty();
    if !carry.is_empty() {
        entry.merge_later(parse_lines(&carry, entry.limit));
    }
    entry.scanned_to = target_end;
    Ok(())
}

fn scan_backward_step<E>(
    file: &File,
    entry: &mut CachedIndex,
    scanned: &mut u64,
    poll: &mut impl FnMut() -> Result<(), E>,
) -> Result<(), ScanErr<E>> {
    let was_empty = entry.scanned_from == entry.scanned_to;
    let end = entry.scanned_from;
    let mut cursor = end;
    let mut pieces: Vec<Vec<u8>> = Vec::new();
    let new_from = loop {
        poll().map_err(ScanErr::Quit)?;
        let start = cursor.saturating_sub(CHUNK);
        let buf = read_chunk(file, start, cursor - start, scanned).map_err(|_| ScanErr::Io)?;
        cursor = start;
        if start == 0 {
            pieces.push(buf);
            break 0;
        }
        if let Some(nl) = memchr::memchr(b'\n', &buf) {
            let line_start = start + (nl as u64) + 1;
            if line_start < end {
                if nl + 1 < buf.len() {
                    pieces.push(buf[nl + 1..].to_vec());
                }
                break line_start;
            }
        }
        pieces.push(buf);
    };
    pieces.reverse();
    let joined: Vec<u8> = pieces.into_iter().flatten().collect();
    if was_empty && !joined.is_empty() {
        entry.tail_complete = joined.last() == Some(&b'\n');
    }
    entry.merge_earlier(parse_lines(&joined, entry.limit));
    entry.scanned_from = new_from;
    Ok(())
}

fn parse_lines(bytes: &[u8], limit: usize) -> ParsedChunk {
    let mut chunk = ParsedChunk::default();
    for raw in bytes.split(|&b| b == b'\n') {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.is_empty() {
            continue;
        }
        let Ok(doc) = serde_json::from_slice::<Json>(line) else {
            continue;
        };
        let Some(kind) = doc.get("type").and_then(Json::as_str) else {
            continue;
        };
        match kind {
            "sent" => parse_sent(&doc, &mut chunk),
            "answer" => parse_answer(&doc, line, limit, &mut chunk),
            _ => {}
        }
    }
    chunk
}

fn parse_sent(doc: &Json, chunk: &mut ParsedChunk) {
    let Some(uuid) = doc.get("uuid").and_then(Json::as_str) else {
        return;
    };
    let val = match &doc["request"] {
        Json::Null | Json::Bool(false) => None,
        Json::Number(n) if let Some(i) = n.as_i64() => Some(RequestVal::Int(i)),
        Json::String(s) => Some(RequestVal::Str(s.clone())),
        other => Some(RequestVal::Json(other.to_string())),
    };
    chunk.requests.insert(uuid.to_owned(), val);
}

fn parse_answer(doc: &Json, line: &[u8], limit: usize, chunk: &mut ParsedChunk) {
    let Some(uuid) = doc.get("turnUuid").and_then(Json::as_str) else {
        return;
    };
    let bucket = chunk.answers.entry(uuid.to_owned()).or_default();
    if bucket.total < limit
        && let Ok(text) = std::str::from_utf8(line)
    {
        bucket.lines.push(text.to_owned());
    }
    bucket.total += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_turns(path: &Path, count: usize) {
        let mut f = File::create(path).unwrap();
        for i in 1..=count {
            writeln!(f, r#"{{"type":"sent","request":{i},"uuid":"u{i}"}}"#).unwrap();
            writeln!(
                f,
                r#"{{"type":"answer","turnUuid":"u{i}","request":"p{i}","by":"user","decision":"deny","reason":"r{i}"}}"#
            )
            .unwrap();
        }
    }

    #[test]
    fn cold_tail_lookup_reads_only_tail_chunk_and_warm_reads_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        write_turns(&path, 4000);
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(
            size > CHUNK * 4,
            "fixture must span multiple chunks: {size}"
        );

        let mut cache = RomacsIndexCache::default();
        let tail = vec!["u3999".to_owned(), "u4000".to_owned()];
        let first = cache
            .lookup::<()>(&path, Some(&tail), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert!(
            first.scanned <= CHUNK,
            "cold tail scanned {} > {CHUNK}",
            first.scanned
        );
        assert_eq!(first.requests.len(), 2);
        assert_eq!(first.answers.len(), 2);

        let warm = cache
            .lookup::<()>(&path, Some(&tail), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(warm.scanned, 0, "warm hit must read zero bytes");
        assert_eq!(warm.requests, first.requests);
    }

    #[test]
    fn sent_without_request_stops_at_tail_and_keeps_answers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        write_turns(&path, 4000);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        for value in ["null", "false"] {
            writeln!(f, r#"{{"type":"sent","uuid":"{value}","request":{value}}}"#).unwrap();
            writeln!(f, r#"{{"type":"answer","turnUuid":"{value}"}}"#).unwrap();
        }
        assert!(f.metadata().unwrap().len() > 4 * CHUNK);
        let mut cache = RomacsIndexCache::default();
        let ids = ["null".to_owned(), "false".to_owned()];
        for expected in [CHUNK, 0] {
            let result = cache
                .lookup::<()>(&path, Some(&ids), 20, || Ok(()))
                .unwrap()
                .unwrap();
            assert_eq!(result.scanned, expected);
            assert!(result.requests.is_empty());
            assert_eq!(result.answers.len(), 2);
        }
    }

    #[test]
    fn absent_uuid_scans_once_then_hits_cache_with_zero_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        write_turns(&path, 1500);
        let mut cache = RomacsIndexCache::default();

        let miss1 = cache
            .lookup::<()>(&path, Some(&["absent-1".to_owned()]), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert!(miss1.requests.is_empty());
        assert!(miss1.scanned > 0);

        let miss2 = cache
            .lookup::<()>(&path, Some(&["absent-2".to_owned()]), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert!(miss2.requests.is_empty());
        assert_eq!(
            miss2.scanned, 0,
            "second absent lookup must scan zero bytes"
        );
    }

    #[test]
    fn append_scans_only_new_bytes_and_preserves_answer_order_across_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        let pad = "x".repeat(4096);
        {
            let mut f = File::create(&path).unwrap();
            writeln!(f, r#"{{"type":"sent","request":"req-1","uuid":"u1"}}"#).unwrap();
            for i in 1..=30 {
                writeln!(
                    f,
                    r#"{{"type":"answer","turnUuid":"u1","request":"p{i}","reason":"ans-{i}","pad":"{pad}"}}"#
                )
                .unwrap();
            }
        }
        let mut cache = RomacsIndexCache::default();
        let res = cache
            .lookup::<()>(&path, Some(&["u1".to_owned()]), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(
            res.requests,
            vec![("u1".to_owned(), RequestVal::Str("req-1".to_owned()))]
        );
        assert_eq!(res.answers[0].1.total, 30);
        assert_eq!(res.answers[0].1.lines.len(), 20);
        assert!(res.answers[0].1.lines[0].contains("ans-1\""));
        assert!(res.answers[0].1.lines[19].contains("ans-20\""));

        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, r#"{{"type":"sent","request":2,"uuid":"u2"}}"#).unwrap();
        drop(f);

        let appended = cache
            .lookup::<()>(&path, Some(&["u2".to_owned()]), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert!(
            appended.scanned < 256,
            "append should only read new line, read {}",
            appended.scanned
        );
        assert_eq!(
            appended.requests,
            vec![("u2".to_owned(), RequestVal::Int(2))]
        );
    }

    #[test]
    fn handles_line_longer_than_chunk_and_unterminated_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        let huge = "a".repeat(usize::try_from(CHUNK).unwrap() + 8192);
        std::fs::write(
            &path,
            format!(
                "{{\"type\":\"sent\",\"request\":7,\"uuid\":\"u7\"}}\n{{\"type\":\"answer\",\"turnUuid\":\"u7\",\"reason\":\"{huge}\"}}"
            ),
        )
        .unwrap();
        let mut cache = RomacsIndexCache::default();
        let res = cache
            .lookup::<()>(&path, Some(&["u7".to_owned()]), 20, || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(res.requests, vec![("u7".to_owned(), RequestVal::Int(7))]);
        assert_eq!(res.answers[0].1.total, 1);
    }

    #[test]
    fn single_file_exceeding_budget_is_not_cached_and_respects_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("romacs.jsonl");
        write_turns(&path, 500);
        let mut cache = RomacsIndexCache::with_budget(4096);
        let res = cache
            .lookup::<()>(
                &path,
                Some(&["u1".to_owned(), "absent".to_owned()]),
                20,
                || Ok(()),
            )
            .unwrap()
            .unwrap();
        assert_eq!(res.requests, vec![("u1".to_owned(), RequestVal::Int(1))]);
        assert_eq!(res.answers[0].1.total, 1);
        assert!(
            cache.entries.is_empty(),
            "oversized single file must not be retained in cache"
        );
        assert!(cache.total_bytes <= 4096);
    }
}
