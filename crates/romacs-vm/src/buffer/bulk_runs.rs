#![forbid(unsafe_code)]
//! Silent bulk multi-property run splicer, batched monotonic byte/char mapper,
//! and zero-copy streaming text-chunk visitor for native fontifiers.

use crate::{
    coordinates::ByteOffset,
    data::Object,
    known::Known,
    prim::Fault,
    properties::Key,
    store_val::{StoreVal, store_key},
    HashMap, Value, Vm,
};
#[cfg(any(test, feature = "test-hooks"))]
use crate::text::TextBody;
use romacs_store::{
    props::{Prop, key_bit, keys_mask},
    runs::Masked,
    PropSet, ReadCursor, Runs, Slice, Text as StoreText, Typed,
};
use std::ops::Range;

/// Bounded output-run / step stride between `Runs::join` flushes and `native_poll`.
const POLL_RUNS: usize = 4096;

/// Upper bound on per-call `PropSet` memo caches so unique values never bloat memory.
const CACHE_CAP: usize = 4096;

/// Flat, zero-per-run-allocation batch of disjoint, ascending byte-range
/// property runs to apply over a buffer region.
#[derive(Clone, Debug, Default)]
pub(crate) struct PropRunBatch {
    /// `(start_byte, end_byte, prop_start_idx, prop_end_idx)` into `props`.
    spans: Vec<(usize, usize, usize, usize)>,
    /// Flat `(Key, Value)` pairs referenced by `spans` (`Value::NIL` removes `Key`).
    props: Vec<(Key, Value)>,
}

impl PropRunBatch {
    #[cfg(any(test, feature = "test-hooks"))]
    #[must_use]
    pub(crate) fn new() -> Self { Self::default() }

    #[must_use]
    pub(crate) fn with_capacity(spans: usize, props: usize) -> Self {
        Self { spans: Vec::with_capacity(spans), props: Vec::with_capacity(props) }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn clear(&mut self) {
        self.spans.clear();
        self.props.clear();
    }

    #[cfg(any(test, feature = "test-hooks"))]
    #[must_use]
    pub(crate) fn len(&self) -> usize { self.spans.len() }

    #[must_use]
    pub(crate) fn is_empty(&self) -> bool { self.spans.is_empty() }

    /// Append a single-property run on `range` (ignored when `range` is empty).
    pub(crate) fn push_single(&mut self, range: Range<usize>, key: Key, value: Value) {
        if range.start >= range.end { return; }
        let start = self.props.len();
        self.props.push((key, value));
        self.spans.push((range.start, range.end, start, start + 1));
    }

    /// Append a multi-property run on `range` (ignored when `range` is empty).
    pub(crate) fn push_run(&mut self, range: Range<usize>, pairs: &[(Key, Value)]) {
        if range.start >= range.end { return; }
        let start = self.props.len();
        self.props.extend_from_slice(pairs);
        self.spans.push((range.start, range.end, start, self.props.len()));
    }

    /// Append a multi-property run from any iterator without intermediate allocation.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn push_run_iter(&mut self, range: Range<usize>, pairs: impl IntoIterator<Item = (Key, Value)>) {
        if range.start >= range.end { return; }
        let start = self.props.len();
        self.props.extend(pairs);
        self.spans.push((range.start, range.end, start, self.props.len()));
    }
}

/// Chunked `Runs` builder coalescing adjacent `same_order` sets inline,
/// flushing every `POLL_RUNS` entries via `Runs::join`, and polling for quit.
struct RunAccumulator {
    acc: Runs<PropSet<StoreVal>>,
    chunk: Vec<(usize, PropSet<StoreVal>)>,
}

impl RunAccumulator {
    fn new() -> Self {
        Self { acc: Runs::default(), chunk: Vec::with_capacity(POLL_RUNS) }
    }

    fn push(&mut self, vm: &mut Vm, len: usize, set: PropSet<StoreVal>) -> Result<(), Fault> {
        if len == 0 { return Ok(()); }
        if let Some((last_len, last_set)) = self.chunk.last_mut() && last_set.same_order(&set) {
            *last_len += len;
            return Ok(());
        }
        self.chunk.push((len, set));
        if self.chunk.len() >= POLL_RUNS {
            self.flush();
            vm.native_poll()?;
        }
        Ok(())
    }

    fn flush(&mut self) {
        if self.chunk.is_empty() { return; }
        let built = Runs::from_coalesced(self.chunk.drain(..));
        if self.acc.is_empty() { self.acc = built; } else { self.acc.join(built); }
    }

    fn finish(mut self) -> Runs<PropSet<StoreVal>> {
        self.flush();
        self.acc
    }
}

