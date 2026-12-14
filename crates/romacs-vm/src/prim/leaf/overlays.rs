//! Buffer-owned overlay operations; no evaluation or collection at this boundary.
use super::{Fault, Leaf, Value};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::data::Object;

impl Leaf<'_> {
    pub fn overlay_buffer(&self, overlay: Value) -> std::result::Result<Value, Fault> {
        match self.vm.object(overlay) {
            Ok(Object::Overlay(o)) => Ok(o.buffer),
            _ => Err(Fault::Wrong("overlayp", overlay)),
        }
    }

    /// GNU keeps an overlay's plist newest-first (`overlay-put` prepends a
    /// new property); Romacs keeps insertion order, so the copy is reversed.
    pub fn overlay_plist(&mut self, overlay: Value) -> std::result::Result<Value, Fault> {
        let properties = match self.vm.object(overlay) {
            Ok(Object::Overlay(o)) => o.properties.clone(),
            _ => return Err(Fault::Wrong("overlayp", overlay)),
        };
        Ok(properties.into_iter().fold(Value::NIL, |tail, (key, value)| {
            let tail = self.cons(value, tail);
            self.cons(key, tail)
        }))
    }

    /// The current buffer's overlays in GNU's interval-tree order
    /// (buffer.c:4045): by start, and among equal starts newest first.
    pub fn current_overlays(&mut self) -> std::result::Result<Vec<Value>, Fault> {
        let buffer = self.current_buffer()?;
        let Some(b) = self.vm.overlay_store(buffer) else { return Ok(Vec::new()) };
        let mut keyed = Vec::with_capacity(b.overlay_values.len());
        for (&id, &overlay) in &b.overlay_values {
            let start = b.store().overlays().range(id).map_or(0, |r| r.start);
            keyed.push((start, std::cmp::Reverse(overlay.0), overlay));
        }
        keyed.sort_unstable_by_key(|&(start, newest, _)| (start, newest));
        Ok(keyed.into_iter().map(|(_, _, overlay)| overlay).collect())
    }

    pub fn delete_all_overlays(&mut self, buffer: Value) -> std::result::Result<Value, Fault> {
        let buffer = self.decode_buffer(buffer)?;
        self.vm.clear_overlay_index(buffer).map_err(Fault::Error)?;
        Ok(Value::NIL)
    }

    pub fn previous_overlay_change(
        &mut self,
        position: Value,
    ) -> std::result::Result<Value, Fault> {
        let position = if let Some(n) = position.integer_value() {
            n
        } else if let Some(Object::Bignum(n)) = self.vm.object_if(position) {
            if n.sign() == num_bigint::Sign::Minus {
                i64::MIN
            } else {
                i64::MAX
            }
        } else {
            match self.marker_position(position) {
                Some(Some(n)) => n,
                Some(None) => return Err(Fault::Error("Marker does not point anywhere".into())),
                None => return Err(Fault::Wrong("integer-or-marker-p", position)),
            }
        };
        let buffer = self.decode_buffer(Value::NIL)?;
        if self.vm.overlay_store(buffer).is_some() { self.vm.mirror_shown(buffer).map_err(Fault::Error)?; }
        let Some(b) = self.vm.overlay_store(buffer) else {
            let Object::ByteBuffer(b) = self.vm.object(buffer).map_err(Fault::Error)? else {
                unreachable!("decode_buffer validated the buffer")
            };
            return Value::integer(CharOffset(b.restriction.start.0).position()).map_err(Fault::Error);
        };
        // GNU bounds the search below by BEGV, not above by ZV. POS can
        // lie outside the buffer, so clamp only for character-to-byte conversion.
        let cutoff = if position <= 1 {
            0
        } else if let Some(at) = CharOffset::from_position(position).filter(|at| at.0 <= b.len_chars()) {
            b.byte_of_char(at).map_err(Fault::Error)?.0
        } else {
            b.len_bytes().saturating_add(1)
        };
        let previous = b.store().overlays().previous_change(
            b.overlay_owner,
            cutoff,
            b.accessible().start.0,
        );
        let previous = b.char_of_byte(ByteOffset(previous)).map_err(Fault::Error)?;
        Value::integer(previous.position()).map_err(Fault::Error)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn previous_overlay_change_uses_the_lower_limit_and_full_text() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        vm.install_lisp_prelude()?;
        let result = vm.eval_source_raw(r#"
            (progn
              (insert "aéδ漢bc")
              (make-overlay 2 4)
              (make-overlay 5 7)
              (let ((m (copy-marker 6)))
                (narrow-to-region 3 5)
                (list
                 (previous-overlay-change -1000000000000000000000000)
                 (previous-overlay-change 0)
                 (previous-overlay-change 1)
                 (previous-overlay-change 3)
                 (previous-overlay-change 4)
                 (previous-overlay-change 5)
                 (previous-overlay-change m)
                 (previous-overlay-change 7)
                 (previous-overlay-change 8)
                 (previous-overlay-change 1000000000000000000000000)
                 (condition-case err (previous-overlay-change (make-marker)) (error (car err)))
                 (condition-case err (previous-overlay-change nil) (wrong-type-argument (car (cdr err)))))))"#)?;
        assert_eq!(vm.display(result)?, "(3 3 3 3 3 4 5 5 7 7 error integer-or-marker-p)");
        Ok(())
    }
}
