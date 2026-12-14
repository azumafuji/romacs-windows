//! Batched planning and application for multibyte region casing.
//! Streams UTF-8 regions in one pass (handling both same-length overwrites and
//! length-changing expansions like `ß -> SS` / `İ -> i̇` / `ı -> I` / `ﬁ -> FI`)
//! with cached inline `[u8; 6]` outputs, bounded `MAX_LEN` + transient-peak
//! checks, fallible `try_reserve`, property-preserving single-splice application,
//! exact `buffer-chars-modified-tick` parity, and interruptible stepwise edits.
use super::{CASE_CHUNK, CaseMapping, CaseTable, Fault, Leaf, char_offsets, simple, special_inline};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::{Value, Vm, data};
use romacs_store::{AnchorId, Bias};

const STEPWISE_BATCH: usize = 256;
const SIGMA: u32 = 0x3a3;

#[derive(Clone, Copy)]
pub(super) struct SmallCaseOut {
    pub bytes: [u8; 6],
    pub byte_len: u8,
    pub char_len: u8,
}

impl SmallCaseOut {
    fn from_char(c: char) -> Self {
        let mut bytes = [0u8; 6];
        let n = u8::try_from(c.encode_utf8(&mut bytes).len()).unwrap_or(4);
        Self { bytes, byte_len: n, char_len: 1 }
    }
}

pub(super) enum StreamPlan {
    Fallback,
    NoChange,
    Ready(BulkPlan),
}

pub(super) struct DeferredUnstorable {
    byte_offset: usize,
    old_len: usize,
    rep_bytes: Vec<u8>,
}

pub(super) struct CaseEdit {
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_len: usize,
    orig_end_idx: usize,
    char_delta: isize,
    in_place: bool,
}

pub(super) struct PreparedBulk {
    new_pt: usize,
    remapped: Vec<(AnchorId, usize, Bias)>,
    spliced_props: Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>>,
}

pub(super) struct BulkPlan {
    start: i64,
    span_start: usize,
    span_end: usize,
    out_bytes: Vec<u8>,
    edits: Vec<CaseEdit>,
    all_in_place: bool,
    pub(super) has_change: bool,
    pub(super) first_char: i64,
    pub(super) last_char: i64,
    pub(super) added_chars: i64,
    modiff_delta: u64,
    deferred: Option<DeferredUnstorable>,
    prepared: Option<PreparedBulk>,
}

fn can_bulk(vm: &Vm, index: usize) -> bool {
    matches!(
        &vm.objects[index],
        data::Object::Buffer(b)
            if b.store().overlays().is_empty() && b.base == Value::NIL && b.indirect.is_empty()
    )
}

/// Exact store storability predicate matching `romacs-store/src/chunk.rs`:
/// accepts Unicode scalars, surrogates, 4-byte extended chars (`<= 0x1F_FFFF`),
/// and raw bytes (`0x3F_FF80..=0x3F_FFFF`); rejects 5-byte extended chars.
#[inline]
fn is_storable(c: u32) -> bool {
    c <= 0x001F_FFFF || (0x003F_FF80..=0x003F_FFFF).contains(&c)
}

#[inline]
fn encode_char(c: u32, out: &mut Vec<u8>) -> usize {
    if let Ok(b) = u8::try_from(c) && b < 0x80 {
        out.push(b);
        return 1;
    }
    let mut buf = [0; 5];
    let n = crate::lstring::char_string(c, &mut buf);
    out.extend_from_slice(&buf[..n]);
    n
}

#[inline]
fn char_byte_len(c: u32) -> usize {
    if c < 0x80 {
        return 1;
    }
    let mut buf = [0; 5];
    crate::lstring::char_string(c, &mut buf)
}

/// Check both the post-edit buffer length AND, for stepwise `rewrite_character`
/// (which inserts before deleting), the transient insertion peak `projected + rep_bytes`.
fn check_projected(
    projected: usize,
    old_bytes: usize,
    rep_bytes: usize,
    stepwise: bool,
    in_place: bool,
) -> std::result::Result<usize, Fault> {
    if stepwise && !in_place {
        let peak = projected
            .checked_add(rep_bytes)
            .ok_or_else(|| Fault::Error("buffer too large".into()))?;
        if peak > romacs_store::buffer::MAX_LEN {
            return Err(Fault::Error("buffer too large".into()));
        }
    }
    let next = projected
        .checked_sub(old_bytes)
        .and_then(|n| n.checked_add(rep_bytes))
        .ok_or_else(|| Fault::Error("buffer too large".into()))?;
    if next > romacs_store::buffer::MAX_LEN {
        return Err(Fault::Error("buffer too large".into()));
    }
    Ok(next)
}

