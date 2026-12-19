//! Lisp list construction, strict traversal and reads of optional settings.
use super::Conses;
use crate::{Result, Value, Vm, prim::Fault, quit::KERNEL_CHUNK, registers::Registers, tails::TailWalk};

impl Conses<'_> {
    /// LIST's elements, or None when it is improper or circular.
    pub(crate) fn proper_list(self, list: Value) -> Option<Vec<Value>> {
        let mut items = vec![];
        let (mut tail, mut tortoise) = (list, list);
        while let Some((item, next)) = self.pair_if(tail) {
            items.push(item);
            tail = next;
            if items.len() % 2 == 0 {
                tortoise = self.pair_if(tortoise)?.1;
                if tail == tortoise {
                    return None;
                }
            }
        }
        (tail == Value::NIL).then_some(items)
    }

    /// Count without allocating. The dotted-tail error takes precedence
    /// at the heap limit, as in `Vm::list_values`.
    pub(crate) fn checked_list_length(self, list: Value) -> Result<usize> {
        let (mut tail, mut length, limit) = (list, 0, self.list_limit());
        while tail != Value::NIL {
            tail = self.pair(tail)?.1;
            length += 1;
            if length > limit {
                return Err("circular list".into());
            }
        }
        Ok(length)
    }

    /// A hit ends the search. On a miss both faults name the original list.
    pub(crate) fn find_in_list(
        self, list: Value, matches: impl Fn(Value) -> bool,
    ) -> std::result::Result<Option<Value>, Fault> {
        let mut tail = list;
        let mut walk = TailWalk::new(list);
        while let Some((item, next)) = self.pair_if(tail) {
            if matches(item) { return Ok(Some(item)); }
            if walk.cycle(next) { return Err(Fault::Circular(list)); }
            tail = next;
        }
        if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
        Ok(None)
    }

    /// Up to MAX items as values or compiler nodes, and the unread tail.
    /// A malformed cell inside the limit keeps its own error.
    pub(crate) fn take_list<T: From<Value>>(self, mut tail: Value, max: usize) -> Result<(Vec<T>, Value)> {
        let mut items = Vec::new();
        while tail != Value::NIL && items.len() < max {
            let (item, next) = self.pair(tail)?;
            items.push(T::from(item));
            tail = next;
        }
        Ok((items, tail))
    }
}

