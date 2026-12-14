use super::*;
use crate::{Value, data::Object};
include!("oracle_tests.rs");

#[test]
fn reader_string_basic() {
    let mut vm = Vm::new();
    let value = vm
        .eval_source_raw(r#"(read "(a 17 . b) trailing")"#)
        .unwrap();
    assert_eq!(vm.display(value).unwrap(), "(a 17 . b)");
}

#[test]
fn partial_reader_forms_survive_compaction_between_subforms() {
    let mut vm = Vm::new();
    let shown = crate::threaded::toplevel(&mut vm, (), |mut m, gc, ()| {
        let source = r#"("first" ["second" ("third")] '"fourth" . "tail")"#;
        let input = Input::Host { text: source.as_bytes(), byte: 0 };
        let (mut reader, mark) = Reader::begin(&mut m, Some(gc), input, None);
        reader.collect_subforms = true;
        let root = reader.form(0);
        m.leaf((root, mark), |vm, (root, mark)| {
            let shown = root.and_then(|root| vm.display(vm.mutator.external_roots[root]));
            vm.mutator.external_roots.truncate(mark);
            shown
        })
    });
    assert_eq!(
        shown,
        Ok(r#"("first" ["second" ("third")] (quote "fourth") . "tail")"#.to_owned()),
        "partial reader forms must be forwarded"
    );
}

/// SOURCE's value, printed, or the VM's error.
fn evaluated(vm: &mut Vm, source: &str) -> String {
    match vm.eval_source_raw(source) {
        Ok(value) => vm.display(value).unwrap(),
        Err(e) => format!("VM-ERROR {e}"),
    }
}

#[test]
fn property_ranges_use_character_offsets_and_check_types_before_bounds() {
    let mut vm = Vm::new();
    let source = r##"(let ((s (read "#(\"αβγ\" 2 1 (face bold))")))
        (list (text-properties-at 0 s) (text-properties-at 1 s) (text-properties-at 2 s)
              (condition-case e (read "#(\"a\" -1 bad nil)") (error e))
              (condition-case e (read "#(\"a\" 4294967296 0 nil)") (error e))))"##;
    assert_eq!(evaluated(&mut vm, source),
        "(nil (face bold) nil (wrong-type-argument integer-or-marker-p bad) (args-out-of-range 4294967296 0))");
}

#[test]
fn character_modifiers_keep_raw_bytes_distinct_from_unicode() {
    let mut vm = Vm::new();
    let source = r#"(let ((raw "\M-a\377\C- \S-z") (mixed "\M-a\u00E1"))
        (list (multibyte-string-p raw) (aref raw 0) (aref raw 1) (aref raw 2) (aref raw 3)
              (multibyte-string-p mixed) (aref mixed 0) (aref mixed 1)))"#;
    assert_eq!(evaluated(&mut vm, source), "(nil 225 255 0 90 t 4194273 225)");
}

#[test]
fn a_streams_throw_crosses_read() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    assert_eq!(evaluated(&mut vm, "(catch 'out (read (lambda (&optional _) (throw 'out 'thrown))))"), "thrown");
}

