//! editfns.c `Ftranslate_region_internal` over a multibyte buffer. Like the
//! other text primitives it runs no change hooks and records no undo
//! (ledger/divergences VM2-EDIT-HOOKS1).
use super::casing::char_offsets;
use super::charset::{character, charset_character};
use super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::text_access::TextMut;
use romacs_store::{AnchorId, Bias};
use std::ops::Range;

const SCAN_CHUNK: usize = 4096;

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

enum TranslationTable {
    String(Vec<u32>),
    CharTable(Value),
}

enum TableSource<'a> {
    String(&'a [u32]),
    Table(crate::char_table::TableReader<'a>),
}

/// Only an equal-width scalar overwrites in place. A sequence match
/// replaces its input even when its result is one character.
#[derive(Clone, Copy)]
enum Replacement<'a> {
    Scalar(u32),
    SequenceChar(u32),
    Vector(&'a [Value]),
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

impl Edit {
    fn new_end(&self) -> usize {
        self.new_start + self.new_len
    }
}

impl Plan {
    /// Point inside a replacement follows its last byte. The gap after
    /// the last edit before point keeps its original length.
    fn map_point_byte(&self, point: usize) -> usize {
        let before = self.edits.partition_point(|e| e.old_start < point);
        let Some(edit) = self.edits[..before].last() else { return point };
        self.span_start + edit.new_end() + point.saturating_sub(edit.old_end)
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
            Replacement::Scalar(c) | Replacement::SequenceChar(c) => {
                encode_char(c, &mut self.out_bytes);
                1
            }
            Replacement::Vector(items) => {
                for &v in items {
                    encode_char(character(v)?, &mut self.out_bytes);
                }
                items.len()
            }
        };
        let new_len = self.out_bytes.len() - new_start;
        let in_place = matches!(rep, Replacement::Scalar(_)) && old_bytes == new_len;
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
    fn translation_table(&mut self, table: Value) -> Result<TranslationTable, Fault> {
        if let Some(view) = self.string_ref(table) {
            // A unibyte table's non-ASCII bytes are raw bytes (BYTE8_STRING).
            let raw = !view.is_multibyte();
            let codes = view.chars().map(|c| if raw && c >= 128 { crate::lstring::BYTE8_OFFSET + c } else { c });
            return Ok(TranslationTable::String(codes.collect()));
        }
        let purpose = self.intern("translation-table");
        if matches!(self.vm.object_if(table), Some(data::Object::CharTable(t)) if t.purpose() == purpose) {
            self.vm.flatten_table(table);
            Ok(TranslationTable::CharTable(table))
        } else {
            Err(Fault::Error("Not a translation table".into()))
        }
    }

    /// The length of INPUT's matching prefix and the text to replace it with.
    fn translate_char<'a>(&'a self, table: &TableSource<'_>, input: &[u32])
        -> Result<Option<(usize, Replacement<'a>)>, Fault> {
        let code = input[0];
        let scalar = |n| (n != code).then_some((1, Replacement::Scalar(n)));
        let value = match table {
            TableSource::String(chars) => return Ok(chars.get(code as usize).copied().and_then(scalar)),
            TableSource::Table(reader) => reader.get(code).map_err(Fault::Error)?,
        };
        if let Some(n) = charset_character(value) {
            return Ok(scalar(n));
        }
        if let Some(data::Object::Vector(items)) = self.vm.object_if(value) {
            return Ok(Some((1, Replacement::Vector(items))));
        }
        let Some((len, to)) = self.translation_match(value, input)? else { return Ok(None) };
        let rep = match self.vm.object_if(to) {
            Some(data::Object::Vector(items)) => Replacement::Vector(items),
            _ => Replacement::SequenceChar(character(to)?),
        };
        Ok(Some((len, rep)))
    }

    /// `check_translation`: the first (FROM-VECTOR . TO) matching INPUT.
    fn translation_match(&self, alist: Value, input: &[u32]) -> Result<Option<(usize, Value)>, Fault> {
        let mut tail = alist;
        let mut walk = crate::annotations::TailWalk::new(tail);
        while let Some((entry, rest)) = self.pair(tail) {
            if let Some((from, to)) = self.pair(entry)
                && let Some(data::Object::Vector(from)) = self.vm.object_if(from)
                // A zero-length match would leave the input unchanged forever.
                && !from.is_empty() && from.len() <= input.len()
                && from.iter().zip(input).all(|(f, &c)| f.integer_value() == Some(i64::from(c)))
            {
                return Ok(Some((from.len(), to)));
            }
            tail = rest;
            if walk.cycle(tail) { return Err(Fault::Circular(alist)); }
        }
        Ok(None)
    }

    /// `modify_text` and the input to translate, after the write claim.
    fn prepare_translation(&mut self, buffer: Value, index: usize, span: &Range<usize>) -> Result<Range<ByteOffset>, Fault> {
        if !self.vm.text_at(index).map_err(Fault::Error)?.multibyte() {
            return Err(Fault::Error("VM2 translate-region-internal in a unibyte buffer is unsupported".into()));
        }
        self.vm.claim_write(index, "text")?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let from = text.byte_of_char(CharOffset(span.start)).map_err(Fault::Error)?;
        let to = text.byte_of_char(CharOffset(span.end)).map_err(Fault::Error)?;
        // An empty region is checked as an insertion point.
        self.vm.check_text_property_edit(buffer, from..to)?;
        if from == to {
            let inhibit = self.intern("inhibit-read-only");
            let inhibit = self.variable_value(inhibit)?.unwrap_or(Value::NIL);
            self.check_insertion_read_only(from, inhibit)?;
        }
        // The region counts as modified whatever changes.
        let mut text = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        text.state_mut().modification.changed(span.len(), true);
        Ok(from..to)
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

    fn plan_translation(
        &mut self,
        table: &TranslationTable,
        chars: &[u32],
        base_byte: usize,
    ) -> Result<Plan, Fault> {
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
            // The table reader and any borrowed replacement vectors
            // live only until the next poll.
            let source = match table {
                TranslationTable::String(s) => TableSource::String(s),
                TranslationTable::CharTable(t) => TableSource::Table(self.vm.char_table_reader(*t)),
            };
            while at < limit {
                let Some((len, rep)) = self.translate_char(&source, &chars[at..])? else {
                    byte_pos += char_byte_len(chars[at]);
                    at += 1;
                    continue;
                };
                byte_pos += plan.push_edit(chars, (gap_char, at, len), byte_pos, rep)?;
                at += len;
                gap_char = at;
            }
        }
        Ok(plan)
    }

    fn apply_plan_bulk(&mut self, index: usize, plan: &Plan) -> Result<(), Fault> {
        let data::Object::Buffer(b) = &self.vm.objects[index] else { unreachable!() };
        let mut markers = b.store().markers().between(plan.span_start, plan.span_end);
        let props = build_spliced_props(b.store(), plan);
        let new_pt = plan.map_point_byte(b.point.0);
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
        let new_pt = plan.map_point_byte(orig_pt);
        let marks = self.vm.family_record(index);
        let edited = self.vm.text_at_mut(index).and_then(|mut text| plan.apply_edits(&mut text));
        self.vm.family_fetch(marks);
        let emptied = edited.map_err(Fault::Error)?;
        self.vm.evaporate_overlays(buffer, &emptied).map_err(Fault::Error)?;
        self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(ByteOffset(new_pt));
        Ok(())
    }

    pub fn translate_region_internal(&mut self, start: Value, end: Value, table: Value) -> super::super::Out {
        let (lo, hi) = self.validate_region(start, end)?;
        let table = self.translation_table(table)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.vm.buffer_cell();
        let span = char_offsets(lo, hi)?;
        let range = self.prepare_translation(buffer, index, &span)?;
        let chars = self.read_region_chars(index, range.start.0, range.end.0, span.len())?;
        let plan = self.plan_translation(&table, &chars, range.start.0)?;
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
        Value::integer(plan.changed).map_err(Fault::Error)
    }
}

impl Plan {
    /// Overlays and indirect buffers observe each length-changing edit.
    /// The preceding edits already occupy their final bytes, so each
    /// edit begins at its offset in the planned output.
    fn apply_edits(&self, text: &mut TextMut<'_>) -> crate::Result<Vec<romacs_store::overlays::OverlayId>> {
        let mut emptied = Vec::new();
        let mut edits = self.edits.iter().peekable();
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
}
