//! Glyphs delivered for buffer characters, display strings and ellipses.
use super::{Elem, Fault, Glyphless, Leaf, Look, Method, NoBreak, Object, Origin, R, Shape, Source, Value};
use crate::coordinates::{ByteOffset, text_count};
use unicode_general_category::{GeneralCategory as Category, get_general_category};

/// printablep (character.c): not a control, surrogate or unassigned
/// character. Codes beyond Unicode have no category.
fn printable(category: Option<Category>) -> bool {
    category.is_some_and(|k| !matches!(k, Category::Control | Category::Surrogate | Category::Unassigned))
}

impl Source<'_, '_> {
    /// `setup_for_ellipsis`: the display table's ellipsis vector, else `...`.
    pub(super) fn ellipsis(&mut self, origin: Origin) {
        if let Some(vector) = self.extra(4).filter(|v| self.leaf.is_vector(*v)) {
            self.leaf.vm.note_read(vector);
            for code in self.leaf.vector_values(vector).unwrap_or_default() {
                let face = self.glyph_face(code).unwrap_or(Value::NIL);
                self.vector_glyph(origin, self.glyph_char(code).unwrap_or(0x20), None, Some(face));
            }
        } else {
            for _ in 0..3 {
                self.vector_glyph(origin, 0x2e, None, Some(Value::NIL));
            }
        }
    }

    fn extra(&self, slot: usize) -> Option<Value> {
        match self.leaf.vm.object_if(self.look.display_table?) {
            Some(Object::CharTable(t)) => t.extras().get(slot).copied(),
            _ => None,
        }
    }

    /// `GLYPH_CODE_CHAR`: pairs carry a character and a face ID, packed
    /// codes put the face above the character's low 22 bits.
    fn glyph_char(&self, glyph: Value) -> Option<u32> {
        let c = match self.leaf.pair(glyph) {
            Some((c, face)) => {
                if face.integer_value()? < 0 { return None; }
                c.integer_value().filter(|c| (0..=0x3f_ff_ff).contains(c))?
            }
            None => glyph.integer_value().filter(|&g| g >= 0)? & 0x3f_ff_ff,
        };
        u32::try_from(c).ok()
    }

    fn table_glyph(&self, slot: usize) -> Option<u32> {
        self.glyph_char(self.extra(slot)?)
    }

    /// `GLYPH_CODE_FACE`: the face a glyph code names by `face-id`, if any.
    fn glyph_face(&mut self, glyph: Value) -> Option<Value> {
        let id = match self.leaf.pair(glyph) { Some((_, face)) => face.integer_value(), None => glyph.integer_value().map(|g| g >> 22) };
        id.filter(|&id| id > 0).map(|id| self.leaf.face_named_by_id(id))
    }

    fn vector_glyph(&mut self, origin: Origin, c: u32, face: Option<Value>, ellipsis: Option<Value>) {
        let whitespace = origin.whitespace_under || matches!(c, 0x20 | 0x09);
        self.emit(Elem { whitespace, ellipsis, face, ..origin.element(Shape::Glyph(c), Method::Vector) });
    }

    /// `get_next_display_element`: a display table entry precedes the
    /// composition, glyphless, escape and plain-character cases.
    pub(super) fn character(&mut self, c: u32, origin: Origin) -> R<()> {
        if let Some(table) = self.look.display_table {
            let entry = self.leaf.vm.char_table_get(table, c as usize).map_err(Fault::Error)?;
            if let Ok(items) = self.leaf.vector_values(entry) {
                self.leaf.vm.note_read(entry);
                for code in items {
                    let face = self.glyph_face(code);
                    self.vector_glyph(origin, self.glyph_char(code).unwrap_or(0x20), face, None);
                }
                return Ok(());
            }
        }
        let plain = if origin.string == Value::NIL { Method::Buffer } else { Method::String };
        if self.joins_sequence(c, origin) {
            self.emit(origin.element(Shape::Glyph(c), plain));
        } else if let Some((width, how)) = self.glyphless(c)? {
            if let Some(how) = how.filter(|_| width > 0) {
                self.emit(origin.element(Shape::Glyphless { width, c, how }, plain));
            }
        } else if let Some((glyphs, face)) = self.escape(c) {
            for g in glyphs { self.vector_glyph(origin, g, Some(face), None); }
        } else {
            let whitespace = matches!(c, 0x20 | 0x09) || origin.whitespace_under;
            self.emit(Elem { whitespace, ..origin.element(Shape::Glyph(c), plain) });
        }
        Ok(())
    }

    /// Control sequences and escapes show in their display table slot's
    /// face or `escape-glyph`. No-break characters can have their own face.
    fn escape(&mut self, c: u32) -> Option<(Vec<u32>, Value)> {
        let control = (c < 0x20 && c != 0x0a && c != 0x09) || c == 0x7f;
        let category = char::from_u32(c).map(get_general_category);
        let nobreak = c >= 0x80 && self.look.nobreak != NoBreak::Literal;
        let space = nobreak && category == Some(Category::SpaceSeparator);
        let hyphen = nobreak && matches!(c, 0xad | 0x2010 | 0x2011);
        let slot_face = |source: &mut Self, slot| {
            let glyph = source.extra(slot).unwrap_or(Value::NIL);
            source.glyph_face(glyph).unwrap_or(source.syms.escape_glyph)
        };
        if control && self.look.ctl_arrow {
            return Some((vec![self.table_glyph(3).unwrap_or(0x5e), c ^ 0x40], slot_face(self, 3)));
        }
        if space || hyphen {
            let ascii = if space { 0x20 } else { 0x2d };
            let face = if space { self.syms.nobreak_space } else { self.syms.nobreak_hyphen };
            return Some(match self.look.nobreak {
                NoBreak::Highlight => (vec![c], face),
                NoBreak::Ascii => (vec![ascii], face),
                _ => (vec![self.table_glyph(2).unwrap_or(0x5c), ascii], slot_face(self, 2)),
            });
        }
        let raw = romacs_regex::emacs_char::char_byte8_p(c);
        if control || (c >= 0x80 && (raw || !printable(category))) {
            let code = if raw { c & 0xff } else { c };
            let digits = if self.look.raw_hex { format!("x{code:02x}") } else { format!("{code:03o}") };
            let escape = self.table_glyph(2).unwrap_or(0x5c);
            return Some((std::iter::once(escape).chain(digits.bytes().map(u32::from)).collect(), slot_face(self, 2)));
        }
        None
    }

