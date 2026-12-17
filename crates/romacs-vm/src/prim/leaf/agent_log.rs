//! The harness logs a VM pages (`prims/agent_log.rs`): each transcript
//! `crate::agent_log` opened, under a fixnum handle that is also its
//! hole's token. The module reads the files itself, a page at a time, never
//! past a fill's cap; a page's lines become Lisp strings only as it gives
//! them.
use super::{Fault, Leaf, Out, Value};
use crate::prim::{Next, Step};
use crate::agent_log::romacs_index::{LookupResult, RequestVal, RomacsIndexCache};
use crate::agent_log::rows::{self, SessionRow, SincePlace};
use crate::agent_log::transcripts::{self, ScannedTranscript, TranscriptHarness, TranscriptPlace};
use crate::agent_log::{Budget, Direction, Error, Format, Item, Log, Page, SeamKind, Transcript};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Fault>;

/// The transcripts open in a VM, by handle: this process's files, which an
/// image never holds. A restored or copied VM has none open, and a handle
/// its Lisp kept names none: its handles begin at the clock's microseconds
/// when it first opens one, past any an earlier VM gave.
#[derive(Default)]
pub(crate) struct AgentLogs {
    /// The last handle given, 0 before the first.
    last: i64,
    open: HashMap<i64, Transcript>,
    /// Exclusive `owner.lock` handles held by this process, keyed by state root.
    owner_locks: HashMap<PathBuf, std::fs::File>,
    /// The scans turns' waits park on, given up with the VM.
    // CELL(Plain)
    scans: crate::worker_jobs::JobTickets<Scanned>,
    /// Per-VM bounded incremental index cache for session `romacs.jsonl` files.
    romacs_indices: RomacsIndexCache,
}

/// A rows scan's answer, as its worker leaves it.
pub(crate) enum Scanned {
    Since(std::io::Result<(Vec<String>, SincePlace)>),
    Candidates(std::io::Result<rows::CandidatesResult>),
    All(std::io::Result<Vec<SessionRow>>),
    Requested(std::io::Result<rows::Matches>),
}

/// Read on the turn that asked (`job_wait.rs`).
impl super::job_wait::Parked for Scanned {
    const SITE: &'static str = "agent-rows";
    const WAITING: &'static str = "Waiting for the agent rows scan";
    fn waits(vm: &mut crate::Vm) -> &mut crate::worker_jobs::JobTickets<Self> {
        &mut vm.agent_logs.scans
    }
    fn finish(self, cx: &mut Leaf<'_>, args: &[Value]) -> Next {
        let failed = |e: std::io::Error| Fault::Error(format!("Agent rows: {e}"));
        match self {
            Scanned::Requested(rows) => cx.agent_requested_value(&rows.map_err(failed)?, args[0]),
            Scanned::All(rows) => cx.agent_rows_list(&rows.map_err(failed)?),
            Scanned::Since(since) => cx.agent_rows_since_value(since.map_err(failed)?),
            Scanned::Candidates(found) => cx.agent_rows_candidates_value(&found.map_err(failed)?),
        }.map(Step::Done)
    }
}

/// One worker for all row scans. The service coalesces its timer requests.
fn scans() -> Option<&'static crate::worker_jobs::Pool> {
    static POOL: std::sync::OnceLock<Option<crate::worker_jobs::Pool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| crate::worker_jobs::Pool::new("agent-rows", 1)).as_ref()
}

/// The crate's ERROR as Lisp's `error`.
fn fault(error: &Error) -> Fault {
    match error {
        Error::NoHole(handle) => Fault::Error(format!("Agent log {handle} has nothing unread")),
        Error::Io(_, text) => Fault::Error(format!("Agent log: {text}")),
    }
}

/// Reading harness logs is an effect a world build does not perform.
fn gated() -> Result<()> {
    crate::host::agent_log_gate().map_err(|error| Fault::Error(format!("Agent log: {error}")))
}

