use super::{Kind, Leaf, Next, Out, Step, Value};
use crate::prim::Fault;
defsubr! { name = "generate-new-buffer-name", gnu = "buffer.c:1252", effect = Reads,
fn generate_new_buffer_name(cx, name: Value; optional ignore: Value) {
    generate(cx, name, ignore)
}}

/// `Fgenerate_new_buffer_name`: NAME if no live buffer has it (or it is
/// IGNORE), else NAME<2>, NAME<3>...; a name starting with a space first
/// tries NAME-N with N from `get_random` () % 1000000. The random name only
/// spares the search, so a world build, which tracks the random state,
/// searches: a temporary buffer made inside another (`with-temp-buffer`
/// in `with-temp-buffer`) is named the same in every build.
fn generate(cx: &mut Leaf<'_>, name: Value, ignore: Value) -> Out {
    // The usual case, NAME free, decided on NAME's own text; IGNORE, a
    // symbol or a string, is checked first, as GNU checks it.
    let ignore_typed = cx.is_readable_string(ignore) || cx.symbol_name_ref(ignore).is_ok();
    if ignore_typed
        && let Some(text) = cx.string_ref(name).and_then(|view| view.as_str())
        && !cx.buffer_name_exists(text) {
        return Ok(name);
    }
    generate_checked(cx, name, ignore)
}

fn generate_checked(cx: &mut Leaf<'_>, name: Value, ignore: Value) -> Out {
    let view = cx.string_view(name)?;
    // A symbol's name as `symbol-name' gives it, never its escaped key.
    let ignored = cx.with_text(ignore, |text| (text.bytes.to_vec(), text.chars))?;
    let allowed = |bytes: &[u8], chars: usize| bytes == ignored.0 && chars == ignored.1;
    let multibyte = view.is_multibyte();
    let exists = |cx: &Leaf<'_>, bytes: &[u8]| {
        let candidate = crate::lstring::StrView { bytes, chars: 0, multibyte };
        cx.buffer_name_exists(&crate::buffer::buffer_name_from_view(&candidate))
    };
    if (ignore != Value::NIL && allowed(&view.bytes, view.chars)) || !exists(cx, &view.bytes) {
        return Ok(name);
    }
    let mut base = view.bytes;
    let mut chars = view.chars;
    if base.first() == Some(&b' ') && !cx.random_tracked() {
        let suffix = format!("-{}", cx.random_bits() % 1_000_000);
        chars += suffix.len();
        base.extend_from_slice(suffix.as_bytes());
        if !exists(cx, &base) {
            return Ok(cx.buffer_name_string(name, base, multibyte));
        }
    }
    let key = crate::lstring::StrView { bytes: &base, chars, multibyte };
    let mut counter = cx.first_buffer_suffix(&key);
    // IGNORE compares the original storage bytes and character count.
    if let Some(rest) = ignored.0.strip_prefix(base.as_slice())
        && chars + rest.len() == ignored.1
        && let Some(number) = crate::buffer::suffixes::parse_suffix(rest)
    {
        counter = counter.min(number);
    }
    base.extend_from_slice(format!("<{counter}>").as_bytes());
    Ok(cx.buffer_name_string(name, base, multibyte))
}

fn name_of(cx: &mut Leaf<'_>, buffer: Value) -> Value {
    cx.buffer_name_of(buffer).unwrap_or(Value::NIL)
}

