//! Directional property and overlay boundaries, in the buffer's own bytes.
use crate::{
    Result, Value, Vm, annotations::{AnnotatedBuffer, key_boundary}, coordinates::ByteOffset,
    properties::Key, text_access::TextRef,
};
use romacs_store::Dir::{self, Backward, Forward};

impl AnnotatedBuffer {
    pub(super) fn overlay_boundary(&self, dir: Dir, at: ByteOffset, limit: ByteOffset) -> ByteOffset {
        let overlays = self.store().overlays();
        ByteOffset(match dir {
            Forward => overlays.next_change(self.overlay_owner, at.0, limit.0),
            Backward => overlays.previous_change(self.overlay_owner, at.0, limit.0),
        })
    }
}

impl Vm {
    /// Union overlay query mask for KEYS on BUFFER, or 0 when BUFFER has no
    /// overlays whose properties can affect KEYS (O(1) skip for unrelated
    /// overlays such as `'face` during `'invisible` or `'display` walks).
    fn keys_overlay_mask(&self, buffer: Value, keys: &[Key]) -> u64 {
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

    pub(crate) fn next_keys_change(&self, buffer: Value, span: (i64, i64), keys: &[Key]) -> Result<i64> {
        self.keys_change(buffer, Forward, span, keys, self.keys_overlay_mask(buffer, keys))
    }

    /// When fontification leaves a position unfontified, GNU's
    /// `compute_stop_pos` also stops at every overlay endpoint.
    pub(crate) fn next_keys_or_overlay_change(&self, buffer: Value, span: (i64, i64), keys: &[Key]) -> Result<i64> {
        self.keys_change(buffer, Forward, span, keys, u64::MAX)
    }

    pub(crate) fn previous_keys_change(&self, buffer: Value, span: (i64, i64), keys: &[Key]) -> Result<i64> {
        self.keys_change(buffer, Backward, span, keys, self.keys_overlay_mask(buffer, keys))
    }

    /// The command loop supplies buffer positions and asks for at least one step.
    fn keys_change(
        &self, buffer: Value, dir: Dir, (pos, limit): (i64, i64), keys: &[Key], mask: u64,
    ) -> Result<i64> {
        let text = self.text(buffer)?;
        let (at, end) = (text.byte_of_position(pos)?, text.byte_of_position(limit)?);
        if dir == Forward && let TextRef::Unibyte(b) = text {
            let shown = b.shown().ok_or("unibyte buffer not mirrored")?;
            if at.max(end).0 > shown.len_chars() { return Err("index out of range".into()); }
        }
        let edge = self.char_boundary(buffer, dir, (at, end), Some(keys), mask)?;
        let next = text.position(edge)?;
        Ok(match dir {
            Forward => next.max(pos + 1).min(limit),
            Backward => next.min(pos - 1).max(limit),
        })
    }

    /// Search text runs in the buffer's own bytes. Only the overlay search
    /// needs to translate unibyte positions through the display mirror.
    pub(super) fn char_boundary(
        &self, buffer: Value, dir: Dir, (at, limit): (ByteOffset, ByteOffset), keys: Option<&[Key]>, mask: u64,
    ) -> Result<ByteOffset> {
        let runs = self.text(buffer)?.prop_store().props();
        let edge = key_boundary(runs, dir, at, limit, keys);
        if mask == 0 { return Ok(edge); }
        match dir {
            Forward => self.next_overlay_change_masked_own(buffer, at, edge, mask),
            Backward => self.previous_overlay_change_masked_own(buffer, at, edge, mask),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Vm, properties::Key};

    fn buffer_with_overlays(mb: &str) -> Vm {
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
        vm
    }

    #[test]
    fn keys_change_skips_unrelated_overlays_and_preserves_category_and_aliases() {
        for mb in ["t", "nil"] {
            let mut vm = buffer_with_overlays(mb);
            let buf = vm.buffer_cell();
            vm.mirror_shown(buf).unwrap();
            let inv = Key::of(vm.intern("invisible")).unwrap();
            let inv_keys = [inv, Key::CATEGORY];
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
            // Empty keys skip everything.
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
