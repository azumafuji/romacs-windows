//! 64-bit overlay property-mask monoid helpers and lazy bidirectional
//! char-property change streaming (shared by multibyte and unibyte buffers).

use crate::{
    Result, Value, Vm,
    coordinates::{ByteOffset, CharOffset},
    data::Object,
};

/// Conservative fallback bit reserved for overlays carrying `category` or any
/// non-symbol property key. Uses `Key::CATEGORY`'s exact collision-free bit (bit 3).
#[inline]
pub(super) fn opaque_overlay_bit() -> u64 {
    romacs_store::props::key_bit(crate::store_val::store_key(crate::properties::Key::CATEGORY))
}

/// Exact collision-free bit union of overlay properties that can show more than
/// a face (`display`, `invisible`, strings, prefixes, line height/spacing) or
/// conceal them via `category` / non-symbol keys.
#[inline]
pub(crate) fn overlay_display_non_face_mask() -> u64 {
    use crate::properties::Key;
    const KEYS: [Key; 9] = [
        Key::DISPLAY,
        Key::INVISIBLE,
        Key::CATEGORY,
        Key::BEFORE_STRING,
        Key::AFTER_STRING,
        Key::LINE_PREFIX,
        Key::WRAP_PREFIX,
        Key::LINE_HEIGHT,
        Key::LINE_SPACING,
    ];
    let mut mask = 0u64;
    for key in KEYS {
        mask |= romacs_store::props::key_bit(crate::store_val::store_key(key));
    }
    mask
}

/// Compute an overlay's 64-bit property-presence mask from its plist entries.
/// Any `category` entry (even with nil value, since `(put nil ...)` resolves)
/// or any non-symbol key with non-nil value sets the opaque fallback bit.
pub(super) fn overlay_prop_mask(properties: &[(Value, Value)]) -> u64 {
    let category = crate::properties::Key::CATEGORY.symbol();
    let opaque = opaque_overlay_bit();
    let mut mask = 0u64;
    for &(key, value) in properties {
        if key == category {
            mask |= opaque;
        } else if value != Value::NIL {
            mask |= match crate::properties::Key::of(key) {
                Some(k) => romacs_store::props::key_bit(crate::store_val::store_key(k)),
                None => opaque,
            };
        }
    }
    mask
}

impl Vm {
    /// Sync OVERLAY's 64-bit property mask into its buffer's overlay store.
    pub(super) fn sync_overlay_prop_mask(&mut self, overlay: Value) -> Result<()> {
        let o = self.overlay(overlay)?;
        let (buffer, id) = (o.buffer, o.id);
        let (Some(id), true) = (id, buffer != Value::NIL) else {
            return Ok(());
        };
        let mask = overlay_prop_mask(&o.properties);
        self.overlay_store_mut(buffer)?.store_mut().set_overlay_prop_mask(id, mask);
        Ok(())
    }

    /// Union overlay property mask for OBJECT's owner, or 0 when it has none.
    #[inline]
    pub(crate) fn owner_overlay_prop_mask(&self, object: Value) -> u64 {
        self.overlay_store(object)
            .map_or(0, |b| b.store().overlays().prop_mask(b.overlay_owner))
    }

