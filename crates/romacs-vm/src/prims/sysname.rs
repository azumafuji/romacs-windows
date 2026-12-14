//! GNU editfns.c's host-name value and callable accessor.
use super::{Fault, Leaf, Next, Out, Step, Value, Vm, data};
use crate::numbers::bignum_ops::NumRef;

pub(crate) fn initial_value(vm: &mut Vm) -> Value {
    let host = crate::host::system_name().unwrap_or_else(|_| "unknown".into());
    let host = host.strip_suffix('\n').unwrap_or(&host).replace([' ', '\t'], "-");
    vm.allocate_object(data::Object::String(Box::new(
        data::LispString::from_bytes(host.into_bytes(), false))))
}

defsubr! { name = "system-name", gnu = "editfns.c:1283", effect = Reads,
fn system_name(cx) {
    let symbol = cx.intern("system-name");
    // GNU returns overrides verbatim, including nil and non-string objects.
    // Host-cache refresh is not implemented yet; see VM2-SYSNAME1.
    Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL))
}}

defsubr! { name = "emacs-pid", gnu = "editfns.c:1292", effect = Reads,
fn emacs_pid(_cx) -> Value {
    Value::expect_fixnum(crate::host::pid())
}}

// Fsleep_for: GNU waits in wait_reading_process_output, which also runs
// timers and reads subprocess output (prims/process_wait.rs).
defsubr! { name = "sleep-for", gnu = "dispnew.c:6894", effect = Global,
fn sleep_for(cx, seconds: Value; optional milliseconds: Value) -> Next {
    // A bignum already exceeds either end of the sleep interval.
    let mut duration = match cx.number(seconds)? {
        NumRef::Big(n) if n.is_negative() => f64::NEG_INFINITY,
        NumRef::Big(_) => f64::INFINITY,
        n => n.to_f64(),
    };
    if milliseconds != Value::NIL {
        let millis = milliseconds.integer_value().ok_or_else(|| Fault::Wrong("fixnump", milliseconds))?;
        duration += NumRef::Fix(millis).to_f64() / 1000.0;
    }
    Ok(sleep_seconds(cx, duration))
}}

/// A timed read without keyboard ownership pumps output just as sleep-for does.
pub(crate) fn sleep_seconds(cx: &mut Leaf<'_>, duration: f64) -> Step {
    if duration > 0.0 {
        let wait = cx.intern("romacs--wait-reading-process-output");
        let duration = duration.min(1e9);
        let end = cx.float(now() + duration);
        return sleep_slice(cx, duration, &[wait, end]);
    }
    Step::Done(Value::NIL)
}

/// The wait returns as soon as it reads output, so wait again until the
/// end time saved after the wait function, as `Fsleep_for` loops.
fn slept(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let remaining = cx.float_value(saved[1])? - now();
    if remaining <= 0.0 { return Ok(Step::Done(Value::NIL)); }
    Ok(sleep_slice(cx, remaining, saved))
}

fn sleep_slice(cx: &mut Leaf<'_>, remaining: f64, saved: &[Value]) -> Step {
    let limit = cx.float(remaining);
    let zero = Value::expect_fixnum(0);
    Step::Call { f: saved[0], args: vec![limit, Value::NIL, zero], then: slept, saved: saved.to_vec() }
}

/// `current_timespec`, as `float-time` reads it.
fn now() -> f64 {
    crate::host::clock().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// emacs.c:658-666's `Fcopy_sequence` of the variable: a fresh string (or nil).
fn copied_variable(cx: &mut Leaf<'_>, name: &str) -> Out {
    let symbol = cx.intern(name);
    let value = cx.variable_value(symbol)?.unwrap_or(Value::NIL);
    if value == Value::NIL { return Ok(value); }
    let view = cx.string_view(value)?;
    Ok(cx.make_string(view.bytes, view.multibyte))
}

defsubr! { name = "invocation-name", gnu = "emacs.c:658", effect = Reads,
fn invocation_name(cx) { copied_variable(cx, "invocation-name") }}

defsubr! { name = "invocation-directory", gnu = "emacs.c:666", effect = Reads,
fn invocation_directory(cx) { copied_variable(cx, "invocation-directory") }}

// (romacs-runtime-epoch): the generation of the runtime tree this executable was built for.
defsubr! { name = "romacs-runtime-epoch", gnu = "romacs:runtime-epoch", effect = Reads,
fn romacs_runtime_epoch(cx) -> Value {
    cx.string(crate::host::RUNTIME_EPOCH)
}}

// (romacs-version): the Romacs release this executable was built as, the
// workspace's version (build.rs); `emacs-version' stays GNU's, for packages.
defsubr! { name = "romacs-version", gnu = "romacs:version", effect = Reads,
fn romacs_version(cx) -> Value {
    cx.string(env!("ROMACS_VERSION"))
}}

defsubr! { name = "byteorder", gnu = "data.c:3695", effect = Pure,
fn byteorder(_cx) -> Value { Value::expect_fixnum(if cfg!(target_endian = "little") { b'l' } else { b'B' }) }}

#[cfg(test)]
mod tests {
    #[test]
    fn sleep_accepts_signed_seconds_and_requires_fixnum_milliseconds() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw("(list
            (sleep-for -1 1) (sleep-for -1.5) (sleep-for -100000000000000000000)
            (condition-case e (sleep-for 'bad) (error e))
            (condition-case e (sleep-for 0 0.5) (error e)))")?;
        assert_eq!(vm.display(result)?,
            "(nil nil nil (wrong-type-argument numberp bad) (wrong-type-argument fixnump 0.5))");
        Ok(())
    }
}
