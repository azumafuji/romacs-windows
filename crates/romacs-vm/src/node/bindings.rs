//! Assignment and local bindings. Check a datum before compiling its
//! initializers so malformed forms can use the tree compiler's signals.
use super::{Node, Symbol};
use crate::{Binding, Builder, Form, Name, Op, Result, Value, Vm, expand, let_forms};

#[derive(Clone, Copy)]
enum Access {
    Read(usize),
    Write(usize),
}

impl Access {
    fn local(self, binding: Binding) -> Op {
        let reg = binding.reg;
        match self {
            Self::Read(dest) if binding.cell => Op::ReadCell(dest, reg),
            Self::Write(value) if binding.cell => Op::WriteCell(reg, value),
            Self::Read(dest) => Op::Move(dest, reg),
            Self::Write(value) => Op::Move(reg, value),
        }
    }
}

impl Builder {
    pub(crate) fn read_variable(&mut self, name: &Name, slot: impl FnOnce(&Name) -> usize) -> usize {
        let dest = self.reg();
        if let Some(&binding) = self.env.get(name) {
            self.access(binding, Access::Read(dest), binding.late.then(|| slot(name)));
        } else {
            self.emit(Op::Global(dest, slot(name)));
        }
        dest
    }

    pub(crate) fn write_variable(&mut self, name: &Name, value: usize, slot: impl FnOnce(&Name) -> usize) {
        if let Some(&binding) = self.env.get(name) {
            self.access(binding, Access::Write(value), binding.late.then(|| slot(name)));
        } else {
            self.emit(Op::SetGlobal(slot(name), value));
        }
    }

    /// Do not intern purely lexical variables. A late binding that forwards
    /// dynamically exposes any lexical binding of the same symbol it hides.
    fn access(&mut self, binding: Binding, access: Access, late_slot: Option<usize>) {
        let Some(slot) = late_slot else {
            self.emit(access.local(binding));
            return;
        };
        let op = match access {
            Access::Read(dest) => Op::ReadLate(dest, binding.reg, slot),
            Access::Write(value) => Op::WriteLate(binding.reg, value, slot),
        };
        if let Some(outer) = binding.shadow.and_then(|id| self.env.get(&Name::Generated(id)).copied()) {
            let flag = self.reg();
            self.emit(Op::LateForwarded(flag, binding.reg));
            let lexical = self.emit(Op::Unless(flag, 0));
            self.access(outer, access, outer.late.then_some(slot));
            let end = self.emit(Op::Jump(0));
            self.finish_unless(lexical, flag);
            self.emit(op);
            self.finish_jump(end);
        } else {
            self.emit(op);
        }
    }
}

/// Lexical bindings need no dynamic cleanup. Late bindings decide at run
/// time whether to pop, so their order relative to dynamic ones matters.
enum Cleanup {
    Dynamic,
    Late(usize),
}

impl Builder {
    /// Prepare a register when its value is ready. A parallel let delays
    /// installing this binding until the other initializers have run.
    fn prepare_binding(&mut self, reg: usize, cell: bool) -> Binding {
        if cell { self.emit(Op::Cell(reg)); }
        Binding { reg, cell, late: false, shadow: None }
    }

    /// Keep a late binding's hidden lexical value available under a fresh
    /// compiler name. Reads and writes both consult it when forwarded.
    fn install_binding(&mut self, name: Name, binding: Binding, slot: Option<usize>) -> Option<Cleanup> {
        let Some(slot) = slot else {
            self.env.insert(name, binding);
            return None;
        };
        if !binding.late {
            self.emit(Op::Bind(slot, binding.reg));
            return Some(Cleanup::Dynamic);
        }
        self.emit(Op::BindLate(slot, binding.reg));
        let shadow = self.env.get(&name).copied().map(|outer| {
            let id = expand::generated_id();
            self.env.insert(Name::Generated(id), outer);
            id
        });
        self.env.insert(name, Binding { shadow, ..binding });
        Some(Cleanup::Late(binding.reg))
    }

    pub(crate) fn bind_parameters(
        &mut self, parameters: Vec<Name>, mut dynamic_slot: impl FnMut(&Name) -> Option<usize>,
    ) -> Result<usize> {
        let mut dynamic = 0;
        for name in parameters {
            name.check_parameter()?;
            let reg = self.reg();
            let slot = dynamic_slot(&name);
            let binding = self.prepare_binding(reg, slot.is_none());
            dynamic += usize::from(self.install_binding(name, binding, slot).is_some());
        }
        Ok(dynamic)
    }

    fn unbind_scope(&mut self, order: &[Cleanup]) {
        if order.is_empty() { return; }
        if order.iter().all(|item| matches!(item, Cleanup::Dynamic)) {
            self.emit(Op::Unbind(order.len()));
            return;
        }
        for item in order.iter().rev() {
            self.emit(match *item {
                Cleanup::Dynamic => Op::Unbind(1),
                Cleanup::Late(reg) => Op::UnbindLate(reg),
            });
        }
    }
}

impl Vm {
    /// Recheck special declarations at installation, after any intervening
    /// expansion. A late binding always keeps its run-time test and cleanup.
    fn bind_local(&mut self, b: &mut Builder, (name, binding): (Name, Binding)) -> Option<Cleanup> {
        let slot = (binding.late || self.binds_dynamically(&name, Some(&b.local_specials)))
            .then(|| self.name_slot(&name));
        b.install_binding(name, binding, slot)
    }

