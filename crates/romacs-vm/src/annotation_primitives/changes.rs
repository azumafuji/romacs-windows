//! Forward and backward property changes, including overlay boundaries.
use super::runs::RunWalk;
use crate::{
    Result, Value, Vm,
    coordinates::{ByteOffset, CharOffset, text_count},
    data::Object,
};

impl Vm {
    pub(crate) fn next_property_change_values(
        &mut self,
        position: Value,
        object: Value,
        limit: Value,
    ) -> crate::prim::Out {
        use crate::prim::Fault;
        if limit == Value::TRUE {
            return Err(Fault::Error(
                "raw text-property interval boundaries (LIMIT t) are not implemented".into(),
            ));
        }
        let limit = self.property_limit(limit)?;
        let object = self.property_query_object(object)?;
        let (pos, bytes, end) = self.property_query_cursor(object, position, false)?;
        // The walk stops at LIMIT, as GNU's does, not at the end of OBJECT.
        let stop = limit.and_then(|l| self.property_run_bytes(object, pos, l.clamp(pos, end))).map_or(bytes.end, |r| r.end);
        let next = self.property_next_text_boundary(object, bytes.start, stop);
        let next = self.property_query_scalar(object, next)?;
        let end = self.property_query_scalar(object, bytes.end)?;
        if next < end && limit.is_none_or(|limit| next < limit) {
            return Value::integer(next).map_err(Fault::Error);
        }
        limit.map_or(Ok(Value::NIL), |n| Value::integer(n).map_err(Fault::Error))
    }

    pub(crate) fn next_single_char_property_change_values(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
        limit: Value,
    ) -> crate::prim::Out {
        use crate::prim::Fault;
        let object = self.property_query_object(object)?;
        let string = self.str_view(object).is_some();
        if !string
            && !matches!(
                self.object_if(object),
                Some(Object::Buffer(_) | Object::ByteBuffer(_))
            )
        {
            return Err(Fault::Wrong("bufferp", object));
        }
        if string {
            return self.property_single_change(position, property, object, limit, true);
        }
        self.require_live_buffer(object).map_err(Fault::Error)?;
        let current = self.buffer_cell();
        self.set_buffer_cell(object);
        let result = self.property_single_change(position, property, object, limit, false);
        self.set_buffer_cell(current);
        result
    }

    /// textprop.c `Fprevious_single_char_property_change`: walking back from
    /// POSITION over text-property and overlay boundaries, the first where
    /// PROPERTY's char-property value before it differs from the value
    /// before POSITION; else LIMIT (default BEGV).
    pub(crate) fn previous_single_char_property_change_values(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
        limit: Value,
    ) -> crate::prim::Out {
        use crate::prim::Fault;
        if self.str_view(object).is_some() {
            let found = self.previous_property_change_values(position, Some(property), object, limit)?;
            return match () {
                () if found != Value::NIL => Ok(found),
                () if limit == Value::NIL => Ok(Value::integer(0).unwrap()),
                () if limit.integer_value().is_some() => Ok(limit),
                () => Err(Fault::Wrong("fixnump", limit)),
            };
        }
        let object = self.property_query_object(object)?;
        if !matches!(self.object_if(object), Some(Object::Buffer(_) | Object::ByteBuffer(_))) {
            return Err(Fault::Wrong("bufferp", object));
        }
        self.require_live_buffer(object).map_err(Fault::Error)?;
        let current = self.buffer_cell();
        self.set_buffer_cell(object);
        let result = self.previous_single_char_property_change_here(position, property, limit);
        self.set_buffer_cell(current);
        result
    }

    fn previous_single_char_property_change_here(&mut self, position: Value, property: Value, limit: Value) -> crate::prim::Out {
        use crate::prim::Fault;
        let integer = |n: i64| Value::integer(n).map_err(Fault::Error);
        let object = self.buffer_cell();
        let position = self.text_property_position(position)?;
        let begv = self.property_text_start(object)?.1;
        let limit = if limit == Value::NIL { begv } else { self.text_property_position(limit)? };
        if position <= limit {
            return integer(limit.max(begv));
        }
        let initial = self.char_property_accessible(position - i64::from(position >= 0), property)?;
        if let Some(Object::Buffer(_)) = self.object_if(object) {
            if let Some(at) = self.previous_value_change(object, property, initial, (position, limit.max(begv))).map_err(Fault::Error)? {
                return integer(at);
            }
            // As the walk below: BEGV is its last step.
            if begv > limit && self.char_property_accessible(begv - 1, property)? != initial {
                return integer(begv);
            }
            return integer(limit);
        }
        // Fprevious_char_property_change's steps: each is the nearest
        // overlay endpoint or text-property boundary before the last, never
        // below BEGV, so BEGV ends the walk.
        let boundaries = self.char_property_boundaries_before(object, position, limit.max(begv))?;
        for at in boundaries.into_iter().chain([begv]) {
            if at <= limit { break; }
            if self.char_property_accessible(at - 1, property)? != initial {
                return integer(at);
            }
        }
        integer(limit)
    }

