//! Source guards and lambda lists. A collection keeps a list's compiled closure
//! (`lambda_lists`) while the list lives, moved with what it holds when the
//! heap moves. The mode-line segments' forms: `display/tests.rs`.
use super::*;

#[test]
fn a_failed_compile_restores_the_outer_expansion_names() {
    let mut vm = Vm::new();
    vm.eval_source("(defmacro sc-bad () '(lambda (&rest) sc-generated))").unwrap();
    let before = vm.source_cache_stats().compilations;
    vm.mutator.expanded_symbols = Some(NameSet::from_iter(["sc-outer".to_owned()]));
    let error = vm.eval_source_raw("(sc-bad)").unwrap_err();
    assert_eq!(error, "invalid lambda argument list");
    let names = vm.mutator.expanded_symbols.take().unwrap();
    assert!(names.contains("sc-outer"));
    assert!(names.contains("sc-generated"));
    assert!(!names.contains("sc-bad"));
    assert_eq!(vm.source_cache_stats().compilations, before);
    assert_eq!((vm.mutator.compile_depth, vm.mutator.gc_holds), (0, 0));
    assert_eq!(vm.eval_source("(+ 40 2)").unwrap().as_integer().unwrap(), 42);
    assert!(vm.mutator.expanded_symbols.is_none());
}

/// The value of the variable NAME.
fn variable(vm: &mut Vm, name: &str) -> Value {
    let slot = vm.slot(name);
    vm.var(slot)
}

#[test]
fn a_lambda_snapshot_copies_shared_bytes_once() {
    let mut vm = Vm::new();
    vm.eval_source(
        "(progn (defvar cache-list nil)
                (let ((s (make-string 64 120)))
                  (clear-string s)
                  (setq cache-list (list 'lambda nil (list 'quote (make-vector 32 s)))))
                (funcall cache-list))",
    ).unwrap();
    let list = variable(&mut vm, "cache-list");
    let bytes: usize = vm.lambda_lists[&list.0].snapshot.iter().filter_map(|node| match node {
        LambdaNode::Bytes(_, bytes) => Some(bytes.len()),
        _ => None,
    }).sum();
    assert_eq!(bytes, 64);
}

#[test]
fn shared_lambda_nodes_preserve_identity() -> Result<()> {
    let mut vm = Vm::new();
    let root = vm.eval_source_raw(
        r#"(let* ((s (copy-sequence "text")) (b (unibyte-string 200))
                  (c (cons s b)) (v (vector c c)))
             (vector v v c c s s b b))"#,
    )?;
    let snapshot = LambdaList::snapshot(root, vm.conses(), |v| vm.object_if(v)).unwrap();
    assert_eq!(snapshot.len(), 5);
    let entry = LambdaList { snapshot, closure: Value::NIL, world: 0 };
    assert!(entry.unchanged(vm.conses(), |v| vm.object_if(v)));
    let copy = vm.byte_string(&[200]);
    vm.objects.update_element(root.object_index()?, 7, copy).unwrap();
    assert!(!entry.unchanged(vm.conses(), |v| vm.object_if(v)));
    Ok(())
}

#[test]
fn lambda_snapshots_stop_at_the_limit_and_on_cycles() -> Result<()> {
    let mut vm = Vm::new();
    let cycle = vm.alloc_cons(Value::NIL, Value::NIL);
    vm.conses.set_cdr(cycle.index(3)?, cycle);
    let vector = vm.allocate_object(data::Object::Vector(vec![Value::NIL]));
    vm.objects.update_element(vector.object_index()?, 0, vector).unwrap();
    let distinct = (1..LAMBDA_WALK_LIMIT).map(|_| vm.byte_string(&[200])).collect();
    let full = vm.allocate_object(data::Object::Vector(distinct));
    let larger = vm.alloc_cons(Value::NIL, full);
    let wide = vm.allocate_object(data::Object::Vector(vec![Value::NIL; LAMBDA_WALK_LIMIT]));
    let nested = vm.allocate_object(data::Object::Vector(vec![wide]));
    let snapshot = |value| LambdaList::snapshot(value, vm.conses(), |v| vm.object_if(v));
    assert_eq!(snapshot(full).unwrap().len(), LAMBDA_WALK_LIMIT);
    assert!(snapshot(larger).is_none());
    assert!(snapshot(wide).is_some());
    assert!(snapshot(nested).is_none());
    assert!(snapshot(cycle).is_none());
    assert!(snapshot(vector).is_none());
    Ok(())
}

