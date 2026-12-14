//! GNU src/data.c `Fkeywordp`.
use super::{Leaf, Value};

defsubr! { name = "keywordp", gnu = "data.c:383", effect = Pure,
fn keywordp(cx, object: Value) -> Value {
    if is_keyword(cx, object) { Value::TRUE } else { Value::NIL }
}}

// GNU data.c:388: SYMBOLP, then `SREF (SYMBOL_NAME (object), 0) == ':'` (the
// first BYTE; an empty name reads its NUL terminator), then
// SYMBOL_INTERNED_IN_INITIAL_OBARRAY_P. Look up the name in the initial
// obarray and check identity so an uninterned `:x' fails the last test.
fn is_keyword(cx: &Leaf<'_>, object: Value) -> bool {
    let object = cx.sympos_bare(object);
    let Ok(name) = cx.symbol_name(object) else { return false };
    name.as_bytes().first() == Some(&b':') && cx.obarray_lookup(&name) == Some(object)
}
