//! Process output through the default filter and through Lisp filters,
//! against pinned GNU: the buffer text, point, the process mark and the
//! narrowing after a pipe process's output, with point before, at and after
//! the mark, a narrowed or read-only buffer, multibyte output, a mark with no buffer
//! and a dead buffer; and a filter that signals, waits again, kills its
//! buffer, or changes match data or `deactivate-mark'; and the waits:
//! `accept-process-output''s answer, timeout and argument errors, timers
//! with JUST-THIS-ONE t or an integer, and a sentinel run by a wait. Both
//! sessions print one line a case; the test compares them.
#[path = "support/installed.rs"]
mod installed;
use std::process::Command;

const PRELUDE: &str = r#";;; -*- lexical-binding: t -*-
(setq process-error-pause-time 0)
(defvar po-errors nil)
(setq command-error-function (lambda (data context _caller) (push (list context data) po-errors)))
(defun po-run (cmd setup &optional filter)
  (let* ((buf (generate-new-buffer "po"))
         (p (make-process :name "po" :buffer buf :connection-type 'pipe :noquery t
                          :coding 'utf-8 :command cmd)))
    (when filter (set-process-filter p filter))
    (funcall setup p buf)
    (while (process-live-p p) (accept-process-output p 0.05))
    (while (accept-process-output p 0 10))
    (accept-process-output nil 0 10)
    (prog1 (if (buffer-live-p buf)
               (with-current-buffer buf
                 (list (buffer-substring-no-properties (point-min) (point-max)) (point) (marker-position (process-mark p))
                       (point-min) (point-max) (buffer-size) buffer-read-only enable-multibyte-characters))
             'dead)
      (when (buffer-live-p buf) (kill-buffer buf)))))
(defun po-out (&optional text) (list "printf" (or text "abc\\ndef\\n")))
(defun po-insert (s) (lambda (_p b) (with-current-buffer b (insert s))))
"#;

const CASES: &str = r#"(po-run (po-out) #'ignore)
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "XY") (set-marker (process-mark p) 2) (goto-char 1))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "XY") (set-marker (process-mark p) 2) (goto-char 2))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "XY") (set-marker (process-mark p) 2) (goto-char 3))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "0123456789") (set-marker (process-mark p) 5) (narrow-to-region 3 8) (goto-char 4))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "0123456789") (set-marker (process-mark p) 9) (narrow-to-region 3 8) (goto-char 4))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "0123456789") (set-marker (process-mark p) 2) (narrow-to-region 3 8) (goto-char 4))))
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "ro") (setq buffer-read-only t))))
(po-run (po-out "caf\\303\\251\\n") #'ignore)
(po-run (po-out) (lambda (p b) (with-current-buffer b (insert "XY")) (set-marker (process-mark p) nil)))
(po-run (po-out) (lambda (p b) (kill-buffer b)))
(progn (setq po-errors nil) (list (po-run (po-out) #'ignore (lambda (_p _s) (error "boom %d" 1))) po-errors))
(po-run (po-out) #'ignore (lambda (p s) (accept-process-output nil 0 1) (with-current-buffer (process-buffer p) (goto-char (point-max)) (insert (upcase s)))))
(with-temp-buffer (rename-buffer "caller" t) (list (po-run (po-out) #'ignore (lambda (p _s) (kill-buffer (process-buffer p)))) (buffer-name)))
(progn (string-match "b+" "abbbc") (po-run (po-out) #'ignore (lambda (_p s) (string-match "c" s))) (match-data))
(progn (string-match "b+" "abbbc") (po-run (po-out) #'ignore) (match-data))
(with-temp-buffer (insert "abbbc") (goto-char 1) (re-search-forward "b+") (po-run (po-out) #'ignore) (list (match-data) (buffer-name)))
(let ((deactivate-mark nil)) (po-run (po-out) #'ignore) deactivate-mark)
(let ((deactivate-mark 'keep)) (po-run (po-out) #'ignore (lambda (_p _s) (setq deactivate-mark t))) deactivate-mark)
(with-temp-buffer (rename-buffer "caller2" t) (po-run (po-out) #'ignore) (buffer-name))
(po-run (po-out) (lambda (_p b) (set-buffer b) (insert "XY") (goto-char 1)))
(with-temp-buffer (setq-local deactivate-mark nil) (po-run (po-out) #'ignore) deactivate-mark)
(let ((fast-read-process-output nil)) (string-match "b+" "abbbc") (list (po-run (po-out) (lambda (p b) (with-current-buffer b (insert "XY") (set-marker (process-mark p) 2) (goto-char 3)))) (match-data)))
(progn (setq po-errors nil) (list (po-run (po-out) (lambda (p b) (with-current-buffer b (add-hook 'after-change-functions (lambda (s e l) (push (list s e l) po-errors)) nil t)))) (reverse po-errors)))
(let ((r (po-run (po-out "caf\\303\\251\\n") (lambda (p b) (with-current-buffer b (set-buffer-multibyte nil)))))) (cons (string-to-list (car r)) (cdr r)))
(let ((r (po-run (po-out "caf\\351\\n") (lambda (p b) (set-process-coding-system p 'binary 'binary))))) (cons (string-to-list (car r)) (cdr r)))
(let ((p (make-process :name "w" :command '("sleep" "5") :noquery t)) (s (float-time))) (prog1 (list (accept-process-output p 0) (accept-process-output nil 0) (< (- (float-time) s) 1.0)) (delete-process p)))
(let* ((b (generate-new-buffer "w")) (p (make-process :name "w" :buffer b :command '("printf" "abc") :noquery t))) (list (accept-process-output p 2) (with-current-buffer b (buffer-substring 1 4))))
(let ((p (make-process :name "w" :command '("sleep" "5") :noquery t)) (s (float-time))) (prog1 (list (accept-process-output p 0.1) (< (- (float-time) s) 1.0) (>= (- (float-time) s) 0.09)) (delete-process p)))
(let ((p (make-process :name "w" :command '("sleep" "5") :noquery t)) (s (float-time))) (prog1 (list (accept-process-output p 0 50) (< (- (float-time) s) 1.0)) (delete-process p)))
(accept-process-output nil 0.05)
(accept-process-output 'x)
(accept-process-output nil 1.5 10)
(accept-process-output nil "a")
(accept-process-output nil 1 'a)
(let ((p (make-process :name "w" :command '("sleep" "5") :noquery t)) (ran nil)) (run-at-time 0 nil (lambda () (setq ran 'ran))) (prog1 (list (accept-process-output p 0.05 nil t) ran) (delete-process p)))
(let* ((p (make-process :name "w" :command '("sleep" "5") :noquery t)) (ran nil) (timer (run-at-time 0 nil (lambda () (setq ran 'ran))))) (prog1 (list (accept-process-output p 0.05 nil 1) ran) (cancel-timer timer) (delete-process p)))
(let* ((log nil) (p (make-process :name "w" :command '("true") :noquery t :sentinel (lambda (_p m) (push m log))))) (while (process-live-p p) (accept-process-output p 0.05)) (accept-process-output nil 0 10) log)
"#;

fn probe() -> String {
    let mut text = PRELUDE.to_owned();
    for case in CASES.lines().filter(|line| !line.is_empty()) {
        text.push_str(&format!("(prin1 (condition-case e {case} (error (list 'signal e))))\n(princ \"\\n@@\\n\")\n"));
    }
    text
}

fn run(binary: &str, dir: &std::path::Path) -> (Option<i32>, String, String) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("probe.el"), probe()).unwrap();
    let output = Command::new(binary).args(["-Q", "--batch", "-l", "probe.el"]).current_dir(dir)
        .env("HOME", dir).env("XDG_CONFIG_HOME", dir.join("config")).env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data")).env("XDG_STATE_HOME", dir.join("state"))
        .output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

/// Each case's printed result, up to the separator line after it.
fn results(output: &str) -> Vec<String> {
    output.split("\n@@\n").filter(|r| !r.is_empty()).map(str::to_owned).collect()
}

#[test]
fn process_output_matches_pinned_gnu() {
    let gnu = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let root = std::env::temp_dir().join(format!("romacs-process-output-{}", std::process::id()));
    let expected = run(&gnu, &root.join("gnu"));
    let actual = run(installed::romacs(), &root.join("romacs"));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(expected.0, Some(0), "GNU: {}", expected.2);
    assert_eq!(actual.0, Some(0), "Romacs: {}", actual.2);
    let cases: Vec<&str> = CASES.lines().filter(|line| !line.is_empty()).collect();
    let (gnu, romacs) = (results(&expected.1), results(&actual.1));
    assert_eq!(gnu.len(), cases.len(), "GNU output: {}", expected.1);
    let failures: Vec<String> = cases.iter().zip(gnu.iter().zip(&romacs))
        .filter(|(_, (g, r))| g != r)
        .map(|(case, (g, r))| format!("{case}\n  GNU    {g}\n  Romacs {r}")).collect();
    assert!(failures.is_empty() && romacs.len() == cases.len(), "{}\nRomacs output: {}", failures.join("\n"), actual.1);
}