impl Leaf<'_> {
    /// LOGS, a list of a file name or (FILE . END), as the crate's logs.
    fn agent_log_logs(&self, logs: Value) -> Result<Vec<Log>> {
        let entries = self.vm.list_values(logs).map_err(|_| Fault::Wrong("listp", logs))?;
        entries.into_iter().map(|entry| {
            let (file, end) = self.pair(entry).unwrap_or((entry, Value::NIL));
            let end = if end == Value::NIL { None } else {
                Some(end.as_integer().ok().and_then(|end| u64::try_from(end).ok()).ok_or_else(|| Fault::Wrong("natnump", end))?)
            };
            Ok(Log { path: self.file_name_path(file)?, end })
        }).collect()
    }

    /// Open LOGS for HARNESS (`claude` default, `codex`, or `journal`): its handle, or nil when empty.
    pub(crate) fn agent_log_open(&mut self, logs: Value, harness: Value) -> Out {
        gated()?;
        let format = if harness == Value::NIL {
            Format::Claude
        } else {
            match self.symbol_name_ref(harness)? {
                "claude" => Format::Claude,
                "codex" => Format::Codex,
                "journal" => Format::Journal,
                _ => return Err(Fault::Wrong("romacs-agent-log-harness-p", harness)),
            }
        };
        let logs = self.agent_log_logs(logs)?;
        let handle = match self.vm.agent_logs.last {
            0 => crate::host::clock().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| {
                i64::try_from(since.as_micros()).unwrap_or(0)
            }),
            last => last,
        } + 1;
        let value = Value::integer(handle).map_err(Fault::Error)?;
        let token = u64::try_from(handle).map_err(|_| Fault::Error("Agent log handles are spent".into()))?;
        match Transcript::open_with(&logs, token, format) {
            Ok((transcript, Some(_))) => {
                self.vm.agent_logs.last = handle;
                self.vm.agent_logs.open.insert(handle, transcript);
                Ok(value)
            }
            Ok((_, None)) => Ok(Value::NIL),
            Err(error) => Err(fault(&error)),
        }
    }

    /// Fill HANDLE's hole from DIRECTION by BUDGET, (LINES BYTES SCAN).
    pub(crate) fn agent_log_fill(&mut self, handle: i64, direction: Value, budget: [i64; 3]) -> Out {
        gated()?;
        let direction = match self.symbol_name_ref(direction)? {
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return Err(Fault::Wrong("romacs-agent-log-direction-p", direction)),
        };
        let [lines, bytes, scan] = budget.map(|n| u64::try_from(n).unwrap_or(0));
        let budget = Budget { lines: usize::try_from(lines).unwrap_or(usize::MAX), bytes, scan };
        let token = u64::try_from(handle).unwrap_or(u64::MAX);
        let transcript = self.vm.agent_logs.open.get_mut(&handle).ok_or_else(|| fault(&Error::NoHole(token)))?;
        let page = transcript.fill(token, direction, budget).map_err(|error| fault(&error))?;
        self.agent_log_page(page)
    }

    /// Close HANDLE's transcript.
    pub(crate) fn agent_log_close(&mut self, handle: i64) {
        self.vm.agent_logs.open.remove(&handle);
    }

    /// The turns the `journal.jsonl` at PATH saw end.
    pub(crate) fn agent_journal_turns(&mut self, path: Value) -> Out {
        gated()?;
        let path = self.file_name_path(path)?;
        let count = crate::agent_log::journal::count_turns(&path).map_err(|e| Fault::Error(e.to_string()))?;
        number(count)
    }

    /// Which of IDS the journal at PATH names as inputs.
    pub(crate) fn agent_journal_inputs(&mut self, path: Value, ids: Value) -> Out {
        gated()?;
        let path = self.file_name_path(path)?;
        let mut steps = super::quit_poll::Steps::default();
        let mut pending = HashSet::new();
        for id in self.list_elements(ids)? {
            if steps.tick() { self.native_poll()?; }
            pending.insert(self.string_text(id)?);
        }
        let (complete, matched) = crate::agent_log::journal::inputs(&path, pending, || self.native_poll())?;
        let mut result = Value::NIL;
        for id in matched {
            if steps.tick() { self.native_poll()?; }
            let value = self.string(&id);
            result = self.cons(value, result);
        }
        Ok(self.cons(Value::from_bool(complete), result))
    }

    /// PAGE as `romacs--harness-log-fill` gives it.
    fn agent_log_page(&mut self, page: Page) -> Out {
        let mut items = Vec::with_capacity(page.items.len());
        let mut more = false;
        for item in page.items {
            let (kind, segment, offset, last) = match item {
                Item::Hole(_) => {
                    more = true;
                    continue;
                }
                Item::Line(line) => ("line", line.segment, line.offset, self.string(&line.text)),
                Item::Seam(seam) => {
                    let kind = self.intern(if seam.kind == SeamKind::Earlier { "earlier" } else { "summarized" });
                    ("seam", seam.segment, seam.offset, kind)
                }
                Item::Large(large) => ("large", large.segment, large.offset, number(large.len)?),
            };
            let kind = self.intern(kind);
            items.push(self.vm.list_value(&[kind, number(segment as u64)?, number(offset)?, last]));
        }
        let items = self.vm.list_value(&items);
        let fields = [
            (":items", items),
            (":hole", Value::from_bool(more)),
            (":writing", Value::from_bool(page.writing)),
            (":scanned", number(page.scanned)?),
            (":unpaired", number(page.unpaired as u64)?),
            (":torn", number(page.torn as u64)?),
        ];
        let mut plist = Vec::with_capacity(fields.len() * 2);
        for (key, value) in fields {
            plist.push(self.intern(key));
            plist.push(value);
        }
        Ok(self.vm.list_value(&plist))
    }

    /// Parse an optional Lisp string.
    fn agent_rows_opt_str(&self, value: Value) -> Result<Option<String>> {
        if value == Value::NIL {
            return Ok(None);
        }
        Ok(Some(self.string_text(value)?))
    }

    /// Parse a Lisp list of ID strings into a `HashSet`.
    fn agent_rows_exclude(&self, value: Value) -> Result<HashSet<String>> {
        if value == Value::NIL {
            return Ok(HashSet::new());
        }
        let items = self.vm.list_values(value).map_err(|_| Fault::Wrong("listp", value))?;
        let mut set = HashSet::with_capacity(items.len());
        for item in items {
            set.insert(self.string_text(item)?);
        }
        Ok(set)
    }

    fn opt_str(&mut self, text: Option<&str>) -> Value {
        text.map_or(Value::NIL, |s| self.string(s))
    }

    /// Encode one `SessionRow` in the order `romacs-agent-store--row-of` reads.
    fn agent_row_value(&mut self, row: &SessionRow) -> Out {
        let opt_f = |f: Option<f64>, cx: &mut Self| f.map_or(Value::NIL, |v| cx.float(v));
        let opt_i = |n: Option<i64>| -> Result<Value> {
            match n {
                Some(v) => Value::integer(v).map_err(Fault::Error),
                None => Ok(Value::NIL),
            }
        };
        let fields = [
            self.string(&row.id),
            self.string(&row.dir),
            self.string(&row.harness),
            self.string(&row.provider),
            self.opt_str(row.model.as_deref()),
            self.opt_str(row.title.as_deref()),
            self.opt_str(row.cwd.as_deref()),
            self.opt_str(row.parent.as_deref()),
            self.string(&row.state),
            opt_f(row.last_time, self),
            opt_f(row.cost, self),
            opt_i(row.input_seq)?,
            Value::integer(row.done_seq).map_err(Fault::Error)?,
            opt_i(row.seen_seq)?,
            opt_i(row.settled_seq)?,
            self.opt_str(row.effort.as_deref()),
            Value::integer(row.plan).map_err(Fault::Error)?,
            self.opt_str(row.permission_mode.as_deref()),
            opt_i(row.context_used)?,
            opt_i(row.context_window)?,
            opt_f(row.resume_time, self),
            Value::integer(row.failed).map_err(Fault::Error)?,
            opt_i(row.plan_offer)?,
            self.opt_str(row.config_dir.as_deref()),
            self.opt_str(row.harness_session.as_deref()),
            self.opt_str(row.imported_path.as_deref()),
        ];
        Ok(self.vm.list_value(&fields))
    }

    /// Encode a slice of `SessionRow` into a Lisp list.
    fn agent_rows_list(&mut self, rows: &[SessionRow]) -> Out {
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(self.agent_row_value(row)?);
        }
        Ok(self.vm.list_value(&out))
    }

    /// Hand off the scan, except in an isolate where no thread is available.
    /// Never fall back to a blocking scan on the editor after a pool error.
    fn agent_rows_scan(&mut self, args: &[Value], scan: impl FnOnce(crate::worker_jobs::Stop<'_>) -> Scanned + Send + 'static) -> Next {
        if self.vm.isolate_has_parent() {
            return super::job_wait::Parked::finish(scan(&|| false), self, args);
        }
        let pool = scans().ok_or_else(|| Fault::Error("Agent rows: could not start the worker".into()))?;
        let ticket = pool.start(scan, || Scanned::Since(Err(std::io::Error::other("the scan failed"))))
            .map_err(|error| Fault::Error(format!("Agent rows: {error}")))?;
        self.job_park(ticket, args)
    }

    /// Select filtered candidate IDs under ROOT (`offset`..`offset + limit`).
    pub(crate) fn agent_rows_candidates(
        &mut self,
        root: Value,
        exclude: Value,
        offset: i64,
        limit: i64,
        include_children: bool,
        include_settled: bool,
    ) -> Next {
        gated()?;
        let root = self.file_name_path(root)?;
        let exclude = self.agent_rows_exclude(exclude)?;
        let offset = usize::try_from(offset.max(0)).unwrap_or(0);
        let limit = usize::try_from(limit.max(0)).unwrap_or(0);
        self.agent_rows_scan(&[], move |stop| {
            Scanned::Candidates(rows::read_candidates(&root, &exclude, offset, limit, include_children, include_settled, stop))
        })
    }

    fn agent_rows_candidates_value(&mut self, res: &rows::CandidatesResult) -> Out {
        let attn_vals: Vec<Value> = res.attention.iter().map(|s| self.string(s)).collect();
        let attn = self.vm.list_value(&attn_vals);
        let mut recent_vals = Vec::with_capacity(res.recent.len());
        for (id, mtime) in &res.recent {
            let id_v = self.string(id);
            let mt_v = self.float(*mtime);
            recent_vals.push(self.cons(id_v, mt_v));
        }
        let recent = self.vm.list_value(&recent_vals);
        let fields = [
            (":attention", attn),
            (":recent", recent),
            (":more", number(res.more as u64)?),
            (":total", number(res.total as u64)?),
        ];
        let mut plist = Vec::with_capacity(fields.len() * 2);
        for (key, value) in fields {
            plist.push(self.intern(key));
            plist.push(value);
        }
        Ok(self.vm.list_value(&plist))
    }

    /// Read every non-excluded session row under ROOT (optionally matching PARENT).
    pub(crate) fn agent_rows_all(&mut self, root: Value, parent: Value, exclude: Value) -> Next {
        gated()?;
        let root = self.file_name_path(root)?;
        let parent = self.agent_rows_opt_str(parent)?;
        let exclude = self.agent_rows_exclude(exclude)?;
        self.agent_rows_scan(&[], move |stop| {
            Scanned::All(rows::read_all(&root, parent.as_deref(), &exclude, stop))
        })
    }

    /// Read one session row by ID under ROOT.
    pub(crate) fn agent_rows_one(&mut self, root: Value, id: Value) -> Out {
        gated()?;
        let root = self.file_name_path(root)?;
        let id = self.string_text(id)?;
        match rows::read_one(&root, &id).map_err(|e| Fault::Error(format!("Agent rows: {e}")))? {
            Some(row) => self.agent_row_value(&row),
            None => Ok(Value::NIL),
        }
    }

    /// List session IDs under ROOT matching optional PREFIX.
    pub(crate) fn agent_rows_ids(&mut self, root: Value, prefix: Value) -> Out {
        gated()?;
        let root = self.file_name_path(root)?;
        let prefix = self.agent_rows_opt_str(prefix)?;
        let ids = rows::list_ids(&root, prefix.as_deref())
            .map_err(|e| Fault::Error(format!("Agent rows: {e}")))?;
        let vals: Vec<Value> = ids.iter().map(|s| self.string(s)).collect();
        Ok(self.vm.list_value(&vals))
    }

    fn decode_since_place(&mut self, place: Value) -> Result<Option<SincePlace>> {
        if place == Value::NIL {
            return Ok(None);
        }
        let (sec_v, rest) = self.pair(place).ok_or_else(|| Fault::Wrong("consp", place))?;
        let sec = sec_v.as_integer().map_err(|_| Fault::Wrong("integerp", sec_v))?;
        if let Some((nsec_v, mut cursor)) = self.pair(rest) {
            let nsec = nsec_v.as_integer().map_err(|_| Fault::Wrong("integerp", nsec_v))?;
            let mut at_floor = Vec::new();
            while let Some((head, tail)) = self.pair(cursor) {
                at_floor.push(self.string_text(head)?);
                cursor = tail;
            }
            Ok(Some(SincePlace { stamp: (sec, nsec), at_floor }))
        } else {
            let nsec = rest.as_integer().map_err(|_| Fault::Wrong("integerp", rest))?;
            Ok(Some(SincePlace { stamp: (sec, nsec), at_floor: Vec::new() }))
        }
    }

    /// Return `(IDS . NEXT-PLACE)` for sessions changed since PLACE.
    pub(crate) fn agent_rows_since(&mut self, root: Value, place: Value) -> Next {
        gated()?;
        let root = self.file_name_path(root)?;
        let since = self.decode_since_place(place)?;
        self.agent_rows_scan(&[], move |stop| Scanned::Since(rows::rows_since(&root, since.as_ref(), stop)))
    }

    fn agent_rows_since_value(&mut self, (ids, next): (Vec<String>, SincePlace)) -> Out {
        let id_vals: Vec<Value> = ids.iter().map(|s| self.string(s)).collect();
        let ids_list = self.vm.list_value(&id_vals);
        let sec = Value::integer(next.stamp.0).map_err(Fault::Error)?;
        let nsec = Value::integer(next.stamp.1).map_err(Fault::Error)?;
        let next_place = if next.at_floor.is_empty() {
            self.cons(sec, nsec)
        } else {
            let floor_vals: Vec<Value> = next.at_floor.iter().map(|s| self.string(s)).collect();
            let floor_list = self.vm.list_value(&floor_vals);
            let tail = self.cons(nsec, floor_list);
            self.cons(sec, tail)
        };
        Ok(self.cons(ids_list, next_place))
    }

    /// Return the newest session ID matching PARENT and REQUEST under ROOT.
    pub(crate) fn agent_rows_requested(&mut self, root: Value, parent: Value, request: Value, exclude: Value) -> Next {
        gated()?;
        let root = self.file_name_path(root)?;
        let parent = self.agent_rows_opt_str(parent)?;
        let request = self.string_text(request)?;
        self.agent_rows_scan(&[exclude], move |stop| {
            Scanned::Requested(rows::requested(&root, parent.as_deref(), &request, stop))
        })
    }

    fn agent_requested_value(&mut self, rows: &rows::Matches, exclude: Value) -> Out {
        if self.kind(exclude) != super::Kind::HashTable {
            let ids = self.agent_rows_exclude(exclude)?;
            let found = rows.iter().rev().find(|(_, dir, _)| !ids.contains(dir));
            return Ok(self.opt_str(found.map(|(_, _, id)| id.as_str())));
        }
        // Check the live table on the requesting turn, never on a worker.
        for (_, dir, id) in rows.iter().rev() {
            self.job_look()?;
            let key = self.string(dir);
            if self.vm.declaration_hash_get(exclude, key).map_err(Fault::Error)?.is_none() {
                return Ok(self.string(id));
            }
        }
        Ok(Value::NIL)
    }

    /// Manage exclusive `owner.lock` ownership for an agents state root.
    pub(crate) fn agent_owner_lock(&mut self, root: Value, action: Value) -> Out {
        gated()?;
        let root = self.file_name_path(root)?;
        // HOST(std::fs, pure): normalize agents state root path for owner-lock key
        let key = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        match self.symbol_name_ref(action)? {
            "held" => Ok(Value::from_bool(self.vm.agent_logs.owner_locks.contains_key(&key))),
            "release" => {
                self.vm.agent_logs.owner_locks.remove(&key);
                Ok(Value::TRUE)
            }
            "acquire" => {
                if self.vm.agent_logs.owner_locks.contains_key(&key) {
                    return Ok(Value::TRUE);
                }
                match rows::try_lock_owner(&root).map_err(|e| Fault::Error(format!("Agent owner lock: {e}")))? {
                    Some(file) => {
                        // HOST(std::fs, pure): normalize newly created state root path for owner-lock key
                        let key = std::fs::canonicalize(&root).unwrap_or(root);
                        self.vm.agent_logs.owner_locks.insert(key, file);
                        Ok(Value::TRUE)
                    }
                    None => Ok(Value::NIL),
                }
            }
            other => Err(Fault::Error(format!("Unknown owner lock action: {other}"))),
        }
    }

    fn parse_transcript_harness(&self, value: Value) -> Result<TranscriptHarness> {
        match self.symbol_name_ref(value)? {
            "claude" => Ok(TranscriptHarness::Claude),
            "codex" => Ok(TranscriptHarness::Codex),
            other => Err(Fault::Error(format!("Unsupported native transcript harness: {other}"))),
        }
    }

    /// Incrementally describe one Claude/Codex transcript file up to 1 MiB.
    pub(crate) fn agent_transcript_describe(&mut self, path: Value, size: i64, harness: Value) -> Out {
        gated()?;
        let path = self.file_name_path(path)?;
        let size = u64::try_from(size.max(0)).unwrap_or(0);
        let head = transcripts::describe_file(&path, size, self.parse_transcript_harness(harness)?);
        let id = self.opt_str(head.id.as_deref());
        let cwd = self.opt_str(head.cwd.as_deref());
        let prompt = self.opt_str(head.prompt.as_deref());
        Ok(self.plist(&[(":unreadable", Value::from_bool(head.unreadable)), (":id", id), (":cwd", cwd), (":prompt", prompt)]))
    }

    fn decode_transcript_places(&self, places: Value) -> Result<Vec<TranscriptPlace>> {
        let items = self.vm.list_values(places).map_err(|_| Fault::Wrong("listp", places))?;
        let mut out = Vec::with_capacity(items.len());
        for entry in items {
            let parts = self.vm.list_values(entry).map_err(|_| Fault::Wrong("listp", entry))?;
            if parts.len() < 4 {
                return Err(Fault::Error("Transcript place must be (DIR HARNESS PROVIDER CONFIG-DIR)".into()));
            }
            out.push(TranscriptPlace {
                dir: self.file_name_path(parts[0])?,
                harness: self.parse_transcript_harness(parts[1])?,
                provider: self.string_text(parts[2])?,
                config_dir: self.agent_rows_opt_str(parts[3])?,
            });
        }
        Ok(out)
    }

    fn decode_transcript_cache(&self, cache: Value) -> Result<HashMap<String, (u64, f64)>> {
        if cache == Value::NIL { return Ok(HashMap::new()); }
        let items = self.vm.list_values(cache).map_err(|_| Fault::Wrong("listp", cache))?;
        let mut out = HashMap::with_capacity(items.len());
        for entry in items {
            let parts = self.vm.list_values(entry).map_err(|_| Fault::Wrong("listp", entry))?;
            if parts.len() >= 3
                && let Some(size) = parts[1].as_integer().ok().and_then(|n| u64::try_from(n).ok())
                && let Some(mtime) = self.number_value(parts[2])
            {
                out.insert(self.string_text(parts[0])?, (size, mtime));
            }
        }
        Ok(out)
    }

    fn encode_scanned_transcript(&mut self, item: &ScannedTranscript) -> Out {
        let fields = [
            (":cached", Value::from_bool(item.cached)), (":unreadable", Value::from_bool(item.unreadable)),
            (":path", self.string(&item.path)), (":size", number(item.size)?),
            (":mtime", self.float(item.mtime)), (":harness", self.intern(item.harness.as_str())),
            (":provider", self.string(&item.provider)), (":config-dir", self.opt_str(item.config_dir.as_deref())),
            (":id", self.opt_str(item.id.as_deref())), (":cwd", self.opt_str(item.cwd.as_deref())),
            (":prompt", self.opt_str(item.prompt.as_deref())),
        ];
        Ok(self.plist(&fields))
    }

    /// Scan configured Claude/Codex transcript places up to LIMIT newest per place.
    pub(crate) fn agent_transcripts_scan(&mut self, places: Value, limit: i64, cache: Value) -> Out {
        gated()?;
        let places = self.decode_transcript_places(places)?;
        let limit = usize::try_from(limit.max(0)).unwrap_or(0);
        let cache = self.decode_transcript_cache(cache)?;
        let items = transcripts::scan_transcripts(&places, limit, &cache);
        let mut out = Vec::with_capacity(items.len());
        for item in &items {
            out.push(self.encode_scanned_transcript(item)?);
        }
        Ok(self.vm.list_value(&out))
    }

    /// Incrementally look up `UUIDS` (nil for all) in session `romacs.jsonl` at `PATH`.
    pub(crate) fn agent_romacs_lookup(&mut self, path: Value, uuids: Value, limit: i64) -> Out {
        gated()?;
        let path = self.file_name_path(path)?;
        let limit = usize::try_from(limit.max(0)).unwrap_or(0);
        let ids = if uuids == Value::NIL {
            None
        } else {
            let mut out = Vec::new();
            for item in self.list_elements(uuids)? {
                out.push(self.string_text(item)?);
            }
            Some(out)
        };
        let mut cache = std::mem::take(&mut self.vm.agent_logs.romacs_indices);
        let found = cache.lookup(&path, ids.as_deref(), limit, || self.native_poll());
        self.vm.agent_logs.romacs_indices = cache;
        match found? {
            Some(result) => self.encode_romacs_lookup(result),
            None => Ok(Value::NIL),
        }
    }

    fn encode_romacs_lookup(&mut self, result: LookupResult) -> Out {
        let mut reqs = Vec::with_capacity(result.requests.len());
        for (uuid, val) in result.requests {
            let key = self.string(&uuid);
            let encoded = match val {
                RequestVal::Int(n) => Value::integer(n).map_err(Fault::Error)?,
                RequestVal::Str(s) => self.string(&s),
                RequestVal::Json(raw) => {
                    let tag = self.intern("json");
                    let text = self.string(&raw);
                    self.cons(tag, text)
                }
            };
            reqs.push(self.cons(key, encoded));
        }
        let mut answers = Vec::with_capacity(result.answers.len());
        for (uuid, bucket) in result.answers {
            let key = self.string(&uuid);
            let total = number(bucket.total as u64)?;
            let lines: Vec<Value> = bucket.lines.iter().map(|l| self.string(l)).collect();
            let list = self.vm.list_value(&lines);
            let tail = self.cons(total, list);
            answers.push(self.cons(key, tail));
        }
        let fields = [
            (":requests", self.vm.list_value(&reqs)),
            (":answers", self.vm.list_value(&answers)),
            (":scanned", number(result.scanned)?),
        ];
        Ok(self.plist(&fields))
    }
}

