//! Command metadata shared by `commandp`, completion and `call-interactively`.
//! Closures and autoloads may call Lisp while resolving an interactive form.
use super::{Fault, Kind, Leaf, Next, Out, Step, Value};
use super::intspec::{Spec, subr_intspec};

/// GNU `indirect_function` (data.c) follows symbol function cells to
/// their definition, returning nil for a void cell.
/// Bound the walk even though `fset` and `defalias` refuse cycles.
pub(super) fn indirect(cx: &Leaf<'_>, f: Value) -> std::result::Result<Value, Fault> {
    let mut f = cx.sympos_bare(f);
    for _ in 0..=cx.symbol_limit() {
        if f == Value::NIL || cx.kind(f) != Kind::Symbol { return Ok(f); }
        f = cx.sympos_bare(cx.symbol_function(f)?);
    }
    Err(Fault::CyclicFunctionIndirection(f))
}

/// GNU `Fget` on a symbol's own plist (fns.c `plist_get`, eq keys).
pub(super) fn get(cx: &Leaf<'_>, symbol: Value, property: Value) -> Out {
    Ok(cx.plist_value(cx.symbol_plist(symbol)?, property))
}

/// GNU `Fcar`/`Fcdr`: nil gives nil, a non-list signals `listp`.
pub(super) fn car(cx: &Leaf<'_>, v: Value) -> Out {
    if v == Value::NIL { return Ok(v) }
    cx.pair(v).map(|p| p.0).ok_or_else(|| Fault::Wrong("listp", v))
}
pub(super) fn cdr(cx: &Leaf<'_>, v: Value) -> Out {
    if v == Value::NIL { return Ok(v) }
    cx.pair(v).map(|p| p.1).ok_or_else(|| Fault::Wrong("listp", v))
}

/// The interactive declaration in a lambda body, or nil.
fn lambda_interactive(cx: &Leaf<'_>, fun: Value, interactive: Value) -> Out {
    assq(cx, interactive, cdr(cx, cdr(cx, fun)?)?)
}

/// The fourth element of an autoload is its INTERACTIVE field.
fn autoload_interactive(cx: &Leaf<'_>, fun: Value) -> Out {
    car(cx, cdr(cx, cdr(cx, cdr(cx, fun)?)?)?)
}

// ---------------------------------------------------------------------------
// interactive-form

defsubr! { name = "interactive-form", gnu = "data.c:1134", effect = Global,
fn interactive_form(cx, cmd: Value) -> Next {
    form_of(cx, cmd)
}}

fn subr_form(cx: &mut Leaf<'_>, fun: Value, interactive: Value) -> Next {
    let spec = match subr_intspec(fun) {
        None => return Ok(Step::Done(Value::NIL)),
        Some(Spec::Bare) => Value::NIL,
        Some(Spec::Form(spec)) => {
            let text = cx.string(spec);
            let read = cx.read_from_string(text, Value::NIL, Value::NIL)?;
            car(cx, read)?
        }
        Some(Spec::Codes(spec)) => cx.string(spec),
    };
    Ok(Step::Done(cx.list(&[interactive, spec])))
}

