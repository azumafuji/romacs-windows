//! The reader interns into the obarray `obarray` holds, as GNU's does: a
//! `let` of another obarray around `read`, `read-from-string` or a read
//! from a buffer or a marker leaves the initial obarray untouched
//! (romacs#401), against pinned GNU.
#[path = "support/gnu_batch.rs"]
mod gnu_batch;
use romacs_vm::Vm;
include!("support/eval_printed.rs");

/// Each source's symbols read under a fresh obarray: what the read gave,
/// whether the initial obarray then holds the name, and whether the fresh
/// one does and gave that symbol.
const PROBE: &str = r###"(let* ((ob (obarray-make))
       (here (lambda (name read) (list read (intern-soft name) (eq read (intern-soft name ob))))))
  (list (funcall here "rob-zz-string" (let ((obarray ob)) (read "rob-zz-string")))
        (funcall here "rob-zz-from" (let ((obarray ob)) (car (read-from-string "rob-zz-from"))))
        (let ((b (get-buffer-create "rob")))
          (save-current-buffer (set-buffer b) (insert "rob-zz-buffer rob-zz-marker") (goto-char (point-min)))
          (list (funcall here "rob-zz-buffer" (let ((obarray ob)) (read b)))
                (funcall here "rob-zz-marker" (let ((obarray ob)) (read (save-current-buffer (set-buffer b) (point-marker)))))))
        (let ((obarray ob))
          (list (eq (read "nil") nil) (eq (read "t") t) (eq (car (read "(quote x)")) 'quote) (eq (car (read "'x")) 'quote)
                (eq (read "##") (intern-soft "" ob)) (eq (read "#_rob-zz-under") (intern-soft "rob-zz-under" ob))
                (intern-soft "rob-zz-uninterned" ob) (read "#:rob-zz-uninterned") (intern-soft "rob-zz-uninterned" ob)
                (let ((x (read "(rob-zz-twice rob-zz-twice)"))) (eq (car x) (car (cdr x))))
                (read "(12 1.5 \"s\")")))
        (intern-soft "rob-zz-under") (intern-soft "rob-zz-twice")
        (eq (read "rob-zz-plain") (intern-soft "rob-zz-plain"))
        (let ((obarray 5)) (list (read "12") (condition-case e (read "rob-zz-bad") (error e))))
        (intern-soft "rob-zz-bad")))"###;

#[test]
fn reads_intern_into_the_bound_obarray_as_pinned_gnu() {
    let expected = gnu_batch::outputs(&[format!("(prin1 {PROBE})")]).remove(0);
    let mut vm = Vm::new();
    let actual = eval_printed(&mut vm, &format!("(prin1-to-string {PROBE})"));
    assert_eq!(actual, Ok(expected));
}
