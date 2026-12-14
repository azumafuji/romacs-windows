//! Metadata for commands, documentation, loading and customization.
use super::*;
use crate::prim::Out;

impl Leaf<'_> {
    /// The interactive spec a compiled closure was created with (GNU's
    /// CLOSURE_INTERACTIVE slot), as `(SPEC . THUNK)`: THUNK evaluates a
    /// non-string SPEC in the closure's own lexical environment, or is nil.
    /// Romacs closures have no such slot, so the compiler registers it in a
    /// key-weak `eq` table held by an ordinary traced variable slot. The
    /// entry holds the slot's value as GNU makes it: SPEC, or
    /// `[SPEC MODES]' for a command with modes.
    pub(crate) fn interactive_spec(&mut self, closure: Value) -> Option<(Value, Value)> {
        let (form, thunk) = self.vm.interactive_entry(closure)?;
        Some((self.vector_get(form, Value::integer(0).unwrap()).unwrap_or(form), thunk))
    }
    /// The MODES of a closure's `(interactive SPEC . MODES)', or nil.
    pub(crate) fn interactive_modes(&mut self, closure: Value) -> Value {
        let Some((form, _)) = self.vm.interactive_entry(closure) else { return Value::NIL };
        self.vector_get(form, Value::integer(1).unwrap()).unwrap_or(Value::NIL)
    }
    pub(crate) fn closure_document(&self, closure: Value) -> Value {
        closure.index_if(4).and_then(|i| self.vm.closures.get(i))
            .map(|c| c.metadata.get(4).copied().unwrap_or(c.document)).unwrap_or(Value::NIL)
    }
    /// A closure's (REQUIRED, POSITIONAL, REST) parameter counts.
    pub(crate) fn closure_arity(&self, closure: Value) -> Option<(usize, usize, bool)> {
        let c = self.vm.closures.get(closure.index_if(4)?)?;
        let f = self.vm.functions.get(c.function)?;
        Some((f.required, f.arity, f.rest))
    }
    pub(crate) fn set_interactive_spec(&mut self, closure: Value, spec: Value, thunk: Value) -> std::result::Result<(), Fault> {
        self.vm.register_interactive_spec(closure, spec, thunk).map_err(Fault::Error)
    }

    /// A DOC file, read and indexed once per path and modification time.
    pub(crate) fn doc_file_read(&mut self, path: &std::path::Path) -> Option<std::sync::Arc<crate::prim::prims::doc::DocFile>> {
        let modified = crate::host::metadata(path).and_then(|m| m.modified()).ok()?;
        if let Some((cached, at, file)) = &self.vm.doc_file && cached == path && *at == modified {
            return Some(file.clone());
        }
        let file = std::sync::Arc::new(crate::prim::prims::doc::DocFile::new(crate::host::read_file(path).ok()?));
        self.vm.doc_file = Some((path.to_path_buf(), modified, file.clone()));
        Some(file)
    }

    pub fn provide_feature(&mut self, feature: Value, subfeatures: Value) -> std::result::Result<(), Fault> {
        self.vm.provide_feature(feature, subfeatures)
    }

    /// GNU LOADHIST_ATTACH (lread.h), also outside an active load.
    pub fn attach_load_history(&mut self, entry: Value) -> std::result::Result<(), Fault> {
        self.vm.attach_load_history(entry).map_err(Fault::Error)
    }
    /// Declaration metadata only: GNU custom.el's custom-autoload/custom-add-load.
    pub fn custom_autoload_metadata(&mut self, symbol: Value, load: Value, noset: Value) -> Out {
        self.custom_load_metadata(symbol, load, Some(noset))
    }
    pub fn custom_load_metadata(&mut self, symbol: Value, load: Value, noset: Option<Value>) -> Out {
        self.symbol_slot(symbol)?;
        let put_fault = |fault| match fault {
            annotations::PlistFault::Symbol(v) => Fault::Wrong("symbolp", v),
            annotations::PlistFault::Plistp(v) => Fault::Wrong("plistp", v),
            annotations::PlistFault::Circular(v) => Fault::Circular(v),
        };
        if let Some(noset) = noset {
            let autoload = self.intern("custom-autoload");
            let marker = if noset == Value::NIL { Value::TRUE } else { self.intern("noset") };
            self.vm.put_symbol_property_checked(symbol, autoload, marker).map_err(put_fault)?;
        }
        self.custom_list_metadata(symbol, load, "custom-loads")
    }
    pub fn custom_list_metadata(&mut self, symbol: Value, load: Value, property: &str) -> Out {
        self.symbol_slot(symbol)?;
        let put_fault = |fault| match fault {
            annotations::PlistFault::Symbol(v) => Fault::Wrong("symbolp", v),
            annotations::PlistFault::Plistp(v) => Fault::Wrong("plistp", v),
            annotations::PlistFault::Circular(v) => Fault::Circular(v),
        };
        let key = self.intern(property);
        let loads = self.vm.symbol_property(symbol, key).map_err(Fault::Error)?;
        let mut tail = loads;
        let mut seen = std::collections::HashSet::new();
        while tail != Value::NIL {
            if !seen.insert(tail.0) { return Err(Fault::Circular(tail)); }
            let (item, next) = self.pair(tail).ok_or_else(|| Fault::Wrong("listp", tail))?;
            if self.equal(item, load).map_err(|e| match e {
                hash::HashFault::Wrong(p, v) => Fault::Wrong(p, v),
                hash::HashFault::Error("circular-list", Some(v)) => Fault::Circular(v),
                hash::HashFault::Error(m, _) => Fault::Error(m.into()),
                _ => Fault::Error("equal failed".into()),
            })? { return Ok(Value::NIL); }
            tail = next;
        }
        let loads = self.cons(load, loads);
        self.vm.put_symbol_property_checked(symbol, key, loads).map_err(put_fault)?;
        Ok(loads)
    }
    /// `(put SYMBOL 'variable-documentation DOC)`, GNU eval.c:723.
    pub fn put_variable_documentation(&mut self, v: Value, doc: Value) -> std::result::Result<(), Fault> {
        let key = self.vm.intern("variable-documentation");
        self.vm.put_symbol_property_checked(v, key, doc).map_err(|fault| match fault {
            annotations::PlistFault::Symbol(v) => Fault::Wrong("symbolp", v),
            annotations::PlistFault::Plistp(v) => Fault::Wrong("plistp", v),
            annotations::PlistFault::Circular(v) => Fault::Circular(v),
        })?;
        Ok(())
    }
}