    /// `Fprevious_single_char_property_change`'s walk in OBJECT, a multibyte
    /// buffer and the current one: from POSITION back to FLOOR, the nearest
    /// position whose character before reads PROPERTY other than INITIAL,
    /// if any is above FLOOR. It steps from one boundary to the nearest
    /// before it, as GNU's does, over the runs of the keys that decide
    /// PROPERTY and the overlays' ends, which hold every place its value
    /// can change: a walk costs the boundaries it passes, not the buffer's.
    fn previous_value_change(&self, object: Value, property: Value, initial: Value, (position, floor): (i64, i64)) -> Result<Option<i64>> {
        let Object::Buffer(b) = self.object(object)? else { return Err("multibyte buffer required".into()) };
        let byte = |n: i64| b.byte_of_char(CharOffset::clipped(n, b.len_chars()));
        let (floor, mut at) = (byte(floor)?, byte(position)?.min(b.accessible().end));
        // A malformed alias list leaves every key deciding.
        let keys = self.deciding_keys(property).ok();
        loop {
            let text = match &keys {
                Some(keys) => keys.iter().fold(floor, |p, key| {
                    p.max(ByteOffset(b.store().props().single_prop_change(romacs_store::Dir::Backward, at.0, p.0, crate::store_val::store_key(*key)).0))
                }),
                None => ByteOffset(b.store().props().previous_change(at.0, floor.0)),
            };
            let overlay = ByteOffset(b.store().overlays().previous_change(b.overlay_owner, at.0, floor.0));
            let previous = text.max(overlay);
            if previous <= floor {
                return Ok(None);
            }
            if self.char_property_at_byte(object, b.body().char_start_before(previous.0), property, None)?.0 != initial {
                return Ok(Some(b.char_of_byte(previous)?.position()));
            }
            at = previous;
        }
    }

    /// `Fget_char_property` in the current buffer: POSITION's PROPERTY from
    /// overlays and text properties, args-out-of-range outside BEGV..ZV.
    pub(crate) fn char_property_accessible(&mut self, position: i64, property: Value) -> crate::prim::Out {
        use crate::prim::Fault;
        let object = self.buffer_cell();
        let at = Value::integer(position).map_err(Fault::Error)?;
        match self.object(object).map_err(Fault::Error)? {
            // Bounded in bytes, so neither edge of the restriction is converted.
            Object::Buffer(b) => {
                let r = b.accessible();
                let byte = CharOffset::from_position(position).and_then(|c| b.byte_of_char(c).ok());
                let byte = byte.filter(|byte| r.start <= *byte && *byte <= r.end).ok_or_else(|| Fault::Range1(at))?;
                return self.char_property_at_byte(object, byte.0, property, None).map(|hit| hit.0).map_err(Fault::Error);
            }
            Object::ByteBuffer(b) => {
                let (begv, zv) = (CharOffset(b.restriction.start.0).position(), CharOffset(b.restriction.end.0).position());
                if position < begv || position > zv {
                    return Err(Fault::Range1(at));
                }
            }
            _ => return Err(Fault::Error("buffer required".into())),
        }
        self.get_char_property_values(at, property, object).map_err(Fault::Error)
    }

    /// The positions above LOW and below POSITION in a unibyte buffer where
    /// a text property run or an overlay starts or ends, nearest first.
    fn char_property_boundaries_before(&self, object: Value, position: i64, low: i64) -> std::result::Result<Vec<i64>, crate::prim::Fault> {
        use crate::prim::Fault;
        let Some(Object::ByteBuffer(b)) = self.object_if(object) else { return Err(Fault::Error("unibyte buffer required".into())) };
        let low = CharOffset::clipped(low, b.len_bytes());
        let high = CharOffset::clipped(position, b.len_bytes());
        let mut positions = Vec::new();
        let mut at = high.0;
        while at > low.0 {
            at = b.store().props().previous_change(at, low.0);
            if at > low.0 { positions.push(CharOffset(at).position()); }
        }
        if let Some(text) = b.shown() {
            let from = text.byte_of_char(low).map_err(Fault::Error)?.0;
            let to = text.byte_of_char(high).map_err(Fault::Error)?.0;
            let mut ends = Vec::new();
            text.store().overlays().visit_in(
                text.overlay_owner,
                from,
                to,
                false,
                to == text.len_bytes(),
                &mut |_, start, end| {
                    ends.extend([start, end].into_iter().filter(|&e| e > from && e < to));
                },
            );
            for end in ends {
                positions.push(text.char_of_byte(ByteOffset(end)).map_err(Fault::Error)?.position());
            }
            positions.sort_unstable_by(|a, b| b.cmp(a));
            positions.dedup();
        }
        Ok(positions)
    }