/// Bounded per-build caches sharing `PropSet` `Arc`s across repeated spans,
/// deduplicating both by `Arc` address and by surviving property content.
struct BuildCaches {
    cleared: HashMap<usize, PropSet<StoreVal>>,
    canonical: HashMap<u64, Vec<PropSet<StoreVal>>>,
    canonical_len: usize,
    single: HashMap<(usize, romacs_store::Key, u64), PropSet<StoreVal>>,
    uninterned: bool,
}

fn surviving_hash(props: &[Prop<StoreVal>], clear_sk: &[romacs_store::Key]) -> (usize, u64) {
    let (mut count, mut h) = (0usize, 0x9E37_79B9_7F4A_7C15u64);
    for p in props {
        if clear_sk.contains(&p.key) { continue; }
        count += 1;
        let v = match &p.value {
            StoreVal::Nil => 0u64,
            StoreVal::Int(n) => (1u64 << 62) ^ n.cast_unsigned(),
            StoreVal::Handle(handle) => (2u64 << 62) ^ u64::from(handle.slot()),
            StoreVal::KeyList(_) => 3u64 << 62,
        };
        h = h.rotate_left(13) ^ u64::from(p.key.0).wrapping_mul(0x517C_C1B7_2722_0A95) ^ v;
    }
    (count, h)
}

fn matches_surviving(cand: &PropSet<StoreVal>, existing: &[Prop<StoreVal>], clear_sk: &[romacs_store::Key]) -> bool {
    let mut it = existing.iter().filter(|p| !clear_sk.contains(&p.key));
    for q in cand.props() {
        let Some(p) = it.next() else { return false; };
        if p.key != q.key || p.value != q.value || p.typed != q.typed { return false; }
    }
    it.next().is_none()
}

impl BuildCaches {
    fn new() -> Self {
        Self { cleared: HashMap::default(), canonical: HashMap::default(), canonical_len: 0, single: HashMap::default(), uninterned: false }
    }

    /// Clear `clear_sk` from `existing` and apply `active` pairs, deduplicating
    /// surviving `PropSet`s by content even when input `Arc` pointers are distinct.
    fn transform_set(
        &mut self,
        vm: &mut Vm,
        existing: &PropSet<StoreVal>,
        clear_sk: &[romacs_store::Key],
        clear_mask: u64,
        active: Option<&[(Key, Value)]>,
    ) -> PropSet<StoreVal> {
        let needs_clear = clear_mask != 0 && (existing.mask() & clear_mask) != 0;
        if !needs_clear && active.is_none() {
            return existing.clone();
        }
        let eff_clear = if needs_clear { clear_sk } else { &[] };
        let (base, pinned) = self.cleared_set(existing, eff_clear);
        match active {
            Some(pairs) => self.apply_pairs(vm, &base, pinned, pairs),
            None => base,
        }
    }

    fn cleared_set(&mut self, existing: &PropSet<StoreVal>, clear_sk: &[romacs_store::Key]) -> (PropSet<StoreVal>, bool) {
        let Some(ptr) = existing.arc_ptr() else { return (PropSet::default(), true); };
        if let Some(cached) = self.cleared.get(&ptr) {
            return (cached.clone(), true);
        }
        let (kept, hash) = surviving_hash(existing.props(), clear_sk);
        if kept == 0 {
            let empty = PropSet::default();
            if self.cleared.len() < CACHE_CAP { self.cleared.insert(ptr, empty.clone()); }
            return (empty, true);
        }
        if let Some(bucket) = self.canonical.get(&hash)
            && let Some(hit) = bucket.iter().find(|c| matches_surviving(c, existing.props(), clear_sk))
        {
            if self.cleared.len() < CACHE_CAP { self.cleared.insert(ptr, hit.clone()); }
            return (hit.clone(), true);
        }
        let cleared = if clear_sk.is_empty() { existing.clone() } else { existing.without(clear_sk) };
        let pinned = self.canonical_len < CACHE_CAP;
        if pinned {
            self.canonical.entry(hash).or_default().push(cleared.clone());
            self.canonical_len += 1;
        }
        if self.cleared.len() < CACHE_CAP { self.cleared.insert(ptr, cleared.clone()); }
        (cleared, pinned)
    }

    fn apply_pairs(&mut self, vm: &mut Vm, base: &PropSet<StoreVal>, base_pinned: bool, pairs: &[(Key, Value)]) -> PropSet<StoreVal> {
        let Some((&(k0, v0), rest)) = pairs.split_first() else { return base.clone(); };
        let (mut cur, mut pinned) = self.apply_single(vm, base, base_pinned, k0, v0);
        for &(key, val) in rest {
            (cur, pinned) = self.apply_single(vm, &cur, pinned, key, val);
        }
        cur
    }