    pub(crate) fn condition_arm(
        &mut self, b: &mut Builder, variable: &Name, payload: usize, body: &[Form], dest: usize,
    ) -> Result<()> {
        let saved = b.env.clone();
        let cleanup = if variable.source() == Some("nil") {
            None
        } else {
            let reg = b.copy_register(payload);
            let binding = b.prepare_binding(reg, !self.binds_dynamically(variable, None));
            self.bind_local(b, (variable.clone(), binding))
        };
        let result = b.sequence(body, |b, form| self.expr(b, form))?;
        b.emit(Op::Move(dest, result));
        b.unbind_scope(cleanup.as_slice());
        b.env = saved;
        Ok(())
    }

    pub(super) fn expr_setq(&mut self, b: &mut Builder, whole: Node<'_>, args: &[Node<'_>]) -> Result<usize> {
        let (pairs, trailing) = args.as_chunks::<2>();
        if let Some(tree) = whole.tree_args() {
            if let Some(form) = let_forms::malformed_setq(tree) {
                return self.expr(b, &form);
            }
        } else if !trailing.is_empty() || pairs.iter().any(|&[var, _]| !self.node_symbol(var).is_some_and(Symbol::bindable)) {
            return self.expr_converted(b, whole);
        }
        let mut value = b.constant(Value::NIL);
        for &[var, init] in pairs {
            let name = self.node_name(var)?;
            if matches!(name.source(), Some("nil" | "t")) {
                return Err("cannot set a constant".into());
            }
            value = self.expr_node(b, init)?;
            b.write_variable(&name, value, |name| self.name_slot(name));
        }
        Ok(value)
    }

    pub(super) fn expr_let(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        star: bool,
        varlist: Node<'_>,
        body: &[Node<'_>],
    ) -> Result<usize> {
        let specs = match varlist {
            Node::F(tree) => {
                if let Some(form) = let_forms::malformed_let(star, tree) {
                    return self.expr(b, &form);
                }
                self.node_items(varlist)?
            }
            Node::V(_) => {
                let Ok(specs) = self.node_items(varlist) else {
                    return self.expr_converted(b, whole);
                };
                if !specs
                    .iter()
                    .all(|&spec| self.binding_parts(spec).is_some_and(|(var, _)| self.node_symbol(var).is_some_and(Symbol::bindable)))
                {
                    return self.expr_converted(b, whole);
                }
                specs
            }
        };
        let saved = b.env.clone();
        let saved_specials = b.local_specials.clone();
        let order = self.bind_let(b, star, &specs)?;
        let result = b.sequence(body, |b, &node| self.expr_node(b, node))?;
        b.unbind_scope(&order);
        b.env = saved;
        b.local_specials = saved_specials;
        Ok(result)
    }

    /// Keep the name as a node until the initializer's turn. A preceding
    /// initializer may expand a macro and change which symbols are interned.
    fn binding_parts<'a>(&self, spec: Node<'a>) -> Option<(Node<'a>, Option<Node<'a>>)> {
        match spec {
            Node::F(Form::List(parts)) => match parts.as_slice() {
                [name] => Some((Node::F(name), None)),
                [name, init] => Some((Node::F(name), Some(Node::F(init)))),
                _ => None,
            },
            Node::V(value) if let Some((name, tail)) = self.cons_pair_if(value) => {
                let init = if tail == Value::NIL {
                    None
                } else {
                    let (init, Value::NIL) = self.cons_pair_if(tail)? else {
                        return None;
                    };
                    Some(Node::V(init))
                };
                Some((Node::V(name), init))
            }
            _ => self.node_symbol(spec).map(|_| (spec, None)),
        }
    }

    fn let_binding(&mut self, b: &mut Builder, spec: Node<'_>) -> Result<(Name, Binding)> {
        let (var, init) = self.binding_parts(spec).ok_or("bad let binding")?;
        let name = self.node_name(var)?;
        name.check_parameter()?;
        let value = match init {
            Some(form) => self.expr_node(b, form)?,
            None => b.constant(Value::NIL),
        };
        let reg = b.copy_register(value);
        let cell = !self.binds_dynamically(&name, Some(&b.local_specials));
        let mut binding = b.prepare_binding(reg, cell);
        // Code compiled for eval tests for specialness at binding time
        // (VM2-LATE-SPECIAL1).
        binding.late = cell
            && (self.mutator.evaluating || self.mutator.interpreting_source)
            && matches!(name, Name::Source(_));
        Ok((name, binding))
    }

    /// `let*` binds immediately. `let` evaluates all initializers first.
    fn bind_let(&mut self, b: &mut Builder, star: bool, specs: &[Node<'_>]) -> Result<Vec<Cleanup>> {
        let mut pending = vec![];
        let mut order = vec![];
        for &spec in specs {
            let binding = self.let_binding(b, spec)?;
            if star {
                order.extend(self.bind_local(b, binding));
            } else {
                pending.push(binding);
            }
        }
        for binding in pending {
            order.extend(self.bind_local(b, binding));
        }
        Ok(order)
    }
}