#[expect(clippy::cast_possible_wrap, reason = "buffer byte spans fit in isize")]
fn edit_delta(e: &CaseEdit) -> isize {
    e.new_len as isize - (e.old_end - e.old_start) as isize
}

fn map_point_byte_polled(
    cx: &mut Leaf<'_>,
    orig_pt: usize,
    edits: &[CaseEdit],
) -> std::result::Result<usize, Fault> {
    let mut delta = 0isize;
    for (idx, e) in edits.iter().enumerate() {
        if idx > 0 && idx % PREP_POLL_ITEMS == 0 {
            cx.native_poll()?;
        }
        if e.in_place { continue; }
        if orig_pt <= e.old_start {
            return Ok(orig_pt.wrapping_add_signed(delta));
        }
        if orig_pt <= e.old_end {
            return Ok(e.old_start.wrapping_add_signed(delta) + e.new_len);
        }
        delta += edit_delta(e);
    }
    Ok(orig_pt.wrapping_add_signed(delta))
}

const PREP_POLL_ITEMS: usize = 4096;

fn remap_markers_polled(
    cx: &mut Leaf<'_>,
    saved: Vec<(AnchorId, usize, Bias)>,
    edits: &[CaseEdit],
) -> std::result::Result<Vec<(AnchorId, usize, Bias)>, Fault> {
    let mut out = Vec::new();
    out.try_reserve(saved.len())
        .map_err(|_| Fault::Error("Memory exhausted".into()))?;
    let (mut ei, mut delta, mut steps) = (0usize, 0isize, 0usize);
    for (id, orig, bias) in saved {
        steps += 1;
        if steps >= PREP_POLL_ITEMS {
            steps = 0;
            cx.native_poll()?;
        }
        while ei < edits.len() {
            let e = &edits[ei];
            if e.in_place {
                ei += 1;
            } else if e.old_end < orig {
                delta += edit_delta(e);
                ei += 1;
            } else {
                break;
            }
            steps += 1;
            if steps >= PREP_POLL_ITEMS {
                steps = 0;
                cx.native_poll()?;
            }
        }
        let new_pos = match edits.get(ei) {
            Some(e) if orig > e.old_start && orig < e.old_end => {
                e.old_start.wrapping_add_signed(delta)
            }
            Some(e) if orig == e.old_end => e.old_start.wrapping_add_signed(delta) + e.new_len,
            _ => orig.wrapping_add_signed(delta),
        };
        out.push((id, new_pos, bias));
    }
    Ok(out)
}

fn push_prop_run(
    runs: &mut Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
    len: usize,
    set: romacs_store::PropSet<crate::store_val::StoreVal>,
) -> std::result::Result<(), Fault> {
    if let Some(last) = runs.last_mut() && last.1 == set {
        last.0 += len;
        return Ok(());
    }
    runs.try_reserve(1)
        .map_err(|_| Fault::Error("Memory exhausted".into()))?;
    runs.push((len, set));
    Ok(())
}

fn build_spliced_props_polled(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &BulkPlan,
) -> std::result::Result<Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>>, Fault> {
    let empty = matches!(&cx.vm.objects[index], data::Object::Buffer(b) if b.store().props_is_empty());
    if empty {
        return Ok(None);
    }
    let mut runs = Vec::new();
    let mut cursor = plan.span_start;
    let mut steps = 0usize;
    for e in &plan.edits {
        steps += 1;
        if steps >= PREP_POLL_ITEMS {
            steps = 0;
            cx.native_poll()?;
        }
        if e.in_place { continue; }
        if cursor < e.old_start {
            collect_prop_runs_polled(cx, index, cursor..e.old_start, &mut runs, &mut steps)?;
        }
        if e.new_len > 0 {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            push_prop_run(&mut runs, e.new_len, b.store().props_at(e.old_start))?;
        }
        cursor = e.old_end;
    }
    if cursor < plan.span_end {
        collect_prop_runs_polled(cx, index, cursor..plan.span_end, &mut runs, &mut steps)?;
    }
    Ok(Some(romacs_store::Runs::from_runs(runs)))
}

