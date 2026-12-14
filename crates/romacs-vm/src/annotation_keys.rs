//! Walks over the places a char property may change: the runs of the
//! text properties that decide it and the overlays' ends, each step one
//! store query, so a walk costs the boundaries it passes.
use crate::{
    coordinates::{ByteOffset, CharOffset},
    data::Object,
    Result, Value, Vm,
};

/// Position N's offset from the buffer start.
fn offset(n: i64) -> Result<CharOffset> {
    usize::try_from(n - 1).map(CharOffset).map_err(|_| "position out of range".into())
}

/// The position of offset AT from the buffer start.
fn position(at: CharOffset) -> Result<i64> {
    Ok(i64::try_from(at.0).map_err(|_| "position out of range".to_owned())? + 1)
}

impl Vm {
    /// Union overlay query mask for KEYS on BUFFER, or 0 when BUFFER has no
    /// overlays whose properties can affect KEYS (O(1) skip for unrelated
    /// overlays such as `'face` during `'invisible` or `'display` walks).
    fn keys_overlay_mask(&self, buffer: Value, keys: &[crate::properties::Key]) -> u64 {
        let owner_mask = self.owner_overlay_prop_mask(buffer);
        if owner_mask == 0 || keys.is_empty() {
            return 0;
        }
        let mut mask = 0u64;
        for &key in keys {
            mask |= self.overlay_query_mask(key.symbol());
            if mask == u64::MAX {
                return u64::MAX;
            }
        }
        if (owner_mask & mask) == 0 { 0 } else { mask }
    }

    /// The first position after POS, at most END, of BUFFER where a text
    /// property named in KEYS or an overlay carrying a matching key/alias/
    /// `category` may change.
    pub(crate) fn next_keys_change(&self, buffer: Value, (pos, end): (i64, i64), keys: &[crate::properties::Key]) -> Result<i64> {
        self.next_keys_change_with_mask(buffer, (pos, end), keys, None)
    }

    /// Like [`Self::next_keys_change`], but also stops at every overlay
    /// endpoint regardless of its property mask (used when advancing past a
    /// position left unfontified by `fontification-functions`, matching GNU
    /// `compute_stop_pos`).
    pub(crate) fn next_keys_or_overlay_change(&self, buffer: Value, (pos, end): (i64, i64), keys: &[crate::properties::Key]) -> Result<i64> {
        self.next_keys_change_with_mask(buffer, (pos, end), keys, Some(u64::MAX))
    }

    fn next_keys_change_with_mask(
        &self,
        buffer: Value,
        (pos, end): (i64, i64),
        keys: &[crate::properties::Key],
        overlay_mask: Option<u64>,
    ) -> Result<i64> {
        let text = self.shown_text(buffer)?;
        let (at, limit) = (text.byte_of_char(offset(pos)?)?, text.byte_of_char(offset(end)?)?);
        let text_next = match self.object_if(buffer) {
            Some(Object::Buffer(b)) => keys.iter().fold(limit, |next, key| {
                next.min(ByteOffset(b.store().props().single_prop_change(
                    romacs_store::Dir::Forward, at.0, next.0, crate::store_val::store_key(*key),
                ).0))
            }),
            Some(Object::ByteBuffer(b)) => {
                let end_m = limit.min(ByteOffset(text.len_bytes()));
                let (at_own, end_own) = (text.char_of_byte(at)?.0, text.char_of_byte(end_m)?.0);
                let next_own = keys.iter().fold(end_own, |next, key| {
                    next.min(b.store().props().single_prop_change(
                        romacs_store::Dir::Forward, at_own, next, crate::store_val::store_key(*key),
                    ).0)
                });
                text.byte_of_char(CharOffset(next_own))?.min(end_m)
            }
            _ => return Ok(position(text.char_of_byte(self.next_property_boundary(buffer, at, limit)?.min(limit))?)?.max(pos + 1).min(end)),
        };
        let mask = overlay_mask.unwrap_or_else(|| self.keys_overlay_mask(buffer, keys));
        let next = if mask == 0 {
            text_next
        } else if let Some(o) = self.overlay_store(buffer) {
            text_next.min(ByteOffset(o.store().overlays().next_change_masked(o.overlay_owner, at.0, text_next.0, mask)))
        } else {
            text_next
        };
        Ok(position(text.char_of_byte(next.min(limit))?)?.max(pos + 1).min(end))
    }

