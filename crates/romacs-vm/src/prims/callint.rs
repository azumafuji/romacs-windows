//! The command-loop entry points of GNU src/callint.c (`call-interactively`,
//! `funcall-interactively`, `prefix-numeric-value`) use data.c's
//! `interactive-form` (`commandp.rs`), called through its symbol.
//!
//! All of them may run Lisp, so they are T2 call-request state machines
//! (PRIMITIVE-DOCTRINE section 3): every Value needed after a callback is a
//! saved register of the continuation activation, never a Rust local.
use super::{Fault, Leaf, Next, Out, Step, Value};
use crate::known::Known;
use crate::prim::leaf::Kind;
use super::commandp::{assq, car, cdr, form_of, get, indirect};
use super::intspec::{Spec, subr_intspec};

/// The elements of a proper list, as `Fapply` spreads them (eval.c
/// `list_length`): a non-list value signals `(wrong-type-argument listp
/// VALUE)`, a dotted list names its final tail (recorded: `'(1 . 2)` signals
/// `(wrong-type-argument listp 2)`), a cycle signals `(circular-list LIST)`.
fn proper_list(cx: &Leaf<'_>, list: Value) -> std::result::Result<Vec<Value>, Fault> {
    let mut out = Vec::new();
    let mut tail = list;
    while let Some((head, rest)) = cx.pair(tail) {
        out.push(head);
        if out.len() > cx.list_limit() {
            return Err(Fault::Circular(list));
        }
        tail = rest;
    }
    if tail != Value::NIL {
        return Err(Fault::Wrong("listp", tail));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// prefix-numeric-value

defsubr! { name = "prefix-numeric-value", gnu = "callint.c:803", effect = Pure,
fn prefix_numeric_value(cx, raw: Value) -> Value {
    prefix_numeric(cx, raw)
}}

/// GNU `Fprefix_numeric_value` (callint.c:810-823).
pub(super) fn prefix_numeric(cx: &mut Leaf<'_>, raw: Value) -> Value {
    if raw == Value::NIL {
        return Value::expect_fixnum(1);
    }
    if raw == cx.intern("-") {
        return Value::expect_fixnum(-1);
    }
    if let Some((head, _)) = cx.pair(raw) {
        if head.integer_value().is_some() {
            return head;
        }
    } else if raw.integer_value().is_some() {
        return raw;
    }
    Value::expect_fixnum(1)
}

// ---------------------------------------------------------------------------
// funcall-interactively

// GNU's `called-interactively-p' looks for this call in the backtrace.
// Keep the call visible to Lisp (ledger/divergences VM2-CALLINT1).
defsubr! { name = "funcall-interactively", gnu = "callint.c:239", effect = Global,
fn funcall_interactively(cx, function: Value; rest args) -> Step {
    Step::Call { f: function, args: args.to_vec(), then: super::RETURNED, saved: vec![] }
}}

// ---------------------------------------------------------------------------
// call-interactively

// Saved registers of the call-interactively walk.
const FUNCTION: usize = 0;
const RECORD: usize = 1;
const KEYS: usize = 2; // the KEYS vector, or nil for this-command-keys
const PREFIX: usize = 3; // current-prefix-arg at entry
const SAVED_VARS: usize = 4; // this-command, this-original-command, real-this-command, last-command
const SPEC: usize = 8;
const POS: usize = 9; // byte offset into SPEC
const NEXT_EVENT: usize = 10;
const ARGS: usize = 11; // reversed argument list
const HISTORY: usize = 12; // reversed command-history items
const FLAGS: usize = 13; // RECORD_THEN_FAIL | ARG_FROM_TTY
const POSITION_ARGS: usize = 14;
const STREAM: usize = 15; // the input stream the command variables were saved from
const WIDTH: usize = 16;
const RECORD_THEN_FAIL: usize = 1;
const ARG_FROM_TTY: usize = 2;

defsubr! { name = "call-interactively", gnu = "callint.c:256", effect = Global,
fn call_interactively(cx, function: Value; optional record_flag: Value, keys: Value) -> Next {
    // callint.c:282-299, in GNU's order: save the command variables, check
    // KEYS (CHECK_VECTOR), take the prefix, then ask `interactive-form'
    // through its symbol (so advice on it applies).
    // The command variables and the prefix are the current input stream's
    // cells; they are restored into that stream (`run_command`).
    let mut saved = vec![Value::NIL; WIDTH];
    let (context, stream) = cx.command_context();
    saved[SAVED_VARS..SAVED_VARS + 4].copy_from_slice(&context[..4]);
    saved[STREAM] = stream;
    if keys != Value::NIL && cx.kind(keys) != Kind::Vector {
        return Err(Fault::Wrong("vectorp", keys));
    }
    saved[FUNCTION] = function;
    saved[RECORD] = record_flag;
    saved[KEYS] = keys;
    saved[PREFIX] = context[4];
    saved[POS] = Value::expect_fixnum(0);
    saved[NEXT_EVENT] = Value::expect_fixnum(0);
    saved[FLAGS] = Value::expect_fixnum(0);
    let f = cx.known_symbol(Known::InteractiveForm);
    if crate::prim::name(cx.symbol_function(f)?) == Some("interactive-form") {
        // `interactive-form' is the primitive: its answer in this leaf, a
        // subr's string spec read in place (`spec_bytes'), unless it would
        // call Lisp (an autoload, an OClosure).
        if let Some(target) = spec_target(cx, function)? {
            if self_insert_spec(cx, target)? {
                let prefix = spec_variable(cx, Known::CurrentPrefixArg)?;
                let count = prefix_numeric(cx, prefix);
                let event = spec_variable(cx, Known::LastCommandEvent)?;
                let values = cx.list(&[count, event]);
                return got_values(cx, values, &saved);
            }
            if let Some(spec) = plain_subr_spec(cx, target) {
                saved[SPEC] = target;
                return prefix_codes_in(cx, saved, spec);
            }
        }
        if let Step::Done(form) = form_of(cx, function)? {
            return got_form(cx, form, &saved);
        }
    }
    Ok(Step::Call { f, args: vec![function], then: got_form, saved })
}}

/// The function FUNCTION's alias chain ends in, when no symbol on the way
/// has an `interactive-form' property: the one whose own spec
/// `interactive-form' reads. None for a void chain or one with a property.
fn spec_target(cx: &mut Leaf<'_>, function: Value) -> std::result::Result<Option<Value>, Fault> {
    let property = cx.known_symbol(Known::InteractiveForm);
    let mut fun = function;
    for _ in 0..=cx.symbol_limit() {
        if fun == Value::NIL { return Ok(None); }
        if cx.kind(fun) != Kind::Symbol { return Ok(Some(fun)); }
        if get(cx, fun, property)? != Value::NIL { return Ok(None); }
        fun = cx.symbol_function(fun)?;
    }
    Ok(None)
}

/// TARGET's spec when it is a subr whose spec is codes, not a Lisp form.
fn plain_subr_spec(cx: &Leaf<'_>, target: Value) -> Option<&'static [u8]> {
    if cx.kind(target) != Kind::Subr { return None; }
    let Spec::Codes(spec) = subr_intspec(target)? else { return None };
    Some(spec.as_bytes())
}

/// Whether TARGET is `self-insert-command`, whose Lisp spec is answered
/// here while the functions it calls are the primitives.
fn self_insert_spec(cx: &mut Leaf<'_>, target: Value) -> std::result::Result<bool, Fault> {
    if crate::prim::name(target) != Some("self-insert-command") {
        return Ok(false);
    }
    for (name, symbol) in [("eval", Known::Eval), ("list", Known::List), ("prefix-numeric-value", Known::PrefixNumericValue)] {
        let symbol = cx.known_symbol(symbol);
        if crate::prim::name(cx.symbol_function(symbol)?) != Some(name) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn spec_variable(cx: &mut Leaf<'_>, name: Known) -> std::result::Result<Value, Fault> {
    let symbol = cx.known_symbol(name);
    cx.variable_value(symbol)?.ok_or_else(|| Fault::VoidVariable(symbol))
}

fn got_form(cx: &mut Leaf<'_>, form: Value, saved: &[Value]) -> Next {
    let function = saved[FUNCTION];
    if cx.pair(form).is_none() {
        return Err(Fault::Wrong("commandp", function));
    }
    let specs = car(cx, cdr(cx, form)?)?;
    // `(interactive)': GNU's `Feval' of nil is nil, and enters no Lisp.
    if specs == Value::NIL { return got_values(cx, Value::NIL, saved); }
    let mut saved = saved.to_vec();
    if !matches!(cx.kind(specs), Kind::String | Kind::Bytes) {
        // callint.c:309-340: evaluate the spec. GNU evaluates it in an
        // interpreted closure's lexical environment; Romacs calls the closure's
        // registered spec thunk, compiled in that same environment, when the
        // spec is the closure's own. Any other spec (an `interactive-form'
        // property, a lambda list, a subr's) is evaluated as GNU does for a
        // non-closure: `(eval SPEC nil)'.
        let target = indirect(cx, function)?;
        if cx.kind(target) == Kind::Closure && let Some((own, thunk)) = cx.interactive_spec(target)
            && own == specs && thunk != Value::NIL
        {
            return Ok(Step::Call { f: thunk, args: vec![], then: got_values, saved });
        }
        let eval = cx.intern("eval");
        return Ok(Step::Call { f: eval, args: vec![specs, Value::NIL], then: got_values, saved });
    }
    // callint.c:343-349 copies the string first, so a prefix callback (`^')
    // that edits the spec cannot change the codes still to be read.
    let multibyte = cx.kind(specs) == Kind::String;
    let bytes = cx.string_bytes(specs)?;
    saved[SPEC] = cx.make_string(bytes, multibyte);
    prefix_codes(cx, saved)
}

/// For a non-string spec, RECORD-FLAG adds the call to `command-history'
/// before `funcall-interactively' runs the command (callint.c:322-333).
fn got_values(cx: &mut Leaf<'_>, values: Value, saved: &[Value]) -> Next {
    let mut saved = saved.to_vec();
    let args = proper_list(cx, values)?;
    saved[ARGS] = cx.list(&args.iter().rev().copied().collect::<Vec<_>>());
    if saved[RECORD] != Value::NIL {
        let mut quoted: Vec<Value> = args.iter().map(|&a| quotify(cx, a)).collect();
        fix_command(cx, saved[FUNCTION], &mut quoted)?;
        quoted.insert(0, saved[FUNCTION]);
        let item = cx.list(&quoted);
        return add_to_history(cx, item, saved);
    }
    run_command(cx, &saved)
}

/// GNU `fix_command` (callint.c:175-197): an `interactive-args` alist on the
/// command's symbol replaces recorded values by index.
fn fix_command(cx: &mut Leaf<'_>, function: Value, values: &mut [Value]) -> std::result::Result<(), Fault> {
    if values.is_empty() || cx.kind(function) != Kind::Symbol {
        return Ok(());
    }
    let key = cx.intern("interactive-args");
    let reps = get(cx, function, key)?;
    if cx.pair(reps).is_none() {
        return Ok(());
    }
    for (i, value) in values.iter_mut().enumerate() {
        let rep = assq(cx, Value::expect_fixnum(i), reps)?;
        if let Some((_, form)) = cx.pair(rep) {
            *value = form;
        }
    }
    Ok(())
}

/// GNU `quotify_arg` (callint.c:127-135).
fn quotify(cx: &mut Leaf<'_>, v: Value) -> Value {
    if cx.pair(v).is_some() || (cx.kind(v) == Kind::Symbol && v != Value::NIL && v != Value::TRUE) {
        let quote = cx.intern("quote");
        cx.list(&[quote, v])
    } else {
        v
    }
}

fn add_to_history(cx: &mut Leaf<'_>, item: Value, saved: Vec<Value>) -> Next {
    // calln (Qadd_to_history, Qcommand_history, ITEM, Qnil, Qt).
    let f = cx.intern("add-to-history");
    let history = cx.intern("command-history");
    if cx.symbol_function(f)? != Value::NIL {
        return Ok(Step::Call { f, args: vec![history, item, Value::NIL, Value::TRUE], then: recorded, saved });
    }
    // Before subr.el loads, implement its KEEP-ALL t case (subr.el:2703-2735).
    keep_all_history(cx, history, item)?;
    recorded(cx, Value::NIL, &saved)
}

fn keep_all_history(cx: &mut Leaf<'_>, var: Value, item: Value) -> std::result::Result<(), Fault> {
    let key = cx.intern("history-length");
    let mut maxelt = get(cx, var, key)?;
    if maxelt == Value::NIL {
        maxelt = cx.variable_value(key)?.unwrap_or(Value::NIL);
    }
    let history = cx.variable_value(var)?.ok_or_else(|| Fault::VoidVariable(var))?;
    if history != Value::NIL && cx.pair(history).is_none() {
        return Ok(());
    }
    let duplicates = cx.intern("history-delete-duplicates");
    if cx.variable_value(duplicates)?.unwrap_or(Value::NIL) != Value::NIL {
        return Err(unsupported("history-delete-duplicates"));
    }
    let mut history = cx.cons(item, history);
    if let Some(max) = maxelt.integer_value() {
        if max <= 0 {
            history = Value::NIL;
        } else {
            let mut tail = history;
            for _ in 1..max {
                match cx.pair(tail) {
                    Some((_, rest)) => tail = rest,
                    None => break,
                }
            }
            if cx.pair(tail).is_some() {
                cx.setcdr(tail, Value::NIL)?;
            }
        }
    }
    cx.variable_set(var, history)
}

fn recorded(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    if saved[FLAGS].saved_index() & RECORD_THEN_FAIL != 0 {
        super::buffer_state::barf_if_read_only(cx, Value::NIL)?;
    }
    run_command(cx, saved)
}

/// Restore the command variables (callint.c:792-795) into the stream they
/// were saved from, which an interactive spec may have switched away from,
/// and call `funcall-interactively` through its symbol with the arguments.
fn run_command(cx: &mut Leaf<'_>, saved: &[Value]) -> Next {
    cx.restore_command_context(saved[STREAM], [saved[SAVED_VARS], saved[SAVED_VARS + 1], saved[SAVED_VARS + 2], saved[SAVED_VARS + 3]])?;
    // The arguments were pushed last first: read them so, then turn them.
    let mut args = Vec::with_capacity(8);
    args.push(saved[FUNCTION]);
    let mut tail = saved[ARGS];
    let mut positions = saved[POSITION_ARGS];
    while let Some((head, rest)) = cx.pair(tail) {
        let (position, next) = cx.pair(positions).unwrap_or((Value::NIL, Value::NIL));
        let value = if position == Value::NIL { head } else {
            match cx.marker_position(head) {
                Some(Some(position)) => Value::expect_fixnum(position),
                _ => head,
            }
        };
        args.push(value);
        positions = next;
        tail = rest;
    }
    args[1..].reverse();
    let f = cx.known_symbol(Known::FuncallInteractively);
    Ok(Step::Call { f, args, then: super::RETURNED, saved: vec![] })
}

/// The spec's codes: a subr's own spec in place (`plain_subr_spec`), else
/// the copy of the string `got_form` made.
fn spec_bytes(cx: &Leaf<'_>, saved: &[Value]) -> std::result::Result<std::borrow::Cow<'static, [u8]>, Fault> {
    let spec = saved[SPEC];
    if let Some(codes) = plain_subr_spec(cx, spec) {
        return Ok(std::borrow::Cow::Borrowed(codes));
    }
    Ok(std::borrow::Cow::Owned(cx.string_bytes(spec)?))
}

/// The KEYS vector (callint.c:286-292): the argument, else this-command-keys.
fn keys(cx: &Leaf<'_>, saved: &[Value]) -> std::result::Result<Vec<Value>, Fault> {
    let keys = saved[KEYS];
    if keys == Value::NIL { return Ok(cx.command_keys().to_vec()); }
    Ok(if cx.kind(keys) == Kind::Vector { cx.vector_values(keys)? } else { vec![] })
}

fn next_event(cx: &Leaf<'_>, keys: &[Value], start: usize) -> usize {
    keys[start..].iter().position(|&k| cx.pair(k).is_some()).map_or(keys.len(), |i| start + i)
}

/// The special leading characters `+ * - @ ^` (callint.c:358-411).
fn prefix_codes(cx: &mut Leaf<'_>, saved: Vec<Value>) -> Next {
    let spec = spec_bytes(cx, &saved)?;
    prefix_codes_in(cx, saved, &spec)
}

/// `prefix_codes` of SPEC, the spec's codes already read.
fn prefix_codes_in(cx: &mut Leaf<'_>, mut saved: Vec<Value>, spec: &[u8]) -> Next {
    if saved[POS].saved_index() == 0 && !inhibit_mouse_event_check(cx)? {
        // The first event with parameters (EVENT_HAS_PARAMETERS is CONSP).
        let first = if saved[KEYS] == Value::NIL {
            next_event(cx, cx.command_keys(), 0)
        } else {
            next_event(cx, &keys(cx, &saved)?, 0)
        };
        saved[NEXT_EVENT] = Value::expect_fixnum(first);
    }
    let mut pos = saved[POS].saved_index();
    while let Some(&c) = spec.get(pos) {
        match c {
            b'+' => return Err(Fault::Error("‘+’ is not used in ‘interactive’ for ordinary commands".into())),
            b'*' => {
                let read_only = cx.known_symbol(Known::BufferReadOnly);
                if cx.variable_value(read_only)?.unwrap_or(Value::NIL) != Value::NIL {
                    let recording = saved[RECORD] != Value::NIL;
                    if !recording || spec[pos + 1..].iter().any(|b| !b"rRpP\n".contains(b)) {
                        super::buffer_state::barf_if_read_only(cx, Value::NIL)?;
                    }
                    if recording {
                        saved[FLAGS] = Value::expect_fixnum(saved[FLAGS].saved_index() | RECORD_THEN_FAIL);
                    }
                }
            }
            b'-' => {}
            b'@' => {
                let keys = keys(cx, &saved)?;
                let event = keys.get(saved[NEXT_EVENT].saved_index()).copied().unwrap_or(Value::NIL);
                let window = cx.pair(event).and_then(|(_, w)| cx.pair(w)).and_then(|(w, _)| cx.pair(w)).map(|(w, _)| w);
                if window.is_some_and(|w| cx.kind(w) == Kind::Window) {
                    return Err(unsupported("@ with a window event"));
                }
            }
            b'^' => {
                // `call0 (Qhandle_shift_selection)'. GNU always has it (simple.el
                // is preloaded); in a Romacs world without simple.el it is void and
                // the shift-selection step is skipped (VM2-CALLINT1).
                let f = cx.known_symbol(Known::HandleShiftSelection);
                if cx.symbol_function(f)? != Value::NIL && !shift_selection_idle(cx)? {
                    saved[POS] = Value::expect_fixnum(pos + 1);
                    return Ok(Step::Call { f, args: vec![], then: resume_prefix, saved });
                }
            }
            _ => break,
        }
        pos += 1;
    }
    saved[POS] = Value::expect_fixnum(pos);
    arg_codes(cx, saved, spec)
}

/// Whether simple.el's `handle-shift-selection', still the world's own,
/// would do nothing: the keys were not shift-translated under
/// `shift-select-mode', and no region is active only for shift selection
/// (`transient-mark-mode' `(only . OLD)').
fn shift_selection_idle(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    if !cx.typing_function_own(Known::HandleShiftSelection) { return Ok(false); }
    let value = |cx: &mut Leaf<'_>, name: Known| -> std::result::Result<Value, Fault> {
        let symbol = cx.known_symbol(name);
        Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL))
    };
    let shifted = value(cx, Known::ShiftSelectMode)? != Value::NIL && value(cx, Known::ThisCommandKeysShiftTranslated)? != Value::NIL;
    let mode = value(cx, Known::TransientMarkMode)?;
    let only = cx.known_symbol(Known::Only);
    Ok(!shifted && cx.pair(mode).is_none_or(|(head, _)| head != only))
}

/// callint.c `DEFVAR_BOOL` `inhibit-mouse-event-check` (default false).
fn inhibit_mouse_event_check(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    let symbol = cx.known_symbol(Known::InhibitMouseEventCheck);
    Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL) != Value::NIL)
}

fn resume_prefix(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    prefix_codes(cx, saved.to_vec())
}

fn unsupported(what: &str) -> Fault {
    Fault::Error(format!("call-interactively: {what} is not supported in VM2 yet"))
}

fn push(cx: &mut Leaf<'_>, saved: &mut [Value], arg: Value, history: Value) {
    saved[ARGS] = cx.cons(arg, saved[ARGS]);
    saved[HISTORY] = cx.cons(history, saved[HISTORY]);
    saved[POSITION_ARGS] = cx.cons(Value::NIL, saved[POSITION_ARGS]);
}

fn push_position(cx: &mut Leaf<'_>, saved: &mut [Value], arg: Value, history: Value) -> std::result::Result<(), Fault> {
    push(cx, saved, arg, history);
    cx.setcar(saved[POSITION_ARGS], Value::TRUE)?;
    Ok(())
}

fn call_form(cx: &mut Leaf<'_>, name: &str) -> Value {
    let f = cx.intern(name);
    cx.list(&[f])
}

/// An event with parameters, unless mouse event checks are inhibited.
fn push_event(cx: &mut Leaf<'_>, saved: &mut [Value]) -> std::result::Result<(), Fault> {
    let keys = keys(cx, saved)?;
    let next = saved[NEXT_EVENT].saved_index();
    let Some(&event) = keys.get(next) else {
        let function = saved[FUNCTION];
        let name = if cx.kind(function) == Kind::Symbol { cx.symbol_name(function)? } else { "command".into() };
        return Err(Fault::Error(format!("{name} must be bound to an event with parameters")));
    };
    let after = if inhibit_mouse_event_check(cx)? { next + 1 } else { next_event(cx, &keys, next + 1) };
    saved[NEXT_EVENT] = Value::expect_fixnum(after);
    let history = quotify(cx, event);
    push(cx, saved, event, history);
    Ok(())
}

fn prompt_end(spec: &[u8], pos: usize) -> usize {
    spec[pos + 1..].iter().position(|&b| b == b'\n').map_or(spec.len(), |i| pos + 1 + i)
}

fn prompt_message(cx: &mut Leaf<'_>, prompt: &[u8]) -> Out {
    let template = cx.make_string(prompt.to_vec(), crate::environment::multibyte(prompt));
    cx.format_message(template, &[])
}

/// Save the current line for a region or buffer query. A direct reader
/// returns to the end of its prompt instead.
fn request_argument(cx: &mut Leaf<'_>, mut saved: Vec<Value>, code: u8, pos: usize, prompt: &[u8]) -> Next {
    if code == b'R' {
        saved[POS] = Value::expect_fixnum(pos);
        let f = cx.intern("use-region-p");
        return Ok(Step::Call { f, args: vec![], then: region_p, saved });
    }
    if matches!(code, b'b' | b'B') {
        saved[POS] = Value::expect_fixnum(pos);
        let current = cx.current_buffer()?;
        if code == b'b' && cx.windows().window_minibuffer_p(Value::NIL)? == Value::NIL {
            return buffer_default(cx, current, &saved);
        }
        let f = cx.intern("other-buffer");
        return Ok(Step::Call { f, args: vec![current, Value::NIL, Value::NIL], then: buffer_default, saved });
    }
    let message = prompt_message(cx, prompt)?;
    let (f, args) = match code {
        b's' => {
            let f = crate::prim::subr_named("read-string").expect("read-string subr");
            (f, vec![message, Value::NIL, Value::NIL, Value::NIL, Value::NIL])
        }
        b'C' | b'v' => {
            let f = cx.intern(if code == b'C' { "read-command" } else { "read-variable" });
            (f, vec![message, Value::NIL])
        }
        _ => {
            let lambda = cx.intern("lambda");
            let [default, mustmatch, initial, predicate] = match code {
                b'D' => {
                    let directory = cx.variable_or_nil("default-directory")?;
                    [directory, lambda, Value::NIL, cx.intern("file-directory-p")]
                }
                b'f' => [Value::NIL, lambda, Value::NIL, Value::NIL],
                b'F' => [Value::NIL; 4],
                _ => [Value::NIL, Value::NIL, cx.make_string(vec![], false), Value::NIL],
            };
            (cx.intern("read-file-name"), vec![message, Value::NIL, default, mustmatch, initial, predicate])
        }
    };
    saved[POS] = Value::expect_fixnum(pos + 1 + prompt.len());
    Ok(Step::Call { f, args, then: read_argument, saved })
}

fn invalid_code(rest: &[u8]) -> Fault {
    if b"ackKMnNSxXzZ".contains(&rest[0]) {
        return unsupported(&format!("the input-reading code `{}'", char::from(rest[0])));
    }
    let shown = String::from_utf8_lossy(rest).chars().next().unwrap_or('\u{fffd}');
    let letter = u32::from(shown);
    Fault::Error(format!("Invalid control letter ‘{shown}’ (#o{letter:03o}, #x{letter:04x}) in interactive calling string"))
}

/// One code letter per line (callint.c:449-762), from byte POS onward.
fn arg_codes(cx: &mut Leaf<'_>, mut saved: Vec<Value>, spec: &[u8]) -> Next {
    let mut pos = saved[POS].saved_index();
    while pos < spec.len() {
        let line_end = prompt_end(spec, pos);
        let prompt = &spec[pos + 1..line_end];
        if prompt.contains(&b'%') {
            return Err(unsupported("a `%' in an interactive prompt"));
        }
        let prefix = saved[PREFIX];
        match (spec[pos], prefix == Value::NIL) {
            (b'i', _) | (b'Z', true) => push(cx, &mut saved, Value::NIL, Value::NIL),
            (b'P', _) => {
                let history = quotify(cx, prefix);
                push(cx, &mut saved, prefix, history);
            }
            (b'p', _) | (b'N', false) => {
                let n = prefix_numeric(cx, prefix);
                push(cx, &mut saved, n, n);
            }
            (b'd', _) => {
                let point = Value::expect_fixnum(cx.point()?);
                let h = call_form(cx, "point");
                push(cx, &mut saved, point, h);
            }
            (b'm', _) => {
                cx.editor_checked_mark(false)?;
                let mark = cx.editor_mark_marker()?;
                let h = call_form(cx, "mark");
                push_position(cx, &mut saved, mark, h)?;
            }
            (b'r', _) => push_region(cx, &mut saved, false)?,
            (b'e', _) => push_event(cx, &mut saved)?,
            (b'U', _) => {
                push(cx, &mut saved, Value::NIL, Value::NIL);
                saved[FLAGS] = Value::expect_fixnum(saved[FLAGS].saved_index() | ARG_FROM_TTY);
            }
            (b'R' | b'b' | b'B' | b'D' | b'f' | b'F' | b'G' | b's' | b'C' | b'v', _) => {
                return request_argument(cx, saved, spec[pos], pos, prompt);
            }
            _ => return Err(invalid_code(&spec[pos..])),
        }
        pos = (line_end + 1).min(spec.len());
    }
    saved[POS] = Value::expect_fixnum(pos);
    finish(cx, saved)
}

/// Read a buffer name after choosing the default.
fn buffer_default(cx: &mut Leaf<'_>, default: Value, saved: &[Value]) -> Next {
    let spec = spec_bytes(cx, saved)?;
    let pos = saved[POS].saved_index();
    let line_end = prompt_end(&spec, pos);
    let message = prompt_message(cx, &spec[pos + 1..line_end])?;
    let mustmatch = Value::from_bool(spec[pos] == b'b');
    let mut saved = saved.to_vec();
    saved[POS] = Value::expect_fixnum(line_end);
    let f = cx.intern("read-buffer");
    Ok(Step::Call { f, args: vec![message, default, mustmatch, Value::NIL], then: read_argument, saved })
}

/// An argument read from the user: it varies == 0, so the call is
/// `arg_from_tty` and the history quotes the value. Continue after its line.
fn read_argument(cx: &mut Leaf<'_>, value: Value, saved: &[Value]) -> Next {
    let mut saved = saved.to_vec();
    let history = quotify(cx, value);
    push(cx, &mut saved, value, history);
    saved[FLAGS] = Value::expect_fixnum(saved[FLAGS].saved_index() | ARG_FROM_TTY);
    let spec = spec_bytes(cx, &saved)?;
    let pos = saved[POS].saved_index();
    saved[POS] = Value::expect_fixnum((pos + 1).min(spec.len()));
    arg_codes(cx, saved, &spec)
}

fn push_region(cx: &mut Leaf<'_>, saved: &mut [Value], optional: bool) -> std::result::Result<(), Fault> {
    let mark_position = cx.editor_checked_mark(true)?.integer_value().unwrap();
    let mark = cx.editor_mark_marker()?;
    let point_position = cx.point()?;
    let point = cx.editor_point_marker()?;
    let (begin, end) = if point_position < mark_position { (point, mark) } else { (mark, point) };
    let h_begin = call_form(cx, if optional { "use-region-beginning" } else { "region-beginning" });
    let h_end = call_form(cx, if optional { "use-region-end" } else { "region-end" });
    push_position(cx, saved, begin, h_begin)?;
    push_position(cx, saved, end, h_end)?;
    Ok(())
}

fn region_p(cx: &mut Leaf<'_>, active: Value, saved: &[Value]) -> Next {
    let mut saved = saved.to_vec();
    if active == Value::NIL {
        let begin = call_form(cx, "use-region-beginning");
        let end = call_form(cx, "use-region-end");
        push(cx, &mut saved, Value::NIL, begin);
        push(cx, &mut saved, Value::NIL, end);
    } else {
        push_region(cx, &mut saved, true)?;
    }
    let spec = spec_bytes(cx, &saved)?;
    let pos = saved[POS].saved_index();
    saved[POS] = Value::expect_fixnum((prompt_end(&spec, pos) + 1).min(spec.len()));
    arg_codes(cx, saved, &spec)
}

/// callint.c:763-801: record, fail if `*` deferred it, restore, call.
fn finish(cx: &mut Leaf<'_>, saved: Vec<Value>) -> Next {
    let from_tty = saved[FLAGS].saved_index() & ARG_FROM_TTY != 0;
    if from_tty || saved[RECORD] != Value::NIL {
        let mut items = vec![saved[FUNCTION]];
        let mut tail = saved[HISTORY];
        let mut reversed = Vec::new();
        while let Some((head, rest)) = cx.pair(tail) {
            reversed.push(head);
            tail = rest;
        }
        items.extend(reversed.into_iter().rev());
        let item = cx.list(&items);
        return add_to_history(cx, item, saved);
    }
    recorded(cx, Value::NIL, &saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vm;

    #[test]
    fn bare_commands_and_empty_codes_have_distinct_interactive_forms() {
        let mut vm = Vm::new();
        let value = vm.eval_source_raw("(list (interactive-form 'ignore) (interactive-form 'widen)
            (interactive-form 'car) (commandp 'ignore) (commandp 'widen) (commandp 'car))").unwrap();
        assert_eq!(vm.display(value).unwrap(), r#"((interactive nil) (interactive "") nil t t nil)"#);
    }

    /// Every subr's interactive form that is Lisp, `(...)`, reads without the
    /// permission, as `call-interactively` reads it in a leaf: no `\N{NAME}`
    /// by name in them.
    #[test]
    fn subr_interactive_forms_read_without_lisp() {
        let mut vm = Vm::new();
        let mut forms = 0;
        for index in 0.. {
            if crate::prim::descriptor(index).is_none() { break }
            let spec = match subr_intspec(Value::reference(index, 6)) {
                Some(Spec::Form(spec)) => spec,
                Some(Spec::Codes(codes)) => {
                    assert!(!codes.starts_with('('), "{codes}");
                    continue;
                }
                Some(Spec::Bare) | None => continue,
            };
            assert!(spec.starts_with('('), "{spec}");
            let string = vm.make_lisp_string(spec.as_bytes().to_vec(), true);
            let end = vm.str_view(string).unwrap().len();
            assert!(matches!(vm.read_string_unlent(string, 0, end), Ok(Some(_))), "{spec}");
            forms += 1;
        }
        assert!(forms > 0, "no interactive form is Lisp");
    }
}
