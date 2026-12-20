//! A session's `journal.jsonl`, as its supervisor writes it: one record a
//! line, the harness's own line under `out`.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use memchr::memmem;
use romacs_json::scanner::{EventKind, Scanner};
use serde::Deserialize;

use super::Transcript;

const CHUNK: usize = 1 << 16;

fn open(path: &Path) -> io::Result<BufReader<File>> {
    // HOST(File::open, block): one buffered pass over a session's journal
    Ok(BufReader::with_capacity(CHUNK, File::open(path)?))
}

/// What ends a turn in a harness's own line, as `is_turn_end` in
/// romacs-mcp's `host_ring.rs` says: an ACP `session/prompt` answer (agy),
/// Codex's `turn/completed` or its exec's `turn.completed`/`turn.failed`,
/// Claude's `result`.  A quote in a JSON string is escaped, so none of
/// these matches inside text.
const TURN_ENDS: [&[u8]; 5] = [
    b"\"id\":\"session/prompt:",
    b"\"method\":\"turn/completed\"",
    b"\"type\":\"result\"",
    b"\"type\":\"turn.completed\"",
    b"\"type\":\"turn.failed\"",
];

/// Whether LINE, a journal line, ends a turn: a turn end, or an error
/// answering Codex's `turn/start` (its success answers at the start).
fn ends_turn(line: &[u8]) -> bool {
    line.starts_with(b"{\"out\":")
        && (TURN_ENDS.iter().any(|end| memmem::find(line, end).is_some())
            || (memmem::find(line, b"\"id\":\"turn/start:").is_some() && memmem::find(line, b"\"error\":").is_some()))
}

/// The turns the journal at PATH saw end, counted without parsing a line.
///
/// # Errors
///
/// Returns any I/O error opening or reading `path`.
pub fn count_turns(path: &Path) -> io::Result<u64> {
    let mut reader = open(path)?;
    let mut line = Vec::new();
    let mut turns = 0u64;
    while reader.read_until(b'\n', &mut line)? > 0 {
        if ends_turn(&line) {
            turns += 1;
        }
        line.clear();
    }
    Ok(turns)
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Input {
    romacs_queued: Option<String>,
    romacs_joined: Vec<String>,
}

/// The supervisor writes one payload per record. These two kinds are
/// recognizable even when the record is too big to decode.
fn output_or_note(line: &[u8]) -> bool {
    line.starts_with(br#"{"out":"#) || line.starts_with(br#"{"note":"#)
}

/// Consume one member's value, including any nested containers.
fn member_value<'a>(scan: &mut Scanner, line: &'a [u8]) -> Option<&'a [u8]> {
    let first = scan.next(line).ok()??;
    let mut kind = first.kind;
    let mut depth = 0;
    loop {
        match kind {
            EventKind::ObjectStart | EventKind::ArrayStart => depth += 1,
            EventKind::ObjectEnd | EventKind::ArrayEnd => depth -= 1,
            _ => {}
        }
        if depth == 0 { return Some(&line[first.start..scan.position()]); }
        kind = scan.next(line).ok()??.kind;
    }
}

/// Validate the whole record, decoding only the direct fields of an input
/// object. The supervisor may also journal plain text under "in".
fn input(line: &[u8]) -> Option<Input> {
    let mut scan = Scanner::new(128);
    if output_or_note(line) {
        scan.finish(line).ok()?;
        return Some(Input::default());
    }
    if scan.next(line).ok()??.kind != EventKind::ObjectStart { return None; }
    let mut input = None;
    while let Some(event) = scan.next(line).ok()? {
        let EventKind::Key(flags) = event.kind else { break };
        let key = &line[event.start..event.end];
        let value = member_value(&mut scan, line)?;
        if key == br#""in""# || (flags.escaped && serde_json::from_slice::<String>(key).ok()? == "in") {
            if input.is_some() { return None; }
            input = Some(match value.first()? {
                b'{' => serde_json::from_slice(value).ok()?,
                b'"' => Input::default(),
                _ => return None,
            });
        }
    }
    scan.finish(line).ok()?;
    Some(input.unwrap_or_default())
}

