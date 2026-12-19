//! Bounded snapshot and sequence-delta queries over `RingStore`.

use super::{HostState, RingEntry, RingStore, RingTurn};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// What a read-only `{"ring":true, ...}` socket query asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotQuery {
    /// Full retained ring snapshot (cold chat open / attachment), optionally capped at `upto`.
    Full { upto: Option<u64> },
    /// Metadata only (`logEnd`, `logPath`, `seq`, `firstSeq`, etc.) with zero records.
    MetaOnly,
    /// Bounded sequence delta `(after, upto]` plus minimal active-turn context.
    Delta { after: u64, upto: u64 },
}

impl SnapshotQuery {
    /// Decode a `{"ring":true, ...}` JSON request line.
    pub fn from_json(request: &Json) -> Self {
        if request.get("metaOnly").and_then(Json::as_bool) == Some(true) {
            return Self::MetaOnly;
        }
        let after = request.get("after").and_then(Json::as_u64);
        let upto = request.get("upto").and_then(Json::as_u64);
        match (after, upto) {
            (Some(after), Some(upto)) => Self::Delta { after, upto },
            (_, upto) => Self::Full { upto },
        }
    }
}

/// Minimal per-turn anchor indices so a mid-turn `Delta { after, upto }`
/// preserves exact replay semantics (streaming dedup, reasoning summaries,
/// open/resolved tools and asks, mid-turn steers) in O(log N + K).
#[derive(Clone, Debug, Default)]
pub(super) struct TurnAnchors {
    opening_input: Option<u64>,
    steer_inputs: Vec<u64>,
    open_steers: HashMap<String, u64>,
    turn_start: Option<u64>,
    turn_end: Option<u64>,
    completed_agent_messages: Vec<u64>,
    message_starts: Vec<u64>,
    /// `(seq, closed_seq)` for the first delta of each streamed message.
    first_deltas: Vec<(u64, Option<u64>)>,
    saw_stream_delta: bool,
    /// Currently open tool/item start seqs, keyed by item ID.
    open_items: HashMap<String, u64>,
    /// Sorted (event, dependency) pairs for closes, starts and reasoning predecessors.
    item_deps: Vec<(u64, u64)>,
    /// Active Codex reasoning summary delta seqs per item ID until `item/completed`.
    open_reasoning: HashMap<String, Vec<u64>>,
    /// `(close_seq, delta_seqs)` sorted by `close_seq` for completed Codex reasoning items.
    closed_reasoning: Vec<(u64, Vec<u64>)>,
    /// `(resolve_seq, ask_entry)` sorted by `resolve_seq` so resolved asks stay decodable.
    resolved_asks: Vec<(u64, RingEntry)>,
    /// Rare turn-sticky context (API errors, compaction notices).
    sticky: Vec<u64>,
}

impl TurnAnchors {
    pub(super) fn note_input(&mut self, seq: u64) {
        if self.opening_input.is_none() {
            self.opening_input = Some(seq);
        } else {
            insert_sorted_u64(&mut self.steer_inputs, seq);
        }
    }

    pub(super) fn note_steer_request(&mut self, id: String, seq: u64) {
        self.open_steers.insert(id, seq);
    }

    pub(super) fn note_steer_reply(&mut self, id: &str, reply_seq: u64) {
        if let Some(req_seq) = self.open_steers.remove(id) {
            insert_sorted_pair(&mut self.item_deps, reply_seq, req_seq);
        }
    }

    pub(super) fn note_turn_start(&mut self, seq: u64) {
        if self.turn_start.is_none() {
            self.turn_start = Some(seq);
        }
    }

    pub(super) fn note_turn_end(&mut self, seq: u64) {
        self.turn_end = Some(seq);
    }

    pub(super) fn note_completed_agent_message(&mut self, seq: u64) {
        insert_sorted_u64(&mut self.completed_agent_messages, seq);
        self.close_agent_message(seq);
    }

    pub(super) fn note_message_start(&mut self, seq: u64) {
        insert_sorted_u64(&mut self.message_starts, seq);
        self.saw_stream_delta = false;
    }

