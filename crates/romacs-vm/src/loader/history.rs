//! `current-load-list` and `load-history` maintenance: `LOADHIST_ATTACH`,
//! `Frequire`'s file dependency recording, and `lread.c` `build_load_history`.
use crate::list_index::load_history::{HistoryLookup, SpineLink};
use crate::{Result, Value, Vm, tails::TailWalk};
use rustc_hash::FxHashMap;

const QUIT_POLL_MASK: usize = 1023;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryWrite {
    Direct,
    DeferWatched,
}

impl Vm {
    /// `LOADHIST_ATTACH` (lisp.h): cons ENTRY onto `current-load-list`, a C
    /// write that tells no watcher, so it runs no Lisp.
    pub(crate) fn attach_load_history(&mut self, entry: Value) -> Result<()> {
        let slot = self.slot("current-load-list");
        let old = self.variable_value(slot)?;
        let history = self.alloc_cons(entry, old);
        self.assign_variable(slot, history)
    }

    /// fns.c Frequire: the file's dependency is recorded even when FEATURE
    /// is present, once per file, and only while a file loads or reads. A
    /// `require` run by a macro's expansion, as `eval-when-compile` runs it,
    /// is no dependency of the file: GNU's `.elc` does not make that call.
    pub(super) fn attach_require(&mut self, feature: Value) -> Result<()> {
        if !self.mutator.expanding.is_empty() {
            return Ok(());
        }
        let (progress, history) = (self.slot("load-in-progress"), self.slot("current-load-list"));
        let list = self.variable_value(history)?;
        let in_progress = self.variable_value(progress)? != Value::NIL;
        if !in_progress && !list.tag_is(3) {
            return Ok(());
        }
        let require = self.intern("require");
        let (ends_in_file, present) = self.load_list_require_status(list, require, feature);
        if (!in_progress && !ends_in_file) || present {
            return Ok(());
        }
        let entry = self.alloc_cons(require, feature);
        self.attach_load_history(entry)
    }

    /// lread.c `build_load_history` for an entire file: the file's entry,
    /// `current-load-list` in definition order, replaces any older entry
    /// for the same name at the front of `load-history`.
    pub(super) fn complete_load(&mut self, history_slot: usize) -> Result<()> {
        self.loader.completed_files += 1;
        let current = self.variable_value(history_slot)?;
        if current == Value::NIL {
            return Ok(());
        }
        self.inside_quit_scope(|vm| {
            let entry_val = vm.reverse_history_list(current, false)?;
            let Some((file, _)) = vm.cons_pair_if(entry_val) else {
                return Ok(());
            };
            vm.update_load_history(file, true, current, Some(entry_val), HistoryWrite::Direct)?;
            vm.clear_current_load_list(history_slot)
        })
    }

    /// lread.c `build_load_history` for `eval-buffer` and `eval-region`.
    /// Returns the sequence of `load-history` values to assign through `set`
    /// when `load-history` has a variable watcher, else writes directly and
    /// returns an empty vector.
    pub(crate) fn build_load_history(&mut self, filename: Value, entire: bool) -> Result<Vec<Value>> {
        let current_slot = self.slot("current-load-list");
        let current = self.variable_value(current_slot)?;
        let (pushed, deferred) =
            self.update_load_history(filename, entire, current, None, HistoryWrite::DeferWatched)?;
        // A deferred watcher reads the evaluator's original list. Its dynamic
        // binding unwinds after the final notification.
        if pushed && deferred.is_empty() {
            self.clear_current_load_list(current_slot)?;
        }
        Ok(deferred)
    }

    fn clear_current_load_list(&mut self, history_slot: usize) -> Result<()> {
        // lread.c:2112 stores t without notifying, respecting buffer-local bindings.
        self.assign_variable(history_slot, Value::TRUE)
    }

