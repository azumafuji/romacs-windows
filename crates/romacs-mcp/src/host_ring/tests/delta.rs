use super::*;

fn seqs_of(lines: &[String]) -> Vec<u64> {
    lines
        .iter()
        .map(|line| {
            serde_json::from_str::<Json>(line).unwrap()["seq"]
                .as_u64()
                .unwrap()
        })
        .collect()
}

fn delta(store: &mut RingStore, after: u64, upto: u64) -> Vec<u64> {
    let (lines, _) = store.chat_snapshot_query(SnapshotQuery::Delta { after, upto });
    seqs_of(&lines)
}

#[test]
fn delta_and_meta_queries_bound_very_long_unfinished_turn_and_preserve_context() {
    let dir = temp_dir("delta-long-turn");
    let log = dir.join("claude.jsonl");
    std::fs::write(&log, "").unwrap();
    let mut store =
        RingStore::open(&dir, Some(log.clone()), 0, "claude".into(), "run-1".into()).unwrap();

    flush_first_turn(&mut store, &log);
    stream_long_turn(&mut store);
    let (meta_lines, meta_only) = store.chat_snapshot_query(SnapshotQuery::MetaOnly);
    assert!(
        meta_lines.is_empty(),
        "meta-only query must clone zero records"
    );
    assert_eq!(meta_only["firstSeq"], 10);
    assert!(meta_only["logEnd"].as_u64().unwrap() > 0);

    // Empty delta returns zero records.
    let empty_lines = delta(&mut store, 5012, 5012);
    assert!(empty_lines.is_empty());

    // Gapped delta (after=5 < firstSeq-1=9) returns zero records while reporting firstSeq for reset.
    let (gap_lines, gap_meta) = store.chat_snapshot_query(SnapshotQuery::Delta {
        after: 5,
        upto: 5012,
    });
    assert!(gap_lines.is_empty());
    assert_eq!(gap_meta["firstSeq"], 10);

    // Mid-turn delta right before assistant message returns only message_start (11),
    // first delta (12), and the requested range (5010..=5012) — 5 records out of 5003.
    let (delta_lines, delta_meta) = store.chat_snapshot_query(SnapshotQuery::Delta {
        after: 5009,
        upto: 5012,
    });
    let delta_seqs = seqs_of(&delta_lines);
    assert_eq!(delta_seqs, vec![11, 12, 5010, 5011, 5012]);
    assert_eq!(delta_meta["firstSeq"], 10);
    assert_eq!(delta_meta["seq"], 5012);

    // Full cold snapshot still serves the complete active turn.
    let (full_lines, _) = store.chat_snapshot_query(SnapshotQuery::Full { upto: None });
    assert_eq!(full_lines.len(), 5003);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unstarted_delta_keeps_handshake_error() {
    // Unstarted handshake error stays visible in delta queries.
    let dir_hs = temp_dir("delta-handshake");
    let mut unstarted = RingStore::open(&dir_hs, None, 0, "agy".into(), "run-hs".into()).unwrap();
    keep_one(&mut unstarted, 1, "note", &json!({"type": "run"}));
    keep_one(
        &mut unstarted,
        2,
        "out",
        &json!({"id": "session/new:1", "error": {"message": "auth failed"}}),
    );
    let (hs_lines, hs_meta) =
        unstarted.chat_snapshot_query(SnapshotQuery::Delta { after: 1, upto: 2 });
    let hs_seqs = seqs_of(&hs_lines);
    assert_eq!(hs_meta["state"], "unstarted");
    assert_eq!(hs_seqs, vec![1, 2]);
    std::fs::remove_dir_all(dir_hs).unwrap();
}

#[test]
fn delta_keeps_unanswered_ask_and_open_tool() {
    // Codex turn with many closed tools, one open tool, and an unanswered ask from before `after`.
    let dir = temp_dir("delta-codex");
    let mut store = RingStore::open(&dir, None, 0, "codex".into(), "run-c".into()).unwrap();
    keep_one(
        &mut store,
        10,
        "in",
        &json!({"method": "turn/start", "id": "turn/start:1"}),
    );
    keep_one(
        &mut store,
        11,
        "out",
        &json!({"method": "turn/started", "params": {"turn": {"id": "t1"}}}),
    );
    keep_one(
        &mut store,
        12,
        "out",
        &json!({"method": "item/commandExecution/requestApproval", "id": "ask-1"}),
    );
    close_prior_tools(&mut store);
    keep_one(
        &mut store,
        500,
        "out",
        &json!({"method": "item/started", "params": {"item": {"id": "open-tool", "type": "commandExecution"}}}),
    );
    stream_agent_message(&mut store);
    let seqs = delta(&mut store, 700, 702);
    // Keeps turn/started (11), unanswered ask (12), open-tool start (500), first agentMessage delta (501),
    // and requested range (701, 702); skips all 200 closed tools and 199 intermediate deltas.
    assert_eq!(seqs, vec![11, 12, 500, 501, 701, 702]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn delta_query_preserves_codex_reasoning_resolved_asks_steers_and_ignores_later_tools() {
    let dir = temp_dir("delta-codex-context");
    let mut store = RingStore::open(&dir, None, 0, "codex".into(), "run-ctx".into()).unwrap();
    start_codex_turn(&mut store);
    complete_reasoning_summary(&mut store);
    resolve_approval_requests(&mut store);
    // Mid-turn steer at 25.
    keep_one(
        &mut store,
        25,
        "in",
        &json!({"method": "turn/steer", "id": "turn/steer:2", "romacsRequest": 2}),
    );
    finish_early_and_later_tools(&mut store);
    // S1: Catch-up right before reasoning completion retains all prior reasoning deltas (13, 14) + item/started (12).
    let r_lines = delta(&mut store, 14, 16);
    assert_eq!(r_lines, vec![11, 12, 13, 14, 15, 16]);

    // S2a: Catch-up across `in` approval answer retains resolved ask (20).
    let a_in = delta(&mut store, 20, 21);
    assert_eq!(a_in, vec![11, 20, 21]);

    // S2b: Catch-up across `serverRequest/resolved` retains resolved ask (22).
    let a_srv = delta(&mut store, 22, 23);
    assert_eq!(a_srv, vec![11, 22, 23]);

    // S3: Catch-up across mid-turn steer retains opening input (10).
    let steer = delta(&mut store, 24, 25);
    assert_eq!(steer, vec![10, 11, 25]);

    // S5: Early fixed range (34, 35] retains early-tool start (30) and never includes any of the 300 later tools.
    let early = delta(&mut store, 34, 35);
    assert_eq!(early, vec![11, 30, 35]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn historical_reasoning_delta_survives_overlapping_items_closing_in_reverse() {
    let dir = temp_dir("overlapping-reasoning");
    let mut store = RingStore::open(&dir, None, 0, "codex".into(), "run-r".into()).unwrap();
    keep_one(
        &mut store,
        10,
        "in",
        &json!({"method":"turn/start","id":"turn/start:1","romacsRequest":1}),
    );
    keep_one(
        &mut store,
        11,
        "out",
        &json!({"method":"turn/started","params":{"turn":{"id":"t"}}}),
    );
    for (seq, id) in [
        (12, "r1"),
        (13, "r1"),
        (14, "r1"),
        (16, "r2"),
        (17, "r2"),
        (18, "r2"),
        (20, "r1"),
    ] {
        let event = match seq {
            12 | 16 => {
                json!({"method":"item/started","params":{"item":{"id":id,"type":"reasoning"}}})
            }
            18 | 20 => {
                json!({"method":"item/completed","params":{"item":{"id":id,"type":"reasoning"}}})
            }
            _ => {
                json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":id,"summaryIndex":seq,"delta":"text"}})
            }
        };
        keep_one(&mut store, seq, "out", &event);
    }
    let seqs = delta(&mut store, 13, 14);
    assert_eq!(seqs, [11, 12, 13, 14]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn one_record_poll_is_bounded_as_reasoning_grows() {
    // ASTRA-02 / S7: growing one open reasoning summary geometrically (10 -> 100 -> 1000)
    // must keep a one-record poll constant in returned records, skipping empty deltas.
    let mut poll_counts = Vec::new();
    for n in [10u64, 100, 1000] {
        let dir = temp_dir(&format!("delta-reasoning-{n}"));
        let mut store = RingStore::open(&dir, None, 0, "codex".into(), "run-r".into()).unwrap();
        keep_one(
            &mut store,
            1,
            "in",
            &json!({"method": "turn/start", "id": "turn/start:1", "romacsRequest": 1}),
        );
        keep_one(
            &mut store,
            2,
            "out",
            &json!({"method": "turn/started", "params": {"turn": {"id": "t1"}}}),
        );
        keep_one(
            &mut store,
            3,
            "out",
            &json!({"method": "item/started", "params": {"item": {"id": "rs", "type": "reasoning"}}}),
        );
        let (last_nonempty, tip) = stream_reasoning(&mut store, n);
        let got = delta(&mut store, tip - 1, tip);
        assert_eq!(got, vec![2, 3, last_nonempty, tip]);
        poll_counts.push(got.len());

        // Unrelated one-record poll while reasoning is open returns zero reasoning deltas.
        let other = tip + 1;
        keep_one(
            &mut store,
            other,
            "out",
            &json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "hi"}}),
        );
        let other_lines = delta(&mut store, tip, other);
        assert_eq!(other_lines, vec![2, 3, other]);
        std::fs::remove_dir_all(dir).unwrap();
    }
    assert_eq!(
        poll_counts,
        vec![4, 4, 4],
        "one-record reasoning poll must be O(1)"
    );
}

#[test]
fn retained_turn_keeps_reply_and_failed_steer_request() {
    // ASTRA-01: completed agentMessage retained for turn/completed (:reply), and steer request
    // retained for failed turn/steer RPC reply (:steers) on a retained (unflushed) turn.
    let dir = temp_dir("delta-codex-reply-steer");
    let log = dir.join("codex.jsonl");
    std::fs::write(&log, "").unwrap();
    let mut store = RingStore::open(&dir, Some(log), 0, "codex".into(), "run-rs".into()).unwrap();
    start_codex_turn(&mut store);
    keep_one(
        &mut store,
        12,
        "in",
        &json!({"method": "turn/steer", "id": "turn/steer:2", "romacsRequest": 2}),
    );
    keep_one(
        &mut store,
        13,
        "out",
        &json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "done text"}}),
    );
    keep_one(
        &mut store,
        14,
        "out",
        &json!({"id": "turn/steer:2", "error": {"message": "turn finished"}}),
    );
    keep_one(
        &mut store,
        15,
        "out",
        &json!({"method": "item/completed", "params": {"item": {"id": "m1", "type": "agentMessage", "text": "done text"}}}),
    );
    keep_one(
        &mut store,
        16,
        "out",
        &json!({"method": "turn/completed", "params": {"turn": {"id": "t1", "status": "completed"}}}),
    );

    // Failed steer response at 14 retains steer request (12).
    let steer_err = delta(&mut store, 13, 14);
    assert_eq!(steer_err, vec![11, 12, 13, 14]);

    // Turn completion at 16 right after item/completed at 15 retains item/completed (15) for :reply.
    let done = delta(&mut store, 15, 16);
    assert_eq!(done, vec![11, 15, 16]);
    std::fs::remove_dir_all(dir).unwrap();
}

fn flush_first_turn(store: &mut RingStore, log: &Path) {
    // Turn 1 completes and flushes to the harness log so firstSeq advances past 1.
    keep_one(store, 1, "in", &json!({"type": "user", "uuid": "u-done"}));
    keep_one(
        store,
        2,
        "out",
        &json!({"type": "assistant", "uuid": "a-done"}),
    );
    keep_one(
        store,
        3,
        "out",
        &json!({"type": "result", "subtype": "success"}),
    );
    append_log(log, &json!({"type": "user", "uuid": "u-done"}));
    append_log(log, &json!({"type": "assistant", "uuid": "a-done"}));
}

fn stream_long_turn(store: &mut RingStore) {
    // Turn 2 is a very long unfinished turn: prompt, message_start, 5000 deltas, assistant.
    keep_one(store, 10, "in", &json!({"type": "user", "uuid": "u-long"}));
    keep_one(
        store,
        11,
        "out",
        &json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m-long"}}}),
    );
    for i in 0..5000u64 {
        keep_one(
            store,
            12 + i,
            "out",
            &json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}}),
        );
    }
    keep_one(
        store,
        5012,
        "out",
        &json!({"type": "assistant", "uuid": "a-long", "message": {"id": "m-long", "content": [{"type": "text", "text": "full"}]}}),
    );
}

