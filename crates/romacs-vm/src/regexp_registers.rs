//! Match registers, Lisp match data and string or buffer slices.
use super::{Fault, SearchResult, register};
use crate::{HashSet, Value, Vm, annotations, coordinates::{ByteOffset, CharOffset}, data::Object, prim};
use romacs_regex::MatchRegisters;

/// `set-match-data` can store a negative end in a native register.
/// Recover the signed Lisp position before arithmetic or clipping.
pub(crate) fn register_position(register: usize) -> i64 {
    (register as u64).cast_signed()
}

/// A match position is signed even where an error reports it verbatim.
pub(crate) fn register_value(word: usize) -> crate::Result<Value> {
    Value::integer(register_position(word))
}

fn position_word(position: i64) -> usize {
    let bits = position.cast_unsigned();
    // On a narrow host each register carries one native word.
    usize::try_from(bits).unwrap_or_else(|_| crate::repr::low_word(bits) as usize)
}

impl Vm {
    /// search.c `update_search_regs`: OLDSTART..OLDEND became OLDSTART..NEWEND.
    /// Registers inside the old text go to OLDSTART, those after it shift
    /// with it, whatever the last match searched. A start at OLDSTART stays
    /// and an end at OLDEND moves, so a group the change touches encloses
    /// the new text (an empty change is an insertion at both).
    pub(crate) fn regexp_update_search_regs(&mut self, oldstart: i64, oldend: i64, newend: i64) {
        let change = newend - oldend;
        let start_moved = |at: i64| if at <= oldstart { at } else if at >= oldend { at + change } else { oldstart };
        let end_moved = |at: i64| if at >= oldend { at + change } else if at > oldstart { oldstart } else { at };
        for (start, end) in self.mutator.regexp.groups.iter_mut().flatten() {
            *start = position_word(start_moved(register_position(*start)));
            *end = position_word(end_moved(register_position(*end)));
        }
    }

    pub(crate) fn regexp_translate_match_data(&mut self, delta: i64) {
        if self.mutator.regexp.succeeded {
            for (start, end) in self.mutator.regexp.groups.iter_mut().flatten() {
                // set-match-data retains signed offsets in usize slots. Recover
                // their signed meaning before adding, including negative ends.
                *start = position_word(register_position(*start).wrapping_add(delta).max(0));
                *end = position_word(register_position(*end).wrapping_add(delta).max(0));
            }
        }
    }

