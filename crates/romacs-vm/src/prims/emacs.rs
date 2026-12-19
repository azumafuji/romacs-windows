//! GNU src/emacs.c: ending the session.
use super::{Fault, Leaf, Next, Step, Value};

// emacs.c Fkill_emacs: `kill-emacs-hook', in batch as safe_run_hooks runs
// it (the command loop's Lisp half, prims/keyboard.rs), interactively
// through `run-hook-query-error-with-timeout', which asks whether to go on
// after an error; then shut_down_emacs auto-saves and unlocks the files,
// and the session host ends the process with ARG's exit code. With no
// session host the VM is embedded in a process it does not own, so it
// refuses; RESTART is refused too.
defsubr! { name = "kill-emacs", gnu = "emacs.c:2953", effect = Global,
fn kill_emacs(cx; optional arg: Value, restart: Value) -> Next {
    if restart != Value::NIL { return Err(Fault::Error("Romacs VM kill-emacs RESTART is unsupported".into())); }
    if !cx.has_session_host() { return Err(Fault::Error("Romacs VM kill-emacs without a session host is unsupported".into())); }
    if super::keyboard::is_installed(cx)? { return run_hook(cx, &[arg]); }
    super::keyboard::install(cx, installed, vec![arg])
}}

fn installed(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next { run_hook(cx, saved) }

fn run_hook(cx: &mut Leaf<'_>, saved: &[Value]) -> Next {
    let noninteractive = cx.intern("noninteractive");
    let batch = cx.variable_value(noninteractive)?.unwrap_or(Value::NIL) != Value::NIL;
    // A VM without subr.el (the bare workspace) has only the batch runner.
    let query = cx.intern("run-hook-query-error-with-timeout");
    let f = if batch || cx.symbol_function(query)? == Value::NIL { cx.intern("romacs--safe-run-hooks") } else { query };
    let hook = cx.intern("kill-emacs-hook");
    Ok(Step::Call { f, args: vec![hook], then: auto_save, saved: saved.to_vec() })
}

/// `shut_down_emacs`'s `Fdo_auto_save` (Qt, Qnil) (emacs.c:3156), through the
/// subr's symbol (fileio.c's, prims/autosave.rs), then `unlock_all_files`.
fn auto_save(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let f = cx.intern("do-auto-save");
    if cx.symbol_function(f)? == Value::NIL { return unlock_all_files(cx, Value::NIL, saved); }
    Ok(Step::Call { f, args: vec![Value::TRUE, Value::NIL], then: unlock_all_files, saved: saved.to_vec() })
}

/// `shut_down_emacs`'s `unlock_all_files` (filelock.c:663): each modified
/// buffer's truename is unlocked, then the exit. SAVED: ARG, then the
/// truenames left.
fn unlock_all_files(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let field = cx.intern("buffer-file-truename");
    let mut truenames = vec![saved[0]];
    let mut buffers = cx.lifecycle_list();
    while let Some((buffer, rest)) = cx.pair(buffers) {
        buffers = rest;
        if !cx.lifecycle_live_p(buffer) { continue; }
        let truename = cx.buffer_local_read(field, buffer)?;
        let state = cx.buffer_modification(buffer)?;
        if cx.is_readable_string(truename) && state.save_modiff < state.modiff { truenames.push(truename); }
    }
    unlock_next(cx, Value::NIL, &truenames)
}

fn unlock_next(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let Some((&truename, _)) = saved[1..].split_first() else { return exit(cx, Value::NIL, saved) };
    let rest: Vec<Value> = std::iter::once(saved[0]).chain(saved[2..].iter().copied()).collect();
    Ok(Step::Call { f: cx.intern("unlock-file"), args: vec![truename], then: unlock_next, saved: rest })
}

/// `Fkill_emacs`'s exit code: an integer ARG's, else success.
fn exit(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let code = saved[0].integer_value().map_or(0, exit_code);
    match cx.end_session(code)? {}
}

/// Truncate to the low word while preserving the original fixnum's sign.
fn exit_code(n: i64) -> i32 {
    let payload = crate::repr::low_word(n.cast_unsigned()).cast_signed() & i32::MAX;
    if n < 0 { payload | i32::MIN } else { payload }
}

#[cfg(test)]
mod tests {
    use super::exit_code;

    #[test]
    fn large_exit_codes_retain_the_fixnum_sign() {
        for code in [i32::MIN, -1, 0, 42, i32::MAX] {
            assert_eq!(exit_code(i64::from(code)), code);
        }
        assert_eq!(exit_code(1 << 31), 0);
        assert_eq!(exit_code((1 << 32) + 7), 7);
        assert_eq!(exit_code(-(1 << 32)), i32::MIN);
        assert_eq!(exit_code(i64::from(i32::MIN) - 1), -1);
    }
}