fn collect_prop_runs_polled(
    cx: &mut Leaf<'_>,
    index: usize,
    range: std::ops::Range<usize>,
    runs: &mut Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
    steps: &mut usize,
) -> std::result::Result<(), Fault> {
    let mut at = range.start;
    while at < range.end {
        let next = {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            let mut end = at;
            for (seg, set) in b.store().prop_runs(at..range.end) {
                push_prop_run(runs, seg.len(), set.clone())?;
                end = seg.end;
                *steps += 1;
                if *steps >= PREP_POLL_ITEMS {
                    break;
                }
            }
            end
        };
        if next <= at { break; }
        at = next;
        if *steps >= PREP_POLL_ITEMS {
            *steps = 0;
            cx.native_poll()?;
        }
    }
    Ok(())
}

/// Pre-compute remapped markers and spliced property runs inside the
/// interruptible planning phase before live buffer mutation or undo starts.
pub(super) fn prepare_bulk_apply(
    cx: &mut Leaf<'_>,
    plan: &mut BulkPlan,
) -> std::result::Result<(), Fault> {
    let index = cx.vm.buffer_index().map_err(Fault::Error)?;
    if !plan.has_change || plan.all_in_place || !can_bulk(cx.vm, index) {
        return Ok(());
    }
    let (orig_pt, saved_markers) = {
        let data::Object::Buffer(b) = &cx.vm.objects[index] else {
            return Err(Fault::Error("buffer required".into()));
        };
        (b.point.0, b.store().markers().between(plan.span_start, plan.span_end))
    };
    let new_pt = map_point_byte_polled(cx, orig_pt, &plan.edits)?;
    let remapped = remap_markers_polled(cx, saved_markers, &plan.edits)?;
    let spliced_props = build_spliced_props_polled(cx, index, plan)?;
    plan.prepared = Some(PreparedBulk { new_pt, remapped, spliced_props });
    Ok(())
}

struct StreamState {
    start: i64,
    to_byte: usize,
    stepwise: bool,
    has_change: bool,
    span_start: usize,
    span_end: usize,
    out_end: usize,
    first_char: i64,
    last_end_idx: usize,
    added_chars: i64,
    modiff_delta: u64,
    all_in_place: bool,
    projected: usize,
    out_bytes: Vec<u8>,
    edits: Vec<CaseEdit>,
    cache: crate::HashMap<u32, Option<SmallCaseOut>>,
}

impl StreamState {
    fn new(start: i64, to_byte: usize, projected: usize, stepwise: bool) -> Self {
        Self {
            start,
            to_byte,
            stepwise,
            has_change: false,
            span_start: 0,
            span_end: 0,
            out_end: 0,
            first_char: 0,
            last_end_idx: 0,
            added_chars: 0,
            modiff_delta: 0,
            all_in_place: true,
            projected,
            out_bytes: Vec::new(),
            edits: Vec::new(),
            cache: crate::HashMap::default(),
        }
    }

    fn push_stepwise_or_resize_edit(
        &mut self,
        (byte_pos, old_len, orig_end_idx): (usize, usize, usize),
        (new_start, new_len): (usize, usize),
        in_place: bool,
        char_delta_i64: i64,
    ) -> std::result::Result<(), Fault> {
        if in_place && self.stepwise {
            if let Some(last) = self.edits.last_mut() && last.in_place {
                last.old_end = byte_pos + old_len;
                last.new_len = self.out_bytes.len() - last.new_start;
                last.orig_end_idx = orig_end_idx;
                return Ok(());
            }
        } else if in_place {
            return Ok(());
        } else {
            let cost = usize::try_from((char_delta_i64 + 2).max(1)).unwrap_or(1);
            self.modiff_delta = self
                .modiff_delta
                .saturating_add(u64::from(usize::BITS - cost.leading_zeros()));
        }
        self.edits.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        self.edits.push(CaseEdit {
            old_start: byte_pos,
            old_end: byte_pos + old_len,
            new_start,
            new_len,
            orig_end_idx,
            char_delta: isize::try_from(char_delta_i64).unwrap_or(0),
            in_place,
        });
        Ok(())
    }

