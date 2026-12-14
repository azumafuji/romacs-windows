//! Register-VM Lisp compiler: forms and nodes to `Op` sequences, lazy bodies,
//! deferred escapes, condition-case, and lexical/dynamic binding emission.
use crate::ir::{optimize, used_captures};
use crate::{
    Binding, Builder, Form, Function, LocalSpecials, Name, NameMap, Node, Op,
    Result, Value, Vm, closure_key, eval_depth, expand, node, prim,
    threaded,
};
use std::sync::Arc;

mod deferred;
mod lazy;
use deferred::take_deferred_escape_form;

/// Remove unused capture registers from the frame prefix and remap operands.
fn prune_unused_captures(b: &mut Builder, names: Vec<Name>, used: &[bool]) -> Vec<Name> {
    let retained = used.iter().filter(|&&keep| keep).count();
    let removed = names.len() - retained;
    if removed == 0 {
        return names;
    }
    let mut remap = vec![0; names.len()];
    let mut next = 0;
    for (i, &keep) in used.iter().enumerate() {
        remap[i] = next;
        next += usize::from(keep);
    }
    let mut map = |r: usize| {
        if r < remap.len() {
            remap[r]
        } else {
            r - removed
        }
    };
    for op in &mut b.code {
        op.map_registers(&mut map);
    }
    for r in b.sites.iter_mut().flatten() {
        *r = map(*r);
    }
    b.next -= removed;
    names
        .into_iter()
        .zip(used.iter().copied())
        .filter_map(|(name, keep)| keep.then_some(name))
        .collect()
}

struct FinishFn<'a> {
    args: &'a [Form],
    body: &'a [Node<'a>],
    names: Vec<Name>,
    outer: &'a NameMap<Name, Binding>,
    local_specials: &'a LocalSpecials,
    source: Option<closure_key::Source>,
    keep_captures: bool,
    arity: usize,
    required: usize,
    rest: bool,
}

impl Vm {
    /// Compile FORM and return its entry in this VM's function table.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid form, a failed expansion that cannot
    /// be deferred, or exhausted compiler resources.
    pub fn compile(&mut self, form: &Form) -> Result<usize> {
        // REENTRY(compile_node, held): an open compiler builder holds collection
        self.compile_node(Node::F(form))
    }

    pub(crate) fn compile_node(&mut self, node: Node<'_>) -> Result<usize> {
        self.compile_entry(node, &NameMap::default(), LocalSpecials::default()).map(|(id, _)| id)
    }

    fn begin_compile(&mut self) {
        if self.mutator.compile_depth == 0 {
            self.macro_record.expansions = 0;
            if let Some(names) = &mut self.mutator.expanded_symbols {
                names.clear();
            }
        }
        self.mutator.compile_depth += 1;
    }

    pub(crate) fn compile_entry(
        &mut self, node: Node<'_>, outer: &NameMap<Name, Binding>, mut specials: LocalSpecials,
    ) -> Result<(usize, Vec<Name>)> {
        if self.mutator.compile_depth == 0 {
            self.mutator.pending_specials.clear();
        }
        self.begin_compile();
        if std::mem::take(&mut self.mutator.seed_file_specials) {
            specials.union(&self.mutator.file_specials);
        }
        self.mutator.loader_order_request = true;
        let scope = self.open_request_scope();
        let result = self.function(&[], &[node], outer, &specials);
        self.close_scope(scope);
        self.mutator.compile_depth -= 1;
        if self.mutator.compile_depth == 0 {
            self.mutator.pending_specials.clear();
        }
        result
    }

