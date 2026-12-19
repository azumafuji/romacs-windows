//! What a search or a syntax scan does at every call besides reading its
//! text, counted: after its first call in a buffer it looks nothing up by
//! name, reads no variable through its binding tables, converts no position
//! Lisp does not get, copies no string and reads no syntax-table entry twice.
use crate::{Vm, data::Object};

#[test]
fn entry_barrier_regexp_reads_stay_clean_after_edits_and_narrowing() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(insert \"aéza\") (goto-char 3) (insert \"b\") (narrow-to-region 2 5) (goto-char 2)").unwrap();
    vm.check_buffer_entry_store(false, |vm, _index| {
        let before = crate::text::copied_bytes();
        let v1 = vm.eval_source_raw("(looking-at \"ébz\")").unwrap();
        let v2 = vm.eval_source_raw("(re-search-forward \"missing\" nil t)").unwrap();
        let v3 = vm.eval_source_raw("(re-search-backward \"missing\" nil t)").unwrap();
        assert_eq!(vm.display(v1).unwrap(), "t");
        assert_eq!(vm.display(v2).unwrap(), "nil");
        assert_eq!(vm.display(v3).unwrap(), "nil");
        assert!(crate::text::copied_bytes() - before <= 32);
    });
}

#[test]
fn entry_barrier_regexp_unibyte_reads_stay_clean() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(set-buffer-multibyte nil) (insert \"abcdef\") (narrow-to-region 2 5) (goto-char 2)").unwrap();
    vm.check_buffer_entry_store(false, |vm, index| {
        assert!(matches!(vm.objects[index], Object::ByteBuffer(_)));
        let before = crate::text::copied_bytes();
        let v = vm.eval_source_raw("(looking-at \"bcd\")").unwrap();
        assert_eq!(vm.display(v).unwrap(), "t");
        assert_eq!(crate::text::copied_bytes() - before, 0);
    });
}