/// A stream's signal reaches `read`'s caller as the stream raised it: a
/// handler runs once for it, not again for a signal the reader re-raised.
#[test]
fn a_streams_signal_reaches_its_handler_once() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let ran = evaluated(&mut vm, r#"(let ((ran 0))
        (list (condition-case e
                  (handler-bind-1 (lambda () (read (lambda (&optional _) (error "stream"))))
                                  '(error) (lambda (_) (setq ran (1+ ran))))
                (error e))
              ran))"#);
    assert_eq!(ran, r#"((error "stream") 1)"#);
}

/// A function stream whose every call (each `get` and `unget`) collects
/// and moves every live object (GC stress 1, through the production
/// `read`), under a shared `#1=` list, a property string and a dotted
/// list: what the reader has read so far stays whole.
#[test]
fn partial_forms_survive_a_stream_that_collects() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let before = vm.heap_stats().collections;
    vm.set_gc_stress(1);
    let shown = evaluated(&mut vm, r#"(let* ((s "(#1=(a \"x\") #1# #(\"pro\" 0 1 (face bold)) (b . c))") (i 0)
             (v (read (lambda (&optional c)
                        (if c (setq i (1- i))
                          (if (< i (length s)) (prog1 (aref s i) (setq i (1+ i))) nil))))))
        (list (eq (nth 0 v) (nth 1 v)) (nth 0 v) (get-text-property 0 'face (nth 2 v)) (nth 3 v)))"#);
    vm.set_gc_stress(0);
    assert!(vm.heap_stats().collections > before + 40, "a collection at every stream call");
    assert_eq!(shown, r#"(t (a "x") bold (b . c))"#);
}

/// `char-from-name`, called for a `\N{NAME}` by name, may collect, signal
/// or throw, as a stream may.
#[test]
fn char_from_name_may_collect_signal_or_throw() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    evaluated(&mut vm, r#"(defun char-from-name (name &optional _) (and (equal name "BULLET") 8226))"#);
    vm.set_gc_stress(1);
    let read = evaluated(&mut vm, r#"(read "(\"keep\" ?\\N{BULLET} [x])")"#);
    vm.set_gc_stress(0);
    assert_eq!(read, r#"("keep" 8226 [x])"#);
    evaluated(&mut vm, r#"(defun char-from-name (&rest _) (error "named"))"#);
    assert_eq!(evaluated(&mut vm, r#"(condition-case e (read "?\\N{BULLET}") (error (car (cdr e))))"#), r#""named""#);
    evaluated(&mut vm, r"(defun char-from-name (&rest _) (throw 'name 'thrown))");
    assert_eq!(evaluated(&mut vm, r#"(catch 'name (read "?\\N{BULLET}"))"#), "thrown");
}

#[test]
fn a_long_list_read_quits_between_elements() {
    check_interrupt(&format!("({})", (0..5000).map(|i| i.to_string()).collect::<Vec<_>>().join(" ")));
}

#[test]
fn a_long_record_read_quits_between_fields() {
    check_interrupt(&format!("#s(tag{})", " nil".repeat(2048)));
}

/// Call the reader past the engine's entry poll. Only a poll between
/// elements can quit this read. Under inhibit-quit the press stays pending.
fn check_interrupt(text: &str) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let signal = std::sync::Arc::new(crate::quit::QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    // 0: read whole; 1: quit; 2: another failure.
    let read = |vm: &mut Vm| -> u8 {
        let string = vm.make_lisp_string(text.as_bytes().to_vec(), false);
        let end = vm.str_view(string).unwrap().len();
        vm.mutator.external_roots.push(string);
        let root = vm.mutator.external_roots.len() - 1;
        let outcome = crate::threaded::toplevel(vm, (root, end), |mut m, gc, (root, end)| {
            super::super::read_string(&mut m, Some(gc), (root, 0, end), (), |vm, (), read| match read {
                Ok(Some(_)) => 0,
                Err((_, Some((condition, _)))) if condition == vm.intern("quit") => 1,
                _ => 2,
            })
        });
        vm.mutator.external_roots.truncate(root);
        outcome
    };
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    assert_eq!(read(&mut vm), 1, "the read did not quit between elements");
    vm.mutator.quit_unwinding = false;
    vm.mutator.propagated_escape = None;
    vm.eval_source_raw("(setq inhibit-quit t)").unwrap();
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    assert_eq!(read(&mut vm), 0, "under inhibit-quit the read ends");
    assert!(signal.due(), "inhibit-quit holds the press");
}

/// A read without the permission (`Vm::read_string_unlent`) calls no
/// Lisp: it refuses a `\N{NAME}` by name, and still reads `\N{U+XXXX}`.
#[test]
fn a_read_without_the_permission_calls_no_lisp() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    evaluated(&mut vm, r#"(defun char-from-name (&rest _) (error "called"))"#);
    for (text, read) in [(r"?\N{BULLET}", "refused"), (r"?\N{U+2022}", "8226")] {
        let string = vm.make_lisp_string(text.as_bytes().to_vec(), true);
        let end = vm.str_view(string).unwrap().len();
        let got = match vm.read_string_unlent(string, 0, end) {
            Ok(Some((value, ..))) => vm.display(value).unwrap(),
            Ok(None) => "nothing".into(),
            Err((message, _)) if message.contains("calls no Lisp") => "refused".into(),
            Err((message, _)) => message,
        };
        assert_eq!(got, read, "{text}");
    }
}

/// Every Lisp half a leaf primitive installs (`lisp/vm/`) reads without
/// the permission, as its primitive reads it at its first call: no
/// `\N{NAME}` by name in them.
#[test]
fn the_leaves_lisp_halves_read_without_lisp() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lisp/vm");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "el")).collect();
    files.sort();
    assert!(files.len() >= 10, "the halves under {}", dir.display());
    let mut vm = Vm::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let string = vm.make_lisp_string(text.into_bytes(), true);
        let end = vm.str_view(string).unwrap().len();
        let mut at = 0;
        let mut forms = 0;
        loop {
            match vm.read_string_unlent(string, at, end) {
                Ok(Some((_, _, read))) => { at += read; forms += 1; }
                Ok(None) => break,
                Err((message, _)) => panic!("{}: form {forms}: {message}", file.display()),
            }
        }
        assert!(forms > 0, "{}", file.display());
    }
}

/// GNU lread.c suspends symbol positioning in both of the inner forms,
/// including a vector inside a record. The enclosing list resumes it.
#[test]
fn nested_sequences_restore_symbol_positions() {
    let source = r#"(let* ((v (read-positioning-symbols "(α #s(tag b [c]) #(\"x\" 0 1 (prop value)) end)"))
                            (r (nth 1 v)) (s (nth 2 v)))
        (list (symbol-with-pos-pos (car v))
              (symbol-with-pos-p (aref r 0))
              (symbol-with-pos-p (aref r 1))
              (symbol-with-pos-p (aref (aref r 2) 0))
              (symbol-with-pos-p (get-text-property 0 'prop s))
              (symbol-with-pos-pos (nth 3 v))))"#;
    let mut vm = Vm::new();
    assert_eq!(evaluated(&mut vm, source), "(1 nil nil nil nil 41)");
}

#[test]
fn record_fields_keep_raw_bytes_and_respect_string_bounds() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let raw = r##"(let* ((s (concat (unibyte-string 255 32) "#s(tag \"" (unibyte-string 128 255) "\") remainder"))
                         (read (read-from-string s 2)) (v (aref (car read) 1)))
                   (list (multibyte-string-p v) (aref v 0) (aref v 1) (cdr read)))"##;
    assert_eq!(evaluated(&mut vm, raw), "(nil 128 255 14)");
    let cut = r#"(let ((s "αβλ #s(tag 1) tail"))
                   (list (cdr (read-from-string s 3 13))
                         (condition-case e (read-from-string s 3 12) (error e))))"#;
    assert_eq!(evaluated(&mut vm, cut), "(13 (end-of-file))");
}

#[test]
fn bad_sequence_openers_report_the_unread_character() {
    let mut vm = Vm::new();
    for prefix in ["#s", "#^", "#^^"] {
        for suffix in ["", "β"] {
            let text = format!("{prefix}{suffix}");
            let source = format!(r#"(condition-case e (read "{text}") (error e))"#);
            assert_eq!(evaluated(&mut vm, &source), format!(r#"(invalid-read-syntax "{text}")"#));
        }
    }
}

#[test]
fn skipped_hashbang_lines_do_not_nest_the_next_form() {
    let mut vm = Vm::new();
    let lines = "#!λ\n".repeat(16_384);
    let source = format!("{lines}42 tail");
    let (value, used) = vm.read_source_raw(&source).unwrap().unwrap();
    assert_eq!(value.integer_value(), Some(42));
    assert_eq!(used, lines.len() + 2);
}

/// A callback sees the consumed position, then moves the source past a
/// word the reader could already have decoded. A marker leaves point alone.
#[test]
fn named_escape_resumes_at_the_position_lisp_left() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let source = r#"(progn
        (defvar seen-before nil)
        (defvar current-marker nil)
        (defun char-from-name (&rest _)
          (if current-marker
              (progn (setq seen-before (marker-position current-marker))
                     (set-marker current-marker (+ seen-before 5)))
            (setq seen-before (point))
            (goto-char (+ seen-before 5)))
          65)
        (with-temp-buffer
          (insert "(α ?\\N{X} skip ok) tail")
          (goto-char 1)
          (let ((buffer-read (list (read (current-buffer)) seen-before (point)))
                (current-marker (copy-marker 1)))
            (goto-char (point-max))
            (list buffer-read (read current-marker) seen-before
                  (marker-position current-marker) (point)))))"#;
    assert_eq!(evaluated(&mut vm, source), "(((α 65 ok) 10 19) (α 65 ok) 10 19 24)");
}
