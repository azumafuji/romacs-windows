//! Mark the transitive closure of a worker's values and code. Table
//! claims are shared. Only the worker that wins follows an entry's edges.
use super::{CHUNK, MarkView, Marking, RANGE, RawTable, Seen, Work, Worker,
            marked, parts, table_entries, traced};
use crate::{Form, Name, Op, Value, Vm};
use std::sync::atomic::Ordering;

impl Worker {
    /// Each changed id occurs once. Its code edges can only name an old
    /// function or another id in this same set. A minor follows just its
    /// values, including those in the lowered code.
    pub(crate) fn trace_changed(&mut self, view: &MarkView<'_>, changed: &[usize]) {
        for &id in changed {
            Marking::trace_code(view, id, self);
            self.code.clear();
        }
    }

    #[inline]
    pub(super) fn push_traced(&mut self, values: &[Value], in_obarray: &[bool]) {
        for &value in values {
            if traced(value, in_obarray) { self.stack.push(value); }
        }
    }
}

impl Marking {
    fn claim_code(view: &MarkView<'_>, id: usize) -> bool {
        // Some low-level arena tests construct capture-only closures.
        view.code_marks.get(id).is_some_and(|mark| !mark.load(Ordering::Relaxed) && !mark.swap(true, Ordering::Relaxed))
    }
    fn share(&self, w: &mut Worker) {
        if self.queue.len() >= self.n { return; }
        let values = if w.stack.len() > 2 * CHUNK { w.stack.split_off(w.stack.len() - CHUNK) } else { Vec::new() };
        let code = if w.code.len() > CHUNK / 32 { w.code.split_off(w.code.len() / 2) } else { Vec::new() };
        if !values.is_empty() || !code.is_empty() { self.publish(Work::Trace { values, code }); }
    }

    #[inline]
    fn claim<T>(&self, table: &RawTable<T>, i: usize, name: &str) -> bool {
        if table.claim(i) { return true; }
        assert!(!self.verify || !table.is_free(i), "a live reference to free {name} entry {i}");
        false
    }

    /// Trace from W until it is empty or LIMIT units of work are done: a cons,
    /// a value, an op. One function is walked whole, and a vector over RANGE
    /// in chunks. The units left.
    pub(super) fn drain(&self, view: &MarkView<'_>, w: &mut Worker, mut limit: usize) -> usize {
        let parallel = self.n > 1;
        loop {
            while let Some(id) = w.code.pop() {
                if Self::claim_code(view, id) { limit = limit.saturating_sub(Self::trace_code(view, id, w)); }
                if parallel && w.code.len() > CHUNK / 32 { self.share(w); }
                if limit == 0 { return 0; }
            }
            if limit == 0 { return 0; }
            limit -= 1;
            let Some(mut v) = w.stack.pop() else { return limit };
            if parallel && w.stack.len() > 2 * CHUNK { self.share(w); }
            // Walk the cdr spine directly: a list is the common editor graph,
            // not two worklist pushes and a generic type dispatch per cons.
            while v.tag() == 3 && !Vm::image_value(v) {
                if limit == 0 {
                    w.stack.push(v);
                    return 0;
                }
                limit -= 1;
                let i = v.payload();
                if !self.claim(&self.conses, i, "cons") { break; }
                let (car, cdr) = *marked(&self.conses, i);
                if traced(car, view.in_obarray) {
                    w.stack.push(car);
                    if parallel && w.stack.len() > 2 * CHUNK { self.share(w); }
                }
                v = cdr;
            }
            limit = limit.saturating_sub(self.trace_value(view, w, v));
        }
    }

    /// The caller counted V. Only inline vector and table walks cost extra.
    #[inline]
    fn trace_value(&self, view: &MarkView<'_>, w: &mut Worker, v: Value) -> usize {
        let i = v.payload();
        match v.tag() {
            7 => {
                if v != Value::UNBOUND && view.in_obarray.get(i - 1).copied().unwrap_or(false) {
                    w.serial.push(v);
                }
            }
            // Never read a mapped object, even on a protected image page.
            _ if Vm::image_value(v) => {
                if crate::frozen::region_of(i) != 0 { w.serial.push(v); }
            }
            0 if v != Value::NIL && self.claim(&self.objects, i - 1, "object") => {
                return self.trace_object(w, v, view.in_obarray);
            }
            4 if self.claim(&self.closures, i, "closure") => {
                let closure = marked(&self.closures, i);
                w.push_traced(&closure.captures, view.in_obarray);
                w.stack.extend_from_slice(&closure.metadata);
                w.stack.push(closure.document);
                w.code.push(closure.function);
            }
            5 if self.claim(&self.cells, i, "cell") => {
                // A lexical cell takes its paired value after the mark.
                w.stack.push(view.cell_pairs.get(i).unwrap_or(*marked(&self.cells, i)));
            }
            _ => {}
        }
        0
    }