    pub(crate) fn regexp_set_match_data(&mut self, list: Value, reseat: Value) -> std::result::Result<Value, prim::Fault> {
        use prim::Fault;
        if list != Value::NIL && list.tag() != 3 {
            return Err(Fault::Wrong("listp", list));
        }
        let buffer_slot = self.names["#:vm2-match-buffer"];
        self.set_var(buffer_slot, Value::NIL);
        // GNU validates the complete proper list before updating registers.
        // Only Rust memory is allocated below: retained cells cannot move.
        let mut cells = Vec::new();
        let mut tail = list;
        let mut seen = HashSet::default();
        while tail.tag() == 3 {
            if !seen.insert(tail.0) { return Err(Fault::Circular(list)); }
            let (value, next) = self.cons_pair(tail).map_err(Fault::Error)?;
            cells.push((tail, value));
            tail = next;
        }
        if tail != Value::NIL { return Err(Fault::Wrong("listp", tail)); }
        self.mutator.regexp.succeeded = true;
        let length = cells.len() / 2;
        self.mutator.regexp.groups.resize(self.mutator.regexp.groups.len().max(length), None);
        let mut i = 0;
        while i * 2 < cells.len() {
            let (cell, from) = cells[i * 2];
            if matches!(self.object_if(from), Some(Object::Buffer(_) | Object::ByteBuffer(_))) {
                self.set_var(buffer_slot, from);
                break;
            }
            if i >= length { break; }
            if from == Value::NIL {
                self.mutator.regexp.groups[i] = None;
            } else {
                if let Some(Object::Marker(m)) = self.object_if(from)
                    && m.buffer != Value::NIL { self.set_var(buffer_slot, m.buffer); }
                let a = self.regexp_match_position(from)?;
                self.regexp_reseat(cell, from, reseat)?;
                let (end_cell, end) = cells[i * 2 + 1];
                let b = self.regexp_match_position(end)?;
                self.mutator.regexp.groups[i] = (a >= 0).then_some((position_word(a), position_word(b)));
                self.regexp_reseat(end_cell, end, reseat)?;
            }
            i += 1;
        }
        self.mutator.regexp.groups[i..].fill(None);
        Ok(Value::NIL)
    }
    fn regexp_match_position(&self, value: Value) -> std::result::Result<i64, prim::Fault> {
        if matches!(self.object_if(value), Some(Object::Marker(_))) {
            return Ok(self.marker_position_value(value).map_err(prim::Fault::Error)?.integer_value().unwrap_or(0));
        }
        value.as_integer().map_err(|_| prim::Fault::Wrong("integer-or-marker-p", value))
    }
    fn regexp_reseat(&mut self, cell: Value, value: Value, reseat: Value) -> std::result::Result<(), prim::Fault> {
        if reseat != Value::NIL && matches!(self.object_if(value), Some(Object::Marker(_))) {
            if Self::image_value(cell) { return Err(prim::Fault::Error("Attempt to modify read-only object".into())); }
            self.set_marker_object(value, Value::NIL, Value::NIL).map_err(prim::Fault::Error)?;
            self.conses.set_car(cell.index(3).map_err(prim::Fault::Error)?, Value::NIL);
        }
        Ok(())
    }
    /// REGISTERS, positions already (`place_registers`), as the match data,
    /// of the current buffer when BUFFER: into the groups GNU's one
    /// `search_regs` is, which a match as wide as the last allocates
    /// nothing to fill.
    pub(super) fn regexp_save(&mut self, registers: &MatchRegisters, buffer: bool) {
        let (starts, ends) = (&registers.start[..], &registers.end[..]);
        let groups = &mut self.mutator.regexp.groups;
        groups.clear();
        for (i, &start) in starts.iter().enumerate() {
            groups.push(match (register(start), register(ends[i])) {
                (Some(start), Some(end)) => Some((start, end)),
                _ => None,
            });
        }
        self.mutator.regexp.succeeded = true;
        let slot = self.search_slots().match_buffer;
        self.set_var(slot, if buffer {
            self.buffer_cell()
        } else {
            Value::NIL
        });
    }
    /// `match-beginning' (or with END `match-end') of N on the threaded
    /// path: a fixnum N >= 0 after a successful search reads its register;
    /// anything else is UNBOUND, for the primitive and its errors.
    pub(crate) fn match_limit_kernel(&self, n: Value, end: bool) -> Value {
        let Some(n) = n.index_value() else { return Value::UNBOUND };
        if !self.mutator.regexp.succeeded {
            return Value::UNBOUND;
        }
        match self.mutator.regexp.groups.get(n).copied().flatten() {
            Some((start, stop)) => Value::fixnum(register_position(if end { stop } else { start })).unwrap_or(Value::UNBOUND),
            None => Value::NIL,
        }
    }
    pub(super) fn regexp_group(&self, v: Value) -> SearchResult<Option<(usize, usize)>> {
        let n = Self::regexp_int(v)?;
        if n < 0 {
            return Err(Fault::Signal(
                "args-out-of-range",
                vec![v, Value::integer(0)?],
            ));
        }
        if !self.mutator.regexp.succeeded {
            return Err(Fault::Text(
                "error",
                "No match data, because no search succeeded".into(),
            ));
        }
        Ok(self.mutator.regexp.groups.get(position_word(n)).copied().flatten())
    }
    pub(super) fn regexp_match_string(&mut self, group: Value, string: Value) -> SearchResult<Value> {
        let Some((a, b)) = self.regexp_group(group)? else {
            return Ok(Value::NIL);
        };
        // Copy the complete outgoing object (including annotations) before any
        // allocation. Never retain a borrowed string or a movable object index.
        let object = if string == Value::NIL {
            self.matched_buffer_text(a, b)?
        } else {
            let source = self.array_source(string).ok_or_else(|| Fault::Wrong("arrayp", string))?;
            let bound = |word| {
                let position = register_position(word);
                if position < 0 {
                    source.len().checked_sub(usize::try_from(position.unsigned_abs()).ok()?)
                } else {
                    Some(word)
                }
            };
            let span = bound(a).zip(bound(b)).filter(|&(start, end)| start <= end && end <= source.len());
            let Some((start, end)) = span else {
                return Err(Fault::Signal(
                    "args-out-of-range",
                    vec![string, register_value(a)?, register_value(b)?],
                ));
            };
            let copied = source.copy(start..end);
            self.copied(copied)
        };
        Ok(self.allocate_object(object))
    }