// Saved registers: the name rename-buffer was asked for, then UNIQUE.
defsubr! { name = "rename-buffer", gnu = "buffer.c:1689", effect = Global,
fn rename_buffer(cx, newname: Value; optional unique: Value) -> Next {
    let buffer = cx.current_buffer()?;
    let old = name_of(cx, buffer);
    if !matches!(cx.kind(newname), Kind::String | Kind::Bytes) { return Err(Fault::Wrong("stringp", newname)); }
    let requested = newname;
    let text = cx.buffer_name_text(newname)?;
    if text.is_empty() { return Err(Fault::Error("Empty string is invalid as a buffer name".into())); }
    let existing = cx.lifecycle_get(newname)?;
    let (name, string) = if existing == Value::NIL {
        (text, newname)
    } else {
        if unique == Value::NIL && existing == buffer { return Ok(Step::Done(old)); }
        if unique == Value::NIL {
            // error () formats through format-message.
            let template = cx.string("Buffer name `%s' is in use");
            let message = cx.format_message(template, &[newname])?;
            let data = cx.cons(message, Value::NIL);
            return Err(Fault::Signal(cx.intern("error"), data));
        }
        let generated = generate(cx, newname, old)?;
        (cx.buffer_name_text(generated)?, generated)
    };
    // Frename_buffer keeps the string it names the buffer with.
    cx.rename_buffer_model(buffer, &name, string)?;
    // An auto-saved buffer that visits no file renames its auto-save file.
    let visited = cx.intern("buffer-file-name");
    let visited = cx.variable_value(visited)?.unwrap_or(Value::NIL);
    let auto_save = cx.intern("buffer-auto-save-file-name");
    let auto_save = cx.variable_value(auto_save)?.unwrap_or(Value::NIL);
    if visited == Value::NIL && auto_save != Value::NIL {
        return Ok(Step::Call { f: cx.intern("rename-auto-save-file"), args: vec![], then: list_update, saved: vec![requested, unique] });
    }
    list_update(cx, Value::NIL, &[requested, unique])
}}

/// `run_buffer_list_update_hook`, then uniquify's advice (preloaded in GNU).
fn list_update(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let buffer = cx.current_buffer()?;
    if cx.buffer_state(buffer).is_some_and(|s| !s.inhibit_buffer_hooks) {
        let hook = cx.intern("buffer-list-update-hook");
        return Ok(Step::Call { f: cx.intern("run-hooks"), args: vec![hook], then: uniquify, saved: saved.to_vec() });
    }
    uniquify(cx, Value::NIL, saved)
}
fn uniquify(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let advice = cx.intern("uniquify--rename-buffer-advice");
    if cx.symbol_function(advice).is_ok_and(|f| f != Value::NIL) {
        return Ok(Step::Call { f: advice, args: saved.to_vec(), then: renamed, saved: vec![] });
    }
    renamed(cx, Value::NIL, &[])
}
fn renamed(cx: &mut Leaf<'_>, _: Value, _: &[Value]) -> Next {
    let buffer = cx.current_buffer()?;
    Ok(Step::Done(name_of(cx, buffer)))
}

defsubr! { name = "bury-buffer-internal", gnu = "buffer.c:2251", effect = Global,
fn bury_buffer_internal(cx, buffer: Value) -> Next {
    if !matches!(cx.kind(buffer), Kind::Buffer | Kind::ByteBuffer) { return Err(Fault::Wrong("bufferp", buffer)); }
    cx.bury_buffer_model(buffer)?;
    if cx.buffer_state(buffer).is_some_and(|s| !s.inhibit_buffer_hooks) {
        let hook = cx.intern("buffer-list-update-hook");
        return Ok(Step::Call { f: cx.intern("run-hooks"), args: vec![hook], then: super::RETURN_NIL, saved: vec![] });
    }
    Ok(Step::Done(Value::NIL))
}}

