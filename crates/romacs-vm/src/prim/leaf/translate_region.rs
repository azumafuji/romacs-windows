//! editfns.c Ftranslate_region_internal over a multibyte buffer. Like the
//! other text primitives it runs no change hooks and records no undo
//! (ledger/divergences VM2-EDIT-HOOKS1).
use super::*;
use crate::coordinates::{ByteOffset, CharOffset};
use romacs_store::{AnchorId, Bias};

const SCAN_CHUNK: usize = 4096;
const STEPWISE_POLL_EDITS: usize = 256;
const MAX_PLAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_PLAN_EDITS: usize = 65_536;

/// Fconcat's and Fmake_string's check on a replacement character.
fn character(v: Value) -> std::result::Result<u32, Fault> {
    v.integer_value()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n <= crate::lstring::MAX_CHAR)
        .ok_or_else(|| Fault::Wrong("characterp", v))
}

fn rep_byte_len(rep: Rep<'_>) -> std::result::Result<(usize, usize), Fault> {
    match rep {
        Rep::One(c) => Ok((1, char_byte_len(c))),
        Rep::Values(items) => {
            let mut bytes = 0usize;
            for &v in items {
                let n = char_byte_len(character(v)?);
                bytes = bytes
                    .checked_add(n)
                    .ok_or_else(|| Fault::Error("buffer too large".into()))?;
            }
            Ok((items.len(), bytes))
        }
    }
}

fn check_projected(projected: usize, old_bytes: usize, rep_bytes: usize) -> std::result::Result<usize, Fault> {
    let next = projected
        .checked_sub(old_bytes)
        .and_then(|n| n.checked_add(rep_bytes))
        .ok_or_else(|| Fault::Error("buffer too large".into()))?;
    if next > romacs_store::buffer::MAX_LEN {
        return Err(Fault::Error("buffer too large".into()));
    }
    Ok(next)
}

#[inline]
fn encode_char(c: u32, out: &mut Vec<u8>) -> usize {
    if let Ok(b) = u8::try_from(c) && b < 0x80 {
        out.push(b);
        return 1;
    }
    let mut encoded = [0; 5];
    let n = crate::lstring::char_string(c, &mut encoded);
    out.extend_from_slice(&encoded[..n]);
    n
}

#[inline]
fn char_byte_len(c: u32) -> usize {
    if c < 0x80 {
        return 1;
    }
    let mut encoded = [0; 5];
    crate::lstring::char_string(c, &mut encoded)
}

/// What a table says to put in place of one character (zero heap allocation).
enum Mapping<'a> {
    Same,
    Char(u32),
    Many(&'a [Value]),
    Sequences(Value),
}

#[derive(Clone, Copy)]
enum Rep<'a> {
    One(u32),
    Values(&'a [Value]),
}

struct Edit {
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_len: usize,
    in_place: bool,
}

struct Plan {
    span_start: usize,
    span_end: usize,
    out_bytes: Vec<u8>,
    edits: Vec<Edit>,
    changed: usize,
    all_in_place: bool,
    projected_buf: usize,
}

#[expect(clippy::cast_possible_wrap, reason = "buffer byte spans fit in isize")]
fn edit_delta(e: &Edit) -> isize {
    e.new_len as isize - (e.old_end - e.old_start) as isize
}

fn advance_point_byte(orig_pt: usize, cur_pt: &mut usize, settled: &mut bool, batch: &[Edit], mut delta: isize) {
    if *settled { return; }
    for e in batch {
        if e.in_place { continue; }
        if orig_pt <= e.old_start {
            *cur_pt = orig_pt.wrapping_add_signed(delta);
            *settled = true;
            return;
        }
        if orig_pt <= e.old_end {
            *cur_pt = e.old_start.wrapping_add_signed(delta) + e.new_len;
            *settled = true;
            return;
        }
        delta += edit_delta(e);
    }
    *cur_pt = orig_pt.wrapping_add_signed(delta);
}

fn map_point_byte(orig_pt: usize, edits: &[Edit]) -> usize {
    let (mut cur, mut settled) = (orig_pt, false);
    advance_point_byte(orig_pt, &mut cur, &mut settled, edits, 0);
    cur
}

