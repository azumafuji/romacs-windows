//! Bulk `add-face-text-property` run builder, single-splice installer, and
//! O(log R + K) streamed undo helper for `buffer/properties.rs`.
use super::super::plan::Change;
use crate::{
    coordinates::ByteOffset,
    data::{self, Object},
    prim::Fault,
    properties::{Key, Plist},
    Value, Vm,
};
use std::ops::Range;

/// How a `Change::Face` edit installs onto the target's property runs.
pub(super) enum FaceInstall {
    None,
    Single(Value),
    Bulk(romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>),
}

/// Pre-computed, interruptible payloads for a property edit, built before
/// MODIFF, first-change undo, or text-property mutation.
pub(super) struct PreparedInstall {
    pub(super) faces: FaceInstall,
    pub(super) undo: Vec<(i64, i64, Value, Value)>,
}

const POLL_RUNS: usize = 4096;

impl Vm {
    /// Append undo tuples for one physical property run `(b..e, set)`.
    fn push_run_undo(
        &self,
        undo: &mut Vec<(i64, i64, Value, Value)>,
        (b, e): (i64, i64),
        set: &romacs_store::PropSet<crate::store_val::StoreVal>,
        change: &Change,
    ) {
        let get = |k: Key| set.get(crate::store_val::store_key(k)).map(|p| self.store_pool.resolve(&p.value));
        let mut record = |key: Key, old: Option<Value>| undo.push((b, e, key.symbol(), old.unwrap_or(Value::NIL)));
        match change {
            Change::Reset => {}
            Change::Add(pairs) => for &(key, value) in pairs.iter() {
                let before = get(key);
                if before != Some(value) { record(key, before); }
            },
            Change::Remove(keys) => for &key in keys {
                let before = get(key);
                if before.is_some() { record(key, before); }
            },
            Change::Face { face, .. } => {
                let before = get(Key::FACE);
                if before != Some(*face) { record(Key::FACE, before); }
            }
            Change::Set(pairs) => {
                let present: Vec<(Key, Value)> = set.props().iter()
                    .map(|p| (crate::store_val::key_from_store(p.key), self.store_pool.resolve(&p.value)))
                    .collect();
                for &(key, value) in &present {
                    if pairs.property(key) != Some(value) { record(key, Some(value)); }
                }
                for &(key, _) in pairs.iter() {
                    if present.property(key).is_none() { record(key, None); }
                }
            }
        }
    }

    /// The undo entries `(BEG END PROP OLD-VALUE)` of CHANGE over RANGE of a
    /// buffer, physical interval by interval in order, streamed in O(log R + K)
    /// with quit polling every `POLL_RUNS` intervals.
    pub(super) fn property_undo_streamed(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
        change: &Change,
    ) -> Result<Vec<(i64, i64, Value, Value)>, Fault> {
        let mut undo = Vec::new();
        let mut covered = range.start.0;
        let end = range.end.0;
        if covered >= end || self.object_prop_runs(object).is_none() {
            return Ok(undo);
        }
        let mut b = self.char_position(object, range.start)?;
        while covered < end {
            let mut steps = 0usize;
            let mut paused = false;
            if let Some(runs) = self.object_prop_runs(object) {
                for (r, set) in runs.iter(covered..end) {
                    if steps == POLL_RUNS {
                        paused = true;
                        break;
                    }
                    let e = self.char_position(object, ByteOffset(r.end))?;
                    self.push_run_undo(&mut undo, (b, e), set, change);
                    b = e;
                    covered = r.end;
                    steps += 1;
                }
            }
            if paused {
                self.native_poll()?;
                continue;
            }
            break;
        }
        Ok(undo)
    }

    /// Snapshot the physical clipped property runs covering RANGE of OBJECT in
    /// O(log R + K), polling for quit every `POLL_RUNS` intervals.
    fn clipped_prop_runs(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
    ) -> Result<Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>, Fault> {
        let bytes = range.start.0..range.end.0;
        let mut out = Vec::new();
        let mut covered = bytes.start;
        while covered < bytes.end {
            let mut steps = 0usize;
            let mut paused = false;
            if let Some(runs) = self.object_prop_runs(object) {
                for (r, set) in runs.iter(covered..bytes.end) {
                    if steps == POLL_RUNS {
                        paused = true;
                        break;
                    }
                    if r.start > covered {
                        out.try_reserve(1).map_err(|_| Fault::Error("memory exhausted".into()))?;
                        out.push((r.start - covered, romacs_store::PropSet::default()));
                    }
                    out.try_reserve(1).map_err(|_| Fault::Error("memory exhausted".into()))?;
                    out.push((r.len(), set.clone()));
                    covered = r.end;
                    steps += 1;
                }
            }
            if paused {
                self.native_poll()?;
                continue;
            }
            if covered < bytes.end {
                out.try_reserve(1).map_err(|_| Fault::Error("memory exhausted".into()))?;
                out.push((bytes.end - covered, romacs_store::PropSet::default()));
            }
            break;
        }
        Ok(out)
    }

