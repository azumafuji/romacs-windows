//! Work a collection leaves for Lisp. Only a completed mark transfers
//! unreachable finalizers to the queue that keeps them alive.
use crate::{HashSet, Value, Vm, data::Object, table::Table};

#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Aftermath {
    /// alloc.c's `finalizers`: every finalizer not yet found unreachable.
    /// Not roots; the collector dooms those it does not reach.
    // GC_CLASS(Cache)
    finalizers: Vec<Value>,
    /// alloc.c's `doomed_finalizers': unreachable finalizers kept alive
    /// until `romacs--run-finalizers' calls their functions.
    // GC_CLASS(Root)
    doomed_finalizers: std::collections::VecDeque<Value>,
    /// A collection ended since `post-gc-hook` last ran or was found nil (`Vm::post_gc_hook_due`).
    // GC_CLASS(Free)
    pub(crate) post_gc_due: bool,
    /// A collection found a list for `undo-outer-limit-function`, and the
    /// aftermath has not looked (`Vm::take_undo_offer`).
    // GC_CLASS(Free)
    pub(crate) undo_offers_due: bool,
}

impl Aftermath {
    pub(crate) fn register(&mut self, finalizer: Value) {
        self.finalizers.push(finalizer);
    }

    pub(crate) fn take_doomed(&mut self) -> Option<Value> {
        self.doomed_finalizers.pop_front()
    }

    pub(crate) fn doomed(&self) -> impl Iterator<Item = Value> + '_ {
        self.doomed_finalizers.iter().copied()
    }

    pub(super) fn queued(&self) -> bool {
        !self.doomed_finalizers.is_empty() || self.undo_offers_due
    }

    pub(crate) fn clear(&mut self) {
        self.finalizers.clear();
        self.doomed_finalizers.clear();
        self.post_gc_due = false;
        self.undo_offers_due = false;
    }

    /// A compaction moves both queues, though only the doomed one is a root.
    pub(super) fn rewrite(&mut self, rewrite: &impl Fn(&mut Value)) {
        for value in self.finalizers.iter_mut().chain(&mut self.doomed_finalizers) {
            rewrite(value);
        }
    }

    /// alloc.c `queue_doomed_finalizers` and `mark_finalizer_list`: the
    /// finalizers marking has not reached are marked, with their functions,
    /// to survive until they run, and go to DOOMED, which the collection
    /// moves to the doomed queue once it can no longer give way to a key
    /// (`collect_marked`). True when any was doomed.
    pub(super) fn find_unreachable(&self, objects: &Table<Object>, pending: &mut Vec<Value>, doomed: &mut Vec<Value>) -> bool {
        let start = doomed.len();
        doomed.extend(self.finalizers.iter().copied().filter(|&f| {
            !(Vm::image_value(f) || objects.marked(f.payload() as usize - 1))
        }));
        pending.extend_from_slice(&doomed[start..]);
        doomed.len() != start
    }

    /// The finalizers a mark DOOMED leave the live list for the doomed one.
    pub(super) fn doom(&mut self, doomed: &[Value]) {
        if !doomed.is_empty() {
            let gone: HashSet<u64> = doomed.iter().map(|f| f.0).collect();
            self.finalizers.retain(|f| !gone.contains(&f.0));
            self.doomed_finalizers.extend(doomed.iter().copied());
        }
    }

    #[cfg(test)]
    pub(crate) fn queue_lengths(&self) -> (usize, usize) {
        (self.finalizers.len(), self.doomed_finalizers.len())
    }
}
