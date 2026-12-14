//! Lisp list construction, strict traversal and reads of optional settings.
use crate::{Result, Value, Vm};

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
    pub(crate) fn list_values(&self, mut value: Value) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        while value != Value::NIL {
            let pair = self.cons_pair(value)?;
            values.push(pair.0);
            value = pair.1;
            if values.len() > self.list_limit() {
                return Err("circular list".into());
            }
        }
        Ok(values)
    }
    /// `list_values` for a primitive's own walk (`copy-sequence`, `append`,
    /// `apply`'s spread): polled every `KERNEL_CHUNK` elements
    /// (`Vm::kernel_poll`, SCOPED from its engine target), nothing yet made
    /// from the elements.
    pub(crate) fn list_values_polled<const SCOPED: bool>(&mut self, value: Value) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        self.push_list_values::<SCOPED>(value, &mut values)?;
        Ok(values)
    }
    /// As `list_values_polled`, onto the end of VALUES.
    pub(crate) fn push_list_values<const SCOPED: bool>(&mut self, mut value: Value, values: &mut Vec<Value>) -> Result<()> {
        // One compare a step, for the circularity bound and the poll both.
        let limit = self.list_limit();
        let mut taken = 0;
        let mut check = crate::quit::KERNEL_CHUNK.min(limit + 1);
        while value != Value::NIL {
            let (car, cdr) = self.cons_pair(value)?;
            values.push(car);
            value = cdr;
            taken += 1;
            if taken >= check {
                if taken > limit { return Err("circular list".into()); }
                self.kernel_poll::<SCOPED>()?;
                check = (check + crate::quit::KERNEL_CHUNK).min(limit + 1);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};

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
}
