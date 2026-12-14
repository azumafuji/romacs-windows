use super::{POISON, metrics::{CollectionLog, PHASES}};
use crate::{Closure, HashSet, Value, Vm, char_table, data, gc_mark};
use std::collections::HashMap;

/// A cache left stale by a collection that frees in place names nothing
/// by the time a later one compacts: the old callee, the last closure
/// made, is cut off its table's tail by the first.
#[test]
fn a_stale_call_cache_is_emptied_before_a_later_compaction() {
    let mut vm = Vm::new();
    // Verify quarantines what it frees, and cuts no tail.
    vm.set_gc_verify(false);
    vm.eval_source_raw("(fset 'cache-caller #'(lambda () (cache-callee)))").unwrap();
    vm.eval_source_raw("(fset 'cache-callee (let ((held (make-vector 5000 0))) #'(lambda () held)))").unwrap();
    vm.eval_source_raw("(cache-caller)").unwrap();
    vm.eval_source_raw("(fset 'cache-callee 'list)").unwrap();
    let closures = vm.closures.len();
    vm.collect(&mut []);
    assert!(vm.closures.len() < closures, "the old callee was the tail, and is cut");
    vm.set_gc_moving(true);
    vm.collect(&mut []);
    assert_eq!(vm.eval_source_raw("(cache-caller)").unwrap(), Value::NIL, "and the site calls the new one");
}

/// The keymaps' late setup rewrites two function cells. A site that
/// cached what one named before must see the change, whether or not
/// what it cached is still alive: a cache is trusted only under its
/// slot's version, so every write of a function cell moves it on.
#[test]
fn a_function_cell_rewritten_by_keymap_setup_is_not_called_from_a_cache() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(fset 'ESC-prefix (setq cache-kept #'(lambda () 7)))").unwrap();
    vm.eval_source_raw("(fset 'cache-caller #'(lambda () (ESC-prefix)))").unwrap();
    assert!(vm.eval_source_raw("(cache-caller)").is_ok(), "the closure, while the alias names it");
    vm.eval_source_raw("(make-keymap)").unwrap();
    assert!(vm.eval_source_raw("(cache-caller)").is_err(), "a keymap is no function to call with no event");
}

/// A call site's cache keeps no closure alive: once its symbol is
/// redefined, what the old closure captured is garbage, though a site
/// that has not run since was the last to name it; and a collection
/// that compacts copes as one that frees in place does.
#[test]
fn a_stale_call_cache_keeps_nothing_alive() {
    for moving in [false, true] {
        let mut vm = Vm::new();
        vm.set_gc_moving(moving);
        vm.eval_source_raw("(fset 'cache-callee (let ((held (make-vector 5000 0))) #'(lambda () held)))").unwrap();
        vm.eval_source_raw("(fset 'cache-caller #'(lambda () (cache-callee)))").unwrap();
        vm.eval_source_raw("(cache-caller)").unwrap();
        vm.collect(&mut []);
        let slots = vm.live_census().vector_slots;
        assert!(slots >= 5000, "the callee holds its vector");
        vm.eval_source_raw("(fset 'cache-callee #'(lambda () nil))").unwrap();
        vm.collect(&mut []);
        assert!(vm.live_census().vector_slots + 5000 <= slots, "the old callee's vector died (moving: {moving})");
        assert_eq!(vm.eval_source_raw("(cache-caller)").unwrap(), Value::NIL, "and the site calls the new one");
    }
}

/// A symbol's name string first asked for since the last collection is
/// held by the names map alone: a minor reads the names made since, and
/// keeps it, its oracle agreeing.
#[test]
fn a_minor_keeps_a_symbol_name_made_since_the_last_collection() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000) (intern \"minor-named-symbol\")").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(symbol-name 'minor-named-symbol)").unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.eval_source_raw("(equal (symbol-name 'minor-named-symbol) \"minor-named-symbol\")").unwrap(), Value::TRUE);
}

/// nil's and t's names, which no slot holds, are the strings
/// `symbol-name` kept, through a minor and a full.
#[test]
fn nil_and_t_keep_their_names_through_collections() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000) (symbol-name nil) (symbol-name t)").unwrap();
    assert!(vm.collect_minor(&[]));
    vm.collect(&mut []);
    vm.eval_source_raw("(setq kept-names (list (symbol-name nil) (symbol-name t)))").unwrap();
    assert!(vm.collect_minor(&[]));
    vm.collect(&mut []);
    let same = "(and (eq (car kept-names) (symbol-name nil)) (eq (car (cdr kept-names)) (symbol-name t)) (equal kept-names '(\"nil\" \"t\")))";
    assert_eq!(vm.eval_source_raw(same).unwrap(), Value::TRUE);
}

/// A name interned into an old obarray of its own since the last
/// collection is young, and read by a minor under its slot's card.
#[test]
fn a_minor_keeps_a_name_interned_into_an_obarray_of_its_own() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 minor-obarray (obarray-make)) (intern \"minor-old\" minor-obarray)").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(intern (concat \"minor-\" \"young\") minor-obarray)").unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.eval_source_raw("(equal (symbol-name (intern-soft \"minor-young\" minor-obarray)) \"minor-young\")").unwrap(), Value::TRUE);
}

/// What is put on an old condition since the last collection is read
/// by a minor under its slot's card.
#[test]
fn a_minor_keeps_what_was_put_on_an_old_condition() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000) (define-error 'minor-condition \"Old\")").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(put 'minor-condition 'error-message (concat \"Young\" \" message\"))").unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.eval_source_raw("(equal (get 'minor-condition 'error-message) \"Young message\")").unwrap(), Value::TRUE);
}

/// A collection leaves every survivor old and no log; Lisp's stores into
/// what survived reach the logs, and the next collection empties them.
#[test]
fn a_collection_settles_the_generations_and_lisp_stores_are_logged() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gen-list (list 1 2 3) gen-vector (make-vector 4 nil) gen-table (make-hash-table))").unwrap();
    assert!(!vm.generations_settled(), "what was just made is young");
    vm.collect(&mut []);
    assert!(vm.generations_settled());
    vm.eval_source_raw("(setcar gen-list (list 4)) (setcdr (cdr gen-list) (list 5)) (setcar (cdr gen-list) 6)").unwrap();
    assert_eq!(vm.conses.dirty_old().count(), 2, "the two old conses written");
    vm.eval_source_raw("(aset gen-vector 0 (list 7)) (aset gen-vector 1 'symbol) (puthash (list 8) (list 9) gen-table)").unwrap();
    assert_eq!(vm.objects.logged().len(), 2, "a strong table's key and value");
    assert!(vm.objects.dirty_old().count() >= 1, "and a short vector");
    vm.collect(&mut []);
    assert!(vm.generations_settled());
    let kept = vm.eval_source_raw("(equal (list (car gen-list) (cdr (cdr gen-list)) (aref gen-vector 0) (hash-table-count gen-table)) '((4) (5) (7) 1))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the stores put in survives");
}