    /// Compile one function. Its builder keeps constants in untraced Rust
    /// storage while macro expansion runs Lisp, so it holds collection.
    pub(crate) fn function(
        &mut self,
        args: &[Form],
        body: &[Node<'_>],
        outer: &NameMap<Name, Binding>,
        local_specials: &LocalSpecials,
    ) -> Result<(usize, Vec<Name>)> {
        self.mutator.gc_holds += 1;
        let scope = self.open_function_scope();
        let result = self.build_function(args, body, outer, local_specials);
        self.close_scope(scope);
        self.mutator.gc_holds -= 1;
        result
    }

    fn bind_lambda_params(&mut self, b: &mut Builder, parameters: Vec<Name>) -> Result<usize> {
        let mut dynamic = 0;
        for name in parameters {
            name.check_parameter()?;
            let reg = b.reg();
            // Deliberately does NOT consult `b.local_specials`, unlike `let`.
            // GNU's `funcall_lambda` (`src/eval.c:3433`) binds arguments by
            // consing onto `lexenv` whenever `lexenv` is non-nil and never
            // checks a local-special marker, while `Flet`/`FletX` do check
            // `declared_special` and the interpreter environment. So a
            // one-argument `(defvar x)` reaches a later `let` but never a
            // lambda parameter. Verified on live GNU 32.0.50 interpreted with
            // `lexical-binding: t`: the parameter form signals `void-variable`
            // while the `let` form answers 18.
            if self.binds_dynamically(b, &name, false) {
                let slot = self.name_slot(&name);
                b.emit(Op::Bind(slot, reg));
                dynamic += 1;
            } else {
                b.env.insert(name, Binding { reg, cell: true, late: false, shadow: None });
                b.emit(Op::Cell(reg));
            }
        }
        Ok(dynamic)
    }

    fn finish_function(&mut self, mut b: Builder, meta: FinishFn<'_>) -> Result<(usize, Vec<Name>)> {
        let FinishFn { args, body, names, outer, local_specials, source, keep_captures, arity, required, rest } = meta;
        let macros = self.function_record();
        let late = self.late_record().into_boxed_slice();
        // A forced body already has its source and fixed capture layout.
        let live = !self.mutator.compiling_unit && (!macros.is_empty() || !late.is_empty());
        let retained = if live && !self.mutator.lazy_regime && !b.loader_order {
            Some(Arc::new(self.lambda_source(args, body, &names, outer, local_specials)?))
        } else {
            None
        };
        let keep_captures = keep_captures || retained.is_some();
        let mutations = self.classify_bindings(&mut b);
        // Nested sites already include their transitive free variables.
        let used = used_captures(&mut b, names.len(), keep_captures);
        let capture_mutations = mutations[..names.len()]
            .iter()
            .zip(&used)
            .filter_map(|(&mutated, &keep)| keep.then_some(mutated || keep_captures))
            .collect();
        let names = prune_unused_captures(&mut b, names, &used);
        let environment = self.capture_layout(&names, outer, local_specials, Some(&b.code));
        let kept = self.kept_specials(local_specials);
        let key = source.map(|source| {
            closure_key::of_source(self, &closure_key::Context { dynamic: self.mutator.dynamic_scope, names: &names, specials: &kept }, &source)
        });
        let id = self.install_code(Function {
            capture_mutations, environment: Some(environment),
            code: optimize(b.code, &b.sites, b.next), regs: b.next,
            captures: names.len(), arity, required, rest, sites: b.sites,
            source: retained, late, current: None,
            lazy: None, pending: None, dynamic: Some(self.mutator.dynamic_scope),
            params: Some(args.to_vec()), key, macros, artifact: false,
        });
        Ok((id, names))
    }

    fn build_function(
        &mut self,
        args: &[Form],
        body: &[Node<'_>],
        outer: &NameMap<Name, Binding>,
        local_specials: &LocalSpecials,
    ) -> Result<(usize, Vec<Name>)> {
        let keep_captures = std::mem::take(&mut self.mutator.keep_captures);
        let key_extra = std::mem::take(&mut self.mutator.closure_key_extra);
        // Before the body compiles: its macros may edit the datum in place.
        let source = closure_key::Source::of(self, args, body, &key_extra);
        let mut b = Builder {
            code: vec![], next: 0, env: NameMap::default(), sites: vec![],
            local_specials: local_specials.clone(),
            loader_order: std::mem::take(&mut self.mutator.loader_order_request),
            file_level: std::mem::take(&mut self.mutator.file_level_request),
        };
        // Stable order is essential: HashMap iteration order is not a closure ABI.
        let mut names: Vec<_> = outer.keys().cloned().collect();
        if keep_captures && self.mutator.lazy_regime { names.sort_by_key(|name| outer[name].reg); } else { names.sort(); }
        for name in &names {
            let reg = b.reg();
            b.env.insert(name.clone(), Binding { reg, ..outer[name] });
        }
        let mut parameters = Vec::with_capacity(args.len());
        let (arity, required, rest) = crate::ir::lambda_parameters(args, |name| {
            parameters.push(name);
            Ok(())
        })?;
        let dynamic = self.bind_lambda_params(&mut b, parameters)?;
        // BODY holds the executable forms, its metadata already parsed
        // (`closure'). Leading `declare' forms run nothing: do not invoke a
        // user-defined `declare' macro for them.
        let mut code = body;
        while code.first().is_some_and(|&node| self.node_list_head_is(node, "declare")) {
            code = &code[1..];
        }
        let deferred = self.deferred_escapes;
        let r = self.progn_nodes(&mut b, code)?;
        // An escape deferred while this body compiled belongs to the
        // evaluation that compiled it. A reach it passed over has not taken
        // it, so the body's end does, inside that same evaluation; every
        // later run finds it gone (`expansion_failed`).
        for id in deferred + 1..=self.deferred_escapes {
            self.expr_now(&mut b, &take_deferred_escape_form(id))?;
        }
        if dynamic != 0 { b.emit(Op::Unbind(dynamic)); }
        b.emit(Op::Return(r));
        let meta = FinishFn {
            args, body, names, outer, local_specials, source, keep_captures,
            arity, required, rest,
        };
        self.finish_function(b, meta)
    }

    pub(crate) fn progn(&mut self, b: &mut Builder, forms: &[Form]) -> Result<usize> {
        let mut out = b.reg();
        b.emit(Op::Const(out, Value::NIL));
        for f in forms {
            out = self.expr(b, f)?;
        }
        Ok(out)
    }

    pub(crate) fn lookup(&mut self, b: &mut Builder, name: &str) -> usize {
        let r = b.reg();
        if let Some(&v) = b.env.get(&Name::Source(name.to_owned())) {
            self.read_binding(b, &Name::Source(name.to_owned()), v, r);
        } else {
            let s = self.slot(name);
            b.emit(Op::Global(r, s));
        }
        r
    }

    pub(crate) fn lambda(&mut self, b: &mut Builder, args: &[Form], body: &[Node<'_>]) -> Result<usize> {
        // A lambda inside another's body that sees no lexical binding, as
        // `with-eval-after-load' wraps a `defun', compiles at its first
        // call: GNU's interpreter decides whether each `let' binds
        // dynamically when it runs, after the files loaded since have
        // declared their variables special (VM2-LATE-SPECIAL1).
        if self.mutator.lazy_regime || ((self.mutator.lambda_depth > 0 || self.mutator.evaluating) && b.env.is_empty()) {
            return self.lazy_lambda(b, args, body, false);
        }
        self.mutator.lambda_depth += 1;
        let compiled = self.function(args, body, &b.env, &b.local_specials);
        self.mutator.lambda_depth -= 1;
        let (id, names) = match compiled {
            Ok(function) => function,
            // Loading a function must not execute its body. Keep the owner's
            // constant-binding rejection at call time, without aborting all
            // later declarations in an otherwise valid GNU source file.
            Err(error) if self.source_load_active() && error.contains("constant") => {
                return self.lazy_lambda(b, args, body, true);
            }
            Err(error) => return Err(error),
        };
        Ok(b.emit_closure(id, &names))
    }

    /// A `defmacro` BODY's executable forms: byte-run.el's `defmacro` keeps
    /// its docstring out of the body, as `function` would.
    pub(crate) fn macro_body<'a>(&self, body: &'a [Form]) -> &'a [Form] {
        if body.len() > 1 && self.form_is_string(&body[0]) { &body[1..] } else { body }
    }

    pub(crate) fn expr(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        // GNU macro output can be much deeper than the reader's source
        // nesting. Protect recursive Rust compilation independently of the
        // Lisp evaluation budget (syntax traversal is not a Lisp call).
        if !eval_depth::native_stack_room() {
            return Err("native stack exhausted while compiling Lisp".into());
        }
        self.expr_inner(b, f)
    }

    fn expr_inner(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        // A deferred call reached: its expansion signals here. If the
        // head is still void, only the failing call compiles (`late_call`).
        if std::mem::take(&mut self.mutator.strict_root) {
            let head = match f {
                Form::List(items) => items.first().and_then(|item| item.name().ok()).map(|name| self.name_slot(&name)),
                _ => None,
            };
            let saved = std::mem::replace(&mut self.mutator.reached_head, head);
            let result = self.expr_now(b, f);
            self.mutator.reached_head = saved;
            return result;
        }
        if self.mutator.evaluating && self.mutator.defer_expansion_errors {
            return self.expr_evaluated(b, f);
        }
        if !self.mutator.defer_expansion_errors || !matches!(f, Form::List(a) if !a.is_empty()) {
            return self.expr_now(b, f);
        }
        let (code, next, sites) = (b.code.len(), b.next, b.sites.len());
        let (env, local_specials) = (b.env.clone(), b.local_specials.clone());
        let (result, quit) = self.quit_watched(|vm| vm.expr_now(b, f));
        match result {
            Ok(r) => Ok(r),
            // A throw to a catch around the compilation is no failure of
            // this form: it leaves now, as GNU's eager expansion's would.
            Err(error) if matches!(self.mutator.propagated_escape, Some(threaded::Escape::Throw(..))) => Err(error),
            Err(_) => {
                // GNU expands this form only when evaluation reaches it, and
                // signals then (eval.c eval_sub). Discard the partial code and
                // compile the escape, or a reach-time expansion, instead.
                b.code.truncate(code);
                b.next = next;
                b.sites.truncate(sites);
                b.env = env;
                b.local_specials = local_specials;
                self.expansion_failed(b, f, quit)
            }
        }
    }

    /// F compiled for `eval`, which GNU interprets. A macro call expands
    /// now, before anything is emitted for it, and compiles its expansion;
    /// an expansion that escapes defers the call to its reach, which runs
    /// the macro again there. The expansion runs alone (`expanding_alone`),
    /// as nothing of the form around it has run yet. A call whose function
    /// is not yet defined defers too: a form evaluated before it may define
    /// it, even as a macro. Every other form compiles as it is, its own
    /// forms in turn.
    fn expr_evaluated(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        let Form::List(items) = f else { return self.expr_now(b, f) };
        let Some(head) = items.first() else { return self.expr_now(b, f) };
        if !matches!(head, Form::Sym(name) if !name.starts_with("#:")) && !matches!(head, Form::Generated(_)) {
            return self.expr_now(b, f);
        }
        if let Some(body) = self.native_save_match_data(f) {
            return self.save_match_data(b, body);
        }
        if self.head_slot(head).is_none_or(|slot| self.function_void(slot)) {
            let slot = self.name_slot(&head.name()?);
            self.record_late(slot);
            return self.reach_thunk(b, Node::F(f));
        }
        // REENTRY(expand_macro, held): an open compiler builder holds collection
        let (expanded, quit) = self.quit_watched(|vm| vm.expanding_alone(|vm| vm.expand_macro(f)));
        match expanded {
            Ok(Some(expansion)) => self.expr(b, &expansion),
            Ok(None) => self.expr_unexpanded(b, f),
            Err(_) => self.expansion_failed(b, f, quit),
        }
    }

    /// RUN with a `Boundary` innermost on the handler stack: no handler or
    /// catch around the compilation sees what it signals or throws.
    pub(crate) fn expanding_alone<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let mark = self.mutator.signal_handlers.len();
        self.mutator.signal_handlers.push(threaded::SignalHandler::Boundary);
        let result = run(self);
        self.mutator.signal_handlers.truncate(mark);
        result
    }