/// N as a fixnum.
fn number(n: u64) -> Out {
    i64::try_from(n).map_err(|_| Fault::Error("Agent log offset past a fixnum".into())).and_then(|n| Value::integer(n).map_err(Fault::Error))
}

#[cfg(test)]
mod tests {
    use crate::agent_log::rows::{self, SincePlace};
    use romacs_core::{Step, TurnId, Wait, Woke};
    use std::path::Path;
    use std::time::Duration;

    fn vm() -> crate::Vm {
        let mut vm = crate::Vm::new();
        vm.share_quit_signal(std::sync::Arc::new(crate::QuitSignal::new()));
        vm.enter_busy();
        vm
    }

    fn text(vm: &mut crate::Vm, form: &str) -> String {
        vm.eval_source(form).and_then(crate::Local::display).unwrap()
    }

    /// Three sessions, each with a manifest at its own mtime.
    fn corpus(root: &Path) {
        for (n, id) in ["aa000001", "bb000002", "cc000003"].iter().enumerate() {
            std::fs::create_dir_all(root.join(id)).unwrap();
            let manifest = root.join(id).join("manifest.json");
            std::fs::write(&manifest, format!("{{\"id\":\"{id}\"}}")).unwrap();
            touch(&manifest, 1_700_000_000 + i64::try_from(n).unwrap());
        }
    }

