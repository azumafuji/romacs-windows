//! editfns.c `Ftranslate_region_internal` over a multibyte buffer. Plan in
//! batches only when no undo or change hook can observe individual edits.
//! Otherwise read up to the next edit, resuming from the live text and table.
use super::casing::char_offsets;
use super::charset::{character, charset_character};
use super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset, text_count};
use crate::text_access::TextMut;
use romacs_store::{AnchorId, Bias};

const SCAN_CHUNK: usize = 4096;
const STEPWISE_POLL_EDITS: usize = 256;
const MAX_PLAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_PLAN_EDITS: usize = 65_536;

fn check_projected(projected: usize, old_bytes: usize, rep_bytes: usize) -> Result<usize, Fault> {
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

pub(crate) enum TranslationTable {
    Indexed(Vec<u32>),
    Live(Value),
}

fn index_len(chars: usize) -> usize {
    chars.min(crate::lstring::MAX_CHAR as usize + 1)
}

enum TableSource<'a> {
    Indexed(&'a [u32]),
    Bytes(&'a [u8]),
    Multibyte(Value, &'a data::LispString),
    Table(crate::char_table::TableReader<'a>),
}

/// A scalar overwrite is complete. A replacement still needs its own
/// before-change, with the text chosen before those hooks can run.
pub(crate) enum Translation {
    Overwritten(i64),
    Replace { at: i64, old: i64, text: Value },
}

/// Only an equal-width scalar overwrites in place. A sequence match
/// replaces its input even when its result is one character.
#[derive(Clone, Copy)]
enum Replacement<'a> {
    Scalar(u32),
    SequenceChar(u32),
    Vector(&'a [Value]),
}

impl Replacement<'_> {
    fn write(self, out: &mut Vec<u8>) -> Result<(), Fault> {
        match self {
            Self::Scalar(c) | Self::SequenceChar(c) => { encode_char(c, out); }
            Self::Vector(items) => {
                for &v in items { encode_char(character(v)?, out); }
            }
        }
        Ok(())
    }

    fn size(self) -> Result<(usize, usize), Fault> {
        match self {
            Self::Scalar(c) | Self::SequenceChar(c) => Ok((1, char_byte_len(c))),
            Self::Vector(items) => {
                let mut bytes = 0usize;
                for &v in items {
                    let n = char_byte_len(character(v)?);
                    bytes = bytes.checked_add(n).ok_or_else(|| Fault::Error("buffer too large".into()))?;
                }
                Ok((items.len(), bytes))
            }
        }
    }
}

/// Index in the original input and corresponding byte in the buffer.
struct Scan {
    at: usize,
    byte: usize,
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

impl Edit {
    fn new_end(&self) -> usize {
        self.new_start + self.new_len
    }
}

impl Plan {
    fn new(start: usize, buf_bytes: usize) -> Self {
        Self {
            span_start: start,
            span_end: start,
            out_bytes: Vec::new(),
            edits: Vec::new(),
            changed: 0,
            all_in_place: true,
            projected_buf: buf_bytes,
        }
    }

    /// The last edit before point determines its new byte. If this batch
    /// starts at or after point, keep the previous batch's result.
    fn point_after(&self, batch: &[Edit], point: usize) -> Option<usize> {
        let before = batch.partition_point(|e| e.old_start < point);
        let edit = batch[..before].last()?;
        Some(self.span_start + edit.new_end() + point.saturating_sub(edit.old_end))
    }

    /// The store gives us markers in byte order. Walk them and the
    /// edits together, collapsing interior markers to the start.
    fn remap_markers(&self, saved: &mut [(AnchorId, usize, Bias)]) {
        let mut edits = self.edits.iter().filter(|e| !e.in_place).peekable();
        let mut prior = None;
        for (_, at, _) in saved {
            while let Some(edit) = edits.next_if(|e| e.old_start < *at) {
                prior = Some(edit);
            }
            if let Some(edit) = prior {
                *at = self.span_start + if *at < edit.old_end {
                    edit.new_start
                } else {
                    edit.new_end() + (*at - edit.old_end)
                };
            }
        }
    }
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

impl Plan {
    fn push_edit(
        &mut self,
        chars: &[u32],
        (gap_char, at, len): (usize, usize, usize),
        byte_pos: usize,
        rep: Replacement<'_>,
    ) -> Result<usize, Fault> {
        let (rep_chars, new_len) = rep.size()?;
        let old_bytes: usize = chars[at..at + len].iter().map(|&x| char_byte_len(x)).sum();
        let projected = check_projected(self.projected_buf, old_bytes, new_len)?;
        let gap_bytes = if self.edits.is_empty() { 0 } else { byte_pos - self.span_end };
        let extra = gap_bytes.saturating_add(new_len);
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
        rep.write(&mut self.out_bytes)?;
        let in_place = matches!(rep, Replacement::Scalar(_)) && old_bytes == new_len;
        self.all_in_place &= in_place;
        self.edits.push(Edit {
            old_start: byte_pos,
            old_end: byte_pos + old_bytes,
            new_start,
            new_len,
            in_place,
        });
        self.projected_buf = projected;
        self.changed += rep_chars;
        self.span_end = byte_pos + old_bytes;
        Ok(old_bytes)
    }
}

impl Leaf<'_> {
    pub(crate) fn check_translation_table(&mut self, table: Value) -> Result<(), Fault> {
        if self.string_ref(table).is_none() {
            let purpose = self.intern("translation-table");
            if !matches!(self.vm.object_if(table), Some(data::Object::CharTable(t)) if t.purpose() == purpose) {
                return Err(Fault::Error("Not a translation table".into()));
            }
            self.vm.flatten_table(table);
        }
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        if !self.vm.text_at(index).map_err(Fault::Error)?.multibyte() {
            return Err(Fault::Error("Romacs VM translate-region-internal in a unibyte buffer is unsupported".into()));
        }
        Ok(())
    }

    /// Hold a reader only between polls, like the vectors it resolves.
    fn translation_source<'a>(&'a self, table: &'a TranslationTable) -> TableSource<'a> {
        match table {
            TranslationTable::Indexed(s) => TableSource::Indexed(s),
            TranslationTable::Live(t) => match self.vm.object_if(*t) {
                Some(data::Object::String(s) | data::Object::RawString(s)) => {
                    if s.len() != s.bytes().len() { TableSource::Multibyte(*t, s) }
                    else { TableSource::Bytes(s.bytes()) }
                }
                Some(data::Object::Bytes(bytes)) => TableSource::Bytes(bytes),
                _ => TableSource::Table(self.vm.char_table_reader(*t)),
            },
        }
    }

    fn translate_char<'a>(&'a self, table: &TableSource<'_>, input: &[u32])
        -> Result<Option<(usize, Replacement<'a>)>, Fault> {
        self.translate_code(table, input[0], |from| {
            from.len() <= input.len() && from.iter().zip(input).all(|(f, &c)| f.integer_value() == Some(i64::from(c)))
        })
    }

    /// Compare a unibyte table's octet with the input character *before*
    /// `BYTE8_STRING` converts a non-ASCII replacement to a raw byte.
    fn translate_code<'a>(&'a self, table: &TableSource<'_>, code: u32, matches: impl Fn(&[Value]) -> bool)
        -> Result<Option<(usize, Replacement<'a>)>, Fault> {
        let scalar = |n| (n != code).then_some((1, Replacement::Scalar(n)));
        let value = match table {
            TableSource::Indexed(chars) => return Ok(chars.get(code as usize).copied().and_then(scalar)),
            TableSource::Multibyte(t, _) => return Ok(self.string_char(*t, code as usize)?.and_then(scalar)),
            TableSource::Bytes(bytes) => return Ok(bytes.get(code as usize).and_then(|&b| {
                let n = u32::from(b);
                if n == code { return None; }
                let replacement = if n >= 128 { crate::lstring::BYTE8_OFFSET + n } else { n };
                Some((1, Replacement::Scalar(replacement)))
            })),
            TableSource::Table(reader) => reader.get(code).map_err(Fault::Error)?,
        };
        if let Some(n) = charset_character(value) {
            return Ok(scalar(n));
        }
        if let Some(data::Object::Vector(items)) = self.vm.object_if(value) {
            return Ok(Some((1, Replacement::Vector(items))));
        }
        let Some((len, to)) = self.translation_match(value, matches)? else { return Ok(None) };
        let rep = match self.vm.object_if(to) {
            Some(data::Object::Vector(items)) => Replacement::Vector(items),
            _ => Replacement::SequenceChar(character(to)?),
        };
        Ok(Some((len, rep)))
    }

    /// `check_translation`: the first (FROM-VECTOR . TO) matching the input.
    fn translation_match(&self, alist: Value, matches: impl Fn(&[Value]) -> bool) -> Result<Option<(usize, Value)>, Fault> {
        let mut tail = alist;
        let mut walk = crate::tails::TailWalk::new(tail);
        while let Some((entry, rest)) = self.pair(tail) {
            if let Some((from, to)) = self.pair(entry)
                && let Some(data::Object::Vector(from)) = self.vm.object_if(from)
                // A zero-length match would leave the input unchanged forever.
                && !from.is_empty() && matches(from)
            {
                return Ok(Some((from.len(), to)));
            }
            tail = rest;
            if walk.cycle(tail) { return Err(Fault::Circular(alist)); }
        }
        Ok(None)
    }

    fn read_region_chars(
        &mut self,
        index: usize,
        from: usize,
        to: usize,
        count: usize,
    ) -> Result<Vec<u32>, Fault> {
        let mut chars = Vec::with_capacity(count);
        let mut at = from;
        while at < to {
            if at != from {
                self.native_poll()?;
            }
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            let mut cur = text.store_text().cursor();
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
                let (c, w) = cur.char_at(at).ok_or_else(|| Fault::Error("position out of range".into()))?;
                chars.push(c);
                at += w;
                taken += 1;
            }
        }
        Ok(chars)
    }

    /// Before committing the first bounded plan, reject an oversized
    /// result. Leave mapping errors for the normal scan to report after
    /// applying the valid prefix.
    fn check_remaining_size(
        &mut self,
        table: &TranslationTable,
        mut input: &[u32],
        mut projected: usize,
    ) -> Result<(), Fault> {
        while !input.is_empty() {
            let source = self.translation_source(table);
            let mut last_vec: Option<(&[Value], usize)> = None;
            let mut work = 0usize;
            while !input.is_empty() && work < SCAN_CHUNK {
                work += 1;
                let Ok(found) = self.translate_char(&source, input) else { return Ok(()) };
                let Some((len, rep)) = found else {
                    input = &input[1..];
                    continue;
                };
                let rep_bytes = match rep {
                    Replacement::Scalar(c) | Replacement::SequenceChar(c) => char_byte_len(c),
                    Replacement::Vector(items) => {
                        // Resolve every sequence. Only reuse the width of
                        // the identical vector within this borrow of the VM.
                        if let Some((prev, bytes)) = last_vec && std::ptr::eq(prev, items) {
                            bytes
                        } else {
                            work = work.saturating_add(items.len());
                            let Ok((_, bytes)) = rep.size() else { return Ok(()) };
                            last_vec = Some((items, bytes));
                            bytes
                        }
                    }
                };
                let old_bytes = input[..len].iter().map(|&x| char_byte_len(x)).sum();
                projected = check_projected(projected, old_bytes, rep_bytes)?;
                input = &input[len..];
            }
            if !input.is_empty() { self.native_poll()?; }
        }
        Ok(())
    }

    fn plan_chunk(
        &mut self,
        table: &TranslationTable,
        chars: &[u32],
        scan: &mut Scan,
        plan: &mut Plan,
    ) -> Result<(), Fault> {
        let start = scan.at;
        let mut gap_char = start;
        while scan.at < chars.len() {
            if scan.at > start { self.native_poll()?; }
            let limit = (scan.at + SCAN_CHUNK).min(chars.len());
            let source = self.translation_source(table);
            while scan.at < limit {
                let Some((len, rep)) = self.translate_char(&source, &chars[scan.at..])? else {
                    scan.byte += char_byte_len(chars[scan.at]);
                    scan.at += 1;
                    if !plan.edits.is_empty() && scan.byte - plan.span_end >= MAX_PLAN_BYTES {
                        return Ok(());
                    }
                    continue;
                };
                scan.byte += plan.push_edit(chars, (gap_char, scan.at, len), scan.byte, rep)?;
                scan.at += len;
                gap_char = scan.at;
                if plan.out_bytes.len() >= MAX_PLAN_BYTES || plan.edits.len() >= MAX_PLAN_EDITS {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn apply_plan(&mut self, buffer: Value, index: usize, plan: &Plan) -> Result<(), Fault> {
        if plan.edits.is_empty() {
            return Ok(());
        }
        if plan.all_in_place {
            let range = ByteOffset(plan.span_start)..ByteOffset(plan.span_end);
            return self.vm.text_at_mut(index).and_then(|mut t| t.overwrite(range, &plan.out_bytes))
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

    fn apply_plan_bulk(&mut self, index: usize, plan: &Plan) -> Result<(), Fault> {
        let data::Object::Buffer(b) = &self.vm.objects[index] else { unreachable!() };
        let mut markers = b.store().markers().between(plan.span_start, plan.span_end);
        let props = build_spliced_props(b.store(), plan);
        let new_pt = plan.point_after(&plan.edits, b.point.0).unwrap_or(b.point.0);
        plan.remap_markers(&mut markers);
        let mut text = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        text.replace_with_bias(
            ByteOffset(plan.span_start)..ByteOffset(plan.span_end),
            &plan.out_bytes,
            false,
        ).map_err(Fault::Error)?;
        if let Some(runs) = props && let TextMut::Multibyte(b) = &mut text {
            let uninterned = b.has_uninterned_key;
            b.prop_splice(plan.span_start..plan.span_start + plan.out_bytes.len(), runs, uninterned);
        }
        for (id, pos, bias) in markers {
            text.set_marker(id, pos, bias).map_err(Fault::Error)?;
        }
        text.set_point(ByteOffset(new_pt));
        Ok(())
    }

    fn apply_plan_stepwise(&mut self, buffer: Value, index: usize, plan: &Plan) -> Result<(), Fault> {
        let orig_pt = self.vm.text_at(index).map_err(Fault::Error)?.point().0;
        let mut point = orig_pt;
        let mut batches = plan.edits.chunks(STEPWISE_POLL_EDITS).peekable();
        while let Some(batch) = batches.next() {
            let marks = self.vm.family_record(index);
            let edited = self.vm.text_at_mut(index).and_then(|mut text| plan.apply_edits(&mut text, batch));
            self.vm.family_fetch(marks);
            let emptied = edited.map_err(Fault::Error)?;
            self.vm.evaporate_overlays(buffer, &emptied).map_err(Fault::Error)?;
            point = plan.point_after(batch, orig_pt).unwrap_or(point);
            self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(ByteOffset(point));
            if batches.peek().is_some() { self.native_poll()?; }
        }
        Ok(())
    }

    /// Keep a large vector expansion from filling the store, including
    /// when undo or hooks require individual edits. Check each actual
    /// replacement too, since hooks can change the table.
    pub(crate) fn check_translation_size(&mut self, pos: i64, end: i64, table: Value) -> Result<(), Fault> {
        if self.string_ref(table).is_some() || pos == end { return Ok(()); }
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let range = text.accessible_span(pos, end).map_err(Fault::Error)?;
        let projected = text.len_bytes();
        let input = self.read_region_chars(index, range.start.0, range.end.0, char_offsets(pos, end)?.len())?;
        self.check_remaining_size(&TranslationTable::Live(table), &input, projected)
    }

    fn translation_table(&mut self, table: Value) -> Result<TranslationTable, Fault> {
        let Some(s) = self.string_ref(table).filter(|s| s.len() != s.bytes.len()) else {
            return Ok(TranslationTable::Live(table));
        };
        let len = index_len(s.len());
        let mut chars = Vec::new();
        chars.try_reserve_exact(len).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        while chars.len() < len {
            if !chars.is_empty() { self.native_poll()?; }
            let rest = self.string_view_from(table, chars.len())?;
            chars.extend(rest.chars().take(SCAN_CHUNK.min(len - chars.len())));
        }
        Ok(TranslationTable::Indexed(chars))
    }

    /// Find and consume no more than one observable change. A hook may
    /// have edited the remaining input or the table since the last call.
    pub(crate) fn next_translation(
        &mut self, mut pos: i64, end: i64, table: &mut TranslationTable, walked: &mut usize,
    ) -> Result<Option<Translation>, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        while pos < end {
            self.native_poll()?;
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            if !text.multibyte() { return Err(Fault::Error("Buffer is no longer multibyte".into())); }
            let span = text.accessible_span(pos, end).map_err(Fault::Error)?;
            let mut byte = span.start.0;
            let source = self.translation_source(table);
            let mut cur = text.store_text().cursor();
            for _ in 0..SCAN_CHUNK {
                if pos == end { return Ok(None); }
                let (code, width) = cur.char_at(byte).ok_or_else(|| Fault::Error("position out of range".into()))?;
                // Pay for one index only when cursor walks would cost more.
                // Retry this position with a fresh reader after polling.
                if let TableSource::Multibyte(t, s) = source {
                    *walked += s.cursor_distance(CharOffset(code as usize));
                    if *walked > index_len(s.len()) {
                        *table = self.translation_table(t)?;
                        break;
                    }
                }
                let matches = |from: &[Value]| {
                    if text_count(from.len()) > end - pos { return false; }
                    let mut at = byte;
                    let mut cursor = text.store_text().cursor();
                    from.iter().all(|v| cursor.char_at(at).is_some_and(|(c, len)| {
                        at += len;
                        v.integer_value() == Some(i64::from(c))
                    }))
                };
                if let Some((len, rep)) = self.translate_code(&source, code, matches)? {
                    let old = text_count(len);
                    let to = text.byte_of_position(pos + old).map_err(Fault::Error)?;
                    let (_, new_len) = rep.size()?;
                    check_projected(text.len_bytes(), to.0 - byte, new_len)?;
                    let mut bytes = Vec::new();
                    bytes.try_reserve(new_len).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                    rep.write(&mut bytes)?;
                    if matches!(rep, Replacement::Scalar(_)) && width == new_len {
                        self.vm.record_change(index, pos).map_err(Fault::Error)?;
                        self.vm.text_at_mut(index).and_then(|mut t| t.overwrite(ByteOffset(byte)..to, &bytes)).map_err(Fault::Error)?;
                        self.vm.display_state.version += 1;
                        return Ok(Some(Translation::Overwritten(pos)));
                    }
                    return Ok(Some(Translation::Replace { at: pos, old, text: self.make_string(bytes, true) }));
                }
                byte += width;
                pos += 1;
            }
        }
        Ok(None)
    }

    pub(crate) fn translate_bulk(&mut self, lo: i64, hi: i64, table: Value) -> super::super::Out {
        let table = self.translation_table(table)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.vm.buffer_cell();
        let offsets = char_offsets(lo, hi)?;
        let range = self.vm.text_at(index).and_then(|t| t.accessible_span(lo, hi)).map_err(Fault::Error)?;
        let chars = self.read_region_chars(index, range.start.0, range.end.0, offsets.len())?;
        let mut scan = Scan { at: 0, byte: range.start.0 };
        let mut buf_bytes = self.vm.text_at(index).map_err(Fault::Error)?.len_bytes();
        let mut total_changed = 0usize;
        while scan.at < chars.len() {
            let first = scan.at == 0;
            let mut plan = Plan::new(scan.byte, buf_bytes);
            let planned = self.plan_chunk(&table, &chars, &mut scan, &mut plan);
            if first && planned.is_ok() && scan.at < chars.len() {
                self.check_remaining_size(&table, &chars[scan.at..], plan.projected_buf)?;
            }
            self.apply_plan(buffer, index, &plan)?;
            planned?;
            // The unscanned suffix keeps its byte length across the edit.
            scan.byte = plan.projected_buf - (buf_bytes - scan.byte);
            buf_bytes = plan.projected_buf;
            total_changed += plan.changed;
            if scan.at < chars.len() { self.native_poll()?; }
        }
        Value::integer(total_changed).map_err(Fault::Error)
    }
}

impl Plan {
    /// Overlays and indirect buffers observe each length-changing edit.
    /// The preceding edits already occupy their final bytes, so each
    /// edit begins at its offset in the planned output.
    fn apply_edits(&self, text: &mut TextMut<'_>, batch: &[Edit]) -> crate::Result<Vec<romacs_store::overlays::OverlayId>> {
        let mut emptied = Vec::new();
        let mut edits = batch.iter().peekable();
        while let Some(first) = edits.next() {
            let from = ByteOffset(self.span_start + first.new_start);
            if first.in_place {
                let mut last = first;
                while let Some(next) = edits.next_if(|e| e.in_place) {
                    last = next;
                }
                let bytes = &self.out_bytes[first.new_start..last.new_end()];
                text.overwrite(from..ByteOffset(from.0 + bytes.len()), bytes)?;
            } else {
                let to = ByteOffset(from.0 + (first.old_end - first.old_start));
                let bytes = &self.out_bytes[first.new_start..first.new_end()];
                text.replace_with_bias(to..to, bytes, true)?;
                emptied.extend(text.replace_with_bias_emptied(from..to, &[], false)?);
            }
        }
        Ok(emptied)
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, Leaf, Plan};
    use crate::Vm;

    #[test]
    fn translation_consumes_the_original_input_once() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        // A short match, a longer match, deletion and a change of byte width.
        let result = vm.eval_source(r#"
            (insert "ZaabcbacZ")
            (let ((table (make-char-table 'translation-table nil)))
              (set-char-table-range table ?a '(([97 98] . [122 120 121]) ([97] . 65)))
              (set-char-table-range table ?b [])
              (set-char-table-range table ?c ?λ)
              (goto-char 5)
              (and (= 7 (translate-region-internal 9 (copy-marker 2) table))
                   (string= "ZAzxyλAλZ" (buffer-string))
                   (= 6 (point))))"#)?;
        assert!(result.is_t());
        Ok(())
    }

    #[test]
    fn translation_matches_across_a_scan_boundary_with_or_without_overlays() -> crate::Result<()> {
        for with_overlay in [false, true] {
            let mut vm = Vm::new();
            vm.install_lisp_prelude()?;
            vm.eval_source(r#"(insert "Ω" (make-string 4095 ?.) "abzcdλqq")"#)?;
            if with_overlay {
                vm.eval_source("(make-overlay 2 3)")?;
            }
            // The first scan ends between a and b. Point inside the
            // match follows its output, the marker there stays at its start.
            let result = vm.eval_source(r#"
                (goto-char 4098)
                (let ((table (make-char-table 'translation-table nil))
                      (inside (copy-marker 4098))
                      (after (copy-marker 4099 t)))
                  (set-char-table-range table ?a '(([97 98] . [955 120 121])))
                  (set-char-table-range table ?c [])
                  (set-char-table-range table ?d ?D)
                  (set-char-table-range table ?q ?Q)
                  (and (= 6 (translate-region-internal 2 (point-max) table))
                       (string= "λxyzDλQQ" (buffer-substring 4097 (point-max)))
                       (= 4100 (point))
                       (= 4097 (marker-position inside))
                       (= 4100 (marker-position after))))"#)?;
            assert!(result.is_t(), "with overlay: {with_overlay}");
        }
        Ok(())
    }

    #[test]
    fn malformed_translation_rules_cannot_prevent_progress() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        let result = vm.eval_source(r#"
            (insert "a")
            (let ((table (make-char-table 'translation-table nil))
                  (rules (list '([98] . 99))))
              (set-char-table-range table ?a '(([] . 100) ([97] . 98)))
              (setcdr rules rules)
              (set-char-table-range table ?b rules)
              (and (= 1 (translate-region-internal 1 2 table))
                   (string= "b" (buffer-string))
                   (= 1 (translate-region-internal 1 2 table))
                   (string= "c" (buffer-string))
                   (progn
                     (set-char-table-range table ?c rules)
                     (condition-case nil (translate-region-internal 1 2 table)
                       (circular-list t)))))"#)?;
        assert!(result.is_t());
        Ok(())
    }

    #[test]
    fn bounded_plans_apply_the_valid_prefix_before_a_mapping_error() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        // The first plan changes the byte width of every a. The second
        // must find b at its new offset and commit it before reporting c.
        let result = vm.eval_source(r#"
            (insert "Ω" (make-string 65536 ?a) "qbc")
            (let ((table (make-char-table 'translation-table nil)))
              (set-char-table-range table ?a ?λ)
              (set-char-table-range table ?b [120 121])
              (set-char-table-range table ?c [bad])
              (and (condition-case nil
                       (progn (translate-region-internal 2 (point-max) table) nil)
                     (wrong-type-argument t))
                   (string= "λqxyc" (buffer-substring 65537 (point-max)))
                   (= 65542 (point))))"#)?;
        assert!(result.is_t());
        Ok(())
    }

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
