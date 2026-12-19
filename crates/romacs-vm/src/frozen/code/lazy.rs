//! A lazy body in a frozen code graph. Decode names and flags first and
//! resolve references only after the graph has storage in the receiving VM.
use super::{
    Arc, Bytes, CodeRefs, CodeWalk, Form, GeneratedName, LazyBody, Name, NameSet, Out, Placed, Ref, Result, Symbols, Vm,
    NAME_ANONYMOUS, NAME_SOURCE, NAME_SYMBOL, function_codec,
};
use crate::ir::LazyOrigin;

/// A lazy body as decoded, its references unresolved.
pub(super) struct LazyParts {
    body: Ref,
    args: Vec<Form>,
    args_objects: Vec<Ref>,
    params_objects: Vec<Ref>,
    names: Vec<Name>,
    cells: Vec<bool>,
    lates: Vec<bool>,
    shadows: Vec<Option<GeneratedName>>,
    local_specials: NameSet<String>,
    pending_specials: NameSet<String>,
    dynamic_scope: bool,
    origin: LazyOrigin,
    evaluated: bool,
    interpreting: bool,
}

impl LazyParts {
    pub(super) fn matches_captures(&self, count: usize) -> bool {
        [self.names.len(), self.cells.len(), self.lates.len(), self.shadows.len()].iter().all(|&n| n == count)
    }
}

impl CodeWalk<'_> {
    pub(super) fn write_lazy(&mut self, out: &mut Out, lazy: &LazyBody) -> Result<()> {
        let body = self.value(lazy.body)?;
        function_codec::write_ref(out, body);
        out.n(lazy.args.len());
        for form in &lazy.args { function_codec::write_form(self, out, form)?; }
        out.n(lazy.names.len());
        for name in &lazy.names { self.write_name(out, name); }
        for flags in [&lazy.cells, &lazy.lates] {
            out.n(flags.len());
            for &b in flags { out.byte(u8::from(b)); }
        }
        out.n(lazy.shadows.len());
        for shadow in &lazy.shadows {
            match shadow { None => out.byte(0xff), Some(id) => self.write_generated(out, *id) }
        }
        for mut sorted in [lazy.local_specials.iter().collect::<Vec<&String>>(), lazy.pending_specials.iter().collect()] {
            sorted.sort();
            out.n(sorted.len());
            for name in sorted { let d = self.name(name); out.n(d); }
        }
        let flags = [lazy.dynamic_scope, lazy.origin.deferred(), lazy.evaluated, lazy.origin.file_level(), lazy.interpreting];
        out.byte(flags.iter().enumerate().fold(0, |acc, (i, &b)| acc | (u8::from(b) << i)));
        Ok(())
    }
}

impl Vm {
    pub(super) fn read_lazy(&self, r: &mut Bytes, table: Symbols, anonymous: &[GeneratedName], params_objects: Vec<Ref>)
        -> Result<LazyParts>
    {
        let body = function_codec::read_ref(r)?;
        let mut args_objects = vec![];
        let args = function_codec::read_forms(r, table, self, &mut args_objects)?;
        let name = |kind, r: &mut Bytes| -> Result<Name> {
            match kind {
                NAME_SOURCE => table.source(r.n()?, &self.symbol_names).map(Name::Source),
                NAME_SYMBOL => table.generated(r.n()?, &self.slots).map(Name::Generated),
                NAME_ANONYMOUS => anonymous.get(r.n()?).copied().map(Name::Generated),
                _ => None,
            }.ok_or_else(|| "frozen lazy name is invalid".into())
        };
        let n = r.count()?;
        let names = (0..n).map(|_| name(r.byte()?, r)).collect::<Result<Vec<_>>>()?;
        let mut flags = || -> Result<Vec<bool>> { let n = r.count()?; (0..n).map(|_| Ok(r.byte()? != 0)).collect() };
        let (cells, lates) = (flags()?, flags()?);
        let n = r.count()?;
        let shadows = (0..n).map(|_| match r.byte()? {
            0xff => Ok(None),
            kind => match name(kind, r)? { Name::Generated(id) => Ok(Some(id)), Name::Source(_) => Err("frozen shadow is invalid".into()) },
        }).collect::<Result<Vec<_>>>()?;
        let mut specials = || -> Result<NameSet<String>> {
            let n = r.count()?;
            (0..n).map(|_| table.source(r.n()?, &self.symbol_names).ok_or_else(|| "frozen special is invalid".into())).collect()
        };
        let (local_specials, pending_specials) = (specials()?, specials()?);
        // The wire format stores the origin as two separate flags.
        // Validate them before installing any functions in the receiver.
        let flags = r.byte()?;
        let flag = |i: u8| flags & (1 << i) != 0;
        let origin = match (flag(1), flag(3)) {
            (false, false) => LazyOrigin::Lambda,
            (true, false) => LazyOrigin::Deferred,
            (true, true) => LazyOrigin::FileForm,
            (false, true) => return Err("frozen file-level form must be deferred".into()),
        };
        Ok(LazyParts {
            body, args, args_objects, params_objects, names, cells, lates, shadows, local_specials, pending_specials,
            dynamic_scope: flag(0), origin, evaluated: flag(2), interpreting: flag(4),
        })
    }

