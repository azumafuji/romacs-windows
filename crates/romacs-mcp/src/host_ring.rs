//! Memory-only whole-turn ring and atomic `status.json` for `romacs-agent-host --ring`,
//! and a journal host's hot tail: what a cold attach (`from` 0) replays of it.
//!
//! Keeps only what the harness log has not proven yet: the run's handshake,
//! whole turns not yet evidenced in the log (oldest first), and unanswered
//! asks. A finished turn is pruned only when its start `uuid` is in the log
//! and either its final wire record's `uuid` is in the log (at or after its
//! start) or the next turn's start `uuid` is in the log (after its start).
//!
//! `chat_snapshot` returns one atomic cut: `logEnd` (always an exact byte
//! offset in `logPath`, never `null`/EOF — strictly before the oldest held
//! turn, or the host's last verified complete newline offset when empty),
//! all held ring records + unanswered asks, and the host's current `seq`.
//! Nothing of the ring is written to disk, and no cap or background poll runs.

mod classify;
mod log;
mod snapshot;
#[cfg(test)]
mod tests;

pub use snapshot::SnapshotQuery;
use snapshot::{TurnAnchors, insert_slice, push_entry};

use classify::{
    Handshake, answer_id, ask_id, handshake_model, handshake_out, is_agy_prompt_reply, is_claude_task_event,
    is_claude_turn_start, is_codex_plan_offer, is_handshake_error, is_input_turn_start, is_turn_end, output,
    parse_field, resolved_ask_id, result_error, rpc_error_message, rpc_id_prefix,
};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// High-water reservation stride persisted to `status.json` before advancing
/// past it, so a crash never reuses a sequence number.
const SEQ_RESERVE: u64 = 4096;

/// Maximum handshake records kept for one run.
const HANDSHAKE_CAP: usize = 64;

/// Maximum idle task-lifecycle records buffered between turns.
const PENDING_TASKS_CAP: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostState {
    Starting,
    Running,
    Ask,
    Idle,
    Unstarted,
    Exited,
}

impl HostState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Ask => "ask",
            Self::Idle => "idle",
            Self::Unstarted => "unstarted",
            Self::Exited => "exited",
        }
    }
}

#[derive(Clone, Debug)]
struct RingEntry {
    seq: u64,
    text: String,
}

#[derive(Clone, Debug)]
struct RingTurn {
    start_uuid: Option<String>,
    start_log_offset: Option<u64>,
    end_uuid: Option<String>,
    finished: bool,
    records: Vec<RingEntry>,
    anchors: TurnAnchors,
}

impl RingTurn {
    fn new(start_uuid: Option<String>, start_log_offset: Option<u64>) -> Self {
        Self {
            start_uuid,
            start_log_offset,
            end_uuid: None,
            finished: false,
            records: Vec::new(),
            anchors: TurnAnchors::default(),
        }
    }
}

/// Lifecycle state and unanswered requests shared by status and replay.
/// Both journal and memory-only hosts publish it through the ring.
pub struct StatusTracker {
    dir: PathBuf,
    harness: String,
    host_run: String,
    state: HostState,
    seq: u64,
    seq_reserved: u64,
    last_turn_seq: Option<u64>,
    done_seq: u64,
    turns: u64,
    in_turn: bool,
    saw_init: bool,
    active_prompt: Option<String>,
    superseded_prompts: VecDeque<String>,
    plan_offer: Option<u64>,
    asks: BTreeMap<String, RingEntry>,
    failed: Option<String>,
    exit_code: Option<i32>,
    model: Option<String>,
    last_request: u64,
}

