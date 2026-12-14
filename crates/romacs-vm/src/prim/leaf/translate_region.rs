//! editfns.c Ftranslate_region_internal over a multibyte buffer. Like the
//! other text primitives it runs no change hooks and records no undo
//! (ledger/divergences VM2-EDIT-HOOKS1).
use super::*;
use crate::coordinates::{ByteOffset, CharOffset};
use romacs_store::{AnchorId, Bias};

const SCAN_CHUNK: usize = 4096;

/// Fconcat's and Fmake_string's check on a replacement character.
fn character(v: Value) -> std::result::Result<u32, Fault> {
    v.integer_value()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n <= crate::lstring::MAX_CHAR)
        .ok_or_else(|| Fault::Wrong("characterp", v))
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
}

#[expect(clippy::cast_possible_wrap, reason = "buffer byte spans fit in isize")]
fn edit_delta(e: &Edit) -> isize {
    e.new_len as isize - (e.old_end - e.old_start) as isize
}

fn map_point_byte(orig_pt: usize, edits: &[Edit]) -> usize {
    let mut delta: isize = 0;
    for e in edits {
        if e.in_place {
            continue;
        }
        if orig_pt <= e.old_start {
            return orig_pt.wrapping_add_signed(delta);
        }
        if orig_pt <= e.old_end {
            return e.old_start.wrapping_add_signed(delta) + e.new_len;
        }
        delta += edit_delta(e);
    }
    orig_pt.wrapping_add_signed(delta)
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

impl Plan {
    fn push_edit(
        &mut self,
        chars: &[u32],
        (gap_char, at, len): (usize, usize, usize),
        byte_pos: usize,
        rep: Rep<'_>,
        scalar: bool,
    ) -> std::result::Result<usize, Fault> {
        if self.edits.is_empty() {
            self.span_start = byte_pos;
            self.out_bytes.reserve(chars.len() - at);
        } else {
            for &u in &chars[gap_char..at] {
                encode_char(u, &mut self.out_bytes);
            }
        }
        let old_bytes: usize = chars[at..at + len].iter().map(|&x| char_byte_len(x)).sum();
        let new_start = self.out_bytes.len();
        let rep_chars = match rep {
            Rep::One(c) => {
                encode_char(c, &mut self.out_bytes);
                1
            }
            Rep::Values(items) => {
                for &v in items {
                    encode_char(character(v)?, &mut self.out_bytes);
                }
                items.len()
            }
        };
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

    fn plan_translation(
        &mut self,
        table: Value,
        string: Option<&[u32]>,
        chars: &[u32],
        base_byte: usize,
    ) -> std::result::Result<Plan, Fault> {
        let mut plan = Plan {
            span_start: base_byte,
            span_end: base_byte,
            out_bytes: Vec::new(),
            edits: Vec::new(),
            changed: 0,
            all_in_place: true,
        };
        let (mut at, mut byte_pos, mut gap_char) = (0usize, base_byte, 0usize);
        while at < chars.len() {
            if at > 0 {
                self.native_poll()?;
            }
            let limit = (at + SCAN_CHUNK).min(chars.len());
            let source = match string {
                Some(s) => TableSource::String(s),
                None => TableSource::Table(self.vm.char_table_reader(table)),
            };
            while at < limit {
                let c = chars[at];
                let (len, rep, scalar) = match lookup_mapping(self.vm, &source, c)? {
                    Mapping::Same => {
                        at += 1;
                        byte_pos += char_byte_len(c);
                        continue;
                    }
                    Mapping::Char(n) => (1, Rep::One(n), true),
                    Mapping::Many(items) => (1, Rep::Values(items), false),
                    Mapping::Sequences(alist) => match match_sequence(self.vm, alist, chars, at)? {
                        None => {
                            at += 1;
                            byte_pos += char_byte_len(c);
                            continue;
                        }
                        Some((l, r)) => (l, r, false),
                    },
                };
                byte_pos += plan.push_edit(chars, (gap_char, at, len), byte_pos, rep, scalar)?;
                at += len;
                gap_char = at;
            }
        }
        Ok(plan)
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

    fn apply_plan_stepwise(
        &mut self,
        buffer: Value,
        index: usize,
        plan: &Plan,
    ) -> std::result::Result<(), Fault> {
        let orig_pt = self.vm.text_at(index).map_err(Fault::Error)?.point().0;
        let new_pt = map_point_byte(orig_pt, &plan.edits);
        let marks = self.vm.family_record(index);
        let mut delta: isize = 0;
        let mut all_emptied = Vec::new();
        let mut idx = 0;
        let mut run = || -> crate::Result<()> {
            while idx < plan.edits.len() {
                if plan.edits[idx].in_place {
                    let first = &plan.edits[idx];
                    let mut last = first;
                    while idx + 1 < plan.edits.len() && plan.edits[idx + 1].in_place {
                        idx += 1;
                        last = &plan.edits[idx];
                    }
                    let from = first.old_start.wrapping_add_signed(delta);
                    let to = last.old_end.wrapping_add_signed(delta);
                    let slice = &plan.out_bytes[first.new_start..last.new_start + last.new_len];
                    self.vm.text_at_mut(index)?.overwrite(ByteOffset(from)..ByteOffset(to), slice)?;
                    idx += 1;
                    continue;
                }
                let e = &plan.edits[idx];
                let from = ByteOffset(e.old_start.wrapping_add_signed(delta));
                let to = ByteOffset(e.old_end.wrapping_add_signed(delta));
                let bytes = &plan.out_bytes[e.new_start..e.new_start + e.new_len];
                let emptied = self.vm.text_at_mut(index).and_then(|mut t| {
                    t.replace_with_bias(to..to, bytes, true)?;
                    t.replace_with_bias_emptied(from..to, &[], false)
                })?;
                all_emptied.extend(emptied);
                delta += edit_delta(e);
                idx += 1;
            }
            Ok(())
        };
        let res = run();
        self.vm.family_fetch(marks);
        res.map_err(Fault::Error)?;
        if !all_emptied.is_empty() {
            self.vm.evaporate_overlays(buffer, all_emptied).map_err(Fault::Error)?;
        }
        self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(ByteOffset(new_pt));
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
        let plan = self.plan_translation(table, string.as_deref(), &chars, range.start.0)?;
        if plan.edits.is_empty() {
            return Value::integer(0).map_err(Fault::Error);
        }
        if plan.all_in_place {
            self.vm
                .text_at_mut(index)
                .and_then(|mut t| {
                    t.overwrite(
                        ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
                        &plan.out_bytes,
                    )
                })
                .map_err(Fault::Error)?;
        } else {
            let can_bulk = matches!(
                &self.vm.objects[index],
                data::Object::Buffer(b)
                    if b.store().overlays().is_empty() && b.base == Value::NIL && b.indirect.is_empty()
            );
            if can_bulk {
                self.apply_plan_bulk(index, &plan)?;
            } else {
                self.apply_plan_stepwise(buffer, index, &plan)?;
            }
        }
        Value::integer(plan.changed as i64).map_err(Fault::Error)
    }
}