fn remap_markers(
    saved: Vec<(AnchorId, usize, Bias)>,
    edits: &[Edit],
) -> Vec<(AnchorId, usize, Bias)> {
    let mut out = Vec::with_capacity(saved.len());
    let (mut ei, mut delta) = (0usize, 0isize);
    for (id, orig, bias) in saved {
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
    out
}

fn build_spliced_props(
    store: &crate::text::StoreBuf,
    plan: &Plan,
) -> Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>> {
    if store.props_is_empty() {
        return None;
    }
    let mut runs = Vec::new();
    let mut cursor = plan.span_start;
    for e in &plan.edits {
        if e.in_place {
            continue;
        }
        if cursor < e.old_start {
            for (seg, set) in store.prop_runs(cursor..e.old_start) {
                runs.push((seg.len(), set.clone()));
            }
        }
        if e.new_len > 0 {
            runs.push((e.new_len, romacs_store::PropSet::default()));
        }
        cursor = e.old_end;
    }
    if cursor < plan.span_end {
        for (seg, set) in store.prop_runs(cursor..plan.span_end) {
            runs.push((seg.len(), set.clone()));
        }
    }
    Some(romacs_store::Runs::from_runs(runs))
}

enum TableSource<'a> {
    String(&'a [u32]),
    Table(crate::char_table::TableReader<'a>),
}

fn lookup_mapping<'a>(
    vm: &'a Vm,
    source: &TableSource<'_>,
    c: u32,
) -> std::result::Result<Mapping<'a>, Fault> {
    let reader = match source {
        TableSource::String(chars) => {
            return Ok(match chars.get(c as usize) {
                Some(&n) if n != c => Mapping::Char(n),
                _ => Mapping::Same,
            });
        }
        TableSource::Table(r) => r,
    };
    let value = reader.get(c).map_err(Fault::Error)?;
    if let Some(n) = value
        .integer_value()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n <= crate::lstring::MAX_CHAR)
    {
        return Ok(if n == c {
            Mapping::Same
        } else {
            Mapping::Char(n)
        });
    }
    if let Some(data::Object::Vector(items)) = vm.object_if(value) {
        return Ok(Mapping::Many(items));
    }
    Ok(if vm.cons_pair(value).is_ok() {
        Mapping::Sequences(value)
    } else {
        Mapping::Same
    })
}

fn match_sequence<'a>(
    vm: &'a Vm,
    alist: Value,
    chars: &[u32],
    at: usize,
) -> std::result::Result<Option<(usize, Rep<'a>)>, Fault> {
    let mut tail = alist;
    while let Ok((entry, rest)) = vm.cons_pair(tail) {
        tail = rest;
        let Ok((from, to)) = vm.cons_pair(entry) else { continue };
        let Some(data::Object::Vector(from)) = vm.object_if(from) else { continue };
        if !from.is_empty()
            && from.len() <= chars.len() - at
            && from.iter().zip(&chars[at..]).all(|(f, &c)| f.integer_value() == Some(i64::from(c)))
        {
            let rep = match vm.object_if(to) {
                Some(data::Object::Vector(items)) => Rep::Values(items),
                _ => Rep::One(character(to)?),
            };
            return Ok(Some((from.len(), rep)));
        }
    }
    Ok(None)
}

fn resolve_at<'a>(
    vm: &'a Vm,
    source: &TableSource<'_>,
    chars: &[u32],
    at: usize,
) -> std::result::Result<Option<(usize, Rep<'a>, bool)>, Fault> {
    match lookup_mapping(vm, source, chars[at])? {
        Mapping::Same => Ok(None),
        Mapping::Char(n) => Ok(Some((1, Rep::One(n), true))),
        Mapping::Many(items) => Ok(Some((1, Rep::Values(items), false))),
        Mapping::Sequences(alist) => Ok(match_sequence(vm, alist, chars, at)?.map(|(l, r)| (l, r, false))),
    }
}

