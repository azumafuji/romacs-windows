//! Lisp search boundary. The engine borrows text and returns byte offsets.
use crate::{coordinates::ByteOffset, data::Object, lstring::{OwnedStr, StrView}, variable_runtime::Places, HashMap, Primitive, Result, Value, Vm, data, prim};
use search::{BufferSearch, Outcome, Subject};
use romacs_regex::{self as regex, EmacsStr, EmacsText};
use std::ops::Range;
#[path = "regexp_syntax.rs"]
mod syntax;
pub(crate) use syntax::{parse_syntax_descriptor, VmSyntax};

#[cfg(test)]
#[path = "regexp_entry_tests.rs"]
mod entry_tests;
#[path = "regexp_compile.rs"]
mod compile;
#[path = "regexp_registers.rs"]
mod registers;
pub(crate) use registers::{register_position, register_value};
#[path = "regexp_search.rs"]
mod search;
#[path = "regexp_matcher.rs"]
mod matcher;
pub(crate) use matcher::StringMatcher;
#[path = "regexp_plain.rs"]
mod plain;
pub(crate) use plain::FileNamePatterns;
#[path = "regexp_lines.rs"]
mod lines;
pub(crate) use lines::{LineKind, LineScan};
#[path = "regexp_chunked.rs"]
pub(crate) mod chunked;
#[cfg(test)]
#[path = "regexp_cache_tests.rs"]
mod cache_tests;
#[cfg(test)]
#[path = "regexp_plain_tests.rs"]
mod plain_tests;

#[cfg(test)]
thread_local! {
    /// The buffer positions this thread's searches converted between bytes
    /// and characters, and the strings they copied to read.
    static CONVERTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COPIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The syntax this thread's searches prepared (`regexp_syntax`).
    static PREPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
fn note(counter: &'static std::thread::LocalKey<std::cell::Cell<usize>>, n: usize) {
    counter.with(|c| c.set(c.get() + n));
}

#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct MatchState {
    // Character positions, string-relative or one-based buffer positions.
    // No heap indices: collection may move every VM object between calls.
    pub(crate) groups: Vec<Option<(usize, usize)>>,
    pub(crate) succeeded: bool,
}

pub(super) fn is_regexp_primitive(p: Primitive) -> bool {
    matches!(
        p,
        Primitive::LookingAt
            | Primitive::StringMatch
            | Primitive::MatchString
            | Primitive::MatchBeginning
            | Primitive::MatchEnd
            | Primitive::MatchData
            | Primitive::ReSearchForward
            | Primitive::ReSearchBackward
            | Primitive::PosixLookingAt
            | Primitive::PosixStringMatch
            | Primitive::PosixSearchForward
            | Primitive::PosixSearchBackward
            | Primitive::SearchForward
            | Primitive::SearchBackward
            | Primitive::SyntaxTable
            | Primitive::StandardSyntaxTable
            | Primitive::CopySyntaxTable
            | Primitive::SetSyntaxTable
            | Primitive::ModifySyntaxEntry
    )
}

/// Bytes on either side of what a buffer search reaches that its window
/// also holds: an assertion reads at most the character before or after
/// a position (`\b', `^', `$', `\_<'), four bytes at most, so a window
/// that does not end at the accessible text's bound gives the engine no
/// false bound there. Edit-and-search loops move the gap about twice this
/// per step.
pub(crate) const SEARCH_MARGIN: usize = 16;