fn close_prior_tools(store: &mut RingStore) {
    for i in 0..200u64 {
        let base = 20 + i * 2;
        keep_one(
            store,
            base,
            "out",
            &json!({"method": "item/started", "params": {"item": {"id": format!("c-{i}"), "type": "commandExecution"}}}),
        );
        keep_one(
            store,
            base + 1,
            "out",
            &json!({"method": "item/completed", "params": {"item": {"id": format!("c-{i}"), "type": "commandExecution"}}}),
        );
    }
}

fn complete_reasoning_summary(store: &mut RingStore) {
    // Reasoning summary streamed across two parts before completion at 16.
    keep_one(
        store,
        12,
        "out",
        &json!({"method": "item/started", "params": {"item": {"id": "r1", "type": "reasoning"}}}),
    );
    keep_one(
        store,
        13,
        "out",
        &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "r1", "summaryIndex": 0, "delta": "part0"}}),
    );
    keep_one(
        store,
        14,
        "out",
        &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "r1", "summaryIndex": 1, "delta": "part1"}}),
    );
    keep_one(
        store,
        15,
        "out",
        &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "r1", "summaryIndex": 1, "delta": "-more"}}),
    );
    keep_one(
        store,
        16,
        "out",
        &json!({"method": "item/completed", "params": {"item": {"id": "r1", "type": "reasoning", "summary": ["part0", "part1-more"]}}}),
    );
}

