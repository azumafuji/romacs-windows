//! Focused regression and bounded-collection tests for `romacs-org--headlines`.
use std::sync::Arc;

use romacs_vm::{QuitSignal, Vm};

include!("support/eval_printed.rs");

const PARITY_DOC: &str = "\
* Root :r:
Body 1.

** Child A :a:
*** Leaf 1 :l1:
Body leaf.

** TODO Child B :b:
* Second :s:

Body 2.
";

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_printed(vm, source).unwrap_or_else(|err| panic!("{source}\n=> {err}"))
}

fn setup_parity_buffer(vm: &mut Vm) {
    vm.install_lisp_prelude().unwrap();
    let code = format!(
        r#"(progn
             (set-buffer (get-buffer-create " *org-limit-parity*"))
             (erase-buffer)
             (insert {PARITY_DOC:?})
             (defun org-limit-node-sig (n)
               (let* ((pl (car (cdr n)))
                      (pa (car (cdr pl)))
                      (par (aref pa 17)))
                 (list (car n)
                       (aref pa 0) (aref pa 4) (aref pa 2) (aref pa 3) (aref pa 5)
                       (plist-get pl :raw-value) (plist-get pl :level)
                       (plist-get pl :tags) (plist-get pl :todo-keyword)
                       (and par (list (car par) (aref (car (cdr (car (cdr par)))) 0))))))
             (defun org-limit-take (lst k)
               (let ((out nil) (i 0))
                 (while (and lst (< i k))
                   (setq out (cons (car lst) out) lst (cdr lst) i (1+ i)))
                 (nreverse out)))
             t)"#
    );
    assert_eq!(eval(vm, &code), "t");
}

