use super::*;

#[test]
fn leaf_poll_concat_fallback() {
    reaches("concat", "(setq chars (make-list 20000 ?λ))", "(list chars)",
            "(= (length chars) 20000)");
    reaches("concat", "(setq chars (make-vector 20000 ?λ))", "(list chars)",
            "(= (aref chars 19999) ?λ)");
    reaches("concat", "(setq bytes (make-string 200000 255))",
            "(list bytes \"λ\")", "(= (length bytes) 200000)");
}

#[test]
fn leaf_poll_concat_short_cycle_keeps_its_fault() {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(progn (setq cyclic (list 65 66)) (setcdr (cdr cyclic) (cdr cyclic)) nil)");
    let call = prepare(&mut vm, "concat", "(list cyclic)");
    let original = call.1[0];
    assert!(signal.interrupt());
    let outcome = invoke(&mut vm, call);
    assert!(matches!(outcome, Err(Fault::Circular(list)) if list == original),
            "concat must signal circular-list with the original argument");
    assert!(signal.due(), "the cycle error leaves the quit pending");
}

#[test]
fn leaf_poll_concat_list_assembly() {
    reaches("romacs--concat-list", "(setq parts (list (make-string 200000 ?a) \"b\"))",
            "(list parts \":\")", "(= (length parts) 2)");
}

#[test]
fn concat_polls_while_widening_octets() {
    reaches("concat", "(setq part (string-as-unibyte (make-string 20000 255)))",
            "(list part \"λ\")", "(= (length part) 40000)");
}