impl StatusTracker {
    /// The last prompt's request id is above `request_floor` and the last one
    /// a `status.json` there kept, so a new run's never reuses one.
    pub fn new_unwritten(dir: &Path, base_seq: u64, request_floor: u64, harness: String, host_run: String) -> Self {
        let previous = previous_status(dir);
        Self {
            dir: dir.to_path_buf(),
            harness,
            host_run,
            state: HostState::Starting,
            seq: base_seq,
            seq_reserved: base_seq.saturating_add(SEQ_RESERVE),
            last_turn_seq: None,
            done_seq: previous["doneSeq"].as_u64().unwrap_or(0),
            turns: previous["turns"].as_u64().unwrap_or(0),
            in_turn: false,
            saw_init: false,
            active_prompt: None,
            superseded_prompts: VecDeque::new(),
            plan_offer: None,
            asks: BTreeMap::new(),
            failed: None,
            exit_code: None,
            model: None,
            last_request: previous["lastRequest"].as_u64().unwrap_or(0).max(request_floor),
        }
    }

    fn apply_note(&mut self, note: &Json) -> bool {
        let kind = note.get("type").and_then(Json::as_str);
        let clear = matches!(kind, Some("rollback" | "mode"))
            || (kind == Some("plan") && note.get("on").and_then(Json::as_bool) == Some(false));
        clear && self.plan_offer.take().is_some()
    }

    fn apply_in(&mut self, seq: u64, payload: &Json) -> (bool, Option<RingEntry>) {
        let request = payload.get("romacsRequest").and_then(Json::as_u64).unwrap_or(0);
        let mut dirty = request > self.last_request;
        self.last_request = self.last_request.max(request);
        let resolved_ask = answer_id(payload).and_then(|id| self.resolve_ask(&id));
        dirty |= resolved_ask.is_some();
        if payload.get("method").and_then(Json::as_str) == Some("session/prompt") {
            let id = payload.get("id").and_then(Json::as_str).map(ToOwned::to_owned);
            if let Some(old) = self.active_prompt.take()
                && id.as_deref() != Some(old.as_str())
            {
                self.superseded_prompts.retain(|s| s != &old);
                self.superseded_prompts.push_front(old);
                self.superseded_prompts.truncate(16);
            }
            self.active_prompt = id;
            self.begin_turn(seq);
            dirty = true;
        } else if !self.in_turn && is_input_turn_start(payload) {
            self.begin_turn(seq);
            dirty = true;
        }
        (dirty, resolved_ask)
    }

    fn consume_agy_prompt_reply(&mut self, payload: &Json) -> bool {
        if !is_agy_prompt_reply(payload) {
            return false;
        }
        let id = payload.get("id").and_then(Json::as_str);
        if let Some(id) = id
            && self.superseded_prompts.iter().any(|s| s == id)
        {
            self.superseded_prompts.retain(|s| s != id);
            return true;
        }
        if let Some(active) = self.active_prompt.as_deref()
            && id.is_some_and(|i| i != active)
        {
            return true;
        }
        self.active_prompt = None;
        false
    }

    fn apply_out(
        &mut self,
        rec: &RingRecord<'_>,
        kind: Option<&str>,
        method: Option<&str>,
        payload: &Json,
        handshake: Handshake,
    ) -> (bool, Option<RingEntry>) {
        let seq = rec.seq;
        let mut dirty = false;
        if is_codex_plan_offer(method, payload) {
            self.plan_offer = Some(seq);
            dirty = true;
        }
        if !self.in_turn
            && (method == Some("turn/started") || is_claude_turn_start(&self.harness, kind, payload, self.saw_init))
        {
            self.begin_turn(seq);
            dirty = true;
        }
        let resolved_ask = resolved_ask_id(method, payload).and_then(|id| self.resolve_ask(&id));
        dirty |= resolved_ask.is_some();
        if let Some(id) = ask_id(kind, payload) {
            self.asks.insert(id, rec.into());
            self.state = HostState::Ask;
            dirty = true;
        }
        dirty |= self.apply_out_handshake(seq, payload, handshake);
        (dirty, resolved_ask)
    }