/// A list's entry goes with the list, and only then.
#[test]
fn a_lambda_list_entry_dies_with_its_list() {
    let mut vm = Vm::new();
    vm.eval_source("(progn (defvar cache-list (list 'lambda '() 1)) (funcall cache-list))").unwrap();
    let list = variable(&mut vm, "cache-list");
    assert!(vm.lambda_lists.contains_key(&list.0), "called, so cached");
    vm.collect_garbage();
    // Read again: a collection may move it.
    let list = variable(&mut vm, "cache-list");
    assert!(vm.lambda_lists.contains_key(&list.0), "the list lives, so its entry does");
    let entries = vm.lambda_lists.len();
    vm.eval_source("(setq cache-list nil)").unwrap();
    vm.collect_garbage();
    assert_eq!(vm.lambda_lists.len(), entries - 1, "the list died, so its entry did");
}

/// A moving collection rewrites the key and what the entry holds: the
/// closure still runs, and nothing compiles or expands again.
#[test]
fn a_moved_lambda_list_keeps_its_closure() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.eval_source(
        "(progn (defvar cache-expansions 0)
                (defmacro cache-counted (v) (setq cache-expansions (1+ cache-expansions)) (aref (aref v 0) 0))
                (defvar cache-list nil)
                (defvar cache-byte nil)
                (let ((garbage (make-list 2000 (copy-sequence \"g\"))))
                  (setq cache-byte (unibyte-string 200)
                        cache-list (list 'lambda '(x) (list '+ 'x (list 'cache-counted (vector cache-byte cache-byte)) (length garbage))))))",
    )
    .unwrap();
    let call = |vm: &mut Vm| vm.eval_source("(list (funcall cache-list 1) cache-expansions)").unwrap().display().unwrap();
    assert_eq!(call(&mut vm), "(2201 1)");
    let byte = variable(&mut vm, "cache-byte");
    let before = (variable(&mut vm, "cache-list"), vm.source_cache_stats().lambda_compiles);
    vm.collect_garbage();
    let list = variable(&mut vm, "cache-list");
    assert_ne!(list, before.0, "the fixture must move the list");
    assert_ne!(variable(&mut vm, "cache-byte"), byte, "the fixture must move the byte string");
    assert!(vm.lambda_lists.contains_key(&list.0), "kept under the moved key");
    assert_eq!(call(&mut vm), "(2201 1)");
    assert_eq!(vm.source_cache_stats().lambda_compiles, before.1, "compiled once");
    vm.eval_source("(aset cache-byte 0 220)").unwrap();
    assert_eq!(call(&mut vm), "(2221 2)");
}

/// Every Value ENTRY's snapshot names, read from the nodes themselves.
fn snapshot_values(entry: &LambdaList) -> Vec<Value> {
    entry.snapshot.iter().flat_map(|node| match node {
        LambdaNode::Cons(node, car, cdr) => vec![*node, *car, *cdr],
        LambdaNode::Text(node, ..) | LambdaNode::Bytes(node, _) => vec![*node],
        LambdaNode::Vector(node, items) => std::iter::once(*node).chain(items.iter().copied()).collect(),
    }).collect()
}

/// Whether V, a Value the snapshot fixture holds, is live: verify mode
/// poisons a freed cons and frees an object's entry, and reuses neither.
/// `nil`, `t`, fixnums and symbols are never freed.
fn live(vm: &Vm, v: Value) -> bool {
    match v.tag() {
        _ if v == Value::NIL || v == Value::TRUE => true,
        1 | 7 => true,
        3 => vm.cons_pair(v).is_ok_and(|pair| pair != (crate::gc::POISON, crate::gc::POISON)),
        0 => vm.object(v).is_ok(),
        tag => panic!("the fixture holds no Value of tag {tag}: {v:?}"),
    }
}

/// An old child only the snapshot still reaches lives through a
/// collection, in place or moving: no new object takes its index and
/// passes for it, and the next call sees the change and compiles again.
#[test]
fn a_snapshot_keeps_the_children_only_it_names() {
    for moving in [false, true] {
        let mut vm = Vm::new();
        vm.set_gc_verify(true);
        vm.set_gc_moving(moving);
        vm.eval_source(
            "(progn (defvar cache-list (list 'lambda '() (list 'car (list 'quote (list 'old 'child)))))
                    (funcall cache-list)
                    (setcar (cdr (cdr cache-list)) (list 'quote 'new)))",
        )
        .unwrap();
        let compiles = vm.source_cache_stats().lambda_compiles;
        vm.collect_garbage();
        let list = variable(&mut vm, "cache-list");
        let values = snapshot_values(&vm.lambda_lists[&list.0]);
        let dead: Vec<Value> = values.into_iter().filter(|&v| !live(&vm, v)).collect();
        assert!(dead.is_empty(), "the snapshot names freed objects {dead:?} (moving: {moving})");
        assert_eq!(vm.eval_source("(funcall cache-list)").unwrap().display().unwrap(), "new", "moving: {moving}");
        assert_eq!(vm.source_cache_stats().lambda_compiles, compiles + 1, "changed, so compiled again (moving: {moving})");
    }
}

/// However many weak rounds a mark takes, each live entry is traced once:
/// a chain through a key-weak table, whose next key each entry's value
/// holds, makes a round per link, and a list the chain's last value holds
/// is found live only in the last of them.
#[test]
fn a_live_entry_is_traced_once_per_collection() {
    let mut vm = Vm::new();
    vm.eval_source(
        "(progn (defvar cache-lists (list (list 'lambda '() 1) (list 'lambda '() 2) (list 'lambda '() 3)))
                (funcall (car cache-lists)) (funcall (car (cdr cache-lists))) (funcall (car (cdr (cdr cache-lists))))
                (defvar cache-chain (make-hash-table :weakness 'key :test 'eq))
                (defvar cache-chain-head (list 'link))
                (let ((key cache-chain-head))
                  (dotimes (_ 4) (let ((next (list 'link))) (puthash key (list next) cache-chain) (setq key next)))
                  (let ((late (list 'lambda '() 4))) (funcall late) (puthash key (list late) cache-chain))))",
    )
    .unwrap();
    vm.collect_garbage();
    let (rounds, traced) = vm.gc.stress.last_mark;
    assert!(rounds > 5, "the chain must force a round per link: {rounds}");
    assert_eq!(traced, vm.lambda_lists.len(), "each live entry traced once, in {rounds} rounds");
    let late = vm
        .eval_source_raw(
            "(let ((key cache-chain-head)) (dotimes (_ 4) (setq key (car (gethash key cache-chain)))) (car (gethash key cache-chain)))",
        )
        .unwrap();
    assert!(vm.lambda_lists.contains_key(&late.0), "the last round's list was traced, so kept");
}

/// A constant expander returns its literal by identity. Changing it leaves
/// the macro's function cell untouched, but invalidates both kinds of call.
#[test]
fn changing_an_expansion_in_place_invalidates_source_and_prepared_calls() {
    let mut vm = Vm::new();
    vm.eval_source("(defmacro sc-constant () '(+ 1 2))").unwrap();
    let slot = vm.slot("sc-constant");
    let version = vm.slots[slot].version;
    let ordinary = |vm: &mut Vm| vm.eval_source_raw("(sc-constant)").unwrap().as_integer().unwrap();
    let handle = vm.prepare_source("(lambda () (sc-constant))").unwrap();
    let prepared = |vm: &mut Vm| vm.invoke_prepared_raw(handle, &[]).unwrap().as_integer().unwrap();
    assert_eq!((ordinary(&mut vm), prepared(&mut vm)), (3, 3));
    let before = vm.source_cache_stats();
    assert_eq!((ordinary(&mut vm), prepared(&mut vm)), (3, 3));
    assert_eq!(vm.source_cache_stats().hits, before.hits + 1);
    assert_eq!(vm.source_cache_stats().compilations, before.compilations);

    vm.eval_source("(setcar (cdr (macroexpand '(sc-constant))) 40)").unwrap();
    assert_eq!(vm.slots[slot].version, version);
    let stale = vm.source_cache_stats();
    assert_eq!((ordinary(&mut vm), prepared(&mut vm)), (42, 42));
    let fresh = vm.source_cache_stats();
    assert_eq!(fresh.invalidations, stale.invalidations + 2);
    assert_eq!(fresh.compilations, stale.compilations + 2);
}

#[test]
fn clearing_lookups_keeps_prepared_code_and_the_lisp_counters() {
    let mut vm = Vm::new();
    let handle = vm.prepare_source("(lambda () '(kept))").unwrap();
    vm.eval_source("(+ 40 2)").unwrap();
    vm.eval_source("(+ 40 2)").unwrap();
    vm.source_cache.stats.disk_hits = 9;
    let stats = vm.source_cache_stats();
    vm.cache_primitive(Primitive::CacheClear, 0).unwrap();
    vm.collect_garbage();
    let value = vm.invoke_prepared_raw(handle, &[]).unwrap();
    assert_eq!(vm.display(value).unwrap(), "(kept)");
    let counters = vm.cache_primitive(Primitive::CacheStats, 0).unwrap();
    assert_eq!(vm.display(counters).unwrap(), format!("[{} {} {} 9 0]", stats.hits, stats.compilations, stats.invalidations));
    assert_eq!(vm.prepared_ir(PreparedHandle(handle.0 + 1)).unwrap_err(), "invalid prepared handle");
}