/// A failure to read or frame a record leaves only the positives certain.
/// A quit, unlike a failed read, propagates to the caller.
pub(crate) fn inputs<E>(
    path: &Path, ids: HashSet<String>, poll: impl FnMut() -> Result<(), E>,
) -> Result<(bool, Vec<String>), E> {
    if ids.is_empty() { return Ok((true, Vec::new())); }
    let Ok(reader) = open(path) else { return Ok((false, Vec::new())); };
    scan_inputs(reader, ids, poll)
}

fn scan_inputs<E>(
    mut reader: impl BufRead, mut pending: HashSet<String>, mut poll: impl FnMut() -> Result<(), E>,
) -> Result<(bool, Vec<String>), E> {
    let mut matched = Vec::new();
    let mut complete = true;
    let mut line = Vec::new();
    let mut large = false;
    while !pending.is_empty() {
        poll()?;
        match reader.by_ref().take(CHUNK as u64).read_until(b'\n', &mut line) {
            Err(_) => return Ok((false, matched)),
            Ok(0) => return Ok((complete && line.is_empty(), matched)),
            Ok(_) => {}
        }
        let ended = line.last() == Some(&b'\n');
        if !large && line.len() as u64 > Transcript::LARGE + u64::from(ended) {
            complete &= output_or_note(&line);
            large = true;
        }
        if !ended {
            // Keep the closing brace even if the newline is in the next chunk.
            if large { line.drain(..line.len() - 1); }
            continue;
        }
        if large {
            complete &= line.ends_with(b"}\n");
        } else if let Some(record) = input(&line) {
            let ids = record.romacs_queued.into_iter().chain(record.romacs_joined);
            matched.extend(ids.filter_map(|id| pending.take(&id)));
        } else {
            complete = false;
        }
        line.clear();
        large = false;
    }
    Ok((true, matched))
}

#[cfg(test)]
mod tests {
    use super::{CHUNK, HashSet, Read, Transcript, count_turns, inputs, scan_inputs};

