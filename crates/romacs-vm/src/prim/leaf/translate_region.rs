//! editfns.c `Ftranslate_region_internal` over a multibyte buffer. Like the
//! other text primitives it runs no change hooks and records no undo
//! (ledger/divergences VM2-EDIT-HOOKS1).
use super::casing::char_offsets;
use super::charset::{character, charset_character};
use super::{Fault, Leaf, Value, data};
use crate::coordinates::CharOffset;
use std::ops::Range;

enum TranslationTable {
    String(Vec<u32>),
    CharTable(Value),
}

/// GNU overwrites an equal-width scalar in place. A vector or sequence
/// always goes through `replace_range`, even for one character.
enum Replacement {
    Scalar(u32),
    Sequence { bytes: data::StrBytes, chars: usize },
}

impl Replacement {
    fn sequence(values: &[Value]) -> Result<Self, Fault> {
        let mut bytes = data::StrBytes::with_capacity(values.len());
        for &value in values {
            let mut encoded = [0; 5];
            let n = crate::lstring::char_string(character(value)?, &mut encoded);
            bytes.extend_from_slice(&encoded[..n]);
        }
        Ok(Self::Sequence { bytes, chars: values.len() })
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
            Ok(TranslationTable::CharTable(table))
        } else {
            Err(Fault::Error("Not a translation table".into()))
        }
    }

    /// The length of INPUT's matching prefix and the text to replace it with.
    fn translate_char(&self, table: &TranslationTable, input: &[u32]) -> Result<Option<(usize, Replacement)>, Fault> {
        let code = input[0];
        let scalar = |n| (n != code).then_some((1, Replacement::Scalar(n)));
        let value = match table {
            TranslationTable::String(chars) => return Ok(chars.get(code as usize).copied().and_then(scalar)),
            TranslationTable::CharTable(table) => self.char_table_element(*table, code as usize)?,
        };
        if let Some(n) = charset_character(value) {
            return Ok(scalar(n));
        }
        if let Some(data::Object::Vector(items)) = self.vm.object_if(value) {
            return Ok(Some((1, Replacement::sequence(items)?)));
        }
        let Some((len, to)) = self.translation_match(value, input)? else { return Ok(None) };
        let items = match self.vm.object_if(to) {
            Some(data::Object::Vector(items)) => items.as_slice(),
            _ => std::slice::from_ref(&to),
        };
        Ok(Some((len, Replacement::sequence(items)?)))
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
    fn prepare_translation(&mut self, buffer: Value, index: usize, span: Range<usize>) -> Result<Vec<u32>, Fault> {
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
        text.read().char_codes(from..to).map_err(Fault::Error)
    }

    pub fn translate_region_internal(&mut self, start: Value, end: Value, table: Value) -> super::super::Out {
        let (lo, hi) = self.validate_region(start, end)?;
        let table = self.translation_table(table)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.vm.buffer_cell();
        let span = char_offsets(lo, hi)?;
        let (mut at, mut changed) = (span.start, 0usize);
        let chars = self.prepare_translation(buffer, index, span)?;
        // The replacement is never translated again. Only advance through
        // the original input, keeping AT in the changing buffer.
        let mut input = chars.as_slice();
        let mut steps = super::quit_poll::Steps::default();
        while !input.is_empty() {
            if steps.tick() { self.native_poll()?; }
            let Some((len, replacement)) = self.translate_char(&table, input)? else {
                at += 1;
                input = &input[1..];
                continue;
            };
            let written = self.apply_translation_edit(buffer, index, at..at + len, &replacement)?;
            input = &input[len..];
            changed += written;
            at += written;
        }
        Value::integer(changed).map_err(Fault::Error)
    }

    fn apply_translation_edit(&mut self, buffer: Value, index: usize, span: Range<usize>, replacement: &Replacement)
        -> Result<usize, Fault> {
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let from = text.byte_of_char(CharOffset(span.start)).map_err(Fault::Error)?;
        let to = text.byte_of_char(CharOffset(span.end)).map_err(Fault::Error)?;
        let mut encoded = [0; 5];
        let (bytes, chars) = match replacement {
            Replacement::Scalar(c) => {
                let n = crate::lstring::char_string(*c, &mut encoded);
                if n == to.0 - from.0 {
                    self.vm.text_at_mut(index).and_then(|mut t| t.overwrite(from..to, &encoded[..n])).map_err(Fault::Error)?;
                    return Ok(1);
                }
                (&encoded[..n], 1)
            }
            Replacement::Sequence { bytes, chars } => (&bytes[..], *chars),
        };
        // replace_range: markers at or after the old end follow the
        // new text, markers inside collapse to its start, and point
        // inside or at the old end ends up after it.
        let pt = text.char_of_byte(text.point()).map_err(Fault::Error)?.0;
        let marks = self.vm.family_record(index);
        let edited = self.vm.text_at_mut(index).and_then(|mut t| {
            t.replace_with_bias(to..to, bytes, true)?;
            t.replace_with_bias_emptied(from..to, &[], false)
        });
        self.vm.family_fetch(marks);
        let emptied = edited.map_err(Fault::Error)?;
        self.vm.evaporate_overlays(buffer, &emptied).map_err(Fault::Error)?;
        let new_pt = if pt >= span.end { pt - span.len() + chars } else if pt > span.start { span.start + chars } else { pt };
        let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        let byte = target.read().byte_of_char(CharOffset(new_pt)).map_err(Fault::Error)?;
        target.set_point(byte);
        Ok(chars)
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