/// A minor frees the young dead, keeps what an old entry was given and
/// what a symbol holds, and leaves every survivor old; the oracle checks
/// each one (verify).
#[test]
fn a_minor_frees_the_young_dead_and_keeps_what_the_old_were_given() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq minor-list (list 1 2 3) minor-vector (make-vector 4 nil) minor-table (make-hash-table) minor-weak (make-hash-table :weakness 'key) minor-chars (make-char-table 'minor) minor-symbol nil)").unwrap();
    // Symbols enough after it that no later one shares its card.
    vm.eval_source_raw("(dotimes (i 200) (intern (concat \"minor-filler-\" (number-to-string i))))").unwrap();
    // The table's nodes are split before the collection, so the stores
    // after it go into nodes it left old.
    vm.eval_source_raw("(aset minor-chars ?a 0) (set-char-table-range minor-chars '(#x4e00 . #x4e10) 0)").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(setcar minor-list (list 4)) (aset minor-vector 0 (list 5)) (puthash 'k (list 6) minor-table) (setq minor-young (list 7))").unwrap();
    vm.eval_source_raw("(fset 'minor-function #'(lambda () '(9 (9)))) (setq minor-symbol (list 14))").unwrap();
    vm.eval_source_raw("(aset minor-chars ?a (list 10)) (set-char-table-range minor-chars '(#x4e00 . #x4e10) (list 11))").unwrap();
    vm.eval_source_raw("(puthash (list 'dead) 1 minor-weak) (puthash minor-list (list 8) minor-weak) (dotimes (_ 1000) (list 1 2 3))").unwrap();
    let before = vm.conses.live();
    assert!(vm.collect_minor(&[]));
    assert!(vm.generations_settled());
    assert!(vm.conses.live() + 3000 <= before, "the garbage went: {before} to {}", vm.conses.live());
    let kept = vm.eval_source_raw("(equal (list (car minor-list) (aref minor-vector 0) (gethash 'k minor-table) minor-young (hash-table-count minor-weak) (gethash minor-list minor-weak) (minor-function) (aref minor-chars ?a) (aref minor-chars #x4e08) minor-symbol) '((4) (5) (6) (7) 1 (8) (9 (9)) (10) (11) (14)))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the stores put in survives");
    vm.collect(&mut []);
    assert_eq!(vm.eval_source_raw("(equal (car minor-list) '(4))").unwrap(), Value::TRUE, "and a full after it finds the heap whole");
}

/// A minor holds undo lists whole: deciding one (a dead marker's entry,
/// a cut at the limits) takes edits only a full collection applies, so a
/// minor leaves the lists to the next full.  A young entry for a marker
/// nothing holds survives a minor with every cons of its list.
#[test]
fn a_minor_holds_undo_lists_whole() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(progn (set-buffer (get-buffer-create \"minor-undo\")) (setq buffer-undo-list nil) (insert \"abcdefghij\"))").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(progn (let ((m (copy-marker 5))) (delete-region 3 8)) (setq minor-undo-before (prin1-to-string buffer-undo-list)))").unwrap();
    assert!(vm.collect_minor(&[]));
    // Printed, so the comparison holds none of the list's conses.
    let whole = vm.eval_source_raw("(equal (prin1-to-string buffer-undo-list) minor-undo-before)").unwrap();
    assert_eq!(whole, Value::TRUE, "the minor left the undo list as it was");
    vm.collect(&mut []);
    assert_eq!(vm.eval_source_raw("(listp buffer-undo-list)").unwrap(), Value::TRUE, "and a full after it decides it");
}

/// With minors on, allocation alone brings them: each frees the garbage
/// made since the last, keeps what a variable still holds, and is
/// recorded as a minor. `gc-cons-threshold` paces fulls, and here asks
/// for none.
#[test]
fn allocation_brings_minors_when_they_are_on() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_minor(true);
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 minor-keep nil)").unwrap();
    vm.collect(&mut []);
    vm.gc.collection_log = CollectionLog::default();
    let before = vm.conses.live();
    vm.eval_source_raw("(dotimes (i 1200000) (let ((c (list i i))) (when (= 0 (% i 2000)) (setq minor-keep (cons c minor-keep)))))").unwrap();
    let minors = vm.gc.collection_log.records.iter().filter(|record| record.trigger.minor).count();
    assert!(minors >= 4, "2.4M conses, a minor each 256K objects: {minors}");
    assert_eq!(vm.gc.collection_log.records.len(), minors, "and no full");
    assert!(vm.conses.live() < before + 400_000, "the garbage went: {before} to {}", vm.conses.live());
    let kept = vm.eval_source_raw("(equal (list (length minor-keep) (car (car minor-keep)) (car (nth 599 minor-keep))) '(600 1198000 0))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the variable holds survives every minor");
}

/// Payload made and dropped between collections is the young's: the
/// minors that free it give it back, so `gc-cons-threshold`, which paces
/// fulls, sees only what the old generation grew by. Strings that die at
/// once, eight thresholds of them, bring minors and no full.
#[test]
fn a_minor_gives_back_the_payload_it_frees() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_minor(true);
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold (* 64 1024 1024))").unwrap();
    vm.collect(&mut []);
    vm.gc.collection_log = CollectionLog::default();
    vm.eval_source_raw("(dotimes (_ 8192) (make-string 65536 ?x))").unwrap();
    let minors = vm.gc.collection_log.records.iter().filter(|record| record.trigger.minor).count();
    assert!(minors >= 64, "512 MiB of strings, a minor each 4 MiB: {minors}");
    assert_eq!(vm.gc.collection_log.records.len(), minors, "and no full");
}

/// What a minor leaves charged to the next full is what the young that
/// survived hold, however the dead changed size after they were charged:
/// a string grown in place, or shrunk, dies beside a kept one, and only
/// the kept one's payload stays charged.
#[test]
fn a_minor_charges_the_full_what_the_young_survivors_hold() {
    const N: usize = 1 << 20;
    for (grown, how) in [("(string-to-multibyte (make-string n ?a))", "(aset minor-dead i ?😀)"), ("(make-string n ?😀)", "(aset minor-dead i ?a)")] {
        // Its one minor is the one it asks for: four megabytes made bring
        // one, which would promote the string while it is still held.
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.set_gc_minor(false);
        vm.eval_source_raw(&format!("(setq gc-cons-threshold 1000000000 n {N} minor-kept nil minor-dead nil)")).unwrap();
        vm.collect(&mut []);
        // A global, not a lexical: a minor keeps what a lexical pair
        // names until the next full.
        vm.eval_source_raw(&format!("(setq minor-dead {grown}) (dotimes (i 1000) {how}) (setq minor-dead nil minor-kept (make-string (* 3 n) ?k))")).unwrap();
        assert!(vm.collect_minor(&[]));
        let charged = vm.gc.payload_bytes;
        assert!((3 * N..3 * N + N / 4).contains(&charged), "{how}: the kept string, about {} bytes, is what stays charged: {charged}", 3 * N);
    }
}

