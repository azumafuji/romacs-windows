//! The compiler's unit: a form as the compiler's own tree (`Form`), or as the
//! Lisp datum the reader or a macro made (`Value`), compiled where it is
//! without converting it first. A `Value` node lives only while a compiler
//! builder is open, which holds collection (`Vm::function`), so it neither
//! moves nor is freed under the compiler.
mod bindings;
mod calls;
mod control;
mod definitions;

use super::{Builder, Form, GeneratedName, Known, Name, Op, Result, Value, Vm, eval_depth, expand};
use crate::prim::prims::special_forms::special_form_min;
use crate::repr::nil;

#[derive(Clone, Copy)]
pub(crate) enum Node<'a> {
    F(&'a Form),
    V(Value),
}

/// The longest list a node walk reads; a longer or circular one is no list
/// here (§5: `datum_form` no longer stands in front of the compiler).
const LENGTH: usize = 1 << 22;

impl<'a> From<&'a Form> for Node<'a> {
    fn from(form: &'a Form) -> Self {
        Node::F(form)
    }
}

impl<'a> Node<'a> {
    /// The original operands for the tree compiler, without rebuilding a tree.
    fn tree_args(self) -> Option<&'a [Form]> {
        match self {
            Self::F(Form::List(items)) => items.get(1..),
            _ => None,
        }
    }
}

impl From<Value> for Node<'_> {
    fn from(value: Value) -> Self {
        Self::V(value)
    }
}

/// A symbol in either representation. Only names from the initial obarray
/// can designate a special form by spelling.
enum Symbol<'a> {
    Named(&'a str),
    Generated(GeneratedName),
}

/// FORMS as nodes.
pub(crate) fn form_nodes(forms: &[Form]) -> Vec<Node<'_>> {
    forms.iter().map(Node::F).collect()
}

impl Vm {
    /// NODE's elements when it is a proper list (nil is the empty one), as
    /// `Form::list` reads a form.
    fn node_items<'a>(&self, node: Node<'a>) -> Result<Vec<Node<'a>>> {
        match node {
            Node::F(form) => Ok(form_nodes(form.list()?)),
            Node::V(value) => self.value_items(value).ok_or_else(|| "list required".into()),
        }
    }

    /// The macro expander wants values and the compiler wants nodes. Build
    /// either list in one pass with the same bound on long or circular input.
    fn value_items<T: From<Value>>(&self, mut tail: Value) -> Option<Vec<T>> {
        let mut items = vec![];
        while let Some((item, next)) = self.cons_pair_if(tail) {
            if items.len() == LENGTH {
                return None;
            }
            items.push(T::from(item));
            tail = next;
        }
        (tail == Value::NIL).then_some(items)
    }

    /// NODE as a variable's name, spelled as `datum_form` spells a symbol.
    pub(crate) fn node_name(&self, node: Node<'_>) -> Result<Name> {
        match self.node_symbol(node) {
            Some(Symbol::Named(name)) => Ok(Name::Source(name.to_owned())),
            Some(Symbol::Generated(id)) => Ok(Name::Generated(id)),
            None => Err("symbol required".into()),
        }
    }

    fn node_symbol<'a>(&'a self, node: Node<'a>) -> Option<Symbol<'a>> {
        Some(match node {
            Node::F(Form::Sym(name)) => Symbol::Named(name),
            Node::F(Form::Generated(id)) => Symbol::Generated(*id),
            Node::F(_) => return None,
            Node::V(Value::NIL) => Symbol::Named("nil"),
            Node::V(Value::TRUE) => Symbol::Named("t"),
            Node::V(value) => {
                let slot = value.index_if(7)?.checked_sub(1)?;
                match self.slots.identity(slot) {
                    Some(id) => Symbol::Generated(id),
                    None => Symbol::Named(&self.symbol_names[slot]),
                }
            }
        })
    }

    fn node_spelling<'a>(&'a self, node: Node<'a>) -> Option<&'a str> {
        match self.node_symbol(node)? {
            Symbol::Named(name) => Some(name),
            Symbol::Generated(_) => None,
        }
    }

    /// Whether NODE is the symbol spelled NAME.
    fn node_is(&self, node: Node<'_>, name: &str) -> bool {
        self.node_spelling(node) == Some(name)
    }

    /// Whether NODE is a list whose head is the symbol spelled NAME.
    fn node_head_is(&self, node: Node<'_>, name: &str) -> bool {
        match node {
            Node::F(Form::List(items) | Form::Dotted(items, _)) => matches!(items.first(), Some(Form::Sym(s)) if s == name),
            Node::F(_) => false,
            Node::V(value) => self.cons_pair_if(value).is_some_and(|(head, _)| self.node_is(Node::V(head), name)),
        }
    }

    /// A dotted tree never counts as a call. A datum's spine is checked when
    /// the caller reads its operands.
    pub(crate) fn node_list_head_is(&self, node: Node<'_>, name: &str) -> bool {
        !matches!(node, Node::F(Form::Dotted(..))) && self.node_head_is(node, name)
    }

    /// Whether NODE is a string constant (`form_is_string`).
    fn node_is_string(&self, node: Node<'_>) -> bool {
        match node {
            Node::F(form) => self.form_is_string(form),
            Node::V(value) => self.str_view(value).is_some(),
        }
    }

    /// NODE as the compiler's tree: a `Value` converted as an expansion is
    /// (its objects carried as they are). For the forms the compiler builds
    /// around a node, and for the shapes only the tree compiler handles.
    fn node_form(&self, node: Node<'_>) -> Result<Form> {
        match node {
            Node::F(form) => Ok(form.clone()),
            Node::V(value) => self.expansion_form(value, 0),
        }
    }

    /// NODE's value as a quoted constant: the datum itself, as GNU's `quote`
    /// returns it, or a tree's literal.
    fn node_literal(&mut self, node: Node<'_>) -> Result<Value> {
        match node {
            Node::F(form) => self.literal(form),
            Node::V(value) => Ok(value),
        }
    }

    /// NODES' values as one list.
    pub(crate) fn node_list_literal(&mut self, nodes: &[Node<'_>]) -> Result<Value> {
        let values = nodes.iter().map(|&node| self.node_literal(node)).collect::<Result<Vec<_>>>()?;
        Ok(self.list_value(&values))
    }
}