    /// Reverse a proper list in place when all spine cells are private, preserving
    /// GNU `Fnreverse` cons identity; fall back to copying if any spine cell is frozen.
    fn reverse_history_list(&mut self, list: Value, copy: bool) -> Result<Value> {
        let mut cells = Vec::new();
        let mut all_private = !copy;
        let mut tail = list;
        let mut walk = TailWalk::new(list);
        let mut steps = 0usize;
        while tail != Value::NIL {
            steps += 1;
            if steps & QUIT_POLL_MASK == 0 {
                self.native_poll_text()?;
            }
            let Some((car, rest)) = self.cons_pair_if(tail) else {
                return Err("proper list required".into());
            };
            let idx = self.private_cons_index(tail);
            all_private &= idx.is_some();
            cells.push((tail, idx, car));
            tail = rest;
            if walk.cycle(tail) {
                return Err("circular list".into());
            }
        }
        if !all_private {
            let mut out = Value::NIL;
            for (_, _, car) in cells {
                out = self.alloc_cons(car, out);
            }
            return Ok(out);
        }
        let mut prev = Value::NIL;
        for (cell, idx, _) in cells {
            if let Some(i) = idx {
                self.conses.set_cdr(i, prev);
            }
            prev = cell;
        }
        Ok(prev)
    }

    fn private_cons_index(&self, cell: Value) -> Option<usize> {
        cell.index_if(3)
            .filter(|&i| !Self::image_value(cell) && i < self.conses.len())
    }

    fn is_history_watched(&self, slot: usize, mode: HistoryWrite) -> bool {
        mode == HistoryWrite::DeferWatched && self.variable_trapped(self.indirect_variable(slot))
    }

    /// Returns `(pushed, deferred_watched_writes)`.
    fn update_load_history(
        &mut self,
        filename: Value,
        entire: bool,
        current: Value,
        prebuilt_entry: Option<Value>,
        mode: HistoryWrite,
    ) -> Result<(bool, Vec<Value>)> {
        let slot = self.slot("load-history");
        let history = self.variable_value(slot)?;
        let watched = self.is_history_watched(slot, mode);
        match self.load_history_lookup(history, filename) {
            HistoryLookup::Absent => {
                let entry = self.resolve_history_entry(current, prebuilt_entry, watched)?;
                let new_head = self.alloc_cons(entry, history);
                if watched {
                    self.load_history_invalidate();
                    return Ok((true, vec![new_head]));
                }
                self.assign_variable(slot, new_head)?;
                self.load_history_note_prepend(new_head, entry);
                Ok((true, Vec::new()))
            }
            HistoryLookup::Unique { cell, link } if entire => {
                let entry = self.resolve_history_entry(current, prebuilt_entry, watched)?;
                let (rest, kept_index) = self.unlink_unique_cell(history, cell, link.prev, link.next)?;
                let new_head = self.alloc_cons(entry, rest);
                if watched {
                    self.load_history_invalidate();
                    let writes = if rest == history { vec![new_head] } else { vec![rest, new_head] };
                    return Ok((true, writes));
                }
                self.assign_variable(slot, new_head)?;
                if kept_index {
                    self.load_history_note_replace(filename, cell, new_head, entry);
                } else {
                    self.load_history_invalidate();
                }
                Ok((true, Vec::new()))
            }
            HistoryLookup::Unique { cell, link } => {
                let deferred = self.merge_unique_history_cell(slot, history, cell, link, current, watched)?;
                Ok((false, deferred))
            }
            HistoryLookup::Fallback => {
                self.fallback_load_history(slot, history, (filename, entire), current, prebuilt_entry, watched)
            }
        }
    }

    fn resolve_history_entry(&mut self, current: Value, prebuilt: Option<Value>, watched: bool) -> Result<Value> {
        if let Some(entry) = prebuilt {
            return Ok(entry);
        }
        let entry = self.reverse_history_list(current, watched)?;
        self.check_history_after_reverse();
        Ok(entry)
    }