    fn matched_buffer_text(&mut self, a: usize, b: usize) -> SearchResult<Object> {
        let index = self.buffer_index()?;
        let fail = || {
            Fault::Signal(
                "args-out-of-range",
                vec![
                    self.buffer_cell(),
                    Value::expect_fixnum(register_position(a)),
                    Value::expect_fixnum(register_position(b)),
                ],
            )
        };
        let start = a.min(b).checked_sub(1).ok_or_else(fail)?;
        let end = a.max(b).checked_sub(1).ok_or_else(fail)?;
        Ok(match &self.objects[index] {
            Object::Buffer(t) => {
                let start = t.byte_of_char(CharOffset(start)).map_err(|_| fail())?;
                let end = t.byte_of_char(CharOffset(end)).map_err(|_| fail())?;
                let accessible = t.accessible();
                if start < accessible.start || end > accessible.end {
                    return Err(fail());
                }
                self.string_object(t.lisp_string(start..end)?)
            }
            Object::ByteBuffer(t) => {
                if start < t.restriction.start.0 || end > t.restriction.end.0 {
                    return Err(fail());
                }
                t.text_object(ByteOffset(start)..ByteOffset(end))
            }
            _ => unreachable!("buffer_index validates"),
        })
    }

    /// `Fmatch_data (Qnil, Qnil, Qnil)` for `save_match_data_load` (autoload.rs).
    pub(crate) fn regexp_match_data_saved(&mut self) -> Option<Value> {
        self.regexp_match_data(Value::NIL, Value::NIL, Value::NIL).ok()
    }
    pub(super) fn regexp_match_data(
        &mut self,
        integers: Value,
        reuse: Value,
        reseat: Value,
    ) -> SearchResult<Value> {
        if !self.mutator.regexp.succeeded {
            return Ok(Value::NIL);
        }
        let groups = &self.mutator.regexp.groups;
        let len = groups.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let buffer_slot = self.names["#:vm2-match-buffer"];
        let buffer = self.var(buffer_slot);
        let markers = integers == Value::NIL && buffer != Value::NIL
            && !matches!(self.object_if(buffer), Some(Object::ByteBuffer(_)));
        let include_buffer = buffer != Value::NIL && integers != Value::NIL;
        let mut values = Vec::with_capacity(len * 2 + usize::from(include_buffer));
        // Creating a marker allocates, but runs no Lisp. Read each register
        // by value and fetch the buffer from its root after allocating.
        for index in 0..len {
            let group = self.mutator.regexp.groups[index];
            for position in [group.map(|p| p.0), group.map(|p| p.1)] {
                values.push(match position {
                    None => Value::NIL,
                    Some(p) if markers => self.match_marker(p, buffer_slot)?,
                    Some(p) => register_value(p)?,
                });
            }
        }
        if include_buffer {
            values.push(self.var(buffer_slot));
        }
        if reuse.tag() == 3 {
            self.reuse_match_list(reuse, reseat, &values)
        } else {
            Ok(self.list_value(&values))
        }
    }

    fn match_marker(&mut self, position: usize, buffer_slot: usize) -> SearchResult<Value> {
        let marker = self.allocate_object(Object::Marker(Box::new(annotations::Marker {
            buffer: Value::NIL,
            anchor: None,
            bias: romacs_store::Bias::Left,
            last_position: 0,
        })));
        Ok(self.set_marker_object(marker, register_value(position)?, self.var(buffer_slot))?)
    }

    /// Overwrite a nonempty reuse list, checking and reseating each cell
    /// before touching the next. GNU retains any excess cells with nil cars.
    fn reuse_match_list(&mut self, reuse: Value, reseat: Value, values: &[Value]) -> SearchResult<Value> {
        let mut tail = reuse;
        let mut i = 0;
        let mut seen = HashSet::default();
        let last = loop {
            if !seen.insert(tail.0) {
                return Err(Fault::Text(
                    "error",
                    "Circular match-data reuse list".into(),
                ));
            }
            if Self::image_value(tail) {
                return Err(Fault::Text(
                    "error",
                    "Attempt to modify read-only object".into(),
                ));
            }
            let index = tail.index(3)?;
            let (old, next) = self.conses[index];
            if reseat != Value::NIL && matches!(self.object_if(old), Some(Object::Marker(_))) {
                self.set_marker_object(old, Value::NIL, Value::NIL)?;
            }
            self.conses.set_car(index, values.get(i).copied().unwrap_or(Value::NIL));
            i += 1;
            if next.tag() != 3 { break index; }
            tail = next;
        };
        if i < values.len() {
            let rest = self.list_value(&values[i..]);
            self.conses.set_cdr(last, rest);
        }
        Ok(reuse)
    }
}
