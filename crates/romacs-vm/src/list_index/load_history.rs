//! `load-history`'s index: each spine cell by its entry's file key, with its
//! predecessor and successor links, so new loads prepend without copying the
//! spine and reloads unlink or merge in O(1). Watches spine cells, entry head
//! conses, and filename strings under `Kind::LoadHistory` so Lisp mutations and
//! collections rebuild cleanly.
use super::{Kind, Stamp, Watch};
use crate::{Value, Vm};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum HistoryKey {
    String(String),
    Nil,
}

#[derive(Clone, Copy)]
pub(crate) struct SpineLink {
    pub(crate) prev: Value,
    pub(crate) next: Value,
    pub(crate) entry: Value,
    pub(crate) name_obj: Value,
}

pub(crate) enum HistoryLookup {
    Absent,
    Unique { cell: Value, link: SpineLink },
    Fallback,
}

pub(crate) struct LoadHistory {
    head: Value,
    stamp: Stamp,
    by_key: FxHashMap<HistoryKey, Value>,
    duplicates: FxHashSet<HistoryKey>,
    links: FxHashMap<u64, SpineLink>,
}

type ParsedEntry = (Value, HistoryKey, Value, Value);

fn private_watch(value: Value) -> Option<Value> {
    (value != Value::NIL && !Vm::image_value(value)).then_some(value)
}

impl LoadHistory {
    fn with_capacity(stamp: Stamp, cap: usize) -> Self {
        Self {
            head: Value::NIL,
            stamp,
            by_key: FxHashMap::with_capacity_and_hasher(cap, FxBuildHasher),
            duplicates: FxHashSet::default(),
            links: FxHashMap::with_capacity_and_hasher(cap, FxBuildHasher),
        }
    }

    fn watches(&self) -> impl Iterator<Item = Value> + '_ {
        self.links
            .iter()
            .flat_map(|(&cell, link)| [Value(cell), link.entry, link.name_obj])
            .filter_map(private_watch)
    }

    fn insert_cell(&mut self, cell: Value, key: HistoryKey, link: SpineLink) {
        self.links.insert(cell.0, link);
        match self.by_key.entry(key) {
            std::collections::hash_map::Entry::Occupied(existing) => {
                self.duplicates.insert(existing.key().clone());
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(cell);
            }
        }
    }

    fn prepend_prefix(&mut self, head: Value, items: Vec<ParsedEntry>, added: &mut Vec<Value>) {
        if items.is_empty() {
            self.head = head;
            return;
        }
        let old_head = self.head;
        let mut prev = Value::NIL;
        for (cell, key, entry, name_obj) in items {
            if prev != Value::NIL
                && let Some(prev_link) = self.links.get_mut(&prev.0)
            {
                prev_link.next = cell;
            }
            let link = SpineLink { prev, next: old_head, entry, name_obj };
            self.insert_cell(cell, key, link);
            for v in [cell, entry, name_obj] {
                if let Some(v) = private_watch(v) {
                    added.push(v);
                }
            }
            prev = cell;
        }
        if old_head != Value::NIL
            && let Some(old_link) = self.links.get_mut(&old_head.0)
        {
            old_link.prev = prev;
        }
        self.head = head;
    }

    fn unlink_unique(&mut self, key: &HistoryKey, cell: Value) -> Option<[Value; 3]> {
        let link = self.links.remove(&cell.0)?;
        self.by_key.remove(key);
        if link.prev != Value::NIL
            && let Some(prev_link) = self.links.get_mut(&link.prev.0)
        {
            prev_link.next = link.next;
        }
        if link.next != Value::NIL
            && let Some(next_link) = self.links.get_mut(&link.next.0)
        {
            next_link.prev = link.prev;
        }
        if self.head == cell {
            self.head = link.next;
        }
        Some([cell, link.entry, link.name_obj])
    }
}

impl Vm {
    pub(crate) fn history_key(&self, value: Value) -> Option<(HistoryKey, Value)> {
        if value == Value::NIL {
            return Some((HistoryKey::Nil, Value::NIL));
        }
        let text = self.source_string_if(value)?;
        Some((HistoryKey::String(text.to_owned()), value))
    }

