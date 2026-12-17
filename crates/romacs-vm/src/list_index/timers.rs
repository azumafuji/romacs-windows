//! The timer lists' indexes: each cell by when its timer fires, the cell
//! before it, and each timer's cell, so `timer--activate` finds its place
//! and `cancel-timer` its cell in a lookup. Made only of a list that is
//! sorted, of distinct timers in private cells; any other list is walked as
//! GNU walks it. The cells and the timers are watched: a store into one, a
//! new time say, makes the index again; a slot no index orders by, the
//! triggered flag say, is set through `timer_flags_kept`.
use super::{Kind, Stamp, Watch};
use crate::data::Object;
use crate::{Value, Vm};
use std::collections::{HashMap, HashSet};

mod order;

/// When the timer of FIELDS, a `timer.el` vector's, fires, in picoseconds
/// since the epoch: its (HIGH LOW USEC PSEC) exactly, as
/// `timer--time-less-p` compares them, its triggered flag aside. None for
/// anything but a timer of fixnum fields, of 10 slots or an old `.elc`'s 9
/// (`timerp`).
pub(crate) fn timer_picos(fields: &[Value]) -> Option<i128> {
    if !(9..=10).contains(&fields.len()) {
        return None;
    }
    let field = |k: usize| fields[k].integer_value().map(i128::from);
    let seconds = field(1)?.checked_mul(65536)?.checked_add(field(2)?)?;
    seconds.checked_mul(1_000_000)?.checked_add(field(3)?)?.checked_mul(1_000_000)?.checked_add(field(8)?)
}

/// Whether FIELDS is a triggered ten-slot timer (`rearm_idle_timers`).
pub(crate) fn is_triggered(fields: &[Value]) -> bool {
    fields.len() == 10 && fields[0] != Value::NIL
}

/// A live ten-slot timer, rounded down as `keyboard.c`'s `decode_timer`.
pub(crate) fn deadline(fields: &[Value]) -> Option<i64> {
    if fields.len() != 10 || fields[0] != Value::NIL { return None; }
    i64::try_from(timer_picos(fields)?.div_euclid(1000)).ok()
}

pub(crate) struct TimerIndex {
    head: Value,
    stamp: Stamp,
    compactions: u64,
    /// An immutable tree in list order, shared with running timer passes.
    order: Value,
    /// Finish watching a new activation after timer.el sets its flags,
    /// at the next insertion or before a pass can take this queue.
    pending: Option<Value>,
    /// Triggered ten-slot timers, a subset of the watched timer keys.
    triggered: HashSet<u64>,
    /// Each cell's key in `order`, and the cell before it (nil for the head).
    cells: HashMap<u64, ((i128, i64), Value)>,
    /// Each timer's cell: also the exact set of watched (timer, cell) pairs.
    timers: HashMap<u64, Value>,
}

/// What the index of `timer-idle-list` when IDLE, else `timer-list`, watches as.
fn kind(idle: bool) -> Kind {
    if idle { Kind::IdleTimers } else { Kind::Timers }
}

impl TimerIndex {
    fn build(vm: &mut Vm, idle: bool, head: Value, stamp: Stamp, timers: &[(Value, Value, i128)]) -> Option<Self> {
        let mut index = Self {
            head, stamp, compactions: vm.pass_compactions(), order: Value::NIL,
            pending: None, triggered: HashSet::new(), cells: HashMap::new(), timers: HashMap::new(),
        };
        let (mut previous, mut latest) = (Value::NIL, i128::MIN);
        let mut entries = Vec::with_capacity(timers.len());
        for (place, &(cell, timer, time)) in timers.iter().enumerate() {
            if time < latest || index.timers.insert(timer.0, cell).is_some() { return None; }
            let key = (time, i64::try_from(place).ok()?);
            entries.push(timer);
            index.cells.insert(cell.0, (key, previous));
            if vm.timer_triggered(timer) { index.triggered.insert(timer.0); }
            (previous, latest) = (cell, time);
        }
        for &timer in &entries { vm.watch_pass_timer(timer, idle); }
        index.order = vm.timer_tree(&entries, 0);
        Some(index)
    }

    // HashSet iteration visits spare capacity. Release it geometrically
    // so the next sparse rearm is proportional to the remaining triggers.
    fn untrigger(&mut self, timer: Value) {
        if self.triggered.remove(&timer.0) && self.triggered.len() < self.triggered.capacity() / 4 {
            self.triggered.shrink_to_fit();
        }
    }