enum Fault {
    Signal(&'static str, Vec<Value>),
    Text(&'static str, String),
    Wrong(&'static str, Value),
    Internal(String),
}
impl Fault {
    fn overflow() -> Self {
        Self::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into())
    }
}
fn fixnum(v: Value) -> SearchResult<i64> {
    v.integer_value().ok_or_else(|| Fault::Wrong("fixnump", v))
}
impl From<String> for Fault {
    fn from(s: String) -> Self {
        Self::Internal(s)
    }
}
type SearchResult<T> = std::result::Result<T, Fault>;

/// What a cached pattern folds case with: nothing, the standard table,
/// or the completion translation over a buffer's case-canon table.
#[derive(Clone, Copy, PartialEq, romacs_snapshot::Snapshot)]
pub(crate) enum Translation { None, Standard, Completion(Value) }

/// search.c's searchbufs: compiled patterns by source, so a pattern
/// searched again is not compiled again (`compile_pattern`). A pattern whose
/// compilation read the syntax table is kept for that table. GNU keeps
/// 20; one major mode's font-lock keywords and cc-mode's scanners use a
/// few hundred, so this keeps enough for a session's working set and drops
/// the least recently used beyond it.
/// The cache owns its patterns, and a search borrows one where it lies
/// (`PatternId`), so nothing shares them and nothing locks them: the cache
/// moves with its VM.
#[derive(Default)]
pub(crate) struct PatternCache {
    /// The cached patterns by slot; a slot eviction freed is None until reused.
    entries: Vec<Option<CachedPattern>>,
    /// Each source's slots.
    index: HashMap<Vec<u8>, Vec<usize>>,
    /// The slots eviction freed.
    free: Vec<usize>,
    len: usize,
    /// Uses so far: the clock `CachedPattern::used` and `serial` read.
    clock: u64,
    /// The variables every search or syntax scan reads, found by name at
    /// the first and kept: each reads the variable itself, as GNU's reads
    /// its C variable, whatever its name is interned as later.
    slots: Option<SearchSlots>,
    /// The last literal search's string, quoted: its bytes are kept for
    /// the next.
    quoted: Vec<u8>,
}
struct SearchSlots {
    preserve_match_data: usize,
    match_buffer: usize,
    standard_syntax: usize,
    /// `case-fold-search`, often buffer-local.
    case_fold: Places<1>,
    /// `search-spaces-regexp` (`compile.rs`).
    spaces: Places<1>,
    /// `parse-sexp-lookup-properties`, which `syntax-propertize` sets
    /// buffer-locally.
    lookup_properties: Places<1>,
    scan: Places<{ SCAN_VARIABLES.len() }>,
    /// `forward-comment-function`, which replaces `forward-comment`.
    forward_comment: Places<1>,
    /// `romacs-inhibit-syntax-summaries` and `romacs-syntax-summaries-check`.
    summaries: Places<2>,
}
/// The variables a syntax scan obeys, in the order [`Vm::scan_variables`]
/// gives their values: six flags, then how far `syntax-propertize` has
/// gone.
pub(crate) const SCAN_VARIABLES: [&str; 7] = ["parse-sexp-lookup-properties", "parse-sexp-ignore-comments",
    "comment-end-can-be-escaped", "multibyte-syntax-as-symbol", "open-paren-in-column-0-is-defun-start",
    "comment-use-syntax-ppss", "syntax-propertize--done"];
impl PatternCache {
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn retain(&mut self, keep: impl Fn(&CachedPattern) -> bool) {
        let (entries, free) = (&mut self.entries, &mut self.free);
        self.index.retain(|_, slots| {
            slots.retain(|&slot| {
                let kept = entries[slot].as_ref().is_some_and(&keep);
                if !kept { entries[slot] = None; free.push(slot); }
                kept
            });
            !slots.is_empty()
        });
        self.len = self.index.values().map(Vec::len).sum();
    }
    /// Drop the least recently used pattern.
    fn evict(&mut self) {
        let entries = &self.entries;
        let oldest = self.index.iter()
            .flat_map(|(source, slots)| slots.iter().enumerate()
                .filter_map(move |(i, &slot)| Some((entries[slot].as_ref()?.used, source, i))))
            .min_by_key(|&(used, ..)| used)
            .map(|(_, source, i)| (source.clone(), i));
        let Some((source, i)) = oldest else { return };
        let Some(slots) = self.index.get_mut(&source) else { return };
        let slot = slots.swap_remove(i);
        if slots.is_empty() { self.index.remove(&source); }
        self.entries[slot] = None;
        self.free.push(slot);
        self.len -= 1;
    }
    /// Without a syntax table only a pattern independent of syntax and
    /// category lookups can answer. Otherwise check the table used to compile.
    #[inline]
    fn find(&self, pattern: EmacsStr<'_>, posix: bool, key: Translation, table: Option<Value>) -> Option<usize> {
        self.index.get(pattern.emacs_bytes())?.iter().copied().find(|&slot| {
            self.entries[slot].as_ref().is_some_and(|e| {
                e.multibyte == pattern.is_multibyte() && e.posix == posix && e.translation == key
                    && match table {
                        Some(table) => e.syntax.is_none_or(|t| t == table),
                        None => e.syntax.is_none() && !e.reads_lookup,
                    }
            })
        })
    }
    /// The pattern in SLOT (`find`), its use counted, and set for a search
    /// of MULTIBYTE text when given.
    #[inline]
    fn touch(&mut self, slot: usize, multibyte: Option<bool>) -> Option<PatternId> {
        self.clock += 1;
        let entry = self.entries.get_mut(slot)?.as_mut()?;
        entry.used = self.clock;
        if let Some(multibyte) = multibyte { entry.compiled.set_target_multibyte(multibyte); }
        Some(PatternId { slot, serial: entry.serial })
    }
    /// ENTRY cached for SOURCE, in place of the least recently used at the bound.
    fn insert(&mut self, source: &[u8], mut entry: CachedPattern) -> PatternId {
        if self.len >= PATTERN_CACHE_SIZE {
            self.evict();
        }
        self.clock += 1;
        (entry.used, entry.serial) = (self.clock, self.clock);
        let id = PatternId { slot: self.free.pop().unwrap_or(self.entries.len()), serial: self.clock };
        if id.slot == self.entries.len() { self.entries.push(None); }
        self.entries[id.slot] = Some(entry);
        self.index.entry(source.to_vec()).or_default().push(id.slot);
        self.len += 1;
        id
    }
    /// The pattern ID names, unless it left the cache.
    #[inline]
    fn pattern(&self, id: PatternId) -> SearchResult<&regex::CompiledPattern> {
        self.entries.get(id.slot).and_then(Option::as_ref).filter(|e| e.serial == id.serial)
            .map(|e| &*e.compiled).ok_or_else(|| Fault::Internal(STALE.into()))
    }

    /// Set a cached pattern for the subject's representation.
    #[inline]
    fn aim(&mut self, id: PatternId, multibyte: bool) -> SearchResult<()> {
        let entry = self.entries.get_mut(id.slot).and_then(Option::as_mut)
            .filter(|e| e.serial == id.serial).ok_or_else(|| Fault::Internal(STALE.into()))?;
        entry.compiled.set_target_multibyte(multibyte);
        Ok(())
    }
}

/// A cached pattern: its slot, and the clock it was cached at, which a
/// pattern cached later in the same slot does not share.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct PatternId {
    slot: usize,
    serial: u64,
}

/// `Send`, as a `Vm` moving to another thread needs its pattern cache, and a
/// matcher built from it, to be.
const _: fn() = || { fn send<T: Send>() {} send::<PatternCache>(); send::<StringMatcher>(); };

struct CachedPattern {
    multibyte: bool,
    /// Compiled for the longest match (search.c `posix`).
    posix: bool,
    translation: Translation,
    /// The syntax table the compiled fastmap read (GNU `used_syntax`).
    syntax: Option<Value>,
    /// Whether the compilation reads a syntax or category table
    /// (`CompiledPattern::reads_lookup`), fixed when it compiled.
    reads_lookup: bool,
    compiled: Box<regex::CompiledPattern>,
    /// The cache's clock at the last use.
    used: u64,
    /// The cache's clock when it was cached (`PatternId`).
    serial: u64,
}

/// The patterns [`PatternCache`] keeps.
const PATTERN_CACHE_SIZE: usize = 1024;

/// A cached pattern dropped between its lookup and its search: no path
/// collects or compiles there, so this is a bug.
const STALE: &str = "a cached regexp left the cache before its search";

impl Vm {
    fn regexp_fault(&mut self, fault: Fault) -> prim::Fault {
        match fault {
            Fault::Wrong(predicate, value) => prim::Fault::Wrong(predicate, value),
            Fault::Internal(text) => prim::Fault::Error(text),
            Fault::Text(name, text) => {
                let condition = self.intern(name);
                let text = self.allocate_object(Object::String(Box::new(data::LispString::new(&text))));
                let data = self.list_value(&[text]);
                prim::Fault::Signal(condition, data)
            }
            Fault::Signal(name, values) => {
                let condition = self.intern(name);
                let data = self.list_value(&values);
                prim::Fault::Signal(condition, data)
            }
        }
    }