    fn history_entry_info(&self, entry: Value) -> Option<(HistoryKey, Value, Value)> {
        if let Some((head, _)) = self.cons_pair_if(entry) {
            let (key, name_obj) = self.history_key(head)?;
            Some((key, entry, name_obj))
        } else if entry == Value::NIL {
            Some((HistoryKey::Nil, Value::NIL, Value::NIL))
        } else {
            None
        }
    }

    fn parse_history_prefix(&self, head: Value, stop: Value) -> Option<Vec<ParsedEntry>> {
        let mut items = Vec::new();
        for pair in self.conses().index_cells(head, stop) {
            let (cell, entry) = pair.ok()?;
            let (key, entry_cons, name_obj) = self.history_entry_info(entry)?;
            items.push((cell, key, entry_cons, name_obj));
        }
        Some(items)
    }

    fn sync_load_history(&mut self, history: Value) -> bool {
        let stamp = self.list_stamp(Kind::LoadHistory);
        if self.list_indexes.load_history.as_ref().is_some_and(|i| i.stamp == stamp && i.head == history) {
            return true;
        }
        if let Some(mut index) = self.list_indexes.load_history.take() {
            if index.stamp == stamp && index.head != Value::NIL
                && let Some(items) = self.parse_history_prefix(history, index.head)
            {
                let mut added = Vec::with_capacity(items.len() * 3);
                index.prepend_prefix(history, items, &mut added);
                self.change_watches(Kind::LoadHistory, added, Watch::watch);
                self.list_indexes.load_history = Some(index);
                return true;
            }
            self.change_watches(Kind::LoadHistory, index.watches(), Watch::unwatch);
        }
        let Some(items) = self.parse_history_prefix(history, Value::NIL) else {
            return false;
        };
        let mut index = LoadHistory::with_capacity(stamp, items.len());
        let mut added = Vec::with_capacity(items.len() * 3);
        index.prepend_prefix(history, items, &mut added);
        self.change_watches(Kind::LoadHistory, added, Watch::watch);
        self.list_indexes.load_history = Some(index);
        true
    }

    pub(crate) fn load_history_lookup(&mut self, history: Value, filename: Value) -> HistoryLookup {
        let Some((key, _)) = self.history_key(filename) else {
            return HistoryLookup::Fallback;
        };
        if !self.sync_load_history(history) {
            return HistoryLookup::Fallback;
        }
        let Some(index) = self.list_indexes.load_history.as_ref() else {
            return HistoryLookup::Fallback;
        };
        if index.duplicates.contains(&key) {
            return HistoryLookup::Fallback;
        }
        match index.by_key.get(&key).copied() {
            None => HistoryLookup::Absent,
            Some(cell) => index.links.get(&cell.0).copied().map_or(
                HistoryLookup::Fallback,
                |link| HistoryLookup::Unique { cell, link },
            ),
        }
    }

    pub(crate) fn load_history_note_prepend(&mut self, new_head: Value, entry: Value) {
        let Some((key, entry_cons, name_obj)) = self.history_entry_info(entry) else {
            self.load_history_invalidate();
            return;
        };
        let stamp = self.list_stamp(Kind::LoadHistory);
        let Some(mut index) = self.list_indexes.load_history.take() else { return };
        let mut added = Vec::with_capacity(3);
        index.prepend_prefix(new_head, vec![(new_head, key, entry_cons, name_obj)], &mut added);
        index.stamp = stamp;
        self.change_watches(Kind::LoadHistory, added, Watch::watch);
        self.list_indexes.load_history = Some(index);
    }