    fn apply_single(&mut self, vm: &mut Vm, base: &PropSet<StoreVal>, base_pinned: bool, key: Key, val: Value) -> (PropSet<StoreVal>, bool) {
        let sk = store_key(key);
        if val == Value::NIL {
            if (base.mask() & key_bit(sk)) == 0 { return (base.clone(), base_pinned); }
            if base_pinned {
                let ck = (base.arc_ptr().unwrap_or(0), sk, Value::NIL.0);
                if let Some(cached) = self.single.get(&ck) { return (cached.clone(), true); }
                let next = base.without(&[sk]);
                let pinned = next.is_empty() || self.single.len() < CACHE_CAP;
                if self.single.len() < CACHE_CAP { self.single.insert(ck, next.clone()); }
                return (next, pinned);
            }
            let next = base.without(&[sk]);
            let empty = next.is_empty();
            return (next, empty);
        }
        if vm.is_uninterned_key(key) { self.uninterned = true; }
        if base_pinned {
            let ck = (base.arc_ptr().unwrap_or(0), sk, val.0);
            if let Some(cached) = self.single.get(&ck) { return (cached.clone(), true); }
            let sv = vm.intern_store_val(val);
            let next = base.put(sk, &sv, &Typed::None);
            let pinned = self.single.len() < CACHE_CAP;
            if pinned { self.single.insert(ck, next.clone()); }
            return (next, pinned);
        }
        let sv = vm.intern_store_val(val);
        (base.put(sk, &sv, &Typed::None), false)
    }
}

struct BuiltRuns {
    runs: Runs<PropSet<StoreVal>>,
    changed: bool,
    uninterned: bool,
}

fn active_span(runs: &PropRunBatch, span_idx: usize, pos: usize, limit: usize) -> (usize, Option<&[(Key, Value)]>) {
    match runs.spans.get(span_idx) {
        Some(&(s_start, s_end, p_start, p_end)) if s_start <= pos => (s_end.min(limit), Some(&runs.props[p_start..p_end])),
        Some(&(s_start, _, _, _)) => (s_start.min(limit), None),
        None => (limit, None),
    }
}

impl Vm {
    /// Silently clear `clear_keys` and apply `runs` over `region` of multibyte
    /// `buffer` in a single `O(E + R + log N)` linear merge and one store splice.
    ///
    /// Requires `inhibit-modification-hooks` non-nil and undo off (as bound by
    /// `with-silent-modifications`). Polls for quit mid-build so a `C-g` leaves
    /// the buffer completely untouched. Returns `Ok(true)` iff any property changed.
    pub(crate) fn write_silent_prop_runs(
        &mut self,
        buffer: Value,
        region: Range<usize>,
        clear_keys: &[Key],
        runs: &PropRunBatch,
    ) -> Result<bool, Fault> {
        let index = self.verify_silent_bulk_target(buffer, region.clone())?;
        if region.is_empty() { return Ok(false); }
        let clear_sk: Vec<romacs_store::Key> = clear_keys.iter().copied().map(store_key).collect();
        let clear_mask = keys_mask(&clear_sk);
        let (text, existing_runs, props_empty) = {
            let Some(Object::Buffer(b)) = self.objects.get(index) else { return Err(Fault::Wrong("bufferp", buffer)); };
            let empty = b.store().props_is_empty();
            let existing = if empty { Runs::default() } else { b.store().props().clone() };
            (b.store_text().clone(), existing, empty)
        };
        if (clear_mask == 0 && runs.is_empty())
            || (!props_empty && runs.is_empty() && (existing_runs.summary_mask() & clear_mask) == 0)
        {
            return Ok(false);
        }
        let built = self.inside_quit_scope(|vm| {
            vm.validate_bulk_spans(&text, &region, runs)?;
            if props_empty {
                vm.build_bulk_runs_empty(&region, runs)
            } else {
                vm.build_bulk_runs_merged(&existing_runs, &region, &clear_sk, clear_mask, runs)
            }
        })?;
        // Drop the cloned root before splicing so uniquely-owned treap nodes mutate in place.
        drop(existing_runs);
        if !built.changed { return Ok(false); }
        if let Object::Buffer(b) = self.objects.entry_mut(index) {
            b.prop_splice(region, built.runs, built.uninterned);
        }
        self.buffer_state_mut(buffer).map_err(Fault::Error)?.record_change(false);
        self.display_state.version += 1;
        Ok(true)
    }