    fn property_single_change(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
        limit: Value,
        string: bool,
    ) -> crate::prim::Out {
        use crate::prim::Fault;
        // Strings validate the limit first. Buffers validate the position first.
        let string_limit = if string { self.property_limit(limit)? } else { None };
        let (position, bytes, end) = self.property_query_cursor(object, position, true)?;
        let value_at = |vm: &mut Self, at| {
            let pos = Value::integer(at).map_err(Fault::Error)?;
            vm.get_char_property_values(pos, property, object).map_err(Fault::Error)
        };
        let initial = value_at(self, position)?;
        let bound = if string {
            string_limit.unwrap_or(end)
        } else {
            self.property_limit(limit)?.unwrap_or(end).min(end)
        };
        if bound <= position {
            return Value::integer(bound).map_err(Fault::Error);
        }
        let (mut at, mut steps) = (bytes.start, 0u32);
        while at < bytes.end {
            // A constant property can span millions of other runs.
            steps = steps.wrapping_add(1);
            if steps.is_multiple_of(1024) { self.native_poll()?; }
            let mut next = self.property_next_text_boundary(object, at, bytes.end);
            if !string {
                next = next.min(
                    self.next_overlay_change_own(object, at)
                        .map_err(Fault::Error)?,
                );
            }
            let scalar = self.property_query_scalar(object, next)?;
            if next >= bytes.end || scalar >= bound {
                break;
            }
            if value_at(self, scalar)? != initial {
                return Value::integer(scalar).map_err(Fault::Error);
            }
            at = next;
        }
        Value::integer(bound).map_err(Fault::Error)
    }

    /// The positions in OBJECT's accessible text, from its start, where its
    /// text properties change: the starts of its property runs (GNU's
    /// intervals, merged where their plists are equal).
    pub(crate) fn property_run_starts(&self, object: Value) -> std::result::Result<Vec<i64>, crate::prim::Fault> {
        use crate::prim::Fault;
        let (bytes, start) = if let Some(Object::Buffer(b)) = self.object_if(object) {
            let bytes = b.accessible();
            let start = b.char_of_byte(bytes.start).map_err(Fault::Error)?.position();
            (bytes, start)
        } else {
            let len = self.str_view(object).map_or(0, |s| s.bytes().len());
            (ByteOffset(0)..ByteOffset(len), 0)
        };
        let mut starts = vec![start];
        let mut at = bytes.start;
        while at < bytes.end {
            let next = self.property_next_text_boundary(object, at, bytes.end);
            if next >= bytes.end { break; }
            starts.push(self.property_query_scalar(object, next)?);
            at = next;
        }
        Ok(starts)
    }

    /// textget: OBJECT's text property PROP at character POSITION (no
    /// overlays), with category, aliases and default text properties.
    pub(crate) fn property_textget(&self, object: Value, position: i64, prop: Value) -> std::result::Result<Value, crate::prim::Fault> {
        use crate::prim::Fault;
        let at = usize::try_from(position).map_err(|_| Fault::Error("index out of range".into()))?;
        let place = self.annotation_place(object, at).map_err(Fault::Error)?;
        self.annotation_resolve(&place, prop).map_err(Fault::Error)
    }

    /// `fix_position` of a non-nil LIMIT.
    fn property_limit(&self, limit: Value) -> std::result::Result<Option<i64>, crate::prim::Fault> {
        if limit == Value::NIL { Ok(None) } else { Ok(Some(self.text_property_position(limit)?)) }
    }

