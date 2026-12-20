use super::{Arc, CharTable, CharTableNode, CharTableNodeHandle, CharTableSlot, Value, Vm, data, optimize};

fn run(vm: &mut Vm, source: &str) -> Value { vm.eval_source_raw(source).unwrap() }

thread_local! {
    /// Calls of `wrote` on this thread.
    pub(super) static WROTE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Reads of one character that descended a table's nodes, on this thread.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Reads of a row of characters (`flat`), on this thread.
    pub(super) static ROW_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The calls of `wrote` that WRITE makes.
fn funnelled(write: impl FnOnce()) -> usize {
    let before = WROTE.with(std::cell::Cell::get);
    write();
    WROTE.with(std::cell::Cell::get) - before
}

/// Every write to a table the VM holds is counted (`Vm::char_table_at_mut`):
/// what its flat views and syntax summaries stand on.
#[test]
fn every_write_to_a_held_table_moves_the_vms_count() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    run(&mut vm, "(progn (defvar count-ct (make-char-table 'x)) (put 'x 'char-table-extra-slots 1)
      (defvar count-ex (make-char-table 'x)) (defvar count-st (copy-syntax-table))
      (defvar count-cat (copy-category-table)) (defvar count-map (make-keymap))
      (define-category ?Z \"test\" count-cat))");
    let writes = [
        "(aset count-ct ?a 1)", "(aset count-ct ?é 1)", "(set-char-table-range count-ct '(#x3000 . #x23000) 'r)",
        "(set-char-table-range count-ct nil 'd)", "(set-char-table-parent count-ct count-st)",
        "(set-char-table-extra-slot count-ex 0 'e)", "(modify-syntax-entry ?é \"w\" count-st)",
        "(modify-category-entry ?é ?Z count-cat)", "(define-key count-map \"a\" 'ignore)",
        "(optimize-char-table count-ct)",
    ];
    for write in writes {
        let before = vm.char_table_writes();
        run(&mut vm, write);
        assert!(vm.char_table_writes() > before, "{write} is not counted");
    }
}

/// A write in place to an old table's own nodes restamps them, so a
/// minor reads the young values it gave them.
#[test]
fn a_minor_keeps_what_a_write_in_place_gave() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    run(&mut vm, "(setq gc-cons-threshold 1000000000 own-table (make-char-table 'own))
      (aset own-table ?a 0) (aset own-table ?é 0)");
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    run(&mut vm, "(aset own-table ?a (list 'young-a)) (aset own-table ?é (list 'young-e))");
    assert!(vm.collect_minor(&[]));
    run(&mut vm, "(dotimes (i 2000) (setq own-junk (list i i)))");
    assert!(vm.collect_minor(&[]));
    let kept = run(&mut vm, "(list (aref own-table ?a) (aref own-table ?é))");
    assert_eq!(vm.display(kept).unwrap(), "((young-a) (young-e))");
    vm.collect(&mut []);
}

/// A write to an old char table stores into its entry, as any table
/// write does: `DIRTY` and its card, so a forked job sees it wrote.
/// The nodes are immutable, so the entry's new root is the write.
#[test]
fn a_write_dirties_the_char_tables_entry() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    run(&mut vm, "(progn (defvar dirty-ct (make-char-table 'x)) (defvar dirty-st (copy-syntax-table)))");
    let writes = [
        ("dirty-ct", "(aset dirty-ct ?a 1)"),
        ("dirty-ct", "(aset dirty-ct ?é 1)"),
        ("dirty-ct", "(set-char-table-range dirty-ct '(#x3000 . #x23000) 'r)"),
        ("dirty-st", "(modify-syntax-entry ?é \"w\" dirty-st)"),
    ];
    for (table, write) in writes {
        vm.collect_compacting();
        let index = run(&mut vm, table).index(0).unwrap() - 1;
        assert!(vm.objects.old(index) && !vm.objects.stored_into(index), "{write}: clean before");
        run(&mut vm, write);
        let card = vm.objects.touched().iter().any(|run| run.contains(&index));
        assert!(vm.objects.stored_into(index) && card, "{write}: the entry and its card are stored into");
    }
}

/// A table whose root lands where a freed table's was is still another
/// table to what keys on serials; a copy, which shares its template's
/// root, and a new table and a literal read each take a serial of their own.
#[test]
fn a_table_where_a_freed_table_was_has_its_own_serial() {
    let template = CharTable::new(Value::NIL);
    let mut freed_serials = std::collections::HashMap::new();
    let mut landed = 0;
    for _ in 0..10_000 {
        let freed = CharTable::new(Value::NIL);
        freed_serials.insert(Arc::as_ptr(&freed.root) as usize, freed.serial);
        drop(freed);
        let made = CharTable::new(Value::NIL);
        if let Some(&prior_serial) = freed_serials.get(&(Arc::as_ptr(&made.root) as usize)) {
            landed += 1;
            assert_ne!(made.serial, prior_serial, "a table where a freed table was took its serial");
            if landed >= 10 {
                break;
            }
        }
    }
    assert!(landed > 0, "no table landed where a freed table was: the case is not exercised");
    let copy = template.clone();
    assert!(Arc::ptr_eq(&copy.root, &template.root) && copy.serial != template.serial);
    let mut vm = Vm::new();
    let literal = run(&mut vm, &format!("#^[nil nil test nil{}]", " nil".repeat(64)));
    let made = run(&mut vm, "(make-char-table 'test)");
    let serials = [vm.char_table_serial(literal), vm.char_table_serial(made), template.serial];
    assert!(serials.iter().all(|&serial| serial != 0), "{serials:?}");
    assert!(serials[0] != serials[1] && serials[0] != serials[2] && serials[1] != serials[2], "{serials:?}");
}

/// A read of the entries sees what a map would, in its order, once for a
/// node two slots share, and passes nothing to the funnel nor counts an edit.
#[test]
fn a_read_of_the_entries_is_a_maps_walk_and_writes_nothing() {
    let int = |n| Value::integer(n).unwrap();
    let mut table = CharTable::new(Value::NIL);
    table.set(200, int(1)).unwrap();
    table.set(300, int(2)).unwrap();
    table.set(0x10005, int(3)).unwrap();
    table.set_range(0x20000, 0x2ffff, int(4)).unwrap();
    // A node two root slots share, made here by hand (`set-char-table-range`
    // with a sub-char-table shares one too): the walk visits it once.
    let mut slots = table.root.slots.clone();
    slots[5] = slots[0].clone();
    table.root = CharTableNode::made(0, 0, slots);
    let mut before = vec![];
    table.map_entries(&mut |value| before.push(*value));
    let edits = table.edits.get();
    let mut read = vec![];
    assert_eq!(funnelled(|| read = table.entry_values()), 0, "a read passes nothing");
    assert_eq!(table.edits.get(), edits, "a read counts no edit");
    let mut after = vec![];
    table.map_entries(&mut |value| after.push(*value));
    assert_eq!(read, before, "a read sees what a map would, in its order");
    assert_eq!(after, before, "a read leaves the entries as they were");
    assert!(read.contains(&int(2)) && read.contains(&int(3)) && read.contains(&int(4)));
    assert_eq!(read.iter().filter(|&&v| v == int(1)).count(), 1, "the shared node once");
}

/// Each way to write a table makes a new version: its edits count it,
/// a write to what it holds makes a new root, and the old root, which a
/// copy or a view may hold, is as it was.
#[test]
fn every_write_is_a_new_version() {
    type Write = Box<dyn Fn(&mut CharTable)>;
    let one = Value::integer(1).unwrap();
    let mut table = CharTable::new(Value::NIL);
    let writes: Vec<(&str, Write, bool)> = vec![
        ("a whole slot", Box::new(move |t| t.set_range(0x10000, 0x1ffff, one).unwrap()), true),
        ("a character", Box::new(move |t| t.set(200, one).unwrap()), true),
        ("an ASCII character", Box::new(move |t| t.set(5, one).unwrap()), true),
        ("a fill", Box::new(|t| t.fill(&CharTableSlot::value(Value::NIL))), true),
        ("an expansion", Box::new(move |t| { t.set(300, one).unwrap(); t.expand(256, vec![one; 128]).unwrap(); }), true),
        ("an optimization", Box::new(|t| t.set_root(optimize(&t.root, &mut |a, b| Ok::<bool, ()>(a == b)).unwrap())), true),
        ("a map", Box::new(|t| t.map_entries(&mut |value| *value = Value::NIL)), true),
        ("the default", Box::new(move |t| t.set_default(one)), false),
        ("the parent", Box::new(|t| t.set_parent(Value::NIL)), false),
    ];
    for (what, write, contents) in writes {
        table.set(65537, one).unwrap();
        let (root, edits) = (Arc::clone(&table.root), table.edits.get());
        let before: Vec<Value> = [5, 200, 300, 65537, 0x10001].iter().map(|&c| CharTableNode::get(&root, c)).collect();
        write(&mut table);
        assert!(table.edits.get() > edits, "{what}: an edit");
        assert_eq!(!Arc::ptr_eq(&root, &table.root), contents, "{what}: a new root");
        let after: Vec<Value> = [5, 200, 300, 65537, 0x10001].iter().map(|&c| CharTableNode::get(&root, c)).collect();
        assert_eq!(before, after, "{what}: the old root holds what it held");
        assert!(table.ascii.same(&CharTable::ascii_from_root(&table.root)), "{what}: the ASCII slot follows the root");
    }
    let mut extra = CharTable::new(Value::NIL);
    extra.initialize(2, Value::NIL).unwrap();
    let edits = extra.edits.get();
    extra.set_extra(0, one);
    extra.set_extras(&[one, one]);
    assert_eq!(extra.edits.get(), edits + 2, "an extra slot, then every extra slot");
}

fn child(node: &CharTableNodeHandle, slot: usize) -> CharTableNodeHandle {
    let CharTableSlot::Node(child) = &node.slots[slot] else { panic!("expected retained subdivision") };
    Arc::clone(child)
}

#[test]
fn equal_contents_retain_distinct_subdivision_history() {
    fn assert_send<T: Send + Sync>() {}
    assert_send::<CharTable>();
    assert_send::<CharTableNodeHandle>();
    let mut plain = CharTable::new(Value::NIL);
    plain.initialize(0, Value::TRUE).unwrap();
    let mut historical = plain.clone();
    let bytes = historical.storage_bytes(true);
    // Even an equal single-character assignment must allocate every level.
    historical.set(65537, Value::TRUE).unwrap();
    let one = child(&historical.root, 1);
    let two = child(&one, 0);
    let three = child(&two, 0);
    for (node, depth, min_char, count) in [
        (&historical.root, 0, 0, 64), (&one, 1, 65536, 16),
        (&two, 2, 65536, 32), (&three, 3, 65536, 128),
    ] {
        assert_eq!((node.depth, node.min_char, node.slots.len()), (depth, min_char, count));
    }
    historical.set(65537, Value::NIL).unwrap();
    historical.set(65537, Value::TRUE).unwrap();
    let again = child(&child(&child(&historical.root, 1), 0), 0);
    assert!(!Arc::ptr_eq(&three, &again), "a write makes its path anew");
    assert_eq!(CharTableNode::get(&three, 65537), Value::TRUE);
    for index in [0, 65535, 65536, 65537, 65663, 131_071, CharTable::LEN - 1] {
        assert_eq!(plain.get(index).unwrap(), historical.get(index).unwrap());
    }
    assert!(plain.uniform_print_fields().is_some());
    assert!(historical.uniform_print_fields().is_none());
    assert!(historical.storage_bytes(true) > bytes);
}

#[test]
fn whole_slot_overwrites_detach_but_do_not_mutate_retained_nodes() {
    let mut table = CharTable::new(Value::NIL);
    table.set(65537, Value::TRUE).unwrap();
    let retained = child(&table.root, 1);
    let weak = Arc::downgrade(&retained);
    table.set_range(65536, 131_071, Value::NIL).unwrap();
    assert_eq!(table.root.slots[1].get(), Some(Value::NIL));
    assert_eq!(table.get(65537).unwrap(), Value::NIL);
    assert_eq!(CharTableNode::get(&retained, 65537), Value::TRUE);
    assert_eq!(CharTableNode::get(&retained, 65538), Value::NIL);
    // A later write must build a new subtree, never resurrect the detached one.
    table.set(65538, Value::TRUE).unwrap();
    assert!(!Arc::ptr_eq(&retained, &child(&table.root, 1)));
    assert_eq!(CharTableNode::get(&retained, 65538), Value::NIL);
    drop(retained);
    assert!(weak.upgrade().is_none());
}

#[test]
fn whole_slot_overwrite_destroys_only_covered_history() {
    let mut table = CharTable::new(Value::NIL);
    table.set(1, Value::NIL).unwrap();
    let (one, two) = (child(&table.root, 0), child(&child(&table.root, 0), 0));
    table.set_range(0, 127, Value::NIL).unwrap();
    assert_eq!(child(&child(&table.root, 0), 0).slots[0].get(), Some(Value::NIL), "the block is a value");
    assert!(matches!(two.slots[0], CharTableSlot::Node(_)), "the old node keeps its child");
    table.set_range(0, 4095, Value::NIL).unwrap();
    assert_eq!(child(&table.root, 0).slots[0].get(), Some(Value::NIL));
    assert!(matches!(one.slots[0], CharTableSlot::Node(_)));
    table.set_range(0, 65535, Value::NIL).unwrap();
    assert!(table.uniform_print_fields().is_some());
    table.set(CharTable::LEN - 1, Value::TRUE).unwrap();
    table.set_range(0, CharTable::LEN - 1, Value::NIL).unwrap();
    assert!(table.uniform_print_fields().is_some());
    assert_eq!(table.storage_bytes(true), CharTable::new(Value::NIL).storage_bytes(true));
}

/// A copy shares its nodes until either is written: a write to one is
/// not seen through the other (GNU's `copy_char_table` copies them).
#[test]
fn copies_share_nodes_until_written() {
    let mut original = CharTable::new(Value::NIL);
    original.set(65537, Value::TRUE).unwrap();
    original.set(0x20001, Value::TRUE).unwrap();
    let mut copy = original.clone();
    assert!(Arc::ptr_eq(&original.root, &copy.root));
    copy.set(65537, Value::NIL).unwrap();
    original.set(65538, Value::TRUE).unwrap();
    assert!(!Arc::ptr_eq(&original.root, &copy.root));
    assert_eq!(original.get(65537).unwrap(), Value::TRUE);
    assert_eq!(copy.get(65537).unwrap(), Value::NIL);
    assert_eq!(original.get(65538).unwrap(), Value::TRUE);
    assert_eq!(copy.get(65538).unwrap(), Value::NIL);
    assert!(Arc::ptr_eq(&child(&original.root, 2), &child(&copy.root, 2)), "a slot neither wrote is shared");
    assert!(copy.uniform_print_fields().is_none());
}

#[test]
fn retained_leaf_payload_is_forwarded_by_existing_collector() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    run(&mut vm, "(make-vector 100 nil)");
    run(&mut vm, "(setq ct-leaf (make-char-table nil)) (aset ct-leaf 65537 (list (copy-sequence \"leaf-payload\")))");
    let table_value = vm.var(vm.names["ct-leaf"]);
    let data::Object::CharTable(table) = vm.object(table_value).unwrap() else { panic!() };
    let leaf = child(&child(&child(&table.root, 1), 0), 0);
    let before = CharTableNode::get(&leaf, 65537);
    vm.collect(&mut []);
    let table_value = vm.var(vm.names["ct-leaf"]);
    let data::Object::CharTable(table) = vm.object(table_value).unwrap() else { panic!() };
    let after_leaf = child(&child(&child(&table.root, 1), 0), 0);
    assert!(Arc::ptr_eq(&leaf, &after_leaf), "native identity survives moving GC");
    let after = CharTableNode::get(&leaf, 65537);
    assert_ne!(before, after, "fixture must move the payload");
    assert_eq!(vm.display(after).unwrap(), "(\"leaf-payload\")");
    assert_eq!(table.get(65537).unwrap(), after);
}

#[test]
fn initial_contents_and_default_are_independent_raw_values() {
    let mut table = CharTable::new(Value::NIL);
    table.initialize(0, Value::TRUE).unwrap();
    table.default = Value::NIL;
    assert_eq!(table.get(3).unwrap(), Value::TRUE);
    table.set(3, Value::NIL).unwrap();
    table.default = Value::integer(42).unwrap();
    assert_eq!(CharTableNode::get(&table.root, 3), Value::NIL);
    assert_eq!(table.get(3).unwrap(), table.default);
    assert_eq!(table.get(4).unwrap(), Value::TRUE);
}

#[test]
fn standard_case_table_is_lazy_identity_bearing_ascii_graph() {
    let mut vm = Vm::new();
    assert_eq!(vm.heap_stats().live_objects, 0, "case table must be lazy");
    let metadata = run(&mut vm, "(get 'case-table 'char-table-extra-slots)");
    assert_eq!(vm.display(metadata).unwrap(), "3", "case-table metadata exists before first standard table access");
    let extra = run(&mut vm, "(char-table-extra-slot (make-char-table 'case-table) 2)");
    assert_eq!(extra, Value::NIL);
    let got = vm.eval_source_raw("(let ((d (standard-case-table))) (list (eq d (standard-case-table)) (char-table-subtype d) (get 'case-table 'char-table-extra-slots) (aref d 65) (aref d 127) (aref d 128) (aref (char-table-extra-slot d 0) 97) (aref (char-table-extra-slot d 1) 65) (aref (char-table-extra-slot d 2) 65) (aref (char-table-extra-slot d 2) 97) (eq (char-table-extra-slot (char-table-extra-slot d 1) 2) (char-table-extra-slot d 2))))");
    assert!(got.is_ok(), "standard-case-table must be callable: {got:?}");
    assert_eq!(vm.display(got.unwrap()).unwrap(), "(t case-table 3 97 127 nil 65 97 97 65 t)", "ASCII graph and stable identity");
    // No Lisp binding retains the table: only the native standard root does.
    run(&mut vm, "(aset (standard-case-table) 65 999)");
    vm.collect(&mut []);
    let got = run(&mut vm, "(aref (standard-case-table) 65)");
    assert_eq!(vm.display(got).unwrap(), "999", "native root survives moving GC");
}

#[test]
fn keymap_character_table_inherits_parent() {
    let mut vm = Vm::new();
    let value = run(&mut vm, "(let* ((m (make-keymap)) (p (make-char-table nil))) (set-char-table-range p 65 'foo) (set-char-table-parent (nth 1 m) p) (list (aref (nth 1 m) 65) (lookup-key m [65])))");
    assert_eq!(vm.display(value).unwrap(), "(foo foo)");
}

#[test]
fn parent_and_range_referents_survive_moving_collection() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    assert_eq!(vm.heap_stats().live_objects, 0, "character tables must not allocate at startup");
    run(&mut vm, "(make-vector 100 nil)");
    run(&mut vm, "(setq ct-chain (make-char-table nil)) (set-char-table-parent ct-chain (make-char-table nil)) (set-char-table-range (char-table-parent ct-chain) '(128 . 4194303) (list (copy-sequence \"range-payload\")))");
    let before = vm.var(vm.names["ct-chain"]);
    vm.collect(&mut []);
    let after = vm.var(vm.names["ct-chain"]);
    assert_ne!(before, after, "fixture must move the rooted child");
    let value = run(&mut vm, "(aref ct-chain 128512)");
    assert_eq!(vm.display(value).unwrap(), "(\"range-payload\")");
}