    /// Only a pattern that must outlive a borrow of the VM needs copying.
    fn regexp_input(&self, v: Value) -> SearchResult<OwnedStr> {
        #[cfg(test)]
        note(&COPIED, 1);
        Ok(OwnedStr::copy(self.regexp_subject(v)?))
    }
    fn regexp_subject(&self, v: Value) -> SearchResult<StrView<'_>> {
        self.str_view(v).ok_or_else(|| Fault::Wrong("stringp", v))
    }

    /// Stream a region in order. Unlike `accessible_span`, a reversed
    /// region must be declined.
    pub(crate) fn with_region_chunks<R>(&mut self, start: i64, end: i64, scan: impl FnOnce(&romacs_store::Text, Range<usize>, bool) -> R) -> Result<Option<R>> {
        let unavailable = |_| String::from("buffer text unavailable");
        let text = self.current_text().map_err(unavailable)?;
        let (begv, zv) = text.bounds().map_err(unavailable)?;
        if start < begv || end > zv || start > end { return Ok(None); }
        let bytes = text.byte_of_position(start)?.0..text.byte_of_position(end)?.0;
        Ok(Some(scan(text.store_text(), bytes, text.multibyte())))
    }
    #[inline]
    fn search_slots(&mut self) -> &mut SearchSlots {
        if self.mutator_rest.regexp_cache.slots.is_none() {
            self.mutator_rest.regexp_cache.slots = Some(SearchSlots {
                preserve_match_data: self.slot("inhibit-changing-match-data"),
                match_buffer: self.slot("#:vm2-match-buffer"),
                standard_syntax: self.slot("#:vm2-standard-syntax"),
                case_fold: Places::new([self.slot("case-fold-search")]),
                spaces: Places::new([self.slot("search-spaces-regexp")]),
                lookup_properties: Places::new([self.slot("parse-sexp-lookup-properties")]),
                scan: Places::new(SCAN_VARIABLES.map(|name| self.slot(name))),
                forward_comment: Places::new([self.slot("forward-comment-function")]),
                summaries: Places::new([self.slot("romacs-inhibit-syntax-summaries"), self.slot("romacs-syntax-summaries-check")]),
            });
        }
        self.mutator_rest.regexp_cache.slots.as_mut().expect("found above")
    }
    /// The values in the current buffer of the variables AT names among
    /// the search slots, read where they were last found while that holds.
    fn search_values<const N: usize>(&mut self, at: fn(&mut SearchSlots) -> &mut Places<N>) -> Result<[Value; N]> {
        let mut places = *at(self.search_slots());
        if let Some(values) = self.read_places(&places) {
            return Ok(values);
        }
        let values = self.find_places(&mut places)?;
        *at(self.search_slots()) = places;
        Ok(values)
    }
    /// The values in the current buffer of [`SCAN_VARIABLES`], in order.
    pub(crate) fn scan_variables(&mut self) -> Result<[Value; SCAN_VARIABLES.len()]> {
        self.search_values(|slots| &mut slots.scan)
    }
    /// `forward-comment-function` in the current buffer.
    pub(crate) fn forward_comment_function(&mut self) -> Result<Value> {
        self.search_values(|slots| &mut slots.forward_comment).map(|[function]| function)
    }
    /// Whether the current buffer's syntax scans leave the summaries
    /// alone (`romacs-inhibit-syntax-summaries`), and whether they check
    /// them against the scanner (`romacs-syntax-summaries-check`).
    pub(crate) fn summary_variables(&mut self) -> Result<[bool; 2]> {
        let set = |value: Value| value != Value::NIL && value != Value::UNBOUND;
        self.search_values(|slots| &mut slots.summaries).map(|values| values.map(set))
    }
    /// The symbol `syntax-table`, as the VM started with it.
    pub(crate) fn syntax_table_symbol(&self) -> Value {
        Value::reference(self.known_captured(crate::known::Known::SyntaxTable) + 1, 7)
    }
    #[inline]
    fn regexp_preserve(&mut self) -> bool {
        let slot = self.search_slots().preserve_match_data;
        self.var(slot) != Value::NIL
    }
    /// The current buffer's binding: case-fold-search is often buffer-local.
    fn regexp_case_fold(&mut self) -> SearchResult<bool> {
        let [fold] = self.search_values(|slots| &mut slots.case_fold)?;
        Ok(fold != Value::NIL)
    }
    fn regexp_string_match(&mut self, [pattern, string, start, inhibit]: [Value; 4], posix: bool) -> SearchResult<Value> {
        self.regexp_subject(pattern)?;
        let view = self.regexp_subject(string)?;
        let from = search::string_start(string, start, view.chars)?;
        let prepared = self.prepare_search(pattern, Subject::String(string), posix, view.multibyte)?;
        let save = inhibit == Value::NIL && !self.regexp_preserve();
        let armed = self.arm_regexp_quit();
        let view = self.regexp_subject(string)?;
        // Use the string's cursor so increasing starts never reread a prefix.
        let byte = if from == 0 || !view.multibyte || view.chars == view.bytes.len() { from } else {
            view.bytes.len() - self.str_view_from(string, from).map_or(0, |tail| tail.bytes.len())
        };
        let compiled = self.mutator_rest.regexp_cache.pattern(prepared.id)?;
        let syntax = prepared.source.map(|source| VmSyntax::new(self, source));
        let found = search::string_match(compiled, syntax::lookup(syntax.as_ref()), view, (byte, from), save);
        self.regexp_quit(armed)?;
        search::check_overflow()?;
        let Some((at, registers)) = found else { return Ok(Value::NIL) };
        if save { self.regexp_save(&registers, Value::NIL); }
        Ok(Value::integer(at)?)
    }

