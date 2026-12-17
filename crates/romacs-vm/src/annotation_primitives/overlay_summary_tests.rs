//! Unit tests for conservative overlay property summaries across
//! `overlays_only_face`, `overlay_change_hooks` and masked overlay walks.
use super::overlay_display_non_face_mask;
use crate::{Value, Vm, coordinates::ByteOffset};

fn plain_vm() -> (Vm, Value, Value) {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.eval_source(r#"(insert "0123456789abcdefghij\n")"#).unwrap();
    let win = vm.selected_window_value().unwrap();
    let buf = vm.window(win).unwrap().buffer;
    (vm, win, buf)
}

#[test]
fn display_non_face_mask_covers_all_nine_keys_category_and_non_symbol_keys() {
    let (mut vm, win, buf) = plain_vm();
    vm.eval_source("(progn (setq ov (make-overlay 2 10)) (overlay-put ov 'face 'bold) (overlay-put ov 'priority 5))").unwrap();
    assert_eq!(vm.owner_overlay_prop_mask(buf) & overlay_display_non_face_mask(), 0);
    assert!(vm.is_plain_for_query(win, buf).unwrap());

    for (key, val) in [
        ("display", "\"rep\""),
        ("invisible", "t"),
        ("before-string", "\"<<\""),
        ("after-string", "\">>\""),
        ("line-prefix", "\"> \""),
        ("wrap-prefix", "\"| \""),
        ("line-height", "2"),
        ("line-spacing", "3"),
    ] {
        vm.eval_source(&format!("(overlay-put ov '{key} {val})")).unwrap();
        assert_ne!(vm.owner_overlay_prop_mask(buf) & overlay_display_non_face_mask(), 0, "{key} set");
        assert!(!vm.is_plain_for_query(win, buf).unwrap(), "{key} must disable plain view");
        vm.eval_source(&format!("(overlay-put ov '{key} nil)")).unwrap();
        assert_eq!(vm.owner_overlay_prop_mask(buf) & overlay_display_non_face_mask(), 0, "{key} cleared");
        assert!(vm.is_plain_for_query(win, buf).unwrap(), "{key} cleared must restore plain view");
    }

    // Category (non-nil AND nil, since `(put nil ...)` resolves) disables plain view until deleted.
    vm.eval_source("(progn (setq ov-cat (make-overlay 3 6)) (overlay-put ov-cat 'category 'my-cat))").unwrap();
    assert!(!vm.is_plain_for_query(win, buf).unwrap());
    vm.eval_source("(overlay-put ov-cat 'category nil)").unwrap();
    assert!(!vm.is_plain_for_query(win, buf).unwrap());
    vm.eval_source("(delete-overlay ov-cat)").unwrap();
    assert!(vm.is_plain_for_query(win, buf).unwrap());

    // Non-symbol key sets opaque bit conservatively; clearing to nil restores plain view.
    vm.eval_source("(progn (setq k (cons 1 2)) (overlay-put ov k 'v))").unwrap();
    assert!(!vm.is_plain_for_query(win, buf).unwrap());
    vm.eval_source("(overlay-put ov k nil)").unwrap();
    assert!(vm.is_plain_for_query(win, buf).unwrap());
}

#[test]
fn overlays_only_face_stays_sound_across_moves_splits_unibyte_and_indirect() {
    let (mut vm, w1, b1) = plain_vm();
    vm.eval_source(r#"(progn
        (setq b2 (get-buffer-create "split-b2"))
        (with-current-buffer b2 (insert "0123456789abcdefghij\n"))
        (let ((i 0))
          (while (< i 500)
            (overlay-put (make-overlay 2 10) 'face 'bold)
            (overlay-put (make-overlay 2 10 b2) 'face 'italic)
            (setq i (1+ i))))
        (setq mover (make-overlay 1 4))
        (overlay-put mover 'face 'highlight)
        (let* ((w (selected-window))
               (h (window-pixel-height w))
               (half (/ h 2)))
          (set-window-new-pixel w half)
          (setq w2 (split-window-internal w (- h half) nil 0.5)))
        (set-window-buffer w2 b2))"#).unwrap();
    let w2 = vm.eval_source_raw("w2").unwrap();
    let b2 = vm.eval_source_raw("b2").unwrap();

    // Alternating split windows + moving overlays bumps overlay_revision without invalidating face-only truth.
    for step in 1..=6 {
        vm.eval_source(&format!("(move-overlay mover {step} {})", step + 3)).unwrap();
        assert!(vm.is_plain_for_query(w1, b1).unwrap());
        assert!(vm.is_plain_for_query(w2, b2).unwrap());
    }

    // Adding a non-face overlay to b2 only flips b2; b1 remains plain.
    vm.eval_source("(progn (setq o2 (make-overlay 5 8 b2)) (overlay-put o2 'before-string \"[\"))").unwrap();
    assert!(vm.is_plain_for_query(w1, b1).unwrap());
    assert!(!vm.is_plain_for_query(w2, b2).unwrap());
    vm.eval_source("(delete-overlay o2)").unwrap();
    assert!(vm.is_plain_for_query(w2, b2).unwrap());

    // Indirect buffer owns its own overlay mask, isolated from base buffer overlays.
    vm.eval_source(r#"(progn
        (setq ind (make-indirect-buffer (current-buffer) "ind-ov-mask"))
        (overlay-put (make-overlay 1 5) 'display "X")
        (overlay-put (make-overlay 1 5 ind) 'face 'bold))"#).unwrap();
    let ind = vm.eval_source_raw("ind").unwrap();
    assert_ne!(vm.owner_overlay_prop_mask(b1) & overlay_display_non_face_mask(), 0);
    assert_eq!(vm.owner_overlay_prop_mask(ind) & overlay_display_non_face_mask(), 0);

    // Unibyte buffer mirrors its overlay prop mask cleanly.
    vm.eval_source(r#"(progn
        (setq ub (get-buffer-create "ub-ov-mask"))
        (with-current-buffer ub
          (set-buffer-multibyte nil)
          (insert "abcdef")
          (setq uov (make-overlay 1 4))
          (overlay-put uov 'face 'bold)))"#).unwrap();
    let ub = vm.eval_source_raw("ub").unwrap();
    assert_eq!(vm.owner_overlay_prop_mask(ub) & overlay_display_non_face_mask(), 0);
    vm.eval_source("(overlay-put uov 'after-string \"]\")").unwrap();
    assert_ne!(vm.owner_overlay_prop_mask(ub) & overlay_display_non_face_mask(), 0);
}

fn hooks_len(vm: &Vm, buf: Value, start: usize, end: usize) -> usize {
    vm.overlay_change_hooks(buf, ByteOffset(start), ByteOffset(end))
        .unwrap_or_else(|_| panic!("overlay_change_hooks failed for {start}..{end}"))
        .len()
}

#[test]
fn overlay_change_hooks_mask_prunes_face_overlays_and_distinguishes_insert_vs_delete() {
    let mut vm = Vm::new();
    vm.eval_source(r#"(progn
        (insert "0123456789abcdefghij")
        (let ((i 0))
          (while (< i 500)
            (overlay-put (make-overlay 1 15) 'face 'bold)
            (setq i (1+ i)))))"#).unwrap();
    let buf = vm.buffer_cell();
    assert_eq!(vm.overlay_change_hooks_mask(buf, true), 0);
    assert_eq!(vm.overlay_change_hooks_mask(buf, false), 0);
    assert_eq!(hooks_len(&vm, buf, 5, 5), 0);
    assert_eq!(hooks_len(&vm, buf, 5, 8), 0);

    // Insert-only hook sets mask for insertion, while deletion stays O(1) skipped.
    vm.eval_source("(progn (setq ov-front (make-overlay 5 10)) (overlay-put ov-front 'insert-in-front-hooks (list #'ignore)))").unwrap();
    assert_ne!(vm.overlay_change_hooks_mask(buf, true), 0);
    assert_eq!(vm.overlay_change_hooks_mask(buf, false), 0);
    assert_eq!(hooks_len(&vm, buf, 4, 4), 1);
    assert_eq!(hooks_len(&vm, buf, 4, 8), 0);

    // Category hook activates both insert and delete masks; deleting both restores 0.
    vm.eval_source("(progn (setq ov-cat (make-overlay 5 10)) (overlay-put ov-cat 'category 'hook-mask-cat) (put 'hook-mask-cat 'modification-hooks (list #'ignore)))").unwrap();
    assert_ne!(vm.overlay_change_hooks_mask(buf, true), 0);
    assert_ne!(vm.overlay_change_hooks_mask(buf, false), 0);
    assert_eq!(hooks_len(&vm, buf, 4, 8), 1);

    vm.eval_source("(progn (delete-overlay ov-front) (delete-overlay ov-cat))").unwrap();
    assert_eq!(vm.overlay_change_hooks_mask(buf, true), 0);
    assert_eq!(vm.overlay_change_hooks_mask(buf, false), 0);
}

#[test]
fn overlay_change_hooks_masked_visit_skips_unrelated_face_overlays_at_scale() {
    for count in [500_usize, 4_000] {
        let mut vm = Vm::new();
        vm.eval_source(&format!(
            r#"(progn
                (insert "0123456789abcdefghij")
                (let ((i 0))
                  (while (< i {count})
                    (overlay-put (make-overlay 1 15) 'face 'bold)
                    (setq i (1+ i))))
                (setq hooked (make-overlay 5 10))
                (overlay-put hooked 'modification-hooks (list #'ignore)))"#
        ))
        .unwrap();
        let buf = vm.buffer_cell();
        let mask = vm.overlay_change_hooks_mask(buf, false);
        assert_ne!(mask, 0);
        let mut visited = 0usize;
        vm.visit_overlays_in_masked(buf, ByteOffset(4)..ByteOffset(11), mask, |_, _| visited += 1).unwrap();
        assert_eq!(visited, 1, "count={count}: masked walk must visit only the 1 hooked overlay, not {count} face overlays");
        assert_eq!(hooks_len(&vm, buf, 4, 11), 1);

        vm.eval_source("(delete-overlay hooked)").unwrap();
        assert_eq!(vm.overlay_change_hooks_mask(buf, true), 0);
        assert_eq!(vm.overlay_change_hooks_mask(buf, false), 0);
    }
}

#[test]
fn indirect_buffer_overlay_change_hooks_stay_isolated() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source(r#"(progn
        (insert "abcdef")
        (setq base-hits 0)
        (setq ov (make-overlay 2 5))
        (overlay-put ov 'category 'ind-iso-cat)
        (put 'ind-iso-cat 'modification-hooks (list (lambda (&rest _) (setq base-hits (1+ base-hits)))))
        (setq ind (make-indirect-buffer (current-buffer) "ind-hook-iso"))
        (overlay-put (make-overlay 2 5 ind) 'face 'bold))"#).unwrap();
    let base = vm.buffer_cell();
    let ind = vm.eval_source_raw("ind").unwrap();
    assert_ne!(vm.overlay_change_hooks_mask(base, false), 0);
    assert_eq!(vm.overlay_change_hooks_mask(ind, false), 0);
    vm.eval_source("(with-current-buffer ind (goto-char 3) (insert \"X\"))").unwrap();
    assert_eq!(vm.eval_source_raw("base-hits").unwrap().integer_value(), Some(0));
    vm.eval_source("(progn (goto-char 3) (insert \"Y\"))").unwrap();
    assert_eq!(vm.eval_source_raw("base-hits").unwrap().integer_value(), Some(2));
}