impl Plan {
    fn push_edit(
        &mut self,
        chars: &[u32],
        (gap_char, at, len): (usize, usize, usize),
        byte_pos: usize,
        rep: Rep<'_>,
        scalar: bool,
    ) -> std::result::Result<usize, Fault> {
        let (rep_chars, rep_bytes) = rep_byte_len(rep)?;
        let old_bytes: usize = chars[at..at + len].iter().map(|&x| char_byte_len(x)).sum();
        let next_projected = check_projected(self.projected_buf, old_bytes, rep_bytes)?;
        let gap_bytes = if self.edits.is_empty() {
            0
        } else {
            chars[gap_char..at].iter().map(|&u| char_byte_len(u)).sum()
        };
        let extra = gap_bytes.saturating_add(rep_bytes);
        if self.out_bytes.try_reserve(extra).is_err() || self.edits.try_reserve(1).is_err() {
            return Err(Fault::Error("Memory exhausted".into()));
        }
        if self.edits.is_empty() {
            self.span_start = byte_pos;
        } else {
            for &u in &chars[gap_char..at] {
                encode_char(u, &mut self.out_bytes);
            }
        }
        let new_start = self.out_bytes.len();
        match rep {
            Rep::One(c) => { encode_char(c, &mut self.out_bytes); }
            Rep::Values(items) => {
                for &v in items {
                    encode_char(character(v)?, &mut self.out_bytes);
                }
            }
        }
        let new_len = self.out_bytes.len() - new_start;
        let in_place = scalar && old_bytes == new_len;
        self.all_in_place &= in_place;
        self.edits.push(Edit {
            old_start: byte_pos,
            old_end: byte_pos + old_bytes,
            new_start,
            new_len,
            in_place,
        });
        self.projected_buf = next_projected;
        self.changed += rep_chars;
        self.span_end = byte_pos + old_bytes;
        Ok(old_bytes)
    }
}

