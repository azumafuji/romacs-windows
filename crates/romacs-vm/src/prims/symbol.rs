//! Symbol property lists from GNU `src/data.c`.
//!
//! A plist belongs to the symbol OBJECT (`struct Lisp_Symbol` `u.s.plist`,
//! lisp.h), so an uninterned symbol from `make-symbol` carries its own and
//! two symbols sharing a name never share one. The plist is a moving heap
//! Value held by the symbol's slot; the collector marks and forwards it with
//! the slot (gc.rs), never through a name.
use super::Value;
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