    /// RUN's result, and whether it failed with a quit from C-g still
    /// unwinding out of it (`quit_unwinding`), which then still unwinds.
    pub(crate) fn quit_watched<T>(&mut self, run: impl FnOnce(&mut Self) -> Result<T>) -> (Result<T>, bool) {
        let saved = std::mem::replace(&mut self.mutator.quit_unwinding, false);
        let result = run(self);
        let quit = result.is_err() && self.mutator.quit_unwinding;
        self.mutator.quit_unwinding = saved || quit;
        (result, quit)
    }

    /// A call of a closure, made here, whose body is F, compiled when the
    /// call is reached (GNU expands F then, eval.c `eval_sub`).
    pub(super) fn reach_thunk(&mut self, b: &mut Builder, f: Node<'_>) -> Result<usize> {
        let thunk = self.lazy_lambda(b, &[], &[f], true)?;
        let r = b.reg();
        b.emit(Op::Call(r, thunk, b.next, 0));
        Ok(r)
    }

    /// The special form HEAD's function names through a chain of symbol
    /// aliases (GNU `indirect_function`), if it ends at one.
    pub(crate) fn special_form_alias(&self, head: &str) -> Option<String> {
        self.special_form_alias_at(*self.names.get(head)?)
    }

    pub(crate) fn special_form_alias_at(&self, mut slot: usize) -> Option<String> {
        for _ in 0..self.slots.len() {
            let function = self.slots[slot].function;
            if let Some(name) = prim::name(function) {
                return prim::prims::special_forms::special_form_min(name).map(|_| name.to_owned());
            }
            slot = function.index_if(7)?.checked_sub(1)?;
            // By identity: a symbol of another obarray may share the spelling.
            let name = &self.symbol_names[slot];
            if self.names.get(name) == Some(&slot) && prim::prims::special_forms::special_form_min(name).is_some() {
                return Some(name.clone());
            }
        }
        None
    }