    /// textprop.c `Fnext_single_property_change`: the next position after
    /// POSITION where PROP's text-property value changes, before LIMIT and
    /// the end of OBJECT; else LIMIT.
    pub(crate) fn next_single_property_change_values(&mut self, position: Value, prop: Value, object: Value, limit: Value) -> crate::prim::Out {
        use crate::prim::Fault;
        let object = self.property_query_object(object)?;
        let limit = self.property_limit(limit)?;
        let (pos, bytes, end) = self.property_query_cursor(object, position, false)?;
        let none = || limit.map_or(Ok(Value::NIL), |n| Value::integer(n).map_err(Fault::Error));
        if pos >= end { return none(); }
        // The runs of the properties that decide PROP, from POSITION to
        // LIMIT: the first whose value is not POSITION's starts the change.
        let stop = limit.map_or(end, |l| l.clamp(pos, end));
        if let Some(run_bytes) = self.property_run_bytes(object, pos, stop)
            && let Some(runs) = self.object_prop_runs(object)
            && let RunWalk::Walked(found) = self.single_property_change_in_runs(romacs_store::Dir::Forward, runs, run_bytes, prop)?
        {
            let Some(byte) = found else { return none() };
            return Value::integer(self.property_query_scalar(object, byte)?).map_err(Fault::Error);
        }
        let here = self.property_textget(object, pos, prop)?;
        // The runs after POSITION, one at a time, as GNU walks intervals:
        // the cost is the runs passed, not the object's.
        let mut at = bytes.start;
        loop {
            let next = self.property_next_text_boundary(object, at, bytes.end);
            if next >= bytes.end { return none(); }
            let b = self.property_query_scalar(object, next)?;
            if limit.is_some_and(|l| b >= l) { return none(); }
            if self.property_textget(object, b, prop)? != here { return Value::integer(b).map_err(Fault::Error); }
            at = next;
        }
    }

    /// textprop.c `Fprevious_single_property_change` (PROP given) and
    /// `Fprevious_property_change` (PROP None, any property): the previous
    /// position before POSITION where the value changes, after LIMIT and the
    /// start of OBJECT; else LIMIT.
    pub(crate) fn previous_property_change_values(&mut self, position: Value, prop: Option<Value>, object: Value, limit: Value) -> crate::prim::Out {
        use crate::prim::Fault;
        let object = self.property_query_object(object)?;
        let limit = self.property_limit(limit)?;
        let (pos, bytes, _) = self.property_query_cursor(object, position, false)?;
        let none = || limit.map_or(Ok(Value::NIL), |n| Value::integer(n).map_err(Fault::Error));
        let (low, start) = self.property_text_start(object)?;
        let lower = limit.unwrap_or(start);
        if pos <= start { return none(); }
        let low = limit.and_then(|l| self.property_run_bytes(object, l.clamp(start, pos), pos)).map_or(low, |r| r.start);
        if let Some(prop) = prop
            && let Some(runs) = self.object_prop_runs(object)
        {
            if limit.is_some_and(|l| l >= pos) {
                return none();
            }
            let lower_pos = limit.map_or(start, |l| l.max(start));
            if let Some(run_bytes) = self.property_run_bytes(object, lower_pos, pos)
                && let RunWalk::Walked(found) = self.single_property_change_in_runs(romacs_store::Dir::Backward, runs, run_bytes, prop)?
            {
                let Some(byte) = found else { return none() };
                return Value::integer(self.property_query_scalar(object, byte)?).map_err(Fault::Error);
            }
        }
        // The run holding the character before POSITION, walked back over
        // runs with the same value of PROP, one run at a time.
        let run = |vm: &Self, at: ByteOffset| -> std::result::Result<(ByteOffset, i64), Fault> {
            let previous = vm.property_previous_text_boundary(object, at, low);
            Ok((previous, vm.property_query_scalar(object, previous)?))
        };
        let (mut at, mut b) = run(self, bytes.start)?;
        if let Some(prop) = prop {
            let here = self.property_textget(object, pos - 1, prop)?;
            while b > start && limit.is_none_or(|l| b > l) && self.property_textget(object, b - 1, prop)? == here {
                (at, b) = run(self, at)?;
            }
        }
        if b <= start || b <= lower { none() } else { Value::integer(b).map_err(Fault::Error) }
    }

    pub(super) fn property_query_object(
        &mut self,
        object: Value,
    ) -> std::result::Result<Value, crate::prim::Fault> {
        if object != Value::NIL {
            return Ok(object);
        }
        self.buffer_index().map_err(crate::prim::Fault::Error)?;
        Ok(self.buffer_cell())
    }