    /// `next_keys_change` backward: the last position before POS, at
    /// least FLOOR, of BUFFER where a text property named in KEYS or an
    /// overlay carrying a matching key/alias/`category` may change.
    pub(crate) fn previous_keys_change(&self, buffer: Value, (pos, floor): (i64, i64), keys: &[crate::properties::Key]) -> Result<i64> {
        let text = match self.object_if(buffer) {
            Some(Object::Buffer(b)) => {
                let (at, low) = (b.byte_of_char(offset(pos)?)?, b.byte_of_char(offset(floor)?)?);
                let props = b.store().props();
                let found = keys.iter().fold(low, |p, key| {
                    p.max(ByteOffset(props.single_prop_change(
                        romacs_store::Dir::Backward, at.0, p.0, crate::store_val::store_key(*key),
                    ).0))
                });
                position(b.char_of_byte(found)?)?
            }
            Some(Object::ByteBuffer(b)) => {
                let (at, low) = (offset(pos)?.0, offset(floor)?.0);
                let props = b.store().props();
                let found = keys.iter().fold(low, |p, key| {
                    p.max(props.single_prop_change(
                        romacs_store::Dir::Backward, at, p, crate::store_val::store_key(*key),
                    ).0)
                });
                position(CharOffset(found))?
            }
            _ => return Err("buffer required".into()),
        };
        let mask = self.keys_overlay_mask(buffer, keys);
        let overlay = if mask == 0 {
            floor
        } else if let Some(o) = self.overlay_store(buffer) {
            let low_pos = text.clamp(floor, pos);
            let (at, low) = (o.byte_of_char(offset(pos)?)?, o.byte_of_char(offset(low_pos)?)?);
            position(o.char_of_byte(ByteOffset(o.store().overlays().previous_change_masked(o.overlay_owner, at.0, low.0, mask)))?)?
        } else {
            floor
        };
        Ok(text.max(overlay).min(pos - 1).max(floor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::properties::Key;

    #[test]
    fn keys_change_skips_unrelated_overlays_and_preserves_category_and_aliases() {
        for mb in ["t", "nil"] {
            let mut vm = Vm::new();
            vm.eval_source_raw(&format!(
                r"(progn
                    (set-buffer-multibyte {mb})
                    (insert (make-string 100 ?a))
                    (let ((i 1))
                      (while (< i 95)
                        (let ((ov (make-overlay i (+ i 2))))
                          (overlay-put ov 'face 'bold))
                        (setq i (+ i 3))))
                    (setq ov-inv (make-overlay 30 40))
                    (overlay-put ov-inv 'invisible t)
                    (setq ov-cat (make-overlay 50 60))
                    (overlay-put ov-cat 'category 'my-inv-cat)
                    (setq ov-alias (make-overlay 70 80))
                    (overlay-put ov-alias 'my-inv-alias t))",
            ))
            .unwrap();
            let buf = vm.buffer_cell();
            vm.mirror_shown(buf).unwrap();
            let inv = Key::of(vm.intern("invisible")).unwrap();
            let inv_keys = vec![inv, Key::CATEGORY];
            // Only invisible (30, 40) and category (50, 60) should be seen, skipping all 'face overlays.
            assert_eq!(vm.next_keys_change(buf, (1, 101), &inv_keys).unwrap(), 30);
            assert_eq!(vm.next_keys_change(buf, (30, 101), &inv_keys).unwrap(), 40);
            assert_eq!(vm.next_keys_change(buf, (40, 101), &inv_keys).unwrap(), 50);
            assert_eq!(vm.next_keys_change(buf, (50, 101), &inv_keys).unwrap(), 60);
            assert_eq!(vm.next_keys_change(buf, (60, 101), &inv_keys).unwrap(), 101);
            assert_eq!(vm.previous_keys_change(buf, (101, 1), &inv_keys).unwrap(), 60);
            assert_eq!(vm.previous_keys_change(buf, (60, 1), &inv_keys).unwrap(), 50);
            assert_eq!(vm.previous_keys_change(buf, (50, 1), &inv_keys).unwrap(), 40);
            assert_eq!(vm.previous_keys_change(buf, (40, 1), &inv_keys).unwrap(), 30);
            assert_eq!(vm.previous_keys_change(buf, (30, 1), &inv_keys).unwrap(), 1);
            // Empty keys skips everything.
            assert_eq!(vm.next_keys_change(buf, (1, 101), &[]).unwrap(), 101);
            assert_eq!(vm.previous_keys_change(buf, (101, 1), &[]).unwrap(), 1);
            // Dynamic alias maps invisible -> my-inv-alias (70..80).
            vm.eval_source_raw("(setq char-property-alias-alist '((invisible my-inv-alias)))").unwrap();
            assert_eq!(vm.next_keys_change(buf, (60, 101), &inv_keys).unwrap(), 70);
            assert_eq!(vm.previous_keys_change(buf, (101, 1), &inv_keys).unwrap(), 80);
            // After removing invisible/category/alias overlays, only 'face remains -> O(1) full skip.
            vm.eval_source_raw("(progn (delete-overlay ov-inv) (delete-overlay ov-cat) (delete-overlay ov-alias))").unwrap();
            assert_eq!(vm.next_keys_change(buf, (1, 101), &inv_keys).unwrap(), 101);
            assert_eq!(vm.previous_keys_change(buf, (101, 1), &inv_keys).unwrap(), 1);
        }
    }
}