#[test]
fn interval_overwrites_match_dense_reference() {
    let mut table = CharTable::new(Value::NIL);
    let mut expected = [Value::NIL; 256];
    for step in 0..256usize {
        let start = (step * 97) % 256;
        let end = (start + step % 31).min(255);
        let value = Value::integer(step % 5).unwrap();
        table.set_range(start, end, value).unwrap();
        expected[start..=end].fill(value);
        for (i, &want) in expected.iter().enumerate() { assert_eq!(table.get(i).unwrap(), want); }
    }
}

#[test]
fn broad_ranges_remain_compressed() {
    let mut vm = Vm::new();
    let result = vm.eval_source_raw("(setq ct-wide (make-char-table nil 'init)) (set-char-table-range ct-wide '(128 . 4194303) 'wide)");
    assert!(result.is_ok(), "set-char-table-range must be callable: {result:?}");
    let data::Object::CharTable(table) = vm.object(vm.var(vm.names["ct-wide"])).unwrap() else { panic!() };
    assert!(table.storage_bytes(true) < 4096, "a broad range must remain compressed");
    eprintln!("compressed 128..4194303: {} bytes", table.storage_bytes(true));
    let value = run(&mut vm, "(list (aref ct-wide 127) (aref ct-wide 128) (aref ct-wide 128512) (aref ct-wide 4194303))");
    assert_eq!(vm.display(value).unwrap(), "(init wide wide wide)");
}

