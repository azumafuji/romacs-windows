;;; backtrace-definition-links-tests.el --- Which backtraces search load-history for links -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'cl-print)
(require 'backtrace)
(require 'help-fns)
(require 'romacs-help)

;; Each `symbol-file' search walks all of `load-history'.  A Backtrace
;; buffer links each frame's function to the file a fresh search finds.
;; The string `backtrace-to-string' makes drops the links, and searches none.

(defvar backtrace-links-tests--searches nil
  "The objects `symbol-file' was asked about, newest first.")

(defun backtrace-links-tests--note (object &rest _)
  "Note that `symbol-file' was asked about OBJECT."
  (push object backtrace-links-tests--searches))

(defmacro backtrace-links-tests--searching (&rest body)
  "(VALUE . OBJECTS): BODY's value and what `symbol-file' searched for."
  `(let ((backtrace-links-tests--searches nil))
     (advice-add 'symbol-file :before #'backtrace-links-tests--note)
     (unwind-protect (cons (progn ,@body) (reverse backtrace-links-tests--searches))
       (advice-remove 'symbol-file #'backtrace-links-tests--note))))

(defun backtrace-links-tests--frame (fun &rest args)
  "An evaluated frame calling FUN on ARGS."
  (backtrace-make-frame :evald t :fun fun :args args))

(defun backtrace-links-tests--print (frames &optional printer)
  "(TEXT . LINKS) of FRAMES in a Backtrace buffer, PRINTER printing values:
LINKS each link's (FUN FILE)."
  (with-temp-buffer
    (backtrace-mode)
    (setq backtrace-frames frames
          backtrace-view '(:show-flags t))
    (when printer (setq backtrace-print-function printer))
    (backtrace-print)
    (let ((pos (point-min)) links)
      (while (setq pos (next-single-property-change pos 'help-args))
        (when-let* ((link (get-text-property pos 'help-args))) (push link links)))
      (cons (buffer-substring-no-properties (point-min) (point-max)) (nreverse links)))))

(cl-defstruct backtrace-links-tests--nested
  "A value whose printing prints FRAMES in a Backtrace buffer."
  frames)

(defvar backtrace-links-tests--nested-links nil
  "The links of each Backtrace buffer printing a nested value printed.")

(cl-defmethod cl-print-object ((object backtrace-links-tests--nested) stream)
  "Print OBJECT's frames in a Backtrace buffer of their own, then OBJECT to STREAM."
  (push (cdr (backtrace-links-tests--print (backtrace-links-tests--nested-frames object)))
        backtrace-links-tests--nested-links)
  (princ "#<nested>" stream))

(ert-deftest backtrace-to-string-searches-no-definitions ()
  (let* ((frames (list (backtrace-links-tests--frame 'car '(1))
                       (backtrace-links-tests--frame 'backtrace-links-tests--note 'x)))
         (searched (backtrace-links-tests--searching (backtrace-to-string frames))))
    (should (equal (car searched) (car (backtrace-links-tests--print frames))))
    (should-not (cdr searched))
    (should (cdr (backtrace-links-tests--print frames)))))

(ert-deftest backtrace-to-string-keeps-nested-links ()
  ;; Only the string's own buffer goes without links: a Backtrace buffer
  ;; printed while it prints keeps them, and so does one printing it.
  (let* ((inner (list (backtrace-links-tests--frame 'car '(1))))
         (links (cdr (backtrace-links-tests--print inner)))
         (backtrace-links-tests--nested-links nil)
         (outer (list (backtrace-links-tests--frame 'backtrace-links-tests--note
                                                    (make-backtrace-links-tests--nested :frames inner))))
         (string nil))
    (should links)
    (should (string-search "#<nested>" (backtrace-to-string outer)))
    (should backtrace-links-tests--nested-links)
    (dolist (nested backtrace-links-tests--nested-links)
      (should (equal nested links)))
    (should (equal (cdr (backtrace-links-tests--print
                         inner (lambda (object &optional stream)
                                 (setq string (backtrace-to-string outer))
                                 (cl-prin1 object stream))))
                   links))
    (should (string-search "#<nested>" string))))

(ert-deftest backtrace-print-links-what-load-history-says-at-each-frame ()
  ;; The printer runs between frames, after each frame's link: it may
  ;; change `load-history' in place.  Each frame links what it says then.
  (backtrace-links-tests--print (list (backtrace-links-tests--frame 'car 1)))
  (let* ((fun (make-symbol "backtrace-links-tests--late"))
         (entry (list "/old.el" (cons 'defun fun)))
         (load-history (cons entry load-history))
         (printer (lambda (object &optional stream)
                    (when (eq object fun) (setcar entry (concat "x" (car entry))))
                    (cl-prin1 object stream))))
    (fset fun (lambda (x) x))
    (should (equal (cdr (backtrace-links-tests--print
                         (make-list 5 (backtrace-links-tests--frame fun 1)) printer))
                   (mapcar (lambda (file) (list fun file))
                           '("/old.el" "x/old.el" "xx/old.el" "xxx/old.el" "xxxx/old.el"))))))

(ert-deftest romacs-help-rust-file-searches-only-for-a-rust-answer ()
  ;; The advised `find-lisp-object-file-name' searches load-history itself;
  ;; the advice asks only whether Lisp overrides the Rust file it found.
  (let ((rust (car (romacs--rust-definition (symbol-function 'car) nil)))
        (variable (car (romacs--rust-definition 'fill-column 'defvar))))
    (should (equal (backtrace-links-tests--searching
                    (romacs-help--rust-file 'backtrace-links-tests--note 'defun))
                   '(nil)))
    (should (equal (backtrace-links-tests--searching (romacs-help--rust-file 'default 'defface))
                   '(nil)))
    (should (equal (backtrace-links-tests--searching (romacs-help--rust-file 'car 'defun))
                   (list rust 'car)))
    (should (equal (romacs-help--rust-file 'car (symbol-function 'car)) rust))
    (should (equal (romacs-help--rust-file (symbol-function 'car) (symbol-function 'car)) rust))
    (should (equal (romacs-help--rust-file 'fill-column 'defvar) variable))
    (let ((romacs-help--gnu-wording t))
      (should-not (romacs-help--rust-file 'car 'defun)))
    (let ((load-history (cons (list "/romacs-help-tests/lisp.el" '(defun . car) 'fill-column)
                              load-history)))
      (should-not (romacs-help--rust-file 'car 'defun))
      (should-not (romacs-help--rust-file 'fill-column 'defvar)))))

;;; backtrace-definition-links-tests.el ends here
