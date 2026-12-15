//! Allocation and exhaustion in the same live zygote.
use super::{Vm, eval, exhausted, numbers};

pub(super) fn collections(vm: &mut Vm) {
    let job = |count: u32, keep: bool| format!(
        "(condition-case e
           (isolate-await
            (isolate-spawn '(lambda ()
                              (let ((i 0) kept)
                                (while (< i {count}) {action} (setq i (1+ i)))
                                (list 'done gcs-done)))) 30)
           (error (list (car e) (cdr e) (error-message-string e))))",
        action = if keep { "(setq kept (cons i kept))" } else { "(cons i i)" });
    // Garbage within the budget: no collection at all, where the default
    // pacing would run many on a heap this small.
    assert_eq!(eval(vm, &job(500_000, false)), "(done 0)");
    // Garbage past it: collected, and the job goes on.
    let out = eval(vm, &job(3_000_000, false));
    let collections: i64 = numbers(&out)[0];
    assert!(out.starts_with("(done ") && (1..=4).contains(&collections), "{out}");
    // Growth that survives past the budget is memory exhaustion in the job.
    let out = eval(vm, &job(3_000_000, true));
    assert!(exhausted(&out), "{out}");
    // Payload counts as much as objects: strings and vectors that survive
    // collections exhaust the budget too, across several of them.
    for item in ["(make-string 1000000 ?x)", "(make-vector 100000 0)", "(make-bool-vector 8000000 nil)"] {
        let out = eval(vm, &format!("(condition-case e
                                            (isolate-await (isolate-spawn '(lambda ()
                                                                             (let ((i 0) kept)
                                                                               (while (< i 100) (setq kept (cons {item} kept)) (setq i (1+ i)))
                                                                               'survived))) 30)
                                            (error (list (car e) (cdr e) (error-message-string e))))"));
        assert!(exhausted(&out), "{item}: {out}");
    }
}

pub(super) fn protected_growth(vm: &mut Vm) {
    // The same inside protected bodies, whose normal end enters a cleanup:
    // wherever the collection runs that finds the excess, the child ends.
    let out = eval(vm, "(condition-case e
                               (isolate-await (isolate-spawn '(lambda ()
                                                                (let ((i 0) (cleaned 0) kept)
                                                                  (while (< i 100)
                                                                    (unwind-protect (setq kept (cons (make-string 1000000 ?x) kept))
                                                                      (setq cleaned (1+ cleaned)))
                                                                    (setq i (1+ i)))
                                                                  'survived))) 30)
                               (error (list (car e) (cdr e) (error-message-string e))))");
    assert!(exhausted(&out), "protected bodies: {out}");
    // A finite job with no back-jump at all, its growth in one protected
    // body: its end collects, before it replies.
    let out = eval(vm, "(condition-case e
                               (isolate-await (isolate-spawn '(lambda ()
                                                                (unwind-protect (progn (setq jb-kept (make-string 40000000 ?x)) 'survived)
                                                                  nil))) 30)
                               (error (list (car e) (cdr e) (error-message-string e))))");
    assert!(exhausted(&out), "one protected body: {out}");
}

pub(super) fn no_code_after_exhaustion(vm: &mut Vm) {
    // The job's own code never sees it: a handler, a cleanup, a handler-bind
    // callback, a loop inside a cleanup, an explicit collection, a finalizer
    // or `post-gc-hook' that grows past the budget ends the child there, and
    // nothing after (each marker file the job would write stays absent). The
    // reply is the spawner's, an ordinary error.
    let marker = std::env::temp_dir().join(format!("romacs-memory-{}", std::process::id()));
    let quoted = serde_json::to_string(&marker).unwrap();
    let grow = "(let ((i 0) kept) (while (< i 100) (setq kept (cons (make-string 1000000 ?x) kept)) (setq i (1+ i))))";
    for (name, body) in [
        ("handler and cleanup", format!("(condition-case nil (unwind-protect {grow} (write-region \"cleanup\" nil MARKER)) (error (write-region \"handler\" nil MARKER)))")),
        ("a loop inside a cleanup", format!("(condition-case nil (unwind-protect nil {grow}) (error (write-region \"handler\" nil MARKER)))")),
        ("handler-bind callback", format!("(condition-case nil (handler-bind-1 (lambda () (error \"trigger\")) '(error) (lambda (_) {grow})) (error (write-region \"handler\" nil MARKER)))")),
        ("explicit collection", "(setq jb-kept (make-string 40000000 ?x)) (garbage-collect) (write-region \"after\" nil MARKER)".to_owned()),
        ("finalizer", "(romacs--safepoint) (eval '(progn (make-finalizer (lambda () (setq jb-late (make-string 40000000 ?x)) (let ((i 0)) (while (< i 30000) (setq i (1+ i)))) (write-region \"finalizer\" nil MARKER))) nil) t) (eval '(progn (make-list 2000000 nil) nil) t)".to_owned()),
        ("post-gc-hook", "(romacs--safepoint) (setq post-gc-hook (list (lambda () (setq post-gc-hook nil jb-late (make-string 40000000 ?x)) (let ((i 0)) (while (< i 30000) (setq i (1+ i)))) (write-region \"hook\" nil MARKER)))) (eval '(progn (make-list 2000000 nil) nil) t)".to_owned()),
    ] {
        let _ = std::fs::remove_file(&marker);
        let body = body.replace("MARKER", &quoted);
        let out = eval(vm, &format!("(condition-case e
                                            (isolate-await (isolate-spawn '(lambda () {body} 'finished)) 30)
                                            (error (list (car e) (cdr e) (error-message-string e))))"));
        assert!(exhausted(&out), "{name}: the spawner replies: {out}");
        assert!(!marker.exists(), "{name}: nothing of the job ran after");
    }
}

pub(super) fn exhaustion_during_unwind(vm: &mut Vm) {
    // A cleanup that signals after its entry: the entry's collection
    // measured the excess, so the child ended before the cleanup's signal;
    // likewise with an unlet watcher that would signal as that escape
    // unwinds.
    let out = eval(vm, "(condition-case e
                               (isolate-await (isolate-spawn '(lambda ()
                                                                (unwind-protect (setq jb-kept (make-string 40000000 ?x))
                                                                  (signal 'error '(\"cleanup failed\"))))) 30)
                               (error (list (car e) (cdr e) (error-message-string e))))");
    assert!(exhausted(&out), "a cleanup's signal past the budget: {out}");
    let out = eval(vm, "(condition-case e
                               (isolate-await (isolate-spawn '(lambda ()
                                                                (eval '(progn (defvar jb-watched nil)
                                                                              (add-variable-watcher 'jb-watched (lambda (_s _n operation _w)
                                                                                                                 (when (eq operation 'unlet) (error \"unlet watcher\")))))
                                                                      t)
                                                                (eval '(let ((jb-watched 1))
                                                                         (unwind-protect (setq jb-kept (make-string 40000000 ?x))
                                                                           (signal 'error '(\"cleanup failed\"))))
                                                                      t))) 30)
                               (error (list (car e) (cdr e) (error-message-string e))))");
    assert!(exhausted(&out), "an unlet watcher on the cleanup's way out: {out}");
}

pub(super) fn reply(vm: &mut Vm) {
    // An argument past the budget ends the child too, replied as the job's error.
    let out = eval(vm, "(condition-case e
                               (isolate-await (isolate-spawn '(lambda (text)
                                                                (let ((i 0)) (while (< i 200000) (setq i (1+ i))))
                                                                (length text))
                                                             (make-string (* 40 1024 1024) ?x)) 30)
                               (error (list (car e) (cdr e) (error-message-string e))))");
    assert!(exhausted(&out), "{out}");
    // The reply is a condition with the budget the child ran under as its
    // data, whatever the spawner's variable says when it is read; an
    // `error' handler catches it.
    let out = eval(vm, "(let ((f (isolate-spawn '(lambda () (let ((i 0) kept) (while (< i 100) (setq kept (cons (make-string 1000000 ?x) kept)) (setq i (1+ i))))))))
                               (let ((isolate-job-memory-headroom 12345))
                                 (condition-case e (isolate-await f 30)
                                   (error (list (car e) (cdr e) (get (car e) 'error-conditions)
                                                (equal (substring (error-message-string e) 0 16) \"Memory exhausted\"))))))");
    assert_eq!(out, "(isolate-memory-exhausted (16777216) (isolate-memory-exhausted error) t)", "the child's budget, as data");
    // A long-lived worker keeps the default pacing: at GNU's threshold,
    // which its 500K conses pass (VM2-GC-PACING).
    let out = eval(vm, "(let ((iso (isolate-create)))
                               (prog1 (isolate-await (isolate-spawn '(lambda ()
                                                                       (setq gc-cons-threshold 800000)
                                                                       (let ((i 0)) (while (< i 500000) (cons i i) (setq i (1+ i))))
                                                                       (> gcs-done 0))
                                                                    :isolate iso) 30)
                                 (isolate-kill iso)))");
    assert_eq!(out, "t");
}
