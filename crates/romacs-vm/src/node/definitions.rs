//! Compile declarations and definitions. Datum initializers preserve Lisp
//! objects directly. Tree initializers go through ordinary macro expansion.
use super::form_nodes;
use crate::repr::{call, nil, quote, sym};
use crate::{Builder, Form, Node, Op, Result, Value, Vm, let_forms};

/// The optional docstring belongs to defalias, the version to make-obsolete.
fn obsolete_alias(args: &[Form]) -> [Form; 2] {
    let doc = args.get(3).cloned().unwrap_or_else(nil);
    [
        call("defalias", vec![args[0].clone(), args[1].clone(), doc]),
        call("make-obsolete", args[..3].to_vec()),
    ]
}

fn wrong_arity(head: &str, count: usize) -> Result<Form> {
    let count = i64::try_from(count).map_err(|_| "too many arguments")?;
    Ok(let_forms::signal(
        "wrong-number-of-arguments",
        vec![sym(head), Form::Int(count)],
    ))
}

/// GNU checks minimum arity, then the symbol, then excess operands.
fn declaration_signal(head: &str, forms: &[Form], minimum: usize) -> Result<Option<Form>> {
    if forms.len() < minimum {
        return wrong_arity(head, forms.len()).map(Some);
    }
    if let Some(signal) = let_forms::malformed_definition(&forms[0]) {
        return Ok(Some(signal));
    }
    Ok((forms.len() > 3).then(|| let_forms::signal("error", vec![Form::String("Too many arguments".into())])))
}

impl Vm {
    /// Definitions, condition-case and special forms with the wrong arity
    /// use the original tree, converting a datum only when necessary.
    pub(super) fn expr_tree_call(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        head: &str,
        args: &[Node<'_>],
    ) -> Result<usize> {
        let Some(tree) = whole.tree_args() else {
            return self.expr_converted(b, whole);
        };
        match (head, tree) {
            ("condition-case", [var, _, handlers @ ..]) => {
                match let_forms::malformed_condition_case(var, handlers) {
                    Some(form) => self.expr(b, &form),
                    None => self.condition_case(b, tree),
                }
            }
            ("defvar-local" | "defcustom" | "defgroup" | "defvar-keymap", _) => {
                let form = crate::variable_definitions::lower(head, tree, |object| {
                    let value = object.value(self).ok()?;
                    Some(self.str_view(value)?.chars().collect())
                })?;
                self.expr(b, &form)
            }
            ("define-obsolete-function-alias", _) if (3..=4).contains(&tree.len()) => {
                self.progn(b, &obsolete_alias(tree))
            }
            ("defun" | "defmacro", [name, params, body @ ..]) if !body.is_empty() => {
                self.define_function_node(b, head, name, params, body)
            }
            ("define-obsolete-function-alias" | "defun" | "defmacro", _) => {
                self.expr_plain_call(b, whole, head, args)
            }
            _ => self.expr(b, &wrong_arity(head, tree.len())?),
        }
    }

    fn define_function_node(
        &mut self,
        b: &mut Builder,
        head: &str,
        name: &Form,
        params: &Form,
        body: &[Form],
    ) -> Result<usize> {
        let slot = self.slot(name.sym()?);
        let definition = if head == "defmacro" {
            let closure = self.lambda(b, params.list()?, &form_nodes(self.macro_body(body)))?;
            Op::DefineMacro(slot, closure)
        } else {
            Op::Define(slot, self.closure(b, params, body, true, false)?)
        };
        b.emit(definition);
        Ok(Self::constant(b, Value::reference(slot + 1, 7)))
    }

    pub(super) fn defvar_node(
        &mut self,
        b: &mut Builder,
        whole: Node<'_>,
        head: &str,
        args: &[Node<'_>],
    ) -> Result<usize> {
        let tree = whole.tree_args();
        let minimum = if head == "defconst" { 2 } else { 1 };
        let name = if let Some(forms) = tree {
            if let Some(signal) = declaration_signal(head, forms, minimum)? {
                return self.expr(b, &signal);
            }
            let name = forms[0].sym()?;
            if matches!(name, "nil" | "t") {
                return Err("cannot declare a constant".into());
            }
            name.to_owned()
        } else {
            if !(minimum..=3).contains(&args.len()) {
                return self.expr_converted(b, whole);
            }
            let Some(name) = self.node_spelling(args[0]).filter(|name| !matches!(*name, "nil" | "t")) else {
                return self.expr_converted(b, whole);
            };
            name.to_owned()
        };
        let symbol = Value::reference(self.slot(&name) + 1, 7);
        if args.len() == 1 {
            self.expr_local_defvar(b, name, tree, symbol)?;
        } else {
            self.mutator.pending_specials.insert(name);
            match tree {
                Some(forms) => self.initialize_tree(b, head, forms)?,
                None => self.initialize_datum(b, head, symbol, args)?,
            }
        }
        Ok(Self::constant(b, symbol))
    }

    /// GNU's loader binds one interpreter environment for the file.
    /// A declaration outside a lexical binding or function body therefore
    /// applies to the remaining forms when evaluation reaches it.
    fn expr_local_defvar(
        &mut self,
        b: &mut Builder,
        name: String,
        tree: Option<&[Form]>,
        symbol: Value,
    ) -> Result<()> {
        b.local_specials.insert(name);
        if b.file_level && b.env.is_empty() {
            if let Some(forms) = tree {
                self.expr(b, &call("#:vm2-defvar-file-local", vec![quote(forms[0].clone())]))?;
            } else {
                let quoted = Self::constant(b, symbol);
                self.call_registers(b, "#:vm2-defvar-file-local", &[quoted]);
            }
        }
        Ok(())
    }

    /// A constant evaluates its initializer before the definition. A variable
    /// declares itself first and only evaluates the initializer when unbound.
    fn initialize_tree(&mut self, b: &mut Builder, head: &str, forms: &[Form]) -> Result<()> {
        let quoted = || quote(forms[0].clone());
        let doc = quote(forms.get(2).cloned().unwrap_or_else(nil));
        if head == "defconst" {
            self.expr(b, &call("defconst-1", vec![quoted(), forms[1].clone(), doc]))?;
        } else {
            let declare = call("internal--define-uninitialized-variable", vec![quoted(), doc]);
            self.expr(b, &declare)?;
            let bound = call("#:vm2-defvar-boundp", vec![quoted()]);
            let set = call("#:vm2-defvar-set-default", vec![quoted(), forms[1].clone()]);
            self.expr(b, &call("if", vec![bound, nil(), set]))?;
        }
        Ok(())
    }

    fn initialize_datum(&mut self, b: &mut Builder, head: &str, symbol: Value, args: &[Node<'_>]) -> Result<()> {
        let quoted = Self::constant(b, symbol);
        let doc = match args.get(2) {
            Some(&doc) => self.node_literal(doc)?,
            None => Value::NIL,
        };
        let doc = Self::constant(b, doc);
        if head == "defconst" {
            let value = self.expr_node(b, args[1])?;
            self.call_registers(b, "defconst-1", &[quoted, value, doc]);
        } else {
            self.call_registers(b, "internal--define-uninitialized-variable", &[quoted, doc]);
            let bound = self.call_registers(b, "#:vm2-defvar-boundp", &[quoted]);
            let done = b.jump_if_true(bound);
            let value = self.expr_node(b, args[1])?;
            self.call_registers(b, "#:vm2-defvar-set-default", &[quoted, value]);
            b.finish_jump(done);
        }
        Ok(())
    }
}
