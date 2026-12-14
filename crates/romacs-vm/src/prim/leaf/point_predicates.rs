//! Owned scalar snapshot; no buffer borrow escapes this non-collecting leaf.
use super::{Fault, Leaf, Value, point_position::buffer_offset};
use std::ops::Range;

impl Leaf<'_> {
    pub fn following_character(&mut self) -> std::result::Result<Value, Fault> {
        let text = self.vm.current_text().map_err(Fault::Error)?;
        let point = text.point();
        let code = if point >= text.accessible().end {
            0
        } else {
            text.char_at(point).map_err(Fault::Error)?.unwrap_or(0)
        };
        Value::integer(code).map_err(Fault::Error)
    }

    pub fn character_before(&mut self, position: Value) -> std::result::Result<Value, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let marker_byte = self.marker_byte(position)?;
        let scalar = if position == Value::NIL || marker_byte.is_some() {
            None
        } else if let Some(n) = position.integer_value() {
            Some(n)
        } else {
            let n = self.bigint_value(position).ok_or_else(|| Fault::Wrong("integer-or-marker-p", position))?;
            Some(i64::try_from(&n).unwrap_or(if n.sign() == num_bigint::Sign::Minus { i64::MIN } else { i64::MAX }))
        };
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let accessible = text.accessible();
        let at = if let Some(p) = scalar {
            let (beginning, end) = text.bounds().map_err(Fault::Error)?;
            if p <= beginning || p > end {
                return Ok(Value::NIL);
            }
            text.byte_of_char(buffer_offset(p)?).map_err(Fault::Error)?
        } else {
            marker_byte.unwrap_or(text.point())
        };
        if at <= accessible.start || at > accessible.end {
            return Ok(Value::NIL);
        }
        let result = text.char_before(at).map_err(Fault::Error)?;
        result.map_or(Ok(Value::NIL), |c| Value::integer(c).map_err(Fault::Error))
    }

    /// The current buffer's index, point and accessible region, in bytes.
    fn point_in_region(&mut self) -> std::result::Result<(usize, usize, Range<usize>), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let accessible = text.accessible();
        Ok((index, text.point().0, accessible.start.0..accessible.end.0))
    }

    /// Whether byte AT of buffer INDEX is a newline. As GNU's bolp and eolp
    /// test the adjacent byte: a newline is one byte in the multibyte form
    /// and never part of another character, so no position is converted.
    fn newline_byte(&self, index: usize, at: usize) -> bool {
        self.vm.text_at(index).is_ok_and(|t| t.newline_at(at))
    }

    /// Whether point is at the accessible region's (beginning, end).
    pub fn point_at_bounds(&mut self) -> std::result::Result<(bool, bool), Fault> {
        let (_, point, region) = self.point_in_region()?;
        Ok((point == region.start, point == region.end))
    }

    /// Whether point begins a line: at the accessible beginning or after a newline.
    pub fn point_at_line_start(&mut self) -> std::result::Result<bool, Fault> {
        let (index, point, region) = self.point_in_region()?;
        Ok(point == region.start || self.newline_byte(index, point - 1))
    }

    /// Whether point ends a line: at the accessible end or before a newline.
    pub fn point_at_line_end(&mut self) -> std::result::Result<bool, Fault> {
        let (index, point, region) = self.point_in_region()?;
        Ok(point == region.end || self.newline_byte(index, point))
    }
}

impl Leaf<'_> {
    /// fns.c `Fline_number_at_pos`: one more than the newlines from the
    /// accessible start (the buffer start when ABSOLUTE) to POSITION.
    pub fn line_number_at_pos(&mut self, position: Value, absolute: Value) -> std::result::Result<Value, Fault> {
        // display_count_lines: with `selective-display' t, a CR ends a line too.
        let name = self.intern("selective-display");
        let selective = self.variable_value(name)?.is_some_and(|v| v != Value::NIL && v.integer_value().is_none());
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let end = text.z().map_err(Fault::Error)?;
        let mut pos = match self.marker_position(position) {
            Some(Some(n)) => n,
            Some(None) => return Err(Fault::Error("Marker does not point anywhere".into())),
            None if position == Value::NIL => text.pt().map_err(Fault::Error)?,
            None => {
                let pos = position.integer_value().ok_or_else(|| Fault::Wrong("fixnump", position))?;
                if !(1..=end).contains(&pos) {
                    return Err(Fault::Range3(position, Value::expect_fixnum(1), Value::integer(end).map_err(Fault::Error)?));
                }
                pos
            }
        };
        let (low, high) = text.bounds().map_err(Fault::Error)?;
        let start = if absolute == Value::NIL { pos = pos.clamp(low, high); low } else { 1 };
        let byte = |c| text.byte_of_char(buffer_offset(c)?).map(|b| b.0).map_err(Fault::Error);
        let (from, to) = (byte(start)?, byte(pos.max(start))?);
        let newlines = if selective {
            let mut count = 0;
            let _ = text.for_each_chunk::<std::convert::Infallible>(from..to, |chunk, _| {
                count += memchr::memchr2_iter(b'\n', b'\r', chunk).count();
                Ok(true)
            });
            count
        } else {
            let store = text.store_text();
            store.line_of_byte(to) - store.line_of_byte(from)
        };
        Value::integer(newlines + 1).map_err(Fault::Error)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn line_numbers_across_chunks_count_cr_only_under_selective_display() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (insert "α\n" (make-string 70000 97) "\rβ\nγ")
            (narrow-to-region 3 (point-max))
            (list (line-number-at-pos) (line-number-at-pos nil t)
                  (progn (setq selective-display t) (line-number-at-pos nil t))))"#)?;
        assert_eq!(vm.display(result)?, "(2 3 4)");
        Ok(())
    }

    #[test]
    fn line_numbers_and_adjacent_characters_respect_narrowing() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (setq selective-display t)
            (insert "α\nβ\rγ\nδ")
            (narrow-to-region 3 6)
            (list (line-number-at-pos 1) (line-number-at-pos 6)
                  (line-number-at-pos 6 t)
                  (char-before 3) (char-before 4) (char-after 5) (char-after 6)
                  (condition-case e (line-number-at-pos 9) (error e))))"#)?;
        assert_eq!(vm.display(result)?, "(1 2 3 nil 946 947 nil (args-out-of-range 9 1 8))");
        Ok(())
    }
}