fn resolve_approval_requests(store: &mut RingStore) {
    // Two asks: ask-in answered via `in` at 21, ask-srv resolved via `serverRequest/resolved` at 23.
    keep_one(
        store,
        20,
        "out",
        &json!({"method": "item/commandExecution/requestApproval", "id": "ask-in"}),
    );
    keep_one(
        store,
        21,
        "in",
        &json!({"id": "ask-in", "result": {"decision": "accept"}}),
    );
    keep_one(
        store,
        22,
        "out",
        &json!({"method": "item/commandExecution/requestApproval", "id": "ask-srv"}),
    );
    keep_one(
        store,
        23,
        "out",
        &json!({"method": "serverRequest/resolved", "params": {"requestId": "ask-srv"}}),
    );
}

fn finish_early_and_later_tools(store: &mut RingStore) {
    // Tool started at 30, completed at 35, followed by 300 later completed tools.
    keep_one(
        store,
        30,
        "out",
        &json!({"method": "item/started", "params": {"item": {"id": "early-tool", "type": "commandExecution"}}}),
    );
    keep_one(
        store,
        35,
        "out",
        &json!({"method": "item/completed", "params": {"item": {"id": "early-tool", "type": "commandExecution"}}}),
    );
    for i in 0..300u64 {
        let base = 100 + i * 2;
        keep_one(
            store,
            base,
            "out",
            &json!({"method": "item/started", "params": {"item": {"id": format!("later-{i}"), "type": "commandExecution"}}}),
        );
        keep_one(
            store,
            base + 1,
            "out",
            &json!({"method": "item/completed", "params": {"item": {"id": format!("later-{i}"), "type": "commandExecution"}}}),
        );
    }
}

