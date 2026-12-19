//! Built-in surface forms lowered entirely in Rust, before IR emission.
//! Fresh temporaries are excluded from both source symbols and lexical bindings.
use crate::{Form, Result};
use crate::repr::{call, is_nil, nil, progn, quote, sym as s};
use std::sync::atomic::{AtomicU64, Ordering};

mod flow;
mod places;

// A process-wide identity never reuses an ID, including across VMs.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// The next generated identity, which a world image records.
pub(crate) fn next_generated() -> u64 {
    NEXT_TEMP.load(Ordering::Relaxed)
}

/// Never hand out an identity below NEXT again: a restored world holds them.
pub(crate) fn raise_generated(next: u64) {
    NEXT_TEMP.fetch_max(next, Ordering::Relaxed);
}

fn l(items: Vec<Form>) -> Form {
    Form::List(items)
}
fn binding(name: Form, value: Form, body: Form) -> Form {
    call("let", vec![l(vec![l(vec![name, value])]), body])
}
pub(super) fn generated_id() -> crate::GeneratedName {
    crate::GeneratedName(
        NEXT_TEMP
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("generated symbol identity exhausted"),
    )
}

fn temporary() -> Form {
    Form::Generated(generated_id())
}

/// What a part of a template expands to (backquote.el's tags 0, 1 and 2).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Constant,
    Computed,
    Spliced,
}

pub(crate) struct Part {
    pub(crate) kind: Kind,
    pub(crate) form: Form,
}

/// A template `backquote` refuses.
pub(crate) enum BadTemplate {
    /// A comma of this spelling given more than one operand.
    Operands(&'static str, Form),
    /// A form ending in this dotted tail, which `length' or `eval' refuses.
    Dotted(Form),
    /// A constant `quote' of this many operands, which `eval' refuses.
    Quote(usize),
}

/// `car-safe`.
fn head(form: &Form) -> Option<&Form> {
    match form {
        Form::List(items) | Form::Dotted(items, _) => items.first(),
        _ => None,
    }
}

/// `eq` on symbols.
fn same(form: &Form, symbol: &Form) -> bool {
    match (form, symbol) {
        (Form::Sym(a), Form::Sym(b)) => a == b,
        (Form::Generated(a), Form::Generated(b)) => a == b,
        _ => false,
    }
}

fn quoted(form: &Form) -> bool {
    head(form).is_some_and(|first| matches!(first, Form::Sym(name) if name == "quote"))
}

impl Part {
    fn constant(form: Form) -> Part {
        Part { kind: Kind::Constant, form }
    }
    /// FORM, constant when it is a quotation.
    fn of(form: Form) -> Part {
        Part { kind: if quoted(&form) { Kind::Constant } else { Kind::Computed }, form }
    }
}

/// What is left of a list: ITEMS, then TAIL unless that is nil. With no
/// ITEMS, TAIL is an atom of the template.
#[derive(Clone, Copy)]
struct Rest<'a> {
    items: &'a [Form],
    tail: Option<&'a Form>,
}

impl<'a> Rest<'a> {
    const END: Rest<'static> = Rest { items: &[], tail: None };

    fn of(form: &'a Form) -> Rest<'a> {
        match form {
            Form::List(items) => Rest { items, tail: None },
            Form::Dotted(items, tail) if items.is_empty() => Rest::of(tail),
            Form::Dotted(items, tail) => Rest { items, tail: (!is_nil(tail)).then_some(&**tail) },
            atom if is_nil(atom) => Rest::END,
            atom => Rest { items: &[], tail: Some(atom) },
        }
    }
    fn next(self) -> Rest<'a> {
        match self.items {
            [] | [_] => self.tail.map_or(Rest::END, Rest::of),
            [_, items @ ..] => Rest { items, tail: self.tail },
        }
    }
    fn form(self) -> Form {
        match self.tail {
            Some(tail) => Form::Dotted(self.items.to_vec(), Box::new(tail.clone())),
            None => l(self.items.to_vec()),
        }
    }
}

type Processed = std::result::Result<Part, BadTemplate>;