    fn record_change(
        &mut self,
        nth: usize,
        byte_pos: usize,
        old_len: usize,
        rep: &[u8],
        char_len: usize,
    ) -> std::result::Result<(), Fault> {
        let in_place = char_len == 1 && rep.len() == old_len;
        self.projected = check_projected(self.projected, old_len, rep.len(), self.stepwise, in_place)?;
        if self.has_change {
            self.out_bytes.try_reserve(rep.len()).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        } else {
            self.has_change = true;
            self.span_start = byte_pos;
            self.first_char = self.start + i64::try_from(nth).unwrap_or(i64::MAX);
            let reserve = self.to_byte.saturating_sub(byte_pos).max(rep.len());
            self.out_bytes.try_reserve(reserve).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        }
        let new_start = self.out_bytes.len();
        self.out_bytes.extend_from_slice(rep);
        self.all_in_place &= in_place;
        let char_delta_i64 = i64::try_from(char_len).unwrap_or(1) - 1;
        self.push_stepwise_or_resize_edit(
            (byte_pos, old_len, nth + 1),
            (new_start, rep.len()),
            in_place,
            char_delta_i64,
        )?;
        self.span_end = byte_pos + old_len;
        self.out_end = self.out_bytes.len();
        self.last_end_idx = nth + 1;
        self.added_chars += char_delta_i64;
        Ok(())
    }

    fn finish(mut self, deferred: Option<DeferredUnstorable>) -> Option<BulkPlan> {
        if !self.has_change && deferred.is_none() {
            return None;
        }
        self.out_bytes.truncate(self.out_end);
        let last_char = self.start + i64::try_from(self.last_end_idx).unwrap_or(i64::MAX) + self.added_chars;
        Some(BulkPlan {
            start: self.start,
            span_start: self.span_start,
            span_end: self.span_end,
            out_bytes: self.out_bytes,
            edits: self.edits,
            all_in_place: self.all_in_place,
            has_change: self.has_change,
            first_char: self.first_char,
            last_char,
            added_chars: self.added_chars,
            modiff_delta: self.modiff_delta,
            deferred,
            prepared: None,
        })
    }
}

/// Single-pass UTF-8 streaming planner for `upcase-region` and `downcase-region`.
/// Returns `StreamPlan::Fallback` only for non-UTF-8 regions, context-dependent
/// capital sigma, or non-Unicode case-table overrides.
pub(super) fn stream_utf8_bulk_plan(
    cx: &mut Leaf<'_>,
    start: i64,
    end: i64,
    down: bool,
) -> std::result::Result<StreamPlan, Fault> {
    let chars = char_offsets(start, end)?;
    let index = cx.vm.buffer_index().map_err(Fault::Error)?;
    let (from, to, len_bytes) = {
        let data::Object::Buffer(b) = &cx.vm.objects[index] else { return Ok(StreamPlan::Fallback) };
        let from = b.byte_of_char(CharOffset(chars.start)).map_err(Fault::Error)?.0;
        let to = b.byte_of_char(CharOffset(chars.end)).map_err(Fault::Error)?.0;
        if b.has_non_utf8_in(from..to) { return Ok(StreamPlan::Fallback); }
        (from, to, b.len_bytes())
    };
    let table = cx.case_table(down)?;
    let mut state = StreamState::new(start, to, len_bytes, !can_bulk(cx.vm, index));
    let (mut at, mut byte_at) = (chars.start, from);
    loop {
        let next_end = chars.end.min(at + CASE_CHUNK);
        let byte_end = if next_end == chars.end {
            to
        } else {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else { return Ok(StreamPlan::Fallback) };
            b.byte_of_char(CharOffset(next_end)).map_err(Fault::Error)?.0
        };
        if !stream_utf8_part(cx.vm, index, table, byte_at..byte_end, at - chars.start, down, &mut state)? {
            return Ok(StreamPlan::Fallback);
        }
        if next_end == chars.end {
            return Ok(match state.finish(None) {
                Some(plan) => StreamPlan::Ready(plan),
                None => StreamPlan::NoChange,
            });
        }
        (at, byte_at) = (next_end, byte_end);
        cx.native_poll()?;
    }
}