#[test]
fn concat_polls_while_widening_properties() {
    reaches("concat", "(progn
        (setq part (string-as-unibyte (make-string 20000 255)))
        (put-text-property 1 39999 'face 'bold part))", "(list \"x\" part \"λ\")", "(let ((out (concat \"x\" part \"λ\")))
        (and (= (length out) 40002)
             (null (get-text-property 1 'face out))
             (eq (get-text-property 2 'face out) 'bold)
             (eq (get-text-property 39999 'face out) 'bold)
             (null (get-text-property 40000 'face out))
             (= (aref out 40001) ?λ)))");
}

#[test]
fn concat_polls_across_short_widened_parts() {
    reaches("concat", "(progn
        (setq part (string-as-unibyte (make-string 64 255)))
        (put-text-property 0 128 'face 'bold part))",
        "(cons \"λ\" (make-list 256 part))", "(= (length part) 128)");
}

#[test]
fn leaf_poll_list_elements() {
    reaches("romacs--nconc-list", "(setq parts (make-list 20000 nil))",
            "(list parts)", "(= (length parts) 20000)");
}

#[test]
fn list_elements_checks_the_cycle_before_the_first_poll() {
    let (mut vm, signal) = busy_vm();
    let mut cx = Leaf::new(&mut vm);
    let last = cx.cons(Value::NIL, Value::NIL);
    let head = (1..4096).fold(last, |tail, _| cx.cons(Value::NIL, tail));
    assert!(cx.setcdr(last, head).is_ok());
    assert!(signal.interrupt());
    let outcome = cx.list_elements_into(head, vec![Value::TRUE]);
    assert!(matches!(outcome, Err(Fault::Circular(tail)) if tail == head));
    assert!(signal.due());

    assert!(cx.setcdr(last, Value::NIL).is_ok());
    let outcome = cx.list_elements(head).map(|_| Value::NIL);
    assert!(quit_signalled(&mut vm, &outcome));
    assert!(!signal.due());
}

#[test]
fn leaf_poll_hash_bytes() {
    reaches("sxhash-equal", "(setq key (make-string 200000 ?a))", "(list key)",
            "(= (length key) 200000)");
    reaches("sxhash-equal", "(setq key (vector (make-string 200000 ?a)))", "(list key)", "t");
}

#[test]
fn leaf_poll_hash_lookup_leaves_a_press_pending() {
    use crate::Primitive::{Gethash, Puthash};
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(setq a (make-string 200000 ?a) b (make-string 200000 ?a)
                         table (make-hash-table :test 'equal))");
    let [a, b, table] = ["a", "b", "table"].map(|name| eval(&mut vm, name));
    assert!(signal.interrupt());
    let insert = vm.with_kernel_stack(&[a, Value::TRUE, table], |vm, n| {
        vm.inside_quit_scope(|vm| vm.primitive(Puthash, 0, n))
    });
    assert_eq!(insert.ok(), Some(Value::TRUE));
    let lookup = vm.with_kernel_stack(&[b, table], |vm, n| {
        vm.inside_quit_scope(|vm| vm.primitive(Gethash, 0, n))
    });
    assert_eq!(lookup.ok(), Some(Value::TRUE));
    assert!(signal.due(), "table hashing and equal leave the press pending");
}

#[test]
fn a_native_sort_quits_and_leaves_its_list() {
    // A list quits in the walk that reads it, before the native sort.
    let setup = "(setq l (let (l) (dotimes (i 20000) (push (% (* i 7919) 10007) l)) l) copy (copy-sequence l))";
    reaches("sort", setup, "(list l #'<)", "(equal l copy)");
    let strings = "(setq l (mapcar #'number-to-string (let (l) (dotimes (i 20000) (push (% (* i 7919) 10007) l)) l)) copy (copy-sequence l))";
    reaches("sort", strings, "(list l #'string-lessp)", "(equal l copy)");
    // A vector has no such walk: it quits at the native sort's own poll,
    // after its run, and the vector is as it was.
    let setup = "(setq v (vconcat (let (l) (dotimes (i 20000) (push (% (* i 7919) 10007) l)) l)) copy (copy-sequence v))";
    reaches("sort", setup, "(list v #'<)", "(equal v copy)");
    let strings = "(setq v (vconcat (mapcar #'number-to-string (let (l) (dotimes (i 20000) (push (% (* i 7919) 10007) l)) l))) copy (copy-sequence v))";
    reaches("sort", strings, "(list v #'string-lessp)", "(equal v copy)");
}

/// Comparing 5 and 4 occurs only when the two runs merge.
#[test]
fn a_native_sort_quits_in_its_merge() {
    let (mut vm, signal) = busy_vm();
    // The scope the sort's own entry grants.
    vm.mutator.native_quit = true;
    let run = 4;
    let mut order = vec![4, 6, 8, 10, 5, 7, 9, 11];
    let mut pressed = false;
    let outcome = crate::prim::prims::leaf_sequences::sort_polled(&mut Leaf::new(&mut vm), &mut order, run, |_, a, b| {
        if (*a, *b) == (5, 4) { pressed = signal.interrupt(); }
        a.cmp(b)
    }).map(|()| Value::NIL);
    assert!(pressed, "the merge compared across runs");
    assert!(quit_signalled(&mut vm, &outcome), "the merge did not quit at its poll");
    vm.mutator.quit_unwinding = false;
}

#[test]
fn a_native_sort_quits_while_copying_a_merge_tail() {
    let (mut vm, signal) = busy_vm();
    vm.mutator.native_quit = true;
    let mut order = vec![4, 5, 6, 7, 8, 9, 10, 11, 2, 3, 12, 13, 0];
    let mut pressed = false;
    let outcome = crate::prim::prims::leaf_sequences::sort_polled(&mut Leaf::new(&mut vm), &mut order, 4, |_, a, b| {
        // Only the last merge compares 0 with 2. Its right run then ends.
        if (*a, *b) == (0, 2) { pressed = signal.interrupt(); }
        a.cmp(b)
    }).map(|()| Value::NIL);
    assert!(pressed, "the last merge compared its first pair");
    assert!(quit_signalled(&mut vm, &outcome), "the merge tail did not poll");
    assert_eq!(order, [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 0],
               "the interrupted merge published a partial level");
    vm.mutator.quit_unwinding = false;
}

#[test]
fn a_native_sort_matches_a_lisp_predicate() {
    let (mut vm, _) = busy_vm();
    let form = "(let (l) (dotimes (i 128) (push (cons (% (* i 7919) 97) i) l)) \
                  (equal (sort (copy-sequence l) :key #'car) \
                         (sort (copy-sequence l) :key #'car :lessp (lambda (a b) (< a b)))))";
    assert_eq!(vm.eval_source(form).unwrap().display().unwrap(), "t");
}

#[test]
fn a_native_sort_in_runs_is_stable_and_ordered() {
    let (mut vm, _) = busy_vm();
    // The first two chunks coalesce, leaving three runs and an odd tail.
    let mut order = vec![
        (2, 'a'), (4, 'b'), (2, 'c'), (4, 'd'),
        (5, 'e'), (6, 'f'), (5, 'g'), (6, 'h'),
        (3, 'i'), (5, 'j'), (3, 'k'), (5, 'l'),
        (2, 'm'),
    ];
    let (mut merged_middle, mut merged_tail) = (false, false);
    let result = crate::prim::prims::leaf_sequences::sort_polled(&mut Leaf::new(&mut vm), &mut order, 4, |_, a, b| {
        // These pairs occur in the merge levels, beyond the boundary checks.
        merged_middle |= (a.1, b.1) == ('i', 'a');
        merged_tail |= (a.1, b.1) == ('m', 'a');
        a.0.cmp(&b.0)
    });
    assert!(result.is_ok(), "the sort completed without a quit");
    assert!(merged_middle, "merged the coalesced and middle runs");
    assert!(merged_tail, "merged the odd tail in the next level");
    assert_eq!(order, [
        (2, 'a'), (2, 'c'), (2, 'm'), (3, 'i'), (3, 'k'),
        (4, 'b'), (4, 'd'), (5, 'e'), (5, 'g'), (5, 'j'), (5, 'l'),
        (6, 'f'), (6, 'h'),
    ]);
}

/// The printer stops between objects, as GNU's `print_object` polls at
/// each, before any text is made; `delq` polls as GNU's `FOR_EACH_TAIL` does.
#[test]
fn the_printer_and_delq_quit_in_their_walks() {
    reaches("prin1-to-string", "(setq s (make-string 50000 ?é))", "(list s)", "t");
    reaches("prin1-to-string", "(setq l (make-list 20000 'a))", "(list l)", "t");
    // A render the quit stopped publishes none of its labels: the vector's
    // pending label 7 is still pending, so no later print writes a bare #7#.
    reaches("prin1-to-string", "(progn (setq print-circle t print-continuous-numbering t v (make-vector 20000 'a) \
                                  print-number-table (make-hash-table :test 'eq)) (puthash v -7 print-number-table))",
            "(list (list v))", "(eql (gethash v print-number-table) -7)");
    reaches("delq", "(setq l (make-list 20000 'a))", "(list 'b l)", "(= (length l) 20000)");
}

/// `equal`'s walk polls only for `equal` itself: at its engine site it
/// stops with a press pending (the full call then polls and quits), while a
/// hash table's `equal` lookups, run inside a primitive's quit scope with a
/// press pending, walk to their end, so an insert that rehashes never stops
/// halfway.
/// A walk of many short vectors, none a chunk long (512 of 512), asks too:
/// its steps count over all of them.
#[test]
fn equal_polls_over_many_short_vectors() {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(setq va (let (l) (dotimes (_ 512) (push (make-vector 512 1) l)) (vconcat l)) \
                         vb (let (l) (dotimes (_ 512) (push (make-vector 512 1) l)) (vconcat l)))");
    let [va, vb] = ["va", "vb"].map(|name| eval(&mut vm, name));
    assert_eq!(vm.equal_site_kernel(va, vb), Value::TRUE, "with no press the walk ends");
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    assert_eq!(vm.equal_site_kernel(va, vb), Value::UNBOUND, "the walk stops at its poll");
}

#[test]
fn equal_polls_for_itself_and_never_inside_a_hash_lookup() {
    use crate::Primitive::Puthash;
    let (mut vm, signal) = busy_vm();
    // Keys that differ only at their end and hash alike: each insert walks
    // the bucket's keys with `equal`, and the table grows and rehashes.
    // Rooted in variables, read back once nothing more is evaluated.
    eval(&mut vm, "(setq table (make-hash-table :test 'equal) \
                         keys (let (keys) (dotimes (i 120) (push (append (make-list 2000 0) (list i)) keys)) keys) \
                         a (make-list 50000 1) b (make-list 50000 1))");
    let [table, keys, a, b] = ["table", "keys", "a", "b"].map(|name| eval(&mut vm, name));
    assert_eq!(vm.equal_site_kernel(a, b), Value::TRUE, "with no press the walk ends");
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    assert_eq!(vm.equal_site_kernel(a, b), Value::UNBOUND, "equal's site stops at its poll");
    let mut tail = keys;
    let mut entries = 0;
    while let Some((key, rest)) = Leaf::new(&mut vm).pair(tail) {
        let put = vm.with_kernel_stack(&[key, Value::TRUE, table], |vm, n| vm.inside_quit_scope(|vm| vm.primitive(Puthash, 0, n)));
        assert!(put.is_ok(), "an insert inside a quit scope ran to its end");
        entries += 1;
        tail = rest;
    }
    assert!(signal.due(), "the hash lookups left the press pending");
    let count = vm.with_kernel_stack(&[table], |vm, n| vm.primitive(crate::Primitive::HashTableCount, 0, n));
    assert_eq!(count.ok().and_then(Value::integer_value), Some(entries), "every key went in");
}

/// `vconcat`'s list walk polls inside its own scope, the vector made only
/// after it; `copy-sequence` and `nreverse` poll inside the scope their call
/// target grants. Each quit leaves the list as it was: `nreverse` polls in
/// its first walk, which writes nothing.
#[test]
fn list_walks_quit_inside_their_own_scope() {
    use crate::Primitive::{CopySequence, Nreverse};
    reaches("vconcat", "(setq l (make-list 50000 1))", "(list l)", "(= (length l) 50000)");
    reaches("vconcat", "(setq s (make-string 50000 ?a))", "(list s)", "t");
    reaches("vconcat", "(setq b (make-bool-vector 50000 t))", "(list b)", "t");
    reaches("vconcat", "(setq v (make-vector 50000 7))", "(list v)", "(= (aref v 49999) 7)");
    for p in [CopySequence, Nreverse] {
        let (mut vm, signal) = busy_vm();
        let list = eval(&mut vm, "(setq l (make-list 50000 1))");
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let outcome = vm.with_kernel_stack(&[list], |vm, n| vm.inside_quit_scope(|vm| vm.primitive(p, 0, n)));
        assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "{p:?}: no quit at its poll");
        vm.mutator.propagated_escape = None;
        vm.mutator.quit_unwinding = false;
        assert_eq!(eval(&mut vm, "(length l)").integer_value(), Some(50000), "{p:?}: the list is whole");
        // Under inhibit-quit it runs to its end and the press waits.
        eval(&mut vm, "(setq inhibit-quit t)");
        assert!(signal.interrupt());
        let outcome = vm.with_kernel_stack(&[list], |vm, n| vm.inside_quit_scope(|vm| vm.primitive(p, 0, n)));
        assert!(outcome.is_ok(), "{p:?}: under inhibit-quit the call ends with a value");
        assert!(signal.due(), "{p:?}: inhibit-quit holds the press");
    }
}

/// `nreverse` of a multibyte string reads and writes it a part at a time,
/// polled between parts through the engine's call target: a quit makes no
/// string. Across parts, raw bytes and all, it reverses as GNU's does.
#[test]
fn nreverse_of_a_multibyte_string_quits_between_parts() {
    let (mut vm, signal) = busy_vm();
    let args = values_of(&mut vm, "(list (setq s (make-string 50000 ?é)))");
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    let outcome = call_kernel(&mut vm, crate::Primitive::Nreverse, &args, true);
    assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "no quit between its parts");
    vm.mutator.propagated_escape = None;
    vm.mutator.quit_unwinding = false;
    assert_eq!(eval(&mut vm, "(string= s (make-string 50000 ?é))"), Value::TRUE);
    let reversed = "(let ((s (concat (let (l) (dotimes (i 40000) (push (- 40000 i) l)) (apply #'string l)) (string-to-multibyte \"\\377\\200\") \"é\")))
                      (equal (nreverse (copy-sequence s)) (concat (reverse (append s nil)))))";
    assert_eq!(eval(&mut vm, reversed), Value::TRUE);
}

/// P called on ARGS through the engine's call target for it when ENGINE,
/// else through `Vm::primitive`, which grants no scope, as a native caller
/// calls it.
fn call_kernel(vm: &mut Vm, p: crate::Primitive, args: &[Value], engine: bool) -> crate::Result<Value> {
    vm.with_kernel_stack(args, |vm, n| {
        if engine { (crate::prim_call::legacy_call(p).kernel)(vm, p, 0, n) } else { vm.primitive(p, 0, n) }
    })
}

#[test]
fn string_as_unibyte_quits_between_byte_chunks() {
    use crate::Primitive::EncodeUtf8;
    use crate::quit::KERNEL_CHUNK;
    let (mut vm, signal) = busy_vm();
    let prefix = KERNEL_CHUNK - 3;
    let input = eval(&mut vm, &format!(
        "(setq input (concat (make-string {prefix} ?a)
                            (string-as-multibyte (unibyte-string 128 255)) \"λ\"))",
    ));
    assert_eq!(vm.str_view(input).unwrap().len(), KERNEL_CHUNK);
    assert!(signal.interrupt());
    let outcome = call_kernel(&mut vm, EncodeUtf8, &[input], true);
    assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED),
               "string-as-unibyte did not quit inside the conversion");
    let quit = vm.intern("quit");
    assert!(matches!(vm.mutator.propagated_escape.take(), Some(crate::threaded::Escape::Signal(c, _)) if c == quit));
    assert!(!signal.due());
    vm.mutator.quit_unwinding = false;

    eval(&mut vm, "(setq inhibit-quit t)");
    assert!(signal.interrupt());
    let result = call_kernel(&mut vm, EncodeUtf8, &[input], true).unwrap();
    let view = vm.str_view(result).unwrap();
    assert!(!view.is_multibyte());
    assert_eq!(&view.bytes()[..prefix], &vec![b'a'; prefix]);
    assert_eq!(&view.bytes()[prefix..], &[128, 255, 0xce, 0xbb]);
    assert!(signal.due());
}

/// The kernels gated at their first chunk (`Vm::kernel_poll`), each with
/// the form making its arguments, N elements long. A press counted: through
/// the engine's call target three chunks' worth quits at a poll, and one
/// short of a chunk ends with a value, never polled, the press pending;
/// through `Vm::primitive`, outside any scope, three chunks end with a
/// value too.
#[test]
fn gated_kernels_take_their_scope_at_their_first_chunk() {
    use crate::Primitive::{Append, CopySequence, EncodeUtf8, Max, Min, Nreverse};
    const K: usize = crate::quit::KERNEL_CHUNK;
    // Each kernel, with the form making its arguments, N elements long.
    type Kernel = (crate::Primitive, fn(usize) -> String);
    let kernels: [Kernel; 8] = [
        (Nreverse, |n| format!("(list (make-list {n} 1))")),
        (CopySequence, |n| format!("(list (make-list {n} 1))")),
        (Append, |n| format!("(list (make-list {n} 1) nil)")),
        (Append, |n| format!("(list (make-string {n} ?a) nil)")),
        (Append, |n| format!("(list (make-bool-vector {n} t) nil)")),
        (Min, |n| format!("(make-list {n} 1)")),
        (Max, |n| format!("(make-list {n} 1)")),
        (EncodeUtf8, |n| format!("(list (make-string {n} ?a t))")),
    ];
    for (p, form) in kernels {
        for (n, engine) in [(3 * K, true), (K - 1, true), (3 * K, false)] {
            let (mut vm, signal) = busy_vm();
            let args = values_of(&mut vm, &form(n));
            assert!(signal.interrupt(), "a busy evaluator takes the press");
            let outcome = call_kernel(&mut vm, p, &args, engine);
            if engine && n > K {
                assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "{p:?} of {n}: no quit at its poll");
                let quit = vm.intern("quit");
                assert!(matches!(vm.mutator.propagated_escape, Some(crate::threaded::Escape::Signal(c, _)) if c == quit), "{p:?}: the quit is pending");
            } else {
                assert!(outcome.is_ok(), "{p:?} of {n} (engine {engine}): the call ends with a value");
                assert!(signal.due(), "{p:?} of {n} (engine {engine}): the press stays pending");
            }
        }
    }
}

/// `nreverse`'s first poll comes at `KERNEL_CHUNK` steps of its walk, as
/// every gated kernel's does: a list between one chunk and two, with a
/// press pending, quits through the engine's call target and is left as it
/// was (the walk writes nothing).
#[test]
fn nreverse_polls_at_its_first_chunk() {
    let (mut vm, signal) = busy_vm();
    let args = values_of(&mut vm, "(list (setq l (let (l) (dotimes (i 20000) (push (- 20000 i) l)) l)))");
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    let outcome = call_kernel(&mut vm, crate::Primitive::Nreverse, &args, true);
    assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "no quit at its first chunk");
    vm.mutator.propagated_escape = None;
    vm.mutator.quit_unwinding = false;
    assert_eq!(eval(&mut vm, "(equal (list (length l) (car l) (nth 19999 l)) '(20000 1 20000))"), Value::TRUE, "the list is whole");
}