    /// For `looking-at`, BOUND means INHIBIT-MODIFY. The other primitives
    /// move point after the search according to NOERROR.
    fn regexp_buffer_search(&mut self, p: Primitive, posix: bool, [pattern, bound, noerror, repeat]: [Value; 4]) -> SearchResult<Value> {
        let count = search::repeat_count(p, repeat)?;
        self.regexp_subject(pattern)?;
        let index = self.buffer_index()?;
        let text = self.text_at(index)?;
        let limit = if p == Primitive::LookingAt || bound == Value::NIL {
            None
        } else if let Some(Object::Marker(m)) = self.object_if(bound) {
            Some(self.attached_position(m)?.ok_or_else(|| Fault::Text("error", "Marker does not point anywhere".into()))?)
        } else {
            Some(bound.integer_value().ok_or_else(|| Fault::Wrong("integer-or-marker-p", bound))?)
        };
        let search = BufferSearch::new(text, p, count, limit)?;
        if count == 0 { return Ok(Value::integer(text.pt()?)?); }
        let subject = if matches!(p, Primitive::SearchForward | Primitive::SearchBackward) {
            Subject::Literal(index)
        } else { Subject::Buffer(index) };
        let prepared = self.prepare_search(pattern, subject, posix, text.multibyte())?;
        if search.looking && search::fast_reject(self.text_at(index)?, self.mutator_rest.regexp_cache.pattern(prepared.id)?) {
            return Ok(Value::NIL);
        }
        let save = (!search.looking || bound == Value::NIL) && !self.regexp_preserve();
        let armed = self.arm_regexp_quit();
        let compiled = self.mutator_rest.regexp_cache.pattern(prepared.id)?;
        let syntax = prepared.source.map(|source| VmSyntax::new(self, source));
        let rebase = |base| { if let Some(s) = &syntax { s.set_base(base); } };
        let query = chunked::Query { pat: compiled, syntax: syntax::lookup(syntax.as_ref()), rebase: &rebase };
        let (outcome, registers) = search.run(self.text_at(index)?, query, save)?;
        self.regexp_quit(armed)?;
        // Even a failed repetition or overflow publishes its last match.
        if let Some(registers) = registers { self.regexp_save(&registers, self.buffer_cell()); }
        let (point, result) = match outcome {
            Outcome::Overflow => return Err(Fault::overflow()),
            Outcome::Looking(found) => return Ok(Value::from_bool(found)),
            Outcome::Found(point, at) => (point, at),
            Outcome::Missing if noerror == Value::NIL => return Err(Fault::Signal("search-failed", vec![pattern])),
            Outcome::Missing if noerror == Value::TRUE => return Ok(Value::NIL),
            Outcome::Missing => (search.limit, None),
        };
        // A legacy primitive entered with no park holds its claim.
        self.put_point(index, ByteOffset(point)).map_err(|_| Fault::Internal("point".into()))?;
        Ok(result.map_or(Ok(Value::NIL), Value::integer)?)
    }

