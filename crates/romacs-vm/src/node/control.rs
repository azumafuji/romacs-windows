//! Control flow for both node representations. The datum compiler also
//! lowers short-circuit forms directly, keeping temporaries in registers.
use crate::{Builder, Node, Op, Result, Value, Vm};

/// A protection whose body has been compiled. Cleanup begins here. The
/// handler's resume address is not known until all cleanup code is emitted.
pub(crate) struct Protection {
    dest: usize,
    handler: usize,
    cleanup: usize,
}

impl Protection {
    pub(crate) fn resume(self, b: &mut Builder) -> usize {
        b.emit(Op::ResumeExit);
        b.code[self.handler] = Op::Protect(self.dest, self.cleanup, b.code.len());
        self.dest
    }
}

impl Builder {
    /// Form and datum sequences share the same empty result and evaluation order.
    pub(crate) fn sequence<T>(&mut self, forms: &[T], mut emit: impl FnMut(&mut Self, &T) -> Result<usize>) -> Result<usize> {
        let mut result = self.constant(Value::NIL);
        for form in forms {
            result = emit(self, form)?;
        }
        Ok(result)
    }

    /// Jump out on a non-nil value. The next instruction handles nil.
    pub(crate) fn jump_if_true(&mut self, test: usize) -> usize {
        let next = self.emit(Op::Unless(test, 0));
        let exit = self.emit(Op::Jump(0));
        self.finish_unless(next, test);
        exit
    }

    pub(crate) fn finish_unless(&mut self, branch: usize, test: usize) {
        self.code[branch] = Op::Unless(test, self.code.len());
    }

    pub(crate) fn finish_jump(&mut self, jump: usize) {
        self.code[jump] = Op::Jump(self.code.len());
    }

    pub(crate) fn protect(&mut self, body: impl FnOnce(&mut Self) -> Result<usize>) -> Result<Protection> {
        let dest = self.reg();
        let handler = self.emit(Op::Protect(dest, 0, 0));
        let value = body(self)?;
        self.emit(Op::LeaveProtect(value));
        Ok(Protection { dest, handler, cleanup: self.code.len() })
    }

    pub(super) fn expr_catch(
        &mut self, tag: &Node<'_>, body: &[Node<'_>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let tag = emit(self, tag)?;
        let dest = self.reg();
        let handler = self.emit(Op::Catch(dest, tag, 0));
        let value = self.sequence(body, emit)?;
        self.emit(Op::Move(dest, value));
        self.emit(Op::PopHandlers(1));
        self.code[handler] = Op::Catch(dest, tag, self.code.len());
        Ok(dest)
    }

    pub(super) fn expr_unwind(
        &mut self, form: &Node<'_>, cleanup: &[Node<'_>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let protection = self.protect(|b| emit(b, form))?;
        self.sequence(cleanup, emit)?;
        Ok(protection.resume(self))
    }

    pub(super) fn expr_if(
        &mut self, test: &Node<'_>, then: &Node<'_>, otherwise: &[Node<'_>],
        mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let test = emit(self, test)?;
        let no = self.emit(Op::Unless(test, 0));
        let result = self.reg();
        let yes = emit(self, then)?;
        self.emit(Op::Move(result, yes));
        let end = self.emit(Op::Jump(0));
        self.finish_unless(no, test);
        let other = self.sequence(otherwise, emit)?;
        self.emit(Op::Move(result, other));
        self.finish_jump(end);
        Ok(result)
    }

    pub(super) fn expr_while(
        &mut self, test: &Node<'_>, body: &[Node<'_>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let start = self.code.len();
        let test = emit(self, test)?;
        let end = self.emit(Op::Unless(test, 0));
        self.sequence(body, emit)?;
        self.emit(Op::Jump(start));
        self.finish_unless(end, test);
        Ok(self.constant(Value::NIL))
    }

    fn short_circuit(
        &mut self, and: bool, args: &[Node<'_>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        if args.is_empty() {
            return Ok(self.constant(if and { Value::TRUE } else { Value::NIL }));
        }
        let result = self.reg();
        let mut exits = vec![];
        for (i, arg) in args.iter().enumerate() {
            let value = emit(self, arg)?;
            self.emit(Op::Move(result, value));
            if i + 1 < args.len() {
                exits.push(if and { self.emit(Op::Unless(result, 0)) } else { self.jump_if_true(result) });
            }
        }
        for exit in exits {
            if and { self.finish_unless(exit, result); } else { self.finish_jump(exit); }
        }
        Ok(result)
    }

    fn expr_cond(
        &mut self, clauses: &[Vec<Node<'_>>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let result = self.reg();
        let mut exits = vec![];
        for clause in clauses {
            let Some((test, body)) = clause.split_first() else { continue };
            let test = emit(self, test)?;
            self.emit(Op::Move(result, test));
            let next = self.emit(Op::Unless(result, 0));
            if !body.is_empty() {
                let value = self.sequence(body, &mut emit)?;
                self.emit(Op::Move(result, value));
            }
            exits.push(self.emit(Op::Jump(0)));
            self.finish_unless(next, result);
        }
        self.emit(Op::Const(result, Value::NIL));
        for exit in exits { self.finish_jump(exit); }
        Ok(result)
    }

    fn expr_prog1(
        &mut self, value: &Node<'_>, rest: &[Node<'_>], mut emit: impl FnMut(&mut Self, &Node<'_>) -> Result<usize>,
    ) -> Result<usize> {
        let value = emit(self, value)?;
        let result = self.copy_register(value);
        self.sequence(rest, emit)?;
        Ok(result)
    }
}

impl Vm {
    /// The datum equivalents of the tree rewrites in expand.rs. An ordinary
    /// funcall still goes through alias resolution.
    pub(super) fn datum_rewrite(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        head: &str,
        args: &[Node<'_>],
    ) -> Result<usize> {
        match (head, args) {
            ("and" | "or", _) => b.short_circuit(head == "and", args, |b, &n| self.expr_node(b, n)),
            ("cond", _) => {
                // Validate every clause before emitting any code. A malformed
                // clause needs the tree compiler's original expression.
                let clauses = args
                    .iter()
                    .map(|&clause| self.node_items(clause))
                    .collect::<Result<Vec<_>>>();
                match clauses {
                    Ok(clauses) => b.expr_cond(&clauses, |b, &n| self.expr_node(b, n)),
                    Err(_) => self.expr_converted(b, whole),
                }
            }
            ("prog1", [value, rest @ ..]) => b.expr_prog1(value, rest, |b, &n| self.expr_node(b, n)),
            ("prog2", [first, value, rest @ ..]) => {
                self.expr_node(b, *first)?;
                b.expr_prog1(value, rest, |b, &n| self.expr_node(b, n))
            }
            ("funcall", [function, _, _]) if self.quoted_maphash(*function) => self.expr_converted(b, whole),
            ("funcall", _) => self.named_call(b, whole, head, args),
            _ => self.expr_converted(b, whole),
        }
    }

    fn quoted_maphash(&self, function: Node<'_>) -> bool {
        self.node_items(function).is_ok_and(|parts| {
            matches!(parts.as_slice(), [kind, name]
                if matches!(self.node_spelling(*kind), Some("function" | "quote")) && self.node_spelling(*name) == Some("maphash"))
        })
    }
}