    fn wanted(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn lookup(bytes: &[u8], ids: &[&str]) -> (bool, Vec<String>) {
        scan_inputs(bytes, wanted(ids), || Ok::<_, ()>(())).unwrap()
    }

    #[test]
    fn finds_only_direct_queue_metadata_once() {
        let journal = br#"{"out":{"romacsQueued":"out","in":{"romacsJoined":["nested"]}},"seq":1,"t":1.0}
{"note":{"romacsJoined":["note"]},"seq":2}
{"in":{"params":{"romacsQueued":"params"},"text":"\"romacsQueued\":\"text\""},"seq":3}
{"in":"plain text","seq":4}
{"seq":5, "in":{"romacsJoined":["a","a","b]c","unwanted"],"romacsQueued":"limit-continue-10"}}
{"in":{"romacsQueued":"a"},"seq":6}
{"\u0069n":{"romacs\u0051ueued":"\u03bb\""},"seq":7}
{"seq":8,"out":[{"in":{"romacsQueued":"nested"}}]}
"#;
        let ids = ["out", "nested", "note", "params", "text", "limit-continue-10", "a", "a", "b]c", "λ\""];
        let (complete, matched) = lookup(journal, &ids);
        assert!(complete);
        assert_eq!(matched, ["limit-continue-10", "a", "b]c", "λ\""]);
    }

    #[test]
    fn damage_withholds_absence_but_keeps_whole_inputs_on_either_side() {
        let journal = br#"{"in":{"romacsQueued":"first"}}
{"in":{"romacsQueued":"partial"},
{"in":{"romacsQueued":"garbage"}} trailing
{"in":["array"]}
{"in":{"romacsJoined":["second"]}}
"#;
        let (complete, matched) = lookup(journal, &["first", "partial", "garbage", "array", "second"]);
        assert!(!complete);
        assert_eq!(matched, ["first", "second"]);
        assert!(lookup(journal, &["first", "second"]).0);
        let torn = br#"{"in":{"romacsQueued":"torn"}}"#;
        assert_eq!(lookup(torn, &["torn"]), (false, Vec::new()));
        assert!(!lookup(b"{\"out\":}\n", &["missing"]).0);
        assert!(lookup(b"", &["missing"]).0);
    }

    #[test]
    fn failed_open_and_failed_read_leave_unmatched_ids_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        let poll = || Ok::<_, ()>(());
        assert_eq!(inputs(&path, wanted(&["a"]), poll).unwrap(), (false, Vec::new()));
        assert_eq!(inputs(&path, HashSet::new(), poll).unwrap(), (true, Vec::new()));
        struct FailingReader;
        impl std::io::Read for FailingReader {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("simulated read failure"))
            }
        }
        impl std::io::BufRead for FailingReader {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                Err(std::io::Error::other("simulated read failure"))
            }
            fn consume(&mut self, _: usize) {}
        }
        let record = b"{\"in\":{\"romacsQueued\":\"a\"}}\n";
        let reader = record.as_slice().chain(FailingReader);
        let (complete, matched) = scan_inputs(reader, wanted(&["a", "b"]), poll).unwrap();
        assert!(!complete);
        assert_eq!(matched, ["a"]);
    }

    #[test]
    fn all_matches_stop_before_reading_the_next_record() {
        let mut bytes = b"{\"in\":{\"romacsQueued\":\"a\"}}\nnext".as_slice();
        let (complete, matched) = scan_inputs(&mut bytes, wanted(&["a"]), || Ok::<_, ()>(())).unwrap();
        assert!(complete);
        assert_eq!(matched, ["a"]);
        assert_eq!(bytes, b"next");
    }

    #[test]
    fn frames_long_output_and_keeps_scanning_past_oversized_inputs() {
        let body = "x".repeat(usize::try_from(Transcript::LARGE).unwrap());
        let tail = "{\"in\":{\"romacsQueued\":\"later\"}}\n";
        let mut exact = br#"{"in":{"romacsQueued":"exact","text":""#.to_vec();
        exact.resize(body.len() - 3, b'x');
        exact.extend_from_slice(b"\"}}\n");
        assert_eq!(lookup(&exact, &["exact"]), (true, vec!["exact".into()]));
        for kind in ["out", "note", "in"] {
            let line = format!("{{\"{kind}\":{{\"romacsQueued\":\"large\",\"text\":\"{body}\"}},\"seq\":7,\"t\":1.0}}\n");
            let (complete, matched) = lookup((line + tail).as_bytes(), &["large", "later"]);
            assert_eq!(complete, kind != "in");
            assert_eq!(matched, ["later"]);
        }
    }

    #[test]
    fn quit_during_a_single_long_record_stops_the_scan() {
        let bytes = vec![b'x'; CHUNK * 4];
        let mut reader = bytes.as_slice();
        let mut polls = 0;
        let result = scan_inputs(&mut reader, wanted(&["a"]), || {
            polls += 1;
            if polls == 3 { Err("quit") } else { Ok(()) }
        });
        assert_eq!(result, Err("quit"));
        assert_eq!(reader.len(), CHUNK * 2);
    }

    #[test]
    fn counts_each_harness_turn_end_once() {
        let dir = std::env::temp_dir().join(format!("romacs-journal-turns-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");
        let lines = [
            r#"{"in":{"id":"session/prompt:3","method":"session/prompt"},"seq":1}"#,
            r#"{"out":{"method":"session/update","params":{"text":"\"id\":\"session/prompt:9\" \"type\":\"result\""}},"seq":2}"#,
            r#"{"out":{"id":"session/prompt:3","result":{"stopReason":"end_turn"}},"seq":3}"#,
            r#"{"out":{"id":"session/prompt:5","result":{"stopReason":"cancelled"}},"seq":4}"#,
            r#"{"out":{"id":"session/prompt:7","error":{"code":-1}},"seq":5}"#,
            r#"{"out":{"method":"turn/completed","params":{}},"seq":6}"#,
            r#"{"out":{"type":"result","subtype":"success"},"seq":7}"#,
            r#"{"out":{"type":"user","content":[{"type":"tool_result"}]},"seq":8}"#,
            r#"{"out":{"id":"turn/start:9","result":{"turn":{"id":"t"}}},"seq":9}"#,
            r#"{"out":{"id":"turn/start:9","error":{"message":"refused"}},"seq":10}"#,
            r#"{"out":{"type":"turn.completed"},"seq":11}"#,
            r#"{"out":{"type":"turn.failed"},"seq":12}"#,
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        assert_eq!(count_turns(&path).unwrap(), 8);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
