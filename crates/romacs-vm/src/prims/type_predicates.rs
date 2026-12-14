//! GNU data.c object predicates. Test storage kinds without copying payloads.
use super::{Kind, Value};

fn is_array(kind: Kind) -> bool {
    matches!(kind, Kind::Vector | Kind::BoolVector | Kind::CharTable | Kind::SyntaxTable | Kind::String | Kind::Bytes)
}

fn is_number(kind: Kind) -> bool {
    matches!(kind, Kind::Integer | Kind::Bignum | Kind::Float)
}

defsubr! { name = "listp", gnu = "data.c:332", effect = Pure,
fn listp(cx, object: Value) -> Value {
    Value::from_bool(object == Value::NIL || cx.pair(object).is_some())
}}

defsubr! { name = "vectorp", gnu = "data.c:398", effect = Pure,
fn vectorp(cx, object: Value) -> Value {
    Value::from_bool(cx.kind(object) == Kind::Vector)
}}

defsubr! { name = "vector-or-char-table-p", gnu = "data.c:444", effect = Pure,
fn vector_or_char_table_p(cx, object: Value) -> Value {
    Value::from_bool(matches!(cx.kind(object), Kind::Vector | Kind::CharTable | Kind::SyntaxTable))
}}

defsubr! { name = "arrayp", gnu = "data.c:463", effect = Pure,
fn arrayp(cx, object: Value) -> Value {
    Value::from_bool(is_array(cx.kind(object)))
}}

defsubr! { name = "sequencep", gnu = "data.c:472", effect = Pure,
fn sequencep(cx, object: Value) -> Value {
    let kind = cx.kind(object);
    Value::from_bool(object == Value::NIL || kind == Kind::Cons || is_array(kind))
}}

defsubr! { name = "char-or-string-p", gnu = "data.c:559", effect = Pure,
fn char_or_string_p(cx, object: Value) -> Value {
    Value::from_bool(super::str::char_code(object).is_some() || cx.is_string(object))
}}

defsubr! { name = "documentation-stringp", gnu = "doc.c:319", effect = Pure,
fn documentation_stringp(cx, object: Value) -> Value {
    Value::from_bool(cx.is_string(object) || object.integer_value().is_some()
        || cx.pair(object).is_some_and(|(car, cdr)| cx.is_string(car) && cdr.integer_value().is_some()))
}}

defsubr! { name = "markerp", gnu = "data.c:490", effect = Pure,
fn markerp(cx, object: Value) -> Value {
    Value::from_bool(cx.kind(object) == Kind::Marker)
}}

defsubr! { name = "integer-or-marker-p", gnu = "data.c:579", effect = Pure,
fn integer_or_marker_p(cx, object: Value) -> Value {
    Value::from_bool(matches!(cx.kind(object), Kind::Integer | Kind::Bignum | Kind::Marker))
}}

defsubr! { name = "natnump", gnu = "data.c:588", effect = Pure,
fn natnump(cx, object: Value) -> Value {
    Value::from_bool(cx.int_ref(object).is_some_and(|n| n.sign() != num_bigint::Sign::Minus))
}}

defsubr! { name = "numberp", gnu = "data.c:601", effect = Pure,
fn numberp(cx, object: Value) -> Value {
    Value::from_bool(is_number(cx.kind(object)))
}}

defsubr! { name = "number-or-marker-p", gnu = "data.c:609", effect = Pure,
fn number_or_marker_p(cx, object: Value) -> Value {
    let kind = cx.kind(object);
    Value::from_bool(kind == Kind::Marker || is_number(kind))
}}

defsubr! { name = "floatp", gnu = "data.c:619", effect = Pure,
fn floatp(cx, object: Value) -> Value {
    Value::from_bool(cx.kind(object) == Kind::Float)
}}

// A positioned symbol never counts as a bare symbol.
defsubr! { name = "bare-symbol-p", gnu = "data.c:352", effect = Pure,
fn bare_symbol_p(cx, object: Value) -> Value {
    Value::from_bool(cx.kind(object) == Kind::Symbol)
}}

defsubr! { name = "closurep", gnu = "data.c:521", effect = Reads,
fn closurep(cx, object: Value) -> Value {
    Value::from_bool(cx.kind(object) == Kind::Closure)
}}

#[cfg(test)]
mod tests {
    #[test]
    fn native_closure_predicate() {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source_raw("(list (closurep (lambda () nil)) (closurep 'car) (closurep (symbol-function 'car)) (closurep '(closure nil nil)) (closurep nil))").unwrap();
        assert_eq!(vm.display(value).unwrap(), "(t nil nil nil nil)");
    }
}
