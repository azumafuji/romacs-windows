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
use std::collections::{BTreeMap, HashMap};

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

pub(crate) struct TimerIndex {
    head: Value,
    stamp: Stamp,
    /// Each cell by (picoseconds, place among the timers firing then).
    order: BTreeMap<(i128, i64), Value>,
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
    fn build(head: Value, stamp: Stamp, timers: impl Iterator<Item = Option<(Value, Value, i128)>>) -> Option<Self> {
        let mut index = Self { head, stamp, order: BTreeMap::new(), cells: HashMap::new(), timers: HashMap::new() };
        let (mut previous, mut latest) = (Value::NIL, i128::MIN);
        for (place, entry) in timers.enumerate() {
            let (cell, timer, time) = entry?;
            if time < latest || index.timers.insert(timer.0, cell).is_some() { return None; }
            let key = (time, i64::try_from(place).ok()?);
            index.order.insert(key, cell);
            index.cells.insert(cell.0, (key, previous));
            (previous, latest) = (cell, time);
        }
        Some(index)
    }

    fn watches(&self) -> impl Iterator<Item = Value> + '_ {
        self.timers.iter().flat_map(|(&timer, &cell)| [cell, Value(timer)])
    }

    /// Equal times fire newest first. OLD keys keep their relative order.
    fn insert(&mut self, time: i128, timer: Value, [cell, previous, next, head]: [Value; 4], stamp: Stamp) -> bool {
        if self.timers.contains_key(&timer.0) || self.cells.contains_key(&cell.0) { return false; }
        let place = self.order.range((time, i64::MIN)..=(time, i64::MAX)).next().map_or(0, |(&(_, place), _)| place - 1);
        self.order.insert((time, place), cell);
        self.cells.insert(cell.0, ((time, place), previous));
        if let Some(after) = self.cells.get_mut(&next.0) { after.1 = cell; }
        self.timers.insert(timer.0, cell);
        (self.head, self.stamp) = (head, stamp);
        true
    }

    fn remove(&mut self, timer: Value, [cell, next, head]: [Value; 3], stamp: Stamp) -> Option<()> {
        let (key, previous) = self.cells.remove(&cell.0)?;
        self.order.remove(&key);
        self.timers.remove(&timer.0);
        if let Some(after) = self.cells.get_mut(&next.0) { after.1 = previous; }
        (self.head, self.stamp) = (head, stamp);
        Some(())
    }
}

impl Vm {
    fn timer_time(&self, timer: Value) -> Option<i128> {
        let Object::Vector(fields) = self.object_if(timer)? else { return None };
        timer_picos(fields)
    }

    /// Only private conses can be relinked by the caller.
    fn timer_index(&mut self, idle: bool, list: Value) -> Option<&TimerIndex> {
        let (slot, kind) = (usize::from(idle), kind(idle));
        let stamp = self.list_stamp(kind);
        if self.list_indexes.timers[slot].as_ref().is_none_or(|i| i.stamp != stamp || i.head != list) {
            if let Some(stale) = self.list_indexes.timers[slot].take() {
                self.change_watches(kind, stale.watches(), Watch::unwatch);
            }
            let timers = self.conses().index_cells(list, Value::NIL).map(|pair| {
                let (cell, timer) = pair.ok()?;
                if Self::image_value(cell) { return None; }
                Some((cell, timer, self.timer_time(timer)?))
            });
            let index = TimerIndex::build(list, stamp, timers)?;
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
        let index = self.timer_index(idle, list)?;
        Some(index.order.range(..(time, i64::MIN)).next_back().map_or(Value::NIL, |(_, &cell)| cell))
    }
    /// TIMER went into CELL, after PREVIOUS and before NEXT, at `timer_place`:
    /// HEAD is the list now.
    pub(crate) fn timer_inserted(&mut self, idle: bool, timer: Value, links: [Value; 4]) {
        let (slot, kind) = (usize::from(idle), kind(idle));
        let Some(time) = self.timer_time(timer) else { return };
        let stamp = self.list_stamp(kind);
        let private = self.private_cons(links[0]).is_some();
        let Some(index) = self.list_indexes.timers[slot].as_mut() else { return };
        if private && index.insert(time, timer, links, stamp) {
            self.change_watches(kind, [links[0], timer], Watch::watch);
        } else if let Some(stale) = self.list_indexes.timers[slot].take() {
            self.change_watches(kind, stale.watches(), Watch::unwatch);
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
        if let Some(index) = self.list_indexes.timers[usize::from(idle)].as_mut()
            && index.remove(timer, links, stamp).is_some()
        {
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
    pub(crate) fn timer_flags_kept(&mut self, current: [bool; 2]) {
        for idle in [false, true] {
            let stamp = self.list_stamp(kind(idle));
            if let Some(index) = self.list_indexes.timers[usize::from(idle)].as_mut().filter(|_| current[usize::from(idle)]) {
                index.stamp = stamp;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use crate::Vm;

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
        assert_eq!(index.order.len(), 5);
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
}