    fn watches(&self) -> impl Iterator<Item = Value> + '_ {
        self.timers.iter().flat_map(|(&timer, &cell)| [cell, Value(timer)])
    }

    /// Equal times fire newest first. OLD keys keep their relative order.
    fn insert(&mut self, vm: &mut Vm, time: i128, timer: Value, [cell, previous, next, head]: [Value; 4], stamp: Stamp) -> bool {
        if self.timers.contains_key(&timer.0) || self.cells.contains_key(&cell.0) { return false; }
        let (_, place) = vm.timer_before(self.order, time);
        self.order = vm.timer_change(self.order, (time, place), Some(timer));
        self.cells.insert(cell.0, ((time, place), previous));
        if let Some(after) = self.cells.get_mut(&next.0) { after.1 = cell; }
        self.timers.insert(timer.0, cell);
        if vm.timer_triggered(timer) { self.triggered.insert(timer.0); }
        (self.head, self.stamp) = (head, stamp);
        true
    }

    fn remove(&mut self, vm: &mut Vm, timer: Value, [cell, next, head]: [Value; 3], stamp: Stamp) -> Option<()> {
        let (key, previous) = self.cells.remove(&cell.0)?;
        self.order = vm.timer_change(self.order, key, None);
        self.timers.remove(&timer.0);
        self.untrigger(timer);
        if self.pending == Some(timer) { self.pending = None; }
        if let Some(after) = self.cells.get_mut(&next.0) { after.1 = previous; }
        (self.head, self.stamp) = (head, stamp);
        Some(())
    }
}

impl Vm {
    /// Keep a current queue across a nonmoving collection only if its
    /// head is already held by a permanent symbol. Never extend the life
    /// of timers from an expired binding or a private list argument.
    /// Compaction (including world capture) discards both indexes.
    pub(crate) fn root_timer_indexes(&mut self) -> Option<crate::gc::RootFrame> {
        use crate::known::Known;
        if self.will_compact() { return None; }
        let mut roots = [Value::NIL; 2];
        for (i, name) in [Known::TimerList, Known::TimerIdleList].into_iter().enumerate() {
            let Some(index) = &self.list_indexes.timers[i] else { continue };
            if index.order != Value::NIL && index.stamp == self.list_stamp(kind(i != 0))
                && let Some(slot) = self.known_slot_peek(name)
                && !self.slots[slot].home.reclaimable() && self.var(slot) == index.head
            {
                roots[i] = index.order;
            }
        }
        (roots != [Value::NIL; 2]).then(|| self.root_frame(&roots))
    }

    pub(crate) fn release_timer_indexes(&mut self, frame: crate::gc::RootFrame) {
        let roots = self.release_frame::<2>(frame);
        for (index, root) in self.list_indexes.timers.iter_mut().zip(roots) {
            if root != Value::NIL && let Some(index) = index {
                debug_assert_eq!(root, index.order);
                // Keep both watch counts: any store during collection
                // still invalidates the index.
                index.stamp.0[0] = self.forwarded.collection_epoch;
            }
        }
    }

    fn timer_time(&self, timer: Value) -> Option<i128> {
        let Object::Vector(fields) = self.object_if(timer)? else { return None };
        timer_picos(fields)
    }

    fn timer_triggered(&self, timer: Value) -> bool {
        matches!(self.object_if(timer), Some(Object::Vector(fields)) if is_triggered(fields))
    }

