//! Primitive domain modules. build.rs writes the module list from the files
//! in this directory, so adding a file edits no shared line.
//!
//! Everything under `src/prims/` is safe Rust: a body cannot forge a `&mut Vm`
//! from a raw pointer, and build.rs rejects global and thread-local storage
//! here, so no Value can outlive its call in a place the collector cannot see.
#![forbid(unsafe_code)]
use super::{
    Catches, Effect, Fault, Guard, HashSet, Integer, Kind, Known, Leaf, Next, Out, Protect, Step,
    Then, Value, Vm, data, leaf,
};
include!(concat!(env!("OUT_DIR"), "/prims_mods.rs"));

/// A fixnum for a primitive result or a saved continuation register.
fn checked_fixnum(n: impl TryInto<i64>) -> Out {
    Value::integer(n).map_err(Fault::Error)
}

/// The VM's own Lisp, which `Vm::install_lisp_prelude` evaluates from the
/// runtime tree's lisp/, in this order:
pub(crate) const PRELUDES: &[&str] = &[
    // `safe_run_hooks`, for the prelude and the keyboard half alike.
    "vm/hooks.el",
    // T3 tier: Lisp loops that call Lisp per element, over leaf cursors.
    "vm/prelude.el",
    "vm/frame-host.el",
    "vm/word-motion.el",
    "vm/reader-cycles.el",
    // Process setup, including the shared environment and coding helpers.
    "vm/process-creation.el",
    // T3 tier: process.c's waits, filters, sentinels and timers over prims/process.rs.
    "vm/subprocess.el",
    // T3 tier: inotify.c's watch list and event dispatch over prims/inotify.rs.
    "vm/inotify.el",
    // T3 tier: isolates' spawning, futures and delivery over prims/isolate.rs.
    "vm/isolate.el",
    "vm/isolate-zygote.el",
    "vm/isolate-delivery.el",
    // An isolate's lifecycle: one pure transition, its effects at one edge.
    "vm/isolate-lifecycle.el",
    // T3 tier: a worker isolate's loop, and a zygote's forking.
    "vm/isolate-worker.el",
    // Buffer snapshots, the frozen buffers worker isolates compute from.
    "vm/buffer-snapshot.el",
    // The session's live image: when one is made, and what a worker that
    // adopts it drops, over prims/live_image.rs.
    "vm/live-image.el",
    // T3 tier: window.c's change functions and its old-state accessors
    // (`run-window-configuration-change-hook`, `window-old-buffer`, ...),
    // which redisplay runs (host_input.rs) and any session may call.
    "vm/window-change.el",
    // The Lisp halves of native primitives. Installing them here also
    // captures their definitions in prepared worlds.
    "vm/insdel.el",
    "vm/message.el",
    "vm/auto-save.el",
    "vm/dired.el",
    "vm/treesit.el",
    "vm/keyboard.el",
    // The special events a surface's buffer reads: key edges, the pointer
    // over surfaces, a surface stream's end.
    "vm/surface-events.el",
    "vm/minibuf.el",
];

/// The form of the runtime tree's lisp/PATH, a Lisp half's `(progn ...)`,
/// which its primitive evaluates on first use in a bare VM that skipped
/// prelude installation.
pub(crate) fn lisp_half(cx: &mut Leaf<'_>, path: &str) -> std::result::Result<Value, Fault> {
    let file = crate::host::runtime_lisp(path).map_err(Fault::Error)?;
    let text = crate::host::read_to_string(&file).map_err(|e| Fault::Error(format!("{}: {e}", file.display())))?;
    let source = cx.string(&text);
    let form = cx.read_from_string(source, Value::NIL, Value::NIL)?;
    Ok(cx.pair(form).expect("read-from-string returns (OBJECT . POSITION)").0)
}

/// A primitive can forward a Lisp call's result, discard it for a fixed
/// answer, or return the value it kept in the first saved register.
pub(crate) const RETURNED: Then = |_, value, _| Ok(Step::Done(value));
pub(crate) const RETURN_NIL: Then = |_, _, _| Ok(Step::Done(Value::NIL));
const RETURN_TRUE: Then = |_, _, _| Ok(Step::Done(Value::TRUE));
const RETURN_SAVED: Then = |_, _, saved| Ok(Step::Done(saved[0]));

// Compile-fail probes for the T1 boundary. `tests/primitive_gc_boundary.rs`
// checks this crate with `--cfg vm2_gc_probe="..."`, which places a fixture
// body exactly where a declared primitive lives, and requires rustc to refuse.
// The cfg is set only by that test, never by Cargo, hence the narrow allow.
#[allow(unexpected_cfgs)]
const _: () = {
    #[cfg(any(vm2_gc_probe = "leaf_field", vm2_gc_probe = "unsafe_body"))]
    #[path = "../../tests/fixtures/gc_boundary/probe.rs"]
    mod gc_boundary_probe;
};

#[cfg(test)]
fn printed(source: &str) -> String {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let value = vm.eval_source_raw(&format!("(prin1-to-string {source})")).expect("primitive evaluator result");
    let Ok(text) = Leaf::new(&mut vm).string_text(value) else { panic!("printer returned non-text") };
    text
}

#[cfg(test)]
mod tests {
    use super::{concat::concat, printed, symbol::{indirect_function, symbol_name}};

    #[test]
    fn widen_optional_many_and_exact_faults() {
        assert_eq!((symbol_name::DESC.min, symbol_name::DESC.max), (1, Some(1)));
        assert_eq!((concat::DESC.min, concat::DESC.max), (0, None));
        assert_eq!((indirect_function::DESC.min, indirect_function::DESC.max), (1, Some(2)));
        for (source, expected) in [
            ("(concat)", "\"\""),
            ("(concat nil '(65 66) [955] \"雪\")", "\"ABλ雪\""),
            ("(indirect-function 'wide-unbound)", "nil"),
            ("(indirect-function 'wide-unbound 'anything)", "nil"),
            ("(indirect-function '(lambda (x) x))", "(lambda (x) x)"),
            ("(condition-case e (symbol-name 7) (error e))", "(wrong-type-argument symbolp 7)"),
            ("(condition-case e (concat '(bad . tail)) (error e))", "(wrong-type-argument listp tail)"),
            ("(condition-case e (concat [65 bad]) (error e))", "(wrong-type-argument characterp bad)"),
        ] { assert_eq!(printed(source), expected, "{source}"); }
    }
}
