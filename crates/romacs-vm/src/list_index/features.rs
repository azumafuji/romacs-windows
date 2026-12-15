//! `features`' index: the features of the list it was made from, and the
//! cells `provide` consed on since, so `featurep`, `provide` and `require`
//! ask a set instead of walking the list (fns.c Fmemq).
use super::{Kind, Stamp, Watch};
use crate::{Result, Value, Vm};
use std::collections::HashSet;

pub(crate) struct FeatureIndex {
    /// The list the set is of.
    head: Value,
    stamp: Stamp,
    /// The bits of each member.
    members: HashSet<u64>,
    /// The cells watched.
    cells: Vec<Value>,
}

impl FeatureIndex {
    fn extend(&mut self, cells: impl Iterator<Item = Result<(Value, Value)>>) -> Result<()> {
        for pair in cells {
            let (cell, feature) = pair?;
            self.cells.push(cell);
            self.members.insert(feature.0);
        }
        Ok(())
    }
}

impl Vm {
    /// Fmemq ends at the first match, even in a dotted or circular list.
    /// Only a proper list gets an index and watches.
    pub(crate) fn features_member(&mut self, list: Value, feature: Value) -> Result<bool> {
        let stamp = self.list_stamp(Kind::Features);
        let mut index = self.list_indexes.features.take().unwrap_or_else(|| FeatureIndex {
            head: Value::NIL, stamp, members: HashSet::new(), cells: Vec::new(),
        });
        let mut watched = index.cells.len();
        if index.stamp != stamp || index.head == Value::NIL
            || index.extend(self.conses().index_cells(list, index.head)).is_err()
        {
            self.change_watches(Kind::Features, index.cells.drain(..watched), Watch::unwatch);
            index.cells.clear();
            index.members.clear();
            watched = 0;
            if let Err(error) = index.extend(self.conses().index_cells(list, Value::NIL)) {
                return if index.members.contains(&feature.0) { Ok(true) } else { Err(error) };
            }
        }
        self.change_watches(Kind::Features, index.cells[watched..].iter().copied(), Watch::watch);
        let found = index.members.contains(&feature.0);
        (index.head, index.stamp) = (list, stamp);
        self.list_indexes.features = Some(index);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    fn shown(vm: &mut Vm, source: &str) -> String {
        vm.eval_source(source).unwrap_or_else(|e| panic!("{source}: {e}")).display().unwrap()
    }

    /// The index answers as Fmemq of the list as it is now: after `provide`,
    /// a `let` of `features`, `delq` and `setcdr` into the list, and a
    /// collection.
    #[test]
    fn featurep_follows_every_change_of_features() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(progn (provide 'fi-a) (provide 'fi-b) (provide 'fi-c))");
        assert_eq!(shown(&mut vm, "(list (featurep 'fi-a) (featurep 'fi-b) (featurep 'fi-none))"), "(t t nil)");
        assert_eq!(shown(&mut vm, "(list (let ((features (list 'fi-x))) (list (featurep 'fi-x) (featurep 'fi-a))) (featurep 'fi-x) (featurep 'fi-a))"), "((t nil) nil t)");
        assert_eq!(shown(&mut vm, "(progn (setq features (delq 'fi-b features)) (list (featurep 'fi-b) (featurep 'fi-a) (featurep 'fi-c)))"), "(nil t t)");
        assert_eq!(shown(&mut vm, "(progn (setcdr features (cons 'fi-d (cdr features))) (list (featurep 'fi-d) (featurep 'fi-c)))"), "(t t)");
        assert_eq!(shown(&mut vm, "(progn (setcar (cdr features) 'fi-e) (list (featurep 'fi-d) (featurep 'fi-e)))"), "(nil t)");
        assert_eq!(shown(&mut vm, "(progn (garbage-collect) (provide 'fi-f) (list (featurep 'fi-f) (featurep 'fi-e) (featurep 'fi-d)))"), "(t t nil)");
    }

    #[test]
    fn prepends_and_malformed_tails_keep_first_match_semantics() {
        let mut vm = Vm::new();
        let found = vm.intern("found");
        let absent = vm.intern("absent");
        let mut list = vm.alloc_cons(found, crate::Value::NIL);
        for count in [0, 1, 63, 64, 65, 129] {
            for _ in 0..count { list = vm.alloc_cons(crate::Value::TRUE, list); }
            assert_eq!(vm.features_member(list, found), Ok(true));
            assert_eq!(vm.features_member(list, absent), Ok(false));
        }
        let dotted = vm.alloc_cons(found, crate::Value::TRUE);
        assert_eq!(vm.features_member(dotted, found), Ok(true));
        assert_eq!(vm.features_member(dotted, absent).unwrap_err(), vm.cons_pair(crate::Value::TRUE).unwrap_err());
        vm.conses.set_cdr(dotted.index(3).unwrap(), dotted);
        assert_eq!(vm.features_member(dotted, found), Ok(true));
        assert_eq!(vm.features_member(dotted, absent).unwrap_err(), "circular list");
        assert!(vm.list_indexes.features.is_none());
    }
}