    pub(super) fn note_stream_delta_if_first(&mut self, seq: u64, text: &str) {
        if self.saw_stream_delta {
            return;
        }
        if text.contains("\"content_block_delta\"") || text.contains("\"item/agentMessage/delta\"")
        {
            let pos = self.first_deltas.partition_point(|&(s, _)| s <= seq);
            self.first_deltas.insert(pos, (seq, None));
            self.saw_stream_delta = true;
        }
    }

    pub(super) fn close_agent_message(&mut self, seq: u64) {
        if let Some((_, closed)) = self.first_deltas.last_mut()
            && closed.is_none()
        {
            *closed = Some(seq);
        }
        self.saw_stream_delta = false;
    }

    pub(super) fn note_item_start(&mut self, id: String, seq: u64) {
        self.open_items.insert(id, seq);
    }

    pub(super) fn note_reasoning_delta(&mut self, id: String, seq: u64) {
        // A historical window may end before completion. Index by delta
        // sequence because overlapping items can complete in either order.
        if let Some(&start) = self.open_items.get(&id) {
            insert_sorted_pair(&mut self.item_deps, seq, start);
        }
        let list = self.open_reasoning.entry(id).or_default();
        if let Some(&prev) = list.last() {
            insert_sorted_pair(&mut self.item_deps, seq, prev);
        }
        insert_sorted_u64(list, seq);
    }

    pub(super) fn note_item_end(&mut self, id: &str, close_seq: u64) {
        if let Some(start_seq) = self.open_items.remove(id) {
            insert_sorted_pair(&mut self.item_deps, close_seq, start_seq);
        }
        if let Some(deltas) = self.open_reasoning.remove(id) {
            let pos = self
                .closed_reasoning
                .partition_point(|(c, _)| *c <= close_seq);
            self.closed_reasoning.insert(pos, (close_seq, deltas));
        }
    }

    pub(super) fn note_resolved_ask(&mut self, resolve_seq: u64, ask: RingEntry) {
        let pos = self
            .resolved_asks
            .partition_point(|(r, _)| *r <= resolve_seq);
        self.resolved_asks.insert(pos, (resolve_seq, ask));
    }

    pub(super) fn note_sticky(&mut self, seq: u64) {
        insert_sorted_u64(&mut self.sticky, seq);
    }

    /// Collect anchor seqs `<= after` needed to decode records in `(after, upto]`.
    fn collect_before(&self, after: u64, upto: u64, out: &mut Vec<u64>) {
        if let Some(open) = self.opening_input
            && open <= after
            && has_seq_in_range(&self.steer_inputs, after, upto)
        {
            out.push(open);
        }
        if let Some(seq) = self.turn_start
            && seq <= after
        {
            out.push(seq);
        }
        if self.turn_end.is_some_and(|end| end > after && end <= upto)
            && let Some(reply_seq) = latest_seq_upto(&self.completed_agent_messages, after)
        {
            out.push(reply_seq);
        }
        let msg_floor = self.latest_message_start(after);
        if let Some(seq) = msg_floor {
            out.push(seq);
        }
        if let Some(seq) = self.open_first_delta(after, msg_floor) {
            out.push(seq);
        }
        self.collect_item_deps(after, upto, out);
        self.collect_reasoning_before(after, upto, out);
        let sticky_end = self.sticky.partition_point(|&s| s <= after);
        out.extend_from_slice(&self.sticky[..sticky_end]);
    }

    fn collect_item_deps(&self, after: u64, upto: u64, out: &mut Vec<u64>) {
        let lo = self.item_deps.partition_point(|&(close, _)| close <= after);
        let hi = lo + self.item_deps[lo..].partition_point(|&(close, _)| close <= upto);
        for &(_, start) in &self.item_deps[lo..hi] {
            if start <= after {
                out.push(start);
            }
        }
        for &start in self.open_items.values() {
            if start <= after {
                out.push(start);
            }
        }
    }

    fn collect_reasoning_before(&self, after: u64, upto: u64, out: &mut Vec<u64>) {
        let lo = self
            .closed_reasoning
            .partition_point(|(close, _)| *close <= after);
        let hi = lo + self.closed_reasoning[lo..].partition_point(|(close, _)| *close <= upto);
        for (_, deltas) in &self.closed_reasoning[lo..hi] {
            extend_seqs_upto(deltas, after, out);
        }
    }

