//! character.c's column widths: `CHARACTER_WIDTH` (buffer.h) over
//! `char-width-table`, `tab-width` and `ctl-arrow`, and `char_width`'s
//! display-table glyph sum.
use super::{Fault, Leaf, Value};

/// Characters between two polls.
const POLL: usize = super::quit_poll::POLL_STEPS as usize;

/// disptab.h `DISP_TABLE_EXTRA_SLOTS` (`BOX_DOUBLE_UP_LEFT` + 1).
const DISP_TABLE_EXTRA_SLOTS: usize = 18;

impl Leaf<'_> {
    /// `buffer_display_table` (indent.c): the buffer's `buffer-display-table`,
    /// else `standard-display-table`, when it is a display table.
    pub(super) fn display_table(&mut self) -> std::result::Result<Option<Value>, Fault> {
        use crate::known::Known;
        for name in [Known::BufferDisplayTable, Known::StandardDisplayTable] {
            let symbol = self.known_symbol(name);
            let Some(table) = self.variable_value(symbol)? else { continue };
            let purpose = self.known_symbol(Known::DisplayTable);
            if let Some(crate::data::Object::CharTable(t)) = self.vm.object_if(table)
                && t.purpose() == purpose && t.extras().len() == DISP_TABLE_EXTRA_SLOTS {
                return Ok(Some(table));
            }
        }
        Ok(None)
    }
    /// `GLYPH_CODE_CHAR`: pairs carry a character and a face ID, packed
    /// codes put the face above the character's low 22 bits.
    pub(super) fn glyph_char(&self, glyph: Value) -> Option<u32> {
        let c = match self.pair(glyph) {
            Some((c, face)) => {
                if face.integer_value()? < 0 { return None; }
                c.integer_value().filter(|c| (0..=0x3f_ff_ff).contains(c))?
            }
            None => glyph.integer_value().filter(|&g| g >= 0)? & 0x3f_ff_ff,
        };
        u32::try_from(c).ok()
    }

    /// `char_width`: a display-table vector entry is the sum of its glyphs'
    /// widths (a glyph code's character, or a character).
    fn char_width_in(&self, c: u32, display: Option<Value>, rule: &crate::width_rule::WidthRule) -> std::result::Result<usize, Fault> {
        if let Some(table) = display {
            let entry = self.vm.char_table_get(table, c as usize).map_err(Fault::Error)?;
            if let Some(glyphs) = self.vector_slots(entry) {
                return Ok(glyphs.iter().filter_map(|&glyph| self.glyph_char(glyph))
                    .map(|code| rule.width(code)).sum());
            }
        }
        Ok(rule.width(c))
    }
    pub(crate) fn char_width(&mut self, c: u32) -> super::super::Out {
        let display = self.display_table()?;
        let rule = self.vm.width_rule().map_err(Fault::Error)?;
        Value::integer(self.char_width_in(c, display, &rule)?).map_err(Fault::Error)
    }
    /// `lisp_string_width` over characters FROM..TO. A unibyte string's
    /// characters are its bytes, as GNU reads them.
    pub(crate) fn string_width(&mut self, string: Value, from: usize, to: usize) -> super::super::Out {
        if from < to {
            let composition = self.intern("composition");
            let end = Value::integer(to).map_err(Fault::Error)?;
            let start = Value::integer(from).map_err(Fault::Error)?;
            if self.vm.property_textget(string, crate::coordinates::text_count(from), composition)? != Value::NIL
                || self.vm.next_single_property_change_values(start, composition, string, end)? != end {
                return Err(Fault::Error("string-width of composed text (the `composition' property) is not implemented".into()));
            }
        }
        self.uncomposed_width(string, from, to)
    }
    /// `string_width` with any `composition` property left unread: the
    /// characters' own widths, as the display draws composed text.
    pub(crate) fn uncomposed_width(&mut self, string: Value, from: usize, to: usize) -> super::super::Out {
        let whole = self.vm.str_view(string).expect("string-width takes a string");
        // GNU's `multibyte': fewer characters than bytes, a string holding a
        // character beyond ASCII, the only kind find_automatic_composition reads.
        let multibyte = whole.multibyte && whole.chars < whole.bytes.len();
        let display = self.display_table()?;
        let rule = self.vm.width_rule().map_err(Fault::Error)?;
        let compositions = if multibyte && from < to { self.composition_table()? } else { None };
        // FROM..TO and the PREV-CHARS a rule looks ahead (3), decoded once.
        let mut text = self.characters(string, from, to - from + 3)?;
        let (mut width, mut i) = (0usize, 0);
        let mut next_poll = POLL;
        while from + i < to {
            if i >= next_poll {
                next_poll = i + POLL;
                self.native_poll()?;
            }
            if let Some(table) = compositions
                && let Some((end, emoji)) = self.composition_at(table, string, &text, from, i)? {
                // compose-gstring-and-emoji-for-terminal: two columns; another
                // function's run keeps its characters' widths, as
                // compose-gstring-for-terminal leaves them.
                if !emoji && end > text.len() {
                    let more = self.characters(string, from + text.len(), end - text.len())?;
                    text.extend(more);
                }
                width += if emoji { 2 } else {
                    let mut sum = 0;
                    for &(c, _) in &text[i..end] { sum += self.char_width_in(c, display, &rule)?; }
                    sum
                };
                i = end;
                continue;
            }
            width += self.char_width_in(text[i].0, display, &rule)?;
            i += 1;
        }
        Value::integer(width).map_err(Fault::Error)
    }
    /// Up to COUNT characters of STRING from character FROM, each with the
    /// byte it starts at; a unibyte string's characters are its bytes.
    /// Polled: a C-g quits it before the width is summed.
    fn characters(&mut self, string: Value, from: usize, count: usize) -> std::result::Result<Vec<(u32, usize)>, Fault> {
        if let Some(out) = self.characters_until(string, from, count, true) { return Ok(out); }
        self.native_poll()?;
        self.characters_until(string, from, count, false)
            .ok_or_else(|| Fault::Error("String scan stopped without a quit probe".into()))
    }
    fn characters_until(&self, string: Value, from: usize, count: usize, stop: bool) -> Option<Vec<(u32, usize)>> {
        let total = self.vm.str_view(string).expect("string-width takes a string").bytes.len();
        let view = self.vm.str_view_from(string, from).expect("string-width takes a string");
        let mut at = total - view.bytes.len();
        let mut out = Vec::with_capacity(count.min(view.chars));
        let mut bytes = view.bytes;
        // A chunk at a time, the probe asked between chunks.
        while out.len() < count && !bytes.is_empty() {
            if !out.is_empty() && stop && self.vm.native_stop_due() { return None; }
            let chunk = count.min(out.len() + POLL);
            while out.len() < chunk && !bytes.is_empty() {
                let (code, length) = if view.multibyte { crate::lstring::string_char(bytes) } else { (u32::from(bytes[0]), 1) };
                out.push((code, at));
                at += length;
                bytes = &bytes[length..];
            }
        }
        Some(out)
    }
    /// `composition-function-table`, when it is a char-table.
    pub(super) fn composition_table(&mut self) -> std::result::Result<Option<Value>, Fault> {
        let symbol = self.intern("composition-function-table");
        let Some(table) = self.variable_value(symbol)? else { return Ok(None) };
        Ok(matches!(self.vm.object_if(table), Some(crate::data::Object::CharTable(_))).then_some(table))
    }
    /// `find_automatic_composition` at character FROM+START of STRING, whose
    /// characters from FROM are TEXT (a composition may end past TEXT and the
    /// width's TO): the first rule of TABLE for the character PREV-CHARS after
    /// START, its PREV-CHARS that, whose regexp matches at START (nil: that
    /// character alone) with a positive length. Its end, from FROM, and
    /// whether its function is `compose-gstring-and-emoji`.
    fn composition_at(&mut self, table: Value, string: Value, text: &[(u32, usize)], from: usize, start: usize)
        -> std::result::Result<Option<(usize, bool)>, Fault> {
        for k in 0..=3usize.min(text.len() - 1 - start) {
            let mut rules = self.vm.char_table_get(table, text[start + k].0 as usize).map_err(Fault::Error)?;
            while let Some((item, rest)) = self.pair(rules) {
                rules = rest;
                let Some(&[pattern, previous, function]) = self.vector_slots(item) else { continue };
                if previous.index_value() != Some(k) { continue; }
                let end = if pattern == Value::NIL { Some(start + 1) } else if self.is_readable_string(pattern) {
                    self.vm.string_looking_at(string, pattern, from + start, text[start].1)?
                        .map(|end| end - from).filter(|&end| end > start)
                } else { None };
                if let Some(end) = end {
                    let emoji = self.obarray_lookup("compose-gstring-and-emoji");
                    return Ok(Some((end, emoji == Some(function))));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{Leaf, Value};
    use crate::prim::leaf::display_elements::{Method, Shape, Source, View};

    /// Looking up the emoji function must not create it. Only the interned
    /// function makes a matching composition two columns wide.
    #[test]
    fn width_observes_emoji_function_identity_without_interning_it() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let source = r#"(let ((name "compose-gstring-and-emoji")
                             (composition-function-table (make-char-table nil)))
          (list (intern-soft name)
                (string-width "é")
                (intern-soft name)
                (progn (aset composition-function-table ?é (list (vector nil 0 (make-symbol name))))
                       (string-width "é"))
                (intern-soft name)
                (progn (aset composition-function-table ?é (list (vector nil 0 (intern name))))
                       (string-width "é"))))"#;
        let widths = vm.eval_source_raw(source)?;
        assert_eq!(vm.display(widths)?, "(nil 1 nil 1 nil 2)");
        Ok(())
    }

    #[test]
    fn display_table_glyphs_are_decoded_for_columns_and_display() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let widths = vm.eval_source_raw(r#"(progn
            (put 'display-table 'char-table-extra-slots 18)
            (setq buffer-display-table (make-char-table 'display-table nil))
            (aset buffer-display-table 88 [#x400041 (66 . 0) -1 (100 . -1)])
            (insert "X")
            (list (char-width 88) (string-width "X")))"#)?;
        // Invalid glyphs contribute no width. Display substitutes a space for each.
        assert_eq!(vm.display(widths)?, "(2 2)");
        let mut leaf = Leaf::new(&mut vm);
        let view = View {
            window: Value::NIL, buffer: leaf.current_buffer().map_err(|_| "current buffer")?,
            begv: 1, zv: 2, column: 1, box_width: 80, left_margin: 0, right_margin: 0, lnum: 0,
        };
        let mut source = Source::new(&mut leaf, view, 1).map_err(|_| "display source")?;
        for (index, code) in [65, 66, 32, 32].into_iter().enumerate() {
            let item = source.slot(index).map_err(|_| "display slot")?.elem.ok_or("missing glyph")?;
            assert_eq!(item.method, Method::Vector);
            assert_eq!(item.shape, Shape::Glyph(code));
        }
        Ok(())
    }
}
