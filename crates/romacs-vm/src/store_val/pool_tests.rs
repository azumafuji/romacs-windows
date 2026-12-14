use super::*;
use romacs_snapshot::{Copier, Schema};
use romacs_store::{Buffer, Op, Piece, Place, PropEdit, PropSet, Typed};

#[test]
fn store_keys_preserve_symbol_identity_through_the_last_slot() {
    for encoded in [0, 1, 2, u32::MAX] {
        let key = key_from_store(Key(encoded));
        let expected = match encoded {
            0 => Value::NIL,
            1 => Value::TRUE,
            index => Value::reference(index as usize - 1, 7),
        };
        assert_eq!(key.symbol(), expected);
        assert_eq!(store_key(key), Key(encoded));
    }
}

#[test]
#[should_panic(expected = "property key must fit the store")]
fn an_oversized_symbol_cannot_alias_nil() {
    let symbol = Value::reference(u32::MAX as usize, 7);
    store_key(crate::properties::Key::of(symbol).unwrap());
}

#[test]
fn dedup_keeps_one_slot_per_eq_object() {
    let mut vm = Vm::new();
    let sym = vm.intern("font-lock-keyword-face");
    let handles: Vec<StoreVal> = (0..10_000).map(|_| vm.intern_store_val(sym)).collect();
    assert_eq!(vm.store_pool.allocated_slots(), 1);
    assert_eq!(vm.store_pool.live_slots(), 1);
    assert!(handles.iter().all(|h| *h == handles[0]));
    assert_eq!(vm.resolve_store_val(&handles[0]), sym);

    // Immediates use zero pool slots.
    let nil = vm.intern_store_val(Value::NIL);
    let num = vm.intern_store_val(Value::fixnum(42).unwrap());
    assert_eq!(vm.store_pool.allocated_slots(), 1);
    assert_eq!(vm.resolve_store_val(&nil), Value::NIL);
    assert_eq!(vm.resolve_store_val(&num), Value::fixnum(42).unwrap());

    drop(handles);
    assert_eq!(vm.store_pool.live_slots(), 0);
    vm.collect(&mut []);
    assert_eq!(vm.store_pool.allocated_slots(), 0);
}

#[test]
fn young_cons_survives_minor_gc_and_compaction_eq() {
    let mut vm = Vm::new();
    vm.gc.stress.verify = true;
    // Promote existing objects so a fresh cons is strictly young.
    vm.collect(&mut []);
    let payload = vm.intern("young-marker");
    let cons = vm.alloc_cons(payload, Value::fixnum(7).unwrap());
    let handle = vm.intern_store_val(cons);

    // Run minor GC with no external root for `cons`: only `handle` keeps it alive.
    assert!(vm.collect_minor(&[]));
    let after_minor = vm.resolve_store_val(&handle);
    assert_eq!(after_minor, cons);
    assert_eq!(vm.cons_pair(after_minor).unwrap().0, payload);

    // Allocate garbage before `cons` and compact: `cons` moves and stays `eq` through `handle`.
    let mut garbage = Vec::new();
    for i in 0..200 {
        garbage.push(vm.alloc_cons(Value::fixnum(i).unwrap(), Value::NIL));
    }
    drop(garbage);
    vm.collect_compacting();
    let after_compact = vm.resolve_store_val(&handle);
    assert_eq!(vm.cons_pair(after_compact).unwrap(), (payload, Value::fixnum(7).unwrap()));
    // Dedup map was rebuilt with the moved Value bits.
    let again = vm.intern_store_val(after_compact);
    assert_eq!(again, handle);
    assert_eq!(vm.store_pool.allocated_slots(), 1);
}

