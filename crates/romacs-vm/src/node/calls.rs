//! Call targets, loader guards and consecutive argument registers.
use crate::data::Object;
use crate::repr::call;
use crate::{Builder, Form, GeneratedName, Node, Op, Result, Vm, sealed};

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
        let slot = self.generated_symbol(id).index(7)? - 1;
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

    /// Source lambdas can encounter a definition mid-call. A plain load
    /// form keeps its loader guard, and artifacts keep byte-code order.
    fn defer_void_call(&self, b: &Builder) -> bool {
        !self.mutator.compiling_unit && (!b.loader_order || self.mutator.defer_expansion_errors)
    }

    fn late_call(&mut self, b: &mut Builder, whole: Node<'_>, slot: usize) -> Result<usize> {
        self.record_late(slot);
        if self.mutator.reached_head.take_if(|head| *head == slot).is_none() {
            return self.reach_thunk(b, whole);
        }
        // This thunk is itself retryable on a cell change. Signal now
        // without even expanding an argument of the missing function.
        let r = b.reg();
        b.emit(Op::Direct(r, slot, b.next, 0));
        Ok(r)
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
            if self.defer_void_call(b) {
                return self.late_call(b, whole, slot);
            }
            b.loader_order.then(|| self.void_cell_guard(b, slot))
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
                self.oclosure_node(b, arg)?
            } else {
                self.expr_node(b, arg)?
            };
            b.emit(Op::Move(start + i, value));
        }
        Ok(self.emit_call(b, target, start, args.len(), guard))
    }

    /// `oclosure_argument` for a node.
    fn oclosure_node(&mut self, b: &mut Builder, node: Node<'_>) -> Result<usize> {
        match node {
            Node::F(form) => self.oclosure_argument(b, form),
            Node::V(_) => {
                let form = self.node_form(node)?;
                self.oclosure_argument(b, &form)
            }
        }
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
            Some(self.void_cell_guard(b, slot))
        } else {
            None
        };
        let start = b.reserve_args(args.len());
        for (i, &arg) in args.iter().enumerate() {
            b.emit(Op::Move(start + i, arg));
        }
        self.emit_call(b, target, start, args.len(), guard)
    }

    fn emit_call(
        &mut self,
        b: &mut Builder,
        target: Target<'_>,
        start: usize,
        count: usize,
        guard: Option<usize>,
    ) -> usize {
        let result = b.reg();
        // Resolve names after the arguments. Compiling a nested form can
        // run a macro that changes which symbol the name designates.
        b.emit(match target {
            Target::Register(f) => Op::Call(result, f, start, count),
            Target::Named(name) => Op::Direct(result, self.slot(name), start, count),
            Target::Generated(slot) => Op::Direct(result, slot, start, count),
            Target::Sealed(name) => Op::Sealed(result, self.slot(name), start, count),
        });
        if let Some(after) = guard {
            b.finish_jump(after);
        }
        result
    }
}
