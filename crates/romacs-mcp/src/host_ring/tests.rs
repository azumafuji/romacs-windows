use super::*;
use super::log::log_size;
use std::io::Write;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("romacs-ring-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rec(seq: u64, kind: &'static str, body: &Json) -> (u64, &'static str, String) {
    (seq, kind, json!({kind: body, "seq": seq, "t": 1.0}).to_string())
}

fn keep_one(store: &mut RingStore, seq: u64, kind: &'static str, body: &Json) {
    let (s, k, text) = rec(seq, kind, body);
    store.keep(&[RingRecord { seq: s, kind: k, text: &text }]).unwrap();
}

fn append_log(path: &Path, line: &Json) {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    writeln!(f, "{line}").unwrap();
}

fn replay_vec(store: &mut RingStore, from: u64) -> Vec<Json> {
    let mut out = Vec::new();
    assert!(store.replay(from, |line| {
        out.push(serde_json::from_str(line).unwrap());
        true
    }));
    out
}

#[test]
fn unanswered_requests_survive_their_turn_once_and_clear_on_reply_or_exit() {
    let dir = temp_dir("requests");
    let mut ring = RingStore::open(&dir, None, 0, "codex".into(), "run".into()).unwrap();
    keep_one(&mut ring, 1, "in", &json!({"method": "turn/start"}));
    let ask = json!({"method":"item/commandExecution/requestApproval", "id":9});
    keep_one(&mut ring, 2, "out", &ask);
    keep_one(&mut ring, 3, "out", &ask);
    keep_one(&mut ring, 4, "out", &json!({"method": "turn/completed"}));

    let (snapshot, meta) = ring.chat_snapshot();
    assert_eq!(meta["state"], "ask");
    assert_eq!(snapshot, [rec(3, "out", &ask).2]);
    let status = read_status(&dir);
    assert_eq!(status["attention"], 1);
    assert_eq!(status["asksBytes"], snapshot[0].len());
    assert_eq!(replay_vec(&mut ring, 3).len(), 2);

    keep_one(&mut ring, 5, "in", &json!({"id":9, "result":{}}));
    assert!(ring.chat_snapshot().0.is_empty());
    assert_eq!(read_status(&dir)["state"], "idle");
    keep_one(&mut ring, 6, "out", &ask);
    keep_one(&mut ring, 7, "exit", &json!(5));
    assert!(ring.chat_snapshot().0.is_empty());
    let status = read_status(&dir);
    assert_eq!(status["state"], "exited");
    assert_eq!(status["failed"], "exited 5");
    assert_eq!(status["attention"], 0);
    assert_eq!(status["asksBytes"], 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ring_drops_finished_turn_only_on_complete_log_evidence() {
    let dir = temp_dir("evidence");
    let log = dir.join("claude.jsonl");
    append_log(&log, &json!({"type": "user", "uuid": "u-0"}));
    let initial_end = log_size(Some(&log));
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    keep_one(&mut store, 1, "note", &json!({"type": "run", "harness": "claude"}));
    keep_one(&mut store, 2, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1"}));
    assert_eq!(store.status.state, HostState::Idle);

    // Turn 1: thinking + text blocks with distinct uuids, plus an ask.
    keep_one(&mut store, 3, "in", &json!({"type": "user", "uuid": "u-1", "message": {"role": "user", "content": "hi"}}));
    keep_one(&mut store, 4, "out", &json!({"type": "assistant", "uuid": "a-1-think", "message": {"id": "m1"}}));
    keep_one(&mut store, 5, "out", &json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool"}}));
    let status_ask: Json = serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap();
    assert_eq!(status_ask["attention"], 1);
    assert!(status_ask["asksBytes"].as_u64().unwrap() > 0);

    keep_one(&mut store, 6, "in", &json!({"type": "control_response", "response": {"request_id": "r1"}}));
    keep_one(&mut store, 7, "out", &json!({"type": "assistant", "uuid": "a-1-text", "message": {"id": "m1"}}));
    keep_one(&mut store, 8, "out", &json!({"type": "result", "subtype": "success"}));
    assert_eq!(store.status.state, HostState::Idle);
    assert_eq!(store.turns.len(), 1);

    // Log has not flushed Turn 1 yet: snapshot keeps Turn 1 and bounds log at initial_end.
    let (snap1, meta1) = store.chat_snapshot();
    assert_eq!(snap1.len(), 6);
    assert_eq!(meta1["logEnd"], initial_end);
    assert_eq!(meta1["boundaryUuid"], "u-1");

    // Half-flushed log (user + thinking, missing final a-1-text): Turn 1 stays in ring.
    append_log(&log, &json!({"type": "user", "uuid": "u-1"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-1-think"}));
    let (snap2, meta2) = store.chat_snapshot();
    assert_eq!(snap2.len(), 6);
    assert_eq!(meta2["logEnd"], initial_end);

    // Turn 2 starts before Turn 1 finishes flushing: both turns stay in ring, logEnd still cuts before u-1.
    keep_one(&mut store, 9, "in", &json!({"type": "user", "uuid": "u-2"}));
    let (snap3, meta3) = store.chat_snapshot();
    assert_eq!(snap3.len(), 7);
    assert_eq!(meta3["logEnd"], initial_end);
    assert_eq!(meta3["boundaryUuid"], "u-1");

    // Split final line without newline: Turn 1 must STILL stay in ring.
    let full_a1 = format!("{}\n", json!({"type": "assistant", "uuid": "a-1-text"}));
    let mid = full_a1.len() / 2;
    std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(&full_a1.as_bytes()[..mid]).unwrap();
    let (snap_split, _) = store.chat_snapshot();
    assert_eq!(snap_split.len(), 7);

    // Complete the newline: Turn 1 drops on exact evidence; Turn 2 remains and logEnd advances past Turn 1.
    std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(&full_a1.as_bytes()[mid..]).unwrap();
    let after_turn1 = log_size(Some(&log));
    let (snap4, meta4) = store.chat_snapshot();
    assert_eq!(snap4.len(), 1);
    assert_eq!(meta4["logEnd"], after_turn1);
    assert_eq!(meta4["boundaryUuid"], "u-2");

    // Once Turn 2 finishes and flushes completely, ring is empty and logEnd is the exact verified offset.
    keep_one(&mut store, 10, "out", &json!({"type": "assistant", "uuid": "a-2"}));
    keep_one(&mut store, 11, "out", &json!({"type": "result", "subtype": "success"}));
    append_log(&log, &json!({"type": "user", "uuid": "u-2"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-2"}));
    let after_turn2 = log_size(Some(&log));
    let (snap5, meta5) = store.chat_snapshot();
    assert!(snap5.is_empty());
    assert_eq!(meta5["logEnd"], after_turn2);
    assert_eq!(meta5["logPath"], log.to_str().unwrap());

    let status: Json = serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["state"], "idle");
    assert_eq!(status["asksBytes"], 0);
    assert_eq!(status["doneSeq"], 11);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ring_never_drops_turn_before_evidence() {
    let dir = temp_dir("no-drop");
    let log = dir.join("claude.jsonl");
    append_log(&log, &json!({"type": "user", "uuid": "u-0"}));
    let prior_end = log_size(Some(&log));
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    // Keep several large unevidenced turns: none are dropped without exact log evidence.
    for i in 1u64..=4 {
        let base = i * 10;
        keep_one(&mut store, base, "in", &json!({"type": "user", "uuid": format!("u-{i}")}));
        keep_one(&mut store, base + 1, "out", &json!({"type": "assistant", "uuid": format!("a-{i}"), "text": "x".repeat(65536)}));
        keep_one(&mut store, base + 2, "out", &json!({"type": "result", "subtype": "success"}));
    }
    assert_eq!(store.turns.len(), 4);
    let (snap, meta) = store.chat_snapshot();
    assert_eq!(snap.len(), 12);
    assert_eq!(meta["logEnd"], prior_end);
    assert_eq!(meta["boundaryUuid"], "u-1");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interrupted_stream_stays_in_ring_until_next_turn_starts_in_log() {
    let dir = temp_dir("interrupted-stream");
    let log = dir.join("claude.jsonl");
    append_log(&log, &json!({"type": "user", "uuid": "u-0"}));
    let prior_end = log_size(Some(&log));
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    // Turn 1: earlier assistant block, then new message_start + streamed text interrupted before its uuid.
    keep_one(&mut store, 1, "in", &json!({"type": "user", "uuid": "u-1"}));
    keep_one(&mut store, 2, "out", &json!({"type": "assistant", "uuid": "a-1-think", "message": {"id": "m-1"}}));
    keep_one(&mut store, 3, "out", &json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m-1"}}}));
    keep_one(&mut store, 4, "out", &json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"text": "streamed-tail"}}}));
    keep_one(&mut store, 5, "out", &json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": ["interrupted"]}));

    // Log has user + thinking prefix (same message.id and assistant offset > start), NOT the final block.
    append_log(&log, &json!({"type": "user", "uuid": "u-1"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-1-think", "message": {"id": "m-1"}}));

    // Neither message_start id nor assistant offset nor prior end_uuid may prune Turn 1.
    let (snap1, meta1) = store.chat_snapshot();
    assert_eq!(store.turns.len(), 1);
    assert_eq!(snap1.len(), 5);
    assert_eq!(meta1["logEnd"], prior_end);

    // Once Turn 2 begins and Turn 2's start uuid lands in the log after u-1, Turn 1 is proven and prunes.
    keep_one(&mut store, 6, "in", &json!({"type": "user", "uuid": "u-2"}));
    let u2_off = log_size(Some(&log));
    append_log(&log, &json!({"type": "user", "uuid": "u-2"}));
    let (snap2, meta2) = store.chat_snapshot();
    assert_eq!(store.turns.len(), 1);
    assert_eq!(snap2.len(), 1);
    assert_eq!(meta2["logEnd"], u2_off);
    assert_eq!(meta2["boundaryUuid"], "u-2");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_initialize_answer_is_kept_in_the_handshake_while_starting() {
    let dir = temp_dir("initialize");
    let mut agy = RingStore::open(&dir, None, 0, "agy".into(), "run-i".into()).unwrap();
    keep_one(&mut agy, 1, "out", &json!({"jsonrpc": "2.0", "id": "initialize:1", "result": {}}));
    assert_eq!(agy.status.state, HostState::Starting);
    let seqs = |agy: &mut RingStore| replay_vec(agy, 0).iter().filter_map(|v| v["seq"].as_u64()).collect::<Vec<_>>();
    assert_eq!(seqs(&mut agy), [1]);
    keep_one(&mut agy, 2, "out", &json!({"jsonrpc": "2.0", "id": "session/new:2", "result": {"sessionId": "s1"}}));
    assert_eq!(agy.status.state, HostState::Idle);
    assert_eq!(seqs(&mut agy), [1, 2]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn seq_reserved_advances_and_prevents_reuse_across_runs() {
    let dir = temp_dir("seq-reserve");
    let mut store = RingStore::open(&dir, None, 0, "claude".into(), "run-1".into()).unwrap();
    assert_eq!(store.last_numbered(), 0);
    keep_one(&mut store, 5, "out", &json!({"type": "assistant"}));
    drop(store);

    let mut next = RingStore::open(&dir, None, 0, "claude".into(), "run-2".into()).unwrap();
    assert_eq!(next.last_numbered(), SEQ_RESERVE);
    keep_one(&mut next, SEQ_RESERVE * 2, "out", &json!({"type": "assistant"}));
    let status: Json = serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["seqReserved"], SEQ_RESERVE * 3);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reconnect_mid_turn_replays_missing_records_without_gap() {
    let dir = temp_dir("reconnect");
    let log = dir.join("claude.jsonl");
    append_log(&log, &json!({"type": "user", "uuid": "u-0"}));
    let mut store = RingStore::open(&dir, Some(log), 100, "claude".into(), "run-1".into()).unwrap();
    keep_one(&mut store, 101, "in", &json!({"type": "user", "uuid": "u-1"}));
    keep_one(&mut store, 102, "out", &json!({"type": "assistant", "uuid": "a-1"}));
    keep_one(&mut store, 103, "out", &json!({"type": "result", "subtype": "success"}));
    let r = replay_vec(&mut store, 102);
    let seqs: Vec<u64> = r.iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert_eq!(seqs, vec![102, 103]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn codex_and_agy_turn_boundaries_update_state() {
    let dir = temp_dir("multi-harness");
    let mut store = RingStore::open(&dir, None, 0, "claude".into(), "run-1".into()).unwrap();
    keep_one(&mut store, 1, "out", &json!({"method": "turn/started"}));
    assert_eq!(store.status.state, HostState::Running);
    keep_one(&mut store, 2, "out", &json!({"method": "turn/completed"}));
    assert_eq!(store.status.state, HostState::Idle);
    assert_eq!(store.status.done_seq, 2);

    keep_one(&mut store, 3, "in", &json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt"}));
    assert_eq!(store.status.state, HostState::Running);
    keep_one(&mut store, 4, "out", &json!({"jsonrpc": "2.0", "id": 1, "result": {"stopReason": "end_turn"}}));
    assert_eq!(store.status.state, HostState::Idle);
    assert_eq!(store.status.done_seq, 4);
    std::fs::remove_dir_all(dir).unwrap();
}

fn read_status(dir: &Path) -> Json {
    serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap()
}

#[test]
fn codex_and_agy_status_tracker_writes_status_json() {
    let dir = temp_dir("codex-status");
    let mut codex = RingStore::open(&dir, None, 0, "codex".into(), "run-c".into()).unwrap();
    assert_eq!(read_status(&dir)["state"], "starting");
    keep_one(&mut codex, 1, "out", &json!({"id": "initialize:1", "result": {}}));
    assert_eq!(read_status(&dir)["state"], "starting");
    keep_one(&mut codex, 2, "out", &json!({"id": "thread/start:2", "result": {"thread": {"id": "t1"}, "model": "gpt-5.4"}}));
    let st = read_status(&dir);
    assert_eq!(st["state"], "idle");
    assert_eq!(st["harness"], "codex");
    assert_eq!(st["hostRun"], "run-c");
    assert_eq!(st["model"], "gpt-5.4");
    keep_one(&mut codex, 3, "in", &json!({"method": "turn/start", "id": "turn/start:3", "params": {"input": []}}));
    assert_eq!(read_status(&dir)["state"], "running");
    assert_eq!(read_status(&dir)["turnSeq"], 3);
    keep_one(&mut codex, 4, "out", &json!({"method": "item/commandExecution/requestApproval", "id": 9, "params": {}}));
    assert_eq!(read_status(&dir)["state"], "ask");
    assert_eq!(read_status(&dir)["attention"], 1);
    keep_one(&mut codex, 5, "out", &json!({"method": "serverRequest/resolved", "params": {"requestId": 9}}));
    assert_eq!(read_status(&dir)["state"], "running");
    keep_one(&mut codex, 6, "out", &json!({"method": "turn/completed", "params": {"turn": {"status": "failed", "error": {"message": "boom"}}}}));
    let st = read_status(&dir);
    assert_eq!(st["state"], "idle");
    assert_eq!(st["doneSeq"], 6);
    assert_eq!(st["failed"], "boom");
    assert_eq!(st["turns"], 1);
    std::fs::remove_dir_all(dir).unwrap();

    let adir = temp_dir("agy-status");
    let mut agy = RingStore::open(&adir, None, 0, "agy".into(), "run-a".into()).unwrap();
    keep_one(&mut agy, 1, "out", &json!({"jsonrpc": "2.0", "id": "session/new:2", "result": {"sessionId": "s1"}}));
    assert_eq!(read_status(&adir)["state"], "idle");
    keep_one(&mut agy, 2, "in", &json!({"jsonrpc": "2.0", "id": "session/prompt:3", "method": "session/prompt"}));
    assert_eq!(read_status(&adir)["state"], "running");
    keep_one(&mut agy, 3, "out", &json!({"jsonrpc": "2.0", "id": "p1", "method": "session/request_permission"}));
    assert_eq!(read_status(&adir)["state"], "ask");
    keep_one(&mut agy, 4, "in", &json!({"jsonrpc": "2.0", "id": "p1", "result": {"outcome": {"optionId": "allow_once"}}}));
    assert_eq!(read_status(&adir)["state"], "running");
    keep_one(&mut agy, 5, "out", &json!({"jsonrpc": "2.0", "id": "session/prompt:3", "error": {"message": "limit"}}));
    let st = read_status(&adir);
    assert_eq!(st["state"], "idle");
    assert_eq!(st["doneSeq"], 5);
    assert_eq!(st["failed"], "limit");
    assert_eq!(st["turns"], 1);
    // A later run of the session counts on from the turns it ended.
    let mut again = RingStore::open(&adir, None, 5, "agy".into(), "run-b".into()).unwrap();
    keep_one(&mut again, 6, "in", &json!({"jsonrpc": "2.0", "id": "session/prompt:7", "method": "session/prompt"}));
    keep_one(&mut again, 7, "out", &json!({"jsonrpc": "2.0", "id": "session/prompt:7", "result": {"stopReason": "end_turn"}}));
    assert_eq!(read_status(&adir)["turns"], 2);
    std::fs::remove_dir_all(adir).unwrap();
}

#[test]
fn status_tracker_parity_steer_plan_offer_and_auth_refusal() {
    // S5A-02: agy steering supersedes old prompt id; cancelled old reply must not end turn.
    let sdir = temp_dir("agy-steer");
    let mut agy = RingStore::open(&sdir, None, 0, "agy".into(), "run-s".into()).unwrap();
    keep_one(&mut agy, 1, "out", &json!({"jsonrpc": "2.0", "id": "session/new:2", "result": {"sessionId": "s1"}}));
    keep_one(&mut agy, 2, "in", &json!({"jsonrpc": "2.0", "id": "session/prompt:3", "method": "session/prompt"}));
    keep_one(&mut agy, 3, "in", &json!({"jsonrpc": "2.0", "id": "session/prompt:4", "method": "session/prompt"}));
    keep_one(&mut agy, 4, "out", &json!({"jsonrpc": "2.0", "id": "session/prompt:3", "result": {"stopReason": "cancelled"}}));
    let interim = read_status(&sdir);
    assert_eq!(interim["state"], "running");
    assert_eq!(interim["turnSeq"], 3);
    assert_eq!(interim["doneSeq"], 0);
    assert!(interim["failed"].is_null());
    keep_one(&mut agy, 5, "out", &json!({"jsonrpc": "2.0", "id": "session/prompt:4", "result": {"stopReason": "end_turn"}}));
    let done = read_status(&sdir);
    assert_eq!(done["state"], "idle");
    assert_eq!(done["doneSeq"], 5);
    assert!(done["failed"].is_null());
    std::fs::remove_dir_all(sdir).unwrap();

    // S5A-03: Codex item/completed plan sets planOffer; new turn or plan-off note clears it.
    let pdir = temp_dir("codex-plan");
    let mut codex = RingStore::open(&pdir, None, 0, "codex".into(), "run-p".into()).unwrap();
    keep_one(&mut codex, 1, "out", &json!({"id": "thread/start:2", "result": {"thread": {"id": "t1"}}}));
    keep_one(&mut codex, 2, "in", &json!({"method": "turn/start", "id": "turn/start:3"}));
    keep_one(&mut codex, 3, "out", &json!({"method": "item/completed", "params": {"item": {"id": "p1", "type": "plan", "text": "1. Plan"}}}));
    keep_one(&mut codex, 4, "out", &json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}));
    let offered = read_status(&pdir);
    assert_eq!(offered["state"], "idle");
    assert_eq!(offered["planOffer"], 3);
    keep_one(&mut codex, 5, "note", &json!({"type": "plan", "on": false}));
    assert!(read_status(&pdir)["planOffer"].is_null());
    // Mode note clears planOffer too, so re-entering plan mode does not revive it.
    keep_one(&mut codex, 6, "in", &json!({"method": "turn/start", "id": "turn/start:4"}));
    keep_one(&mut codex, 7, "out", &json!({"method": "item/completed", "params": {"item": {"id": "p2", "type": "plan", "text": "2. Plan"}}}));
    keep_one(&mut codex, 8, "out", &json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}));
    assert_eq!(read_status(&pdir)["planOffer"], 7);
    keep_one(&mut codex, 9, "note", &json!({"type": "mode", "mode": "untrusted readOnly user"}));
    assert!(read_status(&pdir)["planOffer"].is_null());
    std::fs::remove_dir_all(pdir).unwrap();

    // S5A-08: agy auth_required on session/new marks unstarted + failed + doneSeq.
    let adir = temp_dir("agy-auth");
    let mut auth = RingStore::open(&adir, None, 0, "agy".into(), "run-auth".into()).unwrap();
    keep_one(&mut auth, 1, "out", &json!({"jsonrpc": "2.0", "id": "initialize:1", "result": {}}));
    keep_one(&mut auth, 2, "out", &json!({"jsonrpc": "2.0", "id": "session/new:2", "error": {"code": -32000, "message": "auth_required"}}));
    let refused = read_status(&adir);
    assert_eq!(refused["state"], "unstarted");
    assert_eq!(refused["failed"], "auth_required");
    assert_eq!(refused["doneSeq"], 2);
    std::fs::remove_dir_all(adir).unwrap();
}

#[test]
fn ring_store_codex_rollout_discovery_and_evidence_and_agy_pruning() {
    // Codex: thread/start discovers rollout path; task_started/task_complete prune turn.
    let cdir = temp_dir("ring-codex");
    let rollout = cdir.join("rollout.jsonl");
    let mut codex = RingStore::open(&cdir, None, 0, "codex".into(), "run-c".into()).unwrap();
    let start = json!({"out": {"id": "thread/start:2", "result": {"thread": {"id": "th1", "path": rollout.to_str().unwrap()}}}, "seq": 1}).to_string();
    let prompt = json!({"in": {"id": "turn/start:3", "method": "turn/start"}, "seq": 2}).to_string();
    let started = json!({"out": {"method": "turn/started", "params": {"turn": {"id": "u1"}}}, "seq": 3}).to_string();
    let done = json!({"out": {"method": "turn/completed", "params": {"turn": {"id": "u1", "status": "completed"}}}, "seq": 4}).to_string();
    codex.keep(&[RingRecord { seq: 1, kind: "out", text: &start }]).unwrap();
    codex.keep(&[RingRecord { seq: 2, kind: "in", text: &prompt }]).unwrap();
    codex.keep(&[RingRecord { seq: 3, kind: "out", text: &started }]).unwrap();
    std::fs::write(&rollout, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"u1\"}}\n").unwrap();
    let (mid_recs, mid_meta) = codex.chat_snapshot();
    assert_eq!(mid_meta["logPath"], rollout.to_str().unwrap());
    assert_eq!(mid_meta["logEnd"], 0);
    assert_eq!(mid_recs.len(), 2);
    // Append task_complete before turn/completed -> pruned immediately, logEnd at EOF.
    let mut f = std::fs::OpenOptions::new().append(true).open(&rollout).unwrap();
    std::io::Write::write_all(&mut f, b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"u1\"}}\n").unwrap();
    codex.keep(&[RingRecord { seq: 4, kind: "out", text: &done }]).unwrap();
    let (end_recs, end_meta) = codex.chat_snapshot();
    assert!(end_recs.is_empty());
    assert_eq!(end_meta["logEnd"], std::fs::metadata(&rollout).unwrap().len());
    std::fs::remove_dir_all(cdir).unwrap();

    // agy: logless ring holds active turn (ignoring superseded cancel) and prunes when finished.
    let adir = temp_dir("ring-agy");
    let mut agy = RingStore::open(&adir, None, 0, "agy".into(), "run-a".into()).unwrap();
    let p1 = json!({"in": {"id": "session/prompt:1", "method": "session/prompt"}, "seq": 1}).to_string();
    let p2 = json!({"in": {"id": "session/prompt:2", "method": "session/prompt"}, "seq": 2}).to_string();
    let c1 = json!({"out": {"id": "session/prompt:1", "result": {"stopReason": "cancelled"}}, "seq": 3}).to_string();
    let d2 = json!({"out": {"id": "session/prompt:2", "result": {"stopReason": "end_turn"}}, "seq": 4}).to_string();
    agy.keep(&[RingRecord { seq: 1, kind: "in", text: &p1 }]).unwrap();
    agy.keep(&[RingRecord { seq: 2, kind: "in", text: &p2 }]).unwrap();
    agy.keep(&[RingRecord { seq: 3, kind: "out", text: &c1 }]).unwrap();
    let (live_recs, live_meta) = agy.chat_snapshot();
    assert_eq!(live_meta["state"], "running");
    assert_eq!(live_recs.len(), 3);
    agy.keep(&[RingRecord { seq: 4, kind: "out", text: &d2 }]).unwrap();
    let (done_recs, done_meta) = agy.chat_snapshot();
    assert_eq!(done_meta["state"], "idle");
    assert!(done_recs.is_empty());
    // S5C-09: cold attach (from 0) replays handshake + last finished turn.
    let cold = replay_vec(&mut agy, 0);
    assert!(cold.iter().any(|v| v["seq"] == 4));
    std::fs::remove_dir_all(adir).unwrap();

    // S5C-05: rollout ahead of turn/started still bounds logEnd before turn 2.
    let rdir = temp_dir("ring-ahead");
    let rlog = rdir.join("rollout.jsonl");
    std::fs::write(&rlog, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"u1\"}}\n").unwrap();
    let before_t2 = std::fs::metadata(&rlog).unwrap().len();
    let mut ahead = RingStore::open(&rdir, Some(rlog.clone()), 0, "codex".into(), "run-r".into()).unwrap();
    let t2 = json!({"in": {"id": "turn/start:4", "method": "turn/start"}, "seq": 5}).to_string();
    ahead.keep(&[RingRecord { seq: 5, kind: "in", text: &t2 }]).unwrap();
    let mut rf = std::fs::OpenOptions::new().append(true).open(&rlog).unwrap();
    std::io::Write::write_all(&mut rf, b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"u2\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"turn two\"}}\n").unwrap();
    let (_recs, meta) = ahead.chat_snapshot();
    assert_eq!(meta["logEnd"], before_t2);
    std::fs::remove_dir_all(rdir).unwrap();

    // S5C-08: failed agy startup error stays in handshake and unstarted snapshot.
    let udir = temp_dir("ring-unstarted");
    let mut unstarted = RingStore::open(&udir, None, 0, "agy".into(), "run-u".into()).unwrap();
    let err = json!({"out": {"id": "session/new:2", "error": {"code": -32000, "message": "auth_required"}}, "seq": 2}).to_string();
    unstarted.keep(&[RingRecord { seq: 2, kind: "out", text: &err }]).unwrap();
    let (snap_recs, snap_meta) = unstarted.chat_snapshot();
    assert_eq!(snap_meta["state"], "unstarted");
    assert!(snap_recs.iter().any(|r| r.contains("auth_required")));
    assert!(replay_vec(&mut unstarted, 0).iter().any(|v| v["seq"] == 2));
    std::fs::remove_dir_all(udir).unwrap();
}

#[test]
fn claude_background_task_completion_between_turns_replaces_stale_turn_on_cold_attach() {
    let dir = temp_dir("claude-bg-between-turns");
    let log = dir.join("claude.jsonl");
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    // Startup + Turn 1 starts a background command and finishes while it is still running.
    keep_one(&mut store, 1, "note", &json!({"type": "run", "harness": "claude"}));
    keep_one(&mut store, 2, "out", &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "romacs-init-1"}}));
    keep_one(&mut store, 3, "in", &json!({"type": "user", "uuid": "u-1", "message": {"role": "user", "content": "review"}}));
    keep_one(&mut store, 4, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5-5"}));
    keep_one(&mut store, 5, "out", &json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "t1", "description": "find", "task_type": "local_bash"}));
    keep_one(&mut store, 6, "out", &json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"is_backgrounded": true}}));
    keep_one(&mut store, 7, "out", &json!({"type": "assistant", "uuid": "a-1", "message": {"id": "m1"}}));
    keep_one(&mut store, 8, "out", &json!({"type": "result", "subtype": "success", "result": "Turn 1 reply"}));
    append_log(&log, &json!({"type": "user", "uuid": "u-1"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-1"}));
    let (snap1, _) = store.chat_snapshot();
    assert!(snap1.is_empty());

    // Between turns (idle): background command finishes, then Claude starts unsolicited Turn 2.
    keep_one(&mut store, 9, "out", &json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"status": "completed", "end_time": 1}}));
    keep_one(&mut store, 10, "out", &json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "t1", "status": "completed", "summary": "done"}));
    keep_one(&mut store, 11, "out", &json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}));
    assert_eq!(store.status.state, HostState::Idle);

    keep_one(&mut store, 12, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5-5"}));
    assert_eq!(store.status.state, HostState::Running);
    assert_eq!(read_status(&dir)["state"], "running");
    keep_one(&mut store, 13, "out", &json!({"type": "assistant", "uuid": "a-2", "message": {"id": "m2"}}));
    let (mid_snap, mid_meta) = store.chat_snapshot();
    assert_eq!(mid_meta["state"], "running");
    assert!(mid_snap.iter().any(|r| r.contains("\"a-2\"")));

    keep_one(&mut store, 14, "out", &json!({"type": "result", "subtype": "success", "result": "[quiet] done"}));
    assert_eq!(store.status.state, HostState::Idle);
    assert_eq!(store.status.turns, 2);
    assert_eq!(store.status.done_seq, 14);

    // Once Turn 2 flushes to the harness log, chat_snapshot prunes Turn 2 cleanly.
    append_log(&log, &json!({"type": "user", "uuid": "u-bg-2"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-2"}));
    let (snap2, meta2) = store.chat_snapshot();
    assert!(snap2.is_empty());
    assert_eq!(meta2["logEnd"], log_size(Some(&log)));

    // Cold attach (from 0) must replay Turn 2 (NOT stale Turn 1 with task_started b1).
    let cold = replay_vec(&mut store, 0);
    let cold_seqs: Vec<u64> = cold.iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert!(!cold_seqs.contains(&5), "stale Turn 1 task_started must not replay: {cold_seqs:?}");
    assert!(!cold_seqs.contains(&7), "stale Turn 1 assistant must not replay: {cold_seqs:?}");
    assert!(cold_seqs.contains(&13), "Turn 2 assistant must replay: {cold_seqs:?}");
    assert_eq!(cold_seqs.last(), Some(&14), "Turn 2 result must be the last replayed record: {cold_seqs:?}");

    // Reconnect from seq 9 replays the completion notices and Turn 2 without gap.
    let reconnect_seqs: Vec<u64> = replay_vec(&mut store, 9).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert_eq!(reconnect_seqs, vec![9, 10, 12, 13, 14]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn claude_idle_task_completion_before_next_turn_is_preserved_on_cold_attach() {
    let dir = temp_dir("claude-idle-task-end");
    let log = dir.join("claude.jsonl");
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    keep_one(&mut store, 1, "note", &json!({"type": "run", "harness": "claude"}));
    keep_one(&mut store, 2, "in", &json!({"type": "user", "uuid": "u-1"}));
    keep_one(&mut store, 3, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1"}));
    keep_one(&mut store, 4, "out", &json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "t1", "task_type": "local_bash", "is_backgrounded": true}));
    keep_one(&mut store, 5, "out", &json!({"type": "assistant", "uuid": "a-1"}));
    keep_one(&mut store, 6, "out", &json!({"type": "result", "subtype": "success"}));
    append_log(&log, &json!({"type": "user", "uuid": "u-1"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-1"}));
    let _ = store.chat_snapshot();

    // Task ends while idle with no follow-up turn yet (e.g., killed or restart mid-gap).
    keep_one(&mut store, 7, "out", &json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"status": "completed", "end_time": 1}}));
    keep_one(&mut store, 8, "out", &json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "t1", "status": "completed"}));
    assert_eq!(store.status.state, HostState::Idle);

    let cold_seqs: Vec<u64> = replay_vec(&mut store, 0).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert!(cold_seqs.contains(&4), "Turn 1 task_started present: {cold_seqs:?}");
    assert!(cold_seqs.contains(&7) && cold_seqs.contains(&8), "idle task completion notices must replay with Turn 1: {cold_seqs:?}");

    let rec_seqs: Vec<u64> = replay_vec(&mut store, 7).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert_eq!(rec_seqs, vec![7, 8]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn claude_unsolicited_turn_followed_by_active_turn_does_not_resurrect_earlier_task() {
    let dir = temp_dir("claude-unsolicited-then-active");
    let log = dir.join("claude.jsonl");
    let mut store = RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    keep_one(&mut store, 1, "note", &json!({"type": "run", "harness": "claude"}));
    keep_one(&mut store, 2, "in", &json!({"type": "user", "uuid": "u-14"}));
    keep_one(&mut store, 3, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1"}));
    keep_one(&mut store, 4, "out", &json!({"type": "system", "subtype": "task_started", "task_id": "b14", "tool_use_id": "t14", "is_backgrounded": true}));
    keep_one(&mut store, 5, "out", &json!({"type": "assistant", "uuid": "a-14"}));
    keep_one(&mut store, 6, "out", &json!({"type": "result", "subtype": "success"}));
    append_log(&log, &json!({"type": "user", "uuid": "u-14"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-14"}));

    // Unsolicited turn completes b14.
    keep_one(&mut store, 7, "out", &json!({"type": "system", "subtype": "task_updated", "task_id": "b14", "patch": {"status": "completed", "end_time": 1}}));
    keep_one(&mut store, 8, "out", &json!({"type": "system", "subtype": "task_notification", "task_id": "b14", "tool_use_id": "t14", "status": "completed"}));
    keep_one(&mut store, 9, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1"}));
    keep_one(&mut store, 10, "out", &json!({"type": "assistant", "uuid": "a-14b"}));
    keep_one(&mut store, 11, "out", &json!({"type": "result", "subtype": "success"}));
    append_log(&log, &json!({"type": "user", "uuid": "u-14b"}));
    append_log(&log, &json!({"type": "assistant", "uuid": "a-14b"}));

    // Next user turn starts and is still running when Romacs restarts (cold attach).
    keep_one(&mut store, 12, "in", &json!({"type": "user", "uuid": "u-17"}));
    keep_one(&mut store, 13, "out", &json!({"type": "assistant", "uuid": "a-17"}));

    let cold_seqs: Vec<u64> = replay_vec(&mut store, 0).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert!(!cold_seqs.contains(&4), "Turn 14 task_started must not be resurrected: {cold_seqs:?}");
    assert!(cold_seqs.contains(&11), "Turn 14b result must be last_finished: {cold_seqs:?}");
    assert!(cold_seqs.contains(&12) && cold_seqs.contains(&13), "active Turn 17 must replay: {cold_seqs:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn claude_resumed_session_keeps_initial_init_in_handshake_and_tracks_later_unsolicited_turn() {
    let dir = temp_dir("claude-resumed-init");
    // Prior run completed 2 turns before this host started.
    std::fs::write(dir.join("status.json"), json!({"seq": 50, "seqReserved": 4096, "doneSeq": 50, "turns": 2}).to_string()).unwrap();
    let mut store = RingStore::open(&dir, None, 0, "claude".into(), "run-2".into()).unwrap();
    assert_eq!(store.status.turns, 2);

    // First system/init of the resumed run belongs in handshake and transitions Starting -> Idle.
    keep_one(&mut store, 4097, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5-5"}));
    assert_eq!(store.status.state, HostState::Idle);
    let hs_seqs: Vec<u64> = replay_vec(&mut store, 0).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert_eq!(hs_seqs, vec![4097]);

    // Later unsolicited system/init starts a turn and does not duplicate handshake.
    keep_one(&mut store, 4098, "out", &json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5-5"}));
    assert_eq!(store.status.state, HostState::Running);
    keep_one(&mut store, 4099, "out", &json!({"type": "result", "subtype": "success"}));
    assert_eq!(store.status.state, HostState::Idle);
    assert_eq!(store.status.turns, 3);
    let after_seqs: Vec<u64> = replay_vec(&mut store, 0).iter().filter_map(|v| v["seq"].as_u64()).collect();
    assert_eq!(after_seqs, vec![4097, 4098, 4099]);
    std::fs::remove_dir_all(dir).unwrap();
}

mod delta;