/// GNU `Finteractive_form` (data.c:1139-1210).
pub(super) fn form_of(cx: &mut Leaf<'_>, cmd: Value) -> Next {
    if indirect(cx, cmd)? == Value::NIL {
        return Ok(Step::Done(Value::NIL));
    }
    // An `interactive-form' property anywhere on the alias chain wins.
    let property = cx.intern("interactive-form");
    let mut fun = cmd;
    for _ in 0..=cx.symbol_limit() {
        if cx.kind(fun) != Kind::Symbol {
            break;
        }
        let spec = get(cx, fun, property)?;
        if spec != Value::NIL {
            return Ok(Step::Done(spec));
        }
        fun = cx.sympos_bare(cx.symbol_function(fun)?);
    }
    let interactive = cx.intern("interactive");
    match cx.kind(fun) {
        Kind::Subr => subr_form(cx, fun, interactive),
        // GNU's CLOSURE_INTERACTIVE slot is Romacs's registration table; without it an OClosure asks
        // the generic `oclosure-interactive-form' (data.c:1186), other closures give nil.
        Kind::Closure => match cx.interactive_spec(fun) {
            Some((spec, _)) => Ok(Step::Done(cx.list(&[interactive, spec]))),
            None if oclosure_p(cx, fun) =>
                Ok(Step::Call { f: cx.intern("oclosure-interactive-form"), args: vec![fun], then: super::RETURNED, saved: vec![] }),
            None => Ok(Step::Done(Value::NIL)) },
        Kind::Cons => {
            let head = car(cx, fun)?;
            if head == cx.intern("autoload") {
                // Finteractive_form (Fautoload_do_load (fun, cmd, Qnil)).
                let f = cx.intern("autoload-do-load");
                return Ok(Step::Call { f, args: vec![fun, cmd, Value::NIL], then: loaded, saved: vec![] });
            }
            if head == cx.intern("lambda") {
                let spec = lambda_interactive(cx, fun, interactive)?;
                if cdr(cx, cdr(cx, spec)?)? == Value::NIL {
                    return Ok(Step::Done(spec));
                }
                let spec = car(cx, cdr(cx, spec)?)?;
                return Ok(Step::Done(cx.list(&[interactive, spec])));
            }
            Ok(Step::Done(Value::NIL))
        }
        _ => Ok(Step::Done(Value::NIL)),
    }
}

fn loaded(cx: &mut Leaf<'_>, definition: Value, _: &[Value]) -> Next {
    form_of(cx, definition)
}

/// GNU `Fassq`: non-cons elements are skipped; a dotted tail signals `listp'
/// with the whole list (CHECK_LIST_END), a cycle `circular-list'.
pub(super) fn assq(cx: &Leaf<'_>, key: Value, alist: Value) -> std::result::Result<Value, Fault> {
    let mut tail = alist;
    for _ in 0..=cx.list_limit() {
        let Some((element, rest)) = cx.pair(tail) else {
            return if tail == Value::NIL { Ok(Value::NIL) } else { Err(Fault::Wrong("listp", alist)) };
        };
        if cx.pair(element).is_some_and(|(k, _)| k == key) {
            return Ok(element);
        }
        tail = rest;
    }
    Err(Fault::Circular(alist))
}

// ---------------------------------------------------------------------------
// The compiler's registration of a closure's interactive spec.

// `(function (lambda ARGS [DOC] (interactive SPEC . MODES) . BODY))' compiles
// to a call of this with the closure, SPEC, and a thunk evaluating SPEC in
// the closure's lexical environment (nil when SPEC is a string or nil). It
// stands in for GNU's CLOSURE_INTERACTIVE slot (eval.c:604-612,
// make-interpreted-closure), which Romacs closures do not have.
defsubr! { name = "#:vm2-set-interactive-form", gnu = "eval.c:604", effect = Global,
fn set_interactive_form(cx, closure: Value, spec: Value, thunk: Value) {
    if cx.kind(closure) != Kind::Closure {
        return Err(Fault::Wrong("closurep", closure));
    }
    cx.set_interactive_spec(closure, spec, thunk)?;
    Ok(closure)
}}

defsubr! { name = "commandp", gnu = "eval.c:2301", effect = Global,
fn commandp(cx, function: Value; optional for_call_interactively: Value) -> Next {
    match command_verdict(cx, function, for_call_interactively)? {
        Verdict::Known(accepted) => Ok(Step::Done(Value::from_bool(accepted))),
        Verdict::Ask(fun) => Ok(Step::Call {
            f: cx.intern("interactive-form"), args: cx.step_vec(&[fun]),
            then: |_, value, _| Ok(Step::Done(Value::from_bool(value != Value::NIL))),
            saved: Vec::new(),
        }),
    }
}}

/// What `commandp` answers without running Lisp.
pub(super) enum Verdict {
    Known(bool),
    /// An `OClosure`, whose interactive form the generic `interactive-form`
    /// computes (eval.c:2330-2345).
    Ask(Value),
}

