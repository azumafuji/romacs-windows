//! The point primitives' general case (prims/point.rs): what their in-place
//! case (`crate::point_reads`) leaves, a unibyte buffer, a marker or a
//! bignum argument, and the first buffer made.
use super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::point_reads::InPlace;
use crate::prim::Out;

impl Leaf<'_> {
    /// A line boundary without moving point (GNU editfns.c).
    pub fn line_boundary_position(&mut self, count: Value, end: bool) -> Out {
        let byte = self.line_boundary_byte(count, end)?;
        self.position_of_byte(byte)
    }
    /// The position of byte BYTE of the current buffer's text.
    pub(crate) fn position_of_byte(&mut self, byte: usize) -> Out {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let position = match &self.vm.objects[index] {
            data::Object::Buffer(b) => b.char_of_byte(crate::coordinates::ByteOffset(byte)).map_err(Fault::Error)?.0,
            _ => byte,
        };
        Value::integer(position as i64 + 1).map_err(Fault::Error)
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
    #[inline(always)]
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
        Value::integer(size as i64).map_err(Fault::Error)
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
        let c = self.integer_or_marker(position)?.saturating_sub(1).max(0);
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let at = {
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            let c = (c as usize).min(text.len_chars());
            let r = text.accessible();
            text.byte_of_char(CharOffset(c)).map_err(Fault::Error)?.clamp(r.start, r.end)
        };
        self.vm.put_point(index, at)?;
        Ok(position)
    }

    /// `Fchar_after` of POSITION, nil for point: a marker's byte position,
    /// from the marker's own buffer, is read against this buffer's
    /// accessible region.
    pub fn character_after(&mut self, position: Value) -> Out {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let marker_byte = match self.vm.object_if(position) {
            Some(data::Object::Marker(marker)) => {
                let gone = || Fault::Error("Marker does not point anywhere".into());
                let anchor = marker.anchor.ok_or_else(gone)?;
                let owner = self.vm.marker_anchors(marker.buffer).map_err(|_| gone())?;
                Some(owner.resolve(anchor).ok_or_else(gone)?)
            }
            _ => None,
        };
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
        let at = match scalar {
            Some(c) if c < 1 || (c - 1) as usize > text.len_chars() => return Ok(Value::NIL),
            Some(c) => text
                .byte_of_char(CharOffset((c - 1) as usize))
                .map_err(Fault::Error)?,
            None => ByteOffset(marker_byte.unwrap_or(text.point().0)),
        };
        if !text.accessible().contains(&at) {
            return Ok(Value::NIL);
        }
        let character = text.char_at(at).map_err(Fault::Error)?;
        Ok(character.map_or(Value::NIL, |c| Value::integer(c).expect("a character is a fixnum")))
    }
}