/// A minor marks on one thread, yet where the process may hold threads
/// what it frees is the dropper's, off the pause, as a full's is.
#[test]
fn a_minor_leaves_its_dead_to_the_dropper() {
    let _alone = gc_mark::test::alone();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_minor(true);
    vm.set_gc_threads(2);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000)").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(dotimes (_ 2000) (make-string 64 ?x))").unwrap();
    // The full's batch first: one waits at a time.
    let start = std::time::Instant::now();
    while gc_mark::dropping() && start.elapsed() < std::time::Duration::from_secs(10) { std::thread::yield_now(); }
    let buried = vm.gc.stress.buried;
    assert!(vm.collect_minor(&[]));
    assert!(vm.gc.stress.buried >= buried + 2000, "the young strings went to the dropper: {} then {}", buried, vm.gc.stress.buried);
}

/// The dead whose end has side effects are the sweep's to find: markers
/// made since the last collection and dropped leave their buffer at a
/// minor, as at a full.
#[test]
fn a_dead_young_marker_leaves_its_buffer() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 minor-buffer (get-buffer-create \"minor-markers\")) (set-buffer minor-buffer) (insert \"hello\")").unwrap();
    vm.collect(&mut []);
    let buffer = vm.eval_source_raw("minor-buffer").unwrap().index(0).unwrap() - 1;
    let anchors = |vm: &Vm| match &vm.objects[buffer] { data::Object::Buffer(b) => b.store().markers().len(), _ => unreachable!("a buffer") };
    let before = anchors(&vm);
    vm.eval_source_raw("(dotimes (_ 100) (copy-marker 3))").unwrap();
    assert_eq!(anchors(&vm), before + 100, "each marker is anchored");
    for collect in [Vm::collect_minor as fn(&mut Vm, &[Value]) -> bool, |vm, roots| vm.collect_until_key(&mut roots.to_vec(), false)] {
        vm.eval_source_raw("(dotimes (_ 100) (copy-marker 3))").unwrap();
        assert!(collect(&mut vm, &[]));
        assert_eq!(anchors(&vm), before, "the dead markers left their buffer");
    }
}

/// A minor inside a request, its engine suspended with code and entry
/// caches whole: a call site whose symbol was given another function
/// since it was last entered calls the new one afterwards.
#[test]
fn a_minor_inside_a_request_leaves_its_call_sites_right() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_minor(true);
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000) (fset 'entry-caller #'(lambda () (entry-callee)))").unwrap();
    vm.collect(&mut []);
    vm.gc.collection_log = CollectionLog::default();
    // One request: its engine is suspended, code and entry caches whole,
    // when allocation brings the minor.
    let last = vm.eval_source_raw("(progn (fset 'entry-callee #'(lambda () '(1 2))) (entry-caller) (entry-caller)
      (fset 'entry-callee #'(lambda () nil)) (dotimes (i 400000) (list i i)) (entry-caller))").unwrap();
    assert!(vm.gc.collection_log.records.iter().any(|record| record.trigger.minor), "a minor ran inside the request");
    assert_eq!(last, Value::NIL, "and the site calls the new one");
    vm.collect(&mut []);
}

/// A minor reads no entry cache, since a call fills one with a
/// primitive or with nothing, never with a heap entry. Were one to name
/// a function made since the last collection, the minor would free it
/// under the cache: the oracle, which reads every cache, says so. The
/// cache is filled by hand here, as no call fills it.
#[test]
#[should_panic(expected = "the minor missed a young")]
fn the_oracle_reports_an_entry_cache_that_names_what_a_minor_frees() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(fset 'entry-caller #'(lambda () (entry-callee))) (fset 'entry-callee #'(lambda () 1))").unwrap();
    vm.eval_source_raw("(entry-caller)").unwrap();
    vm.collect(&mut []);
    let caller = vm.eval_source_raw("(symbol-function 'entry-caller)").unwrap();
    let function = vm.current_code(vm.closures[caller.payload()].function);
    let young = vm.eval_source_raw("(let ((held (list 1 2))) #'(lambda () held))").unwrap();
    assert!(!vm.closures.old(young.payload()), "made since the collection");
    assert!(vm.mutator_rest.execution.plant_entry(function, young), "the caller has lowered code in the idle program");
    vm.collect_minor(&[]);
}

