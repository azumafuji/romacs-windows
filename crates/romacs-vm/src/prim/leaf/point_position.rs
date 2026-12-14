//! The point primitives' general case (prims/point.rs): what their in-place
//! case (`crate::point_reads`) leaves, a unibyte buffer, a marker or a
//! bignum argument, and the first buffer made.
use super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::point_reads::InPlace;
use crate::prim::Out;

pub(super) fn buffer_offset(position: i64) -> Result<CharOffset, Fault> {
    CharOffset::from_position(position).ok_or_else(|| Fault::Error("invalid buffer position".into()))
}

impl Leaf<'_> {
    /// A line boundary without moving point (GNU editfns.c).
    pub fn line_boundary_position(&mut self, count: Value, end: bool) -> Out {
        let byte = self.line_boundary_byte(count, end)?;
        self.position_of_byte(byte)
    }
    /// The position of byte BYTE of the current buffer's text.
    pub(crate) fn position_of_byte(&mut self, byte: usize) -> Out {
        let position = self.vm.current_text()
            .and_then(|text| text.position(ByteOffset(byte))).map_err(Fault::Error)?;
        Value::integer(position).map_err(Fault::Error)
    }
    /// `line_boundary_position` as the byte offset of the current buffer's text.
    pub(crate) fn line_boundary_byte(&mut self, count: Value, end: bool) -> std::result::Result<usize, Fault> {
        // CHECK_INTEGER: a bignum counts past either end of the buffer.
        let count = if count == Value::NIL { 1 } else if let Some(n) = count.integer_value() { n } else {
            match self.bigint_value(count) {
                Some(n) if n.sign() == num_bigint::Sign::Minus => Value::MIN_FIXNUM,
                Some(_) => Value::MAX_FIXNUM,
                None => return Err(Fault::Wrong("integerp", count)),
            }
        };
        let text = self.vm.current_text().map_err(Fault::Error)?;
        let (point, range) = (text.point().0, text.accessible());
        let (low, high) = (range.start.0, range.end.0);
        // editfns.c eol: find_before_next_newline (PT, 0, N - (N <= 0)):
        // the COUNTth newline from point, or the accessible end when
        // there are fewer; bol: the start of the line COUNT - 1 lines on.
        Ok(if end { crate::prim::line_end_after(&text, low, high, point, count - i64::from(count <= 0)) }
            else { crate::prim::line_beginning(&text, low, high, point, count.saturating_sub(1)) })
    }
    /// Point of the current buffer as a 1-based character position.
    pub(crate) fn point(&mut self) -> std::result::Result<i64, Fault> {
        self.vm.current_text().and_then(crate::text_access::TextRef::pt).map_err(Fault::Error)
    }

    /// `save-excursion` begins: its marker, recorded where it is made
    /// for `backtrace-eval`'s unrewind (`Backtrace::excursions`).
    pub(crate) fn save_excursion_data(&mut self) -> std::result::Result<Value, Fault> {
        let marker = self.vm.save_excursion_data().map_err(Fault::Error)?;
        // The excursion is its caller's: not this primitive's own
        // activation, when the call recorded one.
        let natives = &self.vm.mutator.backtrace.frames;
        let own = natives.last().is_some_and(|native| crate::prim::name(native.function) == Some("romacs--save-excursion"));
        let mut at = self.vm.backtrace_top();
        if own { at = self.vm.backtrace_step(at).map_or(at, |(_, below)| below); }
        let dynamic = self.vm.mutator.dynamic.len();
        // Only `backtrace-eval` reads it: a frame without windows records none.
        let window = self.vm.excursion_window().unwrap_or(Value::NIL);
        self.vm.mutator.backtrace.excursion_begin(marker, window, at, dynamic);
        Ok(marker)
    }
    pub(crate) fn restore_excursion_data(&mut self, data: Value) -> std::result::Result<Value, Fault> {
        self.vm.mutator.backtrace.excursion_end(data);
        self.vm.restore_excursion_data(data).map_err(Fault::Error)
    }
    pub(crate) fn save_restriction_data(&mut self) -> std::result::Result<Value, Fault> {
        self.vm.save_restriction_data().map_err(Fault::Error)
    }
    pub(crate) fn restore_restriction_data(&mut self, data: Value) -> std::result::Result<(), Fault> {
        self.vm.restore_restriction_data(data).map_err(Fault::Error)
    }

    /// F's in-place case with argument X, None for the general one.
    #[inline]
    pub fn in_place(&mut self, f: InPlace, x: Value) -> Option<Value> {
        f(self.vm, x)
    }

    /// Point, the accessible beginning and end of the current buffer, as
    /// positions.
    pub fn point_positions(&mut self) -> std::result::Result<[i64; 3], Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let (begv, zv) = text.bounds().map_err(Fault::Error)?;
        Ok([text.pt().map_err(Fault::Error)?, begv, zv])
    }

    /// `Fbuffer_size` of BUFFER, nil for the current one.
    pub fn buffer_size_of(&mut self, buffer: Value) -> Out {
        let buffer = self.decode_buffer(buffer)?;
        let size = self
            .vm
            .text(buffer)
            .map_err(|_| Fault::Wrong("bufferp", buffer))?
            .len_chars();
        Value::integer(size).map_err(Fault::Error)
    }

    /// POSITION's character position in the current buffer, a marker's
    /// included; a bignum as far as any buffer could be.
    fn integer_or_marker(&mut self, position: Value) -> std::result::Result<i64, Fault> {
        if let Some(n) = position.integer_value() {
            return Ok(n);
        }
        if let Some(n) = self.bigint_value(position) {
            return Ok(if n.sign() == num_bigint::Sign::Minus { i64::MIN } else { i64::MAX });
        }
        if !matches!(self.vm.object_if(position), Some(data::Object::Marker(_))) {
            return Err(Fault::Wrong("integer-or-marker-p", position));
        }
        let at = self.vm.marker_position_value(position).map_err(Fault::Error)?;
        at.integer_value().ok_or_else(|| Fault::Error("Marker does not point anywhere".into()))
    }

    /// `Fgoto_char`: point to POSITION, within the accessible region.
    pub fn goto_position(&mut self, position: Value) -> Out {
        let target = self.integer_or_marker(position)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let at = {
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            let offset = CharOffset::clipped(target, text.len_chars());
            let r = text.accessible();
            text.byte_of_char(offset).map_err(Fault::Error)?.clamp(r.start, r.end)
        };
        self.vm.put_point(index, at)?;
        Ok(position)
    }

    /// A marker gives its byte in its own buffer, even when char-after
    /// and char-before will read a different buffer there.
    pub(super) fn marker_byte(&self, position: Value) -> Result<Option<ByteOffset>, Fault> {
        let Some(data::Object::Marker(marker)) = self.vm.object_if(position) else { return Ok(None) };
        let byte = self.vm.marker_byte(marker).ok().flatten()
            .ok_or_else(|| Fault::Error("Marker does not point anywhere".into()))?;
        Ok(Some(ByteOffset(byte)))
    }

    /// `Fchar_after` of POSITION, nil for point.
    pub fn character_after(&mut self, position: Value) -> Out {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let marker_byte = self.marker_byte(position)?;
        let scalar = if position == Value::NIL || marker_byte.is_some() {
            None
        } else if let Some(n) = position.integer_value() {
            Some(n)
        } else if self.bigint_value(position).is_some() {
            return Ok(Value::NIL);
        } else {
            return Err(Fault::Wrong("integer-or-marker-p", position));
        };
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let at = if let Some(position) = scalar {
            let Some(offset) = CharOffset::from_position(position).filter(|c| c.0 <= text.len_chars()) else {
                return Ok(Value::NIL);
            };
            text.byte_of_char(offset).map_err(Fault::Error)?
        } else {
            marker_byte.unwrap_or(text.point())
        };
        if !text.accessible().contains(&at) {
            return Ok(Value::NIL);
        }
        let character = text.char_at(at).map_err(Fault::Error)?;
        character.map_or(Ok(Value::NIL), |c| Value::integer(c).map_err(Fault::Error))
    }
}
