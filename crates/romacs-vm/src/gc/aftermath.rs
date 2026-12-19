//! Work a collection leaves for Lisp. Only a completed mark transfers
//! unreachable finalizers to the queue that keeps them alive.
use crate::{HashSet, Value, Vm, data::Object, table::Table, threaded};

#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Aftermath {
    /// alloc.c's `finalizers`: every finalizer not yet found unreachable.
    /// Not roots; the collector dooms those it does not reach.
    // GC_CLASS(Cache)
    finalizers: Vec<Value>,
    /// Only registrations since the last promotion can die in a minor.
    // GC_CLASS(Free)
    young_from: usize,
    /// alloc.c's `doomed_finalizers': unreachable finalizers kept alive
    /// until `romacs--run-finalizers' calls their functions.
    // GC_CLASS(Root)
    doomed_finalizers: std::collections::VecDeque<Value>,
    /// A collection ended since `post-gc-hook` last ran or was found nil (`Vm::aftermath_pending`).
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

    /// The cheap test of a collection's aftermath: doomed finalizers, an undo
    /// list to offer, or a collection whose `post-gc-hook` is not yet looked
    /// at. Most polls find none.
    #[inline]
    pub(crate) fn flagged(&self) -> bool {
        self.queued() || self.post_gc_due
    }

    fn queued(&self) -> bool {
        !self.doomed_finalizers.is_empty() || self.undo_offers_due
    }

    pub(crate) fn clear(&mut self) {
        self.finalizers.clear();
        self.young_from = 0;
        self.doomed_finalizers.clear();
        self.post_gc_due = false;
        self.undo_offers_due = false;
    }

    pub(super) fn settle(&mut self) {
        self.young_from = self.finalizers.len();
    }

    fn from(&self, minor: bool) -> usize {
        if minor { self.young_from } else { 0 }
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
    pub(super) fn find_unreachable(&self, minor: bool, objects: &Table<Object>, pending: &mut Vec<Value>, doomed: &mut Vec<Value>) -> bool {
        let start = doomed.len();
        doomed.extend(self.finalizers[self.from(minor)..].iter().copied().filter(|&f| {
            !(Vm::image_value(f) || objects.marked(f.payload() - 1))
        }));
        pending.extend_from_slice(&doomed[start..]);
        doomed.len() != start
    }

    /// The finalizers a mark DOOMED leave the live list for the doomed one.
    pub(super) fn doom(&mut self, minor: bool, doomed: &[Value]) {
        if !doomed.is_empty() {
            let gone: HashSet<u64> = doomed.iter().map(|f| f.0).collect();
            let from = self.from(minor);
            self.doomed_finalizers.extend(self.finalizers.extract_if(from.., |f| gone.contains(&f.0)));
        }
    }

    #[cfg(test)]
    pub(crate) fn queue_lengths(&self) -> (usize, usize) {
        (self.finalizers.len(), self.doomed_finalizers.len())
    }
}

impl Vm {
    /// `romacs--run-finalizers' when a collection left doomed finalizers or a
    /// `post-gc-hook' to run, and the prelude defines it. Lisp runs them, never
    /// the collector. With finalizers doomed the hook is not looked at here:
    /// one of them may yet add to it.
    pub(crate) fn finalizer_runner(&mut self) -> Option<Value> {
        if !self.aftermath_pending() { return None; }
        let &slot = self.names.get("romacs--run-finalizers")?;
        let function = self.slots[slot].function;
        (function != Value::NIL && function != Value::UNBOUND).then(|| Value::reference(slot + 1, 7))
    }
    /// A queued finalizer may install the hook, so check the hook only
    /// after the queue empties. A nil hook clears the flag until the next
    /// collection. Looking up an absent hook must not intern it.
    pub(crate) fn aftermath_pending(&mut self) -> bool {
        if self.aftermath.queued() { return true; }
        if !self.aftermath.post_gc_due { return false; }
        self.aftermath.post_gc_due = self.names.get("post-gc-hook").copied()
            .is_some_and(|hook| self.variable_value(hook).is_ok_and(|value| value != Value::NIL));
        self.aftermath.post_gc_due
    }
    /// The gate for every automatic path, with OWN engines of its own running
    /// (1 at an engine's poll or wait, 0 at a request's end): the runner, when
    /// aftermath is pending, nothing holds it back (`Vm::aftermath_held`: no
    /// escape unwound, no cleanup or run in progress, in any engine) and the
    /// heap may be collected (VM2-GC-FINALIZER). An explicit `garbage-collect`
    /// asks `finalizer_runner` itself.
    pub(crate) fn safe_runner(&mut self, own: usize) -> Option<Value> {
        if !self.may_collect(own) || self.aftermath_held() { return None; }
        self.finalizer_runner()
    }
    /// Whether anything in progress holds aftermath back: an escape being
    /// unwound, a run of aftermath, or a suspended engine's cleanup. A running
    /// engine answers for its own cleanups (`Engine::safe_runner`), and an
    /// engine that is neither fails `may_collect`.
    pub(crate) fn aftermath_held(&self) -> bool {
        self.mutator.unwinding != 0 || self.mutator.aftermath_runs != 0 || self.mutator_rest.suspended.iter().any(threaded::Suspended::in_cleanup)
    }
}