/// What a constant part evaluates to (`backquote-listify's `eval').
fn constant_value(form: Form) -> std::result::Result<Form, BadTemplate> {
    match form {
        Form::List(mut items) if matches!(items.first(), Some(Form::Sym(name)) if name == "quote") => {
            if items.len() != 2 { return Err(BadTemplate::Quote(items.len() - 1)); }
            Ok(items.pop().expect("two items"))
        }
        Form::Dotted(items, tail) if matches!(items.first(), Some(Form::Sym(name)) if name == "quote") => Err(BadTemplate::Dotted(*tail)),
        form => Ok(form),
    }
}

/// VALUES, last first, consed onto END.
fn prepended(values: Vec<Form>, end: Form) -> Form {
    if values.is_empty() { return end; }
    let mut items: Vec<Form> = values.into_iter().rev().collect();
    match end {
        Form::List(rest) => { items.extend(rest); Form::List(items) }
        Form::Dotted(rest, tail) => { items.extend(rest); Form::Dotted(items, tail) }
        end if is_nil(&end) => Form::List(items),
        end => Form::Dotted(items, Box::new(end)),
    }
}

/// `backquote-process' (backquote.el, whose expansions these equal;
/// DIVERGENCES.md VM2-BACKQUOTE): the symbols it is advertised to take from
/// `backquote-unquote-symbol' and its siblings.
pub(crate) struct Walk {
    pub(crate) unquote: Form,
    pub(crate) splice: Form,
    pub(crate) backquote: Form,
    /// Before backquote.el defines `backquote-list*`: the conses it is.
    pub(crate) bare: bool,
}

impl Walk {
    pub(crate) fn standard() -> Walk {
        Walk { unquote: s(","), splice: s(",@"), backquote: s("`"), bare: false }
    }

    /// `backquote-listify': the code for PARTS, in template order, before
    /// TAIL: `list', `cons' or `backquote-list*' as the parts need, and the
    /// constants at the end folded into one quotation.
    fn listify(&self, parts: Vec<Part>, tail: Part) -> std::result::Result<Form, BadTemplate> {
        let constant_tail = tail.kind == Kind::Constant;
        let end = if constant_tail { constant_value(tail.form)? } else { tail.form };
        let (mut heads, mut values) = (vec![], vec![]);
        for part in parts.into_iter().rev() {
            if !heads.is_empty() || !constant_tail || part.kind != Kind::Constant {
                heads.push(part.form);
            } else {
                values.push(constant_value(part.form)?);
            }
        }
        heads.reverse();
        let end = prepended(values, end);
        if is_nil(&end) { return Ok(call("list", heads)); }
        let end = if constant_tail { quote(end) } else { end };
        if heads.is_empty() { return Ok(end); }
        let spread = heads.len() > 1 || head(&heads[0]).is_some_and(|first| same(first, &self.splice));
        if spread && self.bare {
            return Ok(heads.into_iter().rev().fold(end, |tail, first| call("cons", vec![first, tail])));
        }
        heads.push(end);
        Ok(call(if spread { "backquote-list*" } else { "cons" }, heads))
    }

    /// The operand of the comma form S.
    fn operand(s: Rest, comma: &'static str) -> std::result::Result<Form, BadTemplate> {
        if let Some(tail) = s.tail { return Err(BadTemplate::Dotted(tail.clone())); }
        if s.items.len() > 2 { return Err(BadTemplate::Operands(comma, s.form())); }
        Ok(s.items.get(1).cloned().unwrap_or_else(nil))
    }

    /// `backquote-delay-process`: a comma or backquote kept for a later level.
    fn delayed(&self, s: Rest, level: i64) -> Processed {
        let first = Part::constant(quote(s.items[0].clone()));
        let rest = self.process(s.next(), level)?;
        Ok(Part::of(self.listify(vec![first], rest)?))
    }

    fn vector(&self, vector: &Form, items: &[Form], level: i64) -> Processed {
        let shown = self.process(Rest { items, tail: None }, level)?;
        if shown.kind == Kind::Constant { return Ok(Part::constant(vector.clone())); }
        let applied = |form| call("apply", vec![call("function", vec![s("vector")]), form]);
        let form = match shown.form {
            Form::List(mut items) if matches!(items.first(), Some(Form::Sym(name)) if name == "list" || name == "append") => {
                let vectored = if matches!(&items[0], Form::Sym(name) if name == "list") { "vector" } else { "vconcat" };
                items[0] = s(vectored);
                Form::List(items)
            }
            form @ (Form::List(_) | Form::Dotted(..)) => applied(form),
            form if is_nil(&form) => applied(form),
            form => call("vconcat", vec![form]),
        };
        Ok(Part { kind: Kind::Computed, form })
    }