    /// Build replacement runs for `add-face-text-property` over RANGE of OBJECT
    /// in O(log R + K), with a zero-Vec fast path when RANGE stays inside one run.
    pub(super) fn prepare_face_install(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
        face: Value,
        append: bool,
    ) -> Result<FaceInstall, Fault> {
        let bytes = range.start.0..range.end.0;
        let fk = crate::store_val::store_key(Key::FACE);
        let single = match self.object_prop_runs(object) {
            None => Some(None),
            Some(runs) if runs.is_empty() => Some(None),
            Some(runs) => runs.at(bytes.start).filter(|(_, r)| r.end >= bytes.end)
                .map(|(set, _)| set.get(fk).map(|p| self.store_pool.resolve(&p.value))),
        };
        if let Some(before) = single {
            return Ok(match before {
                Some(old) if old == face => FaceInstall::None,
                None => FaceInstall::Single(face),
                Some(old) => FaceInstall::Single(self.combined_face(old, face, append)),
            });
        }
        self.build_face_runs(object, range, face, append)
    }

    /// Transform each physical interval's `face` property in place, polling for
    /// quit every `POLL_RUNS` intervals (preserving GNU's per-interval cons identity).
    fn build_face_runs(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
        face: Value,
        append: bool,
    ) -> Result<FaceInstall, Fault> {
        let fk = crate::store_val::store_key(Key::FACE);
        let mut runs = self.clipped_prop_runs(object, range)?;
        let face_sv = self.intern_store_val(face);
        let plain_set = romacs_store::PropSet::from_pairs(&[(fk, face_sv.clone(), romacs_store::Typed::None)]);
        for (idx, (_, set)) in runs.iter_mut().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_RUNS) {
                self.native_poll()?;
            }
            let before = set.get(fk).map(|p| self.store_pool.resolve(&p.value));
            match before {
                Some(old) if old == face => {}
                None => {
                    *set = if set.is_empty() {
                        plain_set.clone()
                    } else {
                        set.put(fk, &face_sv, &romacs_store::Typed::None)
                    };
                }
                Some(old) => {
                    let combined = self.combined_face(old, face, append);
                    let sv = self.intern_store_val(combined);
                    *set = set.put(fk, &sv, &romacs_store::Typed::None);
                }
            }
        }
        Ok(FaceInstall::Bulk(self.build_runs_polled(runs)?))
    }

    /// Build `Runs` from RUNS in bounded `POLL_RUNS` chunks, polling for quit
    /// between chunks and joining in O(log R) (zero overhead for <= `POLL_RUNS`).
    fn build_runs_polled(
        &mut self,
        runs: Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
    ) -> Result<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>, Fault> {
        if runs.len() <= POLL_RUNS {
            return Ok(romacs_store::Runs::from_runs(runs));
        }
        let mut iter = runs.into_iter();
        let mut acc = romacs_store::Runs::from_runs(iter.by_ref().take(POLL_RUNS));
        loop {
            self.native_poll()?;
            let chunk = romacs_store::Runs::from_runs(iter.by_ref().take(POLL_RUNS));
            if chunk.is_empty() {
                break;
            }
            acc.join(chunk);
        }
        Ok(acc)
    }

    /// Replace RANGE of OBJECT's property runs with pre-built RUNS in one O(log R) splice.
    pub(super) fn apply_prop_splice(
        &mut self,
        index: usize,
        bytes: Range<usize>,
        runs: romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
    ) {
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => {
                b.had_intervals = true;
                b.store_mut().splice_props(bytes, runs);
            }
            Object::ByteBuffer(b) => {
                b.had_intervals = true;
                b.store_mut().splice_props(bytes, runs);
            }
            Object::String(s) | Object::RawString(s) => {
                let len = s.bytes().len();
                let (mut all, uninterned) = std::mem::take(&mut s.properties).into_runs_of_len(len);
                all.splice(bytes, runs);
                s.properties = data::StringProperties::from_runs(all, uninterned);
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{buffer::PropertyEdit, prim::Leaf, quit::QuitSignal};
    use std::sync::Arc;

    #[test]
    fn add_face_bulk_splice_preserves_gnu_cons_identity_undo_and_other_props() {
        for mb in ["t", "nil"] {
            let mut vm = Vm::new();
            vm.eval_source_raw(&format!(
                r#"(progn
                    (set-buffer-multibyte {mb})
                    (setq buffer-undo-list nil)
                    (insert "abcdefghij")
                    (setq buffer-undo-list nil)
                    (put-text-property 1 3 'face 'bold)
                    (put-text-property 3 5 'foo 1)
                    (put-text-property 3 5 'face 'bold)
                    (put-text-property 5 7 'face 'underline)
                    (put-text-property 7 9 'face '(:foreground "red"))
                    (setq buffer-undo-list nil)
                    (add-face-text-property 1 11 'underline))"#,
            ))
            .unwrap();
            // Distinct intervals get distinct cons cells (GNU eq + next-single-property-change parity).
            assert_eq!(
                vm.eval_source_raw(
                    "(let ((f1 (get-text-property 1 'face)) (f3 (get-text-property 3 'face)) (f5 (get-text-property 5 'face)) (f7 (get-text-property 7 'face)) (f9 (get-text-property 9 'face)))
                       (and (equal f1 '(underline bold))
                            (equal f3 '(underline bold))
                            (not (eq f1 f3))
                            (eq (next-single-property-change 1 'face) 3)
                            (eq f5 'underline)
                            (equal f7 '(underline (:foreground \"red\")))
                            (eq f9 'underline)
                            (eq (get-text-property 3 'foo) 1)))",
                )
                .unwrap(),
                Value::TRUE,
            );
            // Undo list skips the unchanged 5..7 interval and records exact prior face values.
            assert_eq!(
                vm.eval_source_raw(
                    "(equal buffer-undo-list '((nil face nil 9 . 11) (nil face (:foreground \"red\") 7 . 9) (nil face bold 3 . 5) (nil face bold 1 . 3)))",
                )
                .unwrap(),
                Value::TRUE,
            );
            // Append on a string with multiple runs.
            assert_eq!(
                vm.eval_source_raw(
                    "(let ((s (copy-sequence \"abcdef\")))
                       (put-text-property 0 2 'face '(bold) s)
                       (put-text-property 2 4 'face 'italic s)
                       (add-face-text-property 0 6 'underline t s)
                       (and (equal (get-text-property 0 'face s) '(bold underline))
                            (equal (get-text-property 2 'face s) '(italic underline))
                            (eq (get-text-property 4 'face s) 'underline)))",
                )
                .unwrap(),
                Value::TRUE,
            );
        }
    }

    #[test]
    fn add_face_reversed_plists_keep_distinct_cons_and_separate_undo() {
        let mut vm = Vm::new();
        vm.eval_source_raw(
            "(progn
                (setq buffer-undo-list nil)
                (insert \"abcd\")
                (setq buffer-undo-list nil)
                (set-text-properties 1 3 '(face bold foo 1))
                (set-text-properties 3 5 '(foo 1 face bold))
                (setq buffer-undo-list nil)
                (add-face-text-property 1 5 'underline))",
        )
        .unwrap();
        assert_eq!(
            vm.eval_source_raw(
                "(let ((f1 (get-text-property 1 'face))
                       (f3 (get-text-property 3 'face)))
                   (and (equal f1 '(underline bold))
                        (equal f3 '(underline bold))
                        (not (eq f1 f3))
                        (eq (next-single-property-change 1 'face) 3)
                        (equal buffer-undo-list '((nil face bold 3 . 5) (nil face bold 1 . 3)))))",
            )
            .unwrap(),
            Value::TRUE,
        );
    }

    #[test]
    fn add_face_quit_mid_build_leaves_buffer_unmodified_and_undo_empty() {
        let mut vm = Vm::new();
        let signal = Arc::new(QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        vm.eval_source_raw(
            "(progn
                (insert (make-string 4097 ?a))
                (let ((i 1))
                  (while (<= i 4097)
                    (put-text-property i (1+ i) 'face (if (= (% i 2) 0) 'bold 'italic))
                    (setq i (1+ i))))
                (set-buffer-modified-p nil)
                (setq buffer-undo-list nil))",
        )
        .unwrap();
        let quit = vm.intern("quit");
        let face = vm.intern("underline");
        let start = Value::integer(1).unwrap();
        let end = Value::integer(4098).unwrap();
        // Arm a quit press before invoking add-face-text-property's native path.
        assert!(signal.interrupt(), "busy VM takes quit press");
        let edit = PropertyEdit::Face { face, append: false };
        let res = Leaf::new(&mut vm).property_begin(&edit, start, end, Value::NIL);
        assert!(matches!(res, Err(Fault::Signal(sym, _)) if sym == quit), "expected quit signal");
        vm.mutator.quit_unwinding = false;
        assert_eq!(vm.eval_source_raw("(buffer-modified-p)").unwrap(), Value::NIL);
        assert_eq!(vm.eval_source_raw("buffer-undo-list").unwrap(), Value::NIL);
        assert_eq!(vm.eval_source_raw("(get-text-property 1 'face)").unwrap(), vm.intern("italic"));
        assert_eq!(vm.eval_source_raw("(get-text-property 2 'face)").unwrap(), vm.intern("bold"));
    }
}