/// `nreverse`'s polled walk asks before it checks for the cycle: a list
/// whose last cdr is itself, the cycle found at the step that polls, quits
/// with a press waiting, the list as it was.
#[test]
fn nreverse_polls_at_the_step_that_finds_its_cycle() {
    let (mut vm, signal) = busy_vm();
    let args = values_of(&mut vm, "(list (setq l (let (l) (dotimes (i 16384) (push (- 16384 i) l)) (let ((c (nthcdr 16383 l))) (setcdr c c)) l)))");
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    let outcome = call_kernel(&mut vm, crate::Primitive::Nreverse, &args, true);
    assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "no quit at the step that finds the cycle");
    vm.mutator.propagated_escape = None;
    vm.mutator.quit_unwinding = false;
    let shape = eval(&mut vm, "(let ((c (nthcdr 16383 l))) (list (car l) (car c) (eq (cdr c) c) (car (nthcdr 100 l))))");
    assert_eq!(vm.display(shape).unwrap(), "(1 16384 t 101)", "the list is unmodified");
}

/// `nreverse`'s walk hands off to its polled continuation once Brent's
/// power reaches `KERNEL_CHUNK`, after `KERNEL_CHUNK` - 1 steps: on either side
/// of that, and across it, a proper list comes back reversed, and a list
/// whose cycle the walk finds before the hand-off or after it signals
/// `circular-list` with the list itself, as fns.c's `Fnreverse` does.
#[test]
fn nreverse_is_one_walk_across_its_hand_off() {
    const K: usize = crate::quit::KERNEL_CHUNK;
    let (mut vm, _signal) = busy_vm();
    for n in [1, 2, K - 2, K - 1, K, K + 1, 2 * K - 1, 2 * K, 3 * K + 5] {
        let form = format!("(let (l r) (dotimes (i {n}) (push (- {n} i) l) (push (1+ i) r)) (equal (nreverse l) r))");
        assert_eq!(eval(&mut vm, &form), Value::TRUE, "{form}");
    }
    // (LENGTH, BACK): the last cons's cdr is the BACKth.
    for (length, back) in [(1, 0), (100, 50), (K - 1, 0), (K, 3), (K + 1, K), (3 * K, 0), (3 * K, K + 7)] {
        let form = format!("(let (l) (dotimes (i {length}) (push i l)) (setcdr (nthcdr (1- {length}) l) (nthcdr {back} l)) \
                            (condition-case e (progn (nreverse l) 'returned) (circular-list (eq (car (cdr e)) l))))");
        assert_eq!(eval(&mut vm, &form), Value::TRUE, "{form}");
    }
}
