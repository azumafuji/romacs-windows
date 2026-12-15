//! Symbol names, function cells and property lists.
//!
//! A plist belongs to the symbol OBJECT (`struct Lisp_Symbol` `u.s.plist`,
//! lisp.h), so an uninterned symbol from `make-symbol` carries its own and
//! two symbols sharing a name never share one. The plist is a moving heap
//! Value held by the symbol's slot; the collector marks and forwards it with
//! the slot (gc.rs), never through a name.
use super::{Fault, Value};
use crate::prim::leaf::Kind;

defsubr! { name = "symbol-plist", gnu = "data.c:818", effect = Reads,
fn symbol_plist(cx, symbol: Value) {
    cx.observed_symbol_plist(symbol)
}}

// Return non-nil if SYMBOL's slot was written since image restore.
defsubr! { name = "romacs--written-p", gnu = "romacs:symbol", effect = Reads,
fn symbol_written_p(cx, symbol: Value) {
    cx.symbol_written_p(symbol)
}}

defsubr! { name = "setplist", gnu = "data.c:1029", effect = Global,
fn setplist(cx, symbol: Value, newplist: Value) {
    cx.set_symbol_plist(symbol, newplist)
}}

// GNU SUBRP tests PVEC_SUBR, including native-compiled Lisp. Romacs compiled
// Lisp closures retain Kind::Closure; they are not native-comp subrs.
defsubr! { name = "subrp", gnu = "data.c:510", effect = Pure,
fn subrp(cx, object: Value) -> Value {
    if cx.kind(object) == Kind::Subr { Value::TRUE } else { Value::NIL }
}}

// Rust primitives and register-code closures carry no GNU native-compilation
// unit. A GNU native-comp object producer would need a distinct representation.
defsubr! { name = "native-comp-function-p", gnu = "data.c:1067", effect = Pure,
fn native_comp_function_p(_cx, _object: Value) -> Value {
    Value::NIL
}}

// Romacs loads no native modules (ledger/defun-gaps/module-load), so nothing
// is a module function; help.el and packages asking about a function's kind
// get GNU's answer for every other object.
defsubr! { name = "module-function-p", gnu = "data.c:551", effect = Pure,
fn module_function_p(_cx, _object: Value) -> Value {
    Value::NIL
}}

// GNU requires a closure whose CLOSURE_CODE is a string (data.c:536).
// Romacs closures hold register code. Returning t would let callers
// interpret slots 1 and 2 as bytecode and constants (VM2-BYTECODE1).
defsubr! { name = "byte-code-function-p", gnu = "data.c:531", effect = Pure,
fn byte_code_function_p(_cx, _object: Value) -> Value {
    Value::NIL
}}

// comp.c without HAVE_NATIVE_COMP: Romacs has no native compiler, so
// support is not built in and `native-compile' callers take their fallback.
defsubr! { name = "native-comp-available-p", gnu = "comp.c:5580", effect = Pure,
fn native_comp_available_p(_cx) -> Value {
    Value::NIL
}}

defsubr! { name = "make-symbol", gnu = "alloc.c:3708", effect = Pure,
fn make_symbol(cx, name: Value) {
    cx.make_named_symbol(name)
}}

defsubr! { name = "intern", gnu = "lread.c:4771", effect = Global,
fn intern(cx, name: Value; optional obarray: Value) {
    if let crate::obarray::InitialName::Found(found) = cx.initial_name_lookup(name, obarray) { return Ok(found); }
    let table = cx.resolve_obarray(obarray)?;
    cx.intern_in(table, name)
}}

defsubr! { name = "symbol-name", gnu = "data.c:826", effect = Pure,
fn symbol_name(cx, symbol: Value) {
    cx.symbol_name_value(symbol)
}}

defsubr! { name = "symbol-function", gnu = "data.c:815", effect = Reads,
fn symbol_function(cx, symbol: Value) {
    cx.symbol_definition(symbol)
}}

defsubr! { name = "indirect-function", gnu = "data.c:2557", effect = Reads,
fn indirect_function(cx, object: Value; optional noerror: Value) {
    // GNU's optional NOERROR is retained for compatibility and ignored.
    // GNU fset prevents cycles; defend corrupt/internal function graphs too.
    let mut current = cx.sympos_bare(object);
    let mut seen = Vec::new();
    while current != Value::NIL && cx.is_symbol(current) {
        if seen.contains(&current) { return Err(Fault::CyclicFunctionIndirection(object)); }
        seen.push(current);
        current = { let next = cx.symbol_definition(current)?; cx.sympos_bare(next) };
    }
    Ok(current)
}}

defsubr! { name = "fmakunbound", gnu = "data.c:792", effect = Global,
fn fmakunbound(cx, symbol: Value) {
    if symbol == Value::NIL || symbol == Value::TRUE {
        return Err(Fault::SettingConstant(symbol));
    }
    cx.set_symbol_function(symbol, Value::NIL)?;
    Ok(symbol)
}}

#[cfg(test)]
mod tests {
    use super::super::printed;
    use crate::{Vm, data};

    #[test]
    fn widen_symbol_name_runtime() {
        assert_eq!(printed("(symbol-name 'wide-name)"), "\"wide-name\"");
        for source in ["(symbol-name 'wide-name)", "(symbol-name nil)", "(symbol-name t)", "(symbol-name (intern \"\"))"] {
            let mut vm = Vm::new();
            let value = vm.eval_source_raw(source).expect("symbol-name result");
            assert!(vm.str_view(value).is_some_and(|view| !view.is_multibyte()), "{source}: ASCII symbol name must be unibyte");
        }
    }

    #[test]
    fn widen_symbol_name_unicode_remains_multibyte() {
        let mut vm = Vm::new();
        let value = vm.eval_source_raw("(symbol-name 'λ雪😀)").expect("symbol-name result");
        assert!(matches!(vm.object_if(value), Some(data::Object::String(_))));
    }

    #[test]
    fn widen_empty_intern_runtime() {
        assert_eq!(printed("(symbol-name (intern \"\"))"), "\"\"");
    }

    #[test]
    fn widen_fset_lambda_runtime() {
        assert_eq!(printed("(progn (fset 'wide-b '(lambda (x) x)) (fset 'wide-a 'wide-b) (indirect-function 'wide-a))"), "(lambda (x) x)");
    }

    #[test]
    fn widen_fset_cycle_blame_runtime() {
        assert_eq!(printed("(condition-case e (progn (fset 'wide-a 'wide-b) (fset 'wide-b 'wide-a)) (error e))"), "(cyclic-function-indirection wide-b)");
    }

    #[test]
    fn widen_indirect_function_runtime() {
        assert_eq!(printed("(indirect-function 'wide-unbound t)"), "nil");
    }
}
