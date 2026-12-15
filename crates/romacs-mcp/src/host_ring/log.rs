//! Match retained turns to complete lines in the harness log.

use super::{RingStore, RingTurn};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub(super) fn log_size(path: Option<&Path>) -> u64 {
    path.and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len())
}

fn log_line_uuid(line: &[u8]) -> Option<String> {
    let has_uuid = line.windows(6).any(|w| w == b"\"uuid\"");
    let has_turn = !has_uuid && line.windows(9).any(|w| w == b"\"turn_id\"");
    if !has_uuid && !has_turn {
        return None;
    }
    let doc: Json = serde_json::from_slice(line).ok()?;
    match doc.get("type").and_then(Json::as_str)? {
        "user" | "assistant" => doc.get("uuid").and_then(Json::as_str).map(ToOwned::to_owned),
        "event_msg" => {
            let payload = doc.get("payload")?.as_object()?;
            let tid = payload.get("turn_id").and_then(Json::as_str)?;
            match payload.get("type").and_then(Json::as_str)? {
                "task_started" => Some(format!("codex:start:{tid}")),
                "task_complete" | "turn_aborted" => Some(format!("codex:done:{tid}")),
                _ => None,
            }
        }
        _ => None,
    }
}

impl RingTurn {
    fn is_evidenced(&self, next_start: Option<&str>, seen: &HashMap<String, u64>) -> bool {
        let offset = |id: &str| seen.get(id).copied();
        let floor = match self.start_uuid.as_deref() {
            Some(id) => {
                let Some(start) = offset(id) else { return false };
                start
            }
            None => self.start_log_offset.unwrap_or(0),
        };
        if self.end_uuid.as_deref().and_then(offset).is_some_and(|end| end >= floor) {
            return true;
        }
        // A known start must precede the next turn. A saved byte offset
        // can also be the first byte of that next turn.
        next_start.and_then(offset).is_some_and(|next| {
            next > floor || (next == floor && self.start_uuid.is_none())
        })
    }
}

impl RingStore {
    pub(super) fn set_log_path(&mut self, next: PathBuf) {
        if self.log_path.as_deref() != Some(next.as_path()) {
            self.verified_log_offset = if self.turns.is_empty() {
                log_size(Some(next.as_path()))
            } else {
                0
            };
            self.seen_uuids.clear();
            self.log_path = Some(next);
        }
    }

    pub(super) fn snapshot_boundary(&self) -> (u64, Option<String>) {
        let Some(front) = self.turns.front() else {
            return (self.verified_log_offset, None);
        };
        let offset = self
            .turns
            .iter()
            .filter_map(|t| match t.start_uuid.as_deref() {
                Some(u) => self.seen_uuids.get(u).copied(),
                None => t.start_log_offset,
            })
            .min()
            .unwrap_or(self.verified_log_offset);
        (offset, front.start_uuid.clone())
    }

    /// Scan before pruning so a turn is never dropped on a partial line.
    pub(super) fn refresh_log(&mut self) {
        self.sync_log_evidence();
        while let Some(front) = self.turns.front() {
            if !front.finished {
                break;
            }
            let next_start = self.turns.get(1).and_then(|t| t.start_uuid.as_deref());
            if self.log_path.is_some() && !front.is_evidenced(next_start, &self.seen_uuids) {
                break;
            }
            self.last_finished = self.turns.pop_front();
        }
        if self.turns.is_empty() {
            self.seen_uuids.clear();
        }
    }

    fn sync_log_evidence(&mut self) {
        let Some(path) = self.log_path.as_deref() else { return };
        let size = log_size(Some(path));
        if size < self.verified_log_offset {
            self.verified_log_offset = 0;
            self.seen_uuids.clear();
        }
        if size == self.verified_log_offset {
            return;
        }
        let Ok(mut file) = File::open(path) else { return };
        let mut buf = Vec::new();
        if file.seek(SeekFrom::Start(self.verified_log_offset)).is_err()
            || file.read_to_end(&mut buf).is_err()
        {
            return;
        }
        let Some(last) = buf.iter().rposition(|&b| b == b'\n') else { return };
        if !self.turns.is_empty() {
            let mut offset = self.verified_log_offset;
            for line in buf[..last].split(|&b| b == b'\n') {
                if let Some(uuid) = log_line_uuid(line) {
                    self.seen_uuids.entry(uuid).or_insert(offset);
                }
                offset += (line.len() + 1) as u64;
            }
        }
        self.verified_log_offset += (last + 1) as u64;
    }
}