    fn collect_resolved_asks<'a>(
        &'a self,
        after: u64,
        upto: u64,
        merged: &mut BTreeMap<u64, &'a str>,
    ) {
        let lo = self.resolved_asks.partition_point(|(r, _)| *r <= after);
        let hi = lo + self.resolved_asks[lo..].partition_point(|(r, _)| *r <= upto);
        for (_, ask) in &self.resolved_asks[lo..hi] {
            if ask.seq <= after {
                merged.entry(ask.seq).or_insert(ask.text.as_str());
            }
        }
    }

    fn latest_message_start(&self, after: u64) -> Option<u64> {
        let idx = self.message_starts.partition_point(|&s| s <= after);
        idx.checked_sub(1).map(|i| self.message_starts[i])
    }

    fn open_first_delta(&self, after: u64, msg_floor: Option<u64>) -> Option<u64> {
        let idx = self.first_deltas.partition_point(|&(s, _)| s <= after);
        let (seq, closed) = *self.first_deltas.get(idx.checked_sub(1)?)?;
        let after_msg = msg_floor.is_none_or(|floor| seq >= floor);
        let still_open = closed.is_none_or(|c| c > after);
        (after_msg && still_open).then_some(seq)
    }
}

fn has_seq_in_range(sorted: &[u64], after: u64, upto: u64) -> bool {
    let idx = sorted.partition_point(|&s| s <= after);
    sorted.get(idx).is_some_and(|&s| s <= upto)
}

fn latest_seq_upto(sorted: &[u64], max_seq: u64) -> Option<u64> {
    let idx = sorted.partition_point(|&s| s <= max_seq);
    idx.checked_sub(1).map(|i| sorted[i])
}

fn extend_seqs_upto(sorted: &[u64], max_seq: u64, out: &mut Vec<u64>) {
    let end = sorted.partition_point(|&s| s <= max_seq);
    out.extend_from_slice(&sorted[..end]);
}

fn insert_sorted_u64(vec: &mut Vec<u64>, value: u64) {
    if vec.last().is_none_or(|&last| last <= value) {
        vec.push(value);
    } else {
        let idx = vec.partition_point(|&s| s <= value);
        vec.insert(idx, value);
    }
}

fn insert_sorted_pair(vec: &mut Vec<(u64, u64)>, key: u64, value: u64) {
    if vec.last().is_none_or(|&(k, _)| k <= key) {
        vec.push((key, value));
    } else {
        let idx = vec.partition_point(|&(k, _)| k <= key);
        vec.insert(idx, (key, value));
    }
}

/// Append ENTRY while preserving monotonic `seq` order in O(1) on the common path.
pub(super) fn push_entry(entries: &mut Vec<RingEntry>, entry: RingEntry) {
    if entries.last().is_none_or(|last| last.seq <= entry.seq) {
        entries.push(entry);
    } else {
        let idx = entries.partition_point(|e| e.seq <= entry.seq);
        entries.insert(idx, entry);
    }
}

/// Insert sorted ENTRIES whose `seq` lies in `[from, upto]` using binary search.
pub(super) fn insert_slice<'a>(
    merged: &mut BTreeMap<u64, &'a str>,
    entries: &'a [RingEntry],
    from: u64,
    upto: Option<u64>,
) {
    let lo = entries.partition_point(|e| e.seq < from);
    let hi = match upto {
        Some(max) => lo + entries[lo..].partition_point(|e| e.seq <= max),
        None => entries.len(),
    };
    for entry in &entries[lo..hi] {
        merged.insert(entry.seq, entry.text.as_str());
    }
}

fn insert_by_seq<'a>(merged: &mut BTreeMap<u64, &'a str>, entries: &'a [RingEntry], seq: u64) {
    if let Ok(idx) = entries.binary_search_by_key(&seq, |e| e.seq) {
        merged.insert(entries[idx].seq, entries[idx].text.as_str());
    }
}

fn turn_overlaps(turn: &RingTurn, from: u64, upto: u64) -> bool {
    let (Some(first), Some(last)) = (turn.records.first(), turn.records.last()) else {
        return false;
    };
    last.seq >= from && first.seq <= upto
}