    pub(crate) fn load_history_note_replace(
        &mut self,
        old_filename: Value,
        removed_cell: Value,
        new_head: Value,
        new_entry: Value,
    ) {
        let Some((old_key, _)) = self.history_key(old_filename) else {
            self.load_history_invalidate();
            return;
        };
        let Some((new_key, entry_cons, name_obj)) = self.history_entry_info(new_entry) else {
            self.load_history_invalidate();
            return;
        };
        let stamp = self.list_stamp(Kind::LoadHistory);
        let Some(mut index) = self.list_indexes.load_history.take() else { return };
        let Some(removed) = index.unlink_unique(&old_key, removed_cell) else {
            self.change_watches(Kind::LoadHistory, index.watches(), Watch::unwatch);
            return;
        };
        let mut added = Vec::with_capacity(3);
        index.prepend_prefix(new_head, vec![(new_head, new_key, entry_cons, name_obj)], &mut added);
        index.stamp = stamp;
        self.list_indexes.load_history = Some(index);
        // Unwatch removed entries before watching added ones so a reused string stays watched.
        self.change_watches(Kind::LoadHistory, removed.into_iter().filter_map(private_watch), Watch::unwatch);
        self.change_watches(Kind::LoadHistory, added, Watch::watch);
    }

    pub(crate) fn load_history_note_entry_updated(&mut self, cell: Value, new_entry: Value) {
        let Some((_, entry_cons, _)) = self.history_entry_info(new_entry) else {
            self.load_history_invalidate();
            return;
        };
        let stamp = self.list_stamp(Kind::LoadHistory);
        let Some(mut index) = self.list_indexes.load_history.take() else { return };
        let old_entry = index.links.get_mut(&cell.0).map(|link| {
            let prev_entry = link.entry;
            link.entry = entry_cons;
            prev_entry
        });
        let Some(old_entry) = old_entry else {
            self.change_watches(Kind::LoadHistory, index.watches(), Watch::unwatch);
            return;
        };
        index.stamp = stamp;
        self.list_indexes.load_history = Some(index);
        self.change_watches(Kind::LoadHistory, private_watch(old_entry), Watch::unwatch);
        self.change_watches(Kind::LoadHistory, private_watch(entry_cons), Watch::watch);
    }

    /// Reversing a shared current-load-list can detach indexed cells. Drop
    /// the index before the loader accounts for its own splice and restamps it.
    pub(crate) fn check_history_after_reverse(&mut self) {
        if self.list_indexes.load_history.as_ref().is_some_and(|index| {
            index.stamp != self.list_stamp(Kind::LoadHistory)
        }) {
            self.load_history_invalidate();
        }
    }

    pub(crate) fn load_history_invalidate(&mut self) {
        if let Some(old) = self.list_indexes.load_history.take() {
            self.change_watches(Kind::LoadHistory, old.watches(), Watch::unwatch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use crate::Vm;

    fn shown(vm: &mut Vm, source: &str) -> String {
        vm.eval_source(source)
            .unwrap_or_else(|e| panic!("{source}: {e}"))
            .display()
            .unwrap()
    }

    #[test]
    fn new_load_preserves_old_load_history_tail_identity() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("lh-new-1.el");
        let f2 = dir.path().join("lh-new-2.el");
        std::fs::write(&f1, ";;; -*- lexical-binding: t -*-\n(defun lh-n1 () 1)\n").unwrap();
        std::fs::write(&f2, ";;; -*- lexical-binding: t -*-\n(defun lh-n2 () 2)\n").unwrap();
        let p1 = serde_json::to_string(&f1.to_string_lossy()).unwrap();
        let p2 = serde_json::to_string(&f2.to_string_lossy()).unwrap();
        let out = shown(
            &mut vm,
            &format!(
                "(let* ((load-history (list (list \"/fake/a.el\") (list \"/fake/b.el\")))
                        (old load-history))
                   (load {p1} nil t t)
                   (let ((after1 load-history))
                     (load {p2} nil t t)
                     (list (eq (cdr after1) old)
                           (eq (car (cdr after1)) (car old))
                           (eq (cdr load-history) after1)
                           (eq (cdr (cdr load-history)) old)
                           (length load-history))))"
            ),
        );
        assert_eq!(out, "(t t t t 4)");
    }

