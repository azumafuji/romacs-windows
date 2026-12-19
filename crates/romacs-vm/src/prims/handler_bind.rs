//! GNU's non-unwinding error handlers are established by the engine.
use super::{Fault, Step, Value};

defsubr! { name = "handler-bind-1", gnu = "eval.c:1551", effect = Global,
fn handler_bind_1(cx, body: Value; rest clauses) -> Next {
    if !clauses.len().is_multiple_of(2) {
        let template = cx.string("Trailing CONDITIONS without HANDLER in `handler-bind`");
        let message = cx.format_message(template, &[])?;
        return Err(Fault::Error(cx.string_text(message)?));
    }
    let handlers = clauses.chunks_exact(2).filter_map(|pair| {
        (pair[0] != Value::NIL).then_some((pair[0], pair[1]))
    }).collect();
    Ok(Step::Handle { body, handlers })
}}
