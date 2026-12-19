//! `current-load-list`'s cursor: whether the list ends in a file's name and
//! which `(require . FEATURE)` pairs it already records, known below the head
//! last asked about. The list grows only at its head, so only the cells consed
//! on since are walked, where GNU walks the whole list each time; its spine and
//! entry conses are watched, so any in-place `setcar` or `setcdr` rebuilds it.
use super::{Kind, Stamp, Watch};
use crate::{Value, Vm};
use rustc_hash::FxHashSet;

pub(crate) struct LoadList {
    head: Value,
    ends_in_file: bool,
    stamp: Stamp,
    requires: FxHashSet<u64>,
    cells: Vec<Value>,
    extras: Vec<Value>,
}

impl LoadList {
    fn new(stamp: Stamp) -> Self {
        Self {
            head: Value::NIL,
            ends_in_file: false,
            stamp,
            requires: FxHashSet::default(),
            cells: Vec::new(),
            extras: Vec::new(),
        }
    }
}

struct PrefixScan {
    tail: Value,
    ends_in_file: bool,
    hit_limit: bool,
    requires: Vec<u64>,
}

impl Vm {
    fn scan_load_list_prefix(
        &self,
        list: Value,
        stop: Value,
        require: Value,
        cursor: &mut LoadList,
    ) -> PrefixScan {
        let limit = self.list_limit();
        let mut tail = list;
        let mut ends_in_file = false;
        let mut hit_limit = false;
        let mut requires = Vec::new();
        for step in 0..=limit {
            if tail == stop {
                break;
            }
            let Some((entry, rest)) = self.cons_pair_if(tail) else {
                break;
            };
            if step == limit {
                hit_limit = true;
                break;
            }
            cursor.cells.push(tail);
            if let Some((car, cdr)) = self.cons_pair_if(entry) {
                cursor.extras.push(entry);
                if car == require {
                    requires.push(cdr.0);
                }
            }
            if rest == Value::NIL && self.source_string_if(entry).is_some() {
                ends_in_file = true;
                cursor.extras.push(entry);
            } else {
                ends_in_file = false;
            }
            tail = rest;
        }
        PrefixScan { tail, ends_in_file, hit_limit, requires }
    }

    fn finish_load_list_reset(
        &mut self,
        mut cursor: LoadList,
        list: Value,
        old: (usize, usize),
        stamp: Stamp,
        scan: PrefixScan,
        feature: Value,
    ) -> (bool, bool) {
        let (old_cells, old_extras) = old;
        self.change_watches(
            Kind::LoadList,
            cursor.cells.drain(..old_cells).chain(cursor.extras.drain(..old_extras)),
            Watch::unwatch,
        );
        cursor.requires = scan.requires.into_iter().collect();
        self.change_watches(
            Kind::LoadList,
            cursor.cells.iter().chain(&cursor.extras).copied(),
            Watch::watch,
        );
        let present = cursor.requires.contains(&feature.0);
        (cursor.head, cursor.ends_in_file, cursor.stamp) = (list, scan.ends_in_file, stamp);
        self.list_indexes.load_list = Some(cursor);
        (scan.ends_in_file, present)
    }

    /// Whether LIST (`current-load-list`) ends in a file's name, and whether it
    /// already contains `(REQUIRE . FEATURE)`.
    pub(crate) fn load_list_require_status(
        &mut self,
        list: Value,
        require: Value,
        feature: Value,
    ) -> (bool, bool) {
        let stamp = self.list_stamp(Kind::LoadList);
        if let Some(cursor) = self.list_indexes.load_list.as_ref()
            && cursor.stamp == stamp
            && cursor.head == list
        {
            return (cursor.ends_in_file, cursor.requires.contains(&feature.0));
        }
        let mut cursor = self.list_indexes.load_list.take().unwrap_or_else(|| LoadList::new(stamp));
        let (old_cells, old_extras, old_stamp) = (cursor.cells.len(), cursor.extras.len(), cursor.stamp);
        let stop = if old_stamp == stamp { cursor.head } else { Value::NIL };
        let scan = self.scan_load_list_prefix(list, stop, require, &mut cursor);
        if scan.hit_limit {
            let found = scan.requires.contains(&feature.0);
            self.change_watches(
                Kind::LoadList,
                cursor.cells[..old_cells].iter().chain(&cursor.extras[..old_extras]).copied(),
                Watch::unwatch,
            );
            return (false, found);
        }
        if scan.tail != stop || stop == Value::NIL {
            return self.finish_load_list_reset(cursor, list, (old_cells, old_extras), stamp, scan, feature);
        }
        cursor.requires.extend(scan.requires);
        self.change_watches(
            Kind::LoadList,
            cursor.cells[old_cells..].iter().chain(&cursor.extras[old_extras..]).copied(),
            Watch::watch,
        );
        let present = cursor.requires.contains(&feature.0);
        let ends_in_file = cursor.ends_in_file;
        (cursor.head, cursor.stamp) = (list, stamp);
        self.list_indexes.load_list = Some(cursor);
        (ends_in_file, present)
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    /// Alternating between two bindings of `current-load-list`, as an
    /// inner and an outer load do, keeps only the cells of the list last
    /// asked about watched.
    #[test]
    fn the_cursor_watches_only_the_list_last_asked_about() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source("(provide 'll-a)").unwrap();
        for _ in 0..20 {
            vm.eval_source("(let ((current-load-list (list 'a 'b 'c))) (require 'll-a))").unwrap();
            vm.eval_source("(let ((current-load-list (list 'x 'y))) (require 'll-a))").unwrap();
        }
        assert_eq!(vm.list_indexes.load_list.as_ref().map(|cursor| cursor.cells.len()), Some(2));
    }

    /// Mutating a `(require . SYM)` or `(provide . SYM)` entry cell in place
    /// invalidates the cursor so `attach_require` sees the updated contents.
    #[test]
    fn require_cursor_tracks_in_place_entry_mutations_and_gc() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source("(progn (provide 'll-m1) (provide 'll-m2))").unwrap();
        let out = vm
            .eval_source(
                "(let ((current-load-list (list (cons 'provide 'll-m1) \"/tmp/ll-m.el\"))
                       (load-in-progress t))
                   (require 'll-m1)
                   (setcdr (car current-load-list) 'll-m2)
                   (require 'll-m1)
                   (garbage-collect)
                   (require 'll-m1)
                   (require 'll-m2)
                   current-load-list)",
            )
            .unwrap()
            .display()
            .unwrap();
        assert_eq!(out, "((require . ll-m1) (require . ll-m2) (provide . ll-m1) \"/tmp/ll-m.el\")");
        let mutated_tag = vm
            .eval_source(
                "(let ((current-load-list (list (cons 'provide 'll-m1) \"/tmp/ll-m.el\"))
                       (load-in-progress t))
                   (require 'll-m2)
                   (setcar (car (cdr current-load-list)) 'require)
                   (require 'll-m1)
                   current-load-list)",
            )
            .unwrap()
            .display()
            .unwrap();
        assert_eq!(mutated_tag, "((require . ll-m2) (require . ll-m1) \"/tmp/ll-m.el\")");
    }
}
