use super::{Fault, Leaf, Next, Step, Value};
use crate::prim::leaf::RegionCase;

defsubr! { name = "upcase", gnu = "casefiddle.c:368", effect = Reads,
fn upcase(cx, value: Value) { cx.quittable(|cx| cx.case_convert(value, false)) }}

defsubr! { name = "downcase", gnu = "casefiddle.c:383", effect = Reads,
fn downcase(cx, value: Value) { cx.quittable(|cx| cx.case_convert(value, true)) }}

/// The region commands and the case each applies, by register code.
const REGION_CASES: [(&str, RegionCase); 4] = [("upcase-region", RegionCase::Up), ("downcase-region", RegionCase::Down),
    ("capitalize-region", RegionCase::Capitalize), ("upcase-initials-region", RegionCase::InitialsUp)];

fn region_case(code: Value) -> RegionCase {
    REGION_CASES[code.saved_index()].1
}

// casify_pnc_region and casify_region (casefiddle.c:529): validate_region,
// modify_text's bracket over the region, each character cased in place,
// and one after-change over what changed. Registers between the steps:
//   [START, END, CASE, INHIBITED]
// CASE is the fixnum index of the command in REGION_CASES. WORD, for the
// word commands (casify_word), leaves point at the region's end as the
// change leaves it (SET_PT of casify_region's value).
fn casify_region(cx: &mut Leaf<'_>, case: Value, beg: Value, end: Value, noncontiguous: Value, word: Value) -> Next {
    if noncontiguous != Value::NIL {
        let function = cx.intern(REGION_CASES[case.saved_index()].0);
        if super::insdel::half_missing(cx)? {
            return super::insdel::install_half(cx, casify_restart, vec![case, beg, end, noncontiguous, word]);
        }
        return Ok(Step::Call { f: cx.intern("romacs--casify-noncontiguous"), args: vec![function], then: casified, saved: vec![] });
    }
    let (start, end) = cx.validate_region(beg, end)?;
    if start == end { return word_done(cx, word, end); }
    let prepared = cx.prepare_change(start, end)?;
    if (prepared.runs_before() || cx.after_change_runs(false, false)?) && super::insdel::half_missing(cx)? {
        return super::insdel::install_half(cx, casify_restart, vec![case, Value::expect_fixnum(start), Value::expect_fixnum(end), Value::NIL, word]);
    }
    let saved = vec![Value::expect_fixnum(start), Value::expect_fixnum(end), case, Value::from_bool(prepared.inhibited), word];
    if !prepared.runs_before() { return casify_edit(cx, Value::NIL, &saved); }
    let buffer = cx.current_buffer()?;
    let hooks = prepared.modification_hooks.iter().rev().fold(Value::NIL, |tail, &h| cx.cons(h, tail));
    let args = vec![buffer, Value::expect_fixnum(start), Value::expect_fixnum(end), hooks, Value::from_bool(prepared.undo_notice_due())];
    Ok(Step::Call { f: cx.intern("romacs--before-change"), args, then: casify_edit, saved })
}

fn casify_restart(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    casify_region(cx, saved[0], saved[1], saved[2], saved[3], saved[4])
}

/// Done, with point at END for a word command.
fn word_done(cx: &mut Leaf<'_>, word: Value, end: i64) -> Next {
    if word != Value::NIL { cx.goto_char_position(end)?; }
    Ok(Step::Done(Value::NIL))
}

