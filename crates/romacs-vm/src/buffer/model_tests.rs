use super::*;

#[test]
fn named_temporary_buffer_dies_on_normal_error_and_throw_exits() {
    for source in [
        "(with-temp-buffer (setq escaped-temp (current-buffer)))",
        "(condition-case nil (with-temp-buffer (setq escaped-temp (current-buffer)) (error \"unwind\")) (error nil))",
        "(catch 'escape (with-temp-buffer (setq escaped-temp (current-buffer)) (throw 'escape 7)))",
    ] {
        let mut vm = Vm::new();
        vm.eval_source_raw(source).unwrap();
        let slot = vm.slot("escaped-temp");
        let buffer = vm.var(slot);
        assert!(!vm.buffer_state(buffer).unwrap().live, "{source}");
        assert!(vm.buffer_state(buffer).unwrap().name.is_none());
        assert!(vm.require_live_buffer(buffer).is_err());
        assert!(vm.named_buffer(" *temp*").is_none());
    }
}

/// What killing a buffer visits: its own Lisp locals, markers and
/// overlays (GNU's `local_var_alist` and `BUF_MARKERS`), and the windows.
/// Another buffer's size does not change it.
fn kill_work(others: usize) -> (usize, usize, usize) {
    let mut vm = Vm::new();
    vm.eval_source_raw(&format!(r#"
          (setq big (get-buffer-create "big") kb-markers nil kb-overlays nil i 0)
          (set-buffer big)
          (insert (make-string {others} ?x))
          (while (< i {others})
            (set (make-local-variable (intern (format "kb-local-%d" i))) i)
            (setq kb-markers (cons (copy-marker (1+ i)) kb-markers))
            (setq kb-overlays (cons (make-overlay (1+ i) (1+ i)) kb-overlays))
            (setq i (1+ i)))"#)).unwrap();
    // Listed now, so what follows reaches the indices through allocation,
    // `set-marker', `move-overlay' and `make-local-variable'.
    vm.referrers();
    vm.local_slots(0);
    vm.eval_source_raw(r#"
          (setq tmp (get-buffer-create " tmp" t))
          (set-buffer tmp)
          (insert "xy")
          (set (make-local-variable 'kb-tmp) 1)
          (setq own (copy-marker 1) moved (car kb-markers) moved-overlay (car kb-overlays))
          (set-marker moved 2 tmp)
          (move-overlay moved-overlay 1 2 tmp)
          (set-buffer big)"#).unwrap();
    let slot = vm.slot("tmp");
    let tmp = vm.var(slot);
    let index = tmp.index(0).unwrap() - 1;
    let work = (vm.local_slots(index).len(), vm.buffer_referrers(index).len(), vm.referrers().windows.len());
    vm.eval_source_raw("(kill-buffer tmp)").unwrap();
    let checks = vm.eval_source_raw(r#"
          (list (marker-buffer own) (marker-buffer moved) (overlay-buffer moved-overlay)
                (local-variable-p 'kb-tmp tmp)
                (eq (marker-buffer (nth 1 kb-markers)) big) (eq (overlay-buffer (nth 1 kb-overlays)) big)
                (buffer-local-value 'kb-local-0 big))"#).unwrap();
    let checks = vm.list_values(checks).unwrap();
    assert_eq!(&checks[..4], &[Value::NIL; 4], "the killed buffer's markers, overlays and locals are released");
    assert_eq!(&checks[4..], &[Value::TRUE, Value::TRUE, Value::integer(0).unwrap()], "the other buffer's are untouched");
    work
}

#[test]
fn killing_a_buffer_visits_its_own_state() {
    let small = kill_work(10);
    assert_eq!(small, kill_work(2000));
    // Its own local, and the `deactivate-mark' its edits made local.
    assert!(small.0 <= 2 && small.1 <= 3, "{small:?}");
}

/// After a collection, which keeps the referrers index and drops the
/// local one for the local tables to list again, a kill still releases
/// only the killed buffer's state.
#[test]
fn kill_after_collection_releases_own_state() {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"
          (setq a (get-buffer-create "a") b (get-buffer-create "b"))
          (set-buffer a) (insert "abc") (set (make-local-variable 'kb-x) 'a) (setq ma (copy-marker 2))
          (set-buffer b) (insert "abc") (set (make-local-variable 'kb-x) 'b) (setq mb (copy-marker 2))
          (garbage-collect)
          (kill-buffer b)"#).unwrap();
    let checks = vm.eval_source_raw("(list (marker-buffer mb) (local-variable-p 'kb-x b) (eq (marker-buffer ma) a) (buffer-local-value 'kb-x a))").unwrap();
    let a = vm.intern("a");
    assert_eq!(vm.list_values(checks).unwrap(), [Value::NIL, Value::NIL, Value::TRUE, a]);
}

/// The windows, and each buffer's markers and overlays that name it,
/// sorted; the chains' members that left them are no part of it.
fn referrers_meaning(vm: &Vm, referrers: &Referrers) -> (Vec<usize>, Vec<(usize, Vec<usize>)>) {
    let mut windows = referrers.windows.clone();
    windows.sort_unstable();
    let mut chains: Vec<(usize, Vec<usize>)> = referrers.chains.iter().map(|(&buffer, chain)| {
        let named = Value::reference(buffer + 1, 0);
        let mut members: Vec<usize> = chain.members.iter().copied().filter(|&i| match vm.objects.get(i) {
            Some(Object::Marker(m)) => m.buffer == named,
            Some(Object::Overlay(o)) => o.buffer == named,
            _ => false,
        }).collect();
        members.sort_unstable();
        members.dedup();
        (buffer, members)
    }).filter(|(_, members)| !members.is_empty()).collect();
    chains.sort_unstable();
    (windows, chains)
}

/// A window made, and one made and deleted, from the window primitives
/// alone (`window_tests.rs`): a bare VM has no `window.el`.
const KR_WINDOWS: &str = "
  (defun kr-window ()
    (let ((a (selected-window))) (set-window-new-pixel a 230) (split-window-internal a 230 nil 0.5)))
  (defun kr-window-dies ()
    (let* ((a (selected-window)) (b (kr-window)))
      (set-window-new-pixel (window-parent a) 460) (set-window-new-pixel a 460) (delete-window-internal b)))";

/// The index VM kept is the one a walk of its heap lists now, and
/// every entry names a live window, marker or overlay.
fn assert_referrers_kept(vm: &Vm) {
    let kept = vm.referrers.as_ref().expect("the index survives the collection");
    let mut afresh = Referrers::default();
    for (i, object) in vm.objects.iter().enumerate() { afresh.list(i, object); }
    assert_eq!(referrers_meaning(vm, kept), referrers_meaning(vm, &afresh));
    for &i in &kept.windows { assert!(matches!(vm.objects.get(i), Some(Object::Window(_))), "window entry {i}"); }
    for &i in kept.chains.values().flat_map(|chain| &chain.members) {
        assert!(matches!(vm.objects.get(i), Some(Object::Marker(_) | Object::Overlay(_))), "chain entry {i}");
    }
}

/// A collection keeps the referrers index rather than dropping it for a
/// walk of the heap: the windows, markers, overlays and buffers that
/// died leave it, and what a compaction moved is found where it went.
/// In place, as a minor and compacting, then with the slots it freed
/// used again, and under stress collections, whose compactions put
/// fillers below what moves.
#[test]
fn a_collection_keeps_the_referrers_index() {
    let collections: [fn(&mut Vm); 3] = [|vm| vm.collect(&mut []), |vm| assert!(vm.collect_minor(&[])), Vm::collect_compacting];
    for collect in collections {
        let mut vm = Vm::new();
        vm.eval_source_raw(KR_WINDOWS).unwrap();
        // Settled, so that a minor finds the objects below young.
        vm.collect(&mut []);
        vm.eval_source_raw(r#"
              (setq kr-garbage (make-list 50 nil))
              (dotimes (i 50) (setcar (nthcdr i kr-garbage) (make-string 3 ?x)))
              (setq kr (get-buffer-create "kr"))
              (set-buffer kr) (insert "abcdef")
              (copy-marker 2)
              (delete-overlay (make-overlay 1 3))
              (setq kr-marker (copy-marker 3) kr-overlay (make-overlay 2 4))
              (with-current-buffer (get-buffer-create "kr-dead") (insert "ab") (copy-marker 1) (make-overlay 1 2))
              (kill-buffer "kr-dead")
              (kr-window-dies)
              (setq kr-garbage nil)"#).unwrap();
        let before = vm.referrers().clone();
        collect(&mut vm);
        assert_referrers_kept(&vm);
        let after = vm.referrers.as_ref().unwrap();
        assert!(after.windows.len() < before.windows.len(), "a window died");
        let index = |vm: &mut Vm, name: &str| { let slot = vm.slot(name); vm.var(slot).index(0).unwrap() - 1 };
        let (kr, marker, overlay) = (index(&mut vm, "kr"), index(&mut vm, "kr-marker"), index(&mut vm, "kr-overlay"));
        let mut expected = vec![marker, overlay];
        expected.sort_unstable();
        assert_eq!(vm.buffer_referrers(kr), expected, "the dead marker and overlay left, the live ones are where they are");
        vm.eval_source_raw("(with-current-buffer kr (delete-region 1 5))").unwrap();
        let checks = vm.eval_source_raw("(list (marker-position kr-marker) (overlay-start kr-overlay) (overlay-end kr-overlay))").unwrap();
        assert_eq!(vm.list_values(checks).unwrap(), [Value::integer(1).unwrap(); 3]);
        // The freed slots, used again.
        vm.eval_source_raw(r#"
              (setq kr-again (list (copy-marker 2) (make-overlay 1 2) (kr-window)
                                   (with-current-buffer (get-buffer-create "kr-new") (copy-marker 1))))"#).unwrap();
        assert_referrers_kept(&vm);
        collect(&mut vm);
        assert_referrers_kept(&vm);
    }
    let mut vm = Vm::new();
    vm.eval_source_raw(KR_WINDOWS).unwrap();
    vm.referrers();
    vm.eval_source_raw(r#"
          (setq ks-a (get-buffer-create "ks-a") ks-b (get-buffer-create "ks-b") ks-kept nil)
          (with-current-buffer ks-a (insert "abcdef"))
          (with-current-buffer ks-b (insert "abcdef"))
          (defun ks-step (i)
            (let ((m (with-current-buffer ks-a (copy-marker 2))) (o (with-current-buffer ks-b (make-overlay 1 3))))
              (when (= (% i 3) 0) (set-marker m 3 ks-b))
              (when (= (% i 5) 0) (push m ks-kept) (push o ks-kept))
              (unless (memq o ks-kept) (delete-overlay o))
              (when (= (% i 50) 0) (kr-window-dies))))"#).unwrap();
    // A stress collection comes at an engine's entry: each step is one,
    // so collections land among the steps' markers, overlays and windows.
    vm.set_gc_stress(3);
    let before = vm.gc.stats.collections;
    for i in 0..200 { vm.eval_source_raw(&format!("(ks-step {i})")).unwrap(); }
    vm.set_gc_stress(0);
    assert!(vm.gc.stats.collections - before >= 50, "{} stress collections", vm.gc.stats.collections - before);
    assert_referrers_kept(&vm);
}

/// A marker that moved to another buffer, or left every buffer, and
/// died leaves every chain a sweep finds it in, not only its last
/// buffer's: no entry names a freed or cut slot, so a kill and a
/// compaction after the sweep read only live objects. Without the
/// verifying mode, whose sweep keeps the table's tail.
#[test]
fn a_sweep_drops_dead_markers_from_chains_they_left() {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"
          (setq sa (get-buffer-create "sa") sb (get-buffer-create "sb"))
          (with-current-buffer sa (insert "abcdef"))
          (with-current-buffer sb (insert "abcdef"))"#).unwrap();
    vm.referrers();
    vm.eval_source_raw("
      (let ((moved (with-current-buffer sa (copy-marker 2)))
            (detached (with-current-buffer sa (copy-marker 3))))
        (set-marker moved 2 sb)
        (set-marker detached nil))
      (dotimes (_ 100) (with-current-buffer sa (save-excursion (goto-char 4))))").unwrap();
    vm.collect(&mut []);
    let referrers = vm.referrers.as_ref().expect("the index survives the collection");
    for &i in referrers.chains.values().flat_map(|chain| &chain.members) {
        assert!(matches!(vm.objects.get(i), Some(Object::Marker(_) | Object::Overlay(_))), "entry {i} names a dead object");
    }
    vm.eval_source_raw("(kill-buffer sa)").unwrap();
    vm.collect_compacting();
    assert_eq!(vm.eval_source_raw("(buffer-live-p sb)").unwrap(), Value::TRUE);
}

/// `save-excursion` markers are listed in their buffer as they are made
/// and die detached: collections between excursions keep the chain to
/// what is live.
#[test]
fn excursions_between_collections_keep_chains_bounded() {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"(setq ex (get-buffer-create "ex")) (with-current-buffer ex (insert "abcdef"))"#).unwrap();
    vm.referrers();
    let slot = vm.slot("ex");
    let ex = vm.var(slot).index(0).unwrap() - 1;
    for _ in 0..20 {
        vm.eval_source_raw("(dotimes (_ 200) (with-current-buffer ex (save-excursion (goto-char 3))))").unwrap();
        vm.collect(&mut []);
    }
    let referrers = vm.referrers.as_ref().expect("the index survives the collections");
    let listed = referrers.chains.get(&ex).map_or(0, |c| c.members.len());
    assert!(listed < 64, "{listed}");
}

/// A marker moved back and forth between two buffers stays listed once
/// per move only until its chain is pruned.
#[test]
fn moving_markers_keeps_chains_bounded() {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"
          (setq a (get-buffer-create "a") b (get-buffer-create "b") m (make-marker) i 0)
          (with-current-buffer a (insert "abc"))
          (with-current-buffer b (insert "abc"))"#).unwrap();
    vm.referrers();
    vm.eval_source_raw(r#"
          (while (< i 5000) (set-marker m 1 a) (set-marker m 1 b) (setq i (1+ i)))"#).unwrap();
    let slot = vm.slot("a");
    let a = vm.var(slot).index(0).unwrap() - 1;
    let listed = vm.referrers.as_ref().and_then(|r| r.chains.get(&a)).map_or(0, |c| c.members.len());
    assert!(listed < 128, "{listed}");
}

/// A marker that moved from a base buffer to its indirect buffer is in
/// both chains; a deletion of the shared text records its adjustment once.
#[test]
fn family_marker_moved_between_buffers_is_adjusted_once() {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"
          (setq base (get-buffer-create "base"))
          (set-buffer base) (insert "abcdefgh")
          (setq ind (make-indirect-buffer base "ind"))"#).unwrap();
    vm.referrers();
    let entries = vm.eval_source_raw(r#"
          (setq m (copy-marker 4))
          (set-marker m 4 ind)
          (setq buffer-undo-list nil)
          (delete-region 2 6)
          (let ((n 0) (tail buffer-undo-list))
            (while tail (if (and (consp (car tail)) (eq (car (car tail)) m)) (setq n (1+ n))) (setq tail (cdr tail)))
            n)"#).unwrap();
    assert_eq!(entries, Value::integer(1).unwrap());
}

/// `substring` finds a multibyte string's positions from its cursors:
/// slicing a string from start to end scans it about once, not once
/// per slice, and each slice holds the characters asked for.
#[test]
fn substring_walks_multibyte_strings_once() {
    let mut vm = Vm::new();
    let ok = vm.eval_source_raw(r#"
          (setq s (apply #'string (let ((i 0) l) (while (< i 6000) (setq l (cons (aref [?é ?a ?字 4194303] (% i 4)) l) i (1+ i))) l))
                i 0 ok t)
          (while (< i 5990)
            (let ((piece (substring s i (+ i 10))) (k 0))
              (while (< k 10) (or (eq (aref piece k) (aref s (+ i k))) (setq ok nil)) (setq k (1+ k))))
            (setq i (+ i 10)))
          ok"#).unwrap();
    assert_eq!(ok, Value::TRUE);
    let slot = vm.slot("s");
    let Some(Object::String(s) | Object::RawString(s)) = vm.object_if(vm.var(slot)) else { panic!("string") };
    let scanned = s.scanned.get();
    assert!(scanned > 0 && scanned < 4 * 6000, "{scanned}");
}

/// The current buffer's fresh resolutions and the character
/// conversions SOURCE costs, run in a multibyte buffer already current.
fn resolutions_and_conversions(vm: &mut Vm, source: &str) -> (usize, usize) {
    let (resolved, converted) = (vm.test_stats.buffer_resolutions, crate::text::char_conversions());
    vm.eval_source_raw(source).unwrap();
    (vm.test_stats.buffer_resolutions - resolved, crate::text::char_conversions() - converted)
}

/// `eobp` and `bobp` compare point with the accessible bounds, and a
/// character loop finds the current buffer once, not per call: the
/// buffer is resolved once per value of its slot, and resolved again
/// after a kill or a collection.
#[test]
fn point_primitives_resolve_the_current_buffer_once() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(set-buffer (get-buffer-create \"once\")) (insert (make-string 400 ?é)) (goto-char 200) (eobp)").unwrap();
    let (resolved, converted) = resolutions_and_conversions(&mut vm, "(dotimes (_ 200) (eobp) (bobp))");
    assert_eq!((resolved, converted), (0, 0), "eobp and bobp");
    let (resolved, _) = resolutions_and_conversions(&mut vm,
        "(goto-char (point-min)) (while (not (eobp)) (char-after) (forward-char 1))");
    assert_eq!(resolved, 0, "a char-after and forward-char loop over 400 characters");
    let (resolved, _) = resolutions_and_conversions(&mut vm,
        "(with-temp-buffer (insert \"x\") (eobp) (eobp)) (eobp) (eobp)");
    assert!(resolved <= 4, "one resolution per buffer made current, not per call: {resolved}");
    vm.collect(&mut []);
    // The point reads read the buffer cell in place (`crate::point_reads`).
    let (resolved, _) = resolutions_and_conversions(&mut vm, "(line-end-position) (line-end-position)");
    assert_eq!(resolved, 1, "a collection may move the buffer: resolved again, once");
    let killed = vm.eval_source("(let ((k (current-buffer))) (kill-buffer k) (list (buffer-live-p (current-buffer)) (eq (current-buffer) k) (eobp)))")
        .and_then(crate::Local::display);
    assert_eq!(killed.as_deref(), Ok("(t nil t)"), "killing the current buffer makes another current");
}

#[test]
fn killed_buffer_loses_its_locals() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(setq lifecycle-buffer (get-buffer-create \"locals-cleanup\" t)) (with-current-buffer lifecycle-buffer (set (make-local-variable 'lifecycle-local) 9))").unwrap();
    let buffer_slot = vm.slot("lifecycle-buffer");
    let index = vm.var(buffer_slot).index(0).unwrap() - 1;
    let variable = vm.slot("lifecycle-local");
    assert_eq!(vm.local_slots(index), [variable], "the buffer holds its local");
    vm.eval_source_raw("(kill-buffer lifecycle-buffer)").unwrap();
    assert!(vm.local_slots(index).is_empty(), "and drops it when killed");
}

#[test]
fn buffer_identity_and_ticks_survive_representation_changes_and_collection() {
    let mut vm = Vm::new();
    let buffer = vm.create_named_buffer("model-test", false).unwrap();
    vm.set_buffer_cell(buffer);
    vm.eval_source_raw("(insert \"abc\") (put-text-property 1 2 'model-property t)").unwrap();
    let buffer = vm.buffer_cell();
    assert_eq!((vm.buffer_state(buffer).unwrap().modiff, vm.buffer_state(buffer).unwrap().chars_modiff), (4, 3));
    vm.convert_buffer_utf8(false).unwrap();
    vm.collect(&mut []);
    let buffer = vm.buffer_cell();
    let state = vm.buffer_state(buffer).unwrap();
    assert_eq!(state.name.as_deref(), Some("model-test"));
    assert_eq!((state.modiff, state.chars_modiff), (4, 3));
    assert!(state.live && state.modified());
    vm.convert_buffer_utf8(true).unwrap();
    assert_eq!(vm.named_buffer("model-test"), Some(vm.buffer_cell()));
}
