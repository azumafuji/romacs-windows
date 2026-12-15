use super::Value;

defsubr! { name = "romacs--oclosure-type", gnu = "lisp/emacs-lisp/oclosure.el:479", effect = Reads,
fn oclosure_type(cx, object: Value) -> Value {
    let document = cx.closure_document(object);
    if cx.kind(document) == crate::prim::Kind::Symbol { document } else { Value::NIL }
}}