// Romacs: the buffer list ordered with BUFFERS first, then the others in
// their order, as one change with one `buffer-list-update-hook': a session
// image's restore (lisp/romacs/session/restart/warm-restart.el) puts back a whole order, which
// `bury-buffer-internal' would rebuild once per buffer.
defsubr! { name = "romacs--lead-buffer-list", gnu = "romacs:session-image", effect = Global,
fn lead_buffer_list(cx, buffers: Value) -> Next {
    let mut lead = Vec::new();
    let mut tail = buffers;
    while let Some((buffer, rest)) = cx.pair(tail) {
        lead.push(buffer);
        tail = rest;
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", buffers)); }
    cx.lead_buffer_order(&lead);
    let hook = cx.intern("buffer-list-update-hook");
    Ok(Step::Call { f: cx.intern("run-hooks"), args: vec![hook], then: super::RETURN_NIL, saved: vec![] })
}}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};

    #[test]
    fn generated_buffer_names_reuse_withdrawn_registry_slots() {
        let mut vm = Vm::new();
        vm.set_collection_floor(1);
        vm.eval_source("(setq gnbn-retained (get-buffer-create \"gnbn-retired\"))").unwrap();
        let slot = vm.slot("#:vm2-buffer:gnbn-retired");
        assert_eq!(vm.eval_source_raw("(equal (generate-new-buffer-name \"gnbn-retired\") \"gnbn-retired<2>\")").unwrap(), Value::TRUE);
        vm.set_var(slot, Value::UNBOUND);
        assert_eq!(vm.eval_source_raw("(let ((name (copy-sequence \"gnbn-retired\"))) (eq name (generate-new-buffer-name name)))").unwrap(), Value::TRUE);
        vm.eval_source("(get-buffer-create \"gnbn-numbered\") (setq gnbn-retained (get-buffer-create \"gnbn-numbered<2>\")) (get-buffer-create \"gnbn-numbered<3>\")").unwrap();
        let slot = vm.slot("#:vm2-buffer:gnbn-numbered<2>");
        vm.set_var(slot, Value::UNBOUND);
        assert_eq!(vm.eval_source_raw("(equal (generate-new-buffer-name \"gnbn-numbered\") \"gnbn-numbered<2>\")").unwrap(), Value::TRUE);
    }

    #[test]
    fn numbered_registrations_follow_slot_writes_and_replacement_owners() {
        let mut vm = Vm::new();
        let base = "numbered";
        vm.create_named_buffer(base, false).unwrap();
        let old = vm.create_named_buffer(base, true).unwrap();
        let slot = vm.buffer_name_slot("numbered<2>").unwrap();
        assert_eq!(vm.replace_var(slot, Value::UNBOUND), old);
        assert_eq!(vm.buffer_suffixes.first_free(base), 2);
        assert!(!vm.try_set_plain_var(slot, old));
        vm.set_var(slot, old);
        assert_eq!(vm.buffer_suffixes.first_free(base), 3);
        vm.set_var(slot, Value::UNBOUND);
        let new = vm.create_named_buffer(base, true).unwrap();
        assert_ne!(new, old);
        vm.kill_buffer_model(old).unwrap();
        assert_eq!(vm.named_buffer("numbered<2>"), Some(new));
        assert_eq!(vm.buffer_suffixes.first_free(base), 3);
    }

    #[test]
    fn numbered_names_reuse_gaps_across_rename_kill_and_gc() {
        let mut vm = Vm::new();
        vm.set_collection_floor(1);
        let result = vm.eval_source_raw(r#"
          (let ((base "δ<x>"))
            (get-buffer-create base)
            (get-buffer-create "δ<x><2>")
            (get-buffer-create "δ<x><3>")
            (get-buffer-create "δ<x><04>")
            (get-buffer-create "δ<x><+4>")
            (get-buffer-create "δ<x><4><2>")
            (and (equal (generate-new-buffer-name base) "δ<x><4>")
                 (equal (generate-new-buffer-name base (intern "δ<x><3>")) "δ<x><3>")
                 (equal (generate-new-buffer-name base "δ<x><6>") "δ<x><4>")
                 (kill-buffer "δ<x><2>")
                 (set-buffer "δ<x><3>")
                 (equal (rename-buffer base t) "δ<x><2>")
                 (equal (generate-new-buffer-name base) "δ<x><3>")))"#).unwrap();
        assert_eq!(result, Value::TRUE);
    }
}