    #[test]
    fn reload_head_middle_and_duplicates_match_gnu_mutation_semantics() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("lh-reload.el");
        std::fs::write(&f, ";;; -*- lexical-binding: t -*-\n(defun lh-r1 () 1)\n").unwrap();
        let p = serde_json::to_string(&crate::host::lisp_text(f.as_os_str())).unwrap();
        let out = shown(
            &mut vm,
            &format!(
                "(let* ((load-history (list (list \"/fake/base.el\")))
                        (old load-history))
                   (load {p} nil t t)
                   (let ((after1 load-history))
                     (load {p} nil t t)
                     (let ((head-ok (and (eq (cdr load-history) old)
                                         (equal (car (car after1)) {p}))))
                       (setq load-history (cons (list \"/fake/front.el\") load-history))
                       (let ((before3 load-history))
                         (load {p} nil t t)
                         (let ((mid-ok (and (eq (cdr load-history) before3)
                                            (eq (cdr before3) old)
                                            (= (length load-history) 3))))
                           (setq load-history
                                 (cons (list {p} 'dup1)
                                       (cons (list \"/fake/mid.el\")
                                             (cons (list {p} 'dup2) old))))
                           (load {p} nil t t)
                           (let ((count 0) (tail load-history))
                             (while tail
                               (if (equal (car-safe (car tail)) {p}) (setq count (1+ count)))
                               (setq tail (cdr tail)))
                             (list head-ok mid-ok count (length load-history))))))))"
            ),
        );
        assert_eq!(out, "(t t 1 3)");
    }

    #[test]
    fn load_history_index_tracks_lisp_mutations_and_gc() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("lh-mut.el");
        std::fs::write(&f, ";;; -*- lexical-binding: t -*-\n(defun lh-m () 1)\n").unwrap();
        let p = serde_json::to_string(&crate::host::lisp_text(f.as_os_str())).unwrap();
        let mut renamed = crate::host::lisp_text(f.as_os_str());
        let replacement_char = if renamed.starts_with('/') { 'X' } else { 'Y' };
        renamed.replace_range(0..1, &replacement_char.to_string());
        let p_renamed = serde_json::to_string(&renamed).unwrap();
        let out = shown(
            &mut vm,
            &format!(
                "(let ((load-history (list (list (copy-sequence {p}) 'old) (list \"/fake/z.el\"))))
                   (load {p} nil t t)
                   (aset (car (car load-history)) 0 ?{replacement_char})
                   (load {p} nil t t)
                   (let ((after-aset (list (equal (car (car load-history)) {p})
                                           (equal (car (car (cdr load-history))) {p_renamed})
                                           (length load-history))))
                     (setcar (car load-history) \"/fake/swapped.el\")
                     (garbage-collect)
                     (load {p} nil t t)
                     (list after-aset
                           (equal (car (car load-history)) {p})
                           (equal (car (car (cdr load-history))) \"/fake/swapped.el\")
                           (length load-history))))"
            ),
        );
        assert_eq!(out, "((t t 3) t t 4)");
    }

    #[test]
    fn partial_eval_merges_and_deduplicates_in_definition_order() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let out = shown(
            &mut vm,
            "(let ((load-history (list (list \"/tmp/p.el\" '(defun . p-old1) '(defun . p-old2))
                                       (list \"/tmp/other.el\"))))
               (let ((spine load-history))
                 (let ((current-load-list (list '(defun . p-new2) '(defun . p-old1)
                                                '(defun . p-new1) '(defun . p-new2) \"/tmp/p.el\")))
                   (romacs--build-load-history \"/tmp/p.el\" nil))
                 (list (eq load-history spine)
                       (car load-history)
                       (length load-history))))",
        );
        assert_eq!(
            out,
            "(t (\"/tmp/p.el\" (defun . p-new1) (defun . p-new2) (defun . p-old1) (defun . p-old2)) 2)"
        );
    }

    #[test]
    fn eval_buffer_preserves_current_load_list_cons_identity_for_watchers() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let fname = crate::host::lisp_text(std::env::temp_dir().join("lh-watcher-id.el").as_os_str());
        let out = shown(
            &mut vm,
            &format!(
                "(let ((captured nil)
                       (fname {fname:?})
                       (load-history nil)
                       (buf (get-buffer-create \" *lh-watch*\")))
                   (let ((watcher (lambda (_sym newval op _where)
                                    (if (and (eq op 'let) (null captured) (consp newval) (equal (car newval) fname))
                                        (setq captured newval)))))
                     (add-variable-watcher 'current-load-list watcher)
                     (unwind-protect
                         (save-current-buffer
                           (set-buffer buf)
                           (insert \"(defalias 'lh-w-f1 (lambda () 1))\\n(defalias 'lh-w-f2 (lambda () 2))\\n\")
                           (eval-buffer buf nil fname))
                       (remove-variable-watcher 'current-load-list watcher)
                       (kill-buffer buf)))
                   (list (eq captured (assoc fname load-history)) captured))"
            ),
        );
        assert_eq!(
            out,
            format!("(t ({fname:?} (defun . lh-w-f1) (defun . lh-w-f2)))")
        );
    }

    #[test]
    fn reload_and_partial_eval_copy_only_frozen_prefix_and_keep_tail_shared() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let out = shown(
            &mut vm,
            "(let* ((frozen-suffix (freeze (list (list \"/frz/a.el\" '(defun . fa))
                                                (list \"/frz/target.el\" '(defun . ft0))
                                                (list \"/frz/tail.el\" '(defun . ftail)))))
                    (frozen-tail (cdr (cdr frozen-suffix)))
                    (priv-head (cons (list \"/priv/head.el\" '(defun . ph)) frozen-suffix))
                    (load-history priv-head))
               ;; Partial eval into frozen target copies only the frozen prefix up to target.
               (let ((current-load-list (list '(defun . ft1) \"/frz/target.el\")))
                 (romacs--build-load-history \"/frz/target.el\" nil))
               (let* ((after-partial (assoc \"/frz/target.el\" load-history))
                      (partial-tail-eq (eq (cdr (cdr (cdr load-history))) frozen-tail))
                      (orig-untouched (equal (car (cdr frozen-suffix)) '(\"/frz/target.el\" (defun . ft0)))))
                 ;; Now reset to a fresh private-head + frozen-suffix and test full reload.
                 (setq load-history (cons (list \"/priv/head2.el\") frozen-suffix))
                 (let ((current-load-list (list '(defun . ft2) \"/frz/target.el\")))
                   (romacs--build-load-history \"/frz/target.el\" t))
                 (let* ((reload-tail-eq (eq (cdr (cdr (cdr load-history))) frozen-tail))
                        (reload-head (car load-history)))
                   ;; Subsequent indexed reload of the same target works cleanly in private memory.
                   (let ((current-load-list (list '(defun . ft3) \"/frz/target.el\")))
                     (romacs--build-load-history \"/frz/target.el\" t))
                   (list after-partial partial-tail-eq orig-untouched
                         reload-tail-eq reload-head (car load-history) (length load-history)))))",
        );
        assert_eq!(
            out,
            "((\"/frz/target.el\" (defun . ft1) (defun . ft0)) t t t (\"/frz/target.el\" (defun . ft2)) (\"/frz/target.el\" (defun . ft3)) 4)"
        );
    }

    #[test]
    fn eval_buffer_notifies_load_history_variable_watchers() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let fname = crate::host::lisp_text(std::env::temp_dir().join("lh-watch-set.el").as_os_str());
        let out = shown(
            &mut vm,
            &format!(
                "(let ((events nil)
                       (fname {fname:?})
                       (load-history nil)
                       (buf (get-buffer-create \" *lh-watch-set*\")))
                   (let ((watcher (lambda (sym newval op _where)
                                    (setq events (cons (list sym op (length load-history) (length newval) (length current-load-list)) events)))))
                     (add-variable-watcher 'load-history watcher)
                     (unwind-protect
                         (save-current-buffer
                           (set-buffer buf)
                           (insert \"(defalias 'lh-ws-fn (lambda () 1))\\n\")
                           (eval-buffer buf nil fname)
                           (eval-buffer buf nil fname))
                       (remove-variable-watcher 'load-history watcher)
                       (kill-buffer buf)))
                   (list (nreverse events) (car-safe (car-safe load-history)) (length load-history)))"
            ),
        );
        assert_eq!(
            out,
            format!("(((load-history set 0 1 2) (load-history set 1 0 2) (load-history set 0 1 2)) {fname:?} 1)")
        );
    }

    #[test]
    fn nested_eval_buffer_with_local_current_load_list_preserves_outer_list() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let outer_name = crate::host::lisp_text(std::env::temp_dir().join("lh-outer.el").as_os_str());
        let inner_name = crate::host::lisp_text(std::env::temp_dir().join("lh-inner.el").as_os_str());
        let out = shown(
            &mut vm,
            &format!(
                "(let ((load-history nil)
                       (outer (get-buffer-create \" *lh-outer*\"))
                       (inner (get-buffer-create \" *lh-inner*\")))
                   (unwind-protect
                       (progn
                         (save-current-buffer
                           (set-buffer inner)
                           (make-local-variable 'current-load-list)
                           (insert \"(defalias 'lh-nest-in (lambda () 1))\\n\"))
                         (save-current-buffer
                           (set-buffer outer)
                           (insert \"(defalias 'lh-nest-out1 (lambda () 1))\\n\"
                                   \"(eval-buffer \\\" *lh-inner*\\\" nil \\\"{inner_name}\\\")\\n\"
                                   \"(defalias 'lh-nest-out2 (lambda () 2))\\n\")
                           (eval-buffer outer nil \"{outer_name}\"))
                         (list (assoc \"{outer_name}\" load-history)
                               (assoc \"{inner_name}\" load-history)))
                     (kill-buffer outer)
                     (kill-buffer inner)))"
            ),
        );
        assert_eq!(
            out,
            format!("(({outer_name:?} (defun . lh-nest-out1) (defun . lh-nest-out2)) ({inner_name:?} (defun . lh-nest-in)))")
        );
    }

    #[test]
    fn switching_load_list_does_not_drop_load_history_watches() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(provide 'lh-watch-feat)");
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("lh-watch.el");
        std::fs::write(&f, ";;; -*- lexical-binding: t -*-\n(defun lh-w () 1)\n").unwrap();
        let p = serde_json::to_string(&crate::host::lisp_text(f.as_os_str())).unwrap();
        shown(
            &mut vm,
            &format!(
                "(progn
                   (setq load-history (list (list \"/fake/w1.el\")))
                   (load {p} nil t t)
                   (setq lh-watched-head load-history)
                   (let ((current-load-list load-history))
                     (require 'lh-watch-feat))
                   (let ((current-load-list (list 'other)))
                     (require 'lh-watch-feat)))"
            ),
        );
        let stamp_before = vm.list_stamp(Kind::LoadHistory);
        shown(&mut vm, "(setcar (car lh-watched-head) \"/fake/changed.el\")");
        assert_ne!(vm.list_stamp(Kind::LoadHistory), stamp_before);
    }

    #[test]
    fn switching_lists_after_gc_retires_both_sets_of_watches() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, r#"(progn
            (provide 'lh-retire)
            (setq old-list (list (list "old")))
            (let ((load-history old-list) (current-load-list old-list))
              (require 'lh-retire)
              (setq current-load-list nil)
              (romacs--build-load-history "old" nil)))"#);
        assert!(vm.collect_minor(&[]));
        shown(&mut vm, r#"(let ((load-history (list (list "new"))) (current-load-list (list 'new)))
              (require 'lh-retire)
              (setq current-load-list nil)
              (romacs--build-load-history "new" nil))"#);
        let stamps = |vm: &Vm| [vm.list_stamp(Kind::LoadList), vm.list_stamp(Kind::LoadHistory)];
        let before = stamps(&vm);
        shown(&mut vm, "(progn (setcar (car old-list) nil) (setcdr old-list nil))");
        assert_eq!(before, stamps(&vm));
    }

    #[test]
    fn reversing_shared_spine_drops_detached_history_keys() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        for filename in ["new", "replace"] {
            let out = shown(&mut vm, &format!(r#"
                (let* ((load-history (list (list "keep") (list "detached") (list "replace") nil))
                       (current-load-list load-history))
                  (romacs--build-load-history "{filename}" t)
                  (setq current-load-list (list "detached"))
                  (romacs--build-load-history "detached" nil)
                  (assoc "detached" load-history))"#));
            assert_eq!(out, r#"("detached")"#, "{filename}");
        }
    }
}
