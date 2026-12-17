//! GNU reader entry point; delegates to the VM reader, not an evaluator shim.
use super::Value;

defsubr! { name = "read-from-string", gnu = "lread.c:2511", effect = Global,
fn read_from_string(call, string: Value; optional start: Value, end: Value) -> Reader {
    from_string(call)
}}

defsubr! { name = "read", gnu = "lread.c:2457", effect = Global,
fn read(call; optional stream: Value) -> Reader {
    from_stream(call, false)
}}

defsubr! { name = "read-positioning-symbols", gnu = "lread.c:2484", effect = Global,
fn read_positioning_symbols(call; optional stream: Value) -> Reader {
    from_stream(call, true)
}}

use crate::prim::{Leaf, ReadCall, land};

/// `read-from-string`: STRING's characters START to END read under the
/// engine's permission, as (OBJECT . POSITION).
fn from_string(call: ReadCall<'_, '_, '_, '_>) -> bool {
    let ReadCall { m, gc, start, argc, out, .. } = call;
    let Some(spec) = m.leaf((start, argc, out), |vm, (start, argc, out)| {
        let arg = |i: usize| if i < argc { vm.mutator.stack[start + i] } else { Value::NIL };
        let (string, from, to) = (arg(0), arg(1), arg(2));
        match Leaf::new(vm).read_range(string, from, to) {
            Ok((a, b)) => {
                vm.mutator.external_roots.push(string);
                Some((vm.mutator.external_roots.len() - 1, a, b))
            }
            Err(fault) => {
                land(vm, out, Err(fault));
                None
            }
        }
    }) else { return true };
    crate::reader::read_string(m, Some(gc), spec, (out, spec.0, spec.1), |vm, (out, root, a), read| {
        let outcome = Leaf::new(vm).string_read(read, a);
        vm.mutator.external_roots.truncate(root);
        land(vm, out, outcome)
    })
}

/// `read': the next object of STREAM (`standard-input''s value for nil), read
/// under the engine's permission; with LOCATE, its symbols with position.
fn from_stream(call: ReadCall<'_, '_, '_, '_>, locate: bool) -> bool {
    let ReadCall { m, gc, start, argc, out, .. } = call;
    let Some((root, prompt)) = m.leaf((start, argc, out), |vm, (start, argc, out)| {
        let stream = if argc > 0 { vm.mutator.stack[start] } else { Value::NIL };
        match Leaf::new(vm).read_stream(stream) {
            Ok(stream) => {
                vm.mutator.external_roots.push(stream);
                Some((vm.mutator.external_roots.len() - 1, stream == Value::TRUE))
            }
            Err(fault) => {
                land(vm, out, Err(fault));
                None
            }
        }
    }) else { return true };
    if prompt {
        return read_minibuffer(m, gc, root, out);
    }
    crate::reader::read_stream(m, gc, (root, locate), (out, root), |vm, (out, root), read| {
        let stream = vm.mutator.external_roots[root];
        vm.mutator.external_roots.truncate(root);
        let outcome = Leaf::new(vm).stream_read(read, stream);
        land(vm, out, outcome)
    })
}

/// lread.c:2473: `read` from t calls `read-minibuffer` with GNU's prompt; its
/// signal or throw stays pending for the caller (`Fault::Escape`).
fn read_minibuffer<'b>(m: &mut crate::brand::Mx<'_, 'b, crate::Vm>, gc: crate::brand::Gc<'_, 'b>, root: usize,
                       out: &crate::gc::RootFrame) -> bool {
    let frame = m.leaf(root, |vm, root| {
        vm.mutator.external_roots.truncate(root);
        let function = vm.intern("read-minibuffer");
        let prompt = vm.byte_string(b"Lisp expression: ");
        vm.root_frame(&[function, prompt])
    });
    let escaped = crate::threaded::call_frame(m, gc, &frame, out, |vm, out, value| {
        let value = value.map_err(|error| if vm.mutator.propagated_escape.is_some() { crate::prim::Fault::Escape } else { crate::prim::Fault::Error(error) });
        land(vm, out, value)
    });
    m.leaf(frame, crate::Vm::drop_frame);
    escaped
}