fn casify_edit(cx: &mut Leaf<'_>, before: Value, saved: &[Value]) -> Next {
    let overlays = super::insdel::found_overlays(cx, before);
    let (start, end) = (saved[0].integer_value().expect("start"), saved[1].integer_value().expect("end"));
    let word = saved[4];
    let (change, deferred) = cx.casify_region_edit(start, end, region_case(saved[2]), saved[3] != Value::NIL)?;
    let Some((first, last, added)) = change else {
        return match deferred {
            Some(fault) => Err(fault),
            None => word_done(cx, word, end),
        };
    };
    let new_end = end + added;
    if !cx.after_change_runs(overlays != Value::NIL, false)? {
        return match deferred {
            Some(fault) => Err(fault),
            None => word_done(cx, word, new_end),
        };
    }
    let buffer = cx.current_buffer()?;
    let args = vec![buffer, Value::expect_fixnum(first), Value::expect_fixnum(last), Value::expect_fixnum(last - first - added), Value::NIL, Value::NIL, overlays];
    if let Some(fault) = deferred {
        let saved = cx.save_deferred_fault(fault);
        return Ok(Step::Call { f: cx.intern("romacs--after-change"), args, then: casified_interrupted, saved });
    }
    Ok(Step::Call { f: cx.intern("romacs--after-change"), args, then: casified, saved: vec![word, Value::expect_fixnum(new_end)] })
}

fn casified_interrupted(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    Err(cx.restore_deferred_fault(saved))
}

fn casified(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    match saved {
        [word, end] => word_done(cx, *word, end.integer_value().expect("end")),
        _ => Ok(Step::Done(Value::NIL)),
    }
}

// casify_word (casefiddle.c:661): from point COUNT words on, or back for a
// negative COUNT (scan_words, no field constraint), or to the accessible
// text's edge where that comes first, which is where the scan stops;
// cased as the region commands case.
fn casify_word(cx: &mut Leaf<'_>, case: Value, count: Value) -> Next {
    let n = count.integer_value().ok_or_else(|| Fault::Wrong("fixnump", count))?;
    // scan_words calls the table's functions: as `forward-word' (word_motion.rs).
    if cx.word_boundary_functions()? {
        let args = vec![Value::expect_fixnum(cx.point()?), count];
        return Ok(Step::Call { f: cx.intern("romacs--scan-words"), args, then: word_scanned, saved: vec![case, count] });
    }
    let point = cx.point()?;
    let (farend, _) = cx.scan_words(n)?;
    casify_region(cx, case, Value::expect_fixnum(point), Value::expect_fixnum(farend), Value::NIL, Value::TRUE)
}

// casify_word after `romacs--scan-words': nil is the accessible text's edge.
fn word_scanned(cx: &mut Leaf<'_>, farend: Value, saved: &[Value]) -> Next {
    let (point, begv, zv) = cx.point_extent()?;
    let edge = if saved[1].integer_value().is_some_and(|n| n <= 0) { begv } else { zv };
    let farend = if farend == Value::NIL { Value::expect_fixnum(edge) } else { farend };
    casify_region(cx, saved[0], Value::expect_fixnum(point), farend, Value::NIL, Value::TRUE)
}

defsubr! { name = "upcase-region", gnu = "casefiddle.c:609", effect = Global,
fn upcase_region(cx, beg: Value, end: Value; optional region_noncontiguous_p: Value) -> Next {
    casify_region(cx, Value::expect_fixnum(0), beg, end, region_noncontiguous_p, Value::NIL)
}}

defsubr! { name = "downcase-region", gnu = "casefiddle.c:621", effect = Global,
fn downcase_region(cx, beg: Value, end: Value; optional region_noncontiguous_p: Value) -> Next {
    casify_region(cx, Value::expect_fixnum(1), beg, end, region_noncontiguous_p, Value::NIL)
}}

defsubr! { name = "capitalize-region", gnu = "casefiddle.c:632", effect = Global,
fn capitalize_region(cx, beg: Value, end: Value; optional region_noncontiguous_p: Value) -> Next {
    casify_region(cx, Value::expect_fixnum(2), beg, end, region_noncontiguous_p, Value::NIL)
}}

defsubr! { name = "upcase-initials-region", gnu = "casefiddle.c:646", effect = Global,
fn upcase_initials_region(cx, beg: Value, end: Value; optional region_noncontiguous_p: Value) -> Next {
    casify_region(cx, Value::expect_fixnum(3), beg, end, region_noncontiguous_p, Value::NIL)
}}