    fn apply_out_handshake(&mut self, seq: u64, payload: &Json, handshake: Handshake) -> bool {
        if handshake == Handshake::FirstInit || (handshake == Handshake::Reply && !self.in_turn) {
            self.saw_init |= handshake == Handshake::FirstInit;
            if let Some(m) = handshake_model(payload) {
                self.model = Some(m);
            }
            if self.state == HostState::Starting {
                self.state = HostState::Idle;
                return true;
            }
            return false;
        }
        if handshake == Handshake::LaterInit && let Some(m) = handshake_model(payload) {
            self.model = Some(m);
            return false;
        }
        if !self.in_turn
            && is_handshake_error(payload)
            && let Some(msg) = payload.get("error").and_then(rpc_error_message)
        {
            self.failed = Some(msg);
            if self.harness == "agy" || rpc_id_prefix(payload, "session/new:") || rpc_id_prefix(payload, "session/resume:") {
                self.state = HostState::Unstarted;
                self.done_seq = seq;
            }
            return true;
        }
        false
    }

    fn apply_exit(&mut self, rec: &RingRecord<'_>) -> bool {
        let code = parse_field(rec.text, "exit")
            .and_then(|v| v.as_i64())
            .and_then(|c| i32::try_from(c).ok());
        self.exit_code = code;
        self.state = HostState::Exited;
        self.in_turn = false;
        self.active_prompt = None;
        self.superseded_prompts.clear();
        self.asks.clear();
        if let Some(c) = code
            && c != 0
            && self.failed.is_none()
        {
            self.failed = Some(format!("exited {c}"));
        }
        true
    }

    fn begin_turn(&mut self, seq: u64) {
        self.last_turn_seq = Some(seq);
        self.in_turn = true;
        self.failed = None;
        self.plan_offer = None;
        self.state = if self.asks.is_empty() { HostState::Running } else { HostState::Ask };
    }

    fn finish_turn(&mut self, seq: u64, payload: &Json) {
        self.done_seq = seq;
        self.turns = self.turns.saturating_add(1);
        if let Some(reason) = result_error(payload) {
            self.failed = Some(reason);
        }
        self.in_turn = false;
        self.saw_init = true;
        self.state = if self.asks.is_empty() { HostState::Idle } else { HostState::Ask };
    }

    fn resolve_ask(&mut self, id: &str) -> Option<RingEntry> {
        let removed = self.asks.remove(id)?;
        if self.asks.is_empty() && self.state == HostState::Ask {
            self.state = if self.in_turn { HostState::Running } else { HostState::Idle };
        }
        Some(removed)
    }

    fn json(&self, updated: f64) -> Json {
        let asks_bytes: usize = self.asks.values().map(|entry| entry.text.len()).sum();
        let mut status = json!({
            "harness": self.harness,
            "hostRun": self.host_run,
            "state": self.state.as_str(),
            "seq": self.seq,
            "seqReserved": self.seq_reserved,
            "turnSeq": self.last_turn_seq,
            "doneSeq": self.done_seq,
            "turns": self.turns,
            "attention": self.asks.len(),
            "asksBytes": asks_bytes,
            "failed": self.failed,
            "planOffer": self.plan_offer,
            "exitCode": self.exit_code,
            "lastRequest": self.last_request,
            "updated": updated,
        });
        if let Some(model) = &self.model {
            status["model"] = json!(model);
        }
        status
    }
}

pub struct RingStore {
    status: StatusTracker,
    log_path: Option<PathBuf>,
    verified_log_offset: u64,
    seen_uuids: HashMap<String, u64>,
    handshake: Vec<RingEntry>,
    turns: VecDeque<RingTurn>,
    last_finished: Option<RingTurn>,
    pending_tasks: VecDeque<RingEntry>,
    settings: [Option<RingEntry>; 2],
}

/// A borrowed host record. Only retained records need an owned copy.
pub struct RingRecord<'a> {
    pub seq: u64,
    pub kind: &'a str,
    pub text: &'a str,
}

