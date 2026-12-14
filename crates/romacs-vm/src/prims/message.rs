//! GNU editfns.c Fmessage through xdisp.c message3: log the text to the
//! `messages-buffer-name' buffer, then show it unless `inhibit-message'.
//!
//! The Lisp half (lisp/vm/message.el) creates the buffer, runs its mode,
//! and handles partial lines and watched variables. A bare VM installs
//! it on first use; other VMs install it with the prelude.
use super::{Fault, Leaf, Next, Step, Then, Value};
use std::io::Write;

const DOLOG: &str = "romacs--message-dolog";

// GNU has no message catalog yet: MSGID when N is the fixnum 1, else
// MSGID-PLURAL.
defsubr! { name = "ngettext", gnu = "editfns.c:3180", effect = Pure,
fn ngettext(cx, msgid: Value, msgid_plural: Value, n: Value) {
    cx.string_view(msgid)?;
    cx.string_view(msgid_plural)?;
    cx.bigint_value(n).ok_or_else(|| Fault::Wrong("integerp", n))?;
    Ok(if n.integer_value() == Some(1) { msgid } else { msgid_plural })
}}

defsubr! { name = "message", gnu = "editfns.c:3197", effect = Global,
fn message(cx, format_string: Value; rest args) -> Next {
    // GNU message1 (0): nil or "" clears the echo area and logs nothing;
    // in batch, message_to_stderr writes an empty line.
    let empty = cx.string_shape(format_string).is_ok_and(|(len, _)| len == 0);
    if format_string == Value::NIL || empty {
        if !inhibited(cx)? {
            show(cx, Value::NIL)?;
            let noninteractive = cx.intern("noninteractive");
            // HOST(escape): `message` on stderr in batch: a send
            if cx.variable_value(noninteractive)?.unwrap_or(Value::NIL) != Value::NIL { eprintln!(); }
        }
        // message3 first ends a part line printing left in the log; only
        // the installed Lisp half can have left one.
        let end_line = cx.intern("romacs--message-log-end-line");
        if cx.symbol_function(end_line)? != Value::NIL {
            return Ok(Step::Call { f: end_line, args: vec![], then: super::RETURN_SAVED, saved: vec![format_string] });
        }
        return Ok(Step::Done(format_string));
    }
    let mut all = cx.step_vec(&[format_string]);
    all.extend_from_slice(args);
    let format = crate::Primitive::Format.value();
    Ok(Step::Call { f: format, args: all, then: formatted, saved: vec![] })
}}

fn formatted(cx: &mut Leaf<'_>, text: Value, _: &[Value]) -> Next {
    if !logging(cx)? || cx.try_append_whole_message(text)? {
        return logged(cx, Value::NIL, &[text]);
    }
    with_log(cx, LOG_MESSAGE, &[text])
}

const LOG_MESSAGE: Then = |cx, _, saved| {
    Ok(Step::Call { f: cx.intern(DOLOG), args: cx.step_vec(saved), then: logged, saved: cx.step_vec(saved) })
};

/// print.c strout into the echo area: TEXT is logged as part of a line,
/// continuing the one printing left when EXTENDED (`message_buf_print`);
/// then RESULT.
pub(super) fn log_printed(cx: &mut Leaf<'_>, text: Value, extended: bool, result: Value) -> Next {
    if !logging(cx)? { return Ok(Step::Done(result)); }
    let part = if extended { cx.intern("extend") } else { Value::TRUE };
    with_log(cx, LOG_PRINTED, &[text, part, result])
}

const LOG_PRINTED: Then = |cx, _, saved| {
    Ok(Step::Call { f: cx.intern(DOLOG), args: cx.step_vec(&saved[..2]), then: super::RETURN_SAVED, saved: cx.step_vec(&saved[2..]) })
};

// Called with the log buffer current and undo disabled by message.el.
defsubr! { name = "romacs--message-log-append", gnu = "xdisp.c:12333", effect = Global,
fn message_log_append(cx, text: Value, part: Value, limit: Value) {
    let max = limit.index_value();
    cx.append_message_log(text, part != Value::NIL, max)?;
    Ok(Value::NIL)
}}

/// `message_dolog` logs nothing while `message-log-max` is nil.
fn logging(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    let limit = cx.intern("message-log-max");
    Ok(cx.variable_value(limit)?.unwrap_or(Value::NIL) != Value::NIL)
}

/// Run THEN with SAVED, installing the Lisp half on first use.
fn with_log(cx: &mut Leaf<'_>, then: Then, saved: &[Value]) -> Next {
    let dolog = cx.intern(DOLOG);
    if cx.symbol_function(dolog)? != Value::NIL {
        return then(cx, Value::NIL, saved);
    }
    let form = super::lisp_half(cx, "vm/message.el")?;
    Ok(Step::Call { f: cx.intern("eval"), args: vec![form, Value::TRUE], then, saved: cx.step_vec(saved) })
}

fn logged(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let text = saved[0];
    if !inhibited(cx)? {
        show(cx, text)?;
        let noninteractive = cx.intern("noninteractive");
        if crate::host::messages_to_stderr() || cx.variable_value(noninteractive)?.unwrap_or(Value::NIL) != Value::NIL {
            write_to_stderr(cx.string_ref(text).ok_or_else(|| Fault::Wrong("stringp", text))?);
        }
    }
    Ok(Step::Done(text))
}

pub(crate) fn write_to_stderr(text: crate::lstring::StrView<'_>) {
    let bytes = text.external_bytes();
    // HOST(escape): hold stderr for this whole batch message
    let mut err = std::io::stderr().lock();
    // HOST(escape): write the message and its newline
    let _ = err.write_all(&bytes).and_then(|()| err.write_all(b"\n"));
}

fn inhibited(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    let inhibit = cx.intern("inhibit-message");
    Ok(cx.variable_value(inhibit)?.unwrap_or(Value::NIL) != Value::NIL)
}

/// The echo area holds the last message; nil clears it.
fn show(cx: &mut Leaf<'_>, text: Value) -> std::result::Result<(), Fault> {
    let echo = cx.vm_mut().own_symbol(crate::prim::ECHO_AREA_MESSAGE);
    cx.store_variable(echo, text)
}
