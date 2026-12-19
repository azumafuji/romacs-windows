use super::{Fault, Leaf, Value};
use crate::tails::TailWalk;

defsubr! { name = "getenv-internal", gnu = "callproc.c:1765", effect = Reads,
fn getenv_internal(cx, variable: Value; optional env: Value) {
    let variable = cx.string_view(variable)?.bytes().to_vec();
    let explicit = cx.pair(env).is_some();
    let environment = if explicit { env } else { cx.environment_list("process-environment")? };
    crate::host::lisp_env(if explicit { crate::host::EnvList::Explicit } else { crate::host::EnvList::Process }, &variable);
    match lookup(cx, &variable, environment)? {
        Some(Entry::Value(bytes)) => {
            let value = bytes.to_vec();
            return Ok(environment_string(cx, value));
        }
        Some(Entry::Unset) => return Ok(Value::from_bool(explicit)),
        None => {}
    }
    if !explicit && variable.split(|&byte| byte == 0).next() == Some(b"DISPLAY") {
        let initial = cx.environment_list("initial-environment")?;
        crate::host::lisp_env(crate::host::EnvList::Initial, &variable);
        if let Some(Entry::Value(bytes)) = lookup(cx, &variable, initial)? {
            let value = bytes.to_vec();
            return Ok(environment_string(cx, value));
        }
    }
    Ok(Value::NIL)
}}

fn environment_string(cx: &mut Leaf<'_>, bytes: Vec<u8>) -> Value {
    let multibyte = crate::environment::multibyte(&bytes);
    cx.make_string(bytes, multibyte)
}

/// GNU egetenv: VARIABLE's value in `process-environment`, None when unset.
pub(crate) fn egetenv(cx: &mut Leaf<'_>, variable: &str) -> std::result::Result<Option<Vec<u8>>, Fault> {
    let environment = cx.environment_list("process-environment")?;
    crate::host::lisp_env(crate::host::EnvList::Process, variable.as_bytes());
    Ok(match lookup(cx, variable.as_bytes(), environment)? {
        Some(Entry::Value(bytes)) => Some(bytes.to_vec()),
        Some(Entry::Unset) | None => None,
    })
}

/// A bare NAME explicitly unsets it, masking later entries. NAME= sets an
/// empty value. Only a missing entry permits the DISPLAY fallback.
enum Entry<'a> {
    Unset,
    Value(&'a [u8]),
}

fn lookup<'a>(cx: &'a Leaf<'_>, name: &[u8], mut tail: Value) -> std::result::Result<Option<Entry<'a>>, Fault> {
    // Read each entry in place as GNU's SDATA does. Copying them cost
    // ~80K a call over ~200 entries. A dotted terminator ends the lookup.
    let mut walk = TailWalk::new(tail);
    while let Some((entry, rest)) = cx.pair(tail) {
        if let Some(entry) = cx.string_ref(entry) && let Some(value) = entry_value(entry.bytes, name) {
            return Ok(Some(value));
        }
        tail = rest;
        walk.checked_step(tail)?;
    }
    Ok(None)
}

// The entry of ENV that names VARIABLE, as env.el's `setenv-internal'
// matches \`VARIABLE\(=\|\'\) case-sensitively, scanning while the
// entries are strings: nil, or (PREV . CELL), CELL the matching cons and
// PREV the one before it, nil when CELL is ENV itself.  One pass in place:
// the Lisp loop's `string-match-p' per entry cost ~3K each.
defsubr! { name = "romacs--env-find", gnu = "env.el:106", effect = Pure,
fn env_find(cx, env: Value, variable: Value) {
    let name = cx.string_ref(variable).ok_or_else(|| Fault::Wrong("stringp", variable))?;
    let (mut tail, mut prev) = (env, Value::NIL);
    let mut walk = TailWalk::new(env);
    while let Some((entry, rest)) = cx.pair(tail) {
        let Some(entry) = cx.string_ref(entry) else { break };
        if names(&entry, &name) { return Ok(cx.cons(prev, tail)); }
        (prev, tail) = (tail, rest);
        walk.checked_step(tail)?;
    }
    // The Lisp loop's `(car scan)' on a dotted tail.
    if tail != Value::NIL && cx.pair(tail).is_none() { return Err(Fault::Wrong("listp", tail)); }
    Ok(Value::NIL)
}}

/// Compare the byte after NAME first, as GNU's `getenv_internal_1` does.
/// On Windows names are the same whatever the case of their ASCII letters,
/// as Windows and GNU's `getenv_internal_1` there compare them.
#[inline]
fn entry_value<'a>(bytes: &'a [u8], name: &[u8]) -> Option<Entry<'a>> {
    let n = name.len();
    let same = |key: &[u8]| if cfg!(windows) { key.eq_ignore_ascii_case(name) } else { key == name };
    match bytes.get(n) {
        None if same(bytes) => Some(Entry::Unset),
        Some(b'=') if same(&bytes[..n]) => Some(Entry::Value(&bytes[n + 1..])),
        _ => None,
    }
}

/// Whether ENTRY is NAME or starts NAME=, compared as characters, as the
/// regexp engine does: a unibyte string's byte from 128 is the raw-byte
/// character against multibyte text.  The same representation, or an
/// ASCII name, compares bytes.
fn names(entry: &crate::lstring::StrView<'_>, name: &crate::lstring::StrView<'_>) -> bool {
    if entry.multibyte == name.multibyte || name.bytes.is_ascii() {
        return entry_value(entry.bytes, name.bytes).is_some();
    }
    let raw = |multibyte: bool| move |c: u32| if !multibyte && c >= 0x80 { 0x3f_ff00 + c } else { c };
    let mut chars = entry.chars().map(raw(entry.multibyte));
    name.chars().map(raw(name.multibyte)).all(|c| chars.next() == Some(c)) && matches!(chars.next(), None | Some(0x3d))
}

// The names of the launch protocol's environment variables, a list of
// strings (`host::LAUNCH_MARKERS`): this process acts on each once, and
// neither its environment lists nor its children hold one.  A unit
// systemd-run starts takes the user manager's environment too, so its
// starter unsets these there.
defsubr! { name = "romacs--launch-markers", gnu = "romacs:process", effect = Pure,
fn launch_markers(cx) -> Value {
    let names: Vec<Value> = crate::host::LAUNCH_MARKERS.iter().map(|name| cx.string(name)).collect();
    names.into_iter().rev().fold(Value::NIL, |tail, name| cx.cons(name, tail))
}}

#[test]
fn display_falls_back_only_for_a_missing_process_entry() -> crate::Result<()> {
    let mut vm = crate::Vm::new();
    let form = r#"(let ((initial-environment '("DISPLAY=initial"))
                       (process-environment nil))
                  (list (getenv-internal "DISPLAY")
                        (let ((process-environment '("DISPLAY" "DISPLAY=hidden")))
                          (getenv-internal "DISPLAY"))
                        (getenv-internal "DISPLAY" '("DISPLAY"))
                        (getenv-internal "DISPLAY" '("DISPLAY="))))"#;
    assert_eq!(vm.eval_source(form)?.display()?, r#"("initial" nil t "")"#);
    Ok(())
}
