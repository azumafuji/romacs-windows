//! GNU data.c Farrayp: exact represented object kinds.
use super::Value;
use crate::prim::leaf::Kind;

defsubr! { name = "arrayp", gnu = "data.c:463", effect = Pure,
fn arrayp(cx, object: Value) -> Value {
    let answer = matches!(cx.kind(object), Kind::Vector | Kind::BoolVector | Kind::CharTable | Kind::SyntaxTable | Kind::String | Kind::Bytes);
    if answer { Value::TRUE } else { Value::NIL }
}}
