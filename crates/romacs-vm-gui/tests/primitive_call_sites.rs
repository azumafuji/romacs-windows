//! Primitives called from compiled call sites against pinned GNU, once the
//! sites have cached their primitive (each function runs warm first): a
//! signaling `gethash`, `puthash`, `remhash`, `intern` or `float-time` shows its frame to
//! `backtrace-frames` from `handler-bind` and from the debugger;
//! `apply` of one; and redefining one under a warm site (`advice-add`,
//! `fset`, a `defalias` chain, `fmakunbound`, `debug-on-entry`) takes effect
//! at once. Both sessions print one line a case; the test compares them.
#[path = "support/installed.rs"]
mod installed;
use std::process::Command;

const PRELUDE: &str = r###";;; -*- lexical-binding: t -*-
(defvar pcs-h (make-hash-table))
(puthash 'a 1 pcs-h)
(defun pcs-framed (name) (and (memq name (mapcar #'cadr (backtrace-frames))) t))
(defun pcs-get (h) (gethash 'a h))
(defun pcs-put (h) (puthash 'b 2 h))
(defun pcs-rem (h) (remhash 'b h))
(defun pcs-intern (s) (intern s))
(defun pcs-float (time) (float-time time))
(defun pcs-warm () (dotimes (_ 3) (pcs-get pcs-h) (pcs-put pcs-h) (pcs-rem pcs-h) (pcs-intern "pcs-sym") (pcs-float 0)))
(pcs-warm)
(defvar pcs-value 17)
(defun pcs-value (s) (symbol-value s))
(put 'pcs-value 'pcs-marker 41)
(defun pcs-call-value (f s) (funcall f s))
(defun pcs-call-read (f a b) (funcall f a b))
(defmacro pcs-handled (name form)
  `(catch 'pcs (handler-bind ((error (lambda (e) (throw 'pcs (list (car e) (pcs-framed ,name)))))) ,form)))
(defmacro pcs-debugged (name form)
  `(catch 'pcs (let ((debug-on-error t) (debug-on-signal t) (debugger (lambda (&rest _) (throw 'pcs (list 'debugger (pcs-framed ,name)))))) ,form)))
"###;

/// One expression per line.
const CASES: &str = r###"
(pcs-get pcs-h)
(pcs-handled 'gethash (pcs-get 'not-a-table))
(pcs-handled 'puthash (pcs-put 'not-a-table))
(pcs-handled 'remhash (pcs-rem 'not-a-table))
(pcs-handled 'intern (pcs-intern 123))
(pcs-handled 'float-time (pcs-float t))
(pcs-debugged 'gethash (pcs-get 'not-a-table))
(pcs-debugged 'puthash (pcs-put 'not-a-table))
(pcs-debugged 'intern (pcs-intern 123))
(pcs-debugged 'float-time (pcs-float t))
(let ((h (make-hash-table))) (apply #'puthash '(k v)) 'unreached)
(let ((h (make-hash-table))) (apply #'puthash (list 'k 'v h)) (gethash 'k h))
(pcs-handled 'puthash (apply #'puthash '(k v not-a-table)))
(let ((f (lambda (g k h) (list 'advised (funcall g k h))))) (advice-add 'gethash :around f) (prog1 (pcs-get pcs-h) (advice-remove 'gethash f)))
(pcs-get pcs-h)
(let ((old (symbol-function 'puthash))) (fset 'puthash (lambda (k v h) (list 'fset k v))) (prog1 (pcs-put pcs-h) (fset 'puthash old)))
(pcs-put pcs-h)
(progn (defalias 'pcs-alias 'gethash) (defun pcs-via (h) (gethash 'a h) (pcs-alias 'a h)) (dotimes (_ 3) (pcs-via pcs-h)) (let ((f (lambda (g k h) (list 'advised (funcall g k h))))) (advice-add 'gethash :around f) (prog1 (pcs-via pcs-h) (advice-remove 'gethash f))))
(progn (defalias 'pcs-my-intern 'intern) (defun pcs-mine () (pcs-my-intern "pcs-sym")) (dotimes (_ 3) (pcs-mine)) (fmakunbound 'pcs-my-intern) (condition-case e (pcs-mine) (void-function (car e))))
(catch 'pcs (let ((debugger (lambda (&rest _) (throw 'pcs 'entered)))) (debug-on-entry 'gethash) (unwind-protect (pcs-get pcs-h) (cancel-debug-on-entry 'gethash))))
(pcs-get pcs-h)
(list (eq (pcs-intern "pcs-sym") 'pcs-sym) (let ((obarray (obarray-make))) (eq (pcs-intern "pcs-sym") 'pcs-sym)))
(list (pcs-value nil) (pcs-value t) (pcs-value 'pcs-value) (let ((pcs-value 23)) (pcs-value 'pcs-value)))
(list (with-temp-buffer (set (make-local-variable 'pcs-value) 31) (pcs-value 'pcs-value)) (pcs-value 'pcs-value))
(progn (defvaralias 'pcs-value-alias 'pcs-value) (pcs-value 'pcs-value-alias))
(list (pcs-value 'enable-multibyte-characters) (with-temp-buffer (set-buffer-multibyte nil) (pcs-value 'enable-multibyte-characters)))
(progn (pcs-call-value 'symbol-value 'pcs-value) (makunbound 'pcs-value) (pcs-handled 'symbol-value (pcs-call-value 'symbol-value 'pcs-value)))
(list (pcs-call-read 'aref [a b] 1) (pcs-handled 'aref (pcs-call-read 'aref [a] 2)))
(list (pcs-call-read 'assq 'b '((a . 1) (b . 2))) (pcs-handled 'assq (pcs-call-read 'assq 'b 42)))
(list (pcs-call-read 'get 'pcs-value 'pcs-marker) (pcs-handled 'get (pcs-call-read 'get 42 'pcs-marker)))
(let* ((encoded (encode-coding-string "é" 'utf-8)) (u (string-to-unibyte encoded)) (m (string 233)) (raw (string-to-multibyte u)) (s (pcs-intern u))) (list (multibyte-string-p (symbol-name s)) (append (symbol-name s) nil) (eq u (symbol-name s)) (eq s (pcs-intern encoded)) (eq s (pcs-intern m)) (eq s (pcs-intern raw)) (eq s (intern-soft u)) (eq s (intern-soft s))))
(let* ((u (unibyte-string 195 169)) (s (make-symbol u))) (list (multibyte-string-p (symbol-name s)) (eq u (symbol-name s)) (intern-soft s)))
(let* ((u (unibyte-string ?p ?c ?s ?- 195 169)) (s (read u))) (list (multibyte-string-p (symbol-name s)) (append (symbol-name s) nil) (eq s (intern-soft u)) (eq s (read (string-to-multibyte u)))))
(with-temp-buffer (set-buffer-multibyte nil) (let ((u (unibyte-string ?p ?c ?s ?+ 195 169))) (insert u) (goto-char 1) (let ((s (read (current-buffer)))) (list (multibyte-string-p (symbol-name s)) (append (symbol-name s) nil) (eq s (intern-soft u))))))
(let* ((u (unibyte-string ?q 195 169)) (n (unibyte-string ?p ?x 169)) (read-symbol-shorthands (list (cons (unibyte-string ?q 195) (unibyte-string ?p ?x)))) (s (read u))) (list (multibyte-string-p (symbol-name s)) (eq s (intern-soft n))))
(let ((s (read (unibyte-string ?# ?: ?p ?c ?s 195 169)))) (list (multibyte-string-p (symbol-name s)) (append (symbol-name s) nil) (intern-soft s)))
(let* ((u (string-to-unibyte "pcs-unibyte-first")) (m (string-to-multibyte u)) (s (pcs-intern u))) (list (eq s (pcs-intern m)) (eq u (symbol-name s)) (multibyte-string-p (symbol-name s))))
(let* ((u (string-to-unibyte "pcs-multibyte-first")) (m (string-to-multibyte u)) (s (pcs-intern m))) (list (eq s (pcs-intern u)) (eq m (symbol-name s)) (multibyte-string-p (symbol-name s))))
"###;

fn probe() -> String {
    let mut text = PRELUDE.to_owned();
    for case in CASES.lines().filter(|line| !line.is_empty()) {
        text.push_str(&format!("(prin1 (condition-case e {case} (error (list 'signal e))))\n(terpri)\n"));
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

#[test]
fn primitive_call_sites_match_pinned_gnu() {
    let gnu = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let root = std::env::temp_dir().join(format!("romacs-primitive-call-sites-{}", std::process::id()));
    let expected = run(&gnu, &root.join("gnu"));
    let actual = run(installed::romacs(), &root.join("romacs"));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(expected.0, Some(0), "GNU: {}", expected.2);
    assert_eq!(actual.0, Some(0), "Romacs: {}", actual.2);
    let cases: Vec<&str> = CASES.lines().filter(|line| !line.is_empty()).collect();
    let failures: Vec<String> = cases.iter().zip(expected.1.lines().zip(actual.1.lines()))
        .filter(|(_, (gnu, romacs))| gnu != romacs)
        .map(|(case, (gnu, romacs))| format!("{case}\n  GNU    {gnu}\n  Romacs {romacs}")).collect();
    assert_eq!(expected.1.lines().count(), cases.len(), "GNU output: {}", expected.1);
    assert!(failures.is_empty() && actual.1.lines().count() == cases.len(), "{}\nRomacs output: {}", failures.join("\n"), actual.1);
}