    /// A joiner belongs to the preceding character of the same object.
    /// A ZWJ in the buffer must also join a following character.
    fn joins_sequence(&self, c: u32, origin: Origin) -> bool {
        use romacs_layout_input::cluster::{is_composition_joiner, joins};
        let Some(joiner) = char::from_u32(c).filter(|&j| is_composition_joiner(j)) else { return false };
        let Some(prev) = self.slots.last().and_then(|s| s.elem) else { return false };
        let Shape::Glyph(c) = prev.shape else { return false };
        if prev.object != origin.string || prev.ellipsis.is_some() || !char::from_u32(c).is_some_and(|p| joins(p, joiner)) {
            return false;
        }
        joiner != '\u{200D}' || origin.string != Value::NIL
            || self.next < self.view.zv && char::from_u32(self.char_at(self.byte)).is_some_and(|next| joins(joiner, next))
    }

    /// `lookup_glyphless_char_display` and term.c `produce_glyphless_glyph`:
    /// the columns a glyphless character takes and how it shows, 0 (and
    /// no look) for `zero-width`, or None when C displays normally.
    pub(super) fn glyphless(&mut self, c: u32) -> R<Option<(i64, Option<Glyphless>)>> {
        let table = self.look.glyphless;
        let has_extra = matches!(self.leaf.vm.object_if(table), Some(Object::CharTable(t)) if !t.extras().is_empty());
        if !has_extra { return Ok(None); }
        let mut method = self.leaf.vm.char_table_get(table, c as usize).map_err(Fault::Error)?;
        // (GRAPHICAL . TEXT): a window-system frame's.
        if let Some((graphical, _)) = self.leaf.pair(method) { method = graphical; }
        let s = self.syms;
        Ok(if method == Value::NIL { None }
            else if method == s.zero_width { Some((0, None)) }
            else if method == s.thin_space { Some((1, Some(Glyphless::ThinSpace))) }
            else if method == s.empty_box { Some((i64::try_from(self.rule.width(c)).unwrap_or(4).clamp(1, 4) + 2, Some(Glyphless::EmptyBox))) }
            else if method == s.hex_code { Some((if c < 0x10000 { 6 } else { 8 }, Some(Glyphless::HexCode))) }
            else if let Some(view) = self.leaf.vm.str_view(method) {
                let width = if view.chars == 1 { 1 } else { text_count(view.bytes().iter().take_while(|b| b.is_ascii()).take(6).count()) + 2 };
                Some((width, Some(Glyphless::Acronym(method))))
            } else { None })
    }
}

impl Leaf<'_> {
    /// Whether the current buffer's bytes FROM..TO hold a character GNU's
    /// iterator shows as other glyphs than itself (`get_next_display_element`):
    /// a control or escape sequence, a raw byte, a no-break character, a
    /// glyphless character; or whether a display table maps characters or
    /// sets the escape or control glyph.
    pub(crate) fn text_shows_glyphs(&mut self, from: usize, to: usize) -> R<bool> {
        let look = Look::new(self)?;
        if let Some(table) = look.display_table
            && let Some(Object::CharTable(t)) = self.vm.object_if(table)
            && (t.parent() != Value::NIL || !t.all_nil() || t.extras().get(2..4).is_some_and(|s| s.iter().any(|&v| v != Value::NIL))) {
            return Ok(true);
        }
        let glyphless = match self.vm.object_if(look.glyphless) { Some(Object::CharTable(t)) if !t.extras().is_empty() => Some(look.glyphless), _ => None };
        let Ok(b) = self.vm.shown_text(self.vm.buffer_cell()) else { return Ok(false) };
        let len = b.len_bytes();
        let text = b.slice(ByteOffset(from.min(len))..ByteOffset(to.min(len))).map_err(Fault::Error)?;
        let mut special = vec![];
        for (at, ch) in text.char_indices() {
            let c = ch as u32;
            if (0x20..0x7f).contains(&c) || c == 0x0a || c == 0x09 { continue; }
            if c < 0x20 || c == 0x7f || b.is_raw_at(from + at) { return Ok(true); }
            special.push(c);
        }
        for c in special {
            let category = char::from_u32(c).map(get_general_category);
            let nobreak = look.nobreak != NoBreak::Literal
                && (category == Some(Category::SpaceSeparator) || matches!(c, 0xad | 0x2010 | 0x2011));
            if nobreak || (0x80..0xa0).contains(&c) || !printable(category) { return Ok(true); }
            if let Some(table) = glyphless && self.vm.char_table_get(table, c as usize).map_err(Fault::Error)? != Value::NIL { return Ok(true); }
        }
        Ok(false)
    }
}