    fn verify_silent_bulk_target(&mut self, buffer: Value, region: Range<usize>) -> Result<usize, Fault> {
        let index = buffer.object_index().map_err(|_| Fault::Wrong("bufferp", buffer))?;
        let (acc, len, boundary_ok) = match self.objects.get(index) {
            Some(Object::Buffer(b)) if b.state.live => (
                b.accessible(),
                b.len_bytes(),
                region.start <= region.end
                    && region.end <= b.len_bytes()
                    && b.store_text().is_boundary(region.start)
                    && b.store_text().is_boundary(region.end),
            ),
            Some(Object::Buffer(_)) => return Err(Fault::Error("Selecting deleted buffer".into())),
            Some(Object::ByteBuffer(_)) => return Err(Fault::Error("write_silent_prop_runs requires a multibyte buffer".into())),
            _ => return Err(Fault::Wrong("bufferp", buffer)),
        };
        let inhibit_hooks = self.known_slot(Known::InhibitModificationHooks);
        if self.change_value(inhibit_hooks)? == Value::NIL || self.keeps_undo(buffer)? {
            return Err(Fault::Error("write_silent_prop_runs requires `with-silent-modifications'".into()));
        }
        self.claim_write(index, "text")?;
        if !boundary_ok || region.start < acc.start.0 || region.end > acc.end.0 || region.end > len {
            return Err(Fault::Error("write_silent_prop_runs: region outside accessible range or off character boundary".into()));
        }
        if !region.is_empty() {
            let inhibit_ro_slot = self.known_slot(Known::InhibitReadOnly);
            let inhibit_ro = self.change_value(inhibit_ro_slot)?;
            if inhibit_ro == Value::NIL || self.cons_pair(inhibit_ro).is_ok() {
                let prev = self.buffer_cell();
                self.set_buffer_cell(buffer);
                let res = self.check_text_property_edit(buffer, ByteOffset(region.start)..ByteOffset(region.end));
                self.set_buffer_cell(prev);
                res?;
            }
        }
        Ok(index)
    }

    fn validate_bulk_spans(&mut self, text: &StoreText, region: &Range<usize>, runs: &PropRunBatch) -> Result<(), Fault> {
        let ascii = text.is_ascii();
        let mut cursor = ReadCursor::default();
        let mut prev_end = region.start;
        for (idx, &(start, end, p_start, p_end)) in runs.spans.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_RUNS) { self.native_poll()?; }
            if start < prev_end || start >= end || end > region.end || p_start > p_end || p_end > runs.props.len() {
                return Err(Fault::Error("write_silent_prop_runs: spans must be ascending, disjoint, and within region".into()));
            }
            if !ascii && (!cursor.is_boundary(text, start) || !cursor.is_boundary(text, end)) {
                return Err(Fault::Error("write_silent_prop_runs: span endpoint is not on a character boundary".into()));
            }
            prev_end = end;
        }
        Ok(())
    }

    /// Direct `O(R)` fast path when the buffer holds zero prior properties.
    fn build_bulk_runs_empty(&mut self, region: &Range<usize>, runs: &PropRunBatch) -> Result<BuiltRuns, Fault> {
        let empty = PropSet::default();
        let (mut acc, mut caches) = (RunAccumulator::new(), BuildCaches::new());
        let (mut pos, mut changed) = (region.start, false);
        for (idx, &(start, end, p_start, p_end)) in runs.spans.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_RUNS) { self.native_poll()?; }
            if start > pos { acc.push(self, start - pos, PropSet::default())?; }
            let set = caches.apply_pairs(self, &empty, true, &runs.props[p_start..p_end]);
            changed |= !set.is_empty();
            acc.push(self, end - start, set)?;
            pos = end;
        }
        if pos < region.end { acc.push(self, region.end - pos, PropSet::default())?; }
        Ok(BuiltRuns { runs: acc.finish(), changed, uninterned: caches.uninterned })
    }

    /// Linear `O(E + R)` two-pointer merge of existing runs and incoming `PropRunBatch`.
    fn build_bulk_runs_merged(
        &mut self,
        existing: &Runs<PropSet<StoreVal>>,
        region: &Range<usize>,
        clear_sk: &[romacs_store::Key],
        clear_mask: u64,
        runs: &PropRunBatch,
    ) -> Result<BuiltRuns, Fault> {
        let empty = PropSet::default();
        let mut ex_iter = existing.iter(region.clone());
        let mut cur_ex = ex_iter.next();
        let (mut span_idx, mut pos, mut steps, mut changed) = (0usize, region.start, 0usize, false);
        let (mut acc, mut caches) = (RunAccumulator::new(), BuildCaches::new());
        while pos < region.end {
            if steps >= POLL_RUNS {
                steps = 0;
                self.native_poll()?;
            }
            while cur_ex.as_ref().is_some_and(|(r, _)| r.end <= pos) { cur_ex = ex_iter.next(); }
            while runs.spans.get(span_idx).is_some_and(|s| s.1 <= pos) { span_idx += 1; }
            let (ex_end, ex_set) = match &cur_ex {
                Some((r, set)) if r.start <= pos => (r.end.min(region.end), *set),
                Some((r, _)) => (r.start.min(region.end), &empty),
                None => (region.end, &empty),
            };
            let (sp_end, active) = active_span(runs, span_idx, pos, region.end);
            let next = ex_end.min(sp_end);
            let new_set = caches.transform_set(self, ex_set, clear_sk, clear_mask, active);
            changed |= !new_set.same_order(ex_set);
            acc.push(self, next - pos, new_set)?;
            pos = next;
            steps += 1;
        }
        Ok(BuiltRuns { runs: acc.finish(), changed, uninterned: caches.uninterned })
    }
}

