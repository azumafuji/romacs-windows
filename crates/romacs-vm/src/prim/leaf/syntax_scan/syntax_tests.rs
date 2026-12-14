use crate::{Value, Vm};

#[test]
fn list_summary_stats_report_service_by_run() {
    if !super::record_tests::own_process("tests::list_summary_stats_report_service_by_run") {
        return;
    }
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let result = vm.eval_source_raw(r#"(with-temp-buffer
          (insert (make-string 20000 ?a))
          (goto-char 7)
          (setq indexed (list (scan-sexps 1 (point-max)) (point)))
          (scan-sexps 1 (point-max))
          (scan-sexps (- (point-max) 5) (point-max))
          (let ((saved (syntax-table)))
            (set-syntax-table (copy-syntax-table saved))
            (scan-sexps 1 (point-max))
            (set-syntax-table saved))
          (setq romacs-inhibit-syntax-summaries t)
          (setq plain (list (scan-sexps 1 (point-max)) (point)))
          (setq romacs-inhibit-syntax-summaries nil)
          (let ((parse-sexp-lookup-properties t)
                (syntax-propertize--done 1))
            (fset 'internal--syntax-propertize
                  (lambda (_) (setq syntax-propertize--done most-positive-fixnum)))
            (scan-sexps 1 (point-max)))
          (goto-char 1)
          (delete-char 1)
          (insert ")")
          (goto-char 7)
          (list indexed plain
                (condition-case err (scan-sexps 1 (point-max)) (scan-error err))
                (point)
                (let* ((stats (romacs-syntax-summaries-stats))
                       (declined (plist-get stats :list-declined)))
                  (list (plist-get stats :served) (plist-get stats :list-served)
                        (cdr (assq 'short declined)) (cdr (assq 'inhibited declined))
                        (cdr (assq 'properties declined)) (cdr (assq 'quit declined))
                        (> (cdr (assq 'exact (plist-get stats :folds))) 0)
                        (plist-get stats :context-switches)))))"#).unwrap();
    // Every scan with a count no text can use up goes to the index from
    // the start, as on beta. The first in each context folds nothing
    // (short): it records the leaves it reads. That is the scan, the one
    // in another table, the one whose first run stopped for Lisp before
    // it read anything, and the one an error ends at once (back in the
    // first table, a third switch). The scan repeated after the first is
    // served, folding exact entries. The one from five characters
    // before the end, too short to pay, ends within its first 1,024
    // steps and consults nothing.
    assert_eq!(vm.display(result).unwrap(),
               "((nil 7) (nil 7) (scan-error \"Containing expression ends prematurely\" 1 2) 7 (0 1 4 1 0 0 t 3))");
}

/// A short scan whose first run stops for `internal--syntax-propertize`
/// before it reads a character stays short: its rerun goes on with the
/// steps the first run had left before it would consult the summaries,
/// so it ends having made no leaf and read none for a summary, as the
/// same scan does with no properties honoured (Sol's B4 case).
#[test]
fn an_early_propertize_stop_keeps_a_short_scan_short() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let shape = |lookup: &str| format!(r#"(with-temp-buffer
          (insert "x " (make-string 100000 ?x))
          (set (make-local-variable 'parse-sexp-lookup-properties) {lookup})
          (set (make-local-variable 'syntax-propertize--done) 1)
          (let ((calls nil))
            (fset 'internal--syntax-propertize
                  (lambda (pos) (push pos calls) (setq syntax-propertize--done (point-max))))
            (list (scan-sexps 1 1) (nreverse calls)
                  (plist-get (romacs-syntax-summaries-stats) :leaves)
                  (plist-get (romacs-syntax-summaries-stats) :leaf-scans))))"#);
    let mut shown = |lookup: &str| {
        let result = vm.eval_source_raw(&shape(lookup)).unwrap();
        vm.display(result).unwrap()
    };
    assert_eq!(shown("nil"), "(2 nil 0 0)");
    assert_eq!(shown("t"), "(2 (2) 0 0)");
}

/// A propertize function that narrows below the scan's end: GNU's
/// `parse_sexp_propertize` asks for propertization only short of the live
/// ZV, but checks the call's result against the ZV before it. Pinned
/// GNU (45b0f769) gives these results; Romacs called the function again
/// up to the first run's ZV (50, 53 and 11 calls) and never signalled.
#[test]
fn a_propertize_function_that_narrows_is_held_to_the_live_zv() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let shape = |narrow_from: i64, narrowed_done: &str| format!(r"(with-temp-buffer
      (insert (make-string 100 ?a))
      (set (make-local-variable 'parse-sexp-lookup-properties) t)
      (set (make-local-variable 'syntax-propertize--done) 1)
      (let ((end (point-max)) (calls nil))
        (fset 'internal--syntax-propertize
              (lambda (pos)
                (push pos calls)
                (if (< pos {narrow_from}) (setq syntax-propertize--done (1+ pos))
                  (narrow-to-region (point-min) (- end 10))
                  (setq syntax-propertize--done {narrowed_done}))))
        (list (condition-case err (save-restriction (car (parse-partial-sexp 1 end))) (error err))
              (length calls) (car calls))))");
    let mut shown = |narrow_from: i64, narrowed_done: &str| {
        let result = vm.eval_source_raw(&shape(narrow_from, narrowed_done)).unwrap();
        vm.display(result).unwrap()
    };
    assert_eq!(shown(0, "(1+ pos)"), "(0 45 90)");
    assert_eq!(shown(95, "91"), "((error \"internal--syntax-propertize did not move syntax-propertize--done\") 48 96)");
    assert_eq!(shown(0, "(- end 10)"), "(0 1 2)");
}

/// A served parse of part of a long text cuts and checks the whole
/// text at once, as its cost, so that later parses over the rest find
/// the partition made.
#[test]
fn a_served_parse_cuts_the_whole_text() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let result = vm.eval_source_raw(r#"(with-temp-buffer
          (dotimes (i 2500) (insert (format "(defun f%d (a) \"s(\" (list a 'b))\n" i)))
          (parse-partial-sexp 1 20000)
          (list (plist-get (romacs-syntax-summaries-stats) :served)
                (>= (* 1024 (+ 2 (plist-get (romacs-syntax-summaries-stats) :leaves))) (buffer-size))))"#).unwrap();
    assert_eq!(vm.display(result).unwrap(), "(1 t)");
}

/// A quit pending when the list scan primitive starts stops it before
/// its setup, as GNU's `maybe_quit` does: a cold scan whose setup would
/// stop for `internal--syntax-propertize` quits instead, calls no Lisp
/// and cuts no leaf.
#[test]
fn a_pending_quit_stops_a_list_scan_before_its_setup() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(r#"(progn (set-buffer (get-buffer-create "entry quit"))
          (insert "x " (make-string 100000 ?x))
          (set (make-local-variable 'parse-sexp-lookup-properties) t)
          (set (make-local-variable 'syntax-propertize--done) 1))"#).unwrap();
    let signal = std::sync::Arc::new(crate::QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    let args = [Value::integer(1).unwrap(), Value::integer(1).unwrap(), Value::NIL, Value::NIL, Value::NIL, Value::NIL];
    let outcome = {
        let mut leaf = super::Leaf { vm: &mut vm };
        leaf.quittable(|leaf| leaf.syntax_scan(super::Op::ScanSexps, &args, Value::NIL, Value::NIL))
    };
    assert!(outcome.is_err(), "the scan quits");
    let index = vm.buffer_index().unwrap();
    let leaves = super::buffer_text(&vm.objects[index]).syntax.borrow().leaves();
    assert_eq!(leaves, 0, "no leaf is cut");
}

/// A `debug-on-event` signal pending when a short list scan starts
/// stops it before its setup, as a pending C-g does: the entry's cheap
/// guard sees the signal mailbox too. It raises a real signal, so it
/// runs again in a child of its own.
#[test]
fn a_pending_debug_event_stops_a_list_scan_before_its_setup() {
    const CHILD: &str = "ROMACS_SYNTAX_DEBUG_EVENT_CHILD";
    let own = "prim::leaf::syntax_scan::tests::a_pending_debug_event_stops_a_list_scan_before_its_setup";
    if std::env::var_os(CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", own, "--nocapture"]).env(CHILD, "1").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        return;
    }
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(r#"(progn (set-buffer (get-buffer-create "entry event"))
          (insert "x " (make-string 100000 ?x))
          (set (make-local-variable 'parse-sexp-lookup-properties) t)
          (set (make-local-variable 'syntax-propertize--done) 1)
          (setq debug-on-event 'sigusr1))"#).unwrap();
    crate::host::catch_user_signals().unwrap();
    rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::USR1).unwrap();
    let sigusr1 = 1 << crate::host::USER_SIGNAL_NAMES.iter().position(|&name| name == "sigusr1").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !crate::host::user_signal_waiting(sigusr1) {
        assert!(std::time::Instant::now() < deadline, "the signal reached the mailbox");
        std::thread::yield_now();
    }
    vm.enter_busy();
    let args = [Value::integer(1).unwrap(), Value::integer(1).unwrap(), Value::NIL, Value::NIL, Value::NIL, Value::NIL];
    let outcome = {
        let mut leaf = super::Leaf { vm: &mut vm };
        leaf.quittable(|leaf| leaf.syntax_scan(super::Op::ScanSexps, &args, Value::NIL, Value::NIL))
    };
    assert!(outcome.is_err(), "the scan stops for the event before its setup's stop for Lisp");
}

/// A SIGUSR1 a safepoint saw while `debug-on-event' was nil stays
/// queued, its arrival flag cleared; once `debug-on-event' names it, a
/// short list scan's entry stops for it before its setup, as the full
/// probe would (Sol's r5 case). It raises a real signal, so it runs in
/// a child of its own.
#[test]
fn a_debug_event_queued_across_a_safepoint_stops_a_list_scan_at_entry() {
    const CHILD: &str = "ROMACS_SYNTAX_QUEUED_EVENT_CHILD";
    let own = "prim::leaf::syntax_scan::tests::a_debug_event_queued_across_a_safepoint_stops_a_list_scan_at_entry";
    if std::env::var_os(CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", own, "--nocapture"]).env(CHILD, "1").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        return;
    }
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(r#"(progn (set-buffer (get-buffer-create "queued event"))
          (insert "x " (make-string 100000 ?x))
          (set (make-local-variable 'parse-sexp-lookup-properties) t)
          (set (make-local-variable 'syntax-propertize--done) 1)
          (setq debug-on-event nil))"#).unwrap();
    crate::host::catch_user_signals().unwrap();
    rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::USR1).unwrap();
    let sigusr1 = 1 << crate::host::USER_SIGNAL_NAMES.iter().position(|&name| name == "sigusr1").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !crate::host::user_signal_waiting(sigusr1) {
        assert!(std::time::Instant::now() < deadline, "the signal reached the mailbox");
        std::thread::yield_now();
    }
    assert!(!vm.take_debug_event(), "no event is taken while debug-on-event is nil");
    assert!(crate::host::user_signal_waiting(sigusr1), "the signal stays queued");
    vm.eval_source_raw("(setq debug-on-event 'sigusr1)").unwrap();
    vm.enter_busy();
    let args = [Value::integer(1).unwrap(), Value::integer(1).unwrap(), Value::NIL, Value::NIL, Value::NIL, Value::NIL];
    let outcome = {
        let mut leaf = super::Leaf { vm: &mut vm };
        leaf.quittable(|leaf| leaf.syntax_scan(super::Op::ScanSexps, &args, Value::NIL, Value::NIL))
    };
    assert!(outcome.is_err(), "the scan stops for the queued event before its setup's stop for Lisp");
}

/// A quit pending when a scan whose count no text can use up starts is
/// the indexed path's to answer, which `listing` sent it to: its entry
/// probe stops it and counts the quit decline.
#[test]
fn a_pending_quit_at_an_unbound_scan_counts_its_decline() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(r#"(progn (set-buffer (get-buffer-create "unbound quit")) (insert (make-string 20000 ?a)))"#).unwrap();
    let signal = std::sync::Arc::new(crate::QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    let args = [Value::integer(1).unwrap(), Value::integer(30000).unwrap(), Value::NIL, Value::NIL, Value::NIL, Value::NIL];
    let outcome = {
        let mut leaf = super::Leaf { vm: &mut vm };
        leaf.quittable(|leaf| leaf.syntax_scan(super::Op::ScanSexps, &args, Value::NIL, Value::NIL))
    };
    assert!(outcome.is_err(), "the scan quits");
    let index = vm.buffer_index().unwrap();
    let quits = super::buffer_text(&vm.objects[index]).syntax.borrow().stats.list_declined[super::Decline::Quit as usize];
    assert_eq!(quits, 1, "the indexed entry counted the quit");
}

/// A quit pending when an indexed list scan starts stops it there,
/// through the buffer's own view: the probe is asked at once, not at
/// the end of a countdown, so a warm scan that would fold its whole
/// text folds and reads nothing (GNU's `maybe_quit` before `scan_lists`'
/// setup).
#[test]
fn a_pending_quit_stops_an_indexed_scan_on_entry() {
    use crate::syntax_scan::{self as scan, Halt, Scanner};
    if !super::record_tests::own_process("tests::a_pending_quit_stops_an_indexed_scan_on_entry") {
        return;
    }
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw("(progn (set-buffer (get-buffer-create \"quit\")) (insert \"(\" (make-string 20000 ?x) \")\")
                          (scan-lists 1 1 0) (scan-lists 1 1 0))").unwrap();
    let signal = std::sync::Arc::new(crate::QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    vm.mutator.native_quit = true;
    let index = vm.buffer_index().unwrap();
    let table = vm.buffer_syntax_table(index);
    vm.flatten_table(table);
    let view = super::View::new(&vm, index, table, false, true);
    let super::Body::Multibyte(text, _) = &view.body else { panic!("a multibyte buffer") };
    let context = crate::syntax_index::Context { table: vm.char_table_serial(table), writes: vm.char_table_versions(table), prop_writes: (0, 0),
                                                 escaped_ends: false, properties: false };
    let (begv, zv) = (scan::Text::pos(&view, 1), scan::Text::pos(&view, i64::MAX));
    let mut scanner = Scanner { text: &view, begv, zv, options: scan::Options::default(), ppss: &super::UNANSWERED, defun_start: None, modiff: 0 };
    let before = text.syntax.borrow().stats;
    assert!(before.skipped > 18_000, "the second scan folded: {before:?}");
    let run = text.syntax.borrow_mut().scan_lists(&mut scanner, text.len_chars(), context, None, (1, 1, 0), false);
    assert!(matches!(run, Err(scan::Stopped { halt: Halt::Poll, .. })), "the scan stops on entry");
    let after = text.syntax.borrow().stats;
    assert_eq!((after.folds, after.skipped, after.leaf_scans), (before.folds, before.skipped, before.leaf_scans));
}

#[test]
fn an_interrupted_property_walk_leaves_the_next_scan_to_finish_the_watches() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(r#"(progn (set-buffer (get-buffer-create "property watches"))
        (insert (make-string 5000 ?a))
        (let ((x (cons 0 nil)) (i 1))
          (while (< i 4500)
            (put-text-property i (1+ i) 'syntax-table x)
            (setq i (+ i 2)))))"#).unwrap();
    let index = vm.buffer_index().unwrap();
    let table = vm.buffer_syntax_table(index);
    let options = super::scan::Options { propertize_done: Some(i64::MAX), ..super::scan::Options::default() };
    let args = [Value::integer(1).unwrap(), Value::integer(1).unwrap()];
    let serve = |vm: &mut Vm| super::Leaf { vm }.quittable(|leaf| {
        leaf.lists_served(super::Op::ScanLists, &args, index, table, options)
    });
    let current = |vm: &Vm| {
        let text = super::buffer_text(&vm.objects[index]);
        text.syntax.borrow().watched_prop_gen == text.syntax_unset_cache().1
    };
    let signal = std::sync::Arc::new(crate::QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    assert!(serve(&mut vm).is_err(), "pending quit must interrupt the property walk");
    assert!(!current(&vm), "a partial walk must not publish the generation");
    assert!(matches!(serve(&mut vm), Ok(Some(_))));
    assert!(current(&vm));
}

#[test]
fn a_property_edit_changes_a_warm_unbounded_sexp_scan() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let result = vm.eval_source_raw(r"(with-temp-buffer
      (set (make-local-variable 'parse-sexp-lookup-properties) t)
      (set (make-local-variable 'syntax-propertize--done) most-positive-fixnum)
      (insert (make-string 20000 ?a))
      (scan-sexps (point-min) (point-max))
      (put-text-property 12000 12001 'syntax-table '(5))
      (condition-case err
          (scan-sexps (point-min) (point-max))
        (scan-error err)))").unwrap();
    assert_eq!(vm.display(result).unwrap(),
               "(scan-error \"Containing expression ends prematurely\" 12000 12001)");
}

/// A parse that stops for `internal--syntax-propertize` at every chunk
/// reads each character once, as GNU's one scan does, however many
/// stops it makes: a stop resumes the scan rather than restarting it.
#[test]
fn a_propertized_parse_reads_each_character_once() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let span: usize = 400_000;
    let source = format!(
        "(with-temp-buffer
           (dotimes (_ {lines}) (insert \"(defun f (a) \\\"doc (\\\" (list a ?\\\\( 'b)) ; c\\n\"))
           (set (make-local-variable 'parse-sexp-lookup-properties) t)
           (fset 'internal--syntax-propertize
                 (lambda (pos) (setq syntax-propertize--done (min (point-max) (+ pos 2000)))))
           (setq syntax-propertize--done 1)
           (parse-partial-sexp (point-min) (point-max))
           (- (point-max) (point-min)))",
        lines = span / 45);
    let before = super::READS.with(std::cell::Cell::get);
    let chars = vm.eval_source_raw(&source).unwrap().integer_value().unwrap();
    let reads = super::READS.with(std::cell::Cell::get) - before;
    assert!(chars > 350_000, "{chars}");
    assert!(reads <= 2 * usize::try_from(chars).unwrap(), "{reads} syntax reads for {chars} characters");
}

/// The syntax reads of SOURCE, which evaluates to the characters it scans.
fn reads_per_character(source: &str) -> (usize, usize) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let before = super::READS.with(std::cell::Cell::get);
    let chars = vm.eval_source_raw(source).unwrap().integer_value().unwrap();
    (super::READS.with(std::cell::Cell::get) - before, usize::try_from(chars).unwrap())
}

/// `scan-sexps` over a list that stops for `internal--syntax-propertize`
/// at every chunk reads each character a constant number of times,
/// however many stops it makes: what `electric-pair-mode` asks on every
/// opener typed, after the edit left the rest of the buffer to propertize.
#[test]
fn a_propertized_list_scan_reads_each_character_a_few_times() {
    let source = format!(
        "(with-temp-buffer
           (insert \"(\")
           (dotimes (_ {lines}) (insert \"(defun f (a) \\\"doc (\\\" (list a ?\\\\( 'b)) ; c\\n\"))
           (insert \")\")
           (set (make-local-variable 'parse-sexp-lookup-properties) t)
           (fset 'internal--syntax-propertize
                 (lambda (pos) (setq syntax-propertize--done (min (point-max) (+ pos 2000)))))
           (setq syntax-propertize--done 1)
           (if (eq (scan-sexps (point-min) 1) (point-max)) (- (point-max) (point-min))))",
        lines = 400_000 / 45);
    let (reads, chars) = reads_per_character(&source);
    assert!(chars > 350_000, "{chars}");
    assert!(reads <= 3 * chars, "{reads} syntax reads for {chars} characters");
}

/// So too `forward-comment` over many comments.
#[test]
fn a_propertized_comment_scan_reads_each_character_a_few_times() {
    let source = format!(
        "(with-temp-buffer
           (let ((st (make-char-table 'syntax-table)))
             (set-char-table-parent st (standard-syntax-table))
             (modify-syntax-entry ?\\; \"<\" st) (modify-syntax-entry ?\\n \">\" st) (set-syntax-table st))
           (dotimes (_ {lines}) (insert \"  ;; a comment (with \\\"text\\\" in it)\\n\\n\"))
           (set (make-local-variable 'parse-sexp-lookup-properties) t)
           (fset 'internal--syntax-propertize
                 (lambda (pos) (setq syntax-propertize--done (min (point-max) (+ pos 2000)))))
           (setq syntax-propertize--done 1)
           (goto-char (point-min))
           (forward-comment (buffer-size))
           (if (eobp) (- (point-max) (point-min))))",
        lines = 400_000 / 40);
    let (reads, chars) = reads_per_character(&source);
    assert!(chars > 350_000, "{chars}");
    assert!(reads <= 3 * chars, "{reads} syntax reads for {chars} characters");
}

/// And a backward `scan-lists` that stops for `syntax-ppss` at every
/// comment `back_comment` cannot decode from behind (one line in 200
/// here): what `electric-pair-mode` asks on every closer typed.
#[test]
fn a_backward_list_scan_through_syntax_ppss_reads_each_character_a_few_times() {
    let source = format!(
        "(with-temp-buffer
           (let ((st (make-char-table 'syntax-table)))
             (set-char-table-parent st (standard-syntax-table))
             (modify-syntax-entry ?\\; \"<\" st) (modify-syntax-entry ?\\n \">\" st) (set-syntax-table st))
           (insert \"(\\n\")
           (dotimes (i {lines})
             (insert (if (eq (% i 200) 0) \"(f a \\\"s\\\") ; odd \\\"\\n\" \"(f a \\\"s\\\") ; plain\\n\")))
           (insert \")\")
           (setq parse-sexp-ignore-comments t comment-use-syntax-ppss t stops 0)
           (fset 'syntax-ppss (lambda (pos) (setq stops (1+ stops)) (list 0 nil nil nil t nil 0 nil (- pos 7) nil)))
           (if (and (eq (scan-lists (point-max) -1 0) (point-min)) (> stops 100)) (- (point-max) (point-min))))",
        lines = 400_000 / 18);
    let (reads, chars) = reads_per_character(&source);
    assert!(chars > 350_000, "{chars}");
    assert!(reads <= 12 * chars, "{reads} syntax reads for {chars} characters");
}

/// The body of a comment is passed, not read a character at a time:
/// cc-mode scans the same long comment several times on every key.
/// So too by `forward-comment`, and up to a `syntax-table` property,
/// which is read.
#[test]
fn a_comment_body_is_passed_without_reads() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let setup = "(progn (set-buffer (get-buffer-create \"comment\")) (erase-buffer)
           (let ((st (make-char-table 'syntax-table)))
             (set-char-table-parent st (standard-syntax-table))
             (modify-syntax-entry ?/ \". 14\" st) (modify-syntax-entry ?* \". 23\" st) (set-syntax-table st))
           (insert \"a /* \" (make-string 20000 ?x) \" */ b\")
           (setq syntax-propertize--done most-positive-fixnum))";
    vm.eval_source_raw(setup).unwrap();
    let counted = |vm: &mut Vm, source: &str, expected: &str| {
        let before = (super::READS.with(std::cell::Cell::get), super::PASSED.with(std::cell::Cell::get));
        let value = vm.eval_source_raw(source).unwrap();
        assert_eq!(vm.display(value).unwrap(), expected, "{source}");
        (super::READS.with(std::cell::Cell::get) - before.0, super::PASSED.with(std::cell::Cell::get) - before.1)
    };
    for source in [
        "(nth 4 (parse-partial-sexp 1 (point-max)))",
        "(let ((parse-sexp-lookup-properties t)) (nth 4 (parse-partial-sexp 1 (point-max))))",
        "(let ((s (parse-partial-sexp 1 10))) (parse-partial-sexp 10 (point-max) nil nil s 'syntax-table) (- (point) 20009))",
        "(let ((parse-sexp-lookup-properties t)) (goto-char 3) (forward-comment 1) (- (point) 20009))",
        "(progn (goto-char 3) (forward-comment 1) (- (point) 20009))",
    ] {
        // A parse to a position, not to a stop, may be answered from
        // the text's summaries instead of scanned at all.
        // A summary's scan of each leaf reads a character or so at its
        // ends.
        let scanned = source.starts_with("(let ((s") || source.contains("forward-comment");
        let (reads, passed) = counted(&mut vm, source, if scanned { "0" } else { "nil" });
        let bound = if scanned { 40 } else { 40 + 20_000 / crate::syntax_index::LEAF };
        assert!(reads <= bound && (!scanned || passed >= 19_990), "{source}: {reads} syntax reads, {passed} characters passed");
    }
    // A property in the middle is read; the text around it is passed.
    vm.eval_source_raw("(put-text-property 9000 9001 'syntax-table (string-to-syntax \"w\"))").unwrap();
    let (reads, passed) = counted(&mut vm, "(let ((parse-sexp-lookup-properties t)) (nth 4 (parse-partial-sexp 1 (point-max))))", "nil");
    assert!(reads <= 40 + 20_000 / crate::syntax_index::LEAF, "{reads} syntax reads, {passed} characters passed");
    let (reads, passed) = counted(&mut vm, "(let ((parse-sexp-lookup-properties t)) (goto-char 3) (forward-comment 1) (- (point) 20009))", "0");
    assert!(reads <= 40 && passed >= 19_980, "{reads} syntax reads, {passed} characters passed");
}
