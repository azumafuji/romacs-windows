//! `get`, and `function-get` through it, read `overriding-plist-environment`
//! first, where the byte compiler keeps the properties a file being compiled
//! puts (romacs#374), against pinned GNU. As GNU's `Fget`, a nil there is
//! no override: the symbol's own plist answers.
include!("support/eval_printed.rs");
#[path = "support/gnu_lisp.rs"]
mod gnu_lisp;
#[path = "support/gnu_batch.rs"]
mod gnu_batch;

/// A compiled call site sees the environment nil, bound, then nil again;
/// then `get` by `funcall`, `function-get` through an alias, an entry for
/// another symbol or property, and a nil override.
const PROBE: &str = r"(progn
  (put 'pe-sym 'p 1)
  (defalias 'pe-alias 'pe-sym)
  (defun pe-get (s k) (get s k))
  (list (pe-get 'pe-sym 'p)
        (let ((overriding-plist-environment '((pe-sym p 2)))) (pe-get 'pe-sym 'p))
        (pe-get 'pe-sym 'p)
        (let ((overriding-plist-environment '((pe-sym p 3)))) (funcall #'get 'pe-sym 'p))
        (let ((overriding-plist-environment '((pe-sym p 4)))) (list (function-get 'pe-sym 'p) (function-get 'pe-alias 'p)))
        (let ((overriding-plist-environment '((pe-alias q 5)))) (function-get 'pe-alias 'q))
        (let ((overriding-plist-environment '((other p 9) (pe-sym q 9)))) (get 'pe-sym 'p))
        (let ((overriding-plist-environment '((pe-sym p nil)))) (list (get 'pe-sym 'p) (function-get 'pe-sym 'p)))
        overriding-plist-environment))";

#[test]
fn get_reads_the_overriding_plist_environment_as_pinned_gnu() {
    let expected = gnu_batch::outputs(&[format!("(prin1 {PROBE})")]).remove(0);
    let mut vm = gnu_lisp::gnu_lisp(&[]);
    let actual = eval_printed(&mut vm, &format!("(prin1-to-string {PROBE})"));
    assert_eq!(actual, Ok(expected));
    // Pinned GNU recurses until it crashes here: signalling reads the
    // condition's plist through `get` and meets the same environment.
    let refused = vm.eval_source("(prin1-to-string (let ((overriding-plist-environment 5)) (condition-case e (get 'pe-sym 'p) (error e))))");
    assert_eq!(refused.and_then(romacs_vm::Local::display).as_deref(), Ok(r#""(wrong-type-argument listp 5)""#));
}

/// While a buffer compiles, `function-put` files its symbol as the reader
/// positioned it; a `get` with another occurrence, positioned elsewhere or
/// bare, is `eq` to it and finds the entry.
const POSITIONED: &str = r#"(progn
  (require 'bytecomp)
  (defvar pe-seen nil)
  (defmacro pe-probe (s) (setq pe-seen (list (get s 'p1) (get s 'p2) (function-get s 'p1) (get 'pe-pos 'p1))) nil)
  (with-temp-buffer
    (insert "(function-put 'pe-pos 'p1 t)\n(function-put 'pe-pos 'p2 t)\n(pe-probe pe-pos)\n")
    (let ((byte-compile-warnings nil)) (byte-compile-from-buffer (current-buffer)))
    pe-seen))"#;

#[test]
fn get_finds_a_positioned_symbol_entry_as_pinned_gnu() {
    let expected = gnu_batch::outputs(&[format!("(prin1 {POSITIONED})")]).remove(0);
    assert_eq!(expected, "(t t t t)");
    let mut vm = gnu_lisp::gnu_lisp(&[]);
    let actual = eval_printed(&mut vm, &format!("(prin1-to-string {POSITIONED})"));
    assert_eq!(actual, Ok(expected));
}