    /// Whether SLOT has no function: its cell was never set, or
    /// `fmakunbound' or `(fset F nil)' emptied it (GNU's void cell is nil).
    pub(crate) fn function_void(&self, slot: usize) -> bool {
        matches!(self.slots[slot].function, Value::UNBOUND | Value::NIL)
    }

    /// SLOT's cell read when reached: a void one takes the call at once, with
    /// no arguments, so its (void-function HEAD) comes before any argument
    /// runs. The caller compiles the call and points the jump returned past it.
    pub(crate) fn void_cell_guard(&mut self, b: &mut Builder, slot: usize) -> usize {
        let symbol = b.reg();
        b.emit(Op::Const(symbol, Value::reference(slot + 1, 7)));
        let cell = b.reg();
        let reader = self.slot("symbol-function");
        b.emit(Op::Sealed(cell, reader, symbol, 1));
        let void = b.emit(Op::Unless(cell, 0));
        let bound = b.emit(Op::Jump(0));
        b.code[void] = Op::Unless(cell, b.code.len());
        let r = b.reg();
        b.emit(Op::Direct(r, slot, b.next, 0));
        let after = b.emit(Op::Jump(0));
        b.code[bound] = Op::Jump(b.code.len());
        after
    }

    /// The slot of a call's head: by name, or for a symbol no name reaches
    /// (uninterned, or of another obarray) by its identity.
    pub(crate) fn head_slot(&self, head: &Form) -> Option<usize> {
        match head {
            Form::Sym(name) => self.names.get(name).copied(),
            Form::Generated(id) => self.slots.generated_slot(*id),
            _ => None,
        }
    }

