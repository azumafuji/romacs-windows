;;; org-forward-nav-tests.el --- Indexed Org forward same-level navigation tests -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'org)

(defun org-forward-nav-tests--run (text setup-fn op-fn native-p)
  "Run OP-FN after SETUP-FN on an Org buffer holding TEXT with NATIVE-P.
Return `(RESULT POINT)' or `(:error TYPE)'."
  (let ((org-romacs-native-engine native-p))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (when setup-fn (funcall setup-fn))
      (condition-case err
          (list (funcall op-fn) (point))
        (error (list :error (car err)))))))

(defun org-forward-nav-tests--assert-parity (text setup-fn op-fn &optional expected-point)
  "Assert native and non-native runs of OP-FN agree, optionally at EXPECTED-POINT."
  (let ((native (org-forward-nav-tests--run text setup-fn op-fn t))
        (gnu (org-forward-nav-tests--run text setup-fn op-fn nil)))
    (should (equal native gnu))
    (when expected-point
      (should (equal (nth 1 native) expected-point)))
    native))

(defun org-forward-nav-tests--count-re-searches (fn)
  "Run FN and return the number of `re-search-forward' calls."
  (let ((hits 0)
        (orig (symbol-function 're-search-forward)))
    (cl-letf (((symbol-function 're-search-forward)
               (lambda (re &rest args)
                 (setq hits (1+ hits))
                 (apply orig re args))))
      (funcall fn))
    hits))

(ert-deftest org-forward-nav-skips-descendants-without-re-search ()
  "Forward same-level navigation skips descendants via index with zero regex scans."
  (with-temp-buffer
    (insert "* Left\n")
    (dotimes (i 512) (insert (format "** Child %d\n*** Leaf %d\n" i i)))
    (let ((right (point)))
      (insert "* Right\n")
      (org-mode)
      (should (org-romacs-engine--active-p))
      (goto-char (point-min))
      (should (= 0 (org-forward-nav-tests--count-re-searches
                    (lambda () (org-forward-heading-same-level 1)))))
      (should (= (point) right))
      (goto-char (point-min))
      (should (= 0 (org-forward-nav-tests--count-re-searches
                    (lambda () (should (= (org-get-next-sibling) right))))))
      (should (= (point) right))
      (goto-char (point-min))
      (should (= 0 (org-forward-nav-tests--count-re-searches
                    (lambda () (should (eq (org-goto-sibling) t))))))
      (should (= (point) right)))))

(ert-deftest org-forward-nav-args-and-sparse-levels ()
  "Forward same-level navigation matches GNU for nil/0/N/negative args and sparse levels."
  (let ((doc (concat "Preamble\n"
                     "* H1\nBody 1\n"
                     "*** GC1\n**** GGC\n*** GC2\n** C2\n"
                     "* H2\n** C3\n* H3\n")))
    (dolist (case `((1 (lambda () (org-forward-heading-same-level 1)))
                    (1 (lambda () (org-forward-heading-same-level 0)))
                    ("* H1" (lambda () (org-forward-heading-same-level nil)))
                    ("* H1" (lambda () (org-forward-heading-same-level 0)))
                    ("* H1" (lambda () (org-forward-heading-same-level 2)))
                    ("* H1" (lambda () (org-forward-heading-same-level 9)))
                    ("Body 1" (lambda () (org-forward-heading-same-level 1)))
                    ("Body 1" (lambda () (org-forward-heading-same-level 0)))
                    ("*** GC1" (lambda () (org-forward-heading-same-level 1)))
                    ("*** GC1" (lambda () (org-forward-heading-same-level 2)))
                    ("*** GC2" (lambda () (org-forward-heading-same-level 1)))
                    ("* H3" (lambda () (org-forward-heading-same-level -1)))))
      (pcase-let ((`(,start ,op) case))
        (org-forward-nav-tests--assert-parity
         doc
         (lambda ()
           (if (integerp start)
               (goto-char start)
             (goto-char (point-min))
             (search-forward start)
             (goto-char (match-beginning 0))))
         op)))))

(defconst org-forward-nav-tests--invisibility-doc
  (concat "* Root\n"
          "** Vis1\n*** Deep1\n*** Deep2\n"
          "** Hidden2\n*** DeepHidden\n"
          "** Partial3\n"
          "** Hidden4\n"
          "* NextRoot\n"
          "** OtherChild\n")
  "Org fixture for forward same-level invisibility tests.")

(defconst org-forward-nav-tests--narrow-doc
  "* H1\nBody\n** C1\n*** GC\n** C2\n* H2\n"
  "Org fixture for forward same-level narrowing tests.")

(defun org-forward-nav-tests--forward-ops ()
  "Return the four forward same-level navigation operations under test."
  (list (lambda () (org-forward-heading-same-level 1 nil))
        (lambda () (org-forward-heading-same-level 1 t))
        #'org-get-next-sibling
        #'org-goto-sibling))

(defun org-forward-nav-tests--goto (target)
  "Move point to start of TARGET string or integer position."
  (if (integerp target)
      (goto-char target)
    (goto-char (point-min))
    (search-forward target)
    (goto-char (match-beginning 0))))

(ert-deftest org-forward-nav-invisibility-siblings ()
  "Forward same-level navigation skips fully invisible siblings and honors INVISIBLE-OK."
  (let ((setup (lambda ()
                 (org-forward-nav-tests--goto "** Hidden2")
                 (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
                 (search-forward "** Partial3")
                 (put-text-property (line-beginning-position) (+ (line-beginning-position) 3) 'invisible t)
                 (search-forward "** Hidden4")
                 (overlay-put (make-overlay (line-beginning-position) (line-end-position)) 'invisible t)
                 (org-forward-nav-tests--goto "** Vis1"))))
    (dolist (spec '((1 nil) (1 t) (2 nil) (2 t)))
      (pcase-let ((`(,n ,inv-ok) spec))
        (org-forward-nav-tests--assert-parity
         org-forward-nav-tests--invisibility-doc setup
         (lambda () (org-forward-heading-same-level n inv-ok)))))))

(ert-deftest org-forward-nav-invisibility-superior-and-folded ()
  "Forward navigation stops at invisible superior headings and handles folded children."
  (let ((hide-superior
         (lambda ()
           (org-forward-nav-tests--goto "* NextRoot")
           (put-text-property (line-beginning-position) (line-end-position) 'invisible t)
           (org-forward-nav-tests--goto "** Partial3")))
        (folded-child
         (lambda ()
           (goto-char (point-min))
           (org-fold-subtree t)
           (search-forward "** Vis1")
           (goto-char (match-beginning 0)))))
    (org-forward-nav-tests--assert-parity
     org-forward-nav-tests--invisibility-doc hide-superior
     (lambda () (org-forward-heading-same-level 1 nil)))
    (org-forward-nav-tests--assert-parity
     org-forward-nav-tests--invisibility-doc folded-child
     (lambda () (org-forward-heading-same-level 1 nil)))
    (org-forward-nav-tests--assert-parity
     org-forward-nav-tests--invisibility-doc folded-child
     (lambda () (org-forward-heading-same-level 1 t)))))

(ert-deftest org-forward-nav-narrowing-subtree-and-body ()
  "Forward same-level navigation preserves subtree narrowing and narrowed body starts."
  (dolist (op (org-forward-nav-tests--forward-ops))
    (dolist (setup (list (lambda () (goto-char (point-min)) (org-narrow-to-subtree))
                         (lambda ()
                           (goto-char (point-min))
                           (org-narrow-to-subtree)
                           (org-forward-nav-tests--goto "** C1"))
                         (lambda ()
                           (org-forward-nav-tests--goto "Body")
                           (narrow-to-region (point) (point-max))
                           (goto-char (point-min)))))
      (org-forward-nav-tests--assert-parity
       org-forward-nav-tests--narrow-doc setup op))))

(ert-deftest org-forward-nav-narrowing-truncated-and-midline ()
  "Forward same-level navigation preserves truncated-star `point-max' and mid-line `point-min'."
  (dolist (op (org-forward-nav-tests--forward-ops))
    (dolist (setup (list (lambda ()
                           (org-forward-nav-tests--goto "* H2")
                           (narrow-to-region (point-min) (1+ (point)))
                           (goto-char (point-min)))
                         (lambda ()
                           (org-forward-nav-tests--goto "* H2")
                           (narrow-to-region (point-min) (+ (point) 2))
                           (goto-char (point-min)))
                         (lambda ()
                           (org-forward-nav-tests--goto "* H2")
                           (narrow-to-region (point-min) (1+ (point)))
                           (org-forward-nav-tests--goto "** C2"))))
      (org-forward-nav-tests--assert-parity
       org-forward-nav-tests--narrow-doc setup op)))
  (let ((midline "* H0\nfoo* Fake\n** Child\n* H1\n"))
    (dolist (op (list (lambda () (org-forward-heading-same-level 1 nil))
                      #'org-get-next-sibling
                      #'org-goto-sibling))
      (org-forward-nav-tests--assert-parity
       midline
       (lambda ()
         (org-forward-nav-tests--goto "* Fake")
         (narrow-to-region (point) (point-max))
         (goto-char (point-min)))
       op))))

(ert-deftest org-forward-nav-sibling-return-and-point-contracts ()
  "Verify `org-get-next-sibling' and `org-goto-sibling' point and return contracts."
  (let ((doc "Preamble\n* H1\nBody 1\n** C1\nBody C1\n*** GC\n* H2\n"))
    (dolist (start '(1 "* H1" "Body 1" "** C1" "Body C1" "* H2"))
      (let ((setup (lambda ()
                     (if (integerp start)
                         (goto-char start)
                       (goto-char (point-min))
                       (search-forward start)
                       (goto-char (match-beginning 0))))))
        (org-forward-nav-tests--assert-parity doc setup #'org-get-next-sibling)
        (org-forward-nav-tests--assert-parity doc setup #'org-goto-sibling)
        (org-forward-nav-tests--assert-parity doc setup (lambda () (org-goto-sibling t)))))))

(ert-deftest org-forward-nav-multibyte-empty-blocks-and-edits ()
  "Verify multibyte offsets, EOF headlines, unclosed blocks, and live edits."
  (let ((doc "* Άλφα 🚀\n** Παιδί 日本語\n#+begin_src emacs-lisp\n* Βήτα\n* "))
    (dolist (op (list (lambda () (org-forward-heading-same-level 1))
                      (lambda () (org-forward-heading-same-level 2))
                      #'org-get-next-sibling
                      #'org-goto-sibling))
      (org-forward-nav-tests--assert-parity doc (lambda () (goto-char (point-min))) op)))
  (org-forward-nav-tests--assert-parity "" (lambda () (goto-char (point-min))) #'org-get-next-sibling)
  (org-forward-nav-tests--assert-parity "* Only" (lambda () (goto-char (point-min)))
                                        (lambda () (org-forward-heading-same-level 1)))
  (with-temp-buffer
    (insert "* A\n** Child 1\n** Child 2\n* B\n")
    (org-mode)
    (goto-char (point-min))
    (org-forward-heading-same-level 1)
    (should (looking-at-p "\\* B"))
    (goto-char (point-min))
    (search-forward "** Child 2")
    (goto-char (line-beginning-position))
    (delete-char 1)
    (goto-char (point-min))
    (org-forward-heading-same-level 1)
    (should (looking-at-p "\\* Child 2"))))

(ert-deftest org-forward-nav-indirect-buffer-narrowing ()
  "Verify forward same-level navigation in a narrowed indirect buffer."
  (let* ((base (generate-new-buffer " *org-nav-base*"))
         (ind nil))
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert "* A\n** C1\n** C2\n* B\n")
            (org-mode))
          (setq ind (make-indirect-buffer base " *org-nav-ind*" t))
          (with-current-buffer ind
            (org-forward-nav-tests--goto "** C1")
            (let ((beg (point)))
              (search-forward "* B")
              (narrow-to-region beg (match-beginning 0)))
            (goto-char (point-min))
            (org-forward-heading-same-level 1)
            (should (looking-at-p "\\*\\* C2"))
            (org-forward-heading-same-level 1)
            (should (looking-at-p "\\*\\* C2"))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(ert-deftest org-forward-nav-fallbacks-custom-odd-and-deep ()
  "Verify fallbacks for custom regexps, odd levels, custom `outline-level', and >=255 stars."
  (let ((doc "* A\n** B\n*** C\n* D\n"))
    (org-forward-nav-tests--assert-parity
     doc (lambda () (goto-char (point-min)))
     (lambda ()
       (let ((org-outline-regexp-bol "^\\*\\{1,2\\} "))
         (org-forward-heading-same-level 1))))
    (org-forward-nav-tests--assert-parity
     doc (lambda () (setq-local org-odd-levels-only t) (goto-char (point-min)))
     (lambda () (org-forward-heading-same-level 1)))
    (org-forward-nav-tests--assert-parity
     doc (lambda () (goto-char (point-min)))
     (lambda ()
       (let ((outline-level (lambda () 1)))
         (org-get-next-sibling)))))
  (let* ((s255 (make-string 255 ?*))
         (s256 (make-string 256 ?*))
         (deep (format "%s A\n%s Child\n%s B\n" s255 s256 s255)))
    (dolist (op (list (lambda () (org-forward-heading-same-level 1))
                      #'org-get-next-sibling
                      #'org-goto-sibling))
      (org-forward-nav-tests--assert-parity
       deep (lambda () (goto-char (point-min))) op))))

(provide 'org-forward-nav-tests)
;;; org-forward-nav-tests.el ends here