/// A buffer's text belongs to no entry alone: a property stored into
/// it, through the buffer or through an indirect buffer of it, is in
/// the text's own record, which a minor reads.
#[test]
fn a_minor_keeps_what_was_stored_into_an_old_buffers_text() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq minor-buffer (get-buffer-create \"minor\")) (set-buffer minor-buffer) (insert \"hello world\")
      (setq minor-indirect (make-indirect-buffer minor-buffer \"minor-indirect\"))").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(set-buffer minor-buffer) (put-text-property 1 4 'minor (list 12))").unwrap();
    // Another VM of the process collects: the epoch moves on, and what
    // this one recorded must stand.
    let _ = crate::epoch::commit_point();
    vm.eval_source_raw("(set-buffer minor-indirect) (put-text-property 5 8 'minor (list 13))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(progn (set-buffer minor-buffer) (equal (list (get-text-property 2 'minor) (get-text-property 6 'minor)) '((12) (13))))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the stores put in survives");
    vm.collect(&mut []);
}

/// A minor finds the holders of char-table nodes from the list the last
/// collection left: old ones it met, and those made since, which it met
/// young. What is stored into each holder of storage written past its
/// entry afterwards survives the next minor, its oracle agreeing.
#[test]
fn a_minor_keeps_what_each_holder_was_given() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    // Left current: switching away from a buffer stores into its entry.
    // No undo: a property's undo record is stored into the base's entry.
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 minor-buffer (get-buffer-create \"minor-listed\") minor-table (make-char-table 'minor))
      (set-buffer minor-buffer) (setq buffer-undo-list t) (insert \"hello world\")
      (setq minor-indirect (make-indirect-buffer minor-buffer \"minor-listed-indirect\")) (set-buffer minor-indirect)").unwrap();
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    // Through the indirect buffer: the base's text is written, and
    // nothing of the base's entry.
    vm.eval_source_raw("(put-text-property 1 4 'minor (list 31))
      (set-char-table-range minor-table ?a (list 32))
      (setq minor-young (get-buffer-create \"minor-young\")) (with-current-buffer minor-young (insert \"young\"))").unwrap();
    // Whatever else stored into the base's entry on the way: only the
    // indirect buffer's entry, read with the text, says what the text
    // was given.
    let base = vm.eval_source_raw("minor-buffer").unwrap().index(0).unwrap() - 1;
    vm.objects.forget_store(base);
    assert!(vm.collect_minor(&[]));
    // The once-young buffer, its text replaced whole, then the base's text again.
    vm.eval_source_raw("(with-current-buffer minor-young (set-buffer-multibyte nil) (set-buffer-multibyte t) (put-text-property 1 3 'minor (list 33)))
      (put-text-property 5 8 'minor (list 34))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(equal (list (list (get-text-property 2 'minor) (get-text-property 6 'minor))
      (aref minor-table ?a) (with-current-buffer minor-young (get-text-property 2 'minor))) '(((31) (34)) (32) (33)))").unwrap();
    assert_eq!(kept, Value::TRUE, "what each holder was given survives");
    vm.collect(&mut []);
}

/// A buffer whose text is replaced whole (its bytes read again as
/// characters, and back) has a text born written: a property stored
/// into it afterwards, and the ones it carried over, survive a minor.
#[test]
fn a_minor_reads_a_text_that_replaced_another_in_an_old_buffer() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq minor-buffer (get-buffer-create \"minor-replaced\")) (set-buffer minor-buffer) (insert \"hello world\")").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(set-buffer minor-buffer) (put-text-property 1 4 'minor (list 15)) (set-buffer-multibyte nil)
      (set-buffer-multibyte t) (put-text-property 5 8 'minor (list 16))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(progn (set-buffer minor-buffer) (equal (list (get-text-property 2 'minor) (get-text-property 6 'minor)) '((15) (16))))").unwrap();
    assert_eq!(kept, Value::TRUE, "what both texts were given survives");
    vm.collect(&mut []);
}

/// A text given more values than its record keeps is read whole.
#[test]
fn a_minor_reads_whole_a_text_whose_record_overflowed() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 minor-buffer (get-buffer-create \"minor-overflow\")) (set-buffer minor-buffer) (insert \"hello world\")").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(set-buffer minor-buffer) (put-text-property 5 8 'first (list 17)) (dotimes (i 70000) (put-text-property 1 2 'minor (list i)))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(progn (set-buffer minor-buffer) (equal (list (get-text-property 6 'first) (get-text-property 1 'minor)) '((17) (69999))))").unwrap();
    assert_eq!(kept, Value::TRUE, "the first value stored and the last survive");
    vm.collect(&mut []);
}

/// A minor makes the old entries it reads again young for its length.
/// A VM used again after one panicked part way (`Vm::catching`) has
/// none young: everything is promoted, so what was old stays in use and
/// old, and the next minor frees none of it.
#[test]
fn a_minor_that_panics_promotes_everything() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(setq panic-list (list 1 2 3) panic-held (list (list 4)))").unwrap();
    vm.collect(&mut []);
    // An old cons stored into, which the minor will read again, and
    // which only an old and clean cons names.
    vm.eval_source_raw("(setcar (car panic-held) 5)").unwrap();
    vm.gc.stress.faults.minor_panics = true;
    let unwound = vm.catching(|vm| vm.collect_minor(&[]));
    assert!(unwound.is_err(), "the planted fault");
    assert!(vm.generations_settled(), "everything in use is old and clean");
    vm.set_gc_verify(true);
    vm.eval_source_raw("(dotimes (_ 100) (list 1 2 3))").unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.eval_source_raw("(equal panic-held '((5)))").unwrap(), Value::TRUE, "what was old survived the next minor");
}

#[test]
fn catching_restores_native_quit_permission() {
    let mut vm = Vm::new();
    assert!(vm.mutator.quit.interrupt());
    let panic: fn(&mut Vm) = |vm| std::panic::panic_any(vm.native_stop_due());

    let caught = vm.catching(|vm| vm.inside_quit_scope(panic));
    assert_eq!(caught.unwrap_err().downcast_ref::<bool>(), Some(&true));
    assert!(!vm.native_stop_due(), "the interrupted scope no longer grants permission");

    vm.inside_quit_scope(|vm| {
        let caught = vm.catching(|vm| vm.outside_quit_scope(panic));
        assert_eq!(caught.unwrap_err().downcast_ref::<bool>(), Some(&false));
        assert!(vm.native_stop_due(), "the caller's scope grants permission again");
    });
    assert!(!vm.native_stop_due());
}

/// A capture cell's lexical pair is named by `cell_pairs` alone. One
/// made since the last collection, for a cell that collection left old
/// and clean, survives a minor with its cell.
#[test]
fn a_minor_keeps_the_new_lexical_pair_of_an_old_cell() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    let cell = vm.alloc_cell(Value::TRUE);
    let mut roots = [Value::reference(cell, 5)];
    vm.collect(&mut roots);
    assert!(vm.cells.old(cell));
    let pair = vm.alloc_cons(Value::NIL, Value::integer(5).unwrap());
    vm.cell_pairs.insert(cell, pair);
    assert!(vm.collect_minor(&roots));
    assert!(vm.conses.old(pair.payload()), "the pair survived, and is old");
    assert_eq!(vm.cell_pairs.get(cell), Some(pair));
}

/// After a promote-all nothing is young and every record is empty: a
/// store into a char-table node, a text and a symbol afterwards is
/// recorded afresh, and the next minor reads it.
#[test]
fn a_store_after_a_promote_all_is_read_by_the_next_minor() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq after-chars (make-char-table 'after) after-symbol nil after-buffer (get-buffer-create \"after\"))
      (aset after-chars ?a 0) (set-buffer after-buffer) (insert \"hello world\")").unwrap();
    vm.promote_all();
    assert!(vm.generations_settled());
    vm.eval_source_raw("(aset after-chars ?a (list 1)) (setq after-symbol (list 2)) (set-buffer after-buffer) (put-text-property 1 4 'after (list 3))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(progn (set-buffer after-buffer) (equal (list (aref after-chars ?a) after-symbol (get-text-property 2 'after)) '((1) (2) (3))))").unwrap();
    assert_eq!(kept, Value::TRUE);
}

/// An indirect buffer made since the last collection shares the text of
/// its old base: a property stored through it survives a minor, and so
/// does the indirect buffer.
#[test]
fn a_minor_keeps_a_young_indirect_buffer_and_what_it_stored() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq young-base (get-buffer-create \"young-base\")) (set-buffer young-base) (insert \"hello world\")").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(setq young-indirect (make-indirect-buffer young-base \"young-indirect\")) (set-buffer young-indirect) (put-text-property 1 4 'young (list 1))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(progn (set-buffer young-base) (and (buffer-live-p young-indirect) (equal (get-text-property 2 'young) '(1))))").unwrap();
    assert_eq!(kept, Value::TRUE);
    vm.collect(&mut []);
}

/// A minor reads no old buffer nothing was stored into, however many
/// there are, and reads the one a store went through: a property put
/// through an indirect buffer reads that buffer, which reads the text it
/// shares. This VM's char-table write reads every holder of nodes. The
/// write count is the process's, so another thread's write may read them
/// too: only buffers are counted exactly. Each minor passes over the old
/// holders it does not read, and the next still finds them.
#[test]
fn a_minor_reads_only_the_holders_stored_into() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 untouched nil untouched-table (make-char-table 'untouched))
      (dotimes (i 200) (with-current-buffer (get-buffer-create (format \"untouched-%d\" i))
        (insert \"hello world\") (put-text-property 1 4 'face (list 'bold i)) (push (current-buffer) untouched)))
      (setq untouched-base (car untouched) untouched-indirect (make-indirect-buffer untouched-base \"untouched-indirect\"))
      (with-current-buffer untouched-base (setq buffer-undo-list t))").unwrap();
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    let young = "(dotimes (i 2000) (setq untouched-junk (list i i)))";
    for _ in 0..2 {
        vm.eval_source_raw(young).unwrap();
        assert!(vm.collect_minor(&[]));
        assert_eq!(vm.gc.stress.minor_holders_read[0], 0, "a minor read an old buffer nothing was stored into");
    }
    vm.eval_source_raw("(put-text-property 5 8 'face (list 'italic) untouched-indirect)").unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.gc.stress.minor_holders_read[0], 1, "the indirect buffer stored through, alone");
    // A char-table write stores into the table's entry, as any write does.
    vm.eval_source_raw("(aset untouched-table ?a (list 'young))").unwrap();
    assert!(vm.collect_minor(&[]));
    assert!(vm.gc.stress.minor_holders_read[1] > 0, "a char-table write reads the table");
    vm.eval_source_raw(young).unwrap();
    assert!(vm.collect_minor(&[]));
    assert_eq!(vm.gc.stress.minor_holders_read[0], 0);
    let kept = vm.eval_source_raw("(equal (list (get-text-property 6 'face untouched-base) (aref untouched-table ?a)) '((italic) (young)))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the stores put in survives");
    vm.collect(&mut []);
}

/// An indirect buffer stores into the text it shares with its old
/// base and is killed before the minor: killing it marks the base,
/// whose read keeps what the text was given. So for one made since the
/// last collection, which the minor never meets.
#[test]
fn a_minor_keeps_what_a_killed_indirect_buffer_stored() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 killed-base (get-buffer-create \"killed-base\"))
      (with-current-buffer killed-base (insert \"hello world\"))
      (setq killed-old (make-indirect-buffer killed-base \"killed-old\"))").unwrap();
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    vm.eval_source_raw("(put-text-property 1 4 'killed (list 'old) killed-old) (kill-buffer killed-old)").unwrap();
    assert!(vm.collect_minor(&[]));
    vm.eval_source_raw("(let ((young (make-indirect-buffer killed-base \"killed-young\")))
        (put-text-property 5 8 'killed (list 'young) young) (kill-buffer young))").unwrap();
    assert!(vm.collect_minor(&[]));
    vm.eval_source_raw("(dotimes (i 2000) (setq killed-junk (list i i)))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(equal (list (get-text-property 2 'killed killed-base) (get-text-property 6 'killed killed-base)) '((old) (young)))").unwrap();
    assert_eq!(kept, Value::TRUE, "what the killed buffers stored survives");
    vm.collect(&mut []);
}

/// Each store into an old buffer's own fields, made while it stays
/// current (so no switch away marks it), marks its entry: a minor after
/// each keeps what it stored, its oracle agreeing.
#[test]
fn a_minor_keeps_what_was_stored_into_an_old_buffers_own_fields() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 own-other (get-buffer-create \"own-other\"))
      (set-buffer (get-buffer-create \"own\")) (insert \"hello world\")").unwrap();
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    for store in [
        "(setq own-overlay (make-overlay 1 4)) (overlay-put own-overlay 'own (list 'overlay))",
        "(move-overlay own-overlay 2 5 own-other) (move-overlay own-overlay 2 5 (current-buffer))",
        "(let ((map (make-sparse-keymap))) (define-key map \"a\" (list 'key)) (use-local-map map))",
        "(set-syntax-table (copy-syntax-table))",
        "(set-case-table (copy-sequence (standard-case-table)))",
        "(setq mode-line-format (list \"own\"))",
        "(set (make-local-variable 'own-local) (list 'local))",
    ] {
        vm.eval_source_raw(store).unwrap();
        assert!(vm.collect_minor(&[]));
        vm.eval_source_raw("(dotimes (i 2000) (setq own-junk (list i i)))").unwrap();
    }
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(equal (list (overlay-get own-overlay 'own) (overlay-buffer own-overlay) (lookup-key (current-local-map) \"a\")
        (eq (syntax-table) (standard-syntax-table)) (eq (current-case-table) (standard-case-table)) mode-line-format own-local)
      (list '(overlay) (current-buffer) '(key) nil nil '(\"own\") '(local)))").unwrap();
    assert_eq!(kept, Value::TRUE, "what each store put in survives");
    vm.collect(&mut []);
}

/// A char-table node two old holders share, written through the table:
/// the write makes the table new nodes, which a minor reads through the
/// table's store, and the sub table, whose node nothing writes, keeps
/// what it held.
#[test]
fn a_minor_keeps_what_a_write_through_a_shared_node_gave() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_verify(true);
    let nils = " nil".repeat(128);
    vm.eval_source_raw(&format!("(setq gc-cons-threshold 1000000000 shared-sub #^^[3 0{nils}] shared-table (make-char-table 'shared))
      (set-char-table-range shared-table '(0 . 127) shared-sub)")).unwrap();
    vm.collect(&mut []);
    assert!(vm.collect_minor(&[]));
    vm.eval_source_raw("(aset shared-table ?a (list 'young))").unwrap();
    assert!(vm.collect_minor(&[]));
    vm.eval_source_raw("(dotimes (i 2000) (setq shared-junk (list i i)))").unwrap();
    assert!(vm.collect_minor(&[]));
    let kept = vm.eval_source_raw("(list (aref shared-table ?a) (and (string-search \"(young)\" (format \"%S\" shared-sub)) t))").unwrap();
    assert_eq!(vm.display(kept).unwrap(), "((young) nil)", "the table holds what it was given; the sub table, what it held");
    vm.collect(&mut []);
}

/// Stress that frees in place forces a minor at every Lisp entry where
/// minors are on, each checked by the oracle; a full still comes when
/// the heap's growth asks for one.
#[test]
fn stress_in_place_forces_minors() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_minor(true);
    vm.set_gc_verify(true);
    vm.eval_source_raw("(setq gc-cons-threshold 1000000000 stress-keep nil)").unwrap();
    vm.collect(&mut []);
    vm.gc.collection_log = CollectionLog::default();
    vm.gc.stress.compaction.inplace = true;
    vm.set_gc_stress(1);
    vm.eval_source_raw("(dotimes (i 20) (setq stress-keep (cons (list i) stress-keep)))").unwrap();
    vm.set_gc_stress(0);
    let minors = vm.gc.collection_log.records.iter().filter(|record| record.trigger.minor).count();
    assert!(minors >= 1, "forced collections were minors: {:?}", vm.gc.collection_log.records.iter().map(|record| record.trigger.minor).collect::<Vec<_>>());
    assert_eq!(vm.eval_source_raw("(length stress-keep)").unwrap(), Value::integer(20).unwrap());
}

/// With a log lost a minor frees nothing and promotes everything.
#[test]
fn a_minor_with_a_lost_log_promotes_everything() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(setq lost-table (make-hash-table))").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(dotimes (_ 100) (list 1 2 3))").unwrap();
    vm.objects.lose_the_log();
    let before = vm.conses.live();
    assert!(vm.collect_minor(&[]));
    assert!(vm.generations_settled());
    assert_eq!(vm.conses.live(), before, "nothing was freed");
}

/// What a capture does to the heap it writes: only old entries and no
/// log, whatever was allocated or stored since the last collection.
#[test]
fn settling_leaves_one_old_generation() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(setq gen-old (list 1 2) gen-table (make-hash-table))").unwrap();
    vm.collect(&mut []);
    vm.eval_source_raw("(setcar gen-old (list 3)) (puthash (list 4) (list 5) gen-table)").unwrap();
    assert!(!vm.generations_settled());
    vm.settle_generations();
    assert!(vm.generations_settled());
}

#[test]
fn shared_native_nodes_count_once_and_forward_once() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.conses.extend([(Value::NIL, Value::NIL); 2]);
    let payload = Value::reference(vm.conses.len(), 3);
    vm.conses.push((Value::TRUE, Value::NIL));
    let mut first = char_table::CharTable::new(Value::NIL);
    first.set(65, payload).unwrap();
    let second = char_table::CharTable::sharing_nodes_of(&first);
    let native_bytes = char_table::CharTableNode::storage_bytes(
        first.root(), false, &mut HashSet::default(),
    );
    vm.objects.push(data::Object::CharTable(Box::new(first)));
    vm.objects.push(data::Object::CharTable(Box::new(second)));
    let mut roots = [Value::reference(1, 0), Value::reference(2, 0)];
    let stats = vm.heap_stats();
    assert_eq!(stats.live_objects, 5, "native nodes are not arena objects");
    assert_eq!(stats.live_bytes, 3 * size_of::<(Value, Value)>()
        + 2 * size_of::<data::Object>() + 2 * size_of::<char_table::CharTable>()
        + native_bytes);
    vm.collect(&mut roots);
    for root in roots {
        let data::Object::CharTable(table) = vm.object(root).unwrap() else { panic!() };
        assert_eq!(table.get(65).unwrap(), Value::reference(0, 3));
    }
    assert_eq!(vm.heap_stats().live_objects, 3);
    assert_eq!(vm.heap_stats().reclaimed, 2);
    // A completely live arena must still take the original no-move path.
    vm.collect(&mut roots);
    assert_eq!(vm.heap_stats().live_objects, 3);
    assert_eq!(vm.heap_stats().reclaimed, 2);
}

#[test]
fn request_code_dies_after_cache_clear() {
    let mut vm = Vm::new();
    for n in 0..128 {
        assert_eq!(
            vm.eval_source_raw(&format!("(let ((x {n})) (+ x 1))"))
                .unwrap()
                .as_integer()
                .unwrap(),
            n + 1
        );
    }
    vm.clear_source_cache();
    vm.collect(&mut []);
    assert!(
        vm.functions.iter().filter(|f| !f.code.is_empty()).count() <= 1,
        "unreachable request functions must be reclaimed"
    );
}
#[test]
fn strings_and_vectors_survive_relocation_and_reclaim_exactly() {
    use data::Object;
    for vector in [false, true] {
        let mut vm = Vm::new();
        vm.set_gc_moving(true);
        // Dead prefix plus two live strings or vectors; vector edges include
        // a cons-car object, a cell and a closure, and a self cycle.
        vm.objects
            .push(Object::String(Box::new(data::LispString::new("x"))));
        vm.objects
            .push(Object::String(Box::new(data::LispString::new("λa"))));
        let string = Value::reference(2, 0);
        let mut roots = if vector {
            vm.conses.push((string, Value::NIL));
            vm.cells.push(string);
            vm.closures.push(Closure {
                function: 0,
                captures: vec![string],
                metadata: vec![], document: Value::NIL,
            });
            vm.objects.push(Object::Vector(vec![
                string,
                Value::reference(0, 3),
                Value::reference(0, 5),
                Value::reference(0, 4),
                Value::reference(3, 0),
            ]));
            vec![Value::reference(3, 0)]
        } else {
            vec![string]
        };
        let allocated = if vector { 6 } else { 2 };
        let retained = allocated - 1;
        assert_eq!(vm.heap_stats().allocations, allocated as u64);
        vm.collect(&mut roots);
        assert_eq!(vm.heap_objects(), retained);
        assert_eq!(vm.heap_stats().reclaimed, 1);
        assert!(matches!(&vm.objects[0], Object::String(s) if s.as_str() == "λa"));
        if vector {
            assert!(
                matches!(&vm.objects[1], Object::Vector(v) if v[0] == Value::reference(1, 0) && v[4] == roots[0])
            );
            assert_eq!(vm.conses[0].0, Value::reference(1, 0));
            assert_eq!(vm.cells[0], Value::reference(1, 0));
            assert_eq!(vm.closures[0].captures[0], Value::reference(1, 0));
        } else {
            assert_eq!(roots[0], Value::reference(1, 0));
        }
        vm.collect(&mut []);
        assert_eq!(vm.heap_objects(), 0);
        assert_eq!(vm.heap_stats().allocations, allocated as u64);
        assert_eq!(vm.heap_stats().reclaimed, allocated as u64);
    }
}
#[test]
fn phase_report_keeps_the_lisp_row_and_table_order() {
    let mut vm = Vm::new();
    vm.gc.times.marked = [1, 2, 3, 4];
    vm.gc.times.entries = [5, 6, 7, 8];
    vm.gc.times.remembered = [9, 10, 11, 12];
    let report = vm.gc_phases();
    let rows = vm.list_values(report).unwrap();
    let counts: Vec<_> = rows[PHASES.len()..].iter().map(|&v| vm.display(v).unwrap()).collect();
    assert_eq!(counts, ["(marked 1 2 3 4)", "(entries 5 6 7 8)", "(image 0 0 0 0)", "(remembered 9 10 11 12)", "(store-pool 0 0)"]);
}

#[test]
fn statistics_measure_real_storage_and_exclude_private_slots() {
    fn rows(vm: &mut Vm) -> HashMap<String, Vec<i64>> {
        let mut result = HashMap::default();
        let mut list = vm.garbage_collect_statistics();
        while list != Value::NIL {
            let (mut row, next) = vm.cons_pair(list).unwrap();
            let (name, rest) = vm.cons_pair(row).unwrap();
            row = rest;
            let mut numbers = Vec::new();
            while row != Value::NIL {
                let (number, next) = vm.cons_pair(row).unwrap();
                numbers.push(number.integer_value().unwrap());
                row = next;
            }
            result.insert(vm.symbol_names[name.payload() - 1].clone(), numbers);
            list = next;
        }
        result
    }
    let mut vm = Vm::new();
    let symbol_count = vm.slots.len();
    vm.objects.push(data::Object::String(Box::new(data::LispString::new("abc"))));
    vm.objects.push(data::Object::Vector(vec![Value::NIL; 7]));
    vm.objects.push(data::Object::Float(1.0));
    // The figures are what the last mark counted.
    let mut roots = [Value::reference(1, 0), Value::reference(2, 0), Value::reference(3, 0)];
    vm.collect(&mut roots);
    let actual = rows(&mut vm);
    assert_eq!(usize::try_from(actual["symbols"][1]), Ok(symbol_count), "GC_PUBLIC_SYMBOLS_ONLY");
    assert_eq!(actual["strings"][1], 1, "GC_REAL_STRINGS");
    assert_eq!(actual["string-bytes"], [1, 3], "GC_REAL_STRING_BYTES");
    assert_eq!(actual["vectors"][1], 1, "GC_REAL_VECTORS");
    assert_eq!(actual["vector-slots"][1], 7, "GC_REAL_VECTOR_SLOTS");
    assert_eq!(actual["floats"][1], 1, "GC_REAL_FLOATS");
    assert_eq!(actual["intervals"], [0, 0, 0], "GC_NO_FABRICATED_INTERVALS");
}

#[test]
fn private_cycles_survive_compaction_and_are_reclaimed_when_unrooted() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.conses.push((Value::integer(99).unwrap(), Value::NIL));
    vm.cells.push(Value::reference(0, 4));
    vm.closures.push(Closure {
        function: 0,
        captures: vec![Value::reference(0, 5)],
        metadata: vec![], document: Value::NIL,
    });
    vm.conses
        .push((Value::reference(0, 5), Value::reference(1, 3)));
    let mut roots = [Value::reference(1, 3)];
    vm.collect(&mut roots);
    assert_eq!(vm.heap_objects(), 3);
    assert_eq!(roots[0], Value::reference(0, 3));
    assert_eq!(vm.conses[0].1, roots[0]);
    assert_eq!(vm.cells[0], Value::reference(0, 4));
    assert_eq!(vm.closures[0].captures[0], Value::reference(0, 5));
    vm.collect(&mut []);
    assert_eq!(vm.heap_stats().allocations, 4);
    assert_eq!(vm.heap_stats().reclaimed, 4);
    assert_eq!(vm.heap_objects(), 0);
}

impl Vm {
    /// `collect_compacting`, keeping ROOTS.
    fn collect_compacting_with(&mut self, roots: &mut [Value]) {
        self.allocation.compact = true;
        self.collect(roots);
    }
}

fn conses(vm: &mut Vm, n: usize) -> Vec<Value> {
    (0..n).map(|i| vm.alloc_cons(Value::integer(i).unwrap(), Value::NIL)).collect()
}

/// `Allocation::allocated` is the poll's meter as well as the
/// profiler's: every kind of allocation advances it by at least what it
/// made, or a primitive that makes only that kind would never ask its
/// engine to poll. A compiled unit's load is charged likewise
/// (`compiled_lisp_tests.rs`, `install_charge`).
#[test]
fn every_allocation_kind_advances_the_allocation_meter() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    let value = size_of::<Value>() as u64;
    let mut check = |kind: &str, least: u64, allocate: &dyn Fn(&mut Vm)| {
        let before = vm.allocation.allocated;
        allocate(&mut vm);
        let advanced = vm.allocation.allocated - before;
        assert!(advanced >= least, "{kind} advanced the meter {advanced}, under {least}");
    };
    check("cons", 2 * value, &|vm| { vm.alloc_cons(Value::NIL, Value::NIL); });
    check("cell", value, &|vm| { vm.alloc_cell(Value::NIL); });
    check("closure", 2 * value, &|vm| {
        vm.alloc_closure(Closure { function: 0, captures: vec![Value::NIL; 2], metadata: Vec::new(), document: Value::NIL });
    });
    check("object", size_of::<data::Object>() as u64, &|vm| { vm.allocate_object(data::Object::Float(1.0)); });
    check("string payload", 1000, &|vm| { vm.make_lisp_string(vec![b'x'; 1000], false); });
    check("vector payload", 100 * value, &|vm| { vm.allocate_object(data::Object::Vector(vec![Value::NIL; 100])); });
    check("bool vector", 1000, &|vm| {
        vm.allocate_object(data::Object::BoolVector(Box::new(data::BoolVector::new(8000, false).unwrap())));
    });
}

/// A collection's record says how many objects past its trigger it
/// began: none below the trigger, and exactly the excess above it.
#[test]
fn a_collection_records_how_far_past_its_trigger_it_began() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_collection_floor(100_000);
    vm.collect(&mut []);
    // The floor's trigger, as `collection_budget` sets it: twice what the
    // last collection kept, at least the floor, less what it kept.
    let budget = vm.gc.retained.saturating_mul(2).max(100_000) - vm.gc.retained;
    assert!(u32::try_from(budget).is_ok());
    let trigger = |vm: &Vm| vm.collection_budget().1.to_string();
    assert_eq!(trigger(&vm), budget.to_string(), "the floor sets the trigger");
    conses(&mut vm, budget / 2);
    vm.collect(&mut []);
    assert_eq!(trigger(&vm), budget.to_string(), "dead conses leave the trigger where it was");
    conses(&mut vm, budget + 5_000);
    vm.collect(&mut []);
    let late: Vec<String> = vm.gc.collection_log.records.iter().map(|record| record.late.to_string()).collect();
    assert_eq!(late[late.len() - 2..], ["0", "5000"], "below the trigger, then 5,000 past it: {late:?}");
}

/// A mark twin's mark (`mark_only`) marks what the roots reach, keeps a
/// weak table's entries a collection's mark would drop, leaves the rest
/// unmarked, and frees nothing.
#[test]
fn a_twins_mark_keeps_weak_entries_and_frees_nothing() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let table = vm.eval_source_raw("(let ((h (make-hash-table :test 'eq :weakness 'key))) (puthash (list 'weak-key) (list 'weak-value) h) h)").unwrap();
    let (key, value) = match vm.object(table).unwrap() {
        data::Object::HashTable(t) => t.entries().map(|(_, k, v)| (k, v)).next().unwrap(),
        _ => unreachable!("a hash table"),
    };
    let reached = vm.alloc_cons(Value::integer(1).unwrap(), Value::NIL);
    let lost = vm.alloc_cons(Value::integer(2).unwrap(), Value::NIL);
    let (conses, objects) = (vm.conses.len(), vm.objects.len());
    vm.mark_only(&[table, reached], true);
    let marked = |v: Value| vm.conses.marked(v.payload());
    assert!(marked(reached));
    assert!(!marked(lost), "nothing reaches it");
    assert!(marked(key) && marked(value), "a weak entry is kept");
    assert_eq!((vm.conses.len(), vm.objects.len()), (conses, objects), "nothing is freed");
    assert!(vm.cons_pair(lost).is_ok(), "an unmarked entry stays allocated");
}

/// A mark twin's mark keeps a chain of weak tables, each reached only
/// through a dead-keyed entry of the one before, taking each once: a
/// rescan of every table each round would look through 1275, not 50.
#[test]
fn a_twins_mark_keeps_a_chain_of_weak_tables() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let first = vm.eval_source_raw("(let ((next nil)) (dotimes (_ 50) (let ((h (make-hash-table :test 'eq :weakness 'key))) \
        (when next (puthash (list 'dead) next h)) (setq next h))) next)").unwrap();
    let empty = vm.mark_only(&[], true).weak_visits;
    vm.clear_marks();
    let visits = vm.mark_only(&[first], true).weak_visits - empty;
    assert_eq!(visits, 50, "each table of the chain is looked through once");
    let (mut table, mut chain) = (Some(first), 0);
    while let Some(t) = table {
        assert!(vm.objects.marked(t.payload() - 1), "table {chain} of the chain is kept");
        chain += 1;
        table = match vm.object(t).unwrap() {
            data::Object::HashTable(h) => h.entries().map(|(_, _, value)| value).next(),
            _ => unreachable!("a hash table"),
        };
    }
    assert_eq!(chain, 50);
}

/// S3.1: a collection leaves live entries where they are, frees the
/// others in place, cuts the dead tail, and allocation takes the lowest
/// free entry first, counting what it hands out.
#[test]
fn collections_free_in_place_and_allocation_reuses_the_lowest_entry() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let list = conses(&mut vm, 6);
    let string = vm.allocate_object(data::Object::String(Box::new(data::LispString::new("dead"))));
    let kept = vm.allocate_object(data::Object::Vector(vec![list[1]]));
    let mut roots = [list[3], list[4], kept];
    vm.collect(&mut roots);
    assert_eq!(roots, [list[3], list[4], kept], "nothing moves");
    assert_eq!(vm.conses.len(), 5, "the dead tail is cut");
    assert_eq!(vm.conses.unused(), 2, "entries 0 and 2");
    assert_eq!(vm.conses[0], (Value::NIL, Value::NIL));
    assert_eq!(vm.objects.unused(), 1);
    assert!(vm.object(string).is_err(), "a free entry is no object");
    assert_eq!(vm.heap_objects(), 4);
    let before = vm.allocation.allocated;
    let fresh = conses(&mut vm, 3);
    assert_eq!(fresh, [list[0], list[2], list[5]]);
    assert_eq!(vm.allocation.allocated - before, 3 * 16, "reused entries count as allocation");
    assert_eq!(vm.allocate_object(data::Object::Float(2.0)), string);
    assert_eq!(vm.conses.unused() + vm.objects.unused(), 0);
    assert_eq!(vm.heap_objects(), 8);
    assert_eq!(vm.cons_pair(list[1]).unwrap().0, Value::integer(1).unwrap());
}

/// Each sweep rebuilds the free lists from its marks: an entry is listed
/// once however many collections it stays free, and a table nothing
/// survives in is cut to nothing.
#[test]
fn repeated_sweeps_free_each_entry_once() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let list = conses(&mut vm, 8);
    let mut roots = [list[7]];
    for round in 0..4 {
        if round > 1 {
            conses(&mut vm, 2);
        }
        vm.collect(&mut roots);
        assert_eq!(vm.conses.unused(), 7, "round {round}");
        assert_eq!(roots[0], list[7]);
    }
    roots[0] = Value::NIL;
    vm.collect(&mut roots);
    assert!(vm.conses.is_empty() && vm.conses.unused() == 0, "a dead table is cut to nothing");
}

/// A dead cell's lexical pair goes with it, before its entry is reused.
#[test]
fn a_reused_cell_inherits_no_lexical_pair() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let first = vm.alloc_cell(Value::TRUE);
    let pair = vm.alloc_cons(Value::NIL, Value::integer(5).unwrap());
    let dead = vm.alloc_cell(Value::NIL);
    vm.cell_pairs.insert(dead, pair);
    let last = vm.alloc_cell(Value::TRUE);
    let mut roots = [Value::reference(first, 5), Value::reference(last, 5)];
    vm.collect(&mut roots);
    assert!(vm.cell_pairs.get(dead).is_none(), "the dead cell's pair is pruned");
    assert_eq!(vm.alloc_cell(Value::NIL), dead);
    assert!(vm.cell_pairs.get(dead).is_none());
}

/// A compaction after sweeps moves every live entry down and leaves no
/// free entry, even when everything left is live.
#[test]
fn a_compaction_after_sweeps_leaves_dense_tables() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let list = conses(&mut vm, 6);
    let mut roots = [list[1], list[5]];
    vm.collect(&mut roots);
    assert_eq!(vm.conses.unused(), 4);
    vm.allocation.compact = true;
    vm.collect(&mut roots);
    assert_eq!(roots, [Value::reference(0, 3), Value::reference(1, 3)]);
    assert_eq!((vm.conses.len(), vm.conses.unused()), (2, 0));
    assert_eq!(vm.cons_pair(roots[1]).unwrap().0, Value::integer(5).unwrap());
    assert!(!vm.allocation.compact, "a request compacts once");
    conses(&mut vm, 2);
    vm.collect(&mut roots);
    assert_eq!(roots, [Value::reference(0, 3), Value::reference(1, 3)], "back to freeing in place");
    assert_eq!((vm.conses.len(), vm.conses.unused()), (2, 0));
}

/// Nothing but a request moves the heap: not a table a collapsed burst
/// left nearly empty, whose survivor holds up its tail, at any collection,
/// idle ones included. Its free entries are reused, lowest first.
#[test]
fn only_a_request_compacts() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    let n = 1_000_000;
    let list = conses(&mut vm, n);
    let survivor = list[n - 1];
    let mut roots = [survivor];
    for idle in [false, false, false, true, true] {
        vm.collect_until_key(&mut roots, idle);
        assert_eq!(roots[0], survivor, "nothing moved");
    }
    assert_eq!(vm.conses.unused(), n - 1);
    assert_eq!(vm.alloc_cons(Value::NIL, Value::NIL), list[0], "the lowest entry is reused");
    vm.collect_compacting_with(&mut roots);
    assert_eq!(roots[0], Value::reference(0, 3), "a request compacts");
}

/// A burst swept while its last entry survives, then released: tables
/// shrink back whatever the burst's size. Each burst is past what a table
/// that took its reservation keeps for the next collection's allocations
/// (`Table::shrink`), which is the path of a process with no address-space
/// limit, a session's; one with a limit takes the other.
#[test]
fn a_collapsed_burst_leaves_no_capacity_behind() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(false);
    // A table keeps room for the next cycle's allocation: GNU's threshold
    // makes that small beside the bursts (VM2-GC-PACING).
    vm.eval_source_raw("(setq gc-cons-threshold 800000)").unwrap();
    let mut after = vec![];
    for n in [160_000, 320_000, 640_000] {
        let list = conses(&mut vm, n);
        let mut roots = [list[n - 1]];
        vm.collect(&mut roots);
        roots[0] = Value::NIL;
        vm.collect(&mut roots);
        after.push(vm.heap_stats().capacity_bytes);
    }
    assert!(after.iter().all(|&c| c == after[0]), "capacity grew with the burst: {after:?}");
}

/// `ROMACS_GC_VERIFY`: freed entries are poisoned and quarantined, so a
/// stale reference finds poison, never a new tenant.
#[test]
fn verify_mode_poisons_and_quarantines_freed_entries() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_verify(true);
    vm.alloc_cons(Value::TRUE, Value::NIL);
    let cell = vm.alloc_cell(Value::TRUE);
    let closure = vm.alloc_closure(Closure { function: 0, captures: vec![], metadata: vec![], document: Value::NIL });
    let object = vm.allocate_object(data::Object::Float(1.0));
    let mut roots = [vm.alloc_cons(Value::NIL, Value::NIL)];
    vm.collect(&mut roots);
    assert_eq!(vm.conses[0], (POISON, POISON));
    assert_eq!(vm.cells[cell], POISON);
    assert_eq!(vm.closures[closure.payload()].function, usize::MAX);
    assert!(vm.object(object).is_err());
    assert_eq!((vm.conses.unused(), vm.cells.unused(), vm.closures.unused(), vm.objects.unused(), vm.heap_objects()), (1, 1, 1, 1, 1), "counted free");
    assert_eq!((vm.conses.len(), vm.cells.len(), vm.objects.len()), (2, 1, 1), "never cut");
    assert_eq!(vm.alloc_cons(Value::NIL, Value::NIL), Value::reference(2, 3), "never reused");
}