impl Vm {
    /// The tree form of the list WHOLE, for a shape only the tree compiler
    /// handles: compiled from its tree, converted once if it is a datum.
    fn expr_converted(&mut self, b: &mut Builder, whole: Node<'_>) -> Result<usize> {
        match whole {
            Node::F(form) => self.expr_unexpanded(b, form),
            Node::V(_) => {
                let form = self.node_form(whole)?;
                self.expr(b, &form)
            }
        }
    }

    pub(crate) fn expr_node(&mut self, b: &mut Builder, node: Node<'_>) -> Result<usize> {
        match node {
            Node::F(form) => self.expr(b, form),
            Node::V(value) => self.expr_value(b, value),
        }
    }

    pub(crate) fn constant(b: &mut Builder, value: Value) -> usize {
        let reg = b.reg();
        b.emit(Op::Const(reg, value));
        reg
    }

    pub(crate) fn progn_nodes(&mut self, b: &mut Builder, forms: &[Node<'_>]) -> Result<usize> {
        let mut out = Self::constant(b, Value::NIL);
        for &f in forms {
            out = self.expr_node(b, f)?;
        }
        Ok(out)
    }

    /// A datum compiled as `expr` compiles its tree. Expanded where it is: a
    /// macro gets its arguments as they are and its expansion compiles as a
    /// datum in turn. The regimes that defer or interpret (`expr_inner`),
    /// and the shapes only the tree compiler handles, convert that node.
    fn expr_value(&mut self, b: &mut Builder, value: Value) -> Result<usize> {
        if !eval_depth::native_stack_room() {
            return Err("native stack exhausted while compiling Lisp".into());
        }
        if self.mutator.strict_root || self.mutator.defer_expansion_errors {
            return self.expr_converted(b, Node::V(value));
        }
        let Some((head, args)) = self.cons_pair_if(value) else {
            return self.expr_atom(b, value);
        };
        if self.node_is(Node::V(head), "save-match-data") {
            return self.expr_converted(b, Node::V(value));
        }
        if let Some(head_slot) = head.index_if(7).and_then(|slot| slot.checked_sub(1)) {
            // REENTRY(call_macro, held): an open compiler builder holds collection
            if let Some((slot, function)) = self.call_macro(head_slot)? {
                let Some(arguments) = self.value_items(args) else {
                    return self.expr_converted(b, Node::V(value));
                };
                if head_slot == self.known_slot(Known::Backquote) && self.standard_backquote(function) {
                    return self.expr_converted(b, Node::V(value));
                }
                // REENTRY(run_expander, held): an open compiler builder holds collection
                let expanded = self.run_expander(slot, function, &arguments)?;
                self.collect_expanded(expanded)?;
                return self.expr_value(b, expanded);
            }
        }
        let Some(items) = self.value_items(value) else {
            return self.expr_converted(b, Node::V(value));
        };
        self.expr_call(b, Node::V(value), &items)
    }

    /// An atom datum: a constant, or a variable's value.
    fn expr_atom(&mut self, b: &mut Builder, value: Value) -> Result<usize> {
        match self.node_symbol(Node::V(value)) {
            // GNU eval_sub: nil, t and non-symbol atoms evaluate to themselves.
            None | Some(Symbol::Named("nil" | "t")) => Ok(Self::constant(b, value)),
            Some(Symbol::Generated(id)) => Ok(b.read_variable(&Name::Generated(id), |name| self.name_slot(name))),
            Some(Symbol::Named(name)) => {
                let name = name.to_owned();
                if name.starts_with(':') {
                    Ok(Self::constant(b, self.intern(&name)))
                } else {
                    Ok(b.read_variable(&Name::Source(name), |name| self.name_slot(name)))
                }
            }
        }
    }
}

impl Vm {
    /// A call form WHOLE, a proper list of ITEMS, its expansion done:
    /// `expr_unexpanded`'s list case, for a tree's form and a datum alike.
    pub(crate) fn expr_call(&mut self, b: &mut Builder, whole: Node<'_>, items: &[Node<'_>]) -> Result<usize> {
        let rest = &items[1..];
        // Borrow a tree's name directly. A datum's spelling lives in the VM,
        // whose symbol table can change while compiling the call.
        if let Node::F(Form::Sym(name)) = items[0] {
            return self.named_call(b, whole, name, rest);
        }
        let head = match self.node_symbol(items[0]) {
            Some(Symbol::Named(name)) => name.to_owned(),
            Some(Symbol::Generated(id)) => return self.generated_call(b, whole, id, rest),
            // A lambda, a function object or an invalid head needs the tree rewrites.
            None => return self.expr_converted(b, whole),
        };
        let head = head.as_str();
        if expand::rewrites(head) {
            return self.datum_rewrite(b, whole, head, rest);
        }
        self.named_call(b, whole, head, rest)
    }

