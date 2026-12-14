//! Preserve an expansion's escape until the compiled form reaches it.
use crate::{Builder, Form, Known, Node, Result, Value, Vm, threaded};

/// The primitive a reach takes its deferred escape with (`Vm::defer_escape`).
const TAKE_DEFERRED_ESCAPE: &str = "romacs--take-deferred-escape";

pub(super) fn take_deferred_escape_form(id: i64) -> Form {
    Form::List(vec![Form::Sym(TAKE_DEFERRED_ESCAPE.into()), Form::Int(id)])
}

impl Vm {
    /// F, whose expansion just escaped: F expands again at its reach. When
    /// a quit from C-g left the expansion (QUIT), what left it belongs to
    /// the evaluation it interrupted, not to the code compiled for it. So it
    /// is held, deferred (`defer_escape`), and F's reach first takes it:
    /// raised there, as it left and without running the macro again, the
    /// form's own handlers see it, as GNU's see a quit in an expansion at
    /// the reach. Should that evaluation pass the reach over, the end of the
    /// body being compiled takes it (`function`). One neither took, because
    /// the evaluation left some other way, ends with the request or the
    /// worker's job (`drop_deferred_escapes`): nothing later raises it.
    pub(crate) fn expansion_failed(&mut self, b: &mut Builder, f: &Form, quit: bool) -> Result<usize> {
        let escape = self.mutator.propagated_escape.take();
        let ended = match &escape {
            Some(threaded::Escape::Error { object, .. }) => Some(*object),
            _ => None,
        };
        let deferred = escape.as_ref().filter(|_| quit).and_then(|escape| self.defer_escape(escape));
        // The escape ends here, so its throw's mark retires.
        if let Some(object) = ended {
            self.retire_thrown_no_catch(object);
        }
        if let Some(id) = deferred {
            self.expr_now(b, &take_deferred_escape_form(id))?;
        }
        self.reach_thunk(b, Node::F(f))
    }

    /// Hold ESCAPE for the reach that takes it by the id returned: a signal's
    /// condition and data, or a throw's tag and value (one the expansion's
    /// `Boundary` made a `no-catch` is that throw again). They wait in
    /// `romacs--deferred-escapes`, a variable, so they are traced like any
    /// value and can be seen from Lisp.
    fn defer_escape(&mut self, escape: &threaded::Escape) -> Option<i64> {
        let (throw, a, b) = match *escape {
            threaded::Escape::Signal(condition, data) => (false, condition, data),
            threaded::Escape::Error { object, .. } => {
                let (condition, data) = self.cons_pair(object).ok()?;
                match (self.mutator.thrown_no_catch.contains(&object), self.cons_pair(data)) {
                    (true, Ok((tag, rest))) => match self.cons_pair(rest) {
                        Ok((value, Value::NIL)) => (true, tag, value),
                        _ => (false, condition, data),
                    },
                    _ => (false, condition, data),
                }
            }
            threaded::Escape::Throw(tag, value) => (true, tag, value),
            threaded::Escape::Normal(_) => return None,
        };
        self.deferred_escapes += 1;
        let id = self.deferred_escapes;
        let [kind, replaced] = [throw, self.mutator.quit_replaced].map(Value::from_bool);
        let entry = self.list_value(&[Value::integer(id).ok()?, kind, a, b, replaced]);
        let mut pending = self.deferred_escape_list();
        pending.push(entry);
        self.set_deferred_escape_list(&pending);
        Some(id)
    }

    /// The entries of `romacs--deferred-escapes`: each (ID THROW A B REPLACED).
    fn deferred_escape_list(&mut self) -> Vec<Value> {
        // Only `defer_escape` makes the symbol: a VM no C-g interrupted in
        // an expansion never has it.
        let Some(slot) = self.deferred_escapes_slot() else { return vec![] };
        match self.var(slot) {
            Value::UNBOUND => vec![],
            list => self.list_values(list).unwrap_or_default(),
        }
    }

    /// The slot itself, not an assignment: this is no user variable, and no
    /// watcher, alias or buffer-local value may hide or reorder an entry.
    fn set_deferred_escape_list(&mut self, entries: &[Value]) {
        let slot = self.known_slot(Known::DeferredEscapes);
        let cell_value = self.list_value(entries);
        self.set_var(slot, cell_value);
    }

    /// Take the escape deferred under ID, if it still waits: whether it is
    /// a throw, and its condition and data or tag and value.
    pub(crate) fn take_deferred_escape(&mut self, id: i64) -> Option<(bool, Value, Value)> {
        let mut pending = self.deferred_escape_list();
        let at = pending.iter().position(|&entry| self.list_values(entry).is_ok_and(|e| e.first().and_then(|v| v.integer_value()) == Some(id)))?;
        let entry = self.list_values(pending.remove(at)).ok()?;
        self.set_deferred_escape_list(&pending);
        // The quit C-g began, unwinding as `maybe_quit` raised it, or a cleanup's
        // escape that replaced it (REPLACED): an expansion it leaves defers it again.
        (self.mutator.quit_unwinding, self.mutator.quit_replaced) = (true, entry.get(4).is_some_and(|&r| r != Value::NIL));
        Some((entry[1] != Value::NIL, entry[2], entry[3]))
    }

    /// A request or a worker's job ends: an escape still deferred was left
    /// by an evaluation that ended some other way, and ends with it.
    pub(crate) fn drop_deferred_escapes(&mut self) {
        let Some(slot) = self.deferred_escapes_slot() else { return };
        if !matches!(self.var(slot), Value::UNBOUND | Value::NIL) {
            self.set_var(slot, Value::NIL);
        }
    }

    /// The slot of `romacs--deferred-escapes`, once an escape was ever
    /// deferred: none before, with no name looked up.
    pub(crate) fn deferred_escapes_slot(&self) -> Option<usize> {
        if self.deferred_escapes == 0 { return None; }
        self.known_slot_peek(Known::DeferredEscapes)
    }

    /// OBJECT's error has ended: no throw's mark is kept for it.
    pub(crate) fn retire_thrown_no_catch(&mut self, object: Value) {
        self.mutator.thrown_no_catch.retain(|&marked| marked != object);
    }
}
