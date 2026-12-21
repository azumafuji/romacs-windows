;;; vc-change-patch-tests.el --- Tests for vc-change-patch  -*- lexical-binding: t -*-

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'vc-change-patch)

;; The status helpers, without selecting the other file's tests.
(let ((load-path (cons (file-name-directory (or load-file-name buffer-file-name)) load-path)))
  (cl-letf (((symbol-function 'ert-set-test) #'ignore))
    (require 'vc-status-tests)))

(ert-deftest vc-change-patch-quotes-paths ()
  ;; A control character C-quotes the path, its quote and backslash escaped too.
  (should (equal (vc-change--patch-header '(:file "t\tq\"\\\n\e" :status modified))
                 "--- \"a/t\\tq\\\"\\\\\\n\\033\"\n+++ \"b/t\\tq\\\"\\\\\\n\\033\"\n"))
  ;; Else a path is as it is, a space ending it at a tab.
  (should (equal (vc-change--patch-header '(:file "q\"\\ü" :status modified)) "--- a/q\"\\ü\n+++ b/q\"\\ü\n"))
  (should (equal (vc-change--patch-header '(:file "ü x" :status modified)) "--- a/ü x\t\n+++ b/ü x\t\n")))

;; A hunk's patch names its path whole: a tab or newline in it would cut
;; it short, to "x" for "x<TAB>y.txt", a file of the same lines here.
(ert-deftest vc-status-stages-hunks-of-awkward-paths ()
  (vc-status-tests--with-repo
    (let ((files (if (eq system-type 'windows-nt)
                     ;; Windows names cannot hold tabs, newlines, double
                     ;; quotes or backslashes; spaces, Unicode and a quote
                     ;; still need a faithful patch header.
                     '("x y.txt" "n l.txt" "ü x.txt" "q'quote.txt")
                   '("x\ty.txt" "n\nl.txt" "ü x.txt" "q\"\\.txt"))))
      (dolist (file (cons "x" files)) (vc-status-tests--write root file "1\n2\n"))
      (vc-status-tests--git root "add" "-A")
      (vc-status-tests--git root "commit" "-q" "-m" "paths")
      (dolist (file files) (vc-status-tests--write root file "1\nTWO\n"))
      (vc-status-tests--open root)
      (dolist (file files)
        (vc-status-tests--goto-line (vc-status-tests--expand 'unstaged file) "+TWO")
        (should-not (vc-status-tests--do #'vc-status-stage))
        (should (equal (vc-status-tests--git root "show" (concat ":" file)) "1\nTWO\n")))
      (should (equal (vc-status-tests--git root "show" ":x") "1\n2\n"))
      (dolist (file files)
        (vc-status-tests--goto-line (vc-status-tests--expand 'staged file) "+TWO")
        (should-not (vc-status-tests--do #'vc-status-unstage))
        (should (equal (vc-status-tests--git root "show" (concat ":" file)) "1\n2\n"))
        (should (equal (vc-status-tests--read root file) "1\nTWO\n")))
      (should (equal (vc-status-tests--git root "diff" "--cached") ""))
      (should (equal (vc-status-tests--read root "x") "1\n2\n")))))

(provide 'vc-change-patch-tests)
;;; vc-change-patch-tests.el ends here