/// `commandp` of FUNCTION up to its one Lisp call: a caller that walks
/// many candidates loops on it rather than nesting a continuation each.
pub(super) fn command_verdict(
    cx: &mut Leaf<'_>, function: Value, for_call: Value,
) -> std::result::Result<Verdict, Fault> {
    let fun = indirect(cx, function)?;
    let mut generic = false;
    let accepted = match cx.kind(fun) {
        Kind::Subr => subr_intspec(fun).is_some(),
        Kind::Closure => {
            if cx.interactive_spec(fun).is_some() {
                true
            } else {
                // A docstring slot holding no docstring marks an OClosure,
                // such as nadvice's advice.
                generic = oclosure_p(cx, fun);
                false
            }
        }
        Kind::String | Kind::Bytes | Kind::Vector => return Ok(Verdict::Known(for_call == Value::NIL)),
        Kind::Cons => {
            let head = car(cx, fun)?;
            if head == cx.intern("autoload") {
                autoload_interactive(cx, fun)? != Value::NIL
            } else if head == cx.intern("lambda") {
                let interactive = cx.intern("interactive");
                return Ok(Verdict::Known(lambda_interactive(cx, fun, interactive)? != Value::NIL));
            } else {
                return Ok(Verdict::Known(false));
            }
        }
        _ => return Ok(Verdict::Known(false)),
    };
    if accepted { return Ok(Verdict::Known(true)); }
    let property = cx.intern("interactive-form");
    let mut symbol = function;
    while cx.kind(symbol) == Kind::Symbol {
        if get(cx, symbol, property)? != Value::NIL {
            return Err(Fault::Error("Found an 'interactive-form' property!".into()));
        }
        symbol = cx.symbol_function(symbol)?;
    }
    Ok(if generic { Verdict::Ask(fun) } else { Verdict::Known(false) })
}

// ---------------------------------------------------------------------------
// command-modes

// GNU `Fcommand_modes` (data.c:1218-1278). Romacs subrs declare no modes.
defsubr! { name = "command-modes", gnu = "data.c:1218", effect = Reads,
fn command_modes(cx, command: Value) {
    if indirect(cx, command)? == Value::NIL {
        return Ok(Value::NIL);
    }
    // A `command-modes' property anywhere on the alias chain wins.
    let property = cx.intern("command-modes");
    let mut fun = command;
    for _ in 0..=cx.list_limit() {
        if cx.kind(fun) != Kind::Symbol {
            break;
        }
        let modes = get(cx, fun, property)?;
        if modes != Value::NIL {
            return Ok(modes);
        }
        fun = cx.symbol_function(fun)?;
    }
    match cx.kind(fun) {
        Kind::Closure => Ok(cx.interactive_modes(fun)),
        Kind::Cons => {
            let head = car(cx, fun)?;
            if head == cx.intern("autoload") {
                // (nth 3 FUN), the autoload's INTERACTIVE, when it is a list.
                let modes = autoload_interactive(cx, fun)?;
                Ok(if cx.pair(modes).is_some() { modes } else { Value::NIL })
            } else if head == cx.intern("lambda") {
                let interactive = cx.intern("interactive");
                let form = lambda_interactive(cx, fun, interactive)?;
                cdr(cx, cdr(cx, form)?)
            } else {
                Ok(Value::NIL)
            }
        }
        _ => Ok(Value::NIL),
    }
}}

/// eval.c/data.c: a closure whose docstring slot holds neither nil nor a
/// valid docstring (a string, an integer, a (FILE . OFFSET) reference) is
/// an `OClosure`, whose interactive form a generic function computes.
fn oclosure_p(cx: &mut Leaf<'_>, fun: Value) -> bool {
    let doc = cx.closure_document(fun);
    let saved_doc = cx.pair(doc).is_some_and(|(file, offset)|
        matches!(cx.kind(file), Kind::String | Kind::Bytes) && offset.integer_value().is_some());
    doc != Value::NIL && !matches!(cx.kind(doc), Kind::String | Kind::Bytes)
        && doc.integer_value().is_none() && !saved_doc
}
