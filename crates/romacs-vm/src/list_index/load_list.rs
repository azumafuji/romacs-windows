//! `current-load-list`'s cursor: whether the list ends in a file's name,
//! known below the head last asked about. The list grows only at its head,
//! so only the cells consed on since are walked, where GNU walks the whole
//! list each time; its cells are watched, so a `setcar` or `setcdr` into
//! one walks it whole again.
use super::{Kind, Stamp, Watch};
use crate::{Value, Vm};

pub(crate) struct LoadList {
    head: Value,
    ends_in_file: bool,
    stamp: Stamp,
    cells: Vec<Value>,
}

impl Vm {
    /// Whether LIST, `current-load-list`, ends in a file's name: outside a
    /// load, a `require` is a dependency only then.
    pub(crate) fn load_list_ends_in_file(&mut self, list: Value) -> bool {
        let stamp = self.list_stamp(Kind::LoadList);
        let mut cursor = self.list_indexes.load_list.take().unwrap_or_else(|| LoadList {
            head: Value::NIL, ends_in_file: false, stamp, cells: Vec::new(),
        });
        let old = cursor.cells.len();
        let stop = if cursor.stamp == stamp { cursor.head } else { Value::NIL };
        let mut tail = list;
        let mut ends_in_file = false;
        for _ in 0..self.list_limit() {
            if tail == stop { break; }
            let Some((entry, rest)) = self.cons_pair_if(tail) else { break };
            cursor.cells.push(tail);
            ends_in_file = rest == Value::NIL && self.source_string_if(entry).is_some();
            tail = rest;
        }
        // A different binding replaces the old watches. Extending this
        // binding only watches the prefix added since the last lookup.
        let start = if tail == stop && stop != Value::NIL {
            ends_in_file = cursor.ends_in_file;
            old
        } else {
            self.change_watches(Kind::LoadList, cursor.cells.drain(..old), Watch::unwatch);
            0
        };
        self.change_watches(Kind::LoadList, cursor.cells[start..].iter().copied(), Watch::watch);
        (cursor.head, cursor.ends_in_file, cursor.stamp) = (list, ends_in_file, stamp);
        self.list_indexes.load_list = Some(cursor);
        ends_in_file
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
}