    fn merge_unique_history_cell(
        &mut self,
        slot: usize,
        history: Value,
        cell: Value,
        link: SpineLink,
        current: Value,
        watched: bool,
    ) -> Result<Vec<Value>> {
        let Some(new_entry) = self.merge_partial_entry(link.entry, current)? else {
            return Ok(Vec::new());
        };
        if let Some(i) = self.private_cons_index(cell) {
            self.conses.set_car(i, new_entry);
            self.load_history_note_entry_updated(cell, new_entry);
            Ok(Vec::new())
        } else {
            let (new_head, _) = self.replace_frozen_car(history, cell, new_entry, link.next)?;
            self.load_history_invalidate();
            if watched {
                return Ok(vec![new_head]);
            }
            self.assign_variable(slot, new_head)?;
            Ok(Vec::new())
        }
    }

    fn fallback_load_history(
        &mut self,
        slot: usize,
        history: Value,
        (filename, entire): (Value, bool),
        current: Value,
        prebuilt_entry: Option<Value>,
        watched: bool,
    ) -> Result<(bool, Vec<Value>)> {
        let (mut new_head, found, mut head_writes) =
            self.walk_load_history(history, filename, entire, current, watched)?;
        let pushed = entire || !found;
        if pushed {
            let entry = self.resolve_history_entry(current, prebuilt_entry, watched)?;
            new_head = self.alloc_cons(entry, new_head);
            if watched {
                head_writes.push(new_head);
            }
        }
        self.load_history_invalidate();
        if watched {
            return Ok((pushed, head_writes));
        }
        if pushed || new_head != history {
            self.assign_variable(slot, new_head)?;
        }
        Ok((pushed, Vec::new()))
    }

    fn unlink_unique_cell(
        &mut self,
        history: Value,
        cell: Value,
        prev: Value,
        next: Value,
    ) -> Result<(Value, bool)> {
        if prev == Value::NIL {
            return Ok((next, true));
        }
        if let Some(i) = self.private_cons_index(prev) {
            self.conses.set_cdr(i, next);
            return Ok((history, true));
        }
        let (rest, _) = self.unlink_frozen_prefix(history, cell, next)?;
        Ok((rest, false))
    }

    fn unlink_frozen_prefix(
        &mut self,
        history: Value,
        target: Value,
        next: Value,
    ) -> Result<(Value, Value)> {
        let (last_priv, frozen_cars) = self.collect_frozen_before(history, target)?;
        let (copied_head, copied_last) = self.copy_cars_onto(&frozen_cars, next);
        let new_prev = if copied_last == Value::NIL { last_priv } else { copied_last };
        if let Some(i) = self.private_cons_index(last_priv) {
            self.conses.set_cdr(i, copied_head);
            Ok((history, new_prev))
        } else {
            Ok((copied_head, new_prev))
        }
    }

    fn replace_frozen_car(
        &mut self,
        history: Value,
        target: Value,
        new_entry: Value,
        next: Value,
    ) -> Result<(Value, Value)> {
        let (last_priv, mut frozen_cars) = self.collect_frozen_before(history, target)?;
        frozen_cars.push(new_entry);
        let (copied_head, copied_last) = self.copy_cars_onto(&frozen_cars, next);
        if let Some(i) = self.private_cons_index(last_priv) {
            self.conses.set_cdr(i, copied_head);
            Ok((history, copied_last))
        } else {
            Ok((copied_head, copied_last))
        }
    }

    fn collect_frozen_before(&mut self, history: Value, target: Value) -> Result<(Value, Vec<Value>)> {
        let mut last_priv = Value::NIL;
        let mut frozen_cars = Vec::new();
        let mut tail = history;
        let mut walk = TailWalk::new(history);
        let mut steps = 0usize;
        while tail != target {
            steps += 1;
            if steps & QUIT_POLL_MASK == 0 {
                self.native_poll_text()?;
            }
            let Some((car, rest)) = self.cons_pair_if(tail) else {
                return Err("malformed load-history".into());
            };
            if self.private_cons_index(tail).is_some() {
                last_priv = tail;
                frozen_cars.clear();
            } else {
                frozen_cars.push(car);
            }
            tail = rest;
            if walk.cycle(tail) {
                return Err("circular list".into());
            }
        }
        Ok((last_priv, frozen_cars))
    }

