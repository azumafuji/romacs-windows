;;; romacs-compile-passes-tests.el --- The file compiler's source passes -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-compile)

(defun romacs-compile-passes-tests--pre (form)
  "FORM as the file compiler preprocesses it in a `lexical-binding' file."
  (let ((lexical-binding t)) (romacs-compile--preprocess form)))

(defun romacs-compile-passes-tests--both (form)
  "FORM's value or signal, run as written and as preprocessed: (WRITTEN . PASSED)."
  (let ((run (lambda (f) (condition-case err (list :value (eval f t)) (error (list :error err))))))
    (cons (funcall run form) (funcall run (romacs-compile-passes-tests--pre form)))))

;;; File forms

(ert-deftest romacs-compile-effects-around-emission ()
  "An exit from `require' precedes emission, one from `make-obsolete' follows it."
  (let ((byte-compile-bound-variables nil)
        (byte-compile-const-variables nil)
        (byte-compile-warnings t)
        (byte-compile--suppressed-warnings '((obsolete outer)))
        (romacs-compile--emitted nil)
        (obsolete '(make-obsolete
                    (throw 'stop (list byte-compile-warnings byte-compile--suppressed-warnings))
                    nil "1.0")))
    (should (eq (catch 'stop (romacs-compile--file-form '(require (throw 'stop :missing))))
                :missing))
    (should-not romacs-compile--emitted)
    (should (equal (catch 'stop
                     (romacs-compile--file-form
                      `(progn
                         (defvar pass-first)
                         (message "before")
                         (defconst pass-second 2)
                         (with-no-warnings
                           (internal--with-suppressed-warnings '((obsolete inner))
                             ,obsolete)))))
                   '(nil ((obsolete inner) (obsolete outer)))))
    (should byte-compile-warnings)
    (should (equal byte-compile--suppressed-warnings '((obsolete outer))))
    (should (equal byte-compile-const-variables '(pass-second)))
    (should (equal romacs-compile--emitted
                   `((,obsolete pass-second pass-first)
                     ((defconst pass-second 2) pass-second pass-first)
                     ((message "before") pass-first))))))

(ert-deftest romacs-compile-inline-call-arguments ()
  "Open and frozen calls both evaluate arguments once from left to right."
  (let* ((name 'romacs-compile-passes-tests--pair)
         (properties (copy-sequence (symbol-plist name)))
         (romacs-compile--functions nil)
         (romacs-compile--sources nil)
         (romacs-compile--emitted nil)
         (call `(,name (setq n (1+ n)) (setq n (* 10 n)))))
    (unwind-protect
        (progn
          (romacs-compile--file-form
           (romacs-compile-passes-tests--pre
            `(defsubst ,name (pass-a pass-b) (list pass-a pass-b))))
          (let* ((open (romacs-compile-passes-tests--pre call))
                 (frozen (let ((byte-compile-bound-variables '(pass-a)))
                           (romacs-compile-passes-tests--pre call))))
            (should (eq (car open) 'let))
            (should (eq (car frozen) 'funcall))
            (dolist (form (list open frozen))
              (should (equal (eval `(let ((n 0)) ,form) t) '(1 10))))))
      (setplist name properties))))

;;; Constant folding

(ert-deftest romacs-compile-folds-pure-calls-on-constants ()
  (should (equal (romacs-compile-passes-tests--pre '(concat "abc" "def")) ''"abcdef"))
  (should (equal (romacs-compile-passes-tests--pre '(symbol-name 'foo)) ''"foo"))
  ;; Nested: an inner fold makes the outer call's argument constant.
  (should (equal (romacs-compile-passes-tests--pre '(length (concat "ab" (symbol-name 'cd)))) ''4))
  (should (equal (romacs-compile-passes-tests--pre '(+ 1 2 (* 3 4))) ''15)))

(ert-deftest romacs-compile-leaves-what-it-may-not-fold ()
  ;; A call that signals runs, and signals, when the code runs.
  (should (equal (romacs-compile-passes-tests--pre '(car 5)) '(car 5)))
  ;; A variable argument, and a function GNU does not mark pure.
  (should (equal (romacs-compile-passes-tests--pre '(concat "a" x)) '(concat "a" x)))
  (should (equal (romacs-compile-passes-tests--pre '(format "%s" 1)) '(format "%s" 1)))
  (should (equal (romacs-compile-passes-tests--pre '(current-time-string)) '(current-time-string))))

;;; mapcar and mapc of a literal lambda

(defconst romacs-compile-passes-tests--sequences
  '(nil (1) (1 2 3) [1 2 3] "abc" (1 . 2) (1 2 . 3) 5)
  "Every kind of argument a mapping function meets, the refused ones included.")

(ert-deftest romacs-compile-maps-in-place-with-the-same-results ()
  (dolist (seq romacs-compile-passes-tests--sequences)
    (dolist (form `((mapcar (lambda (x) (list x x)) ',seq)
                    (mapc (lambda (x) (ignore x)) ',seq)
                    (let ((acc nil)) (mapc (lambda (x) (push x acc)) ',seq) acc)))
      (let ((both (romacs-compile-passes-tests--both form)))
        (should (equal (car both) (cdr both))))))
  ;; A circular list signals, as before.
  (let ((both (romacs-compile-passes-tests--both
               '(let ((l (list 1 2 3))) (setcdr (cddr l) l) (mapcar (lambda (x) x) l)))))
    (should (eq (car (nth 1 (car both))) 'circular-list))
    (should (equal (car both) (cdr both)))))

(ert-deftest romacs-compile-maps-in-place-as-the-function-walks ()
  ;; A body that shortens or lengthens the list it walks: the function
  ;; walks the length the list had, and stops at a tail that is not a cons.
  (dolist (form '((let ((l (list 1 2 3 4))) (mapcar (lambda (x) (setcdr (cdr l) nil) x) l))
                  (let ((l (list 1 2))) (mapcar (lambda (x) (nconc l (list 9)) x) l))))
    (let ((both (romacs-compile-passes-tests--both form)))
      (should (equal (car both) (cdr both)))))
  ;; Each element has a binding of its own, as each call had.
  (let ((both (romacs-compile-passes-tests--both
               '(mapcar #'funcall (mapcar (lambda (x) (lambda () x)) '(1 2 3))))))
    (should (equal (car both) '(:value (1 2 3))))
    (should (equal (car both) (cdr both)))))

(ert-deftest romacs-compile-maps-in-place-only-while-the-function-is-its-own ()
  ;; An advised or replaced mapcar is called with the list, as it would be.
  ;; Each stand-in passes every other call on, since evaluating a form
  ;; maps too; it marks only calls with the test's own list.
  (let* ((marked (list 1 2))
         (form `(mapcar (lambda (x) (* 10 x)) ',marked))
         (passed (romacs-compile-passes-tests--pre form))
         (original (symbol-function 'mapcar))
         (run (lambda (f) (condition-case err (eval f t) (error (list :error err))))))
    (cl-letf (((symbol-function 'mapcar)
               (lambda (fn seq) (if (eq seq marked) (list :replaced seq) (funcall original fn seq)))))
      (should (equal (funcall run form) (list :replaced marked)))
      (should (equal (funcall run passed) (list :replaced marked))))
    (let ((advice (lambda (orig fn seq) (if (eq seq marked) (cons :advised (funcall orig fn seq)) (funcall orig fn seq)))))
      (unwind-protect
          (progn (advice-add 'mapcar :around advice)
                 (should (equal (funcall run form) '(:advised 10 20)))
                 (should (equal (funcall run passed) '(:advised 10 20))))
        (advice-remove 'mapcar advice)))
    ;; And the original again: the loop in place.
    (should (equal (funcall run passed) '(10 20)))))

(ert-deftest romacs-compile-maps-in-place-only-what-it-can ()
  ;; Not a lambda of one required argument, or not a lexical file: as written.
  (dolist (form '((mapcar #'1+ l)
                  (mapcar (lambda (x y) (+ x y)) l)
                  (mapcar (lambda (&optional x) x) l)
                  (mapcar (lambda (x) "Doc." (interactive) x) l)))
    (should (eq (car (romacs-compile-passes-tests--pre form)) 'mapcar)))
  (let ((lexical-binding nil))
    (should (eq (car (romacs-compile--preprocess '(mapcar (lambda (x) x) l))) 'mapcar)))
  (should (eq (car (romacs-compile-passes-tests--pre '(mapcar (lambda (x) x) l))) 'let*)))

(ert-deftest romacs-compile-folds-only-what-the-store-holds ()
  ;; A pure call whose value is a hash table is left to run.
  (should (equal (romacs-compile-passes-tests--pre '(json-parse-string "{}"))
                 '(json-parse-string "{}")))
  (should (equal (romacs-compile-passes-tests--pre '(take 2 '(a b c))) ''(a b)))
  ;; A string whose properties hold such a value is left to run too.
  (put 'romacs-compile-passes-tests--propertized 'pure t)
  (defalias 'romacs-compile-passes-tests--propertized
    (lambda () (propertize "x" 'payload (make-hash-table))))
  (should (equal (romacs-compile-passes-tests--pre '(romacs-compile-passes-tests--propertized))
                 '(romacs-compile-passes-tests--propertized))))

(ert-deftest romacs-compile-maps-in-place-only-a-lexical-parameter ()
  ;; A defvar anywhere in the form, or earlier in the file, would make the
  ;; loop's `let' bind the variable dynamically where the parameter is not.
  (let ((form '(progn (defvar pass-x) (mapcar (lambda (pass-x) (boundp 'pass-x)) '(1)))))
    (should (eq (car (nth 2 (romacs-compile-passes-tests--pre form))) 'mapcar)))
  (let ((byte-compile-bound-variables (cons 'pass-y byte-compile-bound-variables)))
    (should (eq (car (romacs-compile-passes-tests--pre '(mapcar (lambda (pass-y) pass-y) l))) 'mapcar)))
  (should (eq (car (romacs-compile-passes-tests--pre '(mapcar (lambda (load-path) load-path) l))) 'mapcar))
  ;; A defconst, a defvaralias, and a defvar in an enclosing form whose
  ;; eval-when-compile preprocesses the mapping on its own.
  (should (eq (car (nth 2 (romacs-compile-passes-tests--pre
                           '(progn (defconst pass-c 1) (mapcar (lambda (pass-c) pass-c) l)))))
              'mapcar))
  (should (eq (car (nth 2 (romacs-compile-passes-tests--pre
                           '(progn (defvaralias 'pass-a 'load-path) (mapcar (lambda (pass-a) pass-a) l)))))
              'mapcar))
  (should (eq (car (nth 2 (romacs-compile-passes-tests--pre
                           '(progn (defvaralias 'pass-alias 'pass-b) (mapcar (lambda (pass-b) pass-b) l)))))
              'mapcar))
  ;; A declaration in an enclosing form being expanded (the store test
  ;; covers one an `eval-when-compile' inherits).
  (let ((macroexp--dynvars (cons 'pass-e (bound-and-true-p macroexp--dynvars))))
    (should (eq (car (romacs-compile-passes-tests--pre '(mapcar (lambda (pass-e) pass-e) l))) 'mapcar))))

(ert-deftest romacs-compile-maps-in-place-within-a-budget ()
  ;; Circular quoted data in the body ends the count, and keeps the call.
  (let ((form (list 'mapcar (list 'function (list 'lambda '(x) (list 'quote (let ((c (list 'a))) (setcdr c c) c)))) 'xs)))
    (should (eq (car (romacs-compile-passes-tests--pre form)) 'mapcar)))
  ;; Twenty nested mappings stay small: each body is walked once, and a
  ;; walked body over the budget is not copied.
  (let ((form 'x))
    (dotimes (_ 20) (setq form `(mapcar (lambda (x) ,form) (list x))))
    (setq form `(let ((x 1)) ,form))
    (let ((pre (romacs-compile-passes-tests--pre form)))
      (should (< (romacs-compile--size pre) 10000))
      (should (equal (eval pre t) (eval form t))))))

(provide 'romacs-compile-passes-tests)
;;; romacs-compile-passes-tests.el ends here
