use super::*;
#[test]
fn sibling_closures_share_one_mutable_cell_through_compaction() {
    let mut vm = Vm::new();
    let pair = vm
        .eval_source_raw("(let ((x 7)) (cons (lambda () (setq x (1+ x))) (lambda () x)))")
        .unwrap();
    let mut roots = [pair];
    vm.collect(&mut roots);
    let (writer, reader) = vm.cons_pair(roots[0]).unwrap();
    let w = &vm.closures[writer.index(4).unwrap()].captures;
    let r = &vm.closures[reader.index(4).unwrap()].captures;
    assert_eq!(w, r);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].tag(), 5);
    assert_eq!(vm.cells.len(), 1);
    vm.declare_special_raw("survivor", reader);
    vm.collect(&mut []);
    assert_eq!(
        vm.cells.len(),
        1,
        "reader keeps the shared binding alive after writer dies"
    );
    let value = vm.eval_source_raw("(funcall survivor)").unwrap();
    assert_eq!(value.as_integer().unwrap(), 7);
}

#[test]
fn immutable_captures_are_inline_values_not_shared_cells() {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw("(let ((a 7)) (lambda () a))").unwrap();
    let captures = &vm.closures[value.index(4).unwrap()].captures;
    assert_eq!(
        captures,
        &[Value::integer(7).unwrap()],
        "immutable binding should not be boxed"
    );
    assert!(vm.cells.is_empty());
}

#[test]
fn macro_expanded_mutation_shares_the_binder_not_a_snapshot() {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw("(defmacro bump () '(setq a (1+ a))) (let ((a 0)) (let ((writer (lambda () (bump))) (reader (lambda () (bump)))) (funcall writer) (funcall reader)))").unwrap();
    assert_eq!(
        value.as_integer().unwrap(),
        2,
        "macro-introduced writes need a shared lexical cell"
    );
}

#[test]
fn unused_lexicals_are_not_retained_by_a_closure() {
    let mut vm = Vm::new();
    let baseline = vm.conses.live();
    let value = vm
        .eval_source_raw("(let ((a (cons 1 nil)) (unused (cons 2 nil))) (lambda () a))")
        .unwrap();
    let mut roots = [value];
    vm.collect(&mut roots);
    assert_eq!(
        vm.conses.live(),
        baseline + 1,
        "closure must not retain the unused cons"
    );
    assert_eq!(vm.closures[roots[0].index(4).unwrap()].captures.len(), 1);
}

#[test]
fn captures_only_free_variables_unless_expansion_can_change() {
    let mut vm = Vm::new();
    for (source, count, retained) in [
        ("(let ((a 1) (b 2) (c 3) (d 4)) (lambda (x) (+ a x)))", 1, false),
        ("(let ((a 1) (b 2)) (lambda (a) a))", 0, false),
        ("(let ((a 1) (b 2)) (lambda () 'a))", 0, false),
        ("(let ((a 1) (b 2)) (lambda () (lambda () b)))", 1, false),
        ("(defmacro read-a () 'a) (let ((a 1) (b 2)) (lambda () (read-a)))", 2, true),
        ("(let ((a 1) (b 2)) (lambda () (unknown-head a)))", 2, true),
    ] {
        let value = vm.eval_source_raw(source).unwrap();
        let closure = &vm.closures[value.index(4).unwrap()];
        assert_eq!(closure.captures.len(), count, "{source}");
        let function = &vm.functions[closure.function];
        assert_eq!(function.captures, count);
        assert_eq!(function.source.is_some(), retained, "{source}");
    }
}
