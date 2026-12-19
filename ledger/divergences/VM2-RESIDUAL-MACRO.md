## Macro expansion in source functions

| # | Mechanism | GNU | Romacs | Why |
|---|---|---|---|---|
| VM2-RESIDUAL-MACRO | Late macro definitions and live edits | GNU interprets residual calls at reach and may expand them again on every call. An eagerly expanded body can keep its original expansion. | A source call with an unresolved head waits until reached, before any argument runs. A forward reference can compile directly when an ordinary function becomes available. A source function with recorded expansions checks its dependencies on a call cache miss. After a macro cell changes, the next entry recompiles that body. An active frame keeps its code and catch targets. | This lets an agent redefine a macro without resubmitting callers. Expansion counts and object identity can differ from GNU. The VM retains the original arguments and visible lexical cells where re-expansion may use them. | <!-- symbols: load macroexpand defmacro -->

An ordinary call already compiled as a function does not track a later
conversion into a macro. Pre-expanded syntax, compiled Lisp artifacts and
code transferred to another VM keep the expansions they received. A change
to data consulted by a macro does not write its function cell. Re-evaluate
the definition in these cases. The tests in
`crates/romacs-vm/tests/macro_record.rs` exercise late loading, redefinition,
lexical mutation and recursive entry.
