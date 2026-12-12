//! An evaluated request may travel as compiled code only if its entire
//! program works on its own registers and unboxed bindings. No replay of
//! expansion, lookup of worker functions, or access to the caller's heap.
use super::code::{CodeWalk, Spine, Stop};
use super::{Arc, Backing, Object, Op, Result, Value, Vm};
use crate::{prim, sealed};

/// The only values entering this computation are immediates. No aggregate
/// construction either, so a large list cannot come back through the UI.
fn independent(op: Op, names: &[String]) -> bool {
    match op {
        Op::Const(_, value) => {
            matches!(value, Value::NIL | Value::TRUE) || value.integer_value().is_some()
        }
        Op::Sealed(_, slot, _, argc) => matches!(
            sealed::target(&names[slot], argc).and_then(prim::name),
            Some(
                "1+" | "1-"
                    | "+"
                    | "-"
                    | "*"
                    | "/"
                    | "%"
                    | "max"
                    | "min"
                    | "="
                    | "<"
                    | ">"
                    | "<="
                    | ">="
                    | "null"
                    | "eq"
            )
        ),
        Op::Move(..)
        | Op::Jump(_)
        | Op::Unless(..)
        | Op::BindLate(..)
        | Op::UnbindLate(_)
        | Op::ReadLate(..)
        | Op::WriteLate(..)
        | Op::LateForwarded(..)
        | Op::Return(_) => true,
        _ => false,
    }
}

/// No instruction in the request can declare a special variable. Resolve
/// late bindings here so the worker's declarations cannot change them.
/// Capture analysis unboxes unshared late bindings. Reject any remaining
/// cell operations so reads and writes here are register moves.
/// Keep branch targets and debug positions intact.
fn lexical(op: Op) -> Op {
    match op {
        Op::BindLate(_, cell) | Op::UnbindLate(cell) => Op::Move(cell, cell),
        Op::ReadLate(dest, src, _) | Op::WriteLate(dest, src, _) => Op::Move(dest, src),
        Op::LateForwarded(dest, _) => Op::Const(dest, Value::NIL),
        _ => op,
    }
}

impl Vm {
    /// ENTRY is newly compiled, private to this request, and has no captures.
    /// A refusal leaves it intact for the caller's normal eval path.
    pub(crate) fn independent_loop(&mut self, entry: usize) -> bool {
        let f = &self.functions[entry];
        if f.captures != 0
            || !matches!(f.code.last(), Some(Op::Return(_)))
            || !f
                .code
                .iter()
                .enumerate()
                .any(|(i, op)| matches!(*op, Op::Jump(to) if to <= i))
        {
            return false;
        }
        for &op in &f.code {
            if matches!(op, Op::BindLate(slot, _) if self.slot_is_special(slot))
                || !independent(op, &self.symbol_names)
            {
                return false;
            }
        }
        for op in &mut Arc::make_mut(self.functions.change(entry)).code {
            *op = lexical(*op);
        }
        true
    }

    /// The caller stopped an independent request at a poll. Send its
    /// original entry, without the probe's temporary registers or cells.
    pub(crate) fn computation_job(&mut self, entry: usize) -> Result<Value> {
        let function = self.request_closure(entry, Vec::new());
        let job = self.list_value(&[function, Value::NIL, Value::NIL, Value::NIL, Value::NIL]);
        let mut graph = CodeWalk::new(self);
        graph.walk(job, usize::MAX).map_err(|why| match why {
            Stop::Unavailable(message) => message,
            Stop::Refused(_) | Stop::TooLarge => {
                "Cannot encode independent computation".to_string()
            }
        })?;
        let bytes = graph.encode(Spine::Value(job))?;
        self.allocation.allocated += bytes.len() as u64;
        let backing = Backing::new(bytes).map_err(|e| e.to_string())?;
        Ok(self.allocate_object(Object::Backing(backing)))
    }
}