    fn regexp_primitive(&mut self, primitive: Primitive, start: usize, n: usize) -> SearchResult<Value> {
        use Primitive as Op;
        // search.c: each posix- primitive is its plain search compiled for
        // the longest match.
        let (p, posix) = match primitive {
            Op::PosixLookingAt => (Op::LookingAt, true),
            Op::PosixStringMatch => (Op::StringMatch, true),
            Op::PosixSearchForward => (Op::ReSearchForward, true),
            Op::PosixSearchBackward => (Op::ReSearchBackward, true),
            p => (p, false),
        };
        let valid = crate::prim::arity(primitive.value())
            .is_some_and(|(min, max)| n >= min && max.is_none_or(|max| n <= max));
        if !valid {
            return Err(Fault::Signal(
                "wrong-number-of-arguments",
                vec![primitive.value(), Value::integer(n)?],
            ));
        }
        let arg = |i| {
            if i < n {
                self.mutator.stack[start + i]
            } else {
                Value::NIL
            }
        };
        let args = [arg(0), arg(1), arg(2), arg(3)];
        match p {
            Op::SyntaxTable | Op::StandardSyntaxTable | Op::CopySyntaxTable | Op::SetSyntaxTable | Op::ModifySyntaxEntry => {
                self.regexp_syntax_primitive(p, &args)
            }
            Op::MatchBeginning | Op::MatchEnd => self.mutator.regexp.checked_group(args[0])?
                .map_or(Ok(Value::NIL), |(a, b)| register_value(if p == Op::MatchBeginning { a } else { b }))
                .map_err(Into::into),
            Op::MatchString => self.regexp_match_string(args[0], args[1]),
            Op::MatchData => self.regexp_match_data(args[0], args[1], args[2]),
            Op::StringMatch => self.regexp_string_match(args, posix),
            _ => self.regexp_buffer_search(p, posix, args),
        }
    }
    pub(super) fn regexp_call(
        &mut self,
        p: Primitive,
        start: usize,
        n: usize,
        error: &mut Option<String>,
        signal: &mut Option<(Value, Value)>,
    ) -> Option<Value> {
        let fault = match self.regexp_primitive(p, start, n) {
            Ok(v) => return Some(v),
            Err(e) => e,
        };
        let (name, values) = match fault {
            Fault::Signal(name, values) => (name, values),
            Fault::Wrong(predicate, value) => {
                ("wrong-type-argument", vec![self.intern(predicate), value])
            }
            Fault::Text(name, text) => {
                let text =
                    self.allocate_object(Object::String(Box::new(data::LispString::new(&text))));
                (name, vec![text])
            }
            Fault::Internal(text) => {
                *error = Some(text);
                return None;
            }
        };
        *error = Some(name.into());
        let condition = self.intern(name);
        let data = self.list_value(&values);
        *signal = Some((condition, data));
        None
    }
    pub(super) fn regexp_primitive_result(
        &mut self,
        p: Primitive,
        start: usize,
        n: usize,
    ) -> Result<Value> {
        let (mut error, mut signal) = (None, None);
        self.regexp_call(p, start, n, &mut error, &mut signal)
            .ok_or_else(|| error.unwrap_or_else(|| "regexp error".into()))
    }
}

