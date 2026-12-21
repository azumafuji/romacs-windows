use super::{Effect, Fault, Value};

defsubr! { name = "subr-arity", gnu = "data.c:1038", effect = Pure,
fn subr_arity(cx, subr: Value) {
    let (minimum, maximum) = crate::prim::arity(subr).ok_or_else(|| Fault::Wrong("subrp", subr))?;
    // A special form's arity is (MIN . unevalled).
    let special = crate::prim::name(subr).and_then(super::special_forms::special_form_min);
    let minimum = Value::integer(special.unwrap_or(minimum)).unwrap();
    let maximum = match maximum {
        _ if special.is_some() => cx.intern("unevalled"),
        Some(maximum) => Value::integer(maximum).unwrap(),
        None => cx.intern("many"),
    };
    Ok(cx.cons(minimum, maximum))
}}

defsubr! { name = "subr-name", gnu = "data.c:1056", effect = Pure,
fn subr_name(cx, subr: Value) {
    let name = crate::prim::name(subr).ok_or_else(|| Fault::Wrong("subrp", subr))?;
    Ok(cx.byte_string(name.as_bytes()))
}}

// Fmarker_last_position: where MARKER is, or was when it left its buffer.
defsubr! { name = "marker-last-position", gnu = "marker.c:458", effect = Reads,
fn marker_last_position(cx, marker: Value) { cx.marker_last_position(marker) }}

// Fgap_size: a buffer's text is a rope, with no gap.
defsubr! { name = "gap-size", gnu = "editfns.c:925", effect = Pure,
fn gap_size(cx) -> Value { let _ = cx; Value::integer(0).unwrap() }}

// Fsubr_type: a native-compiled subr's declared type; no subr here has one.
defsubr! { name = "subr-type", gnu = "data.c:1089", effect = Pure,
fn subr_type(cx, subr: Value) {
    let _ = cx;
    crate::prim::arity(subr).ok_or_else(|| Fault::Wrong("subrp", subr))?;
    Ok(Value::NIL)
}}

// Fsubr_native_lambda_list: t for a subr that is no dynamic native function.
defsubr! { name = "subr-native-lambda-list", gnu = "data.c:1074", effect = Pure,
fn subr_native_lambda_list(cx, subr: Value) {
    let _ = cx;
    crate::prim::arity(subr).ok_or_else(|| Fault::Wrong("subrp", subr))?;
    Ok(Value::TRUE)
}}

// The effect class SUBR's defsubr declares (`Effect'): `pure', `reads',
// `mutates-args' or `global'.  nil for a legacy primitive, which declares
// none.  What a tool may assume of a call without running it: a `pure'
// primitive reaches no state of the machine.
defsubr! { name = "romacs--subr-effect", gnu = "romacs:lint", effect = Pure,
fn romacs_subr_effect(cx, subr: Value) {
    crate::prim::arity(subr).ok_or_else(|| Fault::Wrong("subrp", subr))?;
    Ok(match crate::prim::generated(subr).map(|d| &d.effect) {
        Some(Effect::Pure) => cx.intern("pure"),
        Some(Effect::Reads) => cx.intern("reads"),
        Some(Effect::MutatesArgs) => cx.intern("mutates-args"),
        Some(Effect::Global) => cx.intern("global"),
        None => Value::NIL,
    })
}}

/// FILE's path in the source tree with `/` separators: a defsubr's
/// `file!()` can carry Windows backslashes or the build's absolute prefix.
fn source_tree_path(file: &str) -> String {
    let slashed = file.replace('\\', "/");
    let at = slashed.find("/crates/").map_or_else(
        || slashed.find("crates/"),
        |i| Some(i + 1),
    );
    at.map_or(slashed.clone(), |i| slashed[i..].to_owned())
}

// Where Rust defines OBJECT, as help-fns.el's `help-C-file-name' finds a
// DEFUN or DEFVAR in GNU's DOC file: for KIND `defvar', OBJECT a symbol
// Rust forwards (its C_VARIABLES entry); else OBJECT a primitive (its
// defsubr, or a legacy one's row in legacy_prim/registry.rs).  (FILE LINE TEXT):
// FILE relative to the source tree, LINE the registration's line or nil,
// TEXT the registration's literal text to find there.  nil when Rust
// defines no such thing.
defsubr! { name = "romacs--rust-definition", gnu = "romacs:help", effect = Reads,
fn romacs_rust_definition(cx, object: Value, kind: Value) {
    let defvar = cx.intern("defvar");
    let found: Option<(String, Option<u32>, String)> = if kind == defvar {
        let name = cx.symbol_name(object)?;
        crate::prim::VARIABLE_SITES.iter().find(|v| v.0 == name)
            .map(|&(_, file, line, text)| (source_tree_path(file), Some(line), text.to_owned()))
    } else {
        match object.index_if(6).and_then(crate::prim::descriptor) {
            Some(crate::prim::Descriptor::Generated(d)) =>
                Some((source_tree_path(d.file), Some(d.line), format!("name = \"{}\"", d.name))),
            Some(crate::prim::Descriptor::Legacy(p)) => Some((source_tree_path(crate::PRIMITIVES_FILE),
                Some(crate::prim::LEGACY_SITES[p as usize]), format!("{p:?} = {:?}", p.name()))),
            None => None,
        }
    };
    let Some((file, line, text)) = found else { return Ok(Value::NIL) };
    let line = match line { Some(n) => Value::integer(n).unwrap(), None => Value::NIL };
    let (file, text) = (cx.make_string(file.as_bytes().to_vec(), true), cx.make_string(text.as_bytes().to_vec(), true));
    let tail = cx.cons(text, Value::NIL);
    let tail = cx.cons(line, tail);
    Ok(cx.cons(file, tail))
}}
