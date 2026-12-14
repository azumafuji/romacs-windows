//! Creation and first-call compilation of unexpanded function bodies.
use crate::{Builder, Form, Function, LazyBody, Name, Node, Result, Vm, closure_key, lambda_arity, macro_record};
use crate::ir::LazyOrigin;
use std::sync::Arc;

impl Vm {
    /// R215: a closure over an UNEXPANDED body, compiled at its first call.
    /// It captures every visible lexical binding, since free variables are unknown
    /// until expansion. Each capture is reported as mutated, so no binding
    /// it can see is ever unboxed out from under the later compilation.
    pub(crate) fn lazy_lambda(&mut self, b: &mut Builder, args: &[Form], body: &[Node<'_>], deferred: bool) -> Result<usize> {
        let key_extra = std::mem::take(&mut self.mutator.closure_key_extra);
        let (arity, required, rest) = lambda_arity(args)?;
        let mut names: Vec<Name> = b.env.keys().cloned().collect();
        names.sort();
        let mut lazy = self.lambda_source(args, body, &names, &b.env, &b.local_specials)?;
        if deferred {
            lazy.origin = if b.file_level { LazyOrigin::FileForm } else { LazyOrigin::Deferred };
        }
        let macros = self.lazy_record();
        let environment = self.capture_layout(&names, &b.env, &b.local_specials, None);
        let kept = self.kept_specials(&b.local_specials);
        let key = closure_key::of_nodes(self, &closure_key::Context { dynamic: self.mutator.dynamic_scope, names: &names, specials: &kept }, args, body, &key_extra);
        let id = self.install_code(Function {
            capture_mutations: vec![true; names.len()],
            code: vec![],
            regs: names.len() + arity + usize::from(rest),
            captures: names.len(),
            arity, required, rest,
            sites: vec![],
            dynamic: Some(self.mutator.dynamic_scope),
            environment: Some(environment),
            lazy: Some(Arc::new(lazy)), source: None, late: Box::default(), current: None,
            pending: None,
            params: Some(args.to_vec()),
            key, macros, artifact: false,
        });
        Ok(b.emit_closure(id, &names))
    }

    /// Compile in place, preserving the ID and capture layout. The builder
    /// holds collection during expansion. A failed expansion stays lazy.
    pub(crate) fn force_lazy(&mut self, id: usize) -> Result<()> {
        let Some(original) = self.functions.get(id).and_then(|f| f.lazy.clone()) else {
            return Ok(());
        };
        let lazy = original.source_binders(&self.slots);
        let (compiled, names) = self.compile_lazy_body(&lazy)?;
        if names != lazy.names {
            return Err("lazy body changed its capture layout".into());
        }
        let mut function = self.take_compiled_function(compiled);
        // Expansion can reenter this very function and finish it first.
        if !self.functions[id].lazy.as_ref().is_some_and(|body| Arc::ptr_eq(body, &original)) {
            return Ok(());
        }
        function.capture_mutations = vec![true; names.len()];
        // The closure stays the one its key named before its first call.
        function.key = self.functions[id].key;
        let live = !function.macros.is_empty() || !function.late.is_empty();
        function.source = (live && !self.mutator.compiling_unit).then_some(lazy);
        function.macros = macro_record::union(&self.functions[id].macros, &function.macros);
        self.functions.set(id, Arc::new(function));
        Ok(())
    }

    /// Install the source's compilation environment only around this request.
    fn compile_lazy_body(&mut self, lazy: &LazyBody) -> Result<(usize, Vec<Name>)> {
        // A body `eval' compiles keeps each quoted object itself, as GNU's
        // interpreter evaluates the very structure it was handed.
        let body = if lazy.evaluated { self.eval_datum_form(lazy.body)? } else { self.expansion_form(lazy.body, 0)? };
        let body = match body {
            Form::List(forms) => forms,
            Form::Sym(nil) if nil == "nil" => vec![],
            _ => return Err("invalid lazy body".into()),
        };
        let outer = lazy.outer();
        let saved_regime = std::mem::replace(&mut self.mutator.lazy_regime, true);
        let saved_defer = std::mem::replace(&mut self.mutator.defer_expansion_errors, true);
        let saved_strict = std::mem::replace(&mut self.mutator.strict_root, lazy.origin.deferred());
        let saved_scope = std::mem::replace(&mut self.mutator.dynamic_scope, lazy.dynamic_scope);
        let saved_pending = std::mem::replace(&mut self.mutator.pending_specials, lazy.pending_specials.clone());
        let saved_evaluating = std::mem::replace(&mut self.mutator.evaluating, lazy.evaluated);
        let saved_interpreting = std::mem::replace(&mut self.mutator.interpreting_source, lazy.interpreting);
        self.begin_compile();
        self.mutator.keep_captures = true;
        let scope = self.open_detached_scope();
        // A deferred form is evaluated at its reach, as GNU's interpreter
        // evaluates it: an unbound head is named before the arguments run.
        self.mutator.loader_order_request = lazy.origin.deferred();
        self.mutator.file_level_request = lazy.origin.file_level();
        // REENTRY(compile_lazy_request, held): an open compiler builder holds collection
        let result = self.compile_lazy_request(&lazy.args, &crate::node::form_nodes(&body), &outer, &lazy.local_specials);
        self.close_scope(scope);
        self.mutator.keep_captures = false;
        self.mutator.compile_depth -= 1;
        self.mutator.lazy_regime = saved_regime;
        self.mutator.defer_expansion_errors = saved_defer;
        self.mutator.strict_root = saved_strict;
        self.mutator.dynamic_scope = saved_scope;
        self.mutator.pending_specials = saved_pending;
        self.mutator.interpreting_source = saved_interpreting;
        self.mutator.evaluating = saved_evaluating;
        result
    }
}