    fn atom(&self, form: Option<&Form>, level: i64) -> Processed {
        match form {
            None => Ok(Part::constant(nil())),
            Some(whole @ Form::Vector(items)) => self.vector(whole, items, level),
            Some(Form::Sym(name)) if name == "t" => Ok(Part::constant(s("t"))),
            Some(symbol @ (Form::Sym(_) | Form::Generated(_))) => Ok(Part::constant(quote(symbol.clone()))),
            Some(other) => Ok(Part::constant(other.clone())),
        }
    }

    /// One list level: what is not spliced gathers into lists, and the
    /// lists join under `append`.
    fn list(&self, s: Rest, level: i64) -> Processed {
        let (mut rest, mut first, mut pending, mut lists) = (s, vec![], vec![], vec![]);
        // A comma or backquote in a cdr heads the rest of the list: `(a . ,b)'.
        while let Some(item) = rest.items.first() && !same(item, &self.unquote) && !same(item, &self.backquote) {
            let part = self.process(Rest::of(item), level)?;
            if part.kind == Kind::Spliced {
                if lists.is_empty() { first = std::mem::take(&mut pending); }
                if !pending.is_empty() { lists.push(self.listify(std::mem::take(&mut pending), Part::constant(nil()))?); }
                lists.push(part.form);
            } else {
                pending.push(part);
            }
            rest = rest.next();
        }
        if !rest.items.is_empty() || rest.tail.is_some() || !pending.is_empty() {
            let tail = self.process(rest, level)?;
            lists.push(self.listify(pending, tail)?);
        }
        let spliced = lists.last().and_then(head).is_some_and(|first| same(first, &self.splice));
        let mut expression = if lists.len() > 1 || spliced {
            lists.insert(0, self::s("append"));
            l(lists)
        } else {
            lists.pop().unwrap_or_else(nil)
        };
        if !first.is_empty() {
            expression = self.listify(first, Part { kind: Kind::Computed, form: expression })?;
        }
        Ok(Part::of(expression))
    }

    fn process(&self, s: Rest, level: i64) -> Processed {
        match s.items.first() {
            None => self.atom(s.tail, level),
            Some(first) if same(first, &self.unquote) => {
                if level <= 0 { Ok(Part::of(Walk::operand(s, ",")?)) } else { self.delayed(s, level - 1) }
            }
            Some(first) if same(first, &self.splice) => {
                if level <= 0 { Ok(Part { kind: Kind::Spliced, form: Walk::operand(s, ",@")? }) } else { self.delayed(s, level - 1) }
            }
            Some(first) if same(first, &self.backquote) => self.delayed(s, level + 1),
            Some(_) => self.list(s, level),
        }
    }

    /// STRUCTURE at nesting LEVEL.
    pub(crate) fn template(&self, structure: &Form, level: i64) -> Processed {
        self.process(Rest::of(structure), level)
    }
}

/// Whether `expand` rewrites a call headed HEAD: its only gate, so a datum
/// the compiler meets (`Vm::expr_call`) is rewritten exactly when a tree is.
pub(crate) fn rewrites(head: &str) -> bool {
    matches!(head, "`" | "and" | "cl-decf" | "cl-incf" | "cond" | "declare" | "declare-function" | "defface"
        | "dolist" | "dotimes" | "funcall" | "maphash" | "or" | "pop" | "prog1" | "prog2" | "push"
        | "save-current-buffer" | "setf" | "unless" | "when" | "with-current-buffer" | "with-temp-buffer")
}