    pub(crate) fn expr_now(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        if let Some(body) = self.native_save_match_data(f) {
            return self.save_match_data(b, body);
        }
        // REENTRY(expand_macro, held): an open compiler builder holds collection
        if let Some(expanded) = self.expand_macro(f)? {
            return self.expr(b, &expanded);
        }
        self.expr_unexpanded(b, f)
    }

    /// GNU `eval_sub` checks the argument list before the head, so a
    /// one-element dotted form is (wrong-type-argument listp TAIL); with
    /// more elements a non-symbol head is invalid, and a function call
    /// signals on the final atom when it walks its arguments.
    fn compile_dotted(&mut self, b: &mut Builder, items: &[Form], tail: &Form) -> Result<usize> {
        let quote = |f: Form| Form::List(vec![Form::Sym("quote".into()), f]);
        // A function object (closure, subr) is a function head too.
        let lambda = matches!(&items[0], Form::List(l) if matches!(l.first(), Some(Form::Sym(s)) if s == "lambda"))
            || matches!(&items[0], Form::Object(object) if object.value(self).is_ok_and(|v| matches!(v.tag(), 4 | 6)));
        let (condition, data) = if items.len() == 1 || matches!(items[0], Form::Sym(_) | Form::Generated(_)) || lambda {
            ("wrong-type-argument", vec![Form::Sym("listp".into()), tail.clone()])
        } else {
            ("invalid-function", vec![items[0].clone()])
        };
        let signal = Form::List(vec![
            Form::Sym("signal".into()),
            quote(Form::Sym(condition.into())),
            quote(Form::List(data)),
        ]);
        self.expr(b, &signal)
    }