#[test]
fn dropped_young_handle_reclaimed_at_minor_gc_without_stale_dedup() {
    let mut vm = Vm::new();
    vm.gc.stress.verify = true;
    vm.collect(&mut []);

    let c1 = vm.alloc_cons(Value::fixnum(1).unwrap(), Value::NIL);
    let h1 = vm.intern_store_val(c1);
    drop(h1);
    assert!(vm.collect_minor(&[]));
    // Dead young slot was reclaimed during settle_minor so c1's bits cannot alias a new cons.
    assert_eq!(vm.store_pool.allocated_slots(), 0);

    let c2 = vm.alloc_cons(Value::fixnum(2).unwrap(), Value::NIL);
    let h2 = vm.intern_store_val(c2);
    assert!(vm.collect_minor(&[]));
    let resolved = vm.resolve_store_val(&h2);
    assert_eq!(resolved, c2);
    assert_eq!(vm.cons_pair(resolved).unwrap().0, Value::fixnum(2).unwrap());
}

#[test]
fn dropping_store_buffer_releases_handles_for_collection() {
    let mut vm = Vm::new();
    vm.gc.stress.verify = true;
    vm.collect(&mut []);

    let only_in_store = vm.alloc_cons(Value::fixnum(99).unwrap(), Value::NIL);
    let val = vm.intern_store_val(only_in_store);
    let mut buf: Buffer<StoreVal> = Buffer::new(&Piece::plain("hello"), true);
    let set = PropSet::default().put(Key(0), &val, &Typed::None);
    let mut place = Place::whole(5);
    buf.apply(
        Op::Props { range: 0..5, edit: PropEdit::Set { runs: Arc::from([(5, set)]) } },
        &mut place,
    )
    .unwrap();
    drop(val);

    // While buffer lives, `only_in_store` survives both minor and full GC.
    assert!(vm.collect_minor(&[]));
    vm.collect(&mut []);
    assert_eq!(vm.store_pool.live_slots(), 1);

    // Dropping the killed buffer's store releases the handle; full GC collects it.
    let before = vm.conses.live();
    drop(buf);
    assert_eq!(vm.store_pool.live_slots(), 0);
    vm.collect(&mut []);
    assert_eq!(vm.store_pool.allocated_slots(), 0);
    assert!(vm.conses.live() < before, "cons only referenced by dropped store buffer must be collected");
}

#[test]
fn cross_thread_clone_and_drop_update_counts() {
    let mut vm = Vm::new();
    let sym = vm.intern("threaded-prop");
    let h = vm.intern_store_val(sym);
    let h_bg = h.clone();
    let t = std::thread::spawn(move || {
        let copies: Vec<StoreVal> = (0..64).map(|_| h_bg.clone()).collect();
        assert_eq!(copies.len(), 64);
        drop(copies);
        drop(h_bg);
    });
    t.join().unwrap();
    assert_eq!(vm.store_pool.live_slots(), 1);
    drop(h);
    assert_eq!(vm.store_pool.live_slots(), 0);
}

#[test]
fn snapshot_copy_rebinds_counts_without_mutating_source() {
    let mut vm = Vm::new();
    let s1 = vm.intern("snap-a");
    let s2 = vm.intern("snap-b");
    let h1 = vm.intern_store_val(s1);
    let h1_extra_outside_snapshot = h1.clone();
    let h2 = vm.intern_store_val(s2);

    let mut copier = Copier::new();
    let copied_pool = vm.store_pool.copy(&mut copier);
    let copied_h1 = h1.copy(&mut copier);
    let copied_h2 = h2.copy(&mut copier);

    // Source pool still sees 2 refs for h1 (h1 + h1_extra_outside_snapshot),
    // while copied pool sees exact count 1 for copied_h1.
    assert_eq!(copied_pool.resolve_immediate(&copied_h1), Some(s1));
    assert_eq!(copied_pool.resolve_immediate(&copied_h2), Some(s2));
    assert_eq!(copied_pool.live_slots(), 2);
    drop(copied_h1);
    assert_eq!(copied_pool.live_slots(), 1);
    drop(copied_h2);
    assert_eq!(copied_pool.live_slots(), 0);

    // Source is unaffected by dropping copies.
    assert_eq!(vm.store_pool.live_slots(), 2);
    drop(h1_extra_outside_snapshot);
    drop(h1);
    drop(h2);
    assert_eq!(vm.store_pool.live_slots(), 0);
}