    /// Only private conses can be relinked by the caller.
    fn timer_index(&mut self, idle: bool, list: Value) -> Option<&TimerIndex> {
        let (slot, kind) = (usize::from(idle), kind(idle));
        let stamp = self.list_stamp(kind);
        if self.list_indexes.timers[slot].as_ref().is_none_or(|i| i.stamp != stamp || i.head != list) {
            if let Some(stale) = self.list_indexes.timers[slot].take()
                && stale.compactions == self.pass_compactions()
            {
                self.change_watches(kind, stale.watches(), Watch::unwatch);
            }
            let timers = self.conses().index_cells(list, Value::NIL).map(|pair| {
                let (cell, timer) = pair.ok()?;
                if Self::image_value(cell) { return None; }
                Some((cell, timer, self.timer_time(timer)?))
            }).collect::<Option<Vec<_>>>()?;
            let index = TimerIndex::build(self, idle, list, stamp, &timers)?;
            self.change_watches(kind, index.watches(), Watch::watch);
            self.list_indexes.timers[slot] = Some(index);
        }
        self.list_indexes.timers[slot].as_ref()
    }
    /// Where TIMER goes in LIST (see `timer_index`): the cell of the last
    /// timer firing before it, nil when it goes first; None when LIST has
    /// no index or TIMER is no timer.
    pub(crate) fn timer_place(&mut self, idle: bool, list: Value, timer: Value) -> Option<Value> {
        let time = self.timer_time(timer)?;
        let root = self.timer_index(idle, list)?.order;
        let (previous, _) = self.timer_before(root, time);
        Some(self.list_indexes.timers[usize::from(idle)].as_ref()?.timers.get(&previous.0).copied().unwrap_or(Value::NIL))
    }
    /// TIMER went into CELL, after PREVIOUS and before NEXT, at `timer_place`:
    /// HEAD is the list now.
    pub(crate) fn timer_inserted(&mut self, idle: bool, timer: Value, links: [Value; 4]) {
        let (slot, kind) = (usize::from(idle), kind(idle));
        let Some(time) = self.timer_time(timer) else { return };
        let stamp = self.list_stamp(kind);
        let private = self.private_cons(links[0]).is_some();
        let Some(mut index) = self.list_indexes.timers[slot].take() else { return };
        if private && index.insert(self, time, timer, links, stamp) {
            if let Some(previous) = index.pending.replace(timer) { self.watch_pass_timer(previous, idle); }
            self.list_indexes.timers[slot] = Some(index);
            self.change_watches(kind, [links[0], timer], Watch::watch);
        } else {
            self.change_watches(kind, index.watches(), Watch::unwatch);
        }
    }
    /// TIMER's cell in LIST and the cell before it (nil when the head),
    /// both nil when TIMER is not in LIST; None when LIST has no index.
    pub(crate) fn timer_cell(&mut self, idle: bool, list: Value, timer: Value) -> Option<(Value, Value)> {
        let index = self.timer_index(idle, list)?;
        let Some(&cell) = index.timers.get(&timer.0) else { return Some((Value::NIL, Value::NIL)) };
        Some((cell, index.cells[&cell.0].1))
    }
    /// TIMER's CELL, before NEXT, left the list at `timer_cell`: HEAD is
    /// the list now.
    pub(crate) fn timer_removed(&mut self, idle: bool, timer: Value, links: [Value; 3]) {
        let kind = kind(idle);
        let stamp = self.list_stamp(kind);
        if let Some(mut index) = self.list_indexes.timers[usize::from(idle)].take()
            && index.remove(self, timer, links, stamp).is_some()
        {
            self.list_indexes.timers[usize::from(idle)] = Some(index);
            self.change_watches(kind, [links[0], timer], Watch::unwatch);
        }
    }
    /// Whether the indexes of `timer-list` and `timer-idle-list` are
    /// current, for `timer_flags_kept`.
    pub(crate) fn timer_indexes_current(&self) -> [bool; 2] {
        [false, true].map(|idle| {
            let index = self.list_indexes.timers[usize::from(idle)].as_ref();
            index.is_some_and(|index| index.stamp == self.list_stamp(kind(idle)))
        })
    }
    /// A store into a timer's slot that no index orders by was made: the
    /// indexes CURRENT before it stay current.
    pub(crate) fn timer_flags_kept(&mut self, current: [bool; 2], changed: Option<Value>) {
        for (slot, valid) in current.into_iter().enumerate() {
            if !valid { continue; }
            let Some(mut index) = self.list_indexes.timers[slot].take() else { continue };
            if let Some(timer) = changed && let Some(&cell) = index.timers.get(&timer.0) {
                if self.timer_triggered(timer) {
                    index.triggered.insert(timer.0);
                } else {
                    index.untrigger(timer);
                }
                let key = index.cells[&cell.0].0;
                index.order = self.timer_change(index.order, key, Some(timer));
            }
            index.stamp = self.list_stamp(kind(slot != 0));
            self.list_indexes.timers[slot] = Some(index);
        }
    }