impl RingStore {
    /// Earliest retained `seq` visible in a full chat snapshot, in O(turns + asks).
    pub(super) fn snapshot_first_seq(&self) -> Option<u64> {
        let mut min_seq: Option<u64> = None;
        let mut consider = |seq: u64| {
            min_seq = Some(min_seq.map_or(seq, |m| m.min(seq)));
        };
        if self.status.state == HostState::Unstarted
            && let Some(first) = self.handshake.first()
        {
            consider(first.seq);
        }
        for turn in &self.turns {
            if let Some(first) = turn.records.first() {
                consider(first.seq);
            }
        }
        for entry in self.status.asks.values() {
            consider(entry.seq);
        }
        min_seq
    }

    fn snapshot_meta(
        &self,
        log_end: u64,
        boundary_uuid: Option<&str>,
        first_seq: Option<u64>,
    ) -> Json {
        json!({
            "ring": true,
            "state": self.status.state.as_str(),
            "seq": self.status.seq,
            "turnSeq": self.active_turn_seq(),
            "firstSeq": first_seq,
            "logEnd": log_end,
            "logPath": self.log_path.as_deref().and_then(Path::to_str),
            "boundaryUuid": boundary_uuid,
            "doneSeq": self.status.done_seq,
        })
    }

    /// Answer a bounded or full snapshot query without scanning unrelated records.
    pub fn chat_snapshot_query(&mut self, query: SnapshotQuery) -> (Vec<String>, Json) {
        self.refresh_log();
        let (log_end, boundary_uuid) = self.snapshot_boundary();
        let first_seq = self.snapshot_first_seq();
        let meta = self.snapshot_meta(log_end, boundary_uuid.as_deref(), first_seq);
        let lines = match query {
            SnapshotQuery::MetaOnly => Vec::new(),
            SnapshotQuery::Full { upto } => self.collect_full(upto),
            SnapshotQuery::Delta { after, upto } => self.collect_delta(after, upto, first_seq),
        };
        (lines, meta)
    }

    fn collect_full(&self, upto: Option<u64>) -> Vec<String> {
        if self.status.state != HostState::Unstarted
            && self.status.asks.is_empty()
            && self.turns.len() == 1
        {
            let records = &self.turns[0].records;
            let hi = upto.map_or(records.len(), |max| {
                records.partition_point(|e| e.seq <= max)
            });
            return records[..hi].iter().map(|e| e.text.clone()).collect();
        }
        let mut merged = BTreeMap::new();
        if self.status.state == HostState::Unstarted {
            insert_slice(&mut merged, &self.handshake, 0, upto);
        }
        for turn in &self.turns {
            insert_slice(&mut merged, &turn.records, 0, upto);
        }
        for entry in self.status.asks.values() {
            if upto.is_none_or(|max| entry.seq <= max) {
                merged.entry(entry.seq).or_insert(entry.text.as_str());
            }
        }
        merged.into_values().map(str::to_owned).collect()
    }

    fn collect_delta(&self, after: u64, upto: u64, first_seq: Option<u64>) -> Vec<String> {
        let from = after.saturating_add(1);
        if after >= upto || first_seq.is_none_or(|first| first > from) {
            return Vec::new();
        }
        let mut merged = BTreeMap::new();
        if self.status.state == HostState::Unstarted {
            insert_slice(&mut merged, &self.handshake, 0, Some(upto));
        }
        let mut anchor_seqs = Vec::new();
        for turn in &self.turns {
            if !turn_overlaps(turn, from, upto) {
                continue;
            }
            if turn.records.first().is_some_and(|e| e.seq <= after) {
                anchor_seqs.clear();
                turn.anchors.collect_before(after, upto, &mut anchor_seqs);
                for &seq in &anchor_seqs {
                    insert_by_seq(&mut merged, &turn.records, seq);
                }
                turn.anchors.collect_resolved_asks(after, upto, &mut merged);
            }
            insert_slice(&mut merged, &turn.records, from, Some(upto));
        }
        for entry in self.status.asks.values() {
            if entry.seq <= upto {
                merged.entry(entry.seq).or_insert(entry.text.as_str());
            }
        }
        merged.into_values().map(str::to_owned).collect()
    }
}