    fn touch(path: &Path, secs: i64) {
        let ts = rustix::fs::Timespec { tv_sec: secs, tv_nsec: 0 };
        let times = rustix::fs::Timestamps { last_access: ts, last_modification: ts };
        rustix::fs::utimensat(rustix::fs::CWD, path, &times, rustix::fs::AtFlags::empty()).unwrap();
    }

    /// `romacs--agent-rows-since`'s answer as Lisp prints it.
    fn printed((ids, next): &(Vec<String>, SincePlace)) -> String {
        let ids = if ids.is_empty() { "nil".to_owned() } else {
            format!("({})", ids.iter().map(|id| format!("{id:?}")).collect::<Vec<_>>().join(" "))
        };
        let mut keys = String::new();
        for key in &next.at_floor {
            use std::fmt::Write;
            write!(keys, " {key:?}").unwrap();
        }
        if keys.is_empty() { format!("({ids} {} . {})", next.stamp.0, next.stamp.1) } else { format!("({ids} {} {}{keys})", next.stamp.0, next.stamp.1) }
    }

    /// Resume ID until it ends, each wake its descriptor's readiness.
    fn resumed(vm: &mut crate::Vm, id: TurnId, mut step: Step) {
        while let Step::Waiting(Wait::Poll { fds, .. }) = &step {
            let woke = crate::subprocess::poll(fds, Some(Duration::from_secs(10))).unwrap();
            assert!(woke.iter().any(|&r| r != 0), "the scan answered");
            text(vm, "(garbage-collect)");
            step = vm.resume_turn(id, Woke::Polled(woke)).unwrap();
        }
        assert_eq!(step, Step::Done);
    }

