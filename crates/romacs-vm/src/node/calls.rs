//! Call targets, loader guards and consecutive argument registers.
use crate::data::Object;
use crate::repr::call;
use crate::{Builder, Form, GeneratedName, Node, Op, Result, Value, Vm, sealed};

#[derive(Clone, Copy)]
enum Target<'a> {
    Register(usize),
    Named(&'a str),
    Sealed(&'a str),
    Generated(usize),
}

impl<'a> Target<'a> {
    fn named(head: &'a str, arity: usize) -> Self {
        // GNU compiles these primitives to byte codes that never read
        // the function cell (sealed.rs, VM2-SEALED1).
        if sealed::target(head, arity).is_some() {
            Self::Sealed(head)
        } else {
            Self::Named(head)
        }
    }
}

impl Builder {
    /// Nested calls must allocate beyond all of this call's arguments.
    fn reserve_args(&mut self, count: usize) -> usize {
        let start = self.next;
        self.next += count;
        start
    }

    fn move_args(&mut self, args: &[usize]) -> usize {
        let start = self.reserve_args(args.len());
        for (i, &arg) in args.iter().enumerate() {
            self.emit(Op::Move(start + i, arg));
        }
        start
    }

    /// The helper's Lisp function cell may be rebound while a special form
    /// runs. Keep the immutable native callable itself in the instruction.
    pub(crate) fn native_call(&mut self, callable: Value, args: &[usize]) -> usize {
        let target = self.constant(callable);
        let start = self.move_args(args);
        let result = self.reg();
        self.emit(Op::Call(result, target, start, args.len()));
        result
    }

    pub(crate) fn call_thunk(&mut self, thunk: usize) -> usize {
        let result = self.reg();
        self.emit(Op::Call(result, thunk, self.next, 0));
        result
    }

    fn void_call(&mut self, slot: usize) -> usize {
        let result = self.reg();
        self.emit(Op::Direct(result, slot, self.next, 0));
        result
    }

    /// Check the cell before evaluating any arguments. An unbound head
    /// signals immediately. The caller patches the jump past the real call.
    fn void_cell_guard(&mut self, slot: usize, reader: usize) -> usize {
        let symbol = self.constant(Value::reference(slot + 1, 7));
        let cell = self.reg();
        self.emit(Op::Sealed(cell, reader, symbol, 1));
        let bound = self.jump_if_true(cell);
        self.void_call(slot);
        let after = self.emit(Op::Jump(0));
        self.finish_jump(bound);
        after
    }

    /// Resolve names after the arguments. Compiling a nested form can
    /// run a macro that changes which symbol the name designates.
    fn emit_call(
        &mut self, target: Target<'_>, start: usize, count: usize, guard: Option<usize>,
        slot: impl FnOnce(&str) -> usize,
    ) -> usize {
        let result = self.reg();
        self.emit(match target {
            Target::Register(f) => Op::Call(result, f, start, count),
            Target::Named(name) => Op::Direct(result, slot(name), start, count),
            Target::Generated(id) => Op::Direct(result, id, start, count),
            Target::Sealed(name) => Op::Sealed(result, slot(name), start, count),
        });
        if let Some(after) = guard {
            self.finish_jump(after);
        }
        result
    }
}

impl Vm {
    pub(super) fn call_alias(&mut self, b: &mut Builder, name: String, args: &[Node<'_>]) -> Result<usize> {
        let mut form = Vec::with_capacity(args.len() + 1);
        form.push(Form::Sym(name));
        for &arg in args {
            form.push(self.node_form(arg)?);
        }
        self.expr(b, &Form::List(form))
    }

    /// The spelling of an uninterned symbol or a symbol in another
    /// obarray cannot identify its function. Keep its slot throughout.
    pub(super) fn generated_call(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        id: GeneratedName,
        args: &[Node<'_>],
    ) -> Result<usize> {
        let slot = self.intern_generated(id);
        if let Some(form) = self.special_form_alias_at(slot) {
            return self.call_alias(b, form, args);
        }
        self.call_nodes(b, whole, Target::Generated(slot), args)
    }

    pub(super) fn expr_plain_call(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        head: &str,
        rest: &[Node<'_>],
    ) -> Result<usize> {
        match (head, rest) {
            ("lambda" | "defun", _) => Err(format!("invalid or unsupported {head}")),
            ("funcall", []) => Err("funcall needs a function".into()),
            ("funcall", [function, args @ ..]) => {
                let reg = self.expr_node(b, *function)?;
                self.call_nodes(b, whole, Target::Register(reg), args)
            }
            // byte-opt.el lowers (OP x y z) to (OP (OP x y) z) for
            // operations with a binary byte code when it cannot fold.
            ("+" | "-" | "*" | "min" | "max", [x, y, z])
                if sealed::target(head, 2).is_some() && !rest.iter().any(|&a| self.node_is_number(a)) =>
            {
                let inner = call(head, vec![self.node_form(*x)?, self.node_form(*y)?]);
                self.expr(b, &call(head, vec![inner, self.node_form(*z)?]))
            }
            _ => self.call_nodes(b, whole, Target::named(head, rest.len()), rest),
        }
    }

    /// Whether NODE is a number constant.
    fn node_is_number(&self, node: Node<'_>) -> bool {
        match node {
            Node::F(form) => matches!(form, Form::Int(_) | Form::Float(_)),
            Node::V(value) => value.tag() == 1 || matches!(self.object_if(value), Some(Object::Float(_))),
        }
    }

    fn late_call(&mut self, b: &mut Builder, whole: Node<'_>, slot: usize) -> Result<usize> {
        let reached = self.mutator.reached_head.take_if(|head| *head == slot).map(|_| self.slots[slot].version);
        self.macro_record.record_late(slot, reached);
        if reached.is_none() {
            return self.reach_thunk(b, whole);
        }
        // This thunk is itself retryable on a cell change. Signal now
        // without even expanding an argument of the missing function.
        Ok(b.void_call(slot))
    }

    fn call_nodes(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        target: Target<'_>,
        args: &[Node<'_>],
    ) -> Result<usize> {
        let slot = match target {
            Target::Named(head) => Some(self.slot(head)),
            Target::Generated(slot) => Some(slot),
            Target::Register(_) | Target::Sealed(_) => None,
        };
        let guard = if let Some(slot) = slot.filter(|&slot| self.function_void(slot)) {
            // Source lambdas may encounter a definition mid-call. A plain
            // load keeps its guard, and artifacts keep byte-code order.
            if !self.mutator.compiling_unit && (!b.loader_order || self.mutator.defer_expansion_errors) {
                return self.late_call(b, whole, slot);
            }
            b.loader_order.then(|| b.void_cell_guard(slot, self.slot("symbol-function")))
        } else {
            None
        };
        let start = b.reserve_args(args.len());
        let oclosure = matches!(
            target,
            Target::Named("oclosure--fix-type") | Target::Sealed("oclosure--fix-type")
        ) && args.len() == 2
            && self.node_list_head_is(args[0], "ignore");
        for (i, &arg) in args.iter().enumerate() {
            let value = if oclosure && i == 1 {
                self.oclosure_argument(b, arg)?
            } else {
                self.expr_node(b, arg)?
            };
            b.emit(Op::Move(start + i, value));
        }
        Ok(b.emit_call(target, start, args.len(), guard, |name| self.slot(name)))
    }

    /// Definition helpers receive already compiled arguments. Their calls
    /// can require a loader guard but never defer expansion.
    pub(super) fn call_registers(&mut self, b: &mut Builder, head: &str, args: &[usize]) -> usize {
        let target = Target::named(head, args.len());
        let guard = if matches!(target, Target::Named(_))
            && b.loader_order
            && self.names.get(head).is_none_or(|&slot| self.function_void(slot))
        {
            let slot = self.slot(head);
            Some(b.void_cell_guard(slot, self.slot("symbol-function")))
        } else {
            None
        };
        let start = b.move_args(args);
        b.emit_call(target, start, args.len(), guard, |name| self.slot(name))
    }
}
