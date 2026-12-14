//! `save-match-data` against pinned GNU, in a session with GNU's Lisp
//! (subr.el's macro, which Romacs compiles natively): the match data a
//! body's edits move as markers would, through the base and sibling
//! indirect buffers, a text swap, a multibyte toggle and a unibyte file
//! insertion; a match buffer killed in the body or before it; positions
//! clamped to the whole buffer; nonlocal exits and nesting. Where the
//! match is left in a unibyte buffer only `(match-data t)' is compared:
//! Romacs's `match-data' gives numbers there, where GNU's makes markers. Both sessions
//! print one line a case; the test compares them line by line.
#[path = "support/installed.rs"]
mod installed;
use std::process::Command;

const PRELUDE: &str = r#";;; -*- lexical-binding: t -*-
(defun smd-name (x b)
  (cond ((eq x b) 'B) ((bufferp x) (if (buffer-live-p x) (buffer-name x) 'dead)) (t x)))
(defun smd-state (b)
  (list (mapcar (lambda (x) (smd-name x b)) (match-data t))
        (mapcar (lambda (x) (if (markerp x) (list 'marker (marker-position x) (smd-name (marker-buffer x) b)) x))
                (match-data))))
(defun smd-buffer (text regexp)
  (let ((b (generate-new-buffer "smd")))
    (with-current-buffer b (insert text) (goto-char 1) (re-search-forward regexp))
    b))
"#;

/// One expression per line, B the buffer the last search matched in.
const CASES: &str = r#"
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 1) (insert "XX")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 9) (insert "XX")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 7) (insert "<")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 12) (insert ">")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 7) (insert-before-markers "<")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 12) (insert-before-markers ">")) (smd-state b)))
(let ((b (smd-buffer "hello world again" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (delete-region 5 14)) (smd-state b)))
(let ((b (smd-buffer "hello world again" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (delete-region 8 10)) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (subst-char-in-region 1 12 ?o ?0)) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (upcase-region 1 12)) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (translate-region 1 12 (let ((s (make-string 256 ?x))) (dotimes (i 256) (aset s i i)) (aset s ?o ?0) s))) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (let ((inhibit-modification-hooks t) (buffer-undo-list t)) (goto-char 1) (insert "XYZ"))) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (goto-char 1) (insert "A") (save-match-data (re-search-forward "hel") (goto-char 1) (insert "BB")) (list (match-beginning 0) (match-end 0))) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (string-match "x" "x") (goto-char 1) (insert "AB")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (list (catch 'out (with-current-buffer b (save-match-data (goto-char 1) (insert "AB") (throw 'out 'thrown)))) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (list (condition-case e (with-current-buffer b (save-match-data (goto-char 1) (insert "AB") (error "boom"))) (error e)) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-temp-buffer (save-match-data (with-current-buffer b (goto-char 1) (insert "AB")))) (smd-state b))
(let ((b (smd-buffer "ab" "\\(a\\)\\|\\(b\\)\\|\\(c\\)"))) (with-current-buffer b (goto-char 2) (re-search-forward "\\(a\\)\\|\\(b\\)\\|\\(c\\)") (save-match-data (goto-char 1) (insert "X")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (narrow-to-region 2 4) (save-match-data (widen) (goto-char 1) (insert "AB")) (smd-state b)))
(let ((b (smd-buffer "hello world" "hello"))) (with-current-buffer b (set-match-data (list 3 60 7 -5 b)) (save-match-data (goto-char 1) (insert "Q")) (smd-state b)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (save-match-data (kill-buffer b)) (smd-state b))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (kill-buffer b) (save-match-data (string-match "a" "a")) (smd-state b))
(progn (string-match "b\\(c\\)" "abcd") (with-temp-buffer (save-match-data (insert "xxxx") (re-search-backward "x"))) (smd-state nil))
(let* ((b (smd-buffer "hello world" "o"))) (with-current-buffer b (let ((ind (make-indirect-buffer b "smd-ind"))) (with-current-buffer ind (goto-char 1) (re-search-forward "wor\\(ld\\)") (save-match-data (with-current-buffer b (goto-char 1) (insert "BASE")))) (prog1 (smd-state ind) (kill-buffer ind)))))
(let* ((b (smd-buffer "hello world" "o"))) (with-current-buffer b (let ((one (make-indirect-buffer b "smd-one")) (two (make-indirect-buffer b "smd-two"))) (with-current-buffer one (goto-char 1) (re-search-forward "wor\\(ld\\)") (save-match-data (with-current-buffer two (goto-char 1) (insert "SIB")))) (prog1 (smd-state one) (kill-buffer one) (kill-buffer two)))))
(let ((a (smd-buffer "hello world" "wor\\(ld\\)")) (c (generate-new-buffer "smd-other"))) (with-current-buffer c (insert "other text here")) (with-current-buffer a (save-match-data (buffer-swap-text c))) (list (smd-state a) (mapcar (lambda (x) (if (eq x c) 'C x)) (match-data t)) (with-current-buffer a (buffer-string))))
(let ((a (smd-buffer "hello world" "wor\\(ld\\)")) (c (generate-new-buffer "smd-other"))) (with-current-buffer c (insert "other text here")) (with-current-buffer a (save-match-data (buffer-swap-text c) (kill-buffer a))) (mapcar (lambda (x) (if (eq x c) 'C x)) (match-data t)))
(let ((b (smd-buffer "héllo wörld" "wör\\(ld\\)"))) (with-current-buffer b (save-match-data (set-buffer-multibyte nil)) (list (car (smd-state b)) enable-multibyte-characters)))
(let ((b (smd-buffer "héllo wörld" "wör\\(ld\\)"))) (with-current-buffer b (save-match-data (set-buffer-multibyte nil) (set-buffer-multibyte t)) (smd-state b)))
(let ((b (generate-new-buffer "smd"))) (with-current-buffer b (set-buffer-multibyte nil) (insert "ab\351cd\377ef") (goto-char 1) (re-search-forward "cd") (save-match-data (set-buffer-multibyte t)) (list (car (smd-state b)) (buffer-size))))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)")) (f (make-temp-file "smd"))) (with-temp-file f (set-buffer-multibyte nil) (insert "\351\352data\n")) (with-current-buffer b (save-match-data (goto-char 1) (insert-file-contents-literally f)) (delete-file f) (list (smd-state b) enable-multibyte-characters)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (match-data t) (match-data nil (list 1 2 3)) (set-match-data (list (copy-marker 2) (copy-marker 4)))) (smd-state b)))
(progn (string-match "\\(x\\)?y" "y") (save-match-data (string-match "q" "q")) (smd-state nil))
(progn (set-match-data nil) (save-match-data (string-match "q" "q")) (list (match-data) (match-beginning 0)))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (erase-buffer) (insert "new")) (smd-state b)))
(let ((b (generate-new-buffer "smd"))) (with-current-buffer b (set-buffer-multibyte nil) (insert "a\303\251b\303\251c") (set-match-data (list 3 6 b)) (save-match-data (set-buffer-multibyte t)) (list (car (smd-state b)) (buffer-size))))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (transpose-regions 1 6 7 12)) (list (smd-state b) (buffer-string))))
(let ((b (smd-buffer "hello world" "wor\\(ld\\)"))) (with-current-buffer b (save-match-data (transpose-regions 1 6 7 12 t)) (list (smd-state b) (buffer-string))))
(let ((b (smd-buffer "héllo wörld!" "wör\\(ld\\)"))) (with-current-buffer b (save-match-data (transpose-regions 1 3 7 12)) (list (smd-state b) (buffer-string))))
(let ((b (smd-buffer "héllo wörld!" "wör\\(ld\\)"))) (with-current-buffer b (save-match-data (transpose-regions 1 3 7 12 t)) (list (smd-state b) (buffer-string))))
"#;

/// The probe: PRELUDE, then each case's value, or the error it signals, on
/// a line of its own.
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
        .env("XDG_DATA_HOME", dir.join("data")).env("XDG_STATE_HOME", dir.join("state")).env("TMPDIR", dir)
        .output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

#[test]
fn save_match_data_matches_pinned_gnu() {
    let gnu = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let root = std::env::temp_dir().join(format!("romacs-save-match-data-{}", std::process::id()));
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