#[test]
fn org_headlines_limit_matches_unbounded_prefix_and_ancestry() {
    let mut vm = Vm::new();
    setup_parity_buffer(&mut vm);
    let code = r#"(let* ((cfg (vector '("TODO") '("DONE") nil 0 nil nil "ARCHIVE" "Footnotes" nil))
                         (all-pos (romacs-org--headlines nil nil nil nil 'positions nil))
                         (all-nodes (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil nil nil 'nodes cfg)))
                         (filt-re "^\\*\\{2\\} ")
                         (all-filt-pos (romacs-org--headlines nil nil filt-re nil 'positions nil))
                         (all-filt-nodes (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil filt-re nil 'nodes cfg))))
                    (list (null (romacs-org--headlines nil nil nil 0 'positions nil))
                          (null (romacs-org--headlines nil nil nil 0 'nodes cfg))
                          (null (romacs-org--headlines nil nil nil -3 'positions nil))
                          (null (romacs-org--headlines nil nil filt-re 0 'positions nil))
                          (equal (romacs-org--headlines nil nil nil 1 'positions nil) (org-limit-take all-pos 1))
                          (equal (romacs-org--headlines nil nil nil 3 'positions nil) (org-limit-take all-pos 3))
                          (equal (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil nil 1 'nodes cfg))
                                 (org-limit-take all-nodes 1))
                          (equal (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil nil 3 'nodes cfg))
                                 (org-limit-take all-nodes 3))
                          (equal (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil filt-re 1 'nodes cfg))
                                 (org-limit-take all-filt-nodes 1))
                          (equal (mapcar #'org-limit-node-sig (romacs-org--headlines nil nil filt-re 5 'nodes cfg))
                                 all-filt-nodes)
                          (= (length all-filt-pos) 2)))"#;
    assert_eq!(eval(&mut vm, code), "(t t t t t t t t t t t)");
}

#[test]
fn org_headlines_filtered_limit_handles_sparse_hits_multibyte_and_chunks() {
    let mut vm = Vm::new();
    let code = r#"(progn
                    (set-buffer (get-buffer-create " *org-limit-sparse*"))
                    (erase-buffer)
                    (let ((i 0))
                      (while (< i 400)
                        (insert (format "* Heading %d — αβγ\n" i))
                        (setq i (1+ i))))
                    (goto-char (point-min))
                    (search-forward "Heading 290")
                    (end-of-line)
                    (insert " TARGET-A :hit:")
                    (search-forward "Heading 350")
                    (end-of-line)
                    (insert " TARGET-B :hit:")
                    (let* ((one (romacs-org--headlines nil nil "TARGET-" 1 'positions nil))
                           (two (romacs-org--headlines nil nil "TARGET-" 2 'positions nil))
                           (ci (let ((case-fold-search t))
                                 (romacs-org--headlines nil nil "target-b" 1 'positions nil)))
                           (cs (let ((case-fold-search nil))
                                 (romacs-org--headlines nil nil "target-b" 1 'positions nil)))
                           (none (romacs-org--headlines nil nil "NO-SUCH-HIT" 1 'positions nil))
                           (dense (romacs-org--headlines nil nil "^\\*+ " 300 'positions nil)))
                      (list (length one) (length two) (length ci) (length cs) (length none) (length dense)
                            (equal (car one) (car two))
                            (equal (car ci) (car (cdr two))))))"#;
    assert_eq!(eval(&mut vm, code), "(1 2 1 0 0 300 t t)");
}

#[test]
fn org_headlines_limit_preserves_zeroth_drawer_fallback() {
    let mut vm = Vm::new();
    let fb = eval(
        &mut vm,
        r#"(progn
             (set-buffer (get-buffer-create " *org-limit-fb*"))
             (erase-buffer)
             (insert ":PROPERTIES:\n:ID: doc\n:END:\n* One\n* Two\n")
             (list (romacs-org--headlines nil nil nil 0 'nodes nil)
                   (romacs-org--headlines nil nil nil 1 'nodes nil)
                   (romacs-org--headlines nil nil "^\\*+ " 1 'nodes nil)
                   (length (romacs-org--headlines nil nil "^\\*+ " 1 'positions nil))))"#,
    );
    assert_eq!(fb, "(fallback fallback fallback 1)");
}

#[test]
fn org_headlines_collection_honors_pending_quit() {
    let mut vm = Vm::new();
    let setup = r#"(let ((b (get-buffer-create " *org-limit-quit*"))
                         (i 0))
                     (set-buffer b)
                     (erase-buffer)
                     (while (< i 1200)
                       (insert "* Heading\nBody.\n")
                       (setq i (1+ i)))
                     (romacs-org--headlines)
                     t)"#;
    assert_eq!(eval(&mut vm, setup), "t");
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    for expr in [
        "(romacs-org--headlines nil nil nil nil 'positions nil)",
        "(romacs-org--headlines nil nil nil 600 'nodes nil)",
        r#"(romacs-org--headlines nil nil "NO-MATCH" 1 'positions nil)"#,
    ] {
        vm.enter_busy();
        assert!(signal.interrupt());
        let res = eval_printed(&mut vm, &format!(r#"(progn (set-buffer " *org-limit-quit*") {expr})"#));
        assert!(matches!(res, Err(ref e) if e.contains("quit")), "{expr}: expected quit, got {res:?}");
        vm.leave_busy();
    }
}

// Linux's: it counts instructions, which macOS gives no thread (`romacs-instructions` is nil there).
#[cfg(target_os = "linux")]
#[test]
fn org_headlines_limit_stops_collecting_before_scanning_whole_buffer() {
    let measure = |n: usize, filter: &str| -> f64 {
        let mut vm = Vm::new();
        let setup = format!(
            r#"(progn
                 (set-buffer (get-buffer-create " *org-limit-scale*"))
                 (erase-buffer)
                 (let ((i 0))
                   (while (< i {n})
                     (insert (format "* Heading %d :tag:\nBody.\n" i))
                     (setq i (1+ i))))
                 (romacs-org--headlines nil nil {filter} 1 'nodes nil)
                 t)"#
        );
        assert_eq!(eval(&mut vm, &setup), "t");
        let probe = format!(
            r"(let ((a (romacs-instructions)) (i 0))
                 (while (< i 50)
                   (romacs-org--headlines nil nil {filter} 1 'nodes nil)
                   (setq i (1+ i)))
                 (and a (- (romacs-instructions) a)))"
        );
        let text = eval(&mut vm, &probe);
        text.parse().unwrap_or_else(|_| panic!("no instruction counter (romacs-instructions gave {text})"))
    };

    for (label, filter) in [("unfiltered", "nil"), ("filtered", "\"^\\\\*+ \"")] {
        let small = measure(200, filter);
        let large = measure(4000, filter);
        let ratio = large / small;
        assert!(
            ratio < 2.5,
            "{label} max-count=1 grew {ratio:.2}x from 200 ({small:.0}) to 4000 ({large:.0}) headings"
        );
    }
}