#[test]
fn ranges_and_parent_fallback() {
    let mut vm = Vm::new();
    let result = vm.eval_source_raw("(let ((p (make-char-table nil 'parent)) (c (make-char-table nil 'init))) (set-char-table-parent c p) (set-char-table-range c '(65 . 90) 'range) (set-char-table-range c nil 'fallback) (aset c 66 nil) (list (aref c 65) (aref c 66) (aref c 91) (progn (set-char-table-range c t nil) (set-char-table-range c nil nil) (aref c 128512))))");
    assert!(result.is_ok(), "range and parent primitives must be callable: {result:?}");
    assert_eq!(vm.display(result.unwrap()).unwrap(), "(range fallback init parent)");
}

#[test]
fn extra_slots_move_and_reclaim_without_retention() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    // Startup allocation counts are guarded by the existing GC suites.
    run(&mut vm, "(put 'ct-purpose 'char-table-extra-slots 3)");
    // Dead prefix ensures both the table and its sole-owned referent move.
    run(&mut vm, "(make-vector 100 nil)");
    run(&mut vm, "(setq ct-root (make-char-table 'ct-purpose)) (set-char-table-extra-slot ct-root 1 (list (copy-sequence \"payload\") 42))");
    let table_before = vm.var(vm.names["ct-root"]);
    let data::Object::CharTable(table) = vm.object(table_before).unwrap() else { panic!() };
    let payload_before = table.extras[1];
    let collections = vm.heap_stats().collections;
    vm.collect(&mut []);
    assert!(vm.heap_stats().collections > collections);
    let table_after = vm.var(vm.names["ct-root"]);
    let data::Object::CharTable(table) = vm.object(table_after).unwrap() else { panic!() };
    let payload_after = table.extras[1];
    assert_ne!(table_before, table_after, "fixture must move table");
    assert_ne!(payload_before, payload_after, "fixture must move slot referent");
    assert_eq!(vm.display(payload_after).unwrap(), "(\"payload\" 42)");
    let source = "(setq ct-root (make-char-table 'ct-purpose)) (set-char-table-extra-slot ct-root 1 (list (make-vector 17 nil) (copy-sequence \"payload\"))) (set-char-table-extra-slot ct-root 2 ct-root) (setq ct-root nil)";
    // Warm precisely the same source/symbols before taking a baseline.
    run(&mut vm, source);
    vm.collect(&mut []);
    let baseline = vm.heap_stats();
    for _ in 0..32 {
        run(&mut vm, source);
        vm.collect(&mut []);
        let now = vm.heap_stats();
        assert_eq!((now.live_objects, now.live_bytes), (baseline.live_objects, baseline.live_bytes));
    }
    eprintln!("extra-slot retention: objects={} bytes={} across 32 cycles", baseline.live_objects, baseline.live_bytes);
}

