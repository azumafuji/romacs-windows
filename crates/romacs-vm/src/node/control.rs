//! Control flow for both node representations. The datum compiler also
//! lowers short-circuit forms directly, keeping temporaries in registers.
use crate::{Builder, Node, Op, Result, Value, Vm};

impl Builder {
    /// Jump out on a non-nil value. The next instruction handles nil.
    pub(super) fn jump_if_true(&mut self, test: usize) -> usize {
        let next = self.emit(Op::Unless(test, 0));
        let exit = self.emit(Op::Jump(0));
        self.code[next] = Op::Unless(test, self.code.len());
        exit
    }

    pub(super) fn finish_jump(&mut self, jump: usize) {
        self.code[jump] = Op::Jump(self.code.len());
    }
}

impl Vm {
    pub(super) fn expr_catch(&mut self, b: &mut Builder, tag: Node<'_>, body: &[Node<'_>]) -> Result<usize> {
        let tag = self.expr_node(b, tag)?;
        let dest = b.reg();
        let handler = b.emit(Op::Catch(dest, tag, 0));
        let value = self.progn_nodes(b, body)?;
        b.emit(Op::Move(dest, value));
        b.emit(Op::PopHandlers(1));
        b.code[handler] = Op::Catch(dest, tag, b.code.len());
        Ok(dest)
    }

    pub(super) fn expr_unwind(&mut self, b: &mut Builder, form: Node<'_>, cleanup: &[Node<'_>]) -> Result<usize> {
        let dest = b.reg();
        let protect = b.emit(Op::Protect(dest, 0, 0));
        let value = self.expr_node(b, form)?;
        b.emit(Op::LeaveProtect(value));
        let start = b.code.len();
        self.progn_nodes(b, cleanup)?;
        b.emit(Op::ResumeExit);
        b.code[protect] = Op::Protect(dest, start, b.code.len());
        Ok(dest)
    }

    pub(super) fn expr_if(
        &mut self,
        b: &mut Builder,
        test: Node<'_>,
        then: Node<'_>,
        otherwise: &[Node<'_>],
    ) -> Result<usize> {
        let test = self.expr_node(b, test)?;
        let no = b.emit(Op::Unless(test, 0));
        let result = b.reg();
        let yes = self.expr_node(b, then)?;
        b.emit(Op::Move(result, yes));
        let end = b.emit(Op::Jump(0));
        b.code[no] = Op::Unless(test, b.code.len());
        let other = self.progn_nodes(b, otherwise)?;
        b.emit(Op::Move(result, other));
        b.finish_jump(end);
        Ok(result)
    }

    pub(super) fn expr_while(&mut self, b: &mut Builder, test: Node<'_>, body: &[Node<'_>]) -> Result<usize> {
        let start = b.code.len();
        let test = self.expr_node(b, test)?;
        let end = b.emit(Op::Unless(test, 0));
        self.progn_nodes(b, body)?;
        b.emit(Op::Jump(start));
        b.code[end] = Op::Unless(test, b.code.len());
        Ok(Self::constant(b, Value::NIL))
    }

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
            ("and" | "or", _) => self.short_circuit(b, head == "and", args),
            ("cond", _) => {
                // Validate every clause before emitting any code. A malformed
                // clause needs the tree compiler's original expression.
                let clauses = args
                    .iter()
                    .map(|&clause| self.node_items(clause))
                    .collect::<Result<Vec<_>>>();
                match clauses {
                    Ok(clauses) => self.expr_cond(b, &clauses),
                    Err(_) => self.expr_converted(b, whole),
                }
            }
            ("prog1", [value, rest @ ..]) => self.expr_prog1(b, *value, rest),
            ("prog2", [first, value, rest @ ..]) => {
                self.expr_node(b, *first)?;
                self.expr_prog1(b, *value, rest)
            }
            ("funcall", [function, _, _]) if self.quoted_maphash(*function) => self.expr_converted(b, whole),
            ("funcall", _) => self.named_call(b, whole, head, args),
            _ => self.expr_converted(b, whole),
        }
    }

    fn quoted_maphash(&self, function: Node<'_>) -> bool {
        self.node_items(function).is_ok_and(|parts| {
            matches!(parts.as_slice(), [kind, name]
                if matches!(self.node_spelling(*kind), Some("function" | "quote")) && self.node_is(*name, "maphash"))
        })
    }

    fn short_circuit(&mut self, b: &mut Builder, and: bool, args: &[Node<'_>]) -> Result<usize> {
        if args.is_empty() {
            return Ok(Self::constant(b, if and { Value::TRUE } else { Value::NIL }));
        }
        let result = b.reg();
        let mut exits = vec![];
        for (i, &arg) in args.iter().enumerate() {
            let value = self.expr_node(b, arg)?;
            b.emit(Op::Move(result, value));
            if i + 1 < args.len() {
                exits.push(if and {
                    b.emit(Op::Unless(result, 0))
                } else {
                    b.jump_if_true(result)
                });
            }
        }
        let end = b.code.len();
        for exit in exits {
            b.code[exit] = if and { Op::Unless(result, end) } else { Op::Jump(end) };
        }
        Ok(result)
    }

    fn expr_cond(&mut self, b: &mut Builder, clauses: &[Vec<Node<'_>>]) -> Result<usize> {
        let result = b.reg();
        let mut exits = vec![];
        for clause in clauses {
            let Some((&test, body)) = clause.split_first() else {
                continue;
            };
            let test = self.expr_node(b, test)?;
            b.emit(Op::Move(result, test));
            let next = b.emit(Op::Unless(result, 0));
            if !body.is_empty() {
                let value = self.progn_nodes(b, body)?;
                b.emit(Op::Move(result, value));
            }
            exits.push(b.emit(Op::Jump(0)));
            b.code[next] = Op::Unless(result, b.code.len());
        }
        b.emit(Op::Const(result, Value::NIL));
        for exit in exits {
            b.finish_jump(exit);
        }
        Ok(result)
    }

    fn expr_prog1(&mut self, b: &mut Builder, value: Node<'_>, rest: &[Node<'_>]) -> Result<usize> {
        let value = self.expr_node(b, value)?;
        let result = b.reg();
        b.emit(Op::Move(result, value));
        self.progn_nodes(b, rest)?;
        Ok(result)
    }
}
