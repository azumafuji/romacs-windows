//! `search-spaces-regexp` (romacs#337): a run of spaces in a regexp
//! matches what the variable's regexp matches, as GNU's `compile_pattern`
//! reads it (regex-emacs.c `regex_compile`, `case ' '`), and the compiled
//! pattern cache is keyed by it. Every expected value is pinned GNU's
//! (45b0f769), from `$ROMACS_GNU_ORACLE --batch`.
use romacs_vm::Vm;
include!("support/eval_or_error.rs");
#[path = "support/gnu_lisp.rs"]
mod gnu_lisp;

fn vm() -> Vm {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm
}

/// `string-match' of PATTERN in SUBJECT with `search-spaces-regexp' bound
/// to SPACES (a Lisp form), and the match data, or the error.
fn matched(vm: &mut Vm, spaces: &str, pattern: &str, subject: &str) -> String {
    eval(vm, &format!("(let ((search-spaces-regexp {spaces})) (condition-case e (list (string-match {pattern:?} {subject:?}) (match-data)) (error e)))"))
}

#[test]
fn spaces_match_what_search_spaces_regexp_matches() {
    let mut vm = vm();
    let ws = "\"[ \\t]+\"";
    for (spaces, pattern, subject, gnu) in [
        (ws, "a b", "a   b", "(0 (0 5))"),
        // A run is replaced whole.
        (ws, "a  b", "a \t b", "(0 (0 5))"),
        // Not in a bracket expression, not escaped.
        (ws, "a[ ]b", "a  b", "(nil (0 5))"),
        (ws, "a[ ]b", "a b", "(0 (0 3))"),
        (ws, "a\\ b", "a  b", "(nil (0 3))"),
        // An escaped backslash leaves the space after it a space.
        (ws, "a\\\\ b", "a\\  b", "(0 (0 5))"),
        (ws, "[[:space:] ]x b", " x  b", "(0 (0 5))"),
        (ws, "[] ]x b", " x  b", "(0 (0 5))"),
        // Before a repetition the run stays literal.
        (ws, "a *b", "a   b", "(0 (0 5))"),
        (ws, "a  *b", "ab", "(nil (0 5))"),
        (ws, "a ?b", "ab", "(0 (0 2))"),
        (ws, "a +b", "a  b", "(0 (0 4))"),
        (ws, "a \\{2\\}b", "a  b", "(0 (0 4))"),
        // The character after \s and \c is theirs.
        (ws, "a\\s b", "a b", "(0 (0 3))"),
        (ws, "a\\s b", "a  b", "(nil (0 3))"),
        (ws, "\\c b", "x b", "(nil (0 3))"),
        (ws, "\\(?: \\)b", "  b", "(0 (0 3))"),
        (ws, "\\_<a b", "a  b", "(0 (0 4))"),
        (ws, " ", "x  y", "(1 (1 3))"),
        (ws, "a \\| b", "  b", "(0 (0 3))"),
        (ws, "a b", "a\tb", "(0 (0 3))"),
        ("\"\\\\s-+\"", "a b", "a\t b", "(0 (0 4))"),
        // The regexp is read raw: its group is numbered, its alternative
        // alternates in the pattern.
        ("\"\\\\([ \\t]+\\\\)\"", "a b\\(c\\)", "a  bc", "(0 (0 5 1 3 4 5))"),
        ("\"\\\\(?:[ \\t]+\\\\)\"", "a b\\(c\\)", "a  bc", "(0 (0 5 4 5))"),
        // Only a string is read (a failed match keeps the data before it).
        ("'foo", "a b", "a   b", "(nil (0 5 4 5))"),
        ("5", "a b", "a b", "(0 (0 3))"),
        ("\"x\\\\|y\"", "a b", "zyb", "(1 (1 3))"),
    ] {
        assert_eq!(matched(&mut vm, spaces, pattern, subject), gnu, "{spaces} {pattern:?} in {subject:?}");
    }
}