pub(crate) fn expand(form: &Form) -> Result<Option<Form>> {
    let Form::List(items) = form else { return Ok(None) };
    let Some((Form::Sym(head), args)) = items.split_first() else { return Ok(None) };
    if !rewrites(head) { return Ok(None); }
    let head = head.as_str();
    let expanded = match (head, args) {
        ("defface", [name, spec, doc, ..]) => defface(name, spec, doc),
        ("with-current-buffer", [buffer, body @ ..]) => {
            let mut forms = vec![call("set-buffer", vec![buffer.clone()])];
            forms.extend_from_slice(body);
            save_current_buffer(forms)
        }
        ("save-current-buffer", body) => save_current_buffer(body.to_vec()),
        ("with-temp-buffer", body) => with_temp_buffer(body),
        // subr.el's declare-function tells the byte compiler a function exists.
        ("declare" | "declare-function", _) => nil(),
        ("`", [template]) => Walk { bare: true, ..Walk::standard() }.template(template, 0)
            .map_err(|_| "malformed backquote template".to_string())?.form,
        ("when" | "unless", _) => flow::guard(head, args)?,
        ("and" | "or", _) => flow::and_or(head, args),
        ("cond", _) => flow::cond(args),
        ("prog1" | "prog2", _) => flow::prog(head, args)?,
        ("dotimes" | "dolist", _) => flow::iteration(head, args)?,
        // GNU's byte compiler turns (funcall #'maphash F TABLE) into a direct call.
        ("funcall", [function, rest @ ..]) if rest.len() == 2 && flow::quoted_maphash(function) => {
            call("maphash", rest.to_vec())
        }
        ("maphash", [function, table]) => flow::maphash(function, table),
        ("push", _) => return places::push(args),
        ("pop", _) => return places::pop(args),
        ("setf", _) => return places::setf(args),
        ("cl-incf" | "cl-decf", _) => return places::increment(head, args),
        _ => return Ok(None),
    };
    Ok(Some(expanded))
}

/// cus-face.el:37 records SPEC and DOC so GNU defface leaves this face alone.
fn defface(name: &Form, spec: &Form, doc: &Form) -> Form {
    let saved = temporary();
    binding(saved.clone(), spec.clone(), progn(vec![
        call("put", vec![quote(name.clone()), quote(s("face-defface-spec")), saved.clone()]),
        call("put", vec![quote(name.clone()), quote(s("face-documentation")), doc.clone()]),
        call("#:vm2-defface", vec![quote(name.clone()), saved]),
    ]))
}

/// Both buffer forms restore the special current-buffer slot on exit.
fn save_current_buffer(body: Vec<Form>) -> Form {
    binding(s("#:vm2-current-buffer"), call("current-buffer", vec![]), progn(body))
}