#[test]
fn extra_slot_storage_bytes_include_payload() {
    let mut table = CharTable::new(Value::NIL);
    let empty = table.storage_bytes(false);
    table.initialize(10, Value::TRUE).unwrap();
    assert_eq!(table.storage_bytes(false) - empty, 10 * size_of::<Value>());
    assert!(table.storage_bytes(true) >= table.storage_bytes(false));
}

#[test]
fn constructor_nil_entries_fall_back_to_init() {
    let mut vm = Vm::new();
    let v = run(&mut vm, "(let ((ct (make-char-table nil 'initial))) (aset ct 65 nil) (list (aref ct 65) (aref ct 66)))");
    assert_eq!(vm.display(v).unwrap(), "(initial initial)");
}

#[test]
fn extra_slots_construct_read_write_and_shallow_copy() {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw("(progn (put 'ct-purpose 'char-table-extra-slots 3) (let* ((ct (make-char-table 'ct-purpose 'init)) (payload (list 42)) (copy nil)) (set-char-table-extra-slot ct 1 payload) (setq copy (copy-sequence ct)) (set-char-table-extra-slot copy 0 'changed) (list (char-table-subtype ct) (aref ct 65) (char-table-extra-slot ct 0) (char-table-extra-slot copy 0) (eq payload (char-table-extra-slot copy 1)) (char-table-extra-slot ct 2))))").unwrap();
    assert_eq!(vm.display(value).unwrap(), "(ct-purpose init init changed t init)");
}

#[test]
fn parent_cycles_only_fail_when_lookup_would_revisit_a_table() -> crate::Result<()> {
    let mut vm = Vm::new();
    let table = || data::Object::CharTable(Box::new(CharTable::new(Value::NIL)));
    let child = vm.allocate_object(table());
    let parent = vm.allocate_object(table());
    vm.char_table_mut(child)?.set_parent(parent);
    vm.char_table_mut(parent)?.set_parent(child);
    vm.char_table_mut(parent)?.set(1, Value::TRUE)?;
    assert_eq!(vm.char_table_get(child, 1)?, Value::TRUE);
    assert_eq!(vm.char_table_get(child, 2), Err("cyclic char-table parent".into()));
    Ok(())
}