fn resolve_non_ascii(
    table: &super::CaseReader<'_>,
    code: u32,
    down: bool,
) -> std::result::Result<Option<SmallCaseOut>, Fault> {
    if let Some(out) = special_inline(code, down) {
        return Ok(Some(out));
    }
    let cased = match table.mapped(code)? {
        Some(c) => c,
        None => simple(code, down),
    };
    if code == SIGMA && cased != code {
        return Ok(None);
    }
    Ok(char::from_u32(cased).map(SmallCaseOut::from_char))
}

fn stream_utf8_part(
    vm: &Vm,
    index: usize,
    table: CaseTable,
    bytes: std::ops::Range<usize>,
    first: usize,
    down: bool,
    state: &mut StreamState,
) -> std::result::Result<bool, Fault> {
    let data::Object::Buffer(b) = &vm.objects[index] else { return Ok(false) };
    let reader = table.reader(vm);
    let Ok(chunks) = b.store_text().chunks(bytes.clone()) else { return Ok(false) };
    let (mut nth, mut byte_pos) = (first, bytes.start);
    for (slice, _) in chunks {
        let romacs_store::Slice::Utf8(text) = slice else { return Ok(false) };
        for c in text.chars() {
            let orig_len = c.len_utf8();
            if !stream_utf8_char(&reader, c, nth, byte_pos, down, state)? {
                return Ok(false);
            }
            byte_pos += orig_len;
            nth += 1;
        }
    }
    Ok(true)
}

fn stream_utf8_char(
    reader: &super::CaseReader<'_>,
    c: char,
    nth: usize,
    byte_pos: usize,
    down: bool,
    state: &mut StreamState,
) -> std::result::Result<bool, Fault> {
    let code = u32::from(c);
    if let Ok(ascii) = u8::try_from(code) && ascii < 128 {
        let cased = match reader.mapped(code)? { Some(v) => v, None => simple(code, down) };
        if cased == code {
            if state.has_change {
                state.out_bytes.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                state.out_bytes.push(ascii);
            }
            return Ok(true);
        }
        let Some(ch) = char::from_u32(cased) else { return Ok(false) };
        let mut buf = [0u8; 4];
        state.record_change(nth, byte_pos, 1, ch.encode_utf8(&mut buf).as_bytes(), 1)?;
        return Ok(true);
    }
    let out = if let Some(&cached) = state.cache.get(&code) {
        cached
    } else {
        let v = resolve_non_ascii(reader, code, down)?;
        state.cache.insert(code, v);
        v
    };
    let Some(out) = out else { return Ok(false) };
    let rep = &out.bytes[..usize::from(out.byte_len)];
    let mut orig_buf = [0u8; 4];
    let orig = c.encode_utf8(&mut orig_buf).as_bytes();
    if rep == orig {
        if state.has_change {
            state.out_bytes.try_reserve(orig.len()).map_err(|_| Fault::Error("Memory exhausted".into()))?;
            state.out_bytes.extend_from_slice(orig);
        }
    } else {
        state.record_change(nth, byte_pos, orig.len(), rep, usize::from(out.char_len))?;
    }
    Ok(true)
}

/// General multibyte planner from precomputed `(codes, cased)` (capitalize,
/// initials, capital sigma, or non-UTF-8/unstorable overrides).
pub(super) fn build_bulk_plan(
    cx: &mut Leaf<'_>,
    start: i64,
    codes: &[u32],
    cased: &[CaseMapping],
) -> std::result::Result<Option<BulkPlan>, Fault> {
    let index = cx.vm.buffer_index().map_err(Fault::Error)?;
    let start_off = usize::try_from(start - 1).map_err(|_| Fault::Error("Args out of range".into()))?;
    let (mut byte_pos, to_byte, projected) = {
        let text = cx.vm.text_at(index).map_err(Fault::Error)?;
        let from = text.byte_of_char(CharOffset(start_off)).map_err(Fault::Error)?.0;
        let to = text.byte_of_char(CharOffset(start_off + codes.len())).map_err(Fault::Error)?.0;
        (from, to, text.len_bytes())
    };
    let mut state = StreamState::new(start, to_byte, projected, !can_bulk(cx.vm, index));
    let mut rep_buf = Vec::new();
    let mut deferred = None;
    for (i, (&code, mapping)) in codes.iter().zip(cased).enumerate() {
        if i > 0 && i % CASE_CHUNK == 0 {
            cx.native_poll()?;
        }
        let old_len = char_byte_len(code);
        let out = mapping.as_slice();
        if out == [code] {
            if state.has_change {
                state.out_bytes.try_reserve(old_len).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                encode_char(code, &mut state.out_bytes);
            }
        } else if out.iter().any(|&c| !is_storable(c)) {
            rep_buf.clear();
            for &c in out { encode_char(c, &mut rep_buf); }
            deferred = Some(DeferredUnstorable { byte_offset: byte_pos, old_len, rep_bytes: rep_buf });
            break;
        } else {
            rep_buf.clear();
            for &c in out { encode_char(c, &mut rep_buf); }
            state.record_change(i, byte_pos, old_len, &rep_buf, out.len())?;
        }
        byte_pos += old_len;
    }
    Ok(state.finish(deferred))
}