    /// A held scan parks its turn while another runs; a quit gives it up
    /// and stops it, freeing the one scan worker; a held scan released
    /// answers its own turn once, as the scan in place would.
    #[test]
    fn a_rows_scan_parks_quits_and_answers_once() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (held, plain) = (tmp.path().join("held"), tmp.path().join("plain"));
        corpus(&held);
        corpus(&plain);
        let mut vm = vm();
        let since = |root: &Path, place: &str| format!("(romacs--agent-rows-since {:?} {place})", root.to_str().unwrap());

        let quitted = TurnId(1);
        let step = vm.run_turn(quitted, &format!("(setq r1 (condition-case nil {} (quit 'quit)))", since(&held, "nil"))).unwrap();
        assert!(matches!(step, Step::Waiting(_)), "the held scan parked its turn: {step:?}");
        assert_eq!(vm.run_turn(TurnId(2), "(setq other (+ 1 2))").unwrap(), Step::Done, "an unrelated turn ran");
        assert_eq!(text(&mut vm, "(list other (boundp 'r1))"), "(3 nil)");
        assert_eq!(vm.resume_turn(quitted, Woke::Quit).unwrap(), Step::Done);
        assert_eq!(text(&mut vm, "r1"), "quit");
        assert!(vm.agent_logs.scans.is_empty(), "a quit retires its ticket");