impl Vm {
    /// Walk only the cons prefix of a setting. A dotted tail ends the walk.
    /// Bound a circular list by the same heap limit as a strict traversal.
    pub(crate) fn list_prefix(&self, mut tail: Value) -> impl Iterator<Item = Value> + '_ {
        std::iter::from_fn(move || {
            let (item, rest) = self.cons_pair_if(tail)?;
            tail = rest;
            Some(item)
        }).take(self.list_limit())
    }

    /// The cdr of the first matching setting, including an explicit nil.
    pub(crate) fn assq_cdr(&self, key: Value, alist: Value) -> Option<Value> {
        self.list_prefix(alist).find_map(|entry| {
            let (name, value) = self.cons_pair_if(entry)?;
            (name == key).then_some(value)
        })
    }

    /// The list of stack slots `FROM..FROM+LEN`, for `list` or `&rest`. Out of line,
    /// as a dispatching handler keeps no allocation inline. Allocation does not
    /// collect, so the caller's registers stand.
    #[inline(never)]
    pub(crate) fn list_from_stack(&mut self, from: usize, len: usize) -> Value {
        let mut tail = Value::NIL;
        for i in (from..from + len).rev() {
            let arg = self.mutator.stack[i];
            tail = self.alloc_cons(arg, tail);
        }
        tail
    }

    pub(crate) fn list_value(&mut self, values: &[Value]) -> Value {
        let mut tail = Value::NIL;
        for &value in values.iter().rev() {
            tail = self.alloc_cons(value, tail);
        }
        tail
    }

    pub(crate) fn list_values(&self, list: Value) -> Result<Vec<Value>> {
        let (items, tail) = self.conses().take_list(list, self.list_limit())?;
        if tail != Value::NIL {
            // Even at the heap limit a dotted tail is a type error.
            self.cons_pair(tail)?;
            return Err("circular list".into());
        }
        Ok(items)
    }

    /// Extend the prefix of `append` or the values of `copy-sequence`.
    pub(crate) fn push_list_values<const SCOPED: bool>(&mut self, value: Value, values: &mut Vec<Value>) -> Result<()> {
        self.walk_list::<SCOPED>(value, |_, item| values.push(item))
    }

    /// The primitive's own walk. Borrow the registers only for one step so
    /// `apply` can write in place and the poll can still inspect the stack.
    pub(super) fn walk_list<const SCOPED: bool>(
        &mut self,
        mut value: Value,
        mut visit: impl FnMut(&mut Registers, Value),
    ) -> Result<()> {
        // One compare a step, for the circularity bound and the poll both.
        let limit = self.list_limit();
        let mut taken = 0;
        let mut check = KERNEL_CHUNK.min(limit + 1);
        while value != Value::NIL {
            let (car, cdr) = self.cons_pair(value)?;
            visit(&mut self.mutator.stack, car);
            value = cdr;
            taken += 1;
            if taken >= check {
                if taken > limit { return Err("circular list".into()); }
                self.kernel_poll::<SCOPED>()?;
                check = (check + KERNEL_CHUNK).min(limit + 1);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};

    #[test]
    fn proper_lists_agree_with_strict_reads_across_heaps() -> crate::Result<()> {
        let mut vm = Vm::new();
        let proper = vm.list_value(&[Value::NIL, Value::TRUE]);
        let dotted = vm.alloc_cons(Value::NIL, Value::TRUE);
        let cycle = vm.alloc_cons(Value::TRUE, Value::NIL);
        vm.conses.set_cdr(cycle.index(3)?, cycle);
        let absent = Value::expect_fixnum(7);
        for tail in [Value::NIL, proper, dotted, cycle] {
            let frozen = vm.freeze(tail).map_err(|_| "freeze failed")?;
            for list in [tail, frozen, vm.alloc_cons(Value::TRUE, frozen)] {
                let strict = vm.list_values(list);
                assert_eq!(vm.conses().proper_list(list).as_ref(), strict.as_ref().ok());
                assert_eq!(vm.features_member(list, absent), strict.map(|items| items.contains(&absent)));
            }
        }
        Ok(())
    }

    #[test]
    fn settings_ignore_non_pairs_and_distinguish_missing_from_nil() {
        let mut vm = Vm::new();
        let key = vm.intern("key");
        let first = vm.alloc_cons(key, Value::NIL);
        let last = vm.alloc_cons(key, Value::TRUE);
        let tail = vm.alloc_cons(last, Value::TRUE);
        let entries = vm.alloc_cons(first, tail);
        let alist = vm.alloc_cons(Value::TRUE, entries);
        assert_eq!(vm.assq_cdr(key, alist), Some(Value::NIL));
        assert_eq!(vm.assq_cdr(Value::TRUE, alist), None);
        assert!(vm.list_values(alist).is_err());
    }

    #[test]
    fn a_circular_setting_cannot_hang_a_lookup() {
        let mut vm = Vm::new();
        let cell = vm.alloc_cons(Value::TRUE, Value::NIL);
        vm.conses.set_cdr(cell.index(3).unwrap(), cell);
        assert_eq!(vm.list_prefix(cell).count(), vm.list_limit());
        assert_eq!(vm.assq_cdr(Value::TRUE, cell), None);
        assert!(vm.list_values(cell).is_err());
    }

    #[test]
    fn apply_clears_fixed_and_spread_slots_on_errors_and_growth() {
        let mut vm = Vm::new();
        let argument = Value::expect_fixnum(5);
        let proper = vm.list_value(&[argument, argument]);
        let dotted = vm.alloc_cons(argument, Value::TRUE);
        let cycle = vm.alloc_cons(argument, Value::NIL);
        vm.conses.set_cdr(cycle.index(3).unwrap(), cycle);
        let at = 3;
        let need = at + 3 + crate::threaded::WINDOW;
        for (tail, len) in [(proper, need - 1), (dotted, need), (cycle, need)] {
            let mut file = vec![Value::NIL; len];
            file[..at].copy_from_slice(&[Value::TRUE, argument, tail]);
            file[len - 1] = Value::TRUE;
            vm.with_kernel_stack(&file, |vm, _| {
                let result = vm.prepare_apply(0, at, at);
                if tail == proper {
                    assert_eq!(result, Ok(Err(need)));
                } else {
                    assert!(result.is_err());
                }
                assert_eq!(&vm.mutator.stack[..], &file);
            });
        }
    }

    #[test]
    fn a_quit_during_apply_clears_the_spread_and_keeps_the_signal() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let signal = std::sync::Arc::new(crate::quit::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        let list = vm.list_value(&vec![Value::TRUE; super::KERNEL_CHUNK]);
        let mut file = vec![Value::NIL; 4 + super::KERNEL_CHUNK + crate::threaded::WINDOW];
        file[..3].copy_from_slice(&[Value::TRUE, Value::TRUE, list]);
        assert!(signal.interrupt());
        vm.with_kernel_stack(&file, |vm, _| {
            let result = vm.prepare_apply(0, 3, 3);
            assert_eq!(result.err().as_deref(), Some(crate::quit::ESCAPED));
            assert_eq!(&vm.mutator.stack[..], &file);
        });
        let quit = vm.intern("quit");
        assert!(matches!(vm.mutator.propagated_escape, Some(crate::threaded::Escape::Signal(c, _)) if c == quit));
        assert!(!signal.due());
    }
}