    /// GNU `eval_sub` (src/eval.c) passes a non-symbol head through `function`:
    /// a lambda becomes a closure applied to the evaluated arguments; a
    /// function object applies directly; any other head signals
    /// `(invalid-function HEAD)` before an argument is evaluated.
    fn compile_non_symbol_head(&mut self, b: &mut Builder, a: &[Form]) -> Result<usize> {
        match &a[0] {
            Form::List(l) if matches!(l.first(), Some(Form::Sym(s)) if s == "lambda") => {
                let function = Form::List(vec![Form::Sym("function".into()), a[0].clone()]);
                let mut call = vec![Form::Sym("funcall".into()), function];
                call.extend(a[1..].iter().cloned());
                self.expr(b, &Form::List(call))
            }
            Form::Object(object) if object.value(self).is_ok_and(|v| matches!(v.tag(), 4 | 6)) => {
                let mut call = vec![Form::Sym("funcall".into()), a[0].clone()];
                call.extend(a[1..].iter().cloned());
                self.expr(b, &Form::List(call))
            }
            head => {
                let quote = |f: Form| Form::List(vec![Form::Sym("quote".into()), f]);
                let signal = Form::List(vec![
                    Form::Sym("signal".into()),
                    quote(Form::Sym("invalid-function".into())),
                    quote(Form::List(vec![head.clone()])),
                ]);
                self.expr(b, &signal)
            }
        }
    }

    /// F, no call of a Lisp macro, compiled.
    pub(crate) fn expr_unexpanded(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        if let Some(expanded) = expand::expand(f)? {
            return self.expr(b, &expanded);
        }
        let emit_const = |b: &mut Builder, value: Value| {
            let r = b.reg();
            b.emit(Op::Const(r, value));
            Ok(r)
        };
        match f {
            Form::Dotted(items, tail) => self.compile_dotted(b, items, tail),
            Form::Float(_) | Form::String(_) | Form::Bytes(_) | Form::Vector(_) => {
                let value = self.literal(f)?;
                emit_const(b, value)
            }
            Form::Int(n) => emit_const(b, Value::integer(*n)?),
            // GNU eval_sub: an object that is neither a symbol nor a cons
            // evaluates to itself; one with position asks the flag as it runs.
            Form::Object(object) => {
                let value = object.value(self)?;
                if let Some(form) = self.positioned_form(value)? { return self.expr(b, &form); }
                emit_const(b, value)
            }
            Form::Sym(s) if s == "nil" || s == "t" => emit_const(b, if s == "nil" { Value::NIL } else { Value::TRUE }),
            Form::Sym(s) if s.starts_with(':') => {
                let value = self.intern(s);
                emit_const(b, value)
            }
            Form::Sym(s) => Ok(self.lookup(b, s)),
            Form::Generated(id) => {
                let r = b.reg();
                if let Some(&binding) = b.env.get(&Name::Generated(*id)) {
                    self.read_binding(b, &Name::Generated(*id), binding, r);
                } else {
                    let symbol = self.generated_symbol(*id);
                    b.emit(Op::Global(r, symbol.index(7)? - 1));
                }
                Ok(r)
            }
            Form::List(a) if a.is_empty() => emit_const(b, Value::NIL),
            Form::List(a) => {
                if !matches!(&a[0], Form::Sym(_) | Form::Generated(_)) {
                    return self.compile_non_symbol_head(b, a);
                }
                let items: Vec<node::Node<'_>> = a.iter().map(node::Node::F).collect();
                self.expr_call(b, node::Node::F(f), &items)
            }
        }
    }