/// What the matcher's quit probe reads while a search runs on this thread
/// (`Vm::arm_regexp_quit`): one cell, set and cleared once a search.
#[derive(Clone, Copy)]
struct Armed {
    /// The quit signal of the VM whose search runs, while a C-g may stop
    /// its matcher; null otherwise.
    quit: *const crate::QuitSignal,
    /// The user signals `debug-on-event` named when that search began
    /// (`Vm::debug_event_mask`): no Lisp runs inside a match to change it.
    debug_events: u8,
    /// For the search's extent, what an inspection reads: the matcher
    /// touches neither, and the search runs no Lisp.
    frames: Option<(*const crate::backtrace::Backtrace, *const Vec<crate::threaded::Frame>, *const Vec<String>)>,
    /// Whether this thread's matcher polls `regexp_quit_probe`: installed
    /// at the thread's first armed search, and left.
    probing: bool,
}
impl Armed {
    /// No search armed.
    const fn idle(probing: bool) -> Self {
        Self { quit: std::ptr::null(), debug_events: 0, frames: None, probing }
    }
}
thread_local! {
    static ARMED: std::cell::Cell<Armed> = const { std::cell::Cell::new(Armed::idle(false)) };
}

/// The matcher's quit probe (`romacs_regex::host`): a C-g the host
/// counted for the searching VM, or a debug event.
fn regexp_quit_probe() -> bool {
    let armed = ARMED.with(std::cell::Cell::get);
    if !armed.quit.is_null() { crate::gap_probe::safepoint(None); }
    // An inspection leaves the match alone: only a real quit stops it. Each
    // check runs only where the search armed it, as GNU's maybe_quit tests
    // one flag: a backtracking match polls at every failure.
    if let Some((backtrace, frames, symbols)) = armed.frames && crate::host::inspect_pending() {
        let generation = crate::host::inspect_generation();
        // SAFETY: set for the extent of one search by the VM that owns them
        // (`ArmedQuit`); nothing changes them while it matches.
        let json = unsafe { crate::inspect::snapshot_names(&*backtrace, &*frames, &*symbols, "regexp") };
        crate::host::inspect_publish(generation, json);
    }
    // SAFETY: set only for the extent of one search by the VM that owns the
    // signal (`ArmedQuit`), which outlives the search.
    (!armed.quit.is_null() && unsafe { (*armed.quit).due() })
        || (armed.debug_events != 0 && crate::host::user_signal_waiting(armed.debug_events))
}