impl From<&RingRecord<'_>> for RingEntry {
    fn from(record: &RingRecord<'_>) -> Self {
        Self { seq: record.seq, text: record.text.to_owned() }
    }
}

impl RingStore {
    /// A ring numbering on from BASE, exactly: `initial_seq` for a `--ring`
    /// host, the journal's last seq for a journal's hot tail; its prompts'
    /// request ids above `request_floor`, the journal's last.
    pub fn open_unwritten(dir: &Path, log_path: Option<PathBuf>, base: u64, request_floor: u64, harness: String, host_run: String) -> Self {
        let verified_log_offset = log::log_size(log_path.as_deref());
        let status = StatusTracker::new_unwritten(dir, base, request_floor, harness, host_run);
        Self {
            status,
            log_path,
            verified_log_offset,
            seen_uuids: HashMap::new(),
            handshake: Vec::new(),
            turns: VecDeque::new(),
            last_finished: None,
            pending_tasks: VecDeque::new(),
            settings: [None, None],
        }
    }

    #[cfg(test)]
    pub fn open(
        dir: &Path,
        log_path: Option<PathBuf>,
        seq_floor: u64,
        harness: String,
        host_run: String,
    ) -> Result<Self, String> {
        let store = Self::open_unwritten(dir, log_path, initial_seq(dir, seq_floor), 0, harness, host_run);
        store.publish_status()?;
        Ok(store)
    }

    pub fn publish_status(&self) -> Result<(), String> {
        let status = self.status.json(super::now());
        super::write_atomic(&self.status.dir.join("status.json"), &status.to_string())
    }

    pub const fn last_numbered(&self) -> u64 {
        self.status.seq
    }

    pub fn keep(&mut self, records: &[RingRecord<'_>]) -> Result<(), String> {
        let mut dirty = false;
        for rec in records {
            self.status.seq = self.status.seq.max(rec.seq);
            dirty |= self.apply(rec);
        }
        if self.status.seq >= self.status.seq_reserved {
            self.status.seq_reserved = self.status.seq.saturating_add(SEQ_RESERVE);
            dirty = true;
        }
        if dirty {
            self.publish_status()?;
        }
        Ok(())
    }

    fn active_turn(&self) -> Option<&RingTurn> {
        self.turns.back().filter(|t| !t.finished)
    }

    fn active_turn_mut(&mut self) -> Option<&mut RingTurn> {
        self.turns.back_mut().filter(|t| !t.finished)
    }

    fn active_turn_seq(&self) -> Option<u64> {
        self.active_turn().and_then(|t| t.records.first()).map(|e| e.seq)
    }

    /// The attachment ID's acknowledgement, the host's status in it: KIND
    /// (`ring`, or `coldSummary` for a journal's hot tail) says what was replayed.
    pub fn ack_json(&self, id: u64, harness: bool, kind: &str) -> Json {
        let mut ack = json!({
            "attached": id,
            kind: true,
            "state": self.status.state.as_str(),
            "seq": self.status.seq,
            "turnSeq": self.active_turn_seq(),
            "doneSeq": self.status.done_seq,
            "turns": self.status.turns,
            "lastRequest": self.status.last_request,
        });
        if !harness {
            ack["notesOnly"] = json!(true);
        }
        ack
    }

    /// Return one atomic chat snapshot: `(RECORDS, META)`.
    ///
    /// `META.logEnd` is always an exact byte offset in `META.logPath` (never
    /// `null`/EOF): strictly before the oldest held turn, or the host's last
    /// verified complete newline offset when no turns are held.
    #[cfg(test)]
    pub fn chat_snapshot(&mut self) -> (Vec<String>, Json) {
        self.chat_snapshot_query(SnapshotQuery::Full { upto: None })
    }

    fn insert_entries<'a>(
        merged: &mut BTreeMap<u64, &'a str>,
        entries: impl IntoIterator<Item = &'a RingEntry>,
        from: u64,
    ) {
        for entry in entries {
            if entry.seq >= from {
                merged.insert(entry.seq, entry.text.as_str());
            }
        }
    }

