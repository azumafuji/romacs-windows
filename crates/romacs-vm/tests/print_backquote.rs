//! The printer's backquote shorthands under `print-quoted`: `` `X ``, and
//! inside a backquote `,X` and `,@X`; lists when `print-quoted` is nil
//! (romacs#358), against pinned GNU.
#[path = "support/gnu_batch.rs"]
mod gnu_batch;
use romacs_vm::Vm;
include!("support/eval_printed.rs");

const PROBE: &str = r#"(let ((p (lambda (form) (prin1-to-string form)))
       (cycle (list '\` 1)))
  (setcar (cdr cycle) cycle)
  (list (funcall p (car (read-from-string "`(a ,b ,@c)")))
        (funcall p (car (read-from-string "(f `[,x] '#'g)")))
        (let ((print-quoted nil)) (funcall p (car (read-from-string "(f `(a ,b ,@c) '#'g)"))))
        (funcall p '(\` (a (\` (b (\, (\, c)) (\,@ d))))))
        (funcall p '(\` (\, (\, x))))
        (funcall p '(\` [(\, a) (\, (\, b))]))
        (funcall p '(\, a)) (funcall p '(\,@ a)) (funcall p '(a (\, b)))
        (funcall p '(\` a b)) (funcall p '(\` . a)) (funcall p '(\, \,)) (funcall p '(\` \,)) (funcall p '(\` (\` \,)))
        (funcall p '(a \` b)) (funcall p '(\` (quote (\, a)))) (funcall p '(\` #s(r (\, a))))
        (format "%s" '(\` (a (\, "s"))))
        (let ((print-level 1)) (list (funcall p '(quote (a))) (funcall p '(\` (a))) (funcall p '(\` (\, (a))))))
        (let ((print-level 2)) (funcall p '(\` ((a)))))
        (let ((print-length 1)) (funcall p '(\` (a b))))
        (let ((print-circle t) (x (list 1))) (funcall p (list '\` (list x x))))
        (let ((print-circle t)) (funcall p cycle))))"#;

#[test]
fn backquote_forms_print_as_pinned_gnu() {
    let expected = gnu_batch::outputs(&[format!("(prin1 {PROBE})")]).remove(0);
    let mut vm = Vm::new();
    let actual = eval_printed(&mut vm, &format!("(prin1-to-string {PROBE})"));
    assert_eq!(actual, Ok(expected));
}