pub(super) fn apply_bulk_plan(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &mut BulkPlan,
    committed: &mut Option<(i64, i64, i64)>,
) -> std::result::Result<(), Fault> {
    let mut byte_delta = 0isize;
    if plan.has_change {
        if plan.all_in_place {
            cx.vm
                .text_at_mut(index)
                .and_then(|mut t| {
                    t.overwrite(
                        ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
                        &plan.out_bytes,
                    )
                })
                .map_err(Fault::Error)?;
            *committed = Some((plan.first_char, plan.last_char, 0));
        } else if can_bulk(cx.vm, index) {
            apply_single_splice(cx, index, plan)?;
            *committed = Some((plan.first_char, plan.last_char, plan.added_chars));
            byte_delta = plan.out_bytes.len().cast_signed() - (plan.span_end - plan.span_start).cast_signed();
        } else {
            byte_delta = apply_stepwise(cx, index, plan, committed)?;
        }
    }
    if let Some(def) = &plan.deferred {
        let from = ByteOffset(def.byte_offset.wrapping_add_signed(byte_delta));
        let to = ByteOffset(from.0 + def.old_len);
        cx.vm
            .text_at_mut(index)
            .and_then(|mut t| t.rewrite_character(from..to, &def.rep_bytes))
            .map_err(Fault::Error)?;
    }
    Ok(())
}

fn apply_single_splice(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &mut BulkPlan,
) -> std::result::Result<(), Fault> {
    let prepared = if let Some(prep) = plan.prepared.take() {
        prep
    } else {
        prepare_bulk_apply(cx, plan)?;
        plan.prepared.take().ok_or_else(|| Fault::Error("buffer required".into()))?
    };
    let saved_mod = {
        let data::Object::Buffer(b) = &cx.vm.objects[index] else {
            return Err(Fault::Error("buffer required".into()));
        };
        *b.state.modification
    };
    cx.vm
        .text_at_mut(index)
        .and_then(|mut t| {
            t.replace_with_bias(
                ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
                &plan.out_bytes,
                false,
            )
        })
        .map_err(Fault::Error)?;
    if let Some(runs) = prepared.spliced_props
        && let data::Object::Buffer(b) = cx.vm.objects.entry_mut(index)
    {
        let uninterned = b.has_uninterned_key;
        b.prop_splice(
            plan.span_start..plan.span_start + plan.out_bytes.len(),
            runs,
            uninterned,
        );
    }
    if let data::Object::Buffer(b) = cx.vm.objects.entry_mut(index) {
        *b.state.modification = saved_mod;
        if plan.modiff_delta > 0 {
            b.state.modification.modiff = b.state.modification.modiff.saturating_add(plan.modiff_delta);
            b.state.modification.chars_modiff = b.state.modification.modiff;
        }
    }
    if !prepared.remapped.is_empty() {
        let mut t = cx.vm.text_at_mut(index).map_err(Fault::Error)?;
        for (id, pos, bias) in prepared.remapped {
            t.set_marker(id, pos, bias).map_err(Fault::Error)?;
        }
    }
    cx.vm
        .text_at_mut(index)
        .map_err(Fault::Error)?
        .set_point(ByteOffset(prepared.new_pt));
    Ok(())
}

