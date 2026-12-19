//! Core language predicates.
//!
//! GNU implements these in `src/data.c` as `attributes: const` DEFUNs: total
//! functions of one argument that signal nothing. They are `Effect::Pure` here
//! for the same reason, which makes them stageable.
use super::Value;

// GNU data.c:321 returns nil for a cons and t for everything else, so nil,
// vectors, hash tables and all numbers are atoms. The complement of consp,
// exactly; `tests/lang_atom.rs` asserts that complement over GNU's own answers
// so the two can never drift apart.
defsubr! { name = "atom", gnu = "data.c:321", effect = Pure,
fn atom(cx, object: Value) -> Value {
    if cx.pair(object).is_some() { Value::NIL } else { Value::TRUE }
}}

// GNU data.c:541: t iff OBJECT is a closure whose code slot is a cons, i.e.
// an interpreted function. Every closure Romacs builds from Lisp source --
// eagerly or lazily compiled (R215) -- is one GNU would hold interpreted;
// one of code loaded from a compiled-Lisp artifact is compiled, as a `.elc'
// load's is (`compiled-function-p', VM2-BYTECODE1). GNU itself
// answers t for eagerly macroexpanded closures too, so this does NOT report
// whether a body is still unexpanded. loadup.el:181 branches on it.
defsubr! { name = "interpreted-function-p", gnu = "data.c:541", effect = Pure,
fn interpreted_function_p(cx, object: Value) -> Value {
    let interpreted = cx.kind(object) == crate::prim::leaf::Kind::Closure && !cx.artifact_closure(object);
    if interpreted { Value::TRUE } else { Value::NIL }
}}
