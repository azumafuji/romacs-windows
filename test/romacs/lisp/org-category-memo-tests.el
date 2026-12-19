;;; org-category-memo-tests.el --- Org #+CATEGORY scan memo  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; `org-element--get-category' scans the whole buffer for #+CATEGORY.
;; Native lookups build a fresh `org-data' per call, so the scan is
;; memoized on what it reads.  Every case looks up, changes something
;; the category depends on, and looks up again.

(require 'ert)
(require 'org)
(require 'org-element)

(defmacro org-category-memo-tests--with-org (text &rest body)
  "Run BODY in an Org buffer holding TEXT."
  (declare (indent 1))
  `(with-temp-buffer
     (insert ,text)
     (org-mode)
     ,@body))

(defun org-category-memo-tests--set (from to)
  "Replace the first FROM in the buffer with TO."
  (save-excursion
    (goto-char (point-min))
    (search-forward from)
    (replace-match to t t)))

(ert-deftest org-category-memo-scans-once-for-many-lookups ()
  "Inherited lookups on fresh native roots scan once per text state."
  (org-category-memo-tests--with-org
      (concat (mapconcat (lambda (i) (format "* TODO Task %d\nBody %d.\n" i i))
                         (number-sequence 1 50) "")
              "#+CATEGORY: Work\n")
    (should (org-romacs-engine--active-p))
    (let* ((scans 0)
           (count (lambda (&rest _) (setq scans (1+ scans)))))
      (advice-add 'org-element--category-keyword :before count)
      (unwind-protect
          (progn
            (goto-char (point-min))
            (while (re-search-forward "^\\* TODO" nil t)
              (should (equal (org-get-category) "Work")))
            (should (= scans 1))
            (org-category-memo-tests--set "Body 7." "Body seven.")
            (should (equal (org-get-category) "Work"))
            (should (= scans 2)))
        (advice-remove 'org-element--category-keyword count)))))

(ert-deftest org-category-memo-follows-text-edits ()
  "Adding, changing, hiding and deleting the keyword shows at once."
  (org-category-memo-tests--with-org "* A\nbody\n"
    (should (null (org-element--get-category)))
    (goto-char (point-max))
    (insert "#+CATEGORY: End\n")
    (should (equal (org-element--get-category) "End"))
    ;; Same length, no hooks: only the change tick tells.
    (let ((inhibit-modification-hooks t))
      (org-category-memo-tests--set "End" "Fin"))
    (should (equal (org-element--get-category) "Fin"))
    (org-category-memo-tests--set "#+CATEGORY: Fin\n"
                                  "#+begin_example\n#+CATEGORY: Fin\n#+end_example\n")
    (should (null (org-element--get-category)))
    (org-category-memo-tests--set "#+begin_example\n#+CATEGORY: Fin\n#+end_example\n" "")
    (should (null (org-element--get-category)))))

(ert-deftest org-category-memo-follows-restriction-and-case ()
  "The memo keys on where the scan starts and `case-fold-search'."
  (org-category-memo-tests--with-org "* A\nbody\n* B\n#+category: low\n"
    ;; `org-mode' copied the keyword into `org-category': only the scan answers.
    (setq-local org-category nil)
    (let ((case-fold-search t))
      (should (equal (org-element--get-category) "low"))
      (let ((case-fold-search nil))
        (should (null (org-element--get-category))))
      ;; The scan widens but starts from the narrowed end.
      (goto-char (point-min))
      (search-forward "* B")
      (narrow-to-region (point-min) (line-beginning-position))
      (should (null (org-element--get-category)))
      (widen)
      (should (equal (org-element--get-category) "low")))))

(ert-deftest org-category-memo-default-stays-live ()
  "`org-category' and the visited file name are read on every call."
  (org-category-memo-tests--with-org "* A\n"
    (setq buffer-file-name (expand-file-name "first.org" temporary-file-directory))
    (should (equal (org-element--get-category) "first"))
    (setq buffer-file-name (expand-file-name "second.org" temporary-file-directory))
    (should (equal (org-element--get-category) "second"))
    (setq-local org-category 'Var)
    (should (equal (org-element--get-category) "Var"))
    (setq buffer-file-name nil)))

(ert-deftest org-category-memo-indirect-buffers ()
  "Edits through either buffer reach lookups in the other."
  (org-category-memo-tests--with-org "* A\n#+CATEGORY: One\n"
    (let ((base (current-buffer))
          (indirect (make-indirect-buffer (current-buffer) " *org-category-memo*" t)))
      (unwind-protect
          (progn
            (should (equal (org-element--get-category) "One"))
            (with-current-buffer indirect
              (should (equal (org-element--get-category) "One"))
              (org-category-memo-tests--set "One" "Two"))
            (should (equal (org-element--get-category) "Two"))
            (org-category-memo-tests--set "Two" "Three")
            (with-current-buffer indirect
              (should (equal (org-element--get-category) "Three")))
            (should (eq (current-buffer) base)))
        (kill-buffer indirect)))))

(ert-deftest org-category-memo-stays-with-its-buffer ()
  "A clone takes the memo with its locals but reads its own text."
  (let ((buffer (generate-new-buffer "org-category-memo"))
        clone)
    (unwind-protect
        (with-current-buffer buffer
          (insert "* A\n#+CATEGORY: Old\n")
          (org-mode)
          (should (equal (org-element--get-category) "Old"))
          (org-category-memo-tests--set "Old" "New")
          (setq clone (clone-buffer))
          (with-current-buffer clone
            (should (equal (org-element--get-category) "New"))))
      (kill-buffer buffer)
      (when (buffer-live-p clone) (kill-buffer clone)))))

(ert-deftest org-category-memo-returns-fresh-strings ()
  "Changing one result leaves later results intact."
  (org-category-memo-tests--with-org "* A\n#+CATEGORY: Kept\n"
    (let ((first (org-element--get-category)))
      (aset first 0 ?X)
      (should (equal (org-element--get-category) "Kept")))))

(provide 'org-category-memo-tests)
;;; org-category-memo-tests.el ends here