#[test]
fn minor_gc_does_not_scale_with_pool_size() {
    let mut vm = Vm::new();
    // Fill pool with 20,000 distinct old cons cells.
    let mut held = Vec::with_capacity(20_000);
    for i in 0..20_000i64 {
        let c = vm.alloc_cons(Value::fixnum(i).unwrap(), Value::NIL);
        held.push(vm.intern_store_val(c));
    }
    // Promote everything to old generation.
    vm.collect(&mut []);
    assert_eq!(vm.store_pool.live_slots(), 20_000);
    assert!(vm.store_pool.added_since_gc.is_empty());

    // Minor GC with 20,000 old pool slots touches 0 pool slots.
    let mut out = Vec::new();
    vm.store_pool.mark_minor_roots(&mut out);
    assert_eq!(out.len(), 0);
    assert!(vm.collect_minor(&[]));

    // Adding 1 young object causes minor GC to trace only that 1 slot.
    let young = vm.alloc_cons(Value::fixnum(777).unwrap(), Value::NIL);
    let h_young = vm.intern_store_val(young);
    vm.store_pool.mark_minor_roots(&mut out);
    assert_eq!(out, vec![young]);
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.resolve_store_val(&h_young), young);
    drop(held);
}

#[test]
fn key_list_round_trips_to_symbol_list() {
    let mut vm = Vm::new();
    let nil_k = crate::properties::Key::of(Value::NIL).unwrap();
    let true_k = crate::properties::Key::of(Value::TRUE).unwrap();
    let face_k = crate::properties::Key::FACE;
    assert_eq!(key_from_store(store_key(nil_k)), nil_k);
    assert_eq!(key_from_store(store_key(true_k)), true_k);
    assert_eq!(key_from_store(store_key(face_k)), face_k);
    assert!(store_key(face_k).0 < 32);

    let kl = <StoreVal as romacs_store::Value>::key_list(&[store_key(nil_k), store_key(true_k), store_key(face_k)]);
    let list = vm.resolve_store_val(&kl);
    let (first, tail) = vm.cons_pair(list).unwrap();
    assert_eq!(first, Value::NIL);
    let (second, tail) = vm.cons_pair(tail).unwrap();
    assert_eq!(second, Value::TRUE);
    let (third, end) = vm.cons_pair(tail).unwrap();
    assert_eq!(third, face_k.symbol());
    assert_eq!(end, Value::NIL);

    let empty = <StoreVal as romacs_store::Value>::key_list(&[]);
    assert!(romacs_store::Value::is_nil(&empty));
    assert_eq!(vm.resolve_store_val(&empty), Value::NIL);
}

