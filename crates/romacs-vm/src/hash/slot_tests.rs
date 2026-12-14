use super::{HashTable, Test, Value, Weakness};

#[test]
fn collision_chains_unlink_head_middle_and_tail_then_reuse_slots_in_reverse() {
    let mut table = HashTable::new(Test::Eq, Weakness::None, 0);
    // Give each key the same hash to force collisions across resizes.
    for key in 0..10 {
        table.insert(Value::expect_fixnum(key), Value::NIL, 7, false);
    }
    for index in [9, 4, 0] {
        table.remove(index);
        assert_eq!(table.identity_slot(Value::expect_fixnum(index), 7), None);
    }
    table.rebuild();
    for index in [1, 2, 3, 5, 6, 7, 8] {
        assert_eq!(table.identity_slot(Value::expect_fixnum(index), 7), Some(index));
    }
    for (key, slot) in [(10, 0), (11, 4), (12, 9)] {
        let key = Value::expect_fixnum(key);
        table.insert(key, Value::TRUE, 7, false);
        assert_eq!(table.identity_slot(key, 7), Some(slot));
    }
    assert_eq!(table.count(), 10);
}

#[test]
fn circular_spines_compare_both_periods_and_keep_dotted_tails() {
    let mut vm = crate::Vm::new();
    let result = vm.eval_source_raw(
        "(let ((a (list 1 2)) (b (list 1 2 1 2)) (c (list 1 2 1 3)))
           (setcdr (cdr a) a)
           (setcdr (cdr (cdr (cdr b))) b)
           (setcdr (cdr (cdr (cdr c))) c)
           (list (equal a b) (equal b a) (equal a c) (equal c b)
                 (equal a '(1 2 1 2)) (equal '(1 2 . 1) a)
                 (equal '(1 . [2]) '(1 . [2])) (equal '(1 . [2]) '(1 . [3]))))"
    ).and_then(|v| vm.display(v));
    assert_eq!(result.as_deref(), Ok("(t t nil nil nil nil t nil)"));
}

#[test]
fn printing_uses_the_callers_encoding_and_limits_whole_entries() {
    let mut vm = crate::Vm::new();
    let table = vm.eval_source_raw(
        r#"(setq h (make-hash-table :test 'equal))
           (puthash "λ" (unibyte-string 255 65) h)
           (puthash 'other 42 h)
           h"#
    ).unwrap();
    assert_eq!(vm.display(table).as_deref(), Ok(r#"#s(hash-table test equal data ("λ" #u8(255 65) other 42))"#));
    let printed = vm.eval_source_raw(
        "(let ((print-length 1) (print-escape-nonascii t) (print-escape-multibyte nil))
           (prin1-to-string h))"
    ).unwrap();
    assert_eq!(vm.str_view(printed).unwrap().bytes, r#"#s(hash-table test equal data ("λ" "\377A" ...))"#.as_bytes());
    let hidden = vm.eval_source_raw("(let ((print-length 0)) (prin1-to-string h))").unwrap();
    assert_eq!(vm.str_view(hidden).unwrap().bytes, b"#s(hash-table test equal data (...))");
}

#[test]
fn nested_keys_follow_markers_and_compare_properties_only_when_requested() {
    let mut vm = crate::Vm::new();
    vm.install_lisp_prelude().unwrap();
    let result = vm.eval_source_raw(
        r#"(define-hash-table-test 'with-props #'equal-including-properties #'sxhash-equal-including-properties)
           (with-temp-buffer
             (insert "λz")
             (goto-char 2)
             (let* ((a (point-marker)) (b (copy-marker a t))
                    (s (propertize "x" 'face 'bold))
                    (left (vector (list a s))) (right (vector (list b "x")))
                    (plain (make-hash-table :test 'equal))
                    (props (make-hash-table :test 'with-props)))
               (puthash left 1 plain)
               (puthash left 2 props)
               (list (gethash right plain) (gethash right props)
                     (gethash (vector (list b (copy-sequence s))) props)
                     (progn (insert "λ") (equal a b))
                     (progn (set-marker a nil) (set-marker b nil) (equal a b)))))"#
    ).and_then(|v| vm.display(v));
    assert_eq!(result.as_deref(), Ok("(1 nil 2 nil t)"));
}
