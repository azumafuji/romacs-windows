;;; org-heading-back-search-tests.el --- Indexed Org heading-back search tests -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'org)

(defun org-hbs-tests--run-one (text setup-fn op-fn native-p)
  "Run OP-FN in a fresh Org buffer holding TEXT after SETUP-FN with NATIVE-P."
  (let ((org-romacs-native-engine native-p))
    (with-temp-buffer
      (rename-buffer " *org-hbs-parity*" t)
      (insert text)
      (org-mode)
      (goto-char (point-min))
      (when setup-fn (funcall setup-fn))
      (condition-case err
          (list :ok (funcall op-fn) (point))
        (error (list :err (car err) (cadr err) (point)))))))

(defun org-hbs-tests--run-bfh (text setup-fn native-p)
  "Run `org-before-first-heading-p' recording value, point, and match bounds."
  (let ((org-romacs-native-engine native-p))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (goto-char (point-min))
      (when setup-fn (funcall setup-fn))
      (let* ((p0 (point))
             (_ (string-match "x" "ax"))
             (val (org-before-first-heading-p)))
        (list val (= (point) p0) (list (match-beginning 0) (match-end 0)))))))

(defun org-hbs-tests--run (text setup-fn native-p)
  "Run all four heading-back probes in fresh buffers for TEXT after SETUP-FN.
Return `(BFH-REC BTH-VIS BTH-INV BTH-PM)'."
  (list (org-hbs-tests--run-bfh text setup-fn native-p)
        (org-hbs-tests--run-one text setup-fn (lambda () (org-back-to-heading nil)) native-p)
        (org-hbs-tests--run-one text setup-fn (lambda () (org-back-to-heading t)) native-p)
        (org-hbs-tests--run-one text setup-fn (lambda () (org-back-to-heading-or-point-min nil)) native-p)))

(defun org-hbs-tests--assert-parity (text setup-fn &optional expected-bfh expected-vis)
  "Assert native and non-native runs agree on TEXT after SETUP-FN."
  (let ((native (org-hbs-tests--run text setup-fn t))
        (gnu (org-hbs-tests--run text setup-fn nil)))
    (should (equal native gnu))
    (when expected-bfh
      (should (equal (caar native) (car expected-bfh))))
    (when expected-vis
      (should (equal (if (eq (car (nth 1 native)) :err)
                         (list :err (nth 1 (nth 1 native)) (nth 3 (nth 1 native)))
                       (nth 1 native))
                     expected-vis)))
    native))

(defun org-hbs-tests--count-calls (fn)
  "Run FN and return `(RE-SEARCH-BACKWARD-CALLS . ELEMENT-AT-POINT-CALLS)'."
  (let ((re-hits 0)
        (el-hits 0)
        (orig-re (symbol-function 're-search-backward))
        (orig-el (symbol-function 'org-element-at-point)))
    (cl-letf (((symbol-function 're-search-backward)
               (lambda (re &rest args)
                 (setq re-hits (1+ re-hits))
                 (apply orig-re re args)))
              ((symbol-function 'org-element-at-point)
               (lambda (&rest args)
                 (setq el-hits (1+ el-hits))
                 (apply orig-el args))))
      (funcall fn))
    (cons re-hits el-hits)))

(ert-deftest org-heading-back-search-zero-scans-on-long-sections ()
  "Long prose, source blocks, and preambles use the index with zero scans or parses."
  (with-temp-buffer
    (insert "* Top\n")
    (dotimes (i 512) (insert (format "Prose line %d\n" i)))
    (org-mode)
    (should (org-romacs-engine--active-p))
    (goto-char (point-max))
    (should (equal '(0 . 0)
                   (org-hbs-tests--count-calls
                    (lambda ()
                      (should-not (org-before-first-heading-p))
                      (should (= 1 (org-back-to-heading nil)))
                      (goto-char (point-max))
                      (should (= 1 (org-back-to-heading t)))
                      (goto-char (point-max))
                      (should (= 1 (org-back-to-heading-or-point-min nil)))
                      (goto-char (point-max))
                      (let ((this-command 'org-ctrl-c-ctrl-c))
                        (should-not (org-before-first-heading-p))))))))
  (with-temp-buffer
    (insert "* Code\n#+begin_src emacs-lisp\n")
    (dotimes (i 512) (insert (format "(+ %d 1)\n" i)))
    (insert "#+end_src\n")
    (org-mode)
    (goto-char (point-max))
    (forward-line -2)
    (should (equal '(0 . 0)
                   (org-hbs-tests--count-calls
                    (lambda ()
                      (should-not (org-before-first-heading-p))
                      (should (= 1 (org-back-to-heading t))))))))
  (with-temp-buffer
    (dotimes (i 512) (insert (format "Preamble %d\n" i)))
    (let ((tail (point)))
      (insert "* First\n")
      (org-mode)
      (goto-char (1- tail))
      (should (equal '(0 . 0)
                     (org-hbs-tests--count-calls
                      (lambda ()
                        (should (org-before-first-heading-p))
                        (should (= 1 (org-back-to-heading-or-point-min nil))))))))))

(ert-deftest org-heading-back-search-narrowing-boundaries ()
  "Narrowed body, mid-line starts, truncated stars, and `point-max' match GNU."
  (org-hbs-tests--assert-parity
   "* H1\nline1\nline2\n"
   (lambda () (search-forward "line1") (narrow-to-region (match-beginning 0) (point-max)) (goto-char (point-max)))
   '(t) '(:ok 6 6))
  (org-hbs-tests--assert-parity
   "foo* Fake\nline1\nline2\n"
   (lambda () (search-forward "* Fake") (narrow-to-region (match-beginning 0) (point-max)) (goto-char (point-max)))
   '(nil) '(:err user-error 23))
  (org-hbs-tests--assert-parity
   "*** H\nline1\n"
   (lambda () (narrow-to-region 2 (point-max)) (goto-char (point-max)))
   '(nil) '(:ok 2 2))
  (org-hbs-tests--assert-parity
   "* H1\n"
   (lambda () (narrow-to-region 1 2) (goto-char 1))
   '(t) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n* H2\n"
   (lambda () (narrow-to-region 1 7) (goto-char 6))
   '(nil) '(:ok 6 6))
  (org-hbs-tests--assert-parity
   "* H1\nbody\n* H2\n"
   (lambda () (narrow-to-region 6 12) (goto-char 11))
   '(t) '(:ok 11 11))
  (org-hbs-tests--assert-parity
   "*** H\n* H2\n"
   (lambda () (narrow-to-region 2 8) (goto-char 7))
   '(nil) '(:ok 7 7))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\n"
   (lambda () (narrow-to-region 1 6) (goto-char 6))
   '(nil) '(:ok 6 6))
  (org-hbs-tests--assert-parity
   "pre\n* H1\n"
   (lambda () (narrow-to-region 1 5) (goto-char 5))
   '(t) '(:ok 5 5))
  (org-hbs-tests--assert-parity
   "pre\n* H1\n"
   (lambda () (narrow-to-region 5 5) (goto-char 5))
   '(t) '(:ok 5 5))
  (org-hbs-tests--assert-parity
   "* H1\nbody\n"
   (lambda () (narrow-to-region 7 7) (goto-char 7))
   '(t) '(:ok 7 7)))

(ert-deftest org-heading-back-search-narrowing-invisible-and-field ()
  "Narrowed invisible `point-min', invisible next heading at `point-max', and `field' bounds match GNU."
  (org-hbs-tests--assert-parity
   "* H1\nbody\n"
   (lambda ()
     (search-forward "body")
     (let ((b (match-beginning 0)))
       (put-text-property b (point-max) 'invisible t)
       (narrow-to-region b (point-max))
       (goto-char (point-max))))
   '(t) '(:err user-error 6))
  (org-hbs-tests--assert-parity
   "* H1\nbody\n** H2\n"
   (lambda ()
     (search-forward "** H2")
     (let ((h2 (line-beginning-position)))
       (put-text-property h2 (line-end-position) 'invisible t)
       (narrow-to-region 1 h2)
       (goto-char (point-max))))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\nbody\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "body")
     (narrow-to-region (match-beginning 0) (point-max))
     (goto-char (point-max)))
   '(t) '(:ok 12 12))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (narrow-to-region 1 8)
     (goto-char 6))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n"
   (lambda ()
     (put-text-property 1 2 'field 'star)
     (goto-char 1))
   '(t) '(:ok 1 1)))

(ert-deftest org-heading-back-search-blocks-drawers-and-syntax ()
  "Source/example/comment/quote blocks, drawers, LaTeX, footnotes, CRLF, tabs, and EOF match GNU."
  (dolist (text '("pre\n#+begin_src c\n* H\nbody\n#+end_src\n"
                  "pre\n#+begin_src elisp\n,* Escaped\nbody\n#+end_src\n"
                  "pre\n#+begin_example\n* H\nbody\n#+end_example\n"
                  "pre\n#+begin_example\n,* Escaped\nbody\n#+end_example\n"
                  "pre\n#+begin_comment\n* H\nbody\n#+end_comment\n"
                  "pre\n#+begin_export html\n* H\nbody\n#+end_export\n"
                  "pre\n#+begin_quote\n* H\nbody\n#+end_quote\n"
                  "pre\n:LOGBOOK:\n* H\nbody\n:END:\n"
                  ":PROPERTIES:\n* H\nbody\n:END:\n"
                  "pre\n\\begin{equation}\n* H\nbody\n\\end{equation}\n"
                  "[fn:1] note\n* H\nbody\n"
                  "pre\r\n* H\r\nbody\r\n"
                  "*\r\nbody\r\n"
                  "*\tNotHeading\nbody\n"
                  "αβγ 🚀\n* Άλφα\nbody\n"))
    (org-hbs-tests--assert-parity text (lambda () (search-forward "body"))))
  (dolist (spec '(("" . 1) ("*" . 1) ("* " . 2) ("*** H3\n" . 2)
                  ("a\nb\ncdef\n* H1\n" . 7) ("* H1\n\n\n" . 8)))
    (org-hbs-tests--assert-parity (car spec) (lambda () (goto-char (cdr spec))))))

(ert-deftest org-heading-back-search-visibility-and-folding ()
  "Folded subtrees, invisible siblings/ancestors, partial invisibility, and sparse levels match GNU."
  (org-hbs-tests--assert-parity
   "* H1\n** H2\n*** H3\nbody\n"
   (lambda () (goto-char 1) (org-fold-subtree t) (search-forward "body"))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n** Sib\n** H2\nbody\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "body"))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\nbody\n"
   (lambda ()
     (put-text-property 1 5 'invisible t)
     (search-forward "** H2")
     (overlay-put (make-overlay (line-beginning-position) (line-end-position)) 'invisible t)
     (search-forward "body"))
   '(nil) '(:err user-error 1))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\nbody\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (line-beginning-position) (1+ (line-beginning-position)) 'invisible t)
     (search-forward "body"))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\nbody\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (+ (line-beginning-position) 3) (line-end-position) 'invisible t)
     (search-forward "body"))
   '(nil) '(:ok 6 6))
  (org-hbs-tests--assert-parity
   "*** H3\n** H2\n*** H3b\nbody\n"
   (lambda ()
     (search-forward "** H2")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "*** H3b")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "body"))
   '(nil) '(:err user-error 8)))