fn with_temp_buffer(body: &[Form]) -> Form {
    let temp = temporary();
    let run = binding(s("font-lock-defaults"), nil(), progn(body.to_vec()));
    let cleanup = call("#:vm2-temp-buffer", vec![temp.clone()]);
    let protected = call("unwind-protect", vec![binding(s("#:vm2-current-buffer"), temp.clone(), run), cleanup]);
    binding(temp, call("#:vm2-temp-buffer", vec![]), protected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_place_reads_the_default_once_and_stores_only_key_value_table() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source(
            "(let ((table (make-hash-table)) order)
               (cl-incf (gethash (progn (push 1 order) 'key)
                                 (progn (push 2 order) table)
                                 (progn (push 3 order) 40))
                        (progn (push 4 order) 2))
               (list (gethash 'key table) order))",
        ).unwrap();
        assert_eq!(value.display().unwrap(), "(42 (4 3 2 1))");
    }

    #[test]
    fn a_bad_cond_clause_signals_only_if_reached() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source("(list (cond (2) bad) (cond (t . ignored) (t 3)))").unwrap();
        assert_eq!(value.display().unwrap(), "(2 nil)");
        assert!(vm.eval_source("(cond (nil) bad)").is_err());
    }

    #[test]
    fn generated_names_are_unique_across_expansions() {
        let form = call("or", vec![Form::Int(1), Form::Int(2)]);
        let first = expand(&form).unwrap().unwrap();
        let second = expand(&form).unwrap().unwrap();
        assert_ne!(
            format!("{first:?}"),
            format!("{second:?}"),
            "separate expansions must not reuse generated identities"
        );
    }

    /// Before `subr.el` defines it, `declare-function` expands to nil, as GNU's macro does.
    #[test]
    fn a_bare_vm_reads_declare_function_as_nil() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source("(declare-function romacs-command-epoch \"prims/completion.rs\" ())").unwrap();
        assert_eq!(value.display().unwrap(), "nil");
    }

    /// Before subr.el, a place of GNU's gv fails the form that reaches it,
    /// not the definition around it: a bare VM defines the function, and
    /// only calling it signals. Its own places still expand.
    #[test]
    fn a_bare_vm_leaves_a_gv_place_to_the_form_that_reaches_it() {
        let mut vm = crate::Vm::new();
        vm.eval_source("(defun romacs-test-push-place (x) (push 1 (alist-get 'a x)))").unwrap();
        assert!(vm.eval_source("(romacs-test-push-place nil)").is_err());
        let value = vm.eval_source("(let ((x (list 1 2))) (push 0 (cdr x)) (setf (car x) 9) x)").unwrap();
        assert_eq!(value.display().unwrap(), "(9 0 2)");
    }

    /// Before backquote.el, `backquote-list*` is not there to call.
    #[test]
    fn a_bare_vm_builds_a_dotted_template_from_conses() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source("(let ((a 1) (b 2) (c 3)) `(,a ,b . ,c))").unwrap();
        assert_eq!(value.display().unwrap(), "(1 2 . 3)");
    }

    #[test]
    fn generated_namespace_is_disjoint_from_all_source_strings() {
        use crate::{Name, Vm};
        let Form::Generated(id) = temporary() else {
            panic!("typed identity required")
        };
        for text in [
            format!("#:vm2-temp-{id}"),
            format!("Generated({id})"),
            format!("\0vm2-temp-{id}"),
            format!("g{id}"),
        ] {
            let source = Form::from_json(serde_json::json!(text)).unwrap();
            assert_ne!(source.name().unwrap(), Name::Generated(id));
            // Escaping makes every character (including # and NUL) reader-producible.
            let escaped = text.chars().flat_map(|ch| ['\\', ch]).collect::<String>();
            let mut vm = Vm::new();
            let (value, _) = vm.read_source_raw(&escaped).unwrap().unwrap();
            let source = vm.source_form(value, 0).unwrap();
            assert_ne!(source.name().unwrap(), Name::Generated(id));
        }
    }

    #[test]
    fn generated_bindings_survive_user_macro_roundtrips() {
        let mut vm = crate::Vm::new();
        vm.eval_source_raw("(defmacro + (a b) (list '- a b))").unwrap();
        let value = vm
            .eval_source_raw("(let ((x (cons 5 nil))) (cl-incf (car x) 2))")
            .unwrap();
        assert_eq!(value.as_integer().unwrap(), 3);
    }

    #[test]
    fn generated_literals_remain_uninterned_in_macro_data() {
        use crate::{Name, Vm};
        let id = generated_id();
        let mut vm = Vm::new();
        let generated = vm.literal(&Form::Generated(id)).unwrap();
        let spelling = vm.display(generated).unwrap();
        assert_ne!(generated, vm.intern(&spelling));
        assert_eq!(
            vm.source_form(generated, 0).unwrap().name().unwrap(),
            Name::Generated(id)
        );
    }

    // Under dynamic scope a Lisp uninterned symbol binds dynamically, but a
    // compiler temporary is no symbol: compiling a form that needs one again
    // and again must not make symbol slots.
    #[test]
    fn dynamic_scope_temporaries_take_no_symbol_slots() {
        let mut vm = crate::Vm::new();
        let run = |vm: &mut crate::Vm| { vm.eval_source("(dotimes (i 50) (eval (list 'or (list 'car-safe i) i) nil))").unwrap(); };
        run(&mut vm);
        let slots = vm.slots.len();
        run(&mut vm);
        assert_eq!(vm.slots.len(), slots);
        assert_eq!(vm.eval_source("(let ((s (make-symbol \"u\"))) (eval (list 'let (list (list s 5)) (list 'symbol-value (list 'quote s))) nil))").unwrap().display().unwrap(), "5");
    }

    #[test]
    fn nested_expansions_preserve_bindings_and_closure_captures() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source_raw("(let ((vm2-temp-0 19)) (+ (or nil (or nil vm2-temp-0)) (prog1 23 (funcall (lambda () vm2-temp-0)))))").unwrap();
        assert_eq!(value.as_integer().unwrap(), 42);
        // JSON symbols need not obey reader syntax; hostile old-prefix names remain ordinary.
        let form = Form::from_json(serde_json::json!([
            "let",
            [["#:vm2-temp-0", 42]],
            ["or", "nil", "#:vm2-temp-0"]
        ]))
        .unwrap();
        let f = vm.compile(&form).unwrap();
        assert_eq!(vm.execute_raw(f).unwrap().as_integer().unwrap(), 42);
    }
}