#[test]
fn negative_match_end_stays_signed_after_extracting_a_multibyte_slice() -> crate::Result<()> {
    let mut vm = Vm::new();
    let slice = vm.eval_source_raw(r#"(progn (set-match-data '(1 -1)) (match-string 0 "xβy"))"#)?;
    assert_eq!(vm.display(slice)?, r#""β""#);
    let raw = vm.eval_source_raw("(list (match-data t) (match-end 0))")?;
    assert_eq!(vm.display(raw)?, "((1 -1) -1)");
    vm.mutator.regexp.translate(2);
    let positions = vm.eval_source_raw("(match-data t)")?;
    assert_eq!(vm.display(positions)?, "(3 1)");
    Ok(())
}

/// Failed repeats publish the last success. NOERROR controls point, and
/// a negative repeat reverses the search before clipping its bound.
#[test]
fn narrowed_repeats_keep_the_last_match_even_when_the_count_fails() -> crate::Result<()> {
    let mut vm = Vm::new();
    let result = vm.eval_source_raw(r#"(progn
      (insert "xéλ-éλy") (narrow-to-region 2 7) (goto-char 2)
      (list (re-search-forward "é\\(λ\\)\\(x\\)?" 100 t 3)
            (point) (match-beginning 0) (match-end 1) (match-end 2)
            (re-search-forward "é" nil 'move 3) (point)
            (re-search-forward "é\\(λ\\)" -9 nil -2) (point) (match-string 1)
            (looking-at "é" t) (match-string 1)))"#)?;
    assert_eq!(vm.display(result)?, r#"(nil 2 5 7 nil nil 7 2 2 "λ" t "λ")"#);
    Ok(())
}

#[test]
fn bounds_signal_before_clipping_and_preserve_signed_arguments() -> crate::Result<()> {
    let mut vm = Vm::new();
    let result = vm.eval_source_raw(r#"(progn
      (insert "aβcd") (goto-char 2)
      (let ((m (make-marker)))
        (list (condition-case err (re-search-forward "a" m) (error err))
              (condition-case err (re-search-forward "a" 1 nil 1) (error err))
              (condition-case err (re-search-forward "a" 3 t 0) (error err))
              (condition-case err (string-match "x" "éβ" -3) (error err))
              (progn (set-match-data '(1 -9))
                     (condition-case err (match-string 0 "éβ") (error err))))))"#)?;
    let wrong = r#"(error "Invalid search bound (wrong side of point)")"#;
    assert_eq!(vm.display(result)?, format!(
        r#"((error "Marker does not point anywhere") {wrong} {wrong} (args-out-of-range "éβ" -3) (args-out-of-range "éβ" 1 -9))"#
    ));
    Ok(())
}

#[test]
fn set_match_data_checks_the_entire_list_before_reseating() -> crate::Result<()> {
    let mut vm = Vm::new();
    let result = vm.eval_source_raw(r#"(progn
      (insert "aβcd")
      (let* ((m (copy-marker 2)) (n (copy-marker 4)) (l (list m n 1 -1))
             (h (copy-marker 3)) (bad (list h 2)))
        (setcdr (cdr bad) bad)
        (set-match-data l t)
        (list l (marker-position m) (marker-position n)
              (match-beginning 0) (match-end 0) (match-end 1)
              (progn (set-match-data '(1 3)) (match-data))
              (condition-case e (set-match-data (cons h '(4 . 1)) t) (error e))
              (marker-position h)
              (condition-case e (set-match-data bad t) (error (car e)))
              (marker-position h)
              (match-data))))"#)?;
    assert_eq!(vm.display(result)?, "((nil nil 1 -1) nil nil 2 4 -1 (1 3) (wrong-type-argument listp 1) 3 circular-list 3 (1 3))");
    Ok(())
}

fn match_pins(vm: &mut Vm) -> crate::Result<usize> {
    let text = vm.current_text()?;
    Ok(text.markers().between(0, text.len_bytes()).iter()
        .filter(|(id, _, _)| id.origin == crate::match_save::PIN_ORIGIN).count())
}

/// Like saving two `(match-data)` lists and restoring each with RESEAT.
/// Adjacent and nested captures sharing endpoints follow the same edits.
#[test]
fn shared_match_pins_follow_edits_and_restore_out_of_order() -> crate::Result<()> {
    let mut vm = Vm::new();
    vm.eval_source_raw(r#"(insert "aβcd!") (goto-char 1)
        (re-search-forward "\\(a\\)\\(β\\)\\(\\(cd\\)\\)")"#)?;
    let outer = vm.match_data_save(vm.buffer_cell())?;
    let pinned = match_pins(&mut vm)?;
    assert!(pinned < 10, "duplicate endpoints should share pins");

    vm.eval_source_raw("(set-match-data (list 2 2 2 2 (current-buffer)))")?;
    let inner = vm.match_data_save(vm.buffer_cell())?;
    assert_eq!(match_pins(&mut vm)?, pinned + 1);
    vm.eval_source_raw(r#"(goto-char 2) (insert-before-markers "X") (goto-char 1) (insert "é")"#)?;

    vm.match_data_restore(outer, vm.buffer_cell())?;
    let restored = vm.eval_source_raw("(list (match-beginning 0) (match-end 0) (match-beginning 1) (match-end 1)
        (match-beginning 2) (match-end 2) (match-beginning 3) (match-end 3) (match-beginning 4) (match-end 4))")?;
    assert_eq!(vm.display(restored)?, "(1 7 1 4 4 5 5 7 5 7)");
    assert_eq!(match_pins(&mut vm)?, 1);

    vm.match_data_restore(inner, vm.buffer_cell())?;
    let restored = vm.eval_source_raw("(list (match-beginning 0) (match-end 0) (match-beginning 1) (match-end 1))")?;
    assert_eq!(vm.display(restored)?, "(4 4 4 4)");
    assert_eq!(match_pins(&mut vm)?, 0);
    Ok(())
}

/// A long chain of adjacent groups has one more endpoint than groups.
/// `buffer-swap-text` moves the entire chain into the other buffer.
#[test]
fn shared_match_pins_follow_their_text_across_a_buffer_swap() -> crate::Result<()> {
    let mut vm = Vm::new();
    vm.eval_source_raw("(insert (make-string 4096 ?a))
        (let ((i 4096) (spans (list (current-buffer))))
          (while (> i 0) (setq spans (cons i (cons (1+ i) spans)) i (1- i)))
          (set-match-data spans))")?;
    let saved = vm.match_data_save(vm.buffer_cell())?;
    assert_eq!(match_pins(&mut vm)?, 4097);
    vm.eval_source_raw(r#"(let ((original (current-buffer)) (other (get-buffer-create "other")))
        (buffer-swap-text other)
        (set-buffer other) (goto-char 2049) (insert-before-markers "X")
        (set-buffer original))"#)?;
    vm.match_data_restore(saved, vm.buffer_cell())?;
    let restored = vm.eval_source_raw(r#"(list (eq (nth 8192 (match-data t)) (get-buffer "other"))
        (match-beginning 0) (match-end 2047) (match-beginning 2048) (match-end 4095))"#)?;
    assert_eq!(vm.display(restored)?, "(t 1 2050 2050 4098)");
    vm.eval_source_raw(r#"(set-buffer "other")"#)?;
    assert_eq!(match_pins(&mut vm)?, 0);
    Ok(())
}

#[test]
fn looking_at_fastmap_rejection_builds_no_search_view() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(insert \"hello world\") (goto-char 1)").unwrap();
    let before = crate::text::copied_bytes();
    let v = vm.eval_source_raw("(looking-at \"Content-[Tt]ype:[ \\t]*text/enriched\")").unwrap();
    assert_eq!(vm.display(v).unwrap(), "nil");
    assert_eq!(crate::text::copied_bytes() - before, 0);
}

/// What the calls of one form cost.
#[derive(Debug, PartialEq, Eq, Default)]
struct Work {
    /// Symbols a primitive found by name.
    names: usize,
    /// Variables read through `Vm::variable_value`.
    variables: usize,
    /// Buffer positions converted between bytes and characters.
    converted: usize,
    /// Strings copied to be read.
    copied: usize,
    /// Syntax-table entries read from a table's nodes or rows, not from
    /// its flat view (`char_table::flat`) kept between calls.
    table_reads: usize,
}

fn work() -> Work {
    let [single, rows] = crate::char_table::reads();
    Work {
        names: crate::prim::name_lookups(),
        variables: crate::variable_runtime::variable_reads(),
        converted: super::CONVERTED.with(std::cell::Cell::get),
        copied: super::COPIED.with(std::cell::Cell::get),
        table_reads: single + rows,
    }
}

/// A multibyte buffer of code as a major mode leaves it: its own syntax
/// table, the parsing variables buffer-local, `syntax-table` properties
/// honoured and propertized to the end.
fn code_buffer() -> Vm {
    let mut vm = Vm::new();
    vm.eval_source_raw(
        r#"(progn
             (set-buffer (get-buffer-create "entry"))
             (let ((i 0)) (while (< i 50) (insert "  (defun exämple (arg)) ;; comment here\n") (setq i (1+ i))))
             (let ((table (make-char-table 'syntax-table)))
               (set-char-table-parent table (standard-syntax-table))
               (modify-syntax-entry ?\; "<" table) (modify-syntax-entry ?\n ">" table)
               (set-syntax-table table))
             (make-local-variable 'parse-sexp-ignore-comments) (setq parse-sexp-ignore-comments t)
             (make-local-variable 'parse-sexp-lookup-properties) (setq parse-sexp-lookup-properties t)
             (make-local-variable 'case-fold-search) (setq case-fold-search nil)
             (put-text-property 3 4 'syntax-table '(4 . 41))
             (setq syntax-propertize--done most-positive-fixnum)
             (goto-char 10))"#,
    )
    .unwrap();
    vm
}

/// The value and the work of a hundred evaluations of BODY, after a
/// hundred that warm it.
fn repeated(vm: &mut Vm, body: &str) -> (String, Work) {
    let source = format!("(let ((i 0) (r nil)) (while (< i 100) (setq r {body}) (setq i (1+ i))) r)");
    let function = vm.compile_source(&source).unwrap();
    vm.execute(function).unwrap();
    let before = work();
    let value = vm.execute(function).unwrap();
    let after = work();
    let value = value.display().unwrap();
    let spent = Work {
        names: after.names - before.names,
        variables: after.variables - before.variables,
        converted: after.converted - before.converted,
        copied: after.copied - before.copied,
        table_reads: after.table_reads - before.table_reads,
    };
    (value, spent)
}

/// What a hundred calls may pay together: less than one each.
const ONCE: usize = 8;

#[test]
fn a_failed_looking_at_converts_no_position_and_reads_no_binding_table() {
    let mut vm = code_buffer();
    let (value, spent) = repeated(&mut vm, r#"(looking-at "[ \t]*(def")"#);
    assert_eq!(value, "nil");
    assert!(spent.variables <= ONCE && spent.names <= ONCE, "{spent:?}");
    assert_eq!((spent.converted, spent.copied), (0, 0), "{spent:?}");
}

#[test]
fn a_search_converts_only_the_positions_lisp_gets() {
    let mut vm = code_buffer();
    // Point's position, and the two ends of the match.
    let (value, spent) = repeated(&mut vm, r#"(progn (goto-char 10) (re-search-forward "ex\\(ä\\)mple" nil t))"#);
    assert_eq!(value, "17");
    assert!(spent.variables <= ONCE && spent.names <= ONCE, "{spent:?}");
    assert!(spent.converted <= 4 * 100 && spent.copied == 0, "{spent:?}");
    let groups = vm.eval_source_raw("(list (match-beginning 0) (match-end 0) (match-beginning 1) (match-end 1) (point))").unwrap();
    assert_eq!(vm.display(groups).unwrap(), "(10 17 12 13 17)");
    // A bound is a position Lisp gave: it and point are converted.
    let (value, spent) = repeated(&mut vm, r#"(progn (goto-char 10) (re-search-forward "zz" 30 'move) (point))"#);
    assert_eq!(value, "30");
    assert!(spent.converted <= 2 * 100, "{spent:?}");
}

/// A match's registers become positions from one conversion: the others
/// count the characters from it, across the multibyte ones too.
#[test]
fn a_match_converts_one_position_for_its_registers() {
    let mut vm = code_buffer();
    let (value, spent) = repeated(&mut vm, r#"(progn (goto-char 3) (looking-at "(def\\(un\\) \\(ex\\(ä\\)mple\\)"))"#);
    assert_eq!(value, "t");
    assert!(spent.converted <= 100, "{spent:?}");
    let groups = vm.eval_source_raw("(list (match-beginning 0) (match-end 0) (match-beginning 1) (match-end 1) (match-beginning 2) (match-end 2) (match-beginning 3) (match-end 3))").unwrap();
    assert_eq!(vm.display(groups).unwrap(), "(3 17 7 9 10 17 12 13)");
}

#[test]
fn string_match_reads_its_subject_where_it_lies() {
    let mut vm = code_buffer();
    let (value, spent) = repeated(&mut vm, r#"(string-match "b+\\(ä\\)" "aäbbäcc")"#);
    assert_eq!(value, "2");
    assert!(spent.variables <= ONCE && spent.names <= ONCE, "{spent:?}");
    assert_eq!((spent.converted, spent.copied), (0, 0), "{spent:?}");
    let groups = vm.eval_source_raw("(list (match-beginning 0) (match-end 0) (match-beginning 1) (match-end 1))").unwrap();
    assert_eq!(vm.display(groups).unwrap(), "(2 5 4 5)");
}

#[test]
fn a_scan_reads_its_variables_and_its_table_once() {
    let mut vm = code_buffer();
    for (body, expected) in [
        ("(progn (goto-char 24) (forward-comment 1) (point))", "41"),
        // Past no character beyond ASCII: a table has those read from it.
        ("(scan-sexps 18 1)", "23"),
        ("(scan-lists 18 1 0)", "23"),
        (r#"(progn (goto-char 24) (skip-syntax-forward "^w") (point))"#, "28"),
        ("(progn (goto-char 12) (backward-prefix-chars) (point))", "12"),
        ("(nth 0 (parse-partial-sexp 1 12))", "1"),
    ] {
        let (value, spent) = repeated(&mut vm, body);
        assert_eq!(value, expected, "{body}");
        assert!(spent.variables <= ONCE && spent.names <= ONCE, "{body}: {spent:?}");
        assert!(spent.table_reads <= ONCE, "{body}: {spent:?}");
    }
}

/// The places hold for a buffer and the bindings it has: another buffer,
/// a new local binding, a killed one, a `let`, a default and a
/// collection each read as pinned GNU reads them.
#[test]
fn a_search_follows_its_variables() {
    let mut vm = code_buffer();
    let steps = |vm: &mut Vm, form: &str, steps: &[(&str, &str)]| {
        let got: Vec<String> = steps.iter().map(|(around, _)| {
            let value = vm.eval_source_raw(&around.replace("FORM", form)).unwrap();
            vm.display(value).unwrap()
        }).collect();
        let expected: Vec<&str> = steps.iter().map(|&(_, expected)| expected).collect();
        assert_eq!(got, expected, "{form}");
    };
    steps(&mut vm, r#"(if (string-match "B" "abc") 'fold 'exact)"#, &[
        ("FORM", "exact"),
        ("(let ((case-fold-search t)) FORM)", "fold"),
        ("FORM", "exact"),
        ("(progn (kill-local-variable 'case-fold-search) FORM)", "fold"),
        ("(progn (make-local-variable 'case-fold-search) (setq case-fold-search nil) FORM)", "exact"),
        ("(let ((here (current-buffer))) (set-buffer (get-buffer-create \"other\")) (prog1 FORM (set-buffer here)))", "fold"),
        ("FORM", "exact"),
        ("(progn (set-default 'case-fold-search nil) (kill-local-variable 'case-fold-search) FORM)", "exact"),
        ("(progn (set-default 'case-fold-search t) FORM)", "fold"),
    ]);
    // The scanning variables: a comment is passed, or its first word is the sexp.
    steps(&mut vm, "(scan-sexps 24 1)", &[
        ("FORM", "64"),
        ("(let ((parse-sexp-ignore-comments nil)) FORM)", "35"),
        ("FORM", "64"),
        ("(progn (kill-local-variable 'parse-sexp-ignore-comments) FORM)", "35"),
        ("(progn (set-default 'parse-sexp-ignore-comments t) FORM)", "64"),
        ("(progn (garbage-collect) FORM)", "64"),
        ("(progn (setq parse-sexp-ignore-comments nil) FORM)", "35"),
    ]);
}

/// A store into a declaration table no buffer owns (print-circle's number
/// table, as faces, coding and json tables are stored) leaves the places
/// standing: only a buffer's locals and a collection move them.
#[test]
fn a_declaration_table_store_keeps_the_places() {
    let mut vm = code_buffer();
    let print = "(let ((print-circle t) (x (list 1))) (prin1-to-string (list x x)))";
    let (_, alone) = repeated(&mut vm, print);
    let (value, both) = repeated(&mut vm, &format!(r#"(progn {print} (string-match "B" "abc"))"#));
    assert_eq!(value, "nil");
    assert!(both.variables - alone.variables <= ONCE, "the search read its variables again: {alone:?} against {both:?}");
}