    /// Publish large ranges in parts so other threads can take them and
    /// the coordinator can check for input between them.
    #[inline]
    fn trace_object(&self, w: &mut Worker, v: Value, in_obarray: &[bool]) -> usize {
        let i = v.payload() - 1;
        let mut work = 0;
        match self.objects.seen(i) {
            Seen::Values(values, _) => {
                w.payload += std::mem::size_of_val(values);
                if values.len() <= RANGE {
                    work = values.len();
                    w.push_traced(values, in_obarray);
                } else {
                    for part in parts(values.len()) { self.publish(Work::VectorPart(i, part)); }
                }
            }
            Seen::Table(keys, values) => {
                if keys.len() <= RANGE {
                    work = keys.len();
                    w.stack.extend(table_entries(keys, values).filter(|v| traced(*v, in_obarray)));
                } else {
                    for part in parts(keys.len()) { self.publish(Work::TablePart(i, part)); }
                }
            }
            Seen::Text { bytes, properties } => {
                w.payload += bytes;
                #[cfg(test)]
                let properties = properties && !self.faults.skip_properties;
                if properties { w.serial.push(v); }
            }
            Seen::Memory(bytes) => w.payload += bytes,
            Seen::Float | Seen::Inert | Seen::Free => {}
            Seen::Finalizer(function) => w.stack.push(function),
            Seen::Buffer | Seen::Other => w.serial.push(v),
        }
        if w.serial.len() >= 32 { self.hand_over(w); }
        work
    }

    /// What function ID holds: its literals, the symbols and functions it
    /// names (`function_edges`), and its lowered code in every program. The
    /// work it took.
    fn trace_code(view: &MarkView<'_>, id: usize, w: &mut Worker) -> usize {
        let function = &view.functions[id];
        function_edges(function, view.in_obarray, view.slots, &mut w.stack, &mut w.code);
        for program in &view.programs {
            program.trace_function(id, &mut w.stack, &mut w.code);
        }
        // A lazily held body has no ops yet, but a queue of them is still work.
        function.code.len() + 1
    }
}

/// What FUNCTION's own body holds, to mark: its literals and lazy body, the
/// symbols it names that can die (generated ones, and those of an obarray of
/// their own: `IN_OBARRAY`), onto STACK, and the functions its closure sites
/// and pending body name onto CODE: a table function's (`trace_code`, which
/// adds its lowered code).
fn function_edges(function: &crate::Function, in_obarray: &[bool], slots: &crate::slots::Slots, stack: &mut Vec<Value>, code: &mut Vec<usize>) {
    let source = function.lazy.iter().chain(&function.source);
    stack.extend(source.clone().map(|lazy| lazy.body));
    code.extend(function.current);
    let capture_names = function.environment.iter()
        .flat_map(|layout| &layout.slots).filter_map(|slot| slot.name.as_ref());
    for name in capture_names.chain(source.clone().flat_map(|lazy| &lazy.names)) {
        if let Name::Generated(id) = name && let Some(slot) = slots.generated_slot(*id) {
            stack.push(Value::reference(slot + 1, 7));
        }
    }
    // A pending compiled-Lisp body: what its code will name.
    if let Some(body) = &function.pending {
        stack.extend(body.values.iter().copied());
        code.extend(body.children.iter().copied());
    }
    // The lambda list, which slot 0 answers, outlives the lazy body.
    let mut nested = Vec::new();
    for form in source.flat_map(|lazy| &lazy.args).chain(function.params.iter().flatten()) {
        let mut next = Some(form);
        while let Some(form) = next.take().or_else(|| nested.pop()) {
            match form {
                Form::Generated(id) => if let Some(slot) = slots.generated_slot(*id) { stack.push(Value::reference(slot + 1, 7)); },
                Form::List(items) | Form::Vector(items) => nested.extend(items),
                Form::Dotted(items, tail) => { nested.extend(items); nested.push(tail); }
                _ => {}
            }
        }
    }
    code_edges(&function.code, in_obarray, stack, code);
}

fn code_edges(ops: &[Op], in_obarray: &[bool], stack: &mut Vec<Value>, code: &mut Vec<usize>) {
    for mut op in ops.iter().copied() {
        op.visit_values(&mut |v| if traced(*v, in_obarray) { stack.push(*v) });
        // Only a symbol interned in an obarray of its own can die.
        let symbol = |slot: usize| in_obarray.get(slot).copied().unwrap_or(false).then(|| Value::reference(slot + 1, 7));
        // A direct call's cache is not followed: its target is read only
        // under its slot's version, and then the slot's cell holds it. A
        // site's lowered entry still names the function it last entered
        // (`Program::trace_function'), so that function's code, though
        // not what a closure of it captured, lives until the site runs
        // again.
        match op {
            Op::Global(_, slot) | Op::SetGlobal(slot, _) | Op::Bind(slot, _)
            | Op::BindLate(slot, _) | Op::ReadLate(_, _, slot) | Op::WriteLate(_, _, slot)
            | Op::Define(slot, _) | Op::DefineMacro(slot, _)
            | Op::Sealed(_, slot, _, _)
            | Op::Direct(_, slot, _, _) => stack.extend(symbol(slot)),
            Op::Closure(_, child, _) => code.push(child),
            _ => {}
        }
    }
}