    /// All changes since the idle index was current are trigger clears.
    /// Refresh the whole queue once, instead of copying a path per timer.
    pub(crate) fn timers_rearmed(&mut self) {
        let stamp = self.list_stamp(Kind::IdleTimers);
        if let Some(mut index) = self.list_indexes.timers[1].take() {
            index.order = self.refresh_all(index.order, true);
            index.triggered = HashSet::new();
            index.stamp = stamp;
            self.list_indexes.timers[1] = Some(index);
        }
    }

    /// Return the sparse set to rearm, or fall back to one linear pass
    /// when copying one AVL path per trigger would cost more.
    pub(crate) fn idle_rearm(&mut self, list: Value) -> Option<Vec<Value>> {
        let index = self.timer_index(true, list)?;
        let n = index.timers.len().max(1);
        if index.triggered.len() > n / (n.ilog2() as usize + 1) { return None; }
        Some(index.triggered.iter().copied().map(Value).collect())
    }

    fn pass_kind(idle: bool) -> Kind {
        if idle { Kind::IdleTimerPass } else { Kind::TimerPass }
    }

    // A canceled vector remains in every pass that began with it. Its
    // extra watch ends at slot reuse or compaction, not at cancellation.
    fn watch_pass_timer(&mut self, timer: Value, idle: bool) {
        self.change_watches(Self::pass_kind(idle), [timer], Watch::watch);
    }

    pub(crate) fn pass_compactions(&self) -> u64 {
        self.objects.watch.compactions
    }

    pub(crate) fn pass_stores(&self, idle: bool) -> u64 {
        self.objects.watch.stores(Self::pass_kind(idle) as usize)
    }

    pub(crate) fn indexed_first(&self, idle: bool, list: Value) -> Option<Value> {
        let index = self.list_indexes.timers[usize::from(idle)].as_ref()?;
        if index.head != list || index.stamp != self.list_stamp(kind(idle)) { return None; }
        Some(self.timer_best(index.order))
    }

    pub(crate) fn timer_snapshot(&mut self, idle: bool, list: Value) -> Option<Value> {
        if list == Value::NIL { return Some(Value::NIL); }
        let root = self.timer_index(idle, list)?.order;
        if let Some(timer) = self.list_indexes.timers[usize::from(idle)].as_mut()?.pending.take() {
            self.watch_pass_timer(timer, idle);
        }
        Some(root)
    }