/// Batched monotonic byte <-> 1-based char position mapper over `romacs_store::Text`.
///
/// Whole-text ASCII (or unibyte) and individual ASCII chunks resolve in O(1)
/// with a single integer addition; multibyte chunks step via one persistent
/// `ReadCursor` without re-descending the rope B-tree on every boundary.
pub(crate) struct ByteCharMapper<'a> {
    text: &'a StoreText,
    cursor: ReadCursor,
    chunk_cursor: romacs_store::text::Cursor<'a>,
    len_bytes: usize,
    len_chars: usize,
    one_byte_chars: bool,
    chunk_byte_start: usize,
    chunk_byte_end: usize,
    chunk_char_start: usize,
    chunk_char_end: usize,
    chunk_is_ascii: bool,
}

impl<'a> ByteCharMapper<'a> {
    #[must_use]
    pub(crate) fn new(text: &'a StoreText) -> Self {
        let (len_bytes, len_chars) = (text.len_bytes(), text.len_chars());
        Self {
            text, cursor: ReadCursor::default(), chunk_cursor: text.cursor(),
            len_bytes, len_chars, one_byte_chars: len_bytes == len_chars,
            chunk_byte_start: 0, chunk_byte_end: 0, chunk_char_start: 0, chunk_char_end: 0, chunk_is_ascii: false,
        }
    }

    /// 0-based character offset holding `byte` (clamped at `len_chars`).
    #[inline]
    pub(crate) fn char_offset_of_byte(&mut self, byte: usize) -> usize {
        if byte == 0 { return 0; }
        if byte >= self.len_bytes { return self.len_chars; }
        if self.one_byte_chars { return byte; }
        if self.chunk_is_ascii && byte >= self.chunk_byte_start && byte <= self.chunk_byte_end {
            return self.chunk_char_start + (byte - self.chunk_byte_start);
        }
        self.char_offset_of_byte_slow(byte)
    }

    /// 1-based Emacs Lisp buffer character position holding `byte`.
    #[inline]
    pub(crate) fn char_of_byte(&mut self, byte: usize) -> i64 {
        i64::try_from(self.char_offset_of_byte(byte)).map_or(i64::MAX, |n| n.saturating_add(1))
    }

    /// 0-based byte offset where 0-based character `char_offset` starts.
    #[inline]
    pub(crate) fn byte_of_char_offset(&mut self, char_offset: usize) -> usize {
        if char_offset == 0 { return 0; }
        if char_offset >= self.len_chars { return self.len_bytes; }
        if self.one_byte_chars { return char_offset; }
        if self.chunk_is_ascii && char_offset >= self.chunk_char_start && char_offset <= self.chunk_char_end {
            return self.chunk_byte_start + (char_offset - self.chunk_char_start);
        }
        self.byte_of_char_offset_slow(char_offset)
    }

    /// 0-based byte offset for 1-based Emacs Lisp character position `char_pos`.
    #[inline]
    pub(crate) fn byte_of_char(&mut self, char_pos: i64) -> usize {
        if char_pos <= 1 { return 0; }
        self.byte_of_char_offset(usize::try_from(char_pos - 1).unwrap_or(self.len_chars))
    }

    #[cold]
    fn char_offset_of_byte_slow(&mut self, byte: usize) -> usize {
        if byte < self.chunk_byte_start || byte >= self.chunk_byte_end {
            self.cache_chunk_at(byte);
            if self.chunk_is_ascii { return self.chunk_char_start + (byte - self.chunk_byte_start); }
        }
        self.cursor.char_of_byte(self.text, byte).unwrap_or_else(|| self.text.char_of_byte(byte))
    }

    #[cold]
    fn byte_of_char_offset_slow(&mut self, char_offset: usize) -> usize {
        let byte = self.cursor.byte_of_char(self.text, char_offset);
        if byte < self.chunk_byte_start || byte >= self.chunk_byte_end { self.cache_chunk_at(byte); }
        byte
    }

