//! The loads under way, for a caller that reports where an error came
//! from (lisp/romacs/session/romacs-init-load.el, the user's init).
use super::{Step, Value};

// Each load under way, in entry order across turns: (FILE LINE ORDINAL BYTE), the
// top-level form of FILE being evaluated now, its line, its ordinal among
// the file's forms and its byte.  Includes parked turns and compiled
// units.  Restoring a world runs no file forms.
defsubr! { name = "romacs--loads-in-progress", gnu = "romacs:load", effect = Reads,
fn loads_in_progress(cx) { cx.loads_in_progress() }}

// lread.c build_load_history: FILENAME's entry in `load-history' from
// `current-load-list', replacing an old one when ENTIRE, else merged in.
defsubr! { name = "romacs--build-load-history", gnu = "lread.c:2054", effect = Global,
fn build_load_history(cx, filename: Value, entire: Value) -> Next {
    let writes = cx.build_load_history(filename, entire != Value::NIL)?;
    Ok(dispatch_history_writes(cx, &writes))
}}

fn dispatch_history_writes(cx: &mut super::Leaf<'_>, writes: &[Value]) -> Step {
    let Some((&first, rest)) = writes.split_first() else {
        return Step::Done(Value::NIL);
    };
    let then = if rest.is_empty() { super::RETURN_NIL } else { NEXT_HISTORY_WRITE };
    Step::Call {
        f: cx.intern("set"),
        args: vec![cx.intern("load-history"), first],
        then,
        saved: cx.step_vec(rest),
    }
}

const NEXT_HISTORY_WRITE: super::Then = |cx, _, saved| Ok(dispatch_history_writes(cx, saved));