    fn copy_cars_onto(&mut self, cars: &[Value], mut tail: Value) -> (Value, Value) {
        let mut last = Value::NIL;
        for &car in cars.iter().rev() {
            tail = self.alloc_cons(car, tail);
            if last == Value::NIL {
                last = tail;
            }
        }
        (tail, last)
    }

    fn index_entry_elements(&mut self, list: Value) -> Result<FxHashMap<u64, Vec<Value>>> {
        let mut seen: FxHashMap<u64, Vec<Value>> = FxHashMap::default();
        let mut tail = list;
        let mut walk = TailWalk::new(list);
        let mut steps = 0usize;
        while let Some((item, rest)) = self.cons_pair_if(tail) {
            steps += 1;
            if steps & QUIT_POLL_MASK == 0 {
                self.native_poll_text()?;
            }
            let h = self.public_sxhash::<false>(item).unwrap_or(0);
            seen.entry(h).or_default().push(item);
            tail = rest;
            if walk.cycle(tail) {
                return Err("circular list".into());
            }
        }
        Ok(seen)
    }

    fn bucket_contains(&self, bucket: &[Value], item: Value) -> Result<bool> {
        for &cand in bucket {
            if self.equal_text(item, cand)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn merge_partial_entry(&mut self, existing: Value, current: Value) -> Result<Option<Value>> {
        let (head, tail_items) = self.cons_pair_if(existing).unwrap_or((Value::NIL, Value::NIL));
        let mut seen = self.index_entry_elements(existing)?;
        let mut added = Vec::new();
        let mut new_tail = current;
        let mut new_walk = TailWalk::new(current);
        let mut steps = 0usize;
        while let Some((item, rest)) = self.cons_pair_if(new_tail) {
            steps += 1;
            if steps & QUIT_POLL_MASK == 0 {
                self.native_poll_text()?;
            }
            let h = self.public_sxhash::<false>(item).unwrap_or(0);
            let already = match seen.get(&h) {
                Some(bucket) => self.bucket_contains(bucket, item)?,
                None => false,
            };
            if !already {
                seen.entry(h).or_default().push(item);
                added.push(item);
            }
            new_tail = rest;
            if new_walk.cycle(new_tail) {
                return Err("circular list".into());
            }
        }
        if added.is_empty() {
            return Ok(None);
        }
        let mut out = tail_items;
        for item in added {
            out = self.alloc_cons(item, out);
        }
        Ok(Some(self.alloc_cons(head, out)))
    }

    fn walk_load_history(
        &mut self,
        history: Value,
        filename: Value,
        entire: bool,
        current: Value,
        watched: bool,
    ) -> Result<(Value, bool, Vec<Value>)> {
        let mut head = history;
        let mut prev = Value::NIL;
        let mut tail = history;
        let mut found = false;
        let mut head_writes = Vec::new();
        let mut walk = TailWalk::new(history);
        let mut steps = 0usize;
        while let Some((entry, next)) = self.cons_pair_if(tail) {
            steps += 1;
            if steps & QUIT_POLL_MASK == 0 {
                self.native_poll_text()?;
            }
            let entry_head = self.cons_pair_if(entry).map_or(Value::NIL, |(h, _)| h);
            if self.equal_text(filename, entry_head)? {
                found = true;
                let prev_head = head;
                (head, prev) = self.apply_walk_match(head, prev, (tail, entry, next), entire, current)?;
                if watched && head != prev_head {
                    head_writes.push(head);
                }
            } else {
                prev = tail;
            }
            tail = next;
            if walk.cycle(tail) {
                return Err("circular list".into());
            }
        }
        Ok((head, found, head_writes))
    }

    fn apply_walk_match(
        &mut self,
        mut head: Value,
        mut prev: Value,
        (mut tail, entry, next): (Value, Value, Value),
        entire: bool,
        current: Value,
    ) -> Result<(Value, Value)> {
        if entire {
            if prev == Value::NIL {
                head = next;
            } else if let Some(i) = self.private_cons_index(prev) {
                self.conses.set_cdr(i, next);
            } else {
                (head, prev) = self.unlink_frozen_prefix(head, tail, next)?;
            }
            return Ok((head, prev));
        }
        if let Some(new_entry) = self.merge_partial_entry(entry, current)? {
            if let Some(i) = self.private_cons_index(tail) {
                self.conses.set_car(i, new_entry);
            } else {
                (head, tail) = self.replace_frozen_car(head, tail, new_entry, next)?;
            }
        }
        Ok((head, tail))
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    fn shown(vm: &mut Vm, source: &str) -> String {
        vm.eval_source(source).unwrap_or_else(|e| panic!("{source}: {e}")).display().unwrap()
    }

    /// Outside a load, `require` records its feature only in a list that
    /// ends in a file's name, as it is consed onto, rebound and replaced.
    #[test]
    fn require_outside_a_load_records_only_under_a_file() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(progn (provide 'hl-a) (setq current-load-list (list 'hl-start)))");
        assert_eq!(shown(&mut vm, "(progn (require 'hl-a) (assq 'require current-load-list))"), "nil");
        assert_eq!(shown(&mut vm, "(let ((current-load-list (list \"/tmp/hl.el\"))) (require 'hl-a) (push 'x current-load-list) (require 'hl-a) current-load-list)"),
            "(x (require . hl-a) \"/tmp/hl.el\")");
        assert_eq!(shown(&mut vm, "(progn (push 'hl-y current-load-list) (require 'hl-a) (assq 'require current-load-list))"), "nil");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-z \"/tmp/hl.el\")) (require 'hl-a) current-load-list)"),
            "((require . hl-a) hl-z \"/tmp/hl.el\")");
    }

    /// A `setcar` or `setcdr` into a list already asked about is seen: the
    /// list is walked again, not answered from what its end was.
    #[test]
    fn require_sees_a_load_list_changed_in_place() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(provide 'hl-a)");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-q)) (require 'hl-a) (setcar current-load-list \"/tmp/hl.el\") (require 'hl-a) current-load-list)"),
            "((require . hl-a) \"/tmp/hl.el\")");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-r)) (require 'hl-a) (setcdr current-load-list (list \"/tmp/hl.el\")) (require 'hl-a) current-load-list)"),
            "((require . hl-a) hl-r \"/tmp/hl.el\")");
    }

    #[test]
    fn loader_file_index_reuses_indices_and_recovers_after_fresh_map() {
        let mut vm = Vm::new();
        let p1 = std::path::PathBuf::from("/tmp/loader-idx-1.el");
        let p2 = std::path::PathBuf::from("/tmp/loader-idx-2.el");
        let i1 = vm.loader.file_index(&p1);
        let i2 = vm.loader.file_index(&p2);
        assert_eq!(vm.loader.file_index(&p1), i1);
        assert_eq!(vm.loader.file_index(&p2), i2);
        assert_ne!(i1, i2);
        // Simulate #[snapshot(fresh)] restoring an empty map alongside populated `files`.
        vm.loader.file_indices.clear();
        assert_eq!(vm.loader.file_index(&p1), i1);
        assert_eq!(vm.loader.file_index(&p2), i2);
    }

    #[test]
    fn history_reversal_can_quit_before_mutating_the_list() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let mut list = crate::Value::NIL;
        for _ in 0..2048 {
            list = vm.alloc_cons(crate::Value::TRUE, list);
        }
        let first = vm.cons_pair_if(list);
        vm.mutator.quit.set_busy(true);
        assert!(vm.mutator.quit.interrupt());
        assert!(vm.inside_quit_scope(|vm| vm.reverse_history_list(list, false)).is_err());
        assert!(vm.mutator.propagated_escape.is_some());
        assert_eq!(first, vm.cons_pair_if(list));
    }
}
