//! Directional property changes, including overlay boundaries.
use super::runs::Search;
use crate::{
    Result, Value, Vm,
    annotations::{PropertyText, key_boundary}, coordinates::{ByteOffset, CharOffset}, data::Object,
    prim::{Fault, Out}, properties::Key, text_access::TextRef,
};
use romacs_store::Dir::{self, Backward, Forward};

fn integer(n: i64) -> Out {
    Value::integer(n).map_err(Fault::Error)
}

impl Vm {
    pub(crate) fn property_query_object(&mut self, object: Value) -> std::result::Result<Value, Fault> {
        if object != Value::NIL { return Ok(object); }
        self.buffer_index().map_err(Fault::Error)?;
        Ok(self.buffer_cell())
    }

    pub(crate) fn property_text(&self, object: Value) -> std::result::Result<PropertyText<'_>, Fault> {
        self.object_if(object).and_then(PropertyText::of).ok_or_else(|| Fault::Wrong("buffer-or-string-p", object))
    }

    fn property_limit(&self, limit: Value) -> std::result::Result<Option<i64>, Fault> {
        if limit == Value::NIL { Ok(None) } else { self.text_property_position(limit).map(Some) }
    }

    pub(crate) fn next_property_change_values(&mut self, position: Value, object: Value, limit: Value) -> Out {
        if limit == Value::TRUE {
            return Err(Fault::Error(
                "raw text-property interval boundaries (LIMIT t) are not implemented".into(),
            ));
        }
        let limit = self.property_limit(limit)?;
        let object = self.property_query_object(object)?;
        self.property_change(Forward, position, None, object, limit)
    }

    pub(crate) fn next_single_property_change_values(&mut self, position: Value, prop: Value, object: Value, limit: Value) -> Out {
        let object = self.property_query_object(object)?;
        self.property_change(Forward, position, Some(prop), object, self.property_limit(limit)?)
    }

    pub(crate) fn previous_property_change_values(&mut self, position: Value, prop: Option<Value>, object: Value, limit: Value) -> Out {
        let object = self.property_query_object(object)?;
        self.property_change(Backward, position, prop, object, self.property_limit(limit)?)
    }

    /// The first text change strictly between POSITION and the clipped
    /// limit. GNU returns the original limit when the search finds none.
    fn property_change(&mut self, dir: Dir, position: Value, prop: Option<Value>, object: Value, limit: Option<i64>) -> Out {
        let text = self.property_text(object)?;
        let pos = self.text_property_position(position)?;
        let (start, end) = text.bounds().map_err(Fault::Error)?;
        if !(start..=end).contains(&pos) { return Err(Fault::Range(position, position)); }
        let none = || limit.map_or(Ok(Value::NIL), integer);
        let bound = match dir {
            Forward if pos == end => return none(),
            Forward => limit.unwrap_or(end).clamp(pos, end),
            Backward if pos == start => return none(),
            Backward if limit.is_some_and(|l| l >= pos) && text.runs().is_some() => return none(),
            Backward => limit.unwrap_or(start).clamp(start, pos),
        };
        let at = text.byte(pos).map_err(Fault::Error)?;
        let stop = text.byte(bound).map_err(Fault::Error)?;
        let hit = if let Some(prop) = prop {
            let bytes = at.min(stop)..at.max(stop);
            self.find_property_run(object, bytes, prop, Search::Change(dir))?
        } else {
            text.runs().map(|runs| key_boundary(runs, dir, at, stop, None)).filter(|&b| b != stop)
        };
        match hit {
            Some(byte) => integer(self.property_text(object)?.position(byte).map_err(Fault::Error)?),
            None => none(),
        }
    }

    pub(crate) fn next_single_char_property_change_values(
        &mut self, position: Value, property: Value, object: Value, limit: Value,
    ) -> Out {
        self.single_char_change(Forward, position, property, object, limit)
    }

    pub(crate) fn previous_single_char_property_change_values(
        &mut self, position: Value, property: Value, object: Value, limit: Value,
    ) -> Out {
        self.single_char_change(Backward, position, property, object, limit)
    }

    /// A buffer's local aliases and defaults apply for the whole walk.
    /// Restore the caller's current buffer on a fault or quit as well.
    fn single_char_change(&mut self, dir: Dir, position: Value, property: Value, object: Value, limit: Value) -> Out {
        let object = self.property_query_object(object)?;
        if self.str_view(object).is_some() {
            if dir == Forward {
                return self.next_char_change(position, property, object, limit);
            }
            let found = self.previous_property_change_values(position, Some(property), object, limit)?;
            return if found == Value::NIL { integer(0) } else { Ok(found) };
        }
        if !matches!(self.object_if(object), Some(Object::Buffer(_) | Object::ByteBuffer(_))) {
            return Err(Fault::Wrong("bufferp", object));
        }
        self.require_live_buffer(object).map_err(Fault::Error)?;
        let current = self.replace_buffer_cell(object);
        let result = match dir {
            Forward => self.next_char_change(position, property, object, limit),
            Backward => self.previous_char_change(position, property, object, limit),
        };
        self.set_buffer_cell(current);
        result
    }

    fn next_char_change(&mut self, position: Value, property: Value, object: Value, limit: Value) -> Out {
        let text = self.property_text(object)?;
        let buffer = matches!(text, PropertyText::Buffer(_));
        // Strings validate the limit first. Buffers read the initial value first.
        let string_limit = if buffer { None } else { self.property_limit(limit)? };
        let pos = self.text_property_position(position)?;
        let (start, end) = text.bounds().map_err(Fault::Error)?;
        if !(start..=end).contains(&pos) {
            return Err(if buffer { Fault::Range1(Value::expect_fixnum(pos)) } else { Fault::Range(position, position) });
        }
        let at = text.byte(pos).map_err(Fault::Error)?;
        let initial = self.get_char_property_values(integer(pos)?, property, object).map_err(Fault::Error)?;
        let bound = if buffer { self.property_limit(limit)?.unwrap_or(end).min(end) } else { string_limit.unwrap_or(end) };
        if bound <= pos { return integer(bound); }
        let stop = self.property_text(object)?.byte(bound.min(end)).map_err(Fault::Error)?;
        let hit = if buffer {
            self.next_value_change_with((object, property, initial), (at, stop), None, Self::native_poll, Fault::Error)?
        } else {
            self.find_property_run(object, at..stop, property, Search::Change(Forward))?
        };
        match hit {
            Some(byte) => integer(self.property_text(object)?.position(byte).map_err(Fault::Error)?),
            None => integer(bound),
        }
    }

    /// Motion and Lisp share the walk in the buffer's own bytes. Motion
    /// supplies a window to filter overlays and propagates a quit as text.
    pub(crate) fn next_value_change_with<E>(
        &mut self, (object, property, initial): (Value, Value, Value), (mut at, stop): (ByteOffset, ByteOffset),
        window: Option<Value>, mut poll: impl FnMut(&mut Self) -> std::result::Result<(), E>, err: impl Fn(String) -> E,
    ) -> std::result::Result<Option<ByteOffset>, E> {
        let keys = self.deciding_keys(property).ok();
        let mut steps = 0u32;
        while at < stop {
            if steps.is_multiple_of(1024) { poll(self)?; }
            steps = steps.wrapping_add(1);
            let text = self.text(object).map_err(&err)?;
            at = text.char_boundary(Forward, at, stop, keys.as_deref()).map_err(&err)?;
            if at >= stop { break; }
            let display = match text {
                TextRef::Multibyte(_) => Some(at),
                TextRef::Unibyte(b) => b.shown().map(|s| s.byte_of_char(CharOffset(at.0))).transpose().map_err(&err)?,
            };
            let value = if let Some(byte) = display {
                self.char_property_at_byte(object, byte.0, property, window).map_err(&err)?.0
            } else {
                let place = PropertyText::Buffer(text).place_at_byte(&self.store_pool, at).map_err(&err)?;
                self.annotation_resolve(&place, property).map_err(&err)?
            };
            if value != initial { return Ok(Some(at)); }
        }
        Ok(None)
    }

    /// The character before POSITION supplies the initial value. Walk over
    /// deciding text runs and overlay ends, including in an octet buffer
    /// whose overlays live in a multibyte mirror.
    fn previous_char_change(&mut self, position: Value, property: Value, object: Value, limit: Value) -> Out {
        let position = self.text_property_position(position)?;
        let text = self.text(object).map_err(Fault::Error)?;
        let begv = text.position(text.accessible().start).map_err(Fault::Error)?;
        let limit = self.property_limit(limit)?.unwrap_or(begv);
        if position <= limit { return integer(limit.max(begv)); }
        let initial = self.char_property_accessible(position - i64::from(position >= 0), property)?;
        let text = self.text(object).map_err(Fault::Error)?;
        let clipped = |n| text.byte_of_char(CharOffset::clipped(n, text.len_chars())).map_err(Fault::Error);
        let floor = clipped(limit.max(begv))?;
        let mut at = clipped(position)?;
        let keys = if text.multibyte() {
            at = at.min(text.accessible().end);
            // On malformed aliases the next actual value lookup decides the fault.
            self.deciding_keys(property).ok()
        } else { None };
        let mut steps = 0u32;
        while at > floor {
            if steps.is_multiple_of(1024) { self.native_poll()?; }
            steps = steps.wrapping_add(1);
            let text = self.text(object).map_err(Fault::Error)?;
            at = text.char_boundary(Backward, at, floor, keys.as_deref()).map_err(Fault::Error)?;
            if at == floor { break; }
            if let TextRef::Multibyte(b) = text {
                let before = b.body().char_start_before(at.0);
                if self.char_property_at_byte(object, before, property, None).map_err(Fault::Error)?.0 != initial {
                    return integer(text.position(at).map_err(Fault::Error)?);
                }
            } else if self.char_property_accessible(CharOffset(at.0).position() - 1, property)? != initial {
                return integer(CharOffset(at.0).position());
            }
        }
        if begv > limit && self.char_property_accessible(begv - 1, property)? != initial {
            return integer(begv);
        }
        integer(limit)
    }

    /// `Fget_char_property` in the current buffer, with args-out-of-range
    /// outside BEGV..ZV. Test the restriction in bytes without converting it.
    pub(crate) fn char_property_accessible(&mut self, position: i64, property: Value) -> Out {
        let object = self.buffer_cell();
        let at = integer(position)?;
        let text = self.text(object).map_err(Fault::Error)?;
        let range = text.accessible();
        let byte = text.byte_of_position(position).ok()
            .filter(|b| range.start <= *b && *b <= range.end).ok_or_else(|| Fault::Range1(at))?;
        if text.multibyte() {
            return self.char_property_at_byte(object, byte.0, property, None).map(|hit| hit.0).map_err(Fault::Error);
        }
        self.get_char_property_values(at, property, object).map_err(Fault::Error)
    }

    /// Accessible run starts, merging adjacent equal plists as GNU does.
    pub(crate) fn property_run_starts(&self, object: Value) -> std::result::Result<Vec<i64>, Fault> {
        let text = self.property_text(object)?;
        let bytes = text.accessible();
        if bytes.is_empty() { return Ok(vec![text.position(bytes.start).map_err(Fault::Error)?]); }
        text.spans(bytes).map(|r| text.position(r.start).map_err(Fault::Error)).collect()
    }

    /// Text properties only, including category, aliases and defaults.
    pub(crate) fn property_textget(&self, object: Value, position: i64, prop: Value) -> Out {
        let place = self.annotation_place(object, position).map_err(Fault::Error)?;
        self.annotation_resolve(&place, prop).map_err(Fault::Error)
    }

    pub(crate) fn next_keys_change(&self, buffer: Value, span: (i64, i64), keys: &[Key]) -> Result<i64> {
        let text = self.text(buffer)?;
        if text.overlay_text().is_none() { return Err("unibyte buffer not mirrored".into()); }
        text.keys_change(Forward, span, keys)
    }

    pub(crate) fn previous_keys_change(&self, buffer: Value, span: (i64, i64), keys: &[Key]) -> Result<i64> {
        self.text(buffer)?.keys_change(Backward, span, keys)
    }

    /// The first possible change of text or overlays in display coordinates.
    pub(crate) fn next_property_boundary(&self, object: Value, at: ByteOffset, end: ByteOffset) -> Result<ByteOffset> {
        let Some(text) = self.object_if(object).and_then(PropertyText::of) else { return Ok(end) };
        match text {
            PropertyText::Buffer(TextRef::Unibyte(b)) if let Some(shown) = b.shown() => {
                let end = end.min(ByteOffset(shown.len_bytes()));
                let own = |b| shown.char_of_byte(b).map(|c| c.0);
                let next = b.store().props().next_change(own(at)?, own(end)?);
                Ok(shown.overlay_boundary(Forward, at, shown.byte_of_char(CharOffset(next))?))
            }
            PropertyText::Buffer(b) => {
                if let TextRef::Multibyte(t) = b { t.char_of_byte(at)?; }
                b.char_boundary(Forward, at, end.min(ByteOffset(b.len_bytes())), None)
            }
            _ => Ok(text.runs().map_or(end, |r| ByteOffset(r.next_change(at.0, end.0)))),
        }
    }
}