    pub fn replay(&mut self, from: u64, each: impl FnMut(&str) -> bool) -> bool {
        self.refresh_log();
        let mut merged = BTreeMap::new();
        insert_slice(&mut merged, &self.handshake, from, None);
        let mut turns = self.last_finished.iter().chain(&self.turns);
        if from == 0 {
            // Cold attach needs just the most recent completed turn and the active turn.
            if let Some(done) = turns.rfind(|t| t.finished) {
                insert_slice(&mut merged, &done.records, 0, None);
            }
            if let Some(active) = self.active_turn() {
                insert_slice(&mut merged, &active.records, 0, None);
            }
        } else {
            for turn in turns {
                insert_slice(&mut merged, &turn.records, from, None);
            }
        }
        let retained = self.status.asks.values()
            .chain(self.settings.iter().flatten())
            .chain(&self.pending_tasks);
        Self::insert_entries(&mut merged, retained, from);
        merged.into_values().all(each)
    }

    fn apply(&mut self, rec: &RingRecord<'_>) -> bool {
        match rec.kind {
            "note" => self.apply_note(rec),
            "in" => self.apply_in(rec),
            "written" => {
                self.push_turn(rec);
                false
            }
            "out" => self.apply_out(rec),
            "exit" => self.apply_exit(rec),
            _ => false,
        }
    }

    fn apply_note(&mut self, rec: &RingRecord<'_>) -> bool {
        let Some(note) = parse_field(rec.text, "note") else {
            self.push_turn(rec);
            return false;
        };
        let dirty = self.status.apply_note(&note);
        match note.get("type").and_then(Json::as_str) {
            Some("run") => self.push_handshake(rec),
            Some("log") if let Some(path) = note.get("path").and_then(Json::as_str)
                && !path.is_empty() => self.set_log_path(PathBuf::from(path)),
            _ => self.push_turn(rec),
        }
        dirty
    }

    fn apply_in(&mut self, rec: &RingRecord<'_>) -> bool {
        let mut dirty = false;
        let mut resolved_ask = None;
        let mut user_input = false;
        let mut steer_id = None;
        if let Some(payload) = parse_field(rec.text, "in") {
            let (d, ask) = self.status.apply_in(rec.seq, &payload);
            dirty = d;
            resolved_ask = ask;
            let is_steer = payload.get("method").and_then(Json::as_str) == Some("turn/steer");
            if is_steer {
                steer_id = payload.get("id").and_then(Json::as_str).map(ToOwned::to_owned);
            }
            user_input = is_input_turn_start(&payload) || is_steer;
            if self.active_turn().is_none() && self.status.in_turn {
                let uuid = payload.get("uuid").and_then(Json::as_str).map(ToOwned::to_owned);
                self.begin_turn_ring(uuid);
            }
        }
        if let Some(active) = self.active_turn_mut() {
            if user_input {
                active.anchors.note_input(rec.seq);
            }
            if let Some(id) = steer_id {
                active.anchors.note_steer_request(id, rec.seq);
            }
            if let Some(ask) = resolved_ask {
                active.anchors.note_resolved_ask(rec.seq, ask);
            }
            self.push_turn(rec);
        } else {
            self.push_handshake(rec);
        }
        dirty
    }

    fn apply_out(&mut self, rec: &RingRecord<'_>) -> bool {
        let (payload, settings) = output(rec.text, !self.status.in_turn);
        for (slot, set) in self.settings.iter_mut().zip(settings) {
            if set {
                *slot = Some(rec.into());
            }
        }
        let Some(payload) = payload else {
            self.push_turn(rec);
            return false;
        };
        self.apply_out_payload(rec, &payload)
    }