#[test]
fn buffer_searches_read_it_and_literal_searches_do_not() {
    let mut vm = vm();
    let got = eval(&mut vm, "(let ((search-spaces-regexp \"[ \\t]+\")) (with-temp-buffer (insert \"a   b c  d\")
        (list (progn (goto-char 1) (re-search-forward \"a b\" nil t))
              (progn (goto-char (point-max)) (re-search-backward \"c d\" nil t))
              (progn (goto-char 1) (looking-at \"a b\"))
              (let ((inhibit-changing-match-data t)) (string-match \"c d\" \"c   d\"))
              (progn (goto-char 1) (search-forward \"a b\" nil t))
              (progn (goto-char 1) (looking-at \"a  b\" t))
              (progn (goto-char 1) (posix-search-forward \"a b\" nil t)))))");
    assert_eq!(got, "(6 7 t 0 nil t 6)");
}

#[test]
fn a_changed_value_compiles_the_pattern_anew() {
    let mut vm = vm();
    let got = eval(&mut vm, "(list (let ((search-spaces-regexp \"[ \\t]+\")) (string-match \"a b\" \"a   b\"))
        (let ((search-spaces-regexp nil)) (string-match \"a b\" \"a   b\"))
        (let ((search-spaces-regexp \"[ \\t]+\")) (string-match \"a b\" \"a   b\"))
        (let ((search-spaces-regexp \"x\")) (string-match \"a b\" \"a   b\"))
        (let ((search-spaces-regexp \"x\")) (string-match \"a b\" \"axb\"))
        (let ((s (copy-sequence \"x\"))) (let ((search-spaces-regexp s)) (string-match \"a b\" \"axb\") (aset s 0 ?y) (string-match \"a b\" \"ayb\"))))");
    assert_eq!(got, "(0 nil 0 nil 0 0)");
}

#[test]
fn a_caret_beginning_it_and_a_dollar_ending_it_are_anchors() {
    let mut vm = vm();
    for (spaces, pattern, subject, gnu) in [
        ("\"^x\"", "a b", "a^xb", "nil"),
        ("\"^x\"", "a b", "axb", "nil"),
        ("\"^x\"", "a\n b", "a\nxb", "0"),
        ("\"x$\"", "a b", "ax$b", "nil"),
        ("\"x$\"", "a \nb", "ax\nb", "0"),
        ("\"x\\\\$\"", "a b", "ax$b", "0"),
        ("\"^\"", "a\n b", "a\nb", "0"),
        ("\"\\\\(?:^\\\\)x\\\\|y\"", "a b", "zyb", "1"),
    ] {
        let got = eval(&mut vm, &format!("(let ((search-spaces-regexp {spaces})) (string-match {pattern:?} {subject:?}))"));
        assert_eq!(got, gnu, "{spaces} {pattern:?} in {subject:?}");
    }
}

#[test]
fn isearch_and_replace_lax_whitespace_match_runs_of_whitespace() {
    let mut vm = gnu_lisp::gnu_lisp(&[]);
    let got = eval(&mut vm, "(list
      (with-temp-buffer (insert \"x a   b\") (goto-char 1)
        (let ((isearch-lax-whitespace t) (isearch-regexp nil) (isearch-forward t))
          (list (funcall (isearch-search-fun-default) \"a b\" nil t) (match-beginning 0))))
      (with-temp-buffer (insert \"x a   b\") (goto-char 1)
        (let ((isearch-lax-whitespace nil) (isearch-regexp nil) (isearch-forward t))
          (funcall (isearch-search-fun-default) \"a b\" nil t)))
      (with-temp-buffer (insert \"x a \t b, a b\") (goto-char 1)
        (let ((replace-lax-whitespace t)) (perform-replace \"a b\" \"Z\" nil nil nil)) (buffer-string))
      (with-temp-buffer (insert \"x a \t b, a b\") (goto-char 1)
        (let ((replace-regexp-lax-whitespace t)) (perform-replace \"a b\" \"Z\" nil t nil)) (buffer-string)))");
    assert_eq!(got, "((8 3) nil \"x Z, Z\" \"x Z, Z\")");
}

#[test]
fn a_dollar_before_a_run_and_a_caret_after_it_stay_literal() {
    let mut vm = vm();
    for (spaces, pattern, subject, gnu) in [
        ("\"\"", "a$ ", "a", "nil"),
        ("\"\"", "a$ ", "a$", "0"),
        ("\"\"", " ^a", "a", "nil"),
        ("\"\"", " ^a", "^a", "0"),
        ("\"\"", "a$  b", "a$b", "0"),
        ("\"\"", "a b", "ab", "0"),
        ("\"\"", "a\\$ ", "a$", "0"),
        ("\"\"", "a$ $", "a$", "0"),
        ("\"\"", "^ ^a", "^a", "0"),
        ("\"x\"", "a$ ", "a$x", "0"),
        ("\"\\\\|\"", "a$ b", "a$b", "0"),
        ("\"\\\\(\"", " ^a\\)", "^a", "0"),
        ("\"\\\\)\"", "a$ ", "a$)", "(invalid-regexp \"Unmatched ) or \\\\)\")"),
        // A lone backslash ending it, when a run reads it.
        ("\"x\\\\\"", "a b", "axb", "(invalid-regexp \"Trailing backslash\")"),
        ("\"\\\\\"", "a b", "ab", "(invalid-regexp \"Trailing backslash\")"),
        ("\"x\\\\\"", "a *b", "a b", "0"),
        ("\"x\\\\\\\\\"", "a b", "ax\\b", "0"),
    ] {
        let got = eval(&mut vm, &format!("(let ((search-spaces-regexp {spaces})) (condition-case e (string-match {pattern:?} {subject:?}) (error e)))"));
        assert_eq!(got, gnu, "{spaces} {pattern:?} in {subject:?}");
    }
}

#[test]
fn an_expansion_too_big_is_refused_at_once() {
    let mut vm = vm();
    let started = std::time::Instant::now();
    let got = eval(&mut vm, "(let ((search-spaces-regexp (make-string 1048576 ?x)))
        (condition-case e (string-match (mapconcat #'identity (make-list 8193 \"a\") \" \") \"a\") (error e)))");
    assert_eq!(got, "(invalid-regexp \"Regular expression too big\")");
    assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
    let got = eval(&mut vm, "(mapcar (lambda (n) (let ((search-spaces-regexp (make-string n ?x)))
        (condition-case e (string-match \"a b\" \"a\") (error e)))) '(40000 20000))");
    assert_eq!(got, "((invalid-regexp \"Regular expression too big\") nil)");
}