fn stream_reasoning(store: &mut RingStore, n: u64) -> (u64, u64) {
    let mut seq = 3u64;
    for i in 0..n {
        seq += 1;
        let part = u64::from(i + 1 == n);
        keep_one(
            store,
            seq,
            "out",
            &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "rs", "summaryIndex": part, "delta": format!("c{i}")}}),
        );
    }
    // Empty delta right before tip must not shadow the previous nonempty delta.
    let last_nonempty = seq;
    seq += 1;
    keep_one(
        store,
        seq,
        "out",
        &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "rs", "summaryIndex": 1, "delta": ""}}),
    );
    let tip = seq + 1;
    keep_one(
        store,
        tip,
        "out",
        &json!({"method": "item/reasoning/summaryTextDelta", "params": {"itemId": "rs", "summaryIndex": 2, "delta": "final"}}),
    );

    (last_nonempty, tip)
}

fn start_codex_turn(store: &mut RingStore) {
    keep_one(
        store,
        10,
        "in",
        &json!({"method": "turn/start", "id": "turn/start:1", "romacsRequest": 1}),
    );
    keep_one(
        store,
        11,
        "out",
        &json!({"method": "turn/started", "params": {"turn": {"id": "t1"}}}),
    );
}

fn stream_agent_message(store: &mut RingStore) {
    keep_one(
        store,
        501,
        "out",
        &json!({"method": "item/agentMessage/delta", "params": {"itemId": "msg-1", "delta": "hi"}}),
    );
    for i in 0..200u64 {
        keep_one(
            store,
            502 + i,
            "out",
            &json!({"method": "item/agentMessage/delta", "params": {"itemId": "msg-1", "delta": "."}}),
        );
    }
    keep_one(
        store,
        702,
        "out",
        &json!({"method": "item/completed", "params": {"item": {"id": "msg-1", "type": "agentMessage", "text": "hi..."}}}),
    );
}