    fn apply_out_payload(&mut self, rec: &RingRecord<'_>, payload: &Json) -> bool {
        let idle = !self.status.in_turn;
        let kind = payload.get("type").and_then(Json::as_str);
        let method = payload.get("method").and_then(Json::as_str);
        let end = is_turn_end(kind, method, payload, !idle);
        let handshake = handshake_out(kind, method, payload, idle, self.status.saw_init);
        let (dirty, resolved_ask) = if self.status.consume_agy_prompt_reply(payload) {
            (false, None)
        } else if end {
            self.status.finish_turn(rec.seq, payload);
            (true, None)
        } else {
            self.status.apply_out(rec, kind, method, payload, handshake)
        };
        // A superseded reply is still part of the wire history, but it
        // cannot finish the active prompt.
        if end && !self.status.in_turn {
            if idle && self.active_turn().is_none() {
                self.begin_turn_ring(None);
            }
            self.finish_turn_ring(rec, method, payload);
        } else {
            self.track_turn(rec.seq, kind, method, payload);
            if let Some(ask) = resolved_ask
                && let Some(active) = self.active_turn_mut()
            {
                active.anchors.note_resolved_ask(rec.seq, ask);
            }
            let startup = matches!(handshake, Handshake::FirstInit | Handshake::Reply)
                || (idle && (is_handshake_error(payload) || rpc_id_prefix(payload, "initialize:")));
            self.retain_output(rec, kind, payload, startup);
        }
        dirty
    }

    fn retain_output(&mut self, rec: &RingRecord<'_>, kind: Option<&str>, payload: &Json, startup: bool) {
        if startup {
            self.push_handshake(rec);
            if let Some(path) = payload.pointer("/result/thread/path").and_then(Json::as_str)
                && !path.is_empty()
            {
                self.set_log_path(PathBuf::from(path));
            }
        } else if !self.status.in_turn && is_claude_task_event(kind, payload) {
            if self.pending_tasks.len() >= PENDING_TASKS_CAP {
                self.pending_tasks.pop_front();
            }
            self.pending_tasks.push_back(rec.into());
        } else {
            self.push_turn(rec);
        }
    }

    fn track_turn(&mut self, seq: u64, kind: Option<&str>, method: Option<&str>, payload: &Json) {
        let codex_start = (method == Some("turn/started"))
            .then(|| payload.pointer("/params/turn/id").and_then(Json::as_str))
            .flatten()
            .map(|tid| format!("codex:start:{tid}"));
        if let Some(active) = self.active_turn_mut() {
            if active.start_uuid.is_none() && codex_start.is_some() {
                active.start_uuid = codex_start;
            }
        } else if self.status.in_turn {
            self.begin_turn_ring(codex_start);
        }
        let Some(active) = self.active_turn_mut() else { return };
        if method == Some("turn/started") {
            active.anchors.note_turn_start(seq);
        } else if method == Some("item/completed") {
            if let Some(id) = payload.pointer("/params/item/id").and_then(Json::as_str) {
                active.anchors.note_item_end(id, seq);
            }
            if payload.pointer("/params/item/type").and_then(Json::as_str) == Some("agentMessage") {
                active.anchors.note_completed_agent_message(seq);
            }
        } else if rpc_id_prefix(payload, "turn/steer:")
            && let Some(id) = payload.get("id").and_then(Json::as_str)
        {
            active.anchors.note_steer_reply(id, seq);
        }
        if matches!(kind, Some("assistant" | "user"))
            && let Some(uuid) = payload.get("uuid").and_then(Json::as_str)
        {
            active.end_uuid = Some(uuid.to_owned());
        } else if kind == Some("stream_event")
            && payload.pointer("/event/type").and_then(Json::as_str) == Some("message_start")
        {
            active.end_uuid = None;
            active.anchors.note_message_start(seq);
        }
        if (kind == Some("assistant") && payload.get("error").is_some_and(|v| !v.is_null()))
            || (kind == Some("system") && payload.get("status").and_then(Json::as_str) == Some("compacting"))
        {
            active.anchors.note_sticky(seq);
        }
    }