    pub(crate) fn condition_case(&mut self, b: &mut Builder, rest: &[Form]) -> Result<usize> {
        // Macro-generated handler variables carry identity, not an interned name.
        let variable = rest[0].name()?;
        if variable.source() == Some("t") {
            return Err("cannot bind a constant".into());
        }
        let mut clauses = Vec::new();
        let mut success = None;
        for clause in &rest[2..] {
            let clause = clause.list()?;
            // internal_lisp_condition_case ignores a nil handler.
            if clause.is_empty() {
                continue;
            }
            if matches!(&clause[0], Form::Sym(name) if name == ":success") {
                success.get_or_insert(clause);
            } else {
                let conditions = self.literal(&clause[0])?;
                clauses.push((clause, conditions));
            }
        }
        let dest = b.reg();
        let payload = b.reg();
        let mut handlers = Vec::new();
        for (_, conditions) in clauses.iter().rev() {
            handlers.push(b.emit(Op::Condition(payload, *conditions, 0)));
        }
        let value = self.expr(b, &rest[1])?;
        b.emit(Op::Move(dest, value));
        b.emit(Op::PopHandlers(clauses.len()));
        if let Some(clause) = success {
            b.emit(Op::Move(payload, value));
            self.condition_arm(b, &variable, payload, &clause[1..], dest)?;
        }
        let mut ends = vec![b.emit(Op::Jump(0))];
        for ((clause, conditions), handler) in clauses.into_iter().zip(handlers.into_iter().rev()) {
            b.code[handler] = Op::Condition(payload, conditions, b.code.len());
            // All clauses belong to one dynamic scope; the unwinder removes its
            // siblings before entering this arm, not just the matching clause.
            self.condition_arm(b, &variable, payload, &clause[1..], dest)?;
            ends.push(b.emit(Op::Jump(0)));
        }
        let end = b.code.len();
        for jump in ends {
            b.code[jump] = Op::Jump(end);
        }
        Ok(dest)
    }

    fn condition_arm(
        &mut self,
        b: &mut Builder,
        variable: &Name,
        payload: usize,
        body: &[Form],
        dest: usize,
    ) -> Result<()> {
        let saved = b.env.clone();
        let dynamic = if variable.source() == Some("nil") {
            0
        } else {
            let reg = b.reg();
            b.emit(Op::Move(reg, payload));
            let cell = !self.binds_dynamically(b, variable, false);
            if cell {
                b.emit(Op::Cell(reg));
            }
            self.bind(
                b,
                &(variable.clone(), Binding { reg, cell, late: false, shadow: None }),
            )
        };
        let result = self.progn(b, body)?;
        b.emit(Op::Move(dest, result));
        if dynamic != 0 {
            b.emit(Op::Unbind(dynamic));
        }
        b.env = saved;
        Ok(())
    }