defsubr! { name = "upcase-word", gnu = "casefiddle.c:671", effect = Global,
fn upcase_word(cx, arg: Value) -> Next { casify_word(cx, Value::expect_fixnum(0), arg) }}

defsubr! { name = "downcase-word", gnu = "casefiddle.c:684", effect = Global,
fn downcase_word(cx, arg: Value) -> Next { casify_word(cx, Value::expect_fixnum(1), arg) }}

defsubr! { name = "capitalize-word", gnu = "casefiddle.c:696", effect = Global,
fn capitalize_word(cx, arg: Value) -> Next { casify_word(cx, Value::expect_fixnum(2), arg) }}

#[cfg(test)]
mod tests {
    use super::{Fault, Leaf, Next, Step, Value};
    use crate::Vm;

    fn check(source: &str, expected: &str) {
        let mut vm = Vm::new();
        let value = vm.eval_source_raw(source).unwrap();
        assert_eq!(vm.display(value).unwrap(), expected, "{source}");
    }

    #[test]
    fn native_case_callable_unicode() {
        check(
            "(list (fboundp 'upcase) (functionp #'downcase) (funcall #'upcase \"aßﬃ Ελληνικά русский ქართული 𐐨 中🙂\") (funcall #'downcase \"İ ΟΣ ΟΣΑ РУССКИЙ 𐐀 中🙂\"))",
            "(t t \"ASSFFI ΕΛΛΗΝΙΚΆ РУССКИЙ ᲥᲐᲠᲗᲣᲚᲘ 𐐀 中🙂\" \"i̇ ος οσα русский 𐐨 中🙂\")",
        );
        check(
            "(list (upcase 223) (downcase 304) (upcase 64259) (downcase 931) (upcase 66600) (upcase 20013) (upcase 55296) (downcase 4194303))",
            "(223 105 64259 963 66560 20013 55296 4194303)",
        );
    }

    #[test]
    fn native_case_context_and_no_normalization() {
        check(
            "(list (downcase \"AΣ́ AΣ́A AΣ' AΣ'A\") (upcase \"e\u{301} é\") (downcase \"ẞ\"))",
            "(\"aσ́ aσ́a aς' aς'a\" \"E\u{301} É\" \"ß\")",
        );
    }

    #[test]
    fn native_case_input_errors_and_modifiers() {
        check(
            "(list (upcase 134217825) (downcase 134217793) (upcase 4194304) (upcase 1152921504606846975))",
            "(134217793 134217825 4194304 1152921504606846975)",
        );
        check(
            "(list (condition-case e (upcase -1) (wrong-type-argument e)) (condition-case e (downcase nil) (wrong-type-argument e)) (condition-case e (upcase 1.5) (wrong-type-argument e)) (condition-case e (upcase []) (wrong-type-argument e)))",
            "((wrong-type-argument char-or-string-p -1) (wrong-type-argument char-or-string-p nil) (wrong-type-argument char-or-string-p 1.5) (wrong-type-argument char-or-string-p []))",
        );
    }

    #[test]
    fn native_case_buffer_overrides_and_identity() {
        // Special casing precedes the case table, as in GNU. `A', which the
        // table has no entry for, stays itself, as GNU's "Aς".
        check(
            "(let ((d (make-char-table 'case-table)) (u (make-char-table 'case-table))) (aset d 931 120) (aset u 223 223) (aset u 233 81) (set-char-table-extra-slot d 0 u) (set-char-table-extra-slot d 1 (make-char-table 'case-table)) (set-case-table d) (list (upcase 223) (upcase \"ßéﬃ\") (downcase \"AΣ\") (with-temp-buffer (upcase \"ßé\"))))",
            "(223 \"SSQFFI\" \"Aς\" \"SSÉ\")",
        );
        check(
            "(let ((d (copy-sequence (standard-case-table)))) (aset d 304 304) (set-case-table d) (list (downcase 304) (downcase \"İA\")))",
            "(304 \"i̇a\")",
        );
    }