        // The one worker is free only if the quitted scan stopped.
        let first = TurnId(3);
        let step = vm.run_turn(first, &format!("(setq r3 {})", since(&plain, "nil"))).unwrap();
        resumed(&mut vm, first, step);
        let direct = rows::rows_since(&plain, None, &|| false).unwrap();
        assert_eq!(text(&mut vm, "r3"), printed(&direct));

        touch(&plain.join("bb000002/manifest.json"), 1_700_000_100);
        touch(&held.join("bb000002/manifest.json"), 1_700_000_100);
        let released = TurnId(4);
        let step = vm.run_turn(released, &format!("(setq r4 {})", since(&held, "(cdr r3)"))).unwrap();
        assert!(matches!(step, Step::Waiting(_)), "{step:?}");
        assert_eq!(text(&mut vm, "(boundp 'r4)"), "nil", "no answer before the scan's");
        std::fs::write(tmp.path().join("release"), "").unwrap();
        resumed(&mut vm, released, step);
        let direct = rows::rows_since(&held, Some(&direct.1), &|| false).unwrap();
        assert!(direct.0.iter().any(|id| id == "bb000002"), "{direct:?}");
        assert_eq!(text(&mut vm, "r4"), printed(&direct));
        assert!(vm.agent_logs.scans.is_empty(), "its answer retired its ticket");
        assert!(vm.resume_turn(released, Woke::Quit).is_err(), "an ended turn is answered no more");
    }

    #[test]
    fn a_backlog_never_sends_a_scan_back_to_the_editor() {
        let tmp = tempfile::TempDir::new().unwrap();
        let held = tmp.path().join("held-backlog");
        let plain = tmp.path().join("plain");
        corpus(&held);
        corpus(&plain);
        let mut vm = vm();
        let ask = |root: &Path| format!("(romacs--agent-rows-since {root:?} nil)");
        let mut pending = Vec::new();
        // One blocked worker. All subsequent requests must queue, including
        // the one beyond the old synchronous fallback threshold.
        for n in 1..=17 {
            let id = TurnId(n);
            let root = if n == 1 { &held } else { &plain };
            let step = vm.run_turn(id, &ask(root)).unwrap();
            assert!(matches!(step, Step::Waiting(_)), "scan {n} ran on the editor: {step:?}");
            pending.push((id, step));
        }
        let all = format!("(setq all-rows (romacs--agent-rows-all {plain:?} nil '(\"bb000002\")))");
        let step = vm.run_turn(TurnId(18), &all).unwrap();
        assert!(matches!(step, Step::Waiting(_)), "unwindowed rows ran on the editor: {step:?}");
        pending.push((TurnId(18), step));
        assert_eq!(vm.run_turn(TurnId(19), "(setq peer (+ 3 4))").unwrap(), Step::Done);
        assert_eq!(text(&mut vm, "peer"), "7");
        std::fs::write(tmp.path().join("release"), "").unwrap();
        for (id, step) in pending { resumed(&mut vm, id, step); }
        assert_eq!(text(&mut vm, "(length all-rows)"), "2");
        assert!(vm.agent_logs.scans.is_empty());
    }
}

#[cfg(test)]
#[test]
fn journal_inputs_reports_partial_results_and_signals_argument_errors() -> crate::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.jsonl");
    std::fs::write(&path, b"{\"in\":{\"romacsQueued\":\"sent\"}}\ntorn").unwrap();
    let mut vm = crate::Vm::new();
    let path = serde_json::to_string(&path).unwrap();
    let query = format!(r#"(equal (romacs--journal-inputs {path} '("sent" "other" "sent")) '(nil "sent"))"#);
    assert!(vm.eval_source(&query)?.is_t());
    for args in ["nil nil", r#""" '("id" . 1)"#, r#""" '(42)"#] {
        let query = format!("(condition-case nil (romacs--journal-inputs {args}) (wrong-type-argument t))");
        assert!(vm.eval_source(&query)?.is_t(), "{args}");
    }
    Ok(())
}
