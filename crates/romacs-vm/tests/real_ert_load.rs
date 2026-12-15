use std::path::Path;
include!("support/eval_printed.rs");
#[path = "real_ert_load/cases.rs"]
mod cases;
#[path = "real_ert_load/files.rs"]
mod files;
#[path = "support/gnu_ert_vm.rs"]
mod gnu_ert_vm;
use gnu_ert_vm::bootstrapped;

fn text(codes: &str) -> String {
    codes.trim_matches(['(', ')']).split_whitespace()
        .filter_map(|n| n.parse::<u32>().ok().and_then(char::from_u32)).collect()
}

#[test]
fn shortdoc_doc_source_loads_builtin_groups_once() {
    let mut vm = bootstrapped();
    assert!(vm.eval_source("(autoloadp (symbol-function 'define-short-documentation-group))").unwrap().is_t());
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../lisp/emacs-lisp/shortdoc-doc.el")
        .canonicalize().unwrap();
    let from = vm.load_steps().len();
    vm.load_file(&source).unwrap();
    let entries = vm.load_steps()[from..].iter()
        .filter(|step| step.ordinal == 1 && vm.load_step_file(step) == source)
        .count();
    assert_eq!(entries, 1, "shortdoc-doc started loading {entries} times");
    assert!(vm.eval_source("(and (featurep 'shortdoc) (featurep 'shortdoc-doc)
                                 (consp (assq 'alist shortdoc--groups)))").unwrap().is_t());
}

#[test]
fn complete_gnu_ert_dependency_closure() {
    let mut vm = bootstrapped();
    assert!(vm.load_report()["steps"].as_array().unwrap().iter().all(|step| step["status"] == "ok"), "strict ERT bootstrap retained a failed load form");
    assert_eq!(vm.eval_source("(list (featurep 'ert) (fboundp 'ert-run-tests-batch))").unwrap().display().unwrap(), "(t t)");
    assert_eq!(vm.eval_source("(list (featurep 'mule) (fboundp 'sgml-html-meta-auto-coding-function))").unwrap().display().unwrap(), "(t t)");
    assert_eq!(vm.eval_source("(list (function-documentation (lambda () \"Private doc\" nil)) (length (lambda () \"Private doc\" nil)))").unwrap().display().unwrap(), "(\"Private doc\" 5)");
    assert_eq!(vm.eval_source("(let ((function (lambda () \"Private source\" nil))) (mapcar (lambda (circle) (let ((print-circle circle)) (list (equal (prin1-to-string function) (with-output-to-string (cl-prin1 function))) (condition-case nil (progn (copy-sequence function) nil) (wrong-type-argument t))))) '(nil t)))").unwrap().display().unwrap(), "((t t) (t t))", "OPAQUE-GNU-CL-PRINT");
    vm.eval_source("(require 'hfy-cmap)").unwrap();
    assert_eq!(vm.eval_source("(list emacs-major-version emacs-minor-version (with-temp-buffer (insert \"255 250 250\\t\\tsnow\\n248 248 255\\t\\tghost white\\n248 248 255\\t\\tGhostWhite\\n\") (hfy-cmap--parse-buffer (current-buffer))))").unwrap().display().unwrap(), "(32 0 ((\"GhostWhite\" 248 248 255) (\"ghost white\" 248 248 255) (\"snow\" 255 250 250)))");
}

// GNU's Unicode tables, with their byte-code functions in source
// (ledger/divergences VM2-UNIDATA1), give pinned GNU's property values.
#[test]
fn unicode_character_properties_match_gnu() {
    let mut vm = bootstrapped();
    vm.eval_source("(load \"international/charprop.el\" nil t t)").unwrap();
    let source = "(prin1-to-string (list (mapcar (lambda (c) (mapcar (lambda (p) (get-char-code-property c p)) '(name general-category decomposition bidi-class old-name canonical-combining-class mirroring uppercase))) '(?a #xE9 #xAC01 #xD7A3 #x4E00 #x1F600 #x5D0 #x558 #xFB01 #x2160 #xE0100 #x300)) (mapcar (lambda (p) (char-code-property-description p (get-char-code-property #x5D0 p))) '(general-category bidi-class canonical-combining-class))))";
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
}

// coding.c's charset coding type, through mule-conf.el's definitions.
#[test]
fn charset_coding_systems_match_gnu() {
    let mut vm = bootstrapped();
    vm.eval_source("(progn (load \"language/european.el\" nil t t) (load \"language/chinese.el\" nil t t))").unwrap();
    let source = "(prin1-to-string (list (decode-coding-string \"\\341\" 'iso-8859-15) (decode-coding-string \"a\\244\\341\\r\\nb\" 'iso-8859-15-dos) (encode-coding-string \"a\\u00e1\\u20ac\\u0100\" 'iso-8859-15) (encode-coding-string \"\\u00e1\" 'iso-8859-2) (decode-coding-string \"\\x81 a\\xe9\" 'windows-1252) last-coding-system-used (encode-coding-string (string #x3fff81 ?a) 'latin-1) (decode-coding-string \"\\244\\242\" 'chinese-gbk) (encode-coding-string \"\\u4e00\" 'chinese-gbk) (decode-coding-string \"\\201\" 'chinese-gbk) (decode-coding-string \"a\" 'iso-8859-15) (decode-coding-string \"\\xe9\\xe9\" 'cp437)))";
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
}

// fileio.c choose_write_coding_system and the encoding after it, on the
// loadup chain's coding systems: the value and the bytes written must be
// pinned GNU's. Each case writes the file FILE, named by its extension.
#[test]
fn write_region_coding_matches_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-write-coding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cases: [(&str, &str); 24] = [
        ("txt", r#"(with-temp-buffer (insert "héllo\n") (list (write-region nil nil FILE) last-coding-system-used))"#),
        // file-coding-system-alist's prefer-utf-8, then select-safe-coding-system.
        ("el", r#"(with-temp-buffer (insert "λ x\n") (write-region nil nil FILE) last-coding-system-used)"#),
        ("bin", r#"(with-temp-buffer (set-buffer-multibyte nil) (insert "h\351\n") (write-region nil nil FILE) last-coding-system-used)"#),
        ("txt", r#"(let ((coding-system-for-write 'latin-1)) (write-region "café\n" nil FILE) last-coding-system-used)"#),
        ("txt", r#"(with-temp-buffer (setq buffer-file-coding-system 'utf-8-dos) (insert "a\nb") (write-region nil nil FILE) last-coding-system-used)"#),
        ("txt", r#"(with-temp-buffer (setq buffer-file-coding-system 'latin-1) (insert "é") (write-region nil nil FILE) (list last-coding-system-used (local-variable-p 'buffer-file-coding-system)))"#),
        // A nil START widens: the whole buffer, the restriction kept.
        ("txt", r#"(with-temp-buffer (insert "xéyz") (narrow-to-region 2 3) (write-region nil nil FILE) (list last-coding-system-used (point-min) (point-max)))"#),
        ("txt", r#"(with-temp-buffer (insert "été") (let ((coding-system-for-write 'utf-8)) (write-region 2 2 FILE)) last-coding-system-used)"#),
        ("txt", r#"(progn (write-region "é" nil FILE) last-coding-system-used)"#),
        // A function entry of the alist receives write-region's seven arguments.
        ("rtfn", r#"(let* ((seen nil) (file-coding-system-alist (list (cons "\\.rtfn\\'" 'rt-rtfn-coding)))) (defalias 'rt-rtfn-coding (lambda (args) (setq seen (list (car args) (nth 1 args) (nth 2 args) (length args))) 'latin-1)) (with-temp-buffer (insert "é!") (write-region nil nil FILE) (list seen last-coding-system-used)))"#),
        ("txt", r#"(let ((select-safe-coding-system-function 'rt-select-utf-16le)) (defalias 'rt-select-utf-16le (lambda (&rest _) 'utf-16le)) (with-temp-buffer (insert "é\n") (write-region nil nil FILE) last-coding-system-used))"#),
        // The function sees the widened buffer of a nil START.
        ("txt", r#"(let* ((seen nil) (select-safe-coding-system-function 'rt-select-seen)) (defalias 'rt-select-seen (lambda (from to &rest _) (setq seen (list from to (point-min) (point-max))) nil)) (with-temp-buffer (insert "abcé") (narrow-to-region 2 3) (write-region nil nil FILE) (list seen last-coding-system-used (point-min) (point-max))))"#),
        ("txt", r#"(let* ((seen nil) (coding-system-require-warning t) (coding-system-for-write 'latin-1) (select-safe-coding-system-function 'rt-select-warned)) (defalias 'rt-select-warned (lambda (_from _to codings &rest _) (setq seen codings) 'utf-8)) (write-region "é" nil FILE) (list seen last-coding-system-used))"#),
        ("txt", r#"(with-temp-buffer (setq buffer-file-coding-system 'raw-text-dos) (insert "é\n") (write-region nil nil FILE) last-coding-system-used)"#),
        ("txt", r#"(let ((coding-system-for-write 'undecided-dos)) (write-region "é\nx" nil FILE) last-coding-system-used)"#),
        ("txt", r#"(list (let ((coding-system-for-write 'rt-nosuch)) (condition-case e (write-region "x" nil FILE) (error e))) (file-exists-p FILE))"#),
        // CHECK_CODING_SYSTEM evaluates a lazy coding system's define form.
        ("txt", r#"(progn (put 'rt-lazy 'coding-system-define-form '(define-coding-system-alias 'rt-lazy 'latin-1)) (let ((coding-system-for-write 'rt-lazy)) (write-region "é" nil FILE)) (list last-coding-system-used (get 'rt-lazy 'coding-system-define-form)))"#),
        ("txt", r#"(list (let ((select-safe-coding-system-function (lambda (&rest _) 'utf-8))) (condition-case e (write-region "x" nil FILE) (error (list (car e) (cadr e))))) (let ((select-safe-coding-system-function 'rt-select-string)) (defalias 'rt-select-string (lambda (&rest _) "utf-8")) (condition-case e (write-region "x" nil FILE) (error e))))"#),
        // One save-restriction extent covers the choice and the write: a lazy
        // define form sees the widened buffer, and a narrowing select
        // function is undone on return, error and throw.
        ("txt", r#"(progn (defvar rt-lazy-seen nil) (put 'rt-lazy-wide 'coding-system-define-form '(progn (setq rt-lazy-seen (list (point-min) (point-max))) (define-coding-system-alias 'rt-lazy-wide 'latin-1))) (with-temp-buffer (insert "abcd") (narrow-to-region 2 3) (let ((coding-system-for-write 'rt-lazy-wide)) (write-region nil nil FILE)) (list rt-lazy-seen last-coding-system-used (point-min) (point-max))))"#),
        ("txt", r#"(let ((select-safe-coding-system-function 'rt-select-narrow)) (defalias 'rt-select-narrow (lambda (&rest _) (narrow-to-region 2 3) nil)) (with-temp-buffer (insert "abcd") (write-region nil nil FILE) (list last-coding-system-used (point-min) (point-max))))"#),
        ("txt", r#"(progn (defvar rt-escape nil) (defalias 'rt-select-escape (lambda (&rest _) (narrow-to-region 2 3) (if rt-escape (throw 'rt-escape 'thrown) (error "rt-escape")))) (let ((select-safe-coding-system-function 'rt-select-escape)) (with-temp-buffer (insert "abcd") (list (condition-case e (write-region nil nil FILE) (error (cadr e))) (point-min) (point-max) (progn (setq rt-escape t) (catch 'rt-escape (write-region 1 4 FILE))) (point-min) (point-max)))))"#),
        // A narrowed unibyte buffer keeps its restriction across the extent.
        ("txt", r#"(with-temp-buffer (set-buffer-multibyte nil) (insert "abcd") (narrow-to-region 2 4) (list (let ((coding-system-for-write 'no-conversion)) (write-region 2 4 FILE)) last-coding-system-used (point-min) (point-max)))"#),
        ("txt", r#"(with-temp-buffer (set-buffer-multibyte nil) (insert "abcd") (narrow-to-region 2 4) (list (let ((coding-system-for-write 'no-conversion)) (write-region nil nil FILE)) (point-min) (point-max)))"#),
        // A coding function sees the live START string, not a copy.
        ("rtid", r#"(let* ((s (copy-sequence "λbc")) (same nil) (file-coding-system-alist (list (cons "\\.rtid\\'" (lambda (args) (setq same (and (memq s args) t)) (aset s 1 ?z) 'utf-8))))) (write-region s nil FILE) (list same s last-coding-system-used))"#),
    ];
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let mut failures = Vec::new();
    for (index, (extension, expression)) in cases.iter().enumerate() {
        let file = dir.join(format!("case-{index}.{extension}"));
        let expression = expression.replace("FILE", &format!("{:?}", file.to_str().unwrap()));
        let source = format!("(string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err)))))");
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = (String::from_utf8(output.stdout).unwrap(), std::fs::read(&file).ok());
        let _ = std::fs::remove_file(&file);
        let actual = (eval_display(&mut vm, &source).unwrap(), std::fs::read(&file).ok());
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {} {:?}\n  Romacs {} {:?}", text(&expected.0), expected.1, text(&actual.0), actual.1));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// GNU's write path runs a pre-write conversion and encode translation table
// even on ASCII text; Romacs refuses both before opening the destination.
// fileio.c Finsert_file_contents from the coding decision on, on the
// loadup chain: set-auto-coding on the file's bytes as unibyte text (or a
// work buffer when the buffer has text), file-coding-system-alist,
// detection in priority order, decoding, the visit bookkeeping and the Lisp
// tail. Each case reads FILE, holding the case's bytes; the printed result
// must be pinned GNU's.
#[test]
fn insert_file_contents_coding_matches_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-insert-coding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Compare buffer-file-coding-system only when local. The loadup chain
    // skips set-locale-environment, which sets the default in GNU's startup.
    // Compare undo lists only when GNU records no insertion (VM2-EDIT-HOOKS1).
    let state = "last-coding-system-used (buffer-string) (and (local-variable-p 'buffer-file-coding-system) buffer-file-coding-system) (point) (buffer-modified-p) enable-multibyte-characters";
    let read = format!("(with-temp-buffer (list (cdr (insert-file-contents FILE)) {state}))");
    let big = [vec![b'x'; 6000], b"\n;; Local Variables:\n;; coding: latin-1\n;; End:\n\xe9\n".to_vec()].concat();
    // The charset detector, with iso-latin-1 ahead of the ISO-2022
    // categories Romacs cannot detect.
    let encode = "(default-file-name-coding-system 'utf-8-unix) (file-name-coding-system nil) (set-auto-coding-function (lambda (f n) (setq seen (list last-coding-system-used (multibyte-string-p f) (equal f (encode-coding-string FILE 'utf-8-unix t)) n)) 'latin-1)))";
    let latin = "(let ((saved (coding-system-priority-list))) (unwind-protect (progn (set-coding-system-priority 'iso-latin-1) (with-temp-buffer (list (cdr (insert-file-contents FILE)) last-coding-system-used (buffer-string)))) (apply #'set-coding-system-priority saved)))";
    let cases: Vec<(&str, Vec<u8>, String)> = vec![
        ("txt", "* Heading\nλ body\n".into(), read.clone()),
        ("txt", b"hi\n".to_vec(), read.clone()),
        ("txt", b"a\r\nb\r\n".to_vec(), read.clone()),
        ("txt", b"a\rb\r".to_vec(), read.clone()),
        ("txt", b"a\0b".to_vec(), read.clone()),
        // auto-coding-regexp-alist: the signature, then a coding cookie.
        ("txt", b"\xef\xbb\xbfx\n".to_vec(), read.clone()),
        ("el", b";; -*- coding: latin-1 -*-\ncaf\xe9\n".to_vec(), read.clone()),
        // C1 bytes mule-conf.el's latin-extra-code-table admits, and CRLF.
        ("txt", b"caf\xe9 \x93q\x94\n".to_vec(), latin.into()),
        ("txt", b"caf\xe9\r\n".to_vec(), latin.into()),
        // The cookie in the 3 KiB tail, into an empty buffer and into text.
        ("el", big.clone(), "(with-temp-buffer (list (cdr (insert-file-contents FILE)) last-coding-system-used (substring (buffer-string) -3)))".into()),
        ("el", big, "(with-temp-buffer (insert \"AB\") (goto-char 2) (list (cdr (insert-file-contents FILE)) last-coding-system-used (substring (buffer-string) -4) (point)))".into()),
        ("txt", "λ\r\n".into(), "(with-temp-buffer (insert \"AB\") (goto-char 2) (list (cdr (insert-file-contents FILE)) last-coding-system-used (buffer-string) (point) deactivate-mark))".into()),
        ("txt", "* Heading\nλ body\n".into(), "(with-temp-buffer (set-buffer-multibyte nil) (list (cdr (insert-file-contents FILE)) last-coding-system-used (buffer-string)))".into()),
        ("txt", b"a\r\nb\r\n".to_vec(), "(with-temp-buffer (set-buffer-multibyte nil) (list (cdr (insert-file-contents FILE)) last-coding-system-used (buffer-string)))".into()),
        ("txt", b"a\r\nb\r\n".to_vec(), "(with-temp-buffer (list (cdr (insert-file-contents-literally FILE)) last-coding-system-used (buffer-string) enable-multibyte-characters))".into()),
        ("txt", b"\xce\xbb\0\xff".to_vec(), "(with-temp-buffer (set-buffer-multibyte nil) (list (cdr (insert-file-contents-literally FILE)) last-coding-system-used (append (buffer-string) nil)))".into()),
        ("txt", b"caf\xe9\n".to_vec(), "(with-temp-buffer (list (cdr (let ((coding-system-for-read 'latin-1)) (insert-file-contents FILE))) last-coding-system-used (buffer-string)))".into()),
        ("txt", b"hi\n".to_vec(), "(with-temp-buffer (list (cdr (let ((coding-system-for-read 'utf-8)) (insert-file-contents FILE))) last-coding-system-used))".into()),
        ("txt", b"hi\n".to_vec(), "(with-temp-buffer (list (cdr (let ((coding-system-for-read 'raw-text)) (insert-file-contents FILE t))) last-coding-system-used enable-multibyte-characters))".into()),
        ("txt", "* Heading\nλ body\n".into(), "(with-temp-buffer (list (cdr (insert-file-contents FILE nil 2 9)) (buffer-string) last-coding-system-used))".into()),
        // Visiting: the undo list starts empty, the buffer unmodified.
        ("txt", "* Heading\nλ body\n".into(), format!("(with-temp-buffer (buffer-enable-undo) (list (cdr (insert-file-contents FILE t)) buffer-undo-list {state}))")),
        ("txt", b"".to_vec(), format!("(with-temp-buffer (list (cdr (insert-file-contents FILE t)) {state}))")),
        // set-auto-coding-function sees the bytes as the unibyte text of the
        // buffer, undo off; a non-local exit leaves the buffer as it was.
        ("txt", "é\n".into(), "(let* ((seen nil) (set-auto-coding-function (lambda (f n) (setq seen (list (equal f FILE) n enable-multibyte-characters (append (buffer-string) nil) buffer-undo-list (point))) 'latin-1))) (with-temp-buffer (buffer-enable-undo) (list (cdr (insert-file-contents FILE)) seen last-coding-system-used (buffer-string))))".into()),
        ("txt", "é\n".into(), "(let ((set-auto-coding-function (lambda (&rest _) (error \"rt-boom\")))) (with-temp-buffer (buffer-enable-undo) (list (condition-case e (insert-file-contents FILE) (error (cadr e))) (buffer-string) enable-multibyte-characters buffer-undo-list)))".into()),
        // A non-ASCII name reaches the function as ENCODE_FILE makes it:
        // encoded by `default-file-name-coding-system', unrecorded, into an
        // empty buffer and into the work buffer of a buffer with text.
        ("λ", "é\n".into(), format!("(let* ((seen nil) {encode} (with-temp-buffer (setq last-coding-system-used 'no-conversion) (list (cdr (insert-file-contents FILE)) seen (buffer-string))))")),
        ("λ", "é\n".into(), format!("(let* ((seen nil) {encode} (with-temp-buffer (insert \"x\") (setq last-coding-system-used 'no-conversion) (list (cdr (insert-file-contents FILE)) seen (buffer-string))))")),
        // The work buffer of a buffer with text.
        ("txt", "é\n".into(), "(let* ((seen nil) (set-auto-coding-function (lambda (f n) (setq seen (list (buffer-name) n enable-multibyte-characters (append (buffer-string) nil) buffer-undo-list buffer-read-only)) nil))) (with-temp-buffer (insert \"x\") (list (cdr (insert-file-contents FILE)) seen last-coding-system-used)))".into()),
        // file-coding-system-alist: a function entry gets the arguments.
        ("rtfn", "é\n".into(), "(let* ((seen nil) (file-coding-system-alist (list (cons \"\\\\.rtfn\\\\'\" (lambda (args) (setq seen (list (car args) (length args) (nthcdr 2 args))) '(latin-1 . latin-1)))))) (with-temp-buffer (list (cdr (insert-file-contents FILE)) seen last-coding-system-used (buffer-string))))".into()),
        // CHECK_CODING_SYSTEM evaluates a lazy coding system's define form.
        ("txt", "é\n".into(), "(progn (put 'rt-ifc-lazy 'coding-system-define-form '(define-coding-system-alias 'rt-ifc-lazy 'latin-1)) (with-temp-buffer (list (cdr (let ((coding-system-for-read 'rt-ifc-lazy)) (insert-file-contents FILE))) last-coding-system-used (buffer-string))))".into()),
        // The Lisp tail: format-decode, then after-insert-file-functions
        // with both inhibit variables bound and undo off.
        ("txt", b"Content-Type: text/enriched\nText-Width: 70\n\n<bold>hi</bold>\n".to_vec(), "(with-temp-buffer (list (cdr (insert-file-contents FILE)) (buffer-string) buffer-file-format))".into()),
        ("txt", b"hi\n".to_vec(), "(let* ((seen nil) (after-insert-file-functions (list (lambda (n) (setq seen (list n inhibit-modification-hooks inhibit-point-motion-hooks buffer-undo-list)) (insert \"Z\") (1+ n))))) (with-temp-buffer (buffer-enable-undo) (list (cdr (insert-file-contents FILE)) seen (buffer-string))))".into()),
        ("txt", b"hi\n".to_vec(), "(let ((after-insert-file-functions (list (lambda (_) 99)))) (with-temp-buffer (condition-case e (insert-file-contents FILE) (error e))))".into()),
        // A visited missing file decides and records before it signals.
        ("txt", b"".to_vec(), "(with-temp-buffer (delete-file FILE) (list (condition-case e (let ((coding-system-for-read 'latin-1)) (insert-file-contents FILE t)) (error (car e))) last-coding-system-used (and (local-variable-p 'buffer-file-coding-system) buffer-file-coding-system) (buffer-modified-p)))".into()),
        ("txt", b"".to_vec(), "(with-temp-buffer (delete-file FILE) (list (condition-case e (let ((coding-system-for-read 'raw-text)) (insert-file-contents FILE t)) (error (car e))) last-coding-system-used enable-multibyte-characters))".into()),
        // Markers and overlays of the empty buffer survive its unibyte
        // decision phase, and save-excursion restores point.
        ("txt", "é\n".into(), "(with-temp-buffer (let ((m (point-marker)) (m2 (copy-marker 1 t)) (o (make-overlay 1 1))) (list (save-excursion (cdr (insert-file-contents FILE))) (point) (marker-position m) (marker-position m2) (overlay-start o) (overlay-end o) (buffer-string) last-coding-system-used)))".into()),
        // A file of exactly 4 KiB: with END omitted the tail read finds EOF
        // and set-auto-coding-function sees 1 KiB; END = 4096 keeps 4 KiB.
        ("txt", [vec![b'y'; 4095], b"\n".to_vec()].concat(), "(let* ((seen nil) (set-auto-coding-function (lambda (_f n) (push n seen) nil))) (with-temp-buffer (insert \"x\") (insert-file-contents FILE) (insert-file-contents FILE nil 0 4096) (insert-file-contents FILE nil 0 5000) (insert-file-contents FILE nil 1) (list (nreverse seen) (buffer-size))))".into()),
    ];
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let mut failures = Vec::new();
    for (index, (extension, bytes, expression)) in cases.iter().enumerate() {
        let file = dir.join(format!("case-{index}.{extension}"));
        let expression = expression.replace("FILE", &format!("{:?}", file.to_str().unwrap()));
        let source = format!("(let ((print-escape-newlines t) (print-escape-control-characters t)) (string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err))))))");
        std::fs::write(&file, bytes).unwrap();
        let output = std::process::Command::new(&binary).current_dir(&dir)
            .args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = String::from_utf8(output.stdout).unwrap();
        std::fs::write(&file, bytes).unwrap();
        let actual = eval_display(&mut vm, &source).unwrap();
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {}\n  Romacs {}", text(&expected), text(&actual)));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Cookie-less files decode as pinned GNU decodes them: detection, then the
// ISO-2022 codec or raw bytes as eight-bit characters.
#[test]
fn insert_file_contents_decodes_as_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-insert-refuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A cookie-less Latin-1 file reads as in pinned GNU: GNU's walk rejects
    // the ISO-2022 categories and finds iso-latin-1 (VM2-FILEIO1).
    let latin = dir.join("latin.txt");
    std::fs::write(&latin, b"caf\xe9\n").unwrap();
    let probe = format!("(with-temp-buffer (insert \"keep\") (goto-char 3) (list (cadr (insert-file-contents {:?})) (buffer-substring-no-properties 1 (point-max)) (point) last-coding-system-used (get-text-property 3 'charset)))", latin.to_str().unwrap());
    assert_eq!(vm.eval_source(&probe).unwrap().display().unwrap(), "(5 \"kecafé\\nep\" 3 iso-latin-1-unix iso-8859-1)");
    // GNU's walk finds iso-2022-7bit, decoded by the ISO-2022 codec; raw
    // bytes GNU keeps as eight-bit characters land in the buffer the same
    // way (VM2-RAWTEXT1). Pinned GNU's answers, the file name aside; the
    // text without properties, as the codec marks the invalid JIS pair
    // "b\n" with a charset property GNU does not (VM2-CODING-ISO2022-CHARSET).
    let cases: [(&[u8], &str, &str); 3] = [
        (b"a\x1b$Bb\n", "3) \"keab\nep\" 3 nil nil t", "3) 3 t t"),
        (b"\xe9\0\xff\0", "4) \"ke\\351\u{0}\\377\u{0}ep\" 3 nil nil t", "4) 4 t t"),
        (b"\xc3", "1) \"ke\\303ep\" 3 nil nil t", "1) 1 t t"),
    ];
    for (index, (bytes, inserted, empty_result)) in cases.into_iter().enumerate() {
        let file = dir.join(format!("case-{index}.txt"));
        std::fs::write(&file, bytes).unwrap();
        let name = format!("{:?}", file.to_str().unwrap());
        let probe = format!("(prin1-to-string (with-temp-buffer (insert \"keep\") (goto-char 3) (buffer-enable-undo) (let ((before buffer-undo-list) (lcsu last-coding-system-used)) (list (condition-case e (insert-file-contents {name}) (error (cadr e))) (buffer-substring-no-properties (point-min) (point-max)) (point) (eq buffer-undo-list before) (eq last-coding-system-used lcsu) enable-multibyte-characters))))");
        let actual: String = serde_json::from_str(&vm.eval_source(&probe).unwrap().display().unwrap()).unwrap();
        assert_eq!(actual, format!("(({name} {inserted})"), "{bytes:?}");
        let empty = format!("(with-temp-buffer (list (condition-case e (insert-file-contents {name}) (error (cadr e))) (buffer-size) enable-multibyte-characters buffer-undo-list))");
        let actual = vm.eval_source(&empty).unwrap().display().unwrap();
        assert_eq!(actual, format!("(({name} {empty_result})"), "empty {bytes:?}");
    }
    // VM2-IFC-HELD1: the decision phase holds the empty buffer's markers, so
    // set-auto-coding-function may not make it multibyte; the markers survive.
    let file = dir.join("held.txt");
    std::fs::write(&file, b"hi\n").unwrap();
    let probe = format!("(with-temp-buffer (let ((m (point-marker)) (set-auto-coding-function (lambda (&rest _) (set-buffer-multibyte t)))) (list (condition-case e (save-excursion (insert-file-contents {:?})) (error (cadr e))) (point) (marker-position m) (buffer-size) enable-multibyte-characters)))", file.to_str().unwrap());
    assert_eq!(vm.eval_source(&probe).unwrap().display().unwrap(), "(\"cannot decode buffer while insert-file-contents decides its coding\" 1 1 0 t)");
    let _ = std::fs::remove_dir_all(&dir);
}

// Where GNU would build a composition glyph string, a static or an
// automatic one in a displayed buffer, find-composition-internal refuses
// (VM2-COMPOSE1) instead of answering nil.
#[test]
fn find_composition_refuses_compositions_it_cannot_build() {
    let mut vm = bootstrapped();
    for (form, kind) in [
        ("(find-composition-internal 0 1 \"e\\u0301x\" nil)", "with automatic composition"),
        ("(progn (set-window-buffer nil (get-buffer-create \"rt-c\")) (set-buffer \"rt-c\") (insert \"e\\u0301x\") (find-composition-internal 1 nil nil nil))", "with automatic composition"),
        ("(let ((s (copy-sequence \"abc\"))) (put-text-property 0 2 'composition '(2 . ?X) s) (with-temp-buffer (find-composition-internal 0 nil s nil)))", "on a static composition"),
        ("(let ((s (copy-sequence \"abc\"))) (put-text-property 1 2 'composition '(1 . ?X) s) (with-temp-buffer (insert \"xxxx\") (find-composition-internal 0 3 s nil)))", "on a static composition"),
        // The property is found below a narrowing, searching back to LIMIT.
        ("(with-temp-buffer (insert \"abc\") (put-text-property 1 2 'composition '(1 . ?X)) (narrow-to-region 2 4) (find-composition-internal 2 1 nil nil))", "on a static composition"),
        ("(with-temp-buffer (insert \"abc\") (put-text-property 1 2 'composition '(1 . ?X)) (narrow-to-region 2 4) (find-composition-internal 3 1 nil nil))", "on a static composition"),
    ] {
        let actual = vm.eval_source(&format!("(condition-case e {form} (error (cadr e)))")).unwrap().display().unwrap();
        assert_eq!(actual, format!("\"Romacs VM find-composition-internal {kind} is unsupported\""), "{form}");
    }
}

#[test]
fn write_region_refuses_unsupported_conversion_before_opening() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-write-refuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let setup = r#"(defvar rt-pre-called nil) (defalias 'rt-pre-write (lambda (_from _to) (setq rt-pre-called t) (goto-char (point-min)) (insert "PRE"))) (define-coding-system 'rt-pre-utf-8 "Pre." :coding-type 'utf-8 :mnemonic ?U :charset-list '(unicode) :pre-write-conversion 'rt-pre-write) (define-coding-system 'rt-tbl-utf-8 "Tbl." :coding-type 'utf-8 :mnemonic ?U :charset-list '(unicode) :encode-translation-table (make-translation-table '((?a . ?b))))"#;
    // An own table, and a standard one that is a list of char-tables.
    let cases = [
        ("(coding-system-for-write 'rt-pre-utf-8)", "PREabc", "pre-write-conversion"),
        ("(coding-system-for-write 'rt-tbl-utf-8)", "bbc", "translation table"),
        ("(coding-system-for-write 'utf-8) (standard-translation-table-for-encode (list (make-translation-table '((?a . ?b)))))", "bbc", "translation table"),
    ];
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    for (index, (coding, gnu_bytes, refusal)) in cases.into_iter().enumerate() {
        let file = dir.join(format!("case-{index}.txt"));
        let write = format!(r#"(let ({coding}) (write-region "abc" nil {:?}))"#, file.to_str().unwrap());
        std::fs::write(&file, b"old\n").unwrap();
        let output = std::process::Command::new(&binary)
            .args(["-Q", "--batch", "--eval", &format!("(progn {setup} {write})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(std::fs::read(&file).unwrap(), gnu_bytes.as_bytes(), "pinned GNU converts {coding}");
        std::fs::write(&file, b"old\n").unwrap();
        let probe = format!("(progn {setup} (list (condition-case e {write} (error (cadr e))) rt-pre-called))");
        let actual = vm.eval_source(&probe).unwrap().display().unwrap();
        assert!(actual.contains(refusal) && actual.ends_with(" nil)"), "{coding}: {actual}");
        assert_eq!(std::fs::read(&file).unwrap(), b"old\n", "{coding} left the destination intact");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// save-restriction in a narrowed unibyte buffer: the saved bounds move as
// GNU's BEGV and ZV markers do across insertions and deletions, and are
// restored on return, error and throw unless the buffer was killed.
#[test]
fn save_restriction_unibyte_matches_gnu() {
    let mut vm = bootstrapped();
    let setup = r#"(defmacro rt-ub (&rest body)
  `(with-temp-buffer (set-buffer-multibyte nil) (insert "abcdef") (narrow-to-region 3 5) (goto-char 4)
     (list (condition-case e (progn ,@body) (error (list 'E e))) (point-min) (point-max) (point) (save-restriction (widen) (buffer-string)))))"#;
    let source = r#"(prin1-to-string
  (list
   (rt-ub (save-restriction (widen) (goto-char 1) (insert "B") (goto-char 4) (insert "S") (goto-char 7) (insert "E") (goto-char 9) (insert "A") (list (point-min) (point-max))))
   (rt-ub (save-restriction (narrow-to-region 4 4) (insert "in") (buffer-string)))
   (rt-ub (save-restriction (widen) (delete-region 2 4)))
   (rt-ub (save-restriction (widen) (delete-region 4 6)))
   (rt-ub (save-restriction (widen) (delete-region 1 7)))
   (rt-ub (save-restriction (widen) (narrow-to-region 1 2) (error "boom")))
   (rt-ub (catch 'out (save-restriction (widen) (goto-char 6) (insert "x") (throw 'out 'thrown))))
   (rt-ub (save-restriction (narrow-to-region 4 5) (save-restriction (widen) (goto-char 1) (insert "N")) (list (point-min) (point-max))))
   (rt-ub (save-restriction (widen) (goto-char 7) (point)))
   (rt-ub (let ((b (current-buffer))) (prog1 (save-restriction (widen) (set-buffer (get-buffer-create " rt-other")) (list 'other (point-min))) (set-buffer b))))
   (let ((b (generate-new-buffer " rt-ukill"))) (with-current-buffer b (set-buffer-multibyte nil) (insert "abc") (narrow-to-region 2 3)) (list (with-current-buffer b (save-restriction (kill-buffer b) 'done)) (buffer-live-p b)))))"#;
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", setup, "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    vm.eval_source(setup).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
    // Converting the buffer inside the form carries the saved bounds, as
    // GNU's markers do.
    let converted = r#"(prin1-to-string (with-temp-buffer (set-buffer-multibyte nil) (insert "abc") (narrow-to-region 2 3) (list (condition-case e (save-restriction (widen) (set-buffer-multibyte t)) (error (cadr e))) (point-min) (point-max) enable-multibyte-characters)))"#;
    let output = std::process::Command::new(std::env::var("ROMACS_GNU_ORACLE").unwrap())
        .args(["-Q", "--batch", "--eval", &format!("(princ {converted})")]).output().unwrap();
    let expected = String::from_utf8(output.stdout).unwrap();
    assert_eq!(expected, "(t 2 3 t)");
    let actual = eval_printed(&mut vm, converted).unwrap();
    assert_eq!(actual, expected);
}

// save-excursion and buffer-substring in a unibyte buffer, which holds no
// markers: the saved point moves as GNU's left-biased excursion marker does
// and is restored on return, error and throw unless the buffer was killed;
// substrings are unibyte. GNU's coding decision runs set-auto-coding there.
#[test]
fn save_excursion_unibyte_matches_gnu() {
    let mut vm = bootstrapped();
    let setup = r#"(defmacro rt-ux (&rest body)
  `(with-temp-buffer (set-buffer-multibyte nil) (insert "ab\351def") (goto-char 4)
     (list (condition-case e (progn ,@body) (error (list 'E e))) (point) (buffer-string))))"#;
    let source = r#"(prin1-to-string
  (list
   (rt-ux (save-excursion (goto-char 1) (insert "B") (point)))
   (rt-ux (save-excursion (insert "S") (point)))
   (rt-ux (save-excursion (goto-char 2) (delete-region 2 5) (point)))
   (rt-ux (save-excursion (goto-char 5) (delete-region 5 7)))
   (rt-ux (save-excursion (narrow-to-region 1 2) (goto-char 1)) (list (point-min) (point-max)))
   (rt-ux (save-excursion (goto-char 6) (error "boom")))
   (rt-ux (catch 'out (save-excursion (goto-char 6) (save-excursion (goto-char 2) (insert "n")) (throw 'out (point)))))
   (rt-ux (let ((b (current-buffer))) (save-excursion (set-buffer (get-buffer-create " rt-ux-other")) (insert "zz")) (eq b (current-buffer))))
   (rt-ux (list (buffer-substring 2 4) (multibyte-string-p (buffer-substring 2 4)) (progn (goto-char 1) (re-search-forward "\\(\351\\)d" nil t) (match-string 1))))
   (let ((b (generate-new-buffer " rt-ux-kill")) (o (get-buffer-create " rt-ux-survivor"))) (with-current-buffer b (set-buffer-multibyte nil) (insert "abc")) (list (with-current-buffer b (save-excursion (kill-buffer b) (set-buffer o) 'done)) (buffer-live-p b)))))"#;
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", setup, "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    vm.eval_source(setup).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
}

// The runtime pieces Gnosis reaches, on the full loadup chain.
#[test]
fn daily_driver_load_slice_matches_gnu() {
    let mut vm = bootstrapped();
    let scratch = std::env::temp_dir().join(format!("rt-recursive-load-{}.el", std::process::id()));
    std::fs::write(&scratch, ";;; -*- lexical-binding: t -*-\n(defvar rt-n 0)\n(setq rt-n (1+ rt-n))\n(when (< rt-n 10) (load load-file-name nil t t))\n").unwrap();
    let recursive = format!("(list (condition-case e (load {:?} nil t t) (error (list (car e) (cadr e) (length (cddr e))))) rt-n)", scratch.to_str().unwrap());
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let mut failures = Vec::new();
    for expression in cases::DAILY_DRIVER.iter().copied().chain([recursive.as_str()]) {
        // As character codes: the printed text may hold raw bytes.
        let source = format!("(string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err)))))");
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = String::from_utf8(output.stdout).unwrap();
        let actual = eval_display(&mut vm, &source).unwrap();
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {}\n  Romacs {}", text(&expected), text(&actual)));
        }
    }
    let _ = std::fs::remove_file(&scratch);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// insdel.c and undo.c's records under GNU's own undo (simple.el): typed,
// deleted and killed text undoes to GNU's states, and the command loop's
// boundaries and amalgamation give GNU's buffer-undo-list.
#[test]
fn edit_undo_matches_gnu() {
    let mut vm = bootstrapped();
    let expressions = [
        r#"(with-temp-buffer (buffer-enable-undo) (insert "hello") (undo-boundary) (insert " world") (undo-boundary) (goto-char 3) (delete-char 2) (undo-boundary) (put-text-property 1 3 'face 'bold) (undo-boundary) (let ((states (list (buffer-string))) (last-command nil)) (undo) (setq states (cons (buffer-string) states)) (let ((last-command 'undo)) (undo) (setq states (cons (buffer-string) states)) (undo) (setq states (cons (buffer-string) states)) (undo) (setq states (cons (buffer-string) states))) (list (nreverse states) (point) (buffer-modified-p))))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (insert "abcdef") (undo-boundary) (let ((m (copy-marker 3)) (n (copy-marker 4 t))) (delete-region 2 5) (undo-boundary) (primitive-undo 1 (cdr buffer-undo-list)) (list (buffer-string) (marker-position m) (marker-position n) (point))))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (insert "one two") (undo-boundary) (erase-buffer) (undo-boundary) (insert-before-markers "Z") (undo-boundary) (let ((last-command nil)) (undo) (let ((last-command 'undo)) (undo)) (list (buffer-string) (point))))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (insert "aXbXc") (undo-boundary) (subst-char-in-region 1 6 ?X ?Y) (list (buffer-string) buffer-undo-list (progn (undo-boundary) (primitive-undo 1 (cdr buffer-undo-list)) (buffer-string))))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (let ((log nil)) (add-hook 'after-change-functions (lambda (b e l) (push (list b e l) log)) nil t) (insert "abc") (undo-boundary) (delete-region 1 3) (undo-boundary) (primitive-undo 1 (cdr buffer-undo-list)) (list (buffer-string) (nreverse log) buffer-undo-list)))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (dotimes (i 5) (insert "x")) (indent-to 12) (move-to-column 3 t) (insert "\t") (move-to-column 10 t) (undo-boundary) (list (buffer-string) buffer-undo-list (progn (primitive-undo 1 (cdr buffer-undo-list)) (buffer-string))))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (let ((log nil)) (add-hook 'before-change-functions (lambda (b e) (push (list 'before b e) log)) nil t) (insert "abc") (kill-region 1 3) (yank) (list (buffer-string) (car kill-ring) (nreverse log) buffer-undo-list)))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (insert "ab") (setq buffer-undo-list t) (insert "cd") (list buffer-undo-list (progn (buffer-enable-undo) (insert "e") buffer-undo-list)))"#,
        r#"(with-temp-buffer (buffer-enable-undo) (insert "abcdef") (undo-boundary) (setq buffer-undo-list nil) (let ((log nil)) (add-hook 'before-change-functions (lambda (b e) (narrow-to-region 4 6)) nil t) (list (condition-case e (delete-region 1 3) (error e)) buffer-undo-list (progn (setq before-change-functions nil) (widen) (primitive-undo 1 buffer-undo-list) (buffer-string)))))"#,
    ];
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let gnu = |source: &str| {
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", source]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let mut failures = Vec::new();
    for expression in expressions {
        let source = format!("(string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err)))))");
        let expected = gnu(&format!("(prin1 {source})"));
        let actual = eval_display(&mut vm, &source).unwrap();
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {}\n  Romacs {}", text(&expected), text(&actual)));
        }
    }
    // Typing in the command loop: GNU's keys as one keyboard macro, each
    // command's state taken by post-command-hook (command_loop_1 also runs
    // it once on entry, hence the last nine); Romacs's keys through its
    // command boundary. The states print at the end, as the undo entries
    // they share keep growing.
    let state = "(setq rt-states (cons (list (buffer-string) (point) buffer-undo-list) rt-states))";
    let keys: [i64; 9] = [97, 98, 99, 127, 100, 2, 101, 67_108_911, 67_108_911];
    let script = format!("(progn (switch-to-buffer (get-buffer-create \"typing\")) (buffer-enable-undo) (defvar rt-states nil) (add-hook 'post-command-hook (lambda () {state})) (execute-kbd-macro (kbd \"a b c DEL d C-b e C-/ C-/\")) (prin1 (string-to-list (prin1-to-string (last (nreverse rt-states) 9)))))");
    let expected = gnu(&script);
    vm.eval_source("(progn (switch-to-buffer (get-buffer-create \"typing\")) (buffer-enable-undo) (defvar rt-states nil))").unwrap();
    for code in keys {
        let outcome = vm.command_event(romacs_vm::CommandEvent::Character(code)).unwrap();
        assert!(outcome.signal.is_none(), "{code}: {:?}", outcome.signal);
        vm.eval_source(state).unwrap();
    }
    let actual = vm.eval_source("(string-to-list (prin1-to-string (nreverse rt-states)))").unwrap().display().unwrap();
    if actual != expected {
        failures.push(format!("typing\n  GNU    {}\n  Romacs {}", text(&expected), text(&actual)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// process.c wait_reading_process_output runs keyboard.c's timer_check: GNU's
// timer.el timers fire inside accept-process-output and sleep-for, and
// with-timeout can end a wait for a process that never answers.
#[test]
fn process_waits_run_timers_like_gnu() {
    let mut vm = bootstrapped();
    let source = r#"(prin1-to-string
 (progn (setq default-directory (file-name-as-directory (getenv "TMPDIR")))
 (list (let ((x 0)) (run-at-time 0.02 nil (lambda () (setq x 1))) (while (= x 0) (accept-process-output nil 0.01)) x)
       (let ((n 0)) (let ((tm (run-at-time 0 0.01 (lambda () (setq n (1+ n)))))) (while (< n 3) (sleep-for 0.01)) (cancel-timer tm)) (list (>= n 3) timer-list))
       (let ((p (make-process :name "never" :command (list "sleep" "10") :connection-type 'pipe :noquery t)))
         (prog1 (with-timeout (0.05 'timed-out) (accept-process-output p) 'answered) (delete-process p)))
       (let ((y nil)) (run-at-time 0 nil (lambda () (setq y (current-buffer)))) (with-temp-buffer (accept-process-output nil 0.02)) (bufferp y))
       (let ((log nil)) (run-at-time 0 nil (lambda () (error "timer boom"))) (accept-process-output nil 0.02) timer-list))))"#;
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
}

// keyboard.c timer_check and timer_check_2 through timer.el's
// timer-event-handler: ripe timers run in due order within each wait, a timer
// may wait in turn (its sit-for runs the timers due meanwhile), a timer that
// reactivates itself is checked again, and a wait inside Lisp is not idle, so
// idle timers wait and `current-idle-time' stays nil. Pinned GNU's answers.
#[test]
fn timer_order_in_waits_matches_gnu() {
    let mut vm = bootstrapped();
    let source = r"(prin1-to-string
 (list (let ((log nil))
         (run-at-time 0.03 nil (lambda () (push 'c log)))
         (run-at-time 0.01 nil (lambda () (push 'a log)))
         (run-at-time 0.02 nil (lambda () (push 'b log)))
         (sleep-for 0.06)
         (nreverse log))
       (let ((log nil))
         (run-at-time 0 nil (lambda () (push 'outer log) (sit-for 0.04) (push 'outer-done log)))
         (run-at-time 0.01 nil (lambda () (push 'inner log)))
         (accept-process-output nil 0.08)
         (nreverse log))
       (let ((n 0) (tm (timer-create)))
         (timer-set-time tm nil)
         (timer-set-function tm (lambda () (setq n (1+ n)) (if (< n 3) (timer-activate tm))))
         (timer-activate tm)
         (accept-process-output nil 0)
         (prog1 n (cancel-timer tm)))
       (let ((log nil))
         (let ((idle (run-with-idle-timer 0 nil (lambda () (push 'idle log)))))
           (run-at-time 0 nil (lambda () (push (list 'ordinary (current-idle-time)) log)))
           (accept-process-output nil 0.03)
           (sit-for 0.02)
           (cancel-timer idle))
         (list (nreverse log) (current-idle-time)))))";
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let actual = eval_printed(&mut vm, source).unwrap();
    assert_eq!(actual, expected);
}

// fileio.c Fcopy_file, Fadd_name_to_file, Fmake_symbolic_link and
// Fset_file_times, dired.c Ffile_name_all_completions, and the files.el
// callers that reach them, on the loadup chain. Each case runs in DIR, a
// fresh copy of one fixture; its printed value and DIR afterwards (names,
// kinds, link targets, contents, modes, link counts and any time not
// "now") must be pinned GNU's.
#[test]
fn file_names_links_and_copies_match_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-file-links-{}", std::process::id()));
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let directory = format!("{}/", dir.display());
    // GNU truncates a copy's destination before finding it is the source,
    // emptying the source; Romacs signals the same error with the source
    // intact (ledger/divergences/VM2-COPY-FILE-SAME-FILE.md). For these the
    // value is GNU's, and so is the directory but for a's times and contents,
    // which are the fixture's; a's mode and link count stay GNU's.
    let keeps_source = [r#"(copy-file "a" "a" t)"#];
    let mut failures = Vec::new();
    for &expression in cases::LINKS {
        let source = format!("(progn (setq default-directory {directory:?}) (string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err))))))");
        // The untouched tree, read from a fixture of its own: reading moves
        // access times, so the fixture is made again before each run.
        let mut untouched = vec![];
        if keeps_source.contains(&expression) { files::links(&dir); files::links_snapshot(&dir, &dir, &mut untouched); }
        files::links(&dir);
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut expected = (String::from_utf8(output.stdout).unwrap(), vec![]);
        files::links_snapshot(&dir, &dir, &mut expected.1);
        // An entry is "NAME MODE nLINKS TIMES... CONTENTS": a's name, mode and
        // link count stay GNU's, its times and contents are the fixture's.
        if keeps_source.contains(&expression) {
            let kept = untouched.iter().find(|e| e.starts_with("a ")).and_then(|e| e.splitn(4, ' ').nth(3));
            if let Some(kept) = kept {
                for entry in &mut expected.1 {
                    if entry.starts_with("a ") {
                        let head: Vec<&str> = entry.splitn(4, ' ').take(3).collect();
                        *entry = format!("{} {kept}", head.join(" "));
                    }
                }
            }
        }
        files::links(&dir);
        let mut actual = (eval_display(&mut vm, &source).unwrap(), vec![]);
        files::links_snapshot(&dir, &dir, &mut actual.1);
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {} {:?}\n  Romacs {} {:?}", text(&expected.0), expected.1, text(&actual.0), actual.1));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// fileio.c's DEFUNs that Romacs lacked, each against pinned GNU (built
// with libacl, without libselinux), in a fixture DIR whose files, links
// and modes afterwards are compared too: ACLs (a plain file, a directory,
// one with named entries made by setfacl, and an unreadable path),
// SELinux contexts, `access-file', `file-newer-than-file-p',
// `directory-files-and-attributes', the stream and sync DEFUNs, the
// auto-save state, `do-auto-save' and the backup `save-buffer' makes.
#[test]
fn fileio_defuns_match_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("fileio-defuns-{}", std::process::id()));
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let directory = format!("{}/", dir.display());
    let mut failures = Vec::new();
    for &expression in cases::FILE_IO {
        let source = format!("(progn (setq default-directory {directory:?}) (string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err))))))");
        files::file_io(&dir);
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut expected = (String::from_utf8(output.stdout).unwrap(), vec![]);
        files::file_io_snapshot(&dir, &dir, &mut expected.1);
        files::file_io(&dir);
        let mut actual = (eval_display(&mut vm, &source).unwrap_or_else(|e| e), vec![]);
        files::file_io_snapshot(&dir, &dir, &mut actual.1);
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {} {:?}\n  Romacs {} {:?}", text(&expected.0), expected.1, text(&actual.0), actual.1));
        }
    }
    files::clear_locked(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// File name handlers, as GNU dispatches them. Tramp's completion handler
// claims single-component names such as "/home" for `expand-file-name' and
// declines through `tramp-run-real-handler'; every primitive that expands
// such a name must then do what GNU does. RT-H logs each operation it is
// asked for and declines the same way, so each primitive's dispatch, the
// names it passes, and `inhibit-file-name-operation' are compared with
// pinned GNU's, along with the values and DIR's files afterwards.
#[test]
fn file_name_handlers_match_gnu() {
    // Each case runs under RT-H with an empty log and yields (VALUE LOG).
    const HANDLER: &str = r"(progn (defvar rt-log nil) (defvar rt-expanding nil) (defun rt-h (op &rest args) (push (cons op args) rt-log) (when (eq op 'expand-file-name) (run-hooks 'rt-expanding)) (let ((inhibit-file-name-handlers (cons 'rt-h (and (eq inhibit-file-name-operation op) inhibit-file-name-handlers))) (inhibit-file-name-operation op)) (apply op args))))";
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("fnhandlers-{}", std::process::id()));
    let cases: Vec<String> = cases::HANDLED.iter().map(|form| format!(
        "(let ((file-name-handler-alist (cons '(\"rt-h\" . rt-h) file-name-handler-alist))) (setq rt-log nil) (let ((value {form})) (list value (reverse rt-log))))"))
        .chain([
            // Single-component declining handler, as TRAMP's completion handler used to install (LISP-TRAMP).
            r#"(let ((file-name-handler-alist (cons '("\\`/[^/]+\\'" . rt-h) file-name-handler-alist))) (list (find-file-name-handler "/home" 'expand-file-name) (file-symlink-p "/bin") (file-truename "/bin") (file-attribute-type (file-attributes "/bin")) (file-accessible-directory-p "/tmp") (file-name-case-insensitive-p "/home") (file-exists-p "/home") (file-directory-p "/tmp") (consp (file-system-info "/tmp")) (and (member "bin" (directory-files "/usr")) t) (with-temp-buffer (condition-case e (insert-file-contents "/tmp") (error (car e))))))"#.to_owned(),
            // M-x's command-completion-default-include-p asks each command's
            // completion predicate; loaddefs installs `file-notify-handle-event''s.
            r"(list (function-get 'file-notify-handle-event 'completion-predicate) (command-completion-default-include-p 'file-notify-handle-event (current-buffer)))".to_owned(),
        ]).collect();
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let directory = format!("{}/", dir.display());
    let mut failures = Vec::new();
    for expression in &cases {
        let source = format!("(progn {HANDLER} (setq default-directory {directory:?}) (string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err))))))");
        files::handlers(&dir);
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let expected = (String::from_utf8(output.stdout).unwrap(), files::handlers_snapshot(&dir));
        files::handlers(&dir);
        let value = eval_display(&mut vm, &source).unwrap_or_else(|e| e);
        let actual = (value, files::handlers_snapshot(&dir));
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {} {:?}\n  Romacs {} {:?}", text(&expected.0), expected.1, text(&actual.0), actual.1));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// default-directory is GNU's per-buffer C variable (buffer.c:5426): always
// local, inherited by new buffers, kept by kill-all-local-variables, and
// what every file primitive expands against, so a `let' of it redirects
// them; expand-file-name follows fileio.c's rules and handlers, so a
// `/:'-quoted directory reaches file-name-non-special. Each case runs with
// default-directory DIR, a fresh copy of one fixture; every write names a
// subdirectory that exists only there, so a wrong base cannot touch the
// process directory. Its printed value and DIR afterwards must be pinned
// GNU's.
#[test]
fn default_directory_and_expansion_match_gnu() {
    let mut vm = bootstrapped();
    let dir = std::env::temp_dir().join(format!("rt-default-directory-{}", std::process::id()));
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let directory = format!("{}/", dir.display());
    let mut failures = Vec::new();
    for &expression in cases::DIRECTORIES {
        let source = format!("(progn (setq default-directory {directory:?}) (string-to-list (prin1-to-string (condition-case err {expression} (error (list 'signal err))))))");
        files::directories(&dir);
        let output = std::process::Command::new(&binary).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut expected = (String::from_utf8(output.stdout).unwrap(), vec![]);
        files::directories_snapshot(&dir, &dir, &mut expected.1);
        files::directories(&dir);
        let mut actual = (eval_display(&mut vm, &source).unwrap_or_else(|e| e), vec![]);
        files::directories_snapshot(&dir, &dir, &mut actual.1);
        if actual != expected {
            failures.push(format!("{expression}\n  GNU    {} {:?}\n  Romacs {} {:?}", text(&expected.0), expected.1, text(&actual.0), actual.1));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// What a GNU test file sees before it loads: GNU's dump preloads indent,
// font-lock, paragraphs, fringe (`define-fringe-bitmap' without a window
// system), image and vc-hooks, and startup's command-line initializes the
// delayed standard values. `cl-deftype' dispatch is cl-lib's
// method, which GNU's cl-lib.elc defines because cl-generic is dumped.
#[test]
fn ert_bootstrap_preloads_match_gnu() {
    let mut vm = bootstrapped();
    let source = "(progn (require 'cl-lib) (cl-deftype rt-digit () '(integer 0 9)) (cl-defgeneric rt-kind (x)) (cl-defmethod rt-kind ((_x rt-digit)) 'digit) (cl-defmethod rt-kind (_x) 'other) (prin1-to-string (list (mapcar #'fboundp '(define-fringe-bitmap font-lock-add-keywords move-to-left-margin)) (mapcar #'boundp '(use-hard-newlines vc-directory-exclusion-list)) (consp image-load-path) custom-delayed-init-variables (rt-kind 3) (rt-kind 30))))";
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(binary).args(["-Q", "--batch", "--eval", &format!("(princ {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let printed = eval_display(&mut vm, source).unwrap_or_else(|e| e);
    let actual: String = serde_json::from_str(&printed).unwrap_or(printed);
    assert_eq!(actual, expected);
}