    /// Function ID's lazy body, from LAZY: compiled at its first call here.
    pub(super) fn place_lazy(&mut self, id: usize, lazy: LazyParts, placed: &Placed) -> Result<()> {
        let resolve = |refs: &[Ref]| refs.iter().map(|&r| placed.resolve(r)).collect::<Result<Vec<_>>>();
        let (args_objects, params_objects) = (resolve(&lazy.args_objects)?, resolve(&lazy.params_objects)?);
        let mut args = lazy.args;
        function_codec::fill_objects(self, &mut args, &mut args_objects.into_iter())?;
        let mut params = self.functions[id].params.clone();
        if let Some(params) = &mut params { function_codec::fill_objects(self, params, &mut params_objects.into_iter())?; }
        let body = LazyBody { binders: self.names.binder_slots(&args, &lazy.names),
            body: placed.resolve(lazy.body)?, args, names: lazy.names, cells: lazy.cells, lates: lazy.lates, shadows: lazy.shadows,
            local_specials: lazy.local_specials.into(), pending_specials: lazy.pending_specials, dynamic_scope: lazy.dynamic_scope,
            origin: lazy.origin, evaluated: lazy.evaluated, interpreting: lazy.interpreting,
        };
        let f = Arc::get_mut(self.functions.change(id)).ok_or("a placed function is shared")?;
        f.capture_mutations = vec![true; f.captures];
        f.lazy = Some(Arc::new(body));
        f.params = params;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, CodeWalk, Form, Vm};
    use super::super::{Spine, Value, decode};

    fn compile_lazy(input: u8) -> Vec<u8> {
        let mut vm = Vm::new();
        vm.mutator.dynamic_scope = input & 1 != 0;
        vm.mutator.evaluating = input & 4 != 0;
        vm.mutator.interpreting_source = input & 16 != 0;
        let mut builder = crate::Builder {
            code: vec![], next: 0, env: crate::NameMap::default(), sites: vec![],
            local_specials: crate::LocalSpecials::default(), loader_order: true, file_level: input & 8 != 0,
        };
        let body = [Form::Int(42)];
        vm.lazy_lambda(&mut builder, &[], &crate::node::form_nodes(&body), input & 2 != 0).unwrap();
        let [crate::Op::Closure(_, entry, _)] = builder.code[..] else { panic!("expected one closure") };
        let closure = vm.request_closure(entry, vec![]);
        encode(&vm, closure)
    }

    fn encode(vm: &Vm, closure: Value) -> Vec<u8> {
        let mut graph = CodeWalk::new(vm);
        assert!(graph.walk(closure, usize::MAX).is_ok());
        graph.encode(Spine::Value(closure)).unwrap()
    }

    #[test]
    fn the_compiler_and_receiver_agree_on_all_five_lazy_flags() {
        for input in 0..32_u8 {
            let bytes = Arc::new(compile_lazy(input));
            let at = decode(&bytes).unwrap().functions[0].end - 1;
            // A lambda nested at file level is still a lambda. Only
            // deferred forms inherit the surrounding file's declarations.
            let expected = if input & 2 == 0 { input & !8 } else { input };
            assert_eq!(bytes[at], expected);
            let mut receiver = Vm::new();
            let closure = receiver.place_code(&bytes).unwrap();
            assert_eq!(encode(&receiver, closure), *bytes);
            receiver.declare_special_raw("frozen-function", closure);
            receiver.collect(&mut []);
            assert_eq!(receiver.eval_source_raw("(funcall frozen-function)").unwrap(), Value::expect_fixnum(42));
        }
    }

    #[test]
    fn a_file_form_without_deferral_is_rejected_before_installation() {
        let mut bytes = compile_lazy(0);
        let at = decode(&bytes).unwrap().functions[0].end - 1;
        bytes[at] = 8;
        let mut receiver = Vm::new();
        let before = receiver.functions.len();
        assert_eq!(receiver.place_code(&Arc::new(bytes)), Err("frozen file-level form must be deferred".into()));
        assert_eq!(receiver.functions.len(), before);
    }
}
