;;; dabbrev-expansions-tests.el --- Gathering every dabbrev expansion checks duplicates through a set  -*- lexical-binding: t -*-

;; `dabbrev--find-all-expansions', behind `dabbrev-completion' and
;; `dabbrev-capf', checks each match against the expansions found so far
;; through an `equal' set made for that gathering, where every other
;; search scans `dabbrev--last-table' as GNU's does.  These tests hold
;; the gathering to the list scan: the same expansions in the same order,
;; and the same table and search state after.

(require 'ert)
(require 'dabbrev)

(defun dabbrev-expansions-tests--state ()
  "The search state a gathering leaves."
  (list dabbrev--last-table dabbrev--last-expansion-location
        dabbrev--last-direction dabbrev--last-buffer (point)))

(defun dabbrev-expansions-tests--by-list (abbrev ignore-case)
  "ABBREV's expansions by `dabbrev--find-expansion' alone, and the state after."
  (should-not dabbrev--seen)
  (let (all expansion)
    (save-excursion
      (goto-char (point-min))
      (while (setq expansion (dabbrev--find-expansion abbrev -1 ignore-case))
        (push expansion all)))
    (cons all (dabbrev-expansions-tests--state))))

(defun dabbrev-expansions-tests--by-set (abbrev ignore-case)
  "ABBREV's expansions by `dabbrev--find-all-expansions', and the state after."
  (let ((all (dabbrev--find-all-expansions abbrev ignore-case)))
    (should-not dabbrev--seen)
    (cons all (dabbrev-expansions-tests--state))))

(defun dabbrev-expansions-tests--agree (abbrev ignore-case &optional table)
  "ABBREV's expansions from a fresh search seeded with TABLE.
Check that the list scan and the gathering agree on them and on the
state they leave."
  (let ((runs (mapcar (lambda (gather)
                        (dabbrev--reset-global-variables)
                        (setq dabbrev--last-table (copy-sequence table))
                        (funcall gather abbrev ignore-case))
                      '(dabbrev-expansions-tests--by-list
                        dabbrev-expansions-tests--by-set))))
    (should (equal (car runs) (cadr runs)))
    (car (cadr runs))))

(ert-deftest dabbrev-expansions-org-prefix-in-org-el ()
  "Every org- expansion in org.el, folded or not, as the list scan finds them."
  (with-temp-buffer
    (insert-file-contents (locate-library "org.el" t))
    (emacs-lisp-mode)
    (goto-char (point-max))
    (insert "\norg-")
    (let ((dabbrev-check-other-buffers nil))
      (should (< 1000 (length (dabbrev-expansions-tests--agree "org-" nil))))
      (dabbrev-expansions-tests--agree "org-" t))))

(ert-deftest dabbrev-expansions-fold-many-distinct-words ()
  "Folding keeps each word's first spelling unless case is distinct."
  (with-temp-buffer
    (dotimes (i 300)
      (insert (format "Org-Word-%d org-word-%d ORG-WORD-%d\n" i i (- 299 i))))
    (let ((dabbrev-check-other-buffers nil))
      (dolist (case '((nil case-replace 300) (t case-replace 300)
                      (t t 300) (t nil 900) (nil nil 300)))
        (let* ((dabbrev-case-distinction (nth 1 case))
               (found (dabbrev-expansions-tests--agree "org-" (car case))))
          (should (= (length found) (nth 2 case)))
          (should (equal (car (last found)) (if (car case) "Org-Word-0" "org-word-0"))))))))

(ert-deftest dabbrev-expansions-start-from-the-table-there ()
  "A table already holding expansions hides them; a reset shows them again."
  (with-temp-buffer
    (insert "org-a org-b org-c\norg-")
    (let ((dabbrev-check-other-buffers nil))
      (should (equal (dabbrev-expansions-tests--agree "org-" nil '("org-b"))
                     '("org-c" "org-a")))
      (should (equal dabbrev--last-table '("org-c" "org-a" "org-b")))
      (dabbrev--reset-global-variables)
      (let ((first (dabbrev--find-all-expansions "org-" nil)))
        (should (equal first '("org-c" "org-b" "org-a")))
        (should-not (dabbrev--find-all-expansions "org-" nil))
        (dabbrev--reset-global-variables)
        (should (equal (dabbrev--find-all-expansions "org-" nil) first))))))

(ert-deftest dabbrev-expansions-continue-in-a-friend-buffer ()
  "Expansions of a friend buffer follow the current buffer's, each once."
  (let ((other (generate-new-buffer "*dabbrev-expansions-friend*")))
    (unwind-protect
        (with-temp-buffer
          (with-current-buffer other (insert "org-x org-a org-y\n"))
          (insert "org-a org-b\norg-")
          (let ((dabbrev-check-other-buffers t)
                (dabbrev-friend-buffer-function (lambda (buffer) (eq buffer other))))
            (should (equal (dabbrev-expansions-tests--agree "org-" nil)
                           '("org-y" "org-x" "org-b" "org-a")))))
      (kill-buffer other))))

(ert-deftest dabbrev-expansions-set-answers-for-its-table-only ()
  "A rebound or reset table is scanned, and leaves the set as it was."
  (let* ((dabbrev--last-table (list "a"))
         (dabbrev--seen (dabbrev--seen-of dabbrev--last-table)))
    (should (dabbrev--seen-p "a"))
    (let ((dabbrev--last-table nil))
      (should-not (dabbrev--seen-p "a"))
      (dabbrev--remember "b")
      (should (dabbrev--seen-p "b"))
      (should (equal dabbrev--last-table '("b"))))
    (should-not (dabbrev--seen-p "b"))
    (dabbrev--remember "c")
    (should (equal dabbrev--last-table '("c" "a")))
    (should (dabbrev--seen-p "c"))
    (setq dabbrev--last-table nil)
    (should-not (dabbrev--seen-p "c"))))

(ert-deftest dabbrev-expansions-expand-cycles-after-a-gathering ()
  "`dabbrev-expand' cycles through distinct expansions after a gathering."
  (with-temp-buffer
    (insert "org-a org-b org-a org-c\norg-")
    (let ((dabbrev-check-other-buffers nil)
          (this-command 'dabbrev-expand)
          (last-command nil))
      (dabbrev--reset-global-variables)
      (should (= (length (dabbrev--find-all-expansions "org-" nil)) 3))
      (dolist (word '("org-c" "org-a" "org-b"))
        (dabbrev-expand nil)
        (setq last-command this-command)
        (should (equal (buffer-substring (line-beginning-position) (point)) word))))))

;;; dabbrev-expansions-tests.el ends here