    fn property_query_cursor(
        &self,
        object: Value,
        position: Value,
        single: bool,
    ) -> std::result::Result<(i64, std::ops::Range<ByteOffset>, i64), crate::prim::Fault> {
        use crate::prim::Fault;
        let string = self.str_view(object);
        if string.is_none()
            && !matches!(
                self.object_if(object),
                Some(Object::Buffer(_) | Object::ByteBuffer(_))
            )
        {
            return Err(Fault::Wrong("buffer-or-string-p", object));
        }
        let number = self.text_property_position(position)?;
        let error = || {
            if single && string.is_none() {
                Fault::Range1(Value::expect_fixnum(number))
            } else {
                Fault::Range(position, position)
            }
        };
        if let Some(string) = string {
            let at = usize::try_from(number).ok().filter(|&n| n <= string.len()).ok_or_else(error)?;
            let byte = match self.object_if(object) {
                Some(Object::String(s) | Object::RawString(s)) => s.byte_offset(CharOffset(at)).ok_or_else(error)?,
                Some(Object::Bytes(_)) => at,
                _ => string.chars().take(at).map(|code| crate::lstring::char_string(code, &mut [0; 5])).sum(),
            };
            return Ok((number, ByteOffset(byte)..ByteOffset(string.bytes().len()), text_count(string.len())));
        }
        let text = self.text(object).map_err(Fault::Error)?;
        let (min, max) = text.bounds().map_err(Fault::Error)?;
        let at = CharOffset::from_position(number).filter(|_| (min..=max).contains(&number)).ok_or_else(error)?;
        let byte = text.byte_of_char(at).map_err(Fault::Error)?;
        Ok((number, byte..text.accessible().end, max))
    }

    /// The first byte after AT, at most END, where OBJECT's text properties
    /// or, in a buffer, its overlays may change: `compute_stop_pos`'s bound.
    pub(crate) fn next_property_boundary(&self, object: Value, at: ByteOffset, end: ByteOffset) -> Result<ByteOffset> {
        // AT and END are the mirror's; a unibyte buffer's properties are by its own bytes.
        if let Some(Object::ByteBuffer(b)) = self.object_if(object) && let Some(shown) = b.shown() {
            let end = end.min(ByteOffset(shown.len_bytes()));
            let own = |at: ByteOffset| shown.char_of_byte(at).map(|c| ByteOffset(c.0));
            let text = self.property_next_text_boundary(object, own(at)?, own(end)?);
            let text = shown.byte_of_char(CharOffset(text.0))?;
            return Ok(text.min(self.next_overlay_change_byte(object, at)?).min(end));
        }
        let text = self.property_next_text_boundary(object, at, end);
        if !matches!(self.object_if(object), Some(Object::Buffer(_))) { return Ok(text); }
        Ok(text.min(self.next_overlay_change_byte(object, at)?).min(end))
    }

    /// OBJECT's accessible start, as a byte and a position.
    fn property_text_start(&self, object: Value) -> std::result::Result<(ByteOffset, i64), crate::prim::Fault> {
        let Some(Ok(text)) = self.object_if(object).map(crate::text_access::TextRef::of) else {
            return Ok((ByteOffset(0), 0));
        };
        let start = text.accessible().start;
        Ok((start, text.position(start).map_err(crate::prim::Fault::Error)?))
    }

    /// The last byte before AT, at least START, where OBJECT's text
    /// properties change.
    fn property_previous_text_boundary(&self, object: Value, at: ByteOffset, start: ByteOffset) -> ByteOffset {
        self.object_prop_runs(object).map_or(start, |r| ByteOffset(r.previous_change(at.0, start.0)))
    }

    fn property_next_text_boundary(
        &self,
        object: Value,
        at: ByteOffset,
        end: ByteOffset,
    ) -> ByteOffset {
        self.object_prop_runs(object).map_or(end, |r| ByteOffset(r.next_change(at.0, end.0)))
    }

    pub(super) fn property_query_scalar(
        &self,
        object: Value,
        byte: ByteOffset,
    ) -> std::result::Result<i64, crate::prim::Fault> {
        use crate::prim::Fault;
        match self.object(object).map_err(Fault::Error)? {
            // From the string's cursors, which the walk's last lookup left
            // near BYTE: not by decoding the string from its start.
            Object::String(s) | Object::RawString(s) => s.char_of_byte(byte.0).and_then(|c| i64::try_from(c).ok())
                .ok_or_else(|| Fault::Error("property boundary is not a character boundary".into())),
            Object::Bytes(_) => Ok(text_count(byte.0)),
            Object::Buffer(buffer) => Ok(buffer.char_of_byte(byte).map_err(Fault::Error)?.position()),
            Object::ByteBuffer(_) => Ok(CharOffset(byte.0).position()),
            _ => unreachable!(),
        }
    }
}