    fn cache_chunk_at(&mut self, byte: usize) {
        if let Some((Slice::Utf8(s), start)) = self.chunk_cursor.slice_at(byte) {
            let end = start + s.len();
            let (char_start, char_end) = (self.text.char_of_byte(start), self.text.char_of_byte(end));
            (self.chunk_byte_start, self.chunk_byte_end) = (start, end);
            (self.chunk_char_start, self.chunk_char_end) = (char_start, char_end);
            self.chunk_is_ascii = (end - start) == (char_end - char_start);
        } else {
            (self.chunk_byte_start, self.chunk_byte_end, self.chunk_char_start, self.chunk_char_end) = (0, 0, 0, 0);
            self.chunk_is_ascii = false;
        }
    }
}

/// Control flow returned by streaming chunk visitors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChunkControl { Continue, Stop }

/// Failure modes for [`for_each_text_chunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChunkVisitError { Range, Quit }

/// Stream GNU-internal `&[u8]` slices of `text` over character-boundary `range`
/// with zero whole-buffer allocation, passing `(chunk_byte_start, bytes)` to
/// `visit`. Handles `Slice::Utf8`, `Slice::Verbatim`, and both unibyte and
/// multibyte `Slice::Raw`. Returns `Ok(true)` if the entire range was visited,
/// or `Ok(false)` if `visit` returned [`ChunkControl::Stop`].
pub(crate) fn for_each_text_chunk(
    text: &StoreText, range: Range<usize>, stop: Option<&crate::quit::NativeStop>,
    mut visit: impl FnMut(usize, &[u8]) -> ChunkControl,
) -> Result<bool, ChunkVisitError> {
    let chunks = text.chunks(range).map_err(|_| ChunkVisitError::Range)?;
    let (multibyte, mut scratch) = (text.is_multibyte(), Vec::new());
    for (slice, at) in chunks {
        if stop.is_some_and(crate::quit::NativeStop::due) { return Err(ChunkVisitError::Quit); }
        if visit_store_slice(slice, at, multibyte, &mut scratch, &mut visit) == ChunkControl::Stop { return Ok(false); }
    }
    Ok(true)
}

fn visit_store_slice(
    slice: Slice<'_>, at: usize, multibyte: bool, scratch: &mut Vec<u8>,
    visit: &mut impl FnMut(usize, &[u8]) -> ChunkControl,
) -> ChunkControl {
    match slice {
        Slice::Utf8(s) => visit(at, s.as_bytes()),
        Slice::Verbatim(b) => visit(at, b),
        Slice::Raw(b) if !multibyte => visit(at, b),
        Slice::Raw(b) => visit_expanded_raw(b, at, scratch, visit),
    }
}

fn visit_expanded_raw(raw: &[u8], mut pos: usize, scratch: &mut Vec<u8>, visit: &mut impl FnMut(usize, &[u8]) -> ChunkControl) -> ChunkControl {
    const EXPAND_CAP: usize = 4096;
    if scratch.capacity() < EXPAND_CAP { scratch.reserve(EXPAND_CAP - scratch.len()); }
    scratch.clear();
    for &byte in raw {
        let need = if byte < 0x80 { 1 } else { 2 };
        if scratch.len() + need > EXPAND_CAP {
            if visit(pos, scratch) == ChunkControl::Stop { return ChunkControl::Stop; }
            pos += scratch.len();
            scratch.clear();
        }
        if byte < 0x80 { scratch.push(byte); } else {
            scratch.push(0xC0 | ((byte >> 6) & 1));
            scratch.push(0x80 | (byte & 0x3F));
        }
    }
    if scratch.is_empty() { ChunkControl::Continue } else { visit(pos, scratch) }
}