/// A search's armed quit probe, disarmed when dropped.
pub(crate) struct ArmedQuit(bool);
impl Drop for ArmedQuit {
    fn drop(&mut self) {
        if self.0 {
            ARMED.with(|armed| armed.set(Armed::idle(true)));
        }
    }
}

impl Vm {
    /// Let the matcher poll the host's C-g, or a debug event, during one
    /// search, as GNU's polls `maybe_quit` at its backtrack sites: only where
    /// the quit would be acted on, so an aborted search always ends in
    /// `quit`. A C-g only while `inhibit-quit` is nil; a debug event
    /// whatever it is, since `handle_user_signal` clears it.
    fn arm_regexp_quit(&self) -> ArmedQuit {
        let reached = self.native_quit_reached();
        let inhibit = self.var(self.known_captured(crate::Known::InhibitQuit));
        let presses = reached && std::sync::Arc::strong_count(&self.mutator.quit) > 1 && (inhibit == Value::NIL || inhibit == Value::UNBOUND);
        let debug_events = if reached { self.debug_event_mask() } else { 0 };
        let inspected = self.mutator.process_signals && crate::host::inspect_enabled();
        if !(presses || debug_events != 0 || inspected) {
            return ArmedQuit(false);
        }
        let armed = Armed {
            quit: if presses { std::sync::Arc::as_ptr(&self.mutator.quit) } else { std::ptr::null() },
            debug_events,
            frames: inspected.then_some((&raw const self.mutator.backtrace, &raw const self.mutator_rest.frames, &raw const self.symbol_names)),
            probing: true,
        };
        if !ARMED.with(|cell| cell.replace(armed)).probing {
            let _ = regex::host::set_quit_probe(Some(regexp_quit_probe));
        }
        ArmedQuit(true)
    }
    /// After an ARMED search: the host's C-g or a debug event, if the
    /// matcher may have stopped for it, as `quit`.
    fn regexp_quit(&mut self, armed: ArmedQuit) -> std::result::Result<(), Fault> {
        let polled = armed.0;
        drop(armed);
        if !polled || !(self.mutator.quit.due() || crate::host::user_signal_waiting(self.debug_event_mask())) {
            return Ok(());
        }
        match self.maybe_quit() {
            Some(crate::threaded::Escape::Signal(..)) => Err(Fault::Signal("quit", Vec::new())),
            // A C-g `inhibit-quit' holds, which the matcher did not stop
            // for; the next safepoint has it.
            _ => Ok(()),
        }
    }
}