(ert-deftest org-heading-back-search-custom-syntax-and-fallbacks ()
  "Check custom outline regexps and odd levels."
  (org-hbs-tests--assert-parity
   "*** H3\nbody\n"
   (lambda ()
     (setq-local org-outline-regexp-bol "^\\*\\{1,2\\} ")
     (setq-local org-outline-regexp "\\*\\{1,2\\} ")
     (setq-local outline-regexp "\\*\\{1,2\\} ")
     (search-forward "body"))
   '(t) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "# Custom\nbody\n"
   (lambda ()
     (setq-local org-outline-regexp-bol "^# ")
     (setq-local org-outline-regexp "# ")
     (setq-local outline-regexp "# ")
     (search-forward "body"))
   '(nil) '(:err user-error 10))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\n*** H3\nbody\n"
   (lambda ()
     (setq-local org-odd-levels-only t)
     (search-forward "*** H3")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "body"))
   '(nil) '(:ok 6 6)))

(ert-deftest org-heading-back-search-deep-levels ()
  (let* ((s255 (make-string 255 ?*))
         (s256 (make-string 256 ?*))
         (s257 (make-string 257 ?*))
         (deep (format "%s P\n%s C\nbody\n" s255 s256))
         (deep3 (format "%s P\n%s C\n%s GC\nbody\n" s255 s256 s257)))
    (org-hbs-tests--assert-parity
     deep
     (lambda ()
       (search-forward (concat s256 " C"))
       (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
       (search-forward "body"))
     '(nil) '(:ok 1 1))
    (org-hbs-tests--assert-parity
     deep3
     (lambda ()
       (setq-local org-element-use-cache nil)
       (search-forward (concat s256 " C"))
       (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
       (search-forward (concat s257 " GC"))
       (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
       (search-forward "body"))
     '(nil) '(:ok 1 1))
    (org-hbs-tests--assert-parity
     (format "%s P\n" s256)
     (lambda () (narrow-to-region 1 257) (goto-char 1))
     '(t) '(:ok 1 1))))

(ert-deftest org-heading-back-search-cached-headings ()
  (org-hbs-tests--assert-parity
   "* H1\n"
   (lambda ()
     (let ((org-romacs-native-engine nil)) (org-element-at-point 1))
     (narrow-to-region 1 2)
     (goto-char 1))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "* H1\n** H2\nbody\n"
   (lambda ()
     (let ((org-romacs-native-engine nil)) (org-element-at-point (point-max)))
     (search-forward "body"))
   '(nil) '(:ok 6 6))
  (org-hbs-tests--assert-parity
   "* H1\nbody\n"
   (lambda ()
     (setq-local org-list-allow-alphabetical t)
     (search-forward "body"))
   '(nil) '(:ok 1 1)))

(ert-deftest org-heading-back-search-tab-headings ()
  (org-hbs-tests--assert-parity
   "*\tHeading\nbody\n"
   (lambda ()
     (setq-local org-element-use-cache nil)
     (setq-local org-outline-regexp-bol "^\\*+[ \t]")
     (setq-local org-outline-regexp "\\*+[ \t]")
     (setq-local outline-regexp "\\*+[ \t]")
     (search-forward "body"))
   '(nil) '(:ok 1 1))
  (org-hbs-tests--assert-parity
   "*\tParent\n** Child\nbody\n"
   (lambda ()
     (setq-local org-element-use-cache nil)
     (setq-local org-outline-regexp-bol "^\\*+[ \t]")
     (setq-local org-outline-regexp "\\*+[ \t]")
     (setq-local outline-regexp "\\*+[ \t]")
     (search-forward "** Child")
     (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
     (search-forward "body"))
   '(nil) '(:ok 1 1))
  (with-temp-buffer
    (insert "* H1\nbody\n")
    (fundamental-mode)
    (goto-char (point-max))
    (should-not (org-before-first-heading-p))))

(ert-deftest org-heading-back-search-flexible-spaces ()
  (dolist (native '(nil t))
    (should (equal (org-hbs-tests--run-bfh
                    "*\tHeading\nbody\n"
                    (lambda ()
                      (setq-local search-spaces-regexp "[ \t]+")
                      (goto-char (point-max)))
                    native)
                   '(nil t (1 3))))))

(ert-deftest org-heading-back-search-non-modifying-commands ()
  "`org-before-first-heading-p' matches GNU for `org-element--cache-non-modifying-commands'."
  (let ((this-command 'org-columns))
    (dolist (spec '(("foo* Fake\nbody\n"
                     (lambda ()
                       (search-forward "* Fake")
                       (narrow-to-region (match-beginning 0) (point-max))
                       (goto-char (point-max)))
                     t)
                    ("foo* Fake\nbody\n"
                     (lambda ()
                       (search-forward "* Fake")
                       (narrow-to-region (match-beginning 0) (point-max))
                       (goto-char (point-min)))
                     t)
                    ("* H1\n"
                     (lambda () (narrow-to-region 1 2) (goto-char 1))
                     nil)
                    ("pre\n* H1\n"
                     (lambda () (narrow-to-region 1 5) (goto-char 5))
                     nil)
                    ("pre\n*\tHeading\nbody\n"
                     (lambda ()
                       (setq-local org-element-use-cache nil)
                       (setq-local org-outline-regexp-bol "^\\*+[ \t]")
                       (setq-local org-outline-regexp "\\*+[ \t]")
                       (setq-local outline-regexp "\\*+[ \t]")
                       (search-forward "body"))
                     nil)))
      (let ((native (org-hbs-tests--run-one (nth 0 spec) (nth 1 spec)
                                            #'org-before-first-heading-p t))
            (gnu (org-hbs-tests--run-one (nth 0 spec) (nth 1 spec)
                                         #'org-before-first-heading-p nil)))
        (should (equal native gnu))
        (should (equal (nth 1 native) (nth 2 spec)))))))

(ert-deftest org-heading-back-search-match-data-parity ()
  "Uncached `org-before-first-heading-p' sets match data on hits and preserves it on misses."
  (dolist (spec '(("* H\nbody\n" (lambda () (search-forward "body")) nil (1 3))
                  ("pre\nbody\n" (lambda () (search-forward "body")) t (5 9))
                  ("* H1\n* H2\n" (lambda () (narrow-to-region 1 7) (goto-char 6)) nil (1 3))
                  ("foo* Fake\nbody\n"
                   (lambda ()
                     (search-forward "* Fake")
                     (narrow-to-region (match-beginning 0) (point-max))
                     (goto-char (point-max)))
                   nil (4 6))))
    (dolist (native-p '(t nil))
      (let ((org-romacs-native-engine native-p))
        (with-temp-buffer
          (insert (nth 0 spec))
          (org-mode)
          (goto-char (point-min))
          (funcall (nth 1 spec))
          (let ((p0 (point)))
            (when (equal (nth 0 spec) "pre\nbody\n")
              (goto-char (point-min))
              (search-forward "body"))
            (should (equal (org-before-first-heading-p) (nth 2 spec)))
            (should (= (point) p0))
            (should (equal (list (match-beginning 0) (match-end 0)) (nth 3 spec)))))))))

(ert-deftest org-heading-back-search-live-edits-and-indirect-buffer ()
  "Live heading edits, indirect buffer narrowing, and interactive callers stay accurate."
  (with-temp-buffer
    (insert "* H1\nline1\nline2\n")
    (org-mode)
    (goto-char (point-max))
    (should (= 1 (org-back-to-heading nil)))
    (delete-char 1)
    (goto-char (point-max))
    (should (org-before-first-heading-p))
    (should-error (org-back-to-heading nil) :type 'user-error)
    (goto-char (point-min))
    (insert "*")
    (goto-char (point-max))
    (should-not (org-before-first-heading-p))
    (should (= 1 (org-back-to-heading nil)))
    (should (= (1- (point-max)) (org-end-of-subtree nil nil))))
  (let* ((base (generate-new-buffer " *org-hbs-base*"))
         (ind nil))
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert "* H1\nbody1\n** H2\nbody2\n* H3\nbody3\n")
            (org-mode))
          (setq ind (make-indirect-buffer base " *org-hbs-ind*" t))
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "body2")
            (narrow-to-region (match-beginning 0) (match-end 0))
            (goto-char (point-max))
            (should (org-before-first-heading-p))
            (should (= (point-min) (org-back-to-heading nil)))
            (widen)
            (goto-char (point-min))
            (search-forward "** H2")
            (goto-char (match-beginning 0))
            (org-narrow-to-subtree)
            (goto-char (point-max))
            (should-not (org-before-first-heading-p))
            (should (= (point-min) (org-back-to-heading nil)))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(provide 'org-heading-back-search-tests)
;;; org-heading-back-search-tests.el ends here