    /// Whether a binding of NAME is dynamic: every binding of a symbol
    /// under dynamic scope, an uninterned one's too, as GNU's specbind binds
    /// the symbol object; otherwise a special variable's, B's local specials
    /// counting when LOCAL. A compiler temporary is no Lisp symbol, so it
    /// stays a local and never takes a symbol slot.
    pub(crate) fn binds_dynamically(&self, b: &Builder, name: &Name, local: bool) -> bool {
        match name {
            Name::Generated(id) => self.mutator.dynamic_scope && self.slots.generated_slot(*id).is_some(),
            Name::Source(n) => self.mutator.dynamic_scope || self.special_name(n) || self.mutator.pending_specials.contains(n.as_str())
                || (local && b.local_specials.contains(n.as_str())),
        }
    }

    /// The symbol slot of NAME.
    pub(crate) fn name_slot(&mut self, name: &Name) -> usize {
        match name {
            Name::Source(source) => self.slot(source),
            Name::Generated(id) => self.generated_symbol(*id).index(7).expect("a generated symbol") - 1,
        }
    }

    /// Bind NAME as BINDING says, in B's environment: 1 when the binding
    /// is a static dynamic one (`Op::Bind`), else 0.  A late binding stays
    /// late whatever the forms compiled since declared (its cleanup is
    /// `Op::UnbindLate`), and keeps the lexical binding of NAME it hides.
    pub(crate) fn bind(&mut self, b: &mut Builder, (name, binding): &(Name, Binding)) -> usize {
        if binding.late {
            let slot = self.name_slot(name);
            b.emit(Op::BindLate(slot, binding.reg));
            let shadow = b.env.get(name).copied().map(|outer| {
                let id = expand::generated_id();
                b.env.insert(Name::Generated(id), outer);
                id
            });
            b.env.insert(name.clone(), Binding { shadow, ..*binding });
            0
        } else if self.binds_dynamically(b, name, true) {
            let slot = self.name_slot(name);
            b.emit(Op::Bind(slot, binding.reg));
            1
        } else {
            b.env.insert(name.clone(), *binding);
            0
        }
    }

    /// Read binding V of the variable NAME into R.  A late one that hides
    /// another (`Binding::shadow`) reads that while it is dynamic.
    pub(crate) fn read_binding(&mut self, b: &mut Builder, name: &Name, v: Binding, r: usize) {
        if !v.late {
            b.emit(if v.cell { Op::ReadCell(r, v.reg) } else { Op::Move(r, v.reg) });
            return;
        }
        let slot = self.name_slot(name);
        if let Some(outer) = v.shadow.and_then(|id| b.env.get(&Name::Generated(id)).copied()) {
            let flag = b.reg();
            b.emit(Op::LateForwarded(flag, v.reg));
            let lexical = b.emit(Op::Unless(flag, 0));
            self.read_binding(b, name, outer, r);
            let end = b.emit(Op::Jump(0));
            b.code[lexical] = Op::Unless(flag, b.code.len());
            b.emit(Op::ReadLate(r, v.reg, slot));
            b.code[end] = Op::Jump(b.code.len());
        } else {
            b.emit(Op::ReadLate(r, v.reg, slot));
        }
    }

    /// Set binding V of the variable NAME to register VALUE, as
    /// `read_binding` reads it.
    pub(crate) fn write_binding(&mut self, b: &mut Builder, name: &Name, v: Binding, value: usize) {
        if !v.late {
            b.emit(if v.cell { Op::WriteCell(v.reg, value) } else { Op::Move(v.reg, value) });
            return;
        }
        let slot = self.name_slot(name);
        if let Some(outer) = v.shadow.and_then(|id| b.env.get(&Name::Generated(id)).copied()) {
            let flag = b.reg();
            b.emit(Op::LateForwarded(flag, v.reg));
            let lexical = b.emit(Op::Unless(flag, 0));
            self.write_binding(b, name, outer, value);
            let end = b.emit(Op::Jump(0));
            b.code[lexical] = Op::Unless(flag, b.code.len());
            b.emit(Op::WriteLate(v.reg, value, slot));
            b.code[end] = Op::Jump(b.code.len());
        } else {
            b.emit(Op::WriteLate(v.reg, value, slot));
        }
    }
}

#[cfg(test)]
mod capture_tests;