    pub(crate) fn timer_refresh(&mut self, root: Value, idle: bool, compactions: u64, before: u64) -> Value {
        if root == Value::NIL { return root; }
        if compactions == self.pass_compactions() {
            if before == self.pass_stores(idle) { return root; }
            let (slot, since) = self.objects.watch.timer_write(idle);
            if since <= before && self.timer_best(root).object_index_if() == Some(slot) {
                return self.refresh_best(root);
            }
        }
        self.refresh_all(root, idle)
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use crate::Vm;

    #[test]
    fn only_a_current_live_queue_survives_an_in_place_collection() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.set_gc_stress(0);
        vm.set_gc_moving(false);
        vm.eval_source("(defvar timer-list nil)
            (setq tm (vector nil 0 42 0 nil 'ignore nil nil 0 nil)
                  timer-list (romacs--timer-insert tm nil nil nil))").unwrap();
        vm.collect_garbage();
        let index = vm.list_indexes.timers[0].as_ref().unwrap();
        assert_eq!(index.stamp, vm.list_stamp(Kind::Timers));
        assert_eq!(vm.timer_best(index.order), vm.private_cons(index.head).unwrap().0);
        vm.eval_source("(let ((timer-list nil)) (garbage-collect))").unwrap();
        assert_ne!(vm.list_indexes.timers[0].as_ref().unwrap().stamp, vm.list_stamp(Kind::Timers));
        vm.eval_source("(romacs--timer-cell tm timer-list nil) (aset tm 2 43)").unwrap();
        vm.collect_garbage();
        assert_ne!(vm.list_indexes.timers[0].as_ref().unwrap().stamp, vm.list_stamp(Kind::Timers));
        vm.eval_source("(romacs--timer-cell tm timer-list nil)").unwrap();
        vm.collect_compacting();
        assert_ne!(vm.list_indexes.timers[0].as_ref().unwrap().stamp, vm.list_stamp(Kind::Timers));
        vm.eval_source(r#"(unless (eq (car (romacs--timer-cell tm timer-list nil)) tm) (error "stale timer"))"#).unwrap();
    }

    /// Repeated insert/delete cycles of repeating timers keep the timer index
    /// strictly bounded to live timers and leave removed cells/timers unwatched.
    #[test]
    fn repeated_insert_and_remove_keeps_watched_entries_bounded() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source(
            "(let ((mk (lambda (sec) (vector nil 0 sec 0 nil 'ignore nil nil 0 nil)))
                   (list nil) (steady nil) (removed-cells nil) (removed-timers nil))
               (dotimes (i 5)
                 (let ((tm (funcall mk (+ 1000 i))))
                   (push tm steady)
                   (setq list (romacs--timer-insert tm list nil nil))))
               (dotimes (i 200)
                 (let* ((tm (funcall mk (+ 10 i)))
                        (next (romacs--timer-insert tm list nil nil))
                        (cell (romacs--timer-cell tm next nil)))
                   (setq list (romacs--timer-delete tm next nil))
                   (push cell removed-cells)
                   (push tm removed-timers)))
               (setq test-timer-list list test-steady steady
                     test-removed-cells removed-cells test-removed-timers removed-timers))",
        )
        .unwrap();
        let index = vm.list_indexes.timers[0].as_ref().expect("timer index should exist");
        assert_eq!(index.timers.len(), 5);
        assert_eq!(index.cells.len(), 5);
        assert_eq!(vm.timer_best(index.order), vm.private_cons(index.head).unwrap().0);
        let stamp_before = vm.list_stamp(Kind::Timers);
        assert_eq!(index.stamp, stamp_before);
        // Mutating removed timers and removed cells must not disturb the watched stamp.
        vm.eval_source(
            "(progn
               (dolist (c test-removed-cells) (setcar c nil))
               (dolist (tm test-removed-timers) (aset tm 2 9999)))",
        )
        .unwrap();
        assert_eq!(vm.list_stamp(Kind::Timers), stamp_before);
        // Mutating a live timer's fire time must still invalidate the index.
        vm.eval_source("(aset (car test-steady) 2 5000)").unwrap();
        assert_ne!(vm.list_stamp(Kind::Timers), stamp_before);
    }

    /// Inserting a duplicate timer directly invalidates and unwatches the index cleanly.
    #[test]
    fn duplicate_insert_invalidates_and_unwatches_cleanly() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source(
            "(let* ((tm (vector nil 0 42 0 nil 'ignore nil nil 0 nil))
                    (list (romacs--timer-insert tm nil nil nil)))
               (setq test-dup-timer tm
                     test-dup-list (romacs--timer-insert tm list nil nil)))",
        )
        .unwrap();
        assert!(vm.list_indexes.timers[0].is_none());
        let stamp_before = vm.list_stamp(Kind::Timers);
        vm.eval_source("(aset test-dup-timer 2 99)").unwrap();
        assert_eq!(vm.list_stamp(Kind::Timers), stamp_before);
    }

    #[test]
    fn idle_rearm_follows_flag_changes_and_raw_writes() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude_raw()?;
        vm.eval_source_raw("(defvar timer-idle-list nil)
            (setq a (vector nil 0 1 0 nil 'ignore nil 'idle 0 nil)
                  b (vector nil 0 2 0 nil 'ignore nil 'idle 0 nil)
                  old (vector t 0 3 0 nil 'ignore nil 'idle 0)
                  timer-idle-list (list a b old))
            (internal-timer-start-idle)
            (romacs--timer-aset a 0 t)
            (romacs--timer-aset a 0 t)")?;
        let head = vm.eval_source_raw("timer-idle-list")?;
        let a = vm.eval_source_raw("a")?;
        assert_eq!(vm.idle_rearm(head), Some(vec![a]));
        let result = vm.eval_source_raw("(internal-timer-start-idle)
            (let ((first (aref a 0)))
              (aset b 0 t)
              (internal-timer-start-idle)
              (list first (aref b 0) (aref old 0)))")?;
        assert_eq!(vm.display(result)?, "(nil nil t)");
        // Raw writes invalidate the queue with both ten-slot timers triggered.
        vm.eval_source_raw("(aset a 0 t) (aset b 0 t)")?;
        assert_eq!(vm.idle_rearm(head), None);
        let result = vm.eval_source_raw("(internal-timer-start-idle)
            (list (aref a 0) (aref b 0) (aref old 0)))")?;
        assert_eq!(vm.display(result)?, "(nil nil t)");
        assert_eq!(vm.idle_rearm(head), Some(Vec::new()));
        Ok(())
    }
}
