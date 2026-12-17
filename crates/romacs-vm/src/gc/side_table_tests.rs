//! Side tables with edges that need no write to their old owner.
use crate::{Value, Vm, data::Object};

#[test]
fn a_minor_synchronizes_an_old_pair_and_prunes_only_dead_new_cells() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    let cell = vm.alloc_cell(Value::NIL);
    let pair = vm.alloc_cons(Value::TRUE, Value::NIL);
    vm.cell_pairs.insert(cell, pair);
    let root = Value::reference(cell, 5);
    assert!(vm.collect_minor(&[root]));
    let child = vm.alloc_cons(Value::TRUE, Value::NIL);
    vm.conses.set_cdr(pair.payload(), child);
    let dead = vm.alloc_cell(Value::NIL);
    let kept = vm.alloc_cons(Value::NIL, Value::NIL);
    vm.cell_pairs.insert(dead, kept);
    assert!(vm.collect_minor(&[root, kept]));
    assert_eq!(vm.cells[cell], child);
    assert_eq!(vm.cell_pairs.cell_of(pair), Some(cell));
    assert!(vm.conses.old(child.payload()));
    assert!(vm.cells.is_free(dead));
    assert!(!vm.cell_pairs.is_paired(dead));
    assert_eq!(vm.cell_pairs.cell_of(kept), None);
    assert!(vm.cell_pairs.added().next().is_none());
}

#[test]
fn a_minor_keeps_a_replacement_snapshot_but_drops_a_dead_young_key() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.eval_source("(progn (defvar held (list 'lambda nil 1)) (funcall held))").unwrap();
    vm.collect_garbage();
    let before = vm.lambda_lists.len();
    vm.eval_source("(progn (setcar (cdr (cdr held)) (list 'quote (list 42))) (funcall held)
                           (funcall (list 'lambda nil 17)))").unwrap();
    assert_eq!(vm.lambda_lists.len(), before + 1);
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.lambda_lists.len(), before);
    assert!(vm.lambda_list_writes.is_empty());
    let compiles = vm.source_cache_stats().lambda_compiles;
    assert_eq!(vm.eval_source("(car (funcall held))").unwrap().as_integer().unwrap(), 42);
    assert_eq!(vm.source_cache_stats().lambda_compiles, compiles);
    assert!(vm.collect_minor(&[]));
}

fn register(vm: &mut Vm, id: i64) -> Value {
    let f = vm.allocate_object(Object::Finalizer(Value::integer(id).unwrap()));
    vm.aftermath.register(f);
    f
}

#[test]
fn minors_queue_only_new_finalizers_and_a_full_preserves_both_orders() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    register(&mut vm, 1);
    vm.promote_all();
    let first = register(&mut vm, 2);
    let live = register(&mut vm, 3);
    let second = register(&mut vm, 4);
    assert!(vm.collect_minor(&[live]));
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.aftermath.queue_lengths(), (2, 2));
    assert_eq!(vm.aftermath.doomed().collect::<Vec<_>>(), [first, second]);
    vm.collect(&mut []);
    let queued: Vec<_> = vm.aftermath.doomed().map(|f| {
        let Object::Finalizer(id) = vm.object(f).unwrap() else { panic!("lost finalizer") };
        id.integer_value().unwrap()
    }).collect();
    assert_eq!(queued, [2, 4, 1, 3]);
}