    /// Union overlay query mask for KEYS on BUFFER, or 0 when BUFFER has no
    /// overlays whose properties can affect KEYS (O(1) skip for unrelated
    /// overlays such as `'face` during `'invisible`, `'display` or hook walks).
    pub(crate) fn keys_overlay_mask(&self, buffer: Value, keys: &[crate::properties::Key]) -> u64 {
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

    /// Conservative overlay mask for change hooks on BUFFER: insertions may
    /// fire `insert-in-front-hooks`, `insert-behind-hooks` or `modification-hooks`,
    /// while non-insertions only check `modification-hooks`. Returns 0 when no
    /// overlay in BUFFER can supply any of those hooks directly, via `category`,
    /// or via `char-property-alias-alist`.
    pub(crate) fn overlay_change_hooks_mask(&self, buffer: Value, insertion: bool) -> u64 {
        use crate::properties::Key;
        if insertion {
            self.keys_overlay_mask(buffer, &[Key::MODIFICATION_HOOKS, Key::INSERT_IN_FRONT_HOOKS, Key::INSERT_BEHIND_HOOKS])
        } else {
            self.keys_overlay_mask(buffer, &[Key::MODIFICATION_HOOKS])
        }
    }

    /// Query mask for PROPERTY on OBJECT, returning 0 immediately when OBJECT
    /// has no overlays with non-zero mask (avoids scanning `char-property-alias-alist`).
    #[inline]
    pub(super) fn overlay_query_mask_for(&self, object: Value, property: Value) -> u64 {
        if self.owner_overlay_prop_mask(object) == 0 {
            return 0;
        }
        self.overlay_query_mask(property)
    }

    /// First matching entry's alias list in `char-property-alias-alist` (via the
    /// built-in `Known::CharPropertyAliasAlist` slot), walking zero-allocation
    /// with Brent cycle detection and stopping at the first match (GNU `assq`).
    pub(super) fn alias_tail_for_prop(&self, property: Value) -> Result<Value> {
        let alist = self.textget_variables().0;
        let (mut tail, mut tortoise, mut step, mut power) = (alist, alist, 0usize, 1usize);
        while tail != Value::NIL {
            let (entry, next) = self.cons_pair(tail)?;
            if let Ok((key, aliases)) = self.cons_pair(entry)
                && key == property
            {
                return Ok(aliases);
            }
            if next == tortoise {
                return Err("circular list".into());
            }
            step += 1;
            if step == power {
                tortoise = next;
                power = power.saturating_mul(2);
                step = 0;
            }
            tail = next;
        }
        Ok(Value::NIL)
    }

    /// Walk a proper alias list zero-allocation with Brent cycle detection until
    /// `f` returns `Some(hit)` or the list ends.
    pub(super) fn visit_alias_list(
        &self,
        aliases: Value,
        mut f: impl FnMut(Value) -> Option<Value>,
    ) -> Result<Option<Value>> {
        let (mut tail, mut tortoise, mut step, mut power) = (aliases, aliases, 0usize, 1usize);
        while tail != Value::NIL {
            let (alias, next) = self.cons_pair(tail)?;
            if let Some(hit) = f(alias) {
                return Ok(Some(hit));
            }
            if next == tortoise {
                return Err("circular list".into());
            }
            step += 1;
            if step == power {
                tortoise = next;
                power = power.saturating_mul(2);
                step = 0;
            }
            tail = next;
        }
        Ok(None)
    }

    /// 64-bit query mask for PROPERTY: its own bit (if symbol), the opaque
    /// `category`/non-symbol bit, and every symbol alias in the first matching
    /// entry of `char-property-alias-alist` (falling back to `u64::MAX` on
    /// improper/circular lists).
    pub(super) fn overlay_query_mask(&self, property: Value) -> u64 {
        let mut mask = opaque_overlay_bit();
        if let Some(k) = crate::properties::Key::of(property) {
            mask |= romacs_store::props::key_bit(crate::store_val::store_key(k));
        }
        let Ok(aliases) = self.alias_tail_for_prop(property) else {
            return u64::MAX;
        };
        if self.visit_alias_list(aliases, |alias| {
            if let Some(k) = crate::properties::Key::of(alias) {
                mask |= romacs_store::props::key_bit(crate::store_val::store_key(k));
            }
            None
        }).is_err() {
            return u64::MAX;
        }
        mask
    }

    /// Next overlay endpoint strictly after AT, at most LIMIT, matching MASK,
    /// in OBJECT's own byte coordinates.
    pub(super) fn next_overlay_change_masked_own(
        &self,
        object: Value,
        at: ByteOffset,
        limit: ByteOffset,
        mask: u64,
    ) -> Result<ByteOffset> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => Ok(ByteOffset(
                b.store().overlays().next_change_masked(b.overlay_owner, at.0, limit.0, mask),
            )),
            Some(Object::ByteBuffer(b)) => {
                let Some(shown) = b.shown() else { return Ok(limit); };
                let overlays = shown.store().overlays();
                if mask != u64::MAX && (overlays.prop_mask(shown.overlay_owner) & mask) == 0 {
                    return Ok(limit);
                }
                let at_m = shown.byte_of_char(CharOffset(at.0))?;
                let lim_m = shown.byte_of_char(CharOffset(limit.0))?;
                let next_m = overlays.next_change_masked(shown.overlay_owner, at_m.0, lim_m.0, mask);
                Ok(ByteOffset(shown.char_of_byte(ByteOffset(next_m))?.0))
            }
            _ => self.next_overlay_change_byte(object, at),
        }
    }

    /// Previous overlay endpoint strictly before AT, at least FLOOR, matching
    /// MASK, in OBJECT's own byte coordinates.
    pub(super) fn previous_overlay_change_masked_own(
        &self,
        object: Value,
        at: ByteOffset,
        floor: ByteOffset,
        mask: u64,
    ) -> Result<ByteOffset> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => Ok(ByteOffset(
                b.store().overlays().previous_change_masked(b.overlay_owner, at.0, floor.0, mask),
            )),
            Some(Object::ByteBuffer(b)) => {
                let Some(shown) = b.shown() else { return Ok(floor); };
                let overlays = shown.store().overlays();
                if mask != u64::MAX && (overlays.prop_mask(shown.overlay_owner) & mask) == 0 {
                    return Ok(floor);
                }
                let at_m = shown.byte_of_char(CharOffset(at.0))?;
                let floor_m = shown.byte_of_char(CharOffset(floor.0))?;
                let prev_m = overlays.previous_change_masked(shown.overlay_owner, at_m.0, floor_m.0, mask);
                Ok(ByteOffset(shown.char_of_byte(ByteOffset(prev_m))?.0))
            }
            _ => Err("buffer required".into()),
        }
    }

    /// Convert `(position, floor)` 1-based positions to OBJECT's own byte bounds
    /// for backward char-property change streaming.
    pub(super) fn previous_change_bounds(
        &self,
        object: Value,
        position: i64,
        floor: i64,
    ) -> Result<(ByteOffset, ByteOffset)> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => {
                let byte = |n: i64| b.byte_of_char(CharOffset(usize::try_from(n.saturating_sub(1)).unwrap_or(0).min(b.len_chars())));
                Ok((byte(position)?.min(b.accessible().end), byte(floor)?))
            }
            Some(Object::ByteBuffer(b)) => {
                let byte = |n: i64| ByteOffset(usize::try_from(n.saturating_sub(1)).unwrap_or(0).min(b.len_bytes()));
                Ok((byte(position).min(b.restriction.end), byte(floor)))
            }
            _ => Err("buffer required".into()),
        }
    }

    /// PROPERTY of the character immediately before AT in OBJECT (multibyte or unibyte),
    /// reusing precomputed overlay query mask `ov_mask` across the walk.
    fn char_property_before_own(
        &self,
        object: Value,
        at: ByteOffset,
        property: Value,
        window: Option<Value>,
        ov_mask: u64,
    ) -> Result<Value> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => {
                let before = b.body().char_start_before(at.0);
                Ok(self.char_property_at_byte_masked(object, before, property, window, Some(ov_mask))?.0)
            }
            Some(Object::ByteBuffer(b)) => {
                let before = at.0 - 1;
                if let Some(shown) = b.shown() {
                    let byte = shown.byte_of_char(CharOffset(before))?.0;
                    Ok(self.char_property_at_byte_masked(object, byte, property, window, Some(ov_mask))?.0)
                } else {
                    let raw = self.annotation_raw(object, before + 1)?;
                    self.annotation_resolve(&raw, property)
                }
            }
            _ => Err("buffer required".into()),
        }
    }

    /// Last byte in `(floor, at)` where PROPERTY of the character before it in
    /// OBJECT (multibyte or unibyte, filtered by WINDOW if given) differs from
    /// INITIAL. Streams lazily over deciding text runs and masked overlays,
    /// polling for quit every 1024 steps.
    pub(crate) fn previous_value_change_with<E>(
        &mut self,
        (object, property, initial): (Value, Value, Value),
        (mut at, floor): (ByteOffset, ByteOffset),
        window: Option<Value>,
        mut poll: impl FnMut(&mut Self) -> std::result::Result<(), E>,
        err: impl Fn(String) -> E,
    ) -> std::result::Result<Option<ByteOffset>, E> {
        let keys = self.deciding_keys(property).ok();
        let ov_mask = self.overlay_query_mask_for(object, property);
        let mut steps = 0u32;
        while at > floor {
            if steps.is_multiple_of(1024) {
                poll(self)?;
            }
            steps = steps.wrapping_add(1);
            let text = match (&keys, self.object_prop_runs(object)) {
                (Some(keys), Some(runs)) => keys.iter().fold(floor, |p, &k| {
                    p.max(ByteOffset(runs.single_prop_change(
                        romacs_store::Dir::Backward,
                        at.0,
                        p.0,
                        crate::store_val::store_key(k),
                    ).0))
                }),
                _ => self.property_previous_text_boundary(object, at, floor),
            };
            let overlay = self.previous_overlay_change_masked_own(object, at, text, ov_mask).map_err(&err)?;
            let previous = text.max(overlay);
            if previous <= floor {
                return Ok(None);
            }
            let value = self.char_property_before_own(object, previous, property, window, ov_mask).map_err(&err)?;
            if value != initial {
                return Ok(Some(previous));
            }
            at = previous;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_mask_tracks_put_clear_category_alias_and_non_symbol_keys() {
        let mut vm = Vm::new();
        vm.eval_source(r#"(progn
            (insert "0123456789abcdefghij")
            (setq ov-face (make-overlay 2 18))
            (overlay-put ov-face 'face 'bold)
            (setq ov-cat (make-overlay 5 10))
            (overlay-put ov-cat 'category 'my-late-cat)
            (setq ov-nil-cat (make-overlay 11 13))
            (overlay-put ov-nil-cat 'category nil)
            (setq ov-alias (make-overlay 14 16))
            (overlay-put ov-alias 'my-alias 'aliased-val)
            (setq ov-nonsym (make-overlay 16 18))
            (setq my-cons-key (cons 1 2))
            (overlay-put ov-nonsym my-cons-key 'cons-val))"#).unwrap();

        // Late mutation of category symbol plist must be observed immediately.
        vm.eval_source_raw("(put 'my-late-cat 'invisible t)").unwrap();
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 1 'invisible)").unwrap().integer_value(), Some(5));
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 5 'invisible)").unwrap().integer_value(), Some(10));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 21 'invisible)").unwrap().integer_value(), Some(10));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 10 'invisible)").unwrap().integer_value(), Some(5));
        let buf = vm.buffer_cell();
        let inv = vm.intern("invisible");
        assert!(!vm.char_property_absent(buf, inv, 0..20));

        // Category nil resolves (put nil ...).
        vm.eval_source_raw("(put nil 'late-nil-prop 'from-nil)").unwrap();
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 1 'late-nil-prop)").unwrap().integer_value(), Some(11));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 21 'late-nil-prop)").unwrap().integer_value(), Some(13));
        vm.eval_source_raw("(put nil 'late-nil-prop nil)").unwrap();

        // char-property-alias-alist dynamically bound.
        assert_eq!(
            vm.eval_source_raw("(equal (let ((char-property-alias-alist '((target my-alias)))) (list (next-single-char-property-change 1 'target) (previous-single-char-property-change 21 'target) (get-char-property 14 'target))) '(14 16 aliased-val))").unwrap(),
            Value::TRUE,
        );

        // Non-symbol key.
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 1 my-cons-key)").unwrap().integer_value(), Some(16));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 21 my-cons-key)").unwrap().integer_value(), Some(18));
        assert_eq!(vm.eval_source_raw("(get-char-property 16 my-cons-key)").unwrap(), vm.intern("cons-val"));

        // Deleting opaque overlays and clearing a property restores exact face-only root mask.
        vm.eval_source_raw(r"(progn
            (delete-overlay ov-cat)
            (delete-overlay ov-nil-cat)
            (delete-overlay ov-alias)
            (overlay-put ov-nonsym my-cons-key nil)
            (overlay-put ov-face 'invisible t)
            (overlay-put ov-face 'invisible nil))").unwrap();
        let b = vm.annotated(buf).unwrap();
        let face_bit = romacs_store::props::key_bit(crate::store_val::store_key(crate::properties::Key::FACE));
        assert_eq!(b.store().overlays().prop_mask(b.overlay_owner), face_bit);
        assert!(vm.char_property_absent(buf, inv, 0..20));
    }

    #[test]
    fn unibyte_previous_single_char_property_change_streams_with_raw_bytes_and_overlays() {
        let mut vm = Vm::new();
        vm.eval_source_raw(r"(progn
            (set-buffer-multibyte nil)
            (insert (unibyte-string ?a ?b #xff ?c ?d #xfe ?e ?f))
            (put-text-property 2 5 'tag 'txt)
            (let ((ov1 (make-overlay 4 7))
                  (ov2 (make-overlay 1 9)))
              (overlay-put ov1 'tag 'ov)
              (overlay-put ov2 'face 'bold)))").unwrap();
        // Positions: 1=nil, 2=txt, 3=txt, 4=ov, 5=ov, 6=ov, 7=nil, 8=nil
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 9 'tag)").unwrap().integer_value(), Some(7));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 7 'tag)").unwrap().integer_value(), Some(4));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 4 'tag)").unwrap().integer_value(), Some(2));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 2 'tag)").unwrap().integer_value(), Some(1));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 9 'tag nil 5)").unwrap().integer_value(), Some(7));
        assert_eq!(vm.eval_source_raw("(previous-single-char-property-change 7 'tag nil 5)").unwrap().integer_value(), Some(5));
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 1 'tag)").unwrap().integer_value(), Some(2));
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 2 'tag)").unwrap().integer_value(), Some(4));
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 4 'tag)").unwrap().integer_value(), Some(7));
        assert_eq!(vm.eval_source_raw("(next-single-char-property-change 7 'tag)").unwrap().integer_value(), Some(9));
    }

    #[test]
    fn alias_alist_large_and_circular_and_category_unintern_stay_sound() {
        let mut vm = Vm::new();
        // 10,000-entry char-property-alias-alist + circular alist safety.
        vm.eval_source_raw(r"(progn
            (insert (make-string 100 ?a))
            (let ((ov (make-overlay 20 40)))
              (overlay-put ov 'real-alias 'found-it))
            (setq big-alist (list (cons 'wanted '(real-alias))))
            (let ((i 0))
              (while (< i 10000)
                (setq big-alist (cons (cons 'other-key '(other-alias)) big-alist))
                (setq i (1+ i)))))").unwrap();
        assert_eq!(
            vm.eval_source_raw("(equal (let ((char-property-alias-alist big-alist)) (list (next-single-char-property-change 1 'wanted) (previous-single-char-property-change 101 'wanted) (get-char-property 25 'wanted))) '(20 40 found-it))").unwrap(),
            Value::TRUE,
        );
        // Circular alist without match signals error without hanging;
        // matching first entry followed by a circular tail still resolves cleanly.
        vm.eval_source_raw("(progn (setq cyc (list (cons 'x '(y)))) (setcdr cyc cyc))").unwrap();
        let err_sym = vm.eval_source_raw("(let ((char-property-alias-alist cyc)) (condition-case e (next-single-char-property-change 1 'wanted) (error (car e))))").unwrap();
        assert_eq!(err_sym, vm.intern("error"));
        assert_eq!(
            vm.eval_source_raw("(equal (let ((char-property-alias-alist (cons (cons 'wanted '(real-alias)) cyc))) (list (next-single-char-property-change 1 'wanted) (previous-single-char-property-change 101 'wanted) (get-char-property 25 'wanted))) '(20 40 found-it))").unwrap(),
            Value::TRUE,
        );
        // Zero-overlay buffer skips alias scan completely.
        vm.eval_source_raw("(progn (set-buffer (get-buffer-create \" *empty-ov*\")) (insert \"abc\"))").unwrap();
        assert_eq!(vm.owner_overlay_prop_mask(vm.buffer_cell()), 0);
        // Uninterning/reinterning "category" and "char-property-alias-alist" keeps mask and overlay-get aligned.
        let mut vm2 = Vm::new();
        vm2.eval_source_raw(r#"(progn
            (insert "abcdef")
            (setq old-cat 'category old-alist 'char-property-alias-alist)
            (set old-alist '((aliased-prop my-alt)))
            (unintern "category" obarray)
            (unintern "char-property-alias-alist" obarray)
            (setq new-cat (intern "category") new-alist (intern "char-property-alias-alist"))
            (set new-alist '((aliased-prop wrong-alt)))
            (put 'sym-cat 'invisible t)
            (setq ov-old (make-overlay 2 4) ov-new (make-overlay 4 6))
            (overlay-put ov-old old-cat 'sym-cat)
            (overlay-put ov-old 'my-alt 'from-builtin)
            (overlay-put ov-new new-cat 'sym-cat)
            (overlay-put ov-new 'wrong-alt 'from-reinterned))"#).unwrap();
        assert_eq!(vm2.eval_source_raw("(overlay-get ov-old 'invisible)").unwrap(), Value::TRUE);
        assert_eq!(vm2.eval_source_raw("(overlay-get ov-new 'invisible)").unwrap(), Value::NIL);
        assert_eq!(vm2.eval_source_raw("(overlay-get ov-old 'aliased-prop)").unwrap(), vm2.intern("from-builtin"));
        assert_eq!(vm2.eval_source_raw("(overlay-get ov-new 'aliased-prop)").unwrap(), Value::NIL);
        assert_eq!(vm2.eval_source_raw("(next-single-char-property-change 1 'aliased-prop)").unwrap().integer_value(), Some(2));
        assert_eq!(vm2.eval_source_raw("(next-single-char-property-change 1 'invisible)").unwrap().integer_value(), Some(2));
        assert_eq!(vm2.eval_source_raw("(next-single-char-property-change 2 'invisible)").unwrap().integer_value(), Some(4));
        assert_eq!(vm2.eval_source_raw("(previous-single-char-property-change 7 'invisible)").unwrap().integer_value(), Some(4));
    }

    #[test]
    fn previous_single_char_property_change_matches_gnu_zv_plus_one_bounds() {
        for mb in ["t", "nil"] {
            let mut vm = Vm::new();
            vm.eval_source_raw(&format!(
                "(progn (set-buffer-multibyte {mb}) (insert \"abcdef\") (narrow-to-region 2 4))"
            )).unwrap();
            let check = |vm: &mut Vm, expr: &str, want: &str| {
                assert_eq!(
                    vm.eval_source_raw(&format!("(equal (condition-case e {expr} (error e)) '{want})")).unwrap(),
                    Value::TRUE,
                    "mb={mb} expr={expr} want={want}"
                );
            };
            check(&mut vm, "(previous-single-char-property-change 5 'p)", "(args-out-of-range 5 5)");
            check(&mut vm, "(previous-single-char-property-change 6 'p)", "(args-out-of-range 5)");
            check(&mut vm, "(previous-single-char-property-change 5 'p nil 1)", "(args-out-of-range 5 5)");
            check(&mut vm, "(previous-single-char-property-change 5 'p nil 5)", "5");
            check(&mut vm, "(previous-single-char-property-change 5 'p nil 6)", "6");
            check(&mut vm, "(previous-single-char-property-change 4 'p)", "2");
            check(&mut vm, "(previous-single-char-property-change 1 'p nil 0)", "(args-out-of-range 0)");
            check(&mut vm, "(previous-single-char-property-change 2 'p nil 1)", "(args-out-of-range 1)");
            check(&mut vm, "(previous-single-char-property-change 4 'p nil 1)", "(args-out-of-range 1)");
        }
    }
}