#[test]
fn young_cons_text_property_survives_minor_and_compacting_gc_eq() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.eval_source_raw(
        "(progn
           (set-buffer (get-buffer-create \"*prop-minor-gc*\"))
           (insert \"abcdef\")
           (setq prop-cell (cons 'alpha 'beta))
           (put-text-property 1 5 'p prop-cell)
           (setq prop-cell nil))",
    )
    .unwrap();
    let before = vm.eval_source_raw("(get-text-property 2 'p)").unwrap();
    assert_eq!(vm.store_pool.live_slots(), 1);
    assert!(vm.collect_minor(&[]));
    let after_minor = vm.eval_source_raw("(get-text-property 2 'p)").unwrap();
    assert_eq!(after_minor, before, "young cons property must survive minor GC eq");
    vm.eval_source_raw("(garbage-collect)").unwrap();
    let ok = vm
        .eval_source_raw("(let ((c (get-text-property 2 'p))) (and (consp c) (eq (car c) 'alpha) (eq (cdr c) 'beta)))")
        .unwrap();
    assert_eq!(ok, Value::TRUE, "cons property must survive compacting full GC");
    // Removing the property releases its pool handle immediately.
    vm.eval_source_raw("(remove-text-properties 1 5 '(p nil))").unwrap();
    assert_eq!(vm.store_pool.live_slots(), 0);
    vm.eval_source_raw("(garbage-collect)").unwrap();
    assert_eq!(vm.store_pool.allocated_slots(), 0);
}

#[test]
fn kill_buffer_releases_text_property_handles_and_uninterned_keys() {
    let mut vm = Vm::new();
    vm.eval_source_raw(
        "(progn
           (set-buffer (get-buffer-create \"*prop-kill*\"))
           (insert \"hello world\")
           (put-text-property 1 6 'face (list 'bold 'italic))
           (put-text-property 1 6 (make-symbol \"ephemeral-key\") (cons 1 2))
           (put-text-property 6 11 nil 'nil-key-val)
           (put-text-property 6 11 t 't-key-val))",
    )
    .unwrap();
    assert_eq!(vm.eval_source_raw("(get-text-property 7 nil)").unwrap(), vm.intern("nil-key-val"));
    assert_eq!(vm.eval_source_raw("(get-text-property 7 t)").unwrap(), vm.intern("t-key-val"));
    assert!(vm.store_pool.live_slots() >= 2);
    // Full GC while buffer is live preserves both values and uninterned key.
    vm.eval_source_raw("(garbage-collect)").unwrap();
    assert_eq!(vm.eval_source_raw("(car (get-text-property 2 'face))").unwrap(), vm.intern("bold"));
    // Killing the buffer drops all handles immediately and full GC reclaims every slot.
    vm.eval_source_raw("(kill-buffer \"*prop-kill*\")").unwrap();
    assert_eq!(vm.store_pool.live_slots(), 0);
    vm.eval_source_raw("(garbage-collect)").unwrap();
    assert_eq!(vm.store_pool.allocated_slots(), 0);
}

#[test]
fn text_body_syntax_changes_track_store_property_writes_and_resets() {
    let mut pool = StorePool::default();
    let mut body = crate::text::Text::new(&vec![b'x'; 2000]).unwrap();
    let sk = store_key(crate::properties::Key::SYNTAX_TABLE);
    let fk = store_key(crate::properties::Key::FACE);
    let v = |n: i64| Value::integer(n).unwrap();

    body.prop_put(10..20, &[(sk, pool.intern(v(2)), Typed::None)], false);
    body.prop_put(20..30, &[(sk, pool.intern(v(3)), Typed::None)], false);
    body.prop_put(30..40, &[(sk, pool.intern(v(2)), Typed::None)], false);
    let log = body.take_syntax_changes();
    assert!(!log.all && !log.hull);
    assert_eq!(log.ranges, vec![10..40]);

    // Rewriting the same value or another key records no change.
    body.prop_put(10..20, &[(sk, pool.intern(v(2)), Typed::None)], false);
    body.prop_put(0..50, &[(fk, pool.intern(Value::TRUE), Typed::None)], false);
    assert!(!body.has_syntax_changes());

    // Overwriting across gaps and differing values notes only changed runs.
    body.prop_put(5..40, &[(sk, pool.intern(v(2)), Typed::None)], false);
    assert_eq!(body.take_syntax_changes().ranges, vec![5..10, 20..30]);

    // Removing notes only runs that had syntax-table.
    body.prop_remove(50..90, &[sk]);
    assert!(!body.has_syntax_changes());
    body.prop_put(60..70, &[(sk, pool.intern(v(4)), Typed::None)], false);
    body.take_syntax_changes();
    body.prop_remove(45..100, &[sk]);
    assert_eq!(body.take_syntax_changes().ranges, vec![60..70]);

    // Reset with syntax-table sets `all`.
    body.prop_put(60..70, &[(sk, pool.intern(Value::NIL), Typed::None)], false);
    body.take_syntax_changes();
    body.prop_reset();
    let reset = body.take_syntax_changes();
    assert!(reset.all && reset.ranges.is_empty());
    assert!(!body.has_syntax_changes());
}

#[test]
fn string_properties_gc_and_uninterned_keys_reclaim_cleanly() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.eval_source_raw(
        "(progn
           (setq str-uk (make-symbol \"str-ephemeral\"))
           (setq str-s (copy-sequence \"abcdef\"))
           (let ((cell (cons 'str-a 'str-b)))
             (put-text-property 1 5 'face cell str-s)
             (put-text-property 2 4 str-uk (list 9 10) str-s))
           (setq str-sub (concat (substring str-s 1 4) \"!\")))",
    )
    .unwrap();
    let before = vm.eval_source_raw("(get-text-property 2 'face str-s)").unwrap();
    assert_eq!(vm.store_pool.live_slots(), 2);
    // Minor GC keeps young cons `eq` on both original and sliced/concatenated string.
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.eval_source_raw("(get-text-property 2 'face str-s)").unwrap(), before);
    assert_eq!(vm.eval_source_raw("(get-text-property 1 'face str-sub)").unwrap(), before);
    // Full compacting GC preserves cons values and uninterned key across both strings.
    vm.eval_source_raw("(garbage-collect)").unwrap();
    assert_eq!(
        vm.eval_source_raw("(and (eq (get-text-property 2 'face str-s) (get-text-property 1 'face str-sub)) (equal (get-text-property 2 str-uk str-s) '(9 10)) (equal (get-text-property 1 str-uk str-sub) '(9 10)))").unwrap(),
        Value::TRUE,
    );
    // Dropping both strings + uninterned key reclaims every pool slot cleanly.
    vm.eval_source_raw("(progn (setq str-s nil str-sub nil str-uk nil) (garbage-collect))").unwrap();
    assert_eq!(vm.store_pool.live_slots(), 0);
    assert_eq!(vm.store_pool.allocated_slots(), 0);
}

/// A warm reader, read forward and backward in any order, answers what
/// a fresh one does and each byte's own property: an unset stretch it
/// remembers, widened back on a backward read, holds no value.
#[test]
fn a_warm_reader_reads_what_the_runs_hold() {
    let mut vm = Vm::new();
    let keys = ["face", "syntax-table", "x"].map(|name| crate::properties::Key::of(vm.intern(name)).unwrap());
    let mut seed = 11u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    for round in 0..60 {
        let mut runs = Runs::new(600, PropSet::default());
        let mut values = vec![[None; 3]; 600];
        for write in 0..round * 3 {
            let (start, key) = (next(500), next(3));
            let end = start + 1 + next(8);
            let value = (next(4) != 0).then(|| if next(5) == 0 { Value::NIL } else { Value::fixnum(i64::from(write)).unwrap() });
            match value {
                Some(value) => { let held = vm.intern_store_val(value); runs.put_props(start..end, &[(store_key(keys[key]), held, Typed::None)]); }
                None => { runs.remove_props(start..end, &[store_key(keys[key])]); }
            }
            for row in &mut values[start..end] {
                row[key] = value;
            }
        }
        for (k, key) in keys.into_iter().enumerate() {
            let reader = StoreKeyReader::new(&runs, &vm.store_pool, key);
            for at in [599, 0, 300, 600, 599].into_iter().chain(0..610).chain((0..610).rev()) {
                let value = values.get(at).and_then(|row| row[k]);
                let fresh = StoreKeyReader::new(&runs, &vm.store_pool, key);
                let until = reader.unset_until(at);
                assert_eq!(reader.get(at), value, "round {round}, key {k} at {at}");
                assert_eq!(fresh.get(at), value, "round {round}, key {k} at {at}, fresh");
                assert_eq!(until, fresh.unset_until(at), "round {round}, key {k} unset from {at}");
                assert_eq!(until == at, value.is_some(), "round {round}, key {k} unset from {at}");
                assert!(values[at.min(600)..until.min(600)].iter().all(|row| row[k].is_none()), "round {round}, key {k} unset from {at} until {until}");
            }
        }
    }
}