#[cfg(any(test, feature = "test-hooks"))]
impl TextBody {
    /// Zero-copy streaming visit over GNU-internal byte chunks of `range`.
    pub(crate) fn for_each_chunk(
        &self, range: Range<usize>, stop: Option<&crate::quit::NativeStop>, visit: impl FnMut(usize, &[u8]) -> ChunkControl,
    ) -> Result<bool, ChunkVisitError> {
        for_each_text_chunk(self.store_text(), range, stop, visit)
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl Vm {
    /// Zero-copy streaming visit over GNU-internal byte chunks of `buffer` in
    /// `range`, polling `native_poll` between chunks.
    pub(crate) fn for_each_buffer_chunk(
        &mut self, buffer: Value, range: Range<usize>, mut visit: impl FnMut(usize, &[u8]) -> ChunkControl,
    ) -> Result<bool, Fault> {
        let text = match self.object_if(buffer) {
            Some(Object::Buffer(b)) if b.state.live => b.store_text().clone(),
            Some(Object::ByteBuffer(b)) if b.state.live => b.store().text().clone(),
            Some(Object::Buffer(_) | Object::ByteBuffer(_)) => return Err(Fault::Error("Selecting deleted buffer".into())),
            _ => return Err(Fault::Wrong("bufferp", buffer)),
        };
        self.inside_quit_scope(|vm| {
            let chunks = text.chunks(range).map_err(|_| Fault::Error("for_each_buffer_chunk: invalid range".into()))?;
            let (multibyte, mut scratch) = (text.is_multibyte(), Vec::new());
            for (slice, at) in chunks {
                vm.native_poll()?;
                if visit_store_slice(slice, at, multibyte, &mut scratch, &mut visit) == ChunkControl::Stop { return Ok(false); }
            }
            Ok(true)
        })
    }
}

#[cfg(feature = "test-hooks")]
impl Vm {
    fn resolve_test_buffer(&self, buffer_name: Option<&str>) -> crate::Result<Value> {
        match buffer_name {
            Some(name) => self.named_buffer(name).ok_or_else(|| format!("no buffer named {name}")),
            None => Ok(self.buffer_cell()),
        }
    }

    fn resolve_test_val(&mut self, spec: &str) -> crate::Result<Value> {
        if spec == "nil" { return Ok(Value::NIL); }
        if spec == "t" { return Ok(Value::TRUE); }
        if let Some(num) = spec.strip_prefix('#') {
            return Value::integer(num.parse::<i64>().map_err(|_| format!("invalid test int {spec}"))?);
        }
        if let Some(var) = spec.strip_prefix('@') {
            let slot = self.slot(var);
            let val = self.variable_value(slot)?;
            return Ok(if val == Value::UNBOUND { Value::NIL } else { val });
        }
        Ok(self.intern(spec))
    }

    fn resolve_test_key(&mut self, spec: &str) -> crate::Result<Key> {
        let sym = self.resolve_test_val(spec)?;
        Key::of(sym).ok_or_else(|| format!("not a symbol key: {spec}"))
    }

    fn map_test_fault(&mut self, fault: Fault) -> String {
        let quit = self.intern("quit");
        if matches!(fault, Fault::Signal(sym, _) if sym == quit) {
            self.mutator.quit_unwinding = false;
            return "quit".into();
        }
        if let Fault::Error(msg) = fault { return msg; }
        let (cond, _) = self.fault(fault);
        self.display(cond).unwrap_or_else(|_| "fault".into())
    }

    /// Test hook: build a `PropRunBatch` outside timing and run
    /// [`Vm::write_silent_prop_runs`], returning `(changed, elapsed)`.
    ///
    /// # Errors
    /// Returns `"quit"` on `C-g` or the formatted fault message on invalid input.
    #[expect(clippy::too_many_arguments, reason = "Flat table-indexed test hook avoids per-run allocations")]
    pub fn test_bulk_write_props(
        &mut self,
        buffer_name: Option<&str>,
        region: Range<usize>,
        clear_keys: &[&str],
        key_table: &[&str],
        val_table: &[&str],
        spans: &[(usize, usize, usize, usize)],
        prop_pairs: &[(u16, u16)],
    ) -> crate::Result<(bool, std::time::Duration)> {
        let buffer = self.resolve_test_buffer(buffer_name)?;
        let clear: Vec<Key> = clear_keys.iter().map(|s| self.resolve_test_key(s)).collect::<crate::Result<_>>()?;
        let keys: Vec<Key> = key_table.iter().map(|s| self.resolve_test_key(s)).collect::<crate::Result<_>>()?;
        let vals: Vec<Value> = val_table.iter().map(|s| self.resolve_test_val(s)).collect::<crate::Result<_>>()?;
        let mut batch = if spans.is_empty() { PropRunBatch::new() } else { PropRunBatch::with_capacity(spans.len(), prop_pairs.len()) };
        for &(start, end, p_start, p_end) in spans {
            let slice = &prop_pairs[p_start..p_end];
            if let &[(ki, vi)] = slice {
                batch.push_single(start..end, keys[usize::from(ki)], vals[usize::from(vi)]);
            } else {
                batch.push_run_iter(start..end, slice.iter().map(|&(ki, vi)| (keys[usize::from(ki)], vals[usize::from(vi)])));
            }
        }
        let t0 = std::time::Instant::now();
        let changed = self.write_silent_prop_runs(buffer, region, &clear, &batch).map_err(|f| self.map_test_fault(f))?;
        let elapsed = t0.elapsed();
        let _ = batch.len();
        batch.clear();
        Ok((changed, elapsed))
    }

    /// Test hook: pass unvalidated raw spans to [`Vm::write_silent_prop_runs`].
    ///
    /// # Errors
    /// Returns the formatted fault message when validation rejects the batch.
    pub fn test_bulk_write_raw_spans(
        &mut self, buffer_name: Option<&str>, region: Range<usize>, spans: &[(usize, usize)], key: &str, val: &str,
    ) -> crate::Result<bool> {
        let buffer = self.resolve_test_buffer(buffer_name)?;
        let (k, v) = (self.resolve_test_key(key)?, self.resolve_test_val(val)?);
        let mut batch = PropRunBatch::with_capacity(spans.len(), spans.len());
        for &(s, e) in spans {
            batch.push_run(s..e, &[(k, v)]);
            if s >= e {
                let p = batch.props.len();
                batch.props.push((k, v));
                batch.spans.push((s, e, p, p + 1));
            }
        }
        self.write_silent_prop_runs(buffer, region, &[], &batch).map_err(|f| self.map_test_fault(f))
    }

    /// Test hook: map `bytes` and `chars` with [`ByteCharMapper`], verifying exact
    /// parity against `romacs_store::Text`, and return `(mapped_chars, mapped_bytes)`.
    ///
    /// # Errors
    /// Fails if `buffer_name` is missing, not multibyte, or any mapped coordinate differs.
    pub fn test_byte_char_mapper(
        &self, buffer_name: Option<&str>, bytes: &[usize], chars: &[i64],
    ) -> crate::Result<(Vec<i64>, Vec<usize>)> {
        let buffer = self.resolve_test_buffer(buffer_name)?;
        let Some(Object::Buffer(b)) = self.object_if(buffer) else { return Err("multibyte buffer required".into()); };
        let text = b.store_text();
        let mut mapper = ByteCharMapper::new(text);
        let mc: Vec<i64> = bytes.iter().map(|&at| mapper.char_of_byte(at)).collect();
        let rc: Vec<i64> = bytes.iter().map(|&at| i64::try_from(text.char_of_byte(at)).map_or(i64::MAX, |n| n + 1)).collect();
        if mc != rc { return Err("char_of_byte parity mismatch".into()); }
        let mb: Vec<usize> = chars.iter().map(|&pos| mapper.byte_of_char(pos)).collect();
        let rb: Vec<usize> = chars.iter().map(|&pos| if pos <= 1 { 0 } else { text.byte_of_char(usize::try_from(pos - 1).unwrap_or(text.len_chars())) }).collect();
        if mb != rb { return Err("byte_of_char parity mismatch".into()); }
        Ok((mc, mb))
    }

    /// Test hook: stream GNU-internal bytes of `region` through chunk visitors.
    ///
    /// # Errors
    /// Returns `"quit"` on `C-g` or the formatted fault message.
    pub fn test_stream_buffer_chunks(
        &mut self, buffer_name: Option<&str>, region: Range<usize>, stop_after_bytes: Option<usize>,
    ) -> crate::Result<(Vec<u8>, usize, bool)> {
        let buffer = self.resolve_test_buffer(buffer_name)?;
        let (mut out, mut expected_at, mut chunks, mut offset_ok) = (Vec::new(), region.start, 0usize, true);
        let done = self
            .for_each_buffer_chunk(buffer, region.clone(), |at, bytes| {
                offset_ok &= at == expected_at;
                expected_at += bytes.len();
                chunks += 1;
                out.extend_from_slice(bytes);
                if stop_after_bytes.is_some_and(|lim| out.len() >= lim) { ChunkControl::Stop } else { ChunkControl::Continue }
            })
            .map_err(|f| self.map_test_fault(f))?;
        if !offset_ok { return Err("chunk byte offset discontinuity".into()); }
        if stop_after_bytes.is_none() && let Some(Object::Buffer(b)) = self.object_if(buffer) {
            let mut body_out = Vec::new();
            let ok = b.for_each_chunk(region, None, |_, bytes| { body_out.extend_from_slice(bytes); ChunkControl::Continue });
            if ok != Ok(true) || body_out != out { return Err("TextBody::for_each_chunk parity mismatch".into()); }
        }
        Ok((out, chunks, done))
    }

    /// Test hook: return `(len_bytes, len_chars, props_count, props_is_empty)`.
    ///
    /// # Errors
    /// Fails if `buffer_name` is missing or not a multibyte buffer.
    pub fn test_buffer_stats(&self, buffer_name: Option<&str>) -> crate::Result<(usize, usize, usize, bool)> {
        let buffer = self.resolve_test_buffer(buffer_name)?;
        let Some(Object::Buffer(b)) = self.object_if(buffer) else { return Err("multibyte buffer required".into()); };
        Ok((b.len_bytes(), b.len_chars(), b.store().props().count(), b.store().props_is_empty()))
    }
}