    #[test]
    fn native_case_fallback_stays_with_each_startup_table() {
        check(
            "(let ((d (current-case-table)))
               (aset d ?A ?x)
               (set-standard-case-table (copy-sequence d))
               (list (downcase ?A) (downcase ?É)
                     (with-temp-buffer (list (downcase ?A) (downcase ?É) (upcase ?é)))))",
            "(120 233 (120 201 201))",
        );
    }

    #[test]
    fn native_case_property_conventions() {
        check(
            "(let ((s (propertize (string-to-multibyte \"ßa\") 'p (list 4)))) (list (upcase s) (text-properties-at 0 s) (text-properties-at 0 (upcase s))))",
            "(\"SSA\" (p (4)) nil)",
        );
        check(
            "(let* ((p (list 4)) (s (propertize (unibyte-string 97 255) 'p p)) (u (upcase s))) (list (multibyte-string-p u) (aref u 0) (aref u 1) (eq p (get-text-property 1 'p u)) (eq s u) (aref s 0)))",
            "(nil 65 255 t nil 97)",
        );
    }

    #[test]
    fn native_case_raw_override_is_not_latin1() {
        check(
            "(let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 233 201) (list (upcase 233) (append (upcase (unibyte-string 233)) nil) (with-temp-buffer (set-buffer-multibyte nil) (upcase 233))))",
            "(201 (233) 233)",
        );
        check(
            "(let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 4194281 4194249) (list (append (upcase (unibyte-string 233)) nil) (with-temp-buffer (set-buffer-multibyte nil) (upcase 233)) (upcase 233)))",
            "((201) 201 201)",
        );
    }

    #[test]
    fn native_case_parent_default_and_empty() {
        check(
            "(let* ((p (make-char-table 'case-table)) (d (make-char-table 'case-table))) (aset p 931 931) (set-char-table-parent d p) (set-case-table d) (list (downcase 931) (downcase \"AΣ\") (downcase \"İ\")))",
            "(931 \"AΣ\" \"i̇\")",
        );
        check(
            "(let ((s (string))) (list (eq s (upcase s)) (condition-case e (upcase) (wrong-number-of-arguments (car e))) (condition-case e (downcase 1 2) (wrong-number-of-arguments (car e)))))",
            "(t wrong-number-of-arguments wrong-number-of-arguments)",
        );
    }

    #[test]
    fn native_case_survives_moving_gc() {
        let mut vm = Vm::new();
        vm.set_gc_moving(true);
        vm.eval_source_raw("(setq waste (make-string 1000 97)) (setq waste nil) (setq saved-prop (list 8)) (setq saved-case-string (propertize (unibyte-string 97 233) 'p saved-prop)) (let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 223 223)) (setq saved-case-result (upcase saved-case-string))").unwrap();
        let before = *vm.standard_cases.roots();
        vm.collect(&mut []);
        assert_ne!(
            before, *vm.standard_cases.roots(),
            "the collection must actually move the case roots"
        );
        let got = vm.eval_source_raw("(list (upcase \"ßé\") (append (upcase saved-case-string) nil) (eq saved-prop (get-text-property 0 'p saved-case-result)) (eq saved-prop (get-text-property 1 'p (upcase saved-case-string))))").unwrap();
        assert_eq!(vm.display(got).unwrap(), "(\"SSÉ\" (65 233) t t)");
    }

    #[test]
    fn native_case_raw_bytes_and_extended_codes() {
        check(
            "(let ((u (upcase (unibyte-string 97 223 233 255)))) (list (multibyte-string-p u) (append u nil)))",
            "(nil (65 223 233 255))",
        );
        check(
            "(let ((s (string 65 4194176 931 55296 233 2097152))) (append (downcase s) nil))",
            "(97 4194176 963 55296 233 2097152)",
        );
        check(
            "(with-temp-buffer (set-buffer-multibyte nil) (list (upcase 233) (downcase 201) (upcase \"éß\")))",
            "(233 201 \"ÉSS\")",
        );
        check(
            "(let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 97 1000) (append (upcase (unibyte-string 97)) nil))",
            "(65)",
        );
        check(
            "(let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 97 'bad) (upcase \"a\"))",
            "\"a\"",
        );
        check(
            "(let ((u (char-table-extra-slot (current-case-table) 0))) (aset u 97 4194304) (condition-case e (upcase \"a\") (wrong-type-argument e)))",
            "(wrong-type-argument characterp 4194304)",
        );
    }

    const REGION_EDITS: &str =
            "(list
               ;; Multibyte expansion: props, markers, point, undo records
               (with-temp-buffer
                 (setq buffer-undo-list nil)
                 (insert (propertize \"a\" 'p 1) (propertize \"ß\" 'p 2) (propertize \"İ\" 'p 3) (propertize \"ı\" 'p 4) (propertize \"ﬁ\" 'p 5))
                 (let ((m1 (copy-marker 2 nil))
                       (m2 (copy-marker 3 nil))
                       (m3 (copy-marker 5 t)))
                   (goto-char 3)
                   (setq buffer-undo-list nil)
                   (upcase-region 1 6)
                   (list (buffer-string) (point)
                         (marker-position m1) (marker-position m2) (marker-position m3)
                         (get-text-property 1 'p) (get-text-property 2 'p)
                         (get-text-property 3 'p) (get-text-property 5 'p)
                         (get-text-property 6 'p) (get-text-property 7 'p)
                         (car buffer-undo-list) (car (cdr buffer-undo-list)))))
               ;; Overlays spanning expanding chars
               (with-temp-buffer
                 (insert \"aßb\")
                 (let ((ov (make-overlay 2 3)))
                   (upcase-region 1 4)
                   (list (buffer-string) (overlay-start ov) (overlay-end ov))))
               ;; Narrowed buffer
               (with-temp-buffer
                 (insert \"xxaßbyy\")
                 (narrow-to-region 3 6)
                 (upcase-region (point-min) (point-max))
                 (let ((narrowed (list (point-min) (point-max) (buffer-string))))
                   (widen)
                   (list narrowed (buffer-string))))
               ;; Unibyte buffer batched overwrite + undo record
               (with-temp-buffer
                 (set-buffer-multibyte nil)
                 (insert \"abc 123 def\")
                 (setq buffer-undo-list nil)
                 (upcase-region 1 12)
                 (let ((up (buffer-string))
                       (u1 (car buffer-undo-list))
                       (u2 (car (cdr buffer-undo-list))))
                   (capitalize-region 1 12)
                   (list up (buffer-string) u1 u2))))";

    #[test]
    fn batched_casing_markers_props_overlays_indirect_narrow_unibyte_and_undo() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let got = vm.eval_source_raw(REGION_EDITS).unwrap();
        assert_eq!(
            vm.display(got).unwrap(),
            "((\"ASSİIFI\" 4 2 4 6 1 2 2 4 5 5 (1 . 8) (\"aßİıﬁ\" . 1)) (\"ASSB\" 2 4) ((3 7 \"ASSB\") \"xxASSByy\") (\"ABC 123 DEF\" \"Abc 123 Def\" (1 . 12) (\"abc 123 def\" . -1)))"
        );
    }

    fn check_indirect_casing(vm: &mut Vm) {
        let got = vm.eval_source_raw(
            "(let* ((b1 (get-buffer-create \"case-base\"))
                    (b2 (make-indirect-buffer b1 \"case-ind\")))
               (with-current-buffer b1
                 (erase-buffer)
                 (insert \"aßbİc\")
                 (goto-char 4))
               (with-current-buffer b2
                 (goto-char 4)
                 (upcase-region 1 6)
                 (list (buffer-string) (point)
                       (with-current-buffer b1 (list (buffer-string) (point))))))",
        ).unwrap();
        assert_eq!(vm.display(got).unwrap(), "(\"ASSBİC\" 5 (\"ASSBİC\" 5))");
    }

    fn prepare_case_quit(vm: &mut Vm) {
        vm.eval_source_raw(
            "(let* ((b1 (get-buffer-create \"case-quit\"))
                    (b2 (make-indirect-buffer b1 \"case-quit-ind\")))
               (set-buffer b1)
               (erase-buffer)
               (insert \"a\")
               (setq after-change-functions (list (lambda (_ _ _) nil)))
               (upcase-region 1 2)
               (erase-buffer)
               (insert (make-string 600 ?ß))
               (make-overlay 1 10)
               (setq case-quit-log nil)
               (setq after-change-functions
                     (list (lambda (b e l) (setq case-quit-log (cons (list b e l) case-quit-log)))))
               (setq buffer-undo-list nil))",
        ).unwrap();
    }

    fn prepare_case_throw(vm: &mut Vm) {
        vm.eval_source_raw(
            "(progn
               (set-buffer \"case-quit\")
               (erase-buffer)
               (insert (make-string 600 ?ß))
               (make-overlay 1 10)
               (setq case-quit-log nil)
               (setq after-change-functions
                     (list (lambda (b e l) (setq case-quit-log (cons (list b e l) case-quit-log)))))
               (setq throw-on-input t))",
        ).unwrap();
    }

    // Resume the production primitive through the real after-change hook.
    fn interrupt_case(
        vm: &mut Vm,
        signal: &crate::QuitSignal,
        entry: fn(&mut Leaf<'_>, &[Value]) -> Next,
    ) -> Next {
        let args = [Value::expect_fixnum(1), Value::expect_fixnum(601)];
        assert!(signal.interrupt());
        let Ok(Step::Call { f, args: hook_args, then, saved }) = entry(&mut Leaf::new(vm), &args) else {
            panic!("expected romacs--after-change Step::Call on interrupted casing");
        };
        assert!(vm.mutator.propagated_escape.is_none());
        let list = hook_args.iter().rev().fold(Value::NIL, |tail, &v| Leaf::new(vm).cons(v, tail));
        let function = vm.slot("case-quit--f");
        let arguments = vm.slot("case-quit--a");
        vm.assign_variable(function, f).unwrap();
        vm.assign_variable(arguments, list).unwrap();
        let hook_res = vm.eval_source_raw("(apply case-quit--f case-quit--a)").unwrap();
        then(&mut Leaf::new(vm), hook_res, &saved)
    }

    #[test]
    fn batched_casing_indirect_buffer_and_quit_safety() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        check_indirect_casing(&mut vm);
        prepare_case_quit(&mut vm);
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        let subr = vm.eval_source_raw("(symbol-function 'upcase-region)").unwrap();
        let desc = crate::prim::generated(subr).expect("upcase-region primitive");
        let crate::prim::Body::Call(entry) = desc.body else { panic!("expected Call body") };
        let resumed = interrupt_case(&mut vm, &signal, entry);
        assert!(matches!(resumed, Err(Fault::Signal(sym, _)) if sym == vm.intern("quit")));
        let after = vm.eval_source_raw(
            "(list (buffer-size) (car buffer-undo-list) case-quit-log
                   (with-current-buffer \"case-quit-ind\" (buffer-size)))",
        ).unwrap();
        assert_eq!(vm.display(after).unwrap(), "(856 (1 . 857) ((1 513 256)) 856)");

        prepare_case_throw(&mut vm);
        let resumed = interrupt_case(&mut vm, &signal, entry);
        assert!(matches!(resumed, Err(Fault::Escape)));
        assert!(matches!(
            vm.mutator.propagated_escape.take(),
            Some(crate::threaded::Escape::Throw(tag, val)) if tag == Value::TRUE && val == Value::TRUE
        ));
        let log = vm.eval_source_raw("(prog1 case-quit-log (setq throw-on-input nil))").unwrap();
        assert_eq!(vm.display(log).unwrap(), "((1 513 256))");
    }
}