    fn named_call(&mut self, b: &mut Builder, whole: Node<'_>, head: &str, rest: &[Node<'_>]) -> Result<usize> {
        // GNU eval_sub dispatches on the head's function: a symbol
        // whose function is, through aliases, a special form is
        // that form, as byte-run.el's `inline' is `progn'.
        let special = special_form_min(head).is_some();
        if !special && let Some(form) = self.special_form_alias(head) {
            return self.call_alias(b, form, rest);
        }
        match (head, rest) {
            ("save-excursion", _) => self.save_excursion(b, rest),
            ("save-restriction", _) => self.save_restriction(b, rest),
            ("progn", _) => self.progn_nodes(b, rest),
            ("catch", [tag, body @ ..]) => self.expr_catch(b, *tag, body),
            ("unwind-protect", [form, cleanup @ ..]) => self.expr_unwind(b, *form, cleanup),
            ("if", [test, yes, no @ ..]) => self.expr_if(b, *test, *yes, no),
            ("while", [test, body @ ..]) => self.expr_while(b, *test, body),
            ("function", [form]) if self.node_list_head_is(*form, "lambda") => {
                let parts = self.node_items(*form)?;
                if parts.len() < 2 {
                    return Err("lambda needs an argument list".into());
                }
                self.lambda_node(b, *form, &parts[1..])
            }
            ("lambda", [_, _, ..]) => self.lambda_node(b, whole, rest),
            ("quote" | "function", [form]) => Ok(Self::constant(b, self.node_literal(*form)?)),
            ("interactive", _) => self.expr(b, &nil()),
            ("setq", _) => self.expr_setq(b, whole, rest),
            ("romacs--map-list", [_, _, _, _, ..]) => self.map_list(b, rest),
            ("let" | "let*", [vars, body @ ..]) => self.expr_let(b, whole, head == "let*", *vars, body),
            ("defvar" | "defconst", _) => self.defvar_node(b, whole, head, rest),
            _ if special || matches!(head, "defvar-local" | "defcustom" | "defgroup" | "defvar-keymap"
                | "define-obsolete-function-alias" | "defun" | "defmacro") =>
            {
                self.expr_tree_call(b, whole, head, rest)
            }
            _ => self.expr_plain_call(b, whole, head, rest),
        }
    }

    fn lambda_node(&mut self, b: &mut Builder, whole: Node<'_>, args: &[Node<'_>]) -> Result<usize> {
        match whole.tree_args() {
            Some(parts) => self.closure(b, &parts[0], &parts[1..], false, false),
            None => self.closure_node(b, args[0], &args[1..]),
        }
    }

    /// A `lambda` of datum parts ARGS and BODY, as `closure` compiles one
    /// that is no definition: its metadata (a docstring, `(:documentation
    /// FORM)`, an interactive form) taken out, each converted alone.
    fn closure_node(&mut self, b: &mut Builder, args: Node<'_>, body: &[Node<'_>]) -> Result<usize> {
        let params = self.node_form(args)?;
        let params = params.list()?;
        let (doc, body) = match body {
            [first, rest @ ..] if self.node_head_is(*first, ":documentation") => {
                let documentation = self.node_form(*first)?;
                (Some(self.closure_documentation(b, &documentation)?), rest)
            }
            [first, rest @ ..] if !rest.is_empty() && self.node_is_string(*first) => {
                (Some(Self::constant(b, self.node_literal(*first)?)), rest)
            }
            _ => (None, body),
        };
        let (iform, body) = match body {
            [first, rest @ ..] if self.node_head_is(*first, "interactive") => (Some(self.node_form(*first)?), rest),
            _ => (None, body),
        };
        let empty = [Node::V(Value::NIL)];
        let executable = if body.is_empty() { &empty } else { body };
        self.closure_tail(b, params, doc, iform.as_ref(), executable, false)
    }
}

#[cfg(test)]
#[path = "node/lowering_tests.rs"]
mod tests;