    fn apply_exit(&mut self, rec: &RingRecord<'_>) -> bool {
        self.turns.clear();
        self.last_finished = None;
        self.pending_tasks.clear();
        self.seen_uuids.clear();
        self.status.apply_exit(rec)
    }

    fn begin_turn_ring(&mut self, start_uuid: Option<String>) {
        self.refresh_log();
        let start_log_offset = self.log_path.is_some().then_some(self.verified_log_offset);
        let mut turn = RingTurn::new(start_uuid, start_log_offset);
        for pending in self.pending_tasks.drain(..) {
            push_entry(&mut turn.records, pending);
        }
        self.turns.push_back(turn);
    }

    fn finish_turn_ring(&mut self, rec: &RingRecord<'_>, method: Option<&str>, payload: &Json) {
        if let Some(active) = self.active_turn_mut() {
            if method == Some("turn/completed")
                && let Some(tid) = payload.pointer("/params/turn/id").and_then(Json::as_str)
            {
                active.end_uuid = Some(format!("codex:done:{tid}"));
            }
            active.anchors.note_turn_end(rec.seq);
            push_entry(&mut active.records, rec.into());
            active.finished = true;
        }
        self.refresh_log();
    }

    fn push_handshake(&mut self, rec: &RingRecord<'_>) {
        if self.handshake.len() < HANDSHAKE_CAP {
            push_entry(&mut self.handshake, rec.into());
        }
    }

    fn push_turn(&mut self, rec: &RingRecord<'_>) {
        if let Some(active) = self.active_turn_mut() {
            active.anchors.note_stream_delta_if_first(rec.seq, rec.text);
            if rec.text.contains("\"item/started\"")
                && let Some(out) = parse_field(rec.text, "out")
                && let Some(id) = out.pointer("/params/item/id").and_then(Json::as_str)
            {
                active.anchors.note_item_start(id.to_owned(), rec.seq);
            } else if rec.text.contains("\"item/reasoning/summaryTextDelta\"")
                && let Some(out) = parse_field(rec.text, "out")
                && let Some(id) = out.pointer("/params/itemId").and_then(Json::as_str)
                && out.pointer("/params/delta").and_then(Json::as_str).is_some_and(|s| !s.is_empty())
            {
                active.anchors.note_reasoning_delta(id.to_owned(), rec.seq);
            }
            push_entry(&mut active.records, rec.into());
        }
    }
}

fn previous_status(dir: &Path) -> Json {
    std::fs::read_to_string(dir.join("status.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn initial_seq(dir: &Path, seq_floor: u64) -> u64 {
    let previous = previous_status(dir);
    let seq = previous["seq"].as_u64().unwrap_or(0);
    let reserved = previous["seqReserved"].as_u64().unwrap_or(0);
    let (from_journal, _) = journal_tip(&dir.join("journal.jsonl"));
    seq_floor.max(seq).max(reserved).max(from_journal)
}

/// The last seq of the journal at PATH and its prompts' last request id,
/// 0 for none, in one read: a resumed host numbers on above both.
pub fn journal_tip(path: &Path) -> (u64, u64) {
    let Ok(file) = File::open(path) else { return (0, 0) };
    let mut tip = (0, 0);
    for doc in BufReader::new(file).lines().map_while(Result::ok).filter_map(|line| serde_json::from_str::<Json>(&line).ok()) {
        tip.0 = tip.0.max(doc.get("seq").and_then(Json::as_u64).unwrap_or(0));
        tip.1 = tip.1.max(doc.pointer("/in/romacsRequest").and_then(Json::as_u64).unwrap_or(0));
    }
    tip
}