fn apply_stepwise(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &BulkPlan,
    committed: &mut Option<(i64, i64, i64)>,
) -> std::result::Result<isize, Fault> {
    let (mut delta, mut idx, mut added) = (0isize, 0usize, 0i64);
    while idx < plan.edits.len() {
        let stop = (idx + STEPWISE_BATCH).min(plan.edits.len());
        let marks = cx.vm.family_record(index);
        let res = apply_stepwise_batch(cx, index, plan, &mut idx, stop, &mut delta, &mut added);
        cx.vm.family_fetch(marks);
        if idx > 0 {
            let last_end = i64::try_from(plan.edits[idx - 1].orig_end_idx).unwrap_or(i64::MAX);
            *committed = Some((plan.first_char, plan.start + last_end + added, added));
        }
        res.map_err(Fault::Error)?;
        if idx < plan.edits.len() {
            cx.native_poll()?;
        }
    }
    Ok(delta)
}

fn apply_stepwise_batch(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &BulkPlan,
    idx: &mut usize,
    stop: usize,
    delta: &mut isize,
    added_so_far: &mut i64,
) -> crate::Result<()> {
    while *idx < stop {
        let e = &plan.edits[*idx];
        let from = ByteOffset(e.old_start.wrapping_add_signed(*delta));
        let to = ByteOffset(e.old_end.wrapping_add_signed(*delta));
        let bytes = &plan.out_bytes[e.new_start..e.new_start + e.new_len];
        if e.in_place {
            cx.vm.text_at_mut(index)?.overwrite(from..to, bytes)?;
        } else {
            let mut t = cx.vm.text_at_mut(index)?;
            t.rewrite_character(from..to, bytes)?;
            let change_cost = usize::try_from((e.char_delta + 2).max(1)).unwrap_or(1);
            t.state_mut().record_text_change(change_cost);
            *delta += edit_delta(e);
            *added_so_far += e.char_delta as i64;
        }
        *idx += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn four_byte_extended_and_surrogate_case_mappings_are_stored_in_buffer() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let got = vm.eval_source_raw(
            "(let* ((b1 (get-buffer-create \"ext-case\"))
                    (b2 (make-indirect-buffer b1 \"ext-case-ind\"))
                    (up (char-table-extra-slot (current-case-table) 0))
                    (old-a (aref up ?a)) (old-b (aref up ?b)))
               (unwind-protect
                   (progn (aset up ?a #x110000) (aset up ?b #xd800)
                          (set-buffer b1) (erase-buffer) (insert \"abc\")
                          (let ((t0 (buffer-chars-modified-tick)))
                            (upcase-region 1 4)
                            (list (append (buffer-string) nil) (> (buffer-chars-modified-tick) t0)
                                  (with-current-buffer b2 (append (buffer-string) nil)))))
                 (aset up ?a old-a) (aset up ?b old-b)))",
        ).unwrap();
        assert_eq!(vm.display(got).unwrap(), "((1114112 55296 67) t (1114112 55296 67))");
    }

    #[test]
    fn batched_casing_modiff_tick_and_unstorable_prefix_undo_parity() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let got = vm.eval_source_raw(
            "(list
               (with-temp-buffer (insert \"ßß\") (let ((t0 (buffer-chars-modified-tick)))
                 (upcase-region 1 3) (list (- (buffer-chars-modified-tick) t0) (buffer-string))))
               (with-temp-buffer (insert \"ßß\") (make-overlay 1 2) (let ((t0 (buffer-chars-modified-tick)))
                 (upcase-region 1 3) (list (- (buffer-chars-modified-tick) t0) (buffer-string))))
               (with-temp-buffer
                 (let* ((up (char-table-extra-slot (current-case-table) 0)) (old (aref up 20013)))
                   (unwind-protect
                       (progn (aset up 20013 #x200000) (insert (string ?a ?b 20013 ?c ?d)) (setq buffer-undo-list nil)
                         (let ((err (condition-case e (upcase-region 1 (point-max)) (error (car e)))))
                           (list err (append (buffer-string) nil) (car buffer-undo-list) (car (cdr buffer-undo-list)))))
                     (aset up 20013 old)))))",
        ).unwrap();
        assert_eq!(vm.display(got).unwrap(), "((6 \"SSSS\") (6 \"SSSS\") (error (65 66 20013 99 100) (1 . 6) (\"ab中cd\" . -1)))");
    }
}