impl Leaf<'_> {
    fn parse_table(&mut self, table: Value) -> std::result::Result<Option<Vec<u32>>, Fault> {
        if let Ok(view) = self.string_view(table) {
            let raw = !view.is_multibyte();
            return Ok(Some(
                view.chars()
                    .map(|c| if raw && c >= 128 { crate::lstring::BYTE8_OFFSET + c } else { c })
                    .collect(),
            ));
        }
        let purpose = self.intern("translation-table");
        let valid = matches!(
            self.vm.object_if(table),
            Some(data::Object::CharTable(t)) if t.purpose() == purpose
        );
        if !valid {
            return Err(Fault::Error("Not a translation table".into()));
        }
        self.vm.flatten_table(table);
        Ok(None)
    }

    fn read_region_chars(
        &mut self,
        index: usize,
        from: usize,
        to: usize,
        count: usize,
    ) -> std::result::Result<Vec<u32>, Fault> {
        let mut chars = Vec::with_capacity(count);
        let mut at = from;
        while at < to {
            if at != from {
                self.native_poll()?;
            }
            let data::Object::Buffer(b) = &self.vm.objects[index] else { unreachable!() };
            let mut cur = b.store().text().cursor();
            let mut taken = 0;
            while at < to && taken < SCAN_CHUNK {
                if let Some((slice, off)) = cur.internal_bytes_at(at) {
                    let avail = &slice[at - off..(to - off).min(slice.len())];
                    let take = avail.len().min(SCAN_CHUNK - taken);
                    if avail[..take].is_ascii() {
                        chars.extend(avail[..take].iter().map(|&byte| u32::from(byte)));
                        at += take;
                        taken += take;
                        continue;
                    }
                }
                let Some((c, w)) = cur.char_at(at) else { break };
                chars.push(c);
                at += w;
                taken += 1;
            }
        }
        Ok(chars)
    }

    fn check_remaining_size(
        &mut self,
        table: Value,
        string: Option<&[u32]>,
        chars: &[u32],
        start_at: usize,
        mut projected: usize,
    ) -> std::result::Result<(), Fault> {
        let mut at = start_at;
        let mut last_vec: Option<(usize, usize, usize)> = None;
        let mut work = 0usize;
        while at < chars.len() {
            if work >= SCAN_CHUNK {
                self.native_poll()?;
                work = 0;
                last_vec = None;
            }
            let source = match string {
                Some(s) => TableSource::String(s),
                None => TableSource::Table(self.vm.char_table_reader(table)),
            };
            while at < chars.len() && work < SCAN_CHUNK {
                work += 1;
                let Ok(found) = resolve_at(self.vm, &source, chars, at) else { return Ok(()) };
                let Some((len, rep, _)) = found else { at += 1; continue; };
                let rep_bytes = match rep {
                    Rep::One(c) => char_byte_len(c),
                    Rep::Values(items) => {
                        let key = (items.as_ptr().addr(), items.len());
                        if let Some((p, n, cached)) = last_vec && (p, n) == key {
                            cached
                        } else {
                            work = work.saturating_add(items.len());
                            let Ok((_, b)) = rep_byte_len(rep) else { return Ok(()) };
                            last_vec = Some((key.0, key.1, b));
                            b
                        }
                    }
                };
                let old_bytes: usize = chars[at..at + len].iter().map(|&x| char_byte_len(x)).sum();
                projected = check_projected(projected, old_bytes, rep_bytes)?;
                at += len;
            }
        }
        Ok(())
    }

    fn plan_chunk(
        &mut self,
        table: Value,
        string: Option<&[u32]>,
        chars: &[u32],
        (at, byte_pos): (&mut usize, &mut usize),
        buf_bytes: usize,
    ) -> (Plan, Option<Fault>) {
        let mut plan = Plan {
            span_start: *byte_pos,
            span_end: *byte_pos,
            out_bytes: Vec::new(),
            edits: Vec::new(),
            changed: 0,
            all_in_place: true,
            projected_buf: buf_bytes,
        };
        let (mut gap_char, mut gap_bytes, chunk_start) = (*at, 0usize, *at);
        while *at < chars.len() {
            if *at > chunk_start && let Err(fault) = self.native_poll() { return (plan, Some(fault)); }
            let limit = (*at + SCAN_CHUNK).min(chars.len());
            let source = match string {
                Some(s) => TableSource::String(s),
                None => TableSource::Table(self.vm.char_table_reader(table)),
            };
            while *at < limit {
                let found = match resolve_at(self.vm, &source, chars, *at) {
                    Ok(v) => v,
                    Err(fault) => return (plan, Some(fault)),
                };
                let Some((len, rep, scalar)) = found else {
                    let w = char_byte_len(chars[*at]);
                    *byte_pos += w;
                    *at += 1;
                    if !plan.edits.is_empty() {
                        gap_bytes += w;
                        if gap_bytes >= MAX_PLAN_BYTES { return (plan, None); }
                    }
                    continue;
                };
                match plan.push_edit(chars, (gap_char, *at, len), *byte_pos, rep, scalar) {
                    Ok(old_bytes) => {
                        *byte_pos += old_bytes;
                        *at += len;
                        (gap_char, gap_bytes) = (*at, 0);
                        if plan.out_bytes.len() >= MAX_PLAN_BYTES || plan.edits.len() >= MAX_PLAN_EDITS {
                            return (plan, None);
                        }
                    }
                    Err(fault) => return (plan, Some(fault)),
                }
            }
        }
        (plan, None)
    }

    fn apply_plan(&mut self, buffer: Value, index: usize, plan: &Plan) -> std::result::Result<(), Fault> {
        if plan.edits.is_empty() {
            return Ok(());
        }
        if plan.all_in_place {
            return self
                .vm
                .text_at_mut(index)
                .and_then(|mut t| {
                    t.overwrite(
                        ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
                        &plan.out_bytes,
                    )
                })
                .map_err(Fault::Error);
        }
        let can_bulk = matches!(
            &self.vm.objects[index],
            data::Object::Buffer(b)
                if b.store().overlays().is_empty() && b.base == Value::NIL && b.indirect.is_empty()
        );
        if can_bulk {
            self.apply_plan_bulk(index, plan)
        } else {
            self.apply_plan_stepwise(buffer, index, plan)
        }
    }

    fn apply_plan_bulk(&mut self, index: usize, plan: &Plan) -> std::result::Result<(), Fault> {
        let (orig_pt, saved_markers, spliced_props) = {
            let data::Object::Buffer(b) = &self.vm.objects[index] else { unreachable!() };
            let saved = b.store().markers().between(plan.span_start, plan.span_end);
            let props = build_spliced_props(b.store(), plan);
            (b.point.0, saved, props)
        };
        let new_pt = map_point_byte(orig_pt, &plan.edits);
        let remapped = remap_markers(saved_markers, &plan.edits);
        self.vm
            .text_at_mut(index)
            .and_then(|mut t| {
                t.replace_with_bias(
                    ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
                    &plan.out_bytes,
                    false,
                )
            })
            .map_err(Fault::Error)?;
        if let Some(runs) = spliced_props
            && let data::Object::Buffer(b) = self.vm.objects.entry_mut(index)
        {
            let uninterned = b.has_uninterned_key;
            b.prop_splice(plan.span_start..plan.span_start + plan.out_bytes.len(), runs, uninterned);
        }
        if !remapped.is_empty() {
            let mut t = self.vm.text_at_mut(index).map_err(Fault::Error)?;
            for (id, pos, bias) in remapped {
                t.set_marker(id, pos, bias).map_err(Fault::Error)?;
            }
        }
        self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(ByteOffset(new_pt));
        Ok(())
    }

    fn apply_stepwise_batch(
        &mut self,
        index: usize,
        plan: &Plan,
        idx: &mut usize,
        delta: &mut isize,
        all_emptied: &mut Vec<romacs_store::overlays::OverlayId>,
    ) -> crate::Result<()> {
        let stop = (*idx + STEPWISE_POLL_EDITS).min(plan.edits.len());
        while *idx < stop {
            if plan.edits[*idx].in_place {
                let first = &plan.edits[*idx];
                let mut last = first;
                while *idx + 1 < stop && plan.edits[*idx + 1].in_place {
                    *idx += 1;
                    last = &plan.edits[*idx];
                }
                let from = first.old_start.wrapping_add_signed(*delta);
                let to = last.old_end.wrapping_add_signed(*delta);
                let slice = &plan.out_bytes[first.new_start..last.new_start + last.new_len];
                self.vm.text_at_mut(index)?.overwrite(ByteOffset(from)..ByteOffset(to), slice)?;
                *idx += 1;
                continue;
            }
            let e = &plan.edits[*idx];
            let from = ByteOffset(e.old_start.wrapping_add_signed(*delta));
            let to = ByteOffset(e.old_end.wrapping_add_signed(*delta));
            let bytes = &plan.out_bytes[e.new_start..e.new_start + e.new_len];
            let emptied = self.vm.text_at_mut(index).and_then(|mut t| {
                t.replace_with_bias(to..to, bytes, true)?;
                t.replace_with_bias_emptied(from..to, &[], false)
            })?;
            all_emptied.extend(emptied);
            *delta += edit_delta(e);
            *idx += 1;
        }
        Ok(())
    }

    fn apply_plan_stepwise(
        &mut self,
        buffer: Value,
        index: usize,
        plan: &Plan,
    ) -> std::result::Result<(), Fault> {
        let orig_pt = self.vm.text_at(index).map_err(Fault::Error)?.point().0;
        let (mut cur_pt, mut pt_settled) = (orig_pt, false);
        let (mut delta, mut idx) = (0isize, 0usize);
        let mut all_emptied = Vec::new();
        while idx < plan.edits.len() {
            let (batch_start, delta_before) = (idx, delta);
            let marks = self.vm.family_record(index);
            let res = self.apply_stepwise_batch(index, plan, &mut idx, &mut delta, &mut all_emptied);
            self.vm.family_fetch(marks);
            res.map_err(Fault::Error)?;
            if !all_emptied.is_empty() {
                self.vm.evaporate_overlays(buffer, std::mem::take(&mut all_emptied)).map_err(Fault::Error)?;
            }
            advance_point_byte(orig_pt, &mut cur_pt, &mut pt_settled, &plan.edits[batch_start..idx], delta_before);
            self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(ByteOffset(cur_pt));
            if idx < plan.edits.len() {
                self.native_poll()?;
            }
        }
        Ok(())
    }

    #[expect(clippy::cast_possible_wrap, clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "accessible buffer char positions fit in positive i64 and usize")]
    pub fn translate_region_internal(
        &mut self,
        start: Value,
        end: Value,
        table: Value,
    ) -> super::super::Out {
        let position = |leaf: &Self, v: Value| -> std::result::Result<i64, Fault> {
            match leaf.marker_position(v) {
                Some(Some(n)) => Ok(n),
                Some(None) => Err(Fault::Error("Marker does not point anywhere".into())),
                None => v.integer_value().ok_or_else(|| Fault::Wrong("integer-or-marker-p", v)),
            }
        };
        let (mut lo, mut hi) = (position(self, start)?, position(self, end)?);
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        let string = self.parse_table(table)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.vm.buffer_cell();
        let data::Object::Buffer(b) = &self.vm.objects[index] else {
            return Err(Fault::Error(
                "VM2 translate-region-internal in a unibyte buffer is unsupported".into(),
            ));
        };
        let accessible = (
            b.char_of_byte(b.accessible().start).map_err(Fault::Error)?.0 as i64 + 1,
            b.char_of_byte(b.accessible().end).map_err(Fault::Error)?.0 as i64 + 1,
        );
        if lo < accessible.0 || hi > accessible.1 {
            let data = self.cons(end, Value::NIL);
            let data = self.cons(start, data);
            let data = self.cons(buffer, data);
            return Err(Fault::Signal(self.intern("args-out-of-range"), data));
        }
        self.vm.claim_write(index, "text")?;
        let range = {
            let data::Object::Buffer(b) = &self.vm.objects[index] else { unreachable!() };
            b.byte_of_char(CharOffset((lo - 1) as usize)).map_err(Fault::Error)?
                ..b.byte_of_char(CharOffset((hi - 1) as usize)).map_err(Fault::Error)?
        };
        let (at, empty) = (range.start, range.is_empty());
        self.vm.check_text_property_edit(buffer, range.clone())?;
        if empty {
            let inhibit = self.intern("inhibit-read-only");
            let inhibit = self.variable_value(inhibit)?.unwrap_or(Value::NIL);
            self.check_insertion_read_only(at, inhibit)?;
        }
        if let data::Object::Buffer(b) = self.vm.objects.entry_mut(index) {
            b.state.modification.changed((hi - lo) as usize, true);
        }
        if empty {
            return Value::integer(0).map_err(Fault::Error);
        }
        let chars = self.read_region_chars(index, range.start.0, range.end.0, (hi - lo) as usize)?;
        let (mut at, mut byte_pos, mut total_changed) = (0usize, range.start.0, 0usize);
        let mut buf_bytes = self.vm.text_at(index).map_err(Fault::Error)?.len_bytes();
        let mut prechecked = false;
        while at < chars.len() {
            let (plan, fault) = self.plan_chunk(table, string.as_deref(), &chars, (&mut at, &mut byte_pos), buf_bytes);
            if fault.is_none() && at < chars.len() && !prechecked {
                prechecked = true;
                self.check_remaining_size(table, string.as_deref(), &chars, at, plan.projected_buf)?;
            }
            self.apply_plan(buffer, index, &plan)?;
            let delta = plan.projected_buf as isize - buf_bytes as isize;
            byte_pos = byte_pos.wrapping_add_signed(delta);
            buf_bytes = plan.projected_buf;
            total_changed += plan.changed;
            if let Some(err) = fault {
                return Err(err);
            }
            if at < chars.len() {
                self.native_poll()?;
            }
        }
        Value::integer(total_changed as i64).map_err(Fault::Error)
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, Plan};
    use crate::Vm;
    use crate::prim::leaf::Leaf;

    #[test]
    fn stepwise_overlay_translation_quits_mid_application_with_consistent_state() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source_raw(
            "(progn
               (set-buffer (get-buffer-create \"tr-quit\"))
               (insert (make-string 600 ?a))
               (goto-char 601)
               (make-overlay 1 10))",
        )
        .unwrap();
        // Build a 600-edit plan (> STEPWISE_POLL_EDITS = 256) and interrupt directly before
        // `apply_plan_stepwise` so we verify mid-application quitting (not pre-planning quit).
        let mut out_bytes = Vec::with_capacity(1200);
        let mut edits = Vec::with_capacity(600);
        for i in 0..600 {
            let new_start = out_bytes.len();
            out_bytes.extend_from_slice(b"xy");
            edits.push(Edit { old_start: i, old_end: i + 1, new_start, new_len: 2, in_place: false });
        }
        let plan = Plan {
            span_start: 0, span_end: 600, out_bytes, edits, changed: 1200,
            all_in_place: false, projected_buf: 1200,
        };
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        assert!(signal.interrupt());
        let index = vm.buffer_index().unwrap();
        let buffer = vm.buffer_cell();
        let res = {
            let mut leaf = Leaf { vm: &mut vm };
            leaf.quittable(|leaf| leaf.apply_plan_stepwise(buffer, index, &plan))
        };
        assert!(res.is_err(), "apply_plan_stepwise must honor quit after its first batch");
        // Exactly 256 edits applied: 600 + 256 = 856 chars, point shifted to 857.
        let after = vm.eval_source_raw("(list (point) (buffer-size))").unwrap();
        assert_eq!(vm.display(after).unwrap(), "(857 856)");
    }
}
