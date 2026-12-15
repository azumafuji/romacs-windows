;;; romacs-truncate-tests.el --- Text kept within its width -*- lexical-binding: t; -*-
(require 'ert)
(require 'cl-lib)
(require 'romacs-truncate)
(require 'romacs-attach)
(require 'romacs-layer)

(defconst romacs-truncate-tests--long "abcdefghijklmnop.txt")

(ert-deftest romacs-truncate-never-passes-its-width ()
  (let ((truncate-string-ellipsis "..."))
    (dotimes (width 12)
      (should (<= (string-width (romacs-truncate romacs-truncate-tests--long width)) width)))))

(ert-deftest romacs-truncate-keeps-the-ellipsis-only-with-room-for-text ()
  (let ((truncate-string-ellipsis "..."))
    (should (equal (romacs-truncate "abcdefgh" 2) "ab"))
    (should (equal (romacs-truncate "abcdefgh" 3) "abc"))
    (should (equal (romacs-truncate "abcdefgh" 4) "a..."))
    (should (equal (romacs-truncate "abc" 8) "abc"))
    (should (equal (romacs-truncate "abc" -1) ""))
    (should (equal (romacs-truncate "abc" 5 ?\s) "abc  "))))

(ert-deftest romacs-truncate-a-chip-s-name-fits-its-width ()
  (let ((truncate-string-ellipsis "..."))
    (dotimes (width 24)
      (should (<= (string-width (romacs-truncate-middle "abcdef.txt" width)) width))
      (should (<= (string-width (romacs-truncate-middle romacs-truncate-tests--long width)) width)))
    (should (equal (romacs-truncate-middle romacs-truncate-tests--long 14) "abcd...nop.txt"))))

(ert-deftest romacs-truncate-a-toast-stays-within-its-columns ()
  (let ((truncate-string-ellipsis "...") (romacs-layer-toast-lines 1))
    (dolist (columns '(2 4 5 8 12 30))
      (dolist (row (split-string (romacs-layer--toast-text "Wrote /long/file.txt\nsecond\nthird" columns) "\n"))
        (should (<= (string-width row) columns))))))

(ert-deftest romacs-truncate-a-held-toast-keeps-all-its-rows ()
  ;; A question waiting on its answer (`romacs-layer-hold') is shown whole:
  ;; no row dropped, no ellipsis; the same text unheld is cut to its lines.
  (let* ((truncate-string-ellipsis "...") (romacs-layer-toast-lines 2)
         (question "Agent sessions at work end with Romacs here. Modified file buffers exist; discard unsaved changes? (y/n; C-g cancels)")
         (held (romacs-layer--toast-text (propertize question 'romacs-layer-hold t) 30))
         (cut (romacs-layer--toast-text question 30)))
    (should (string-suffix-p "(y/n; C-g cancels)" (string-replace "\n" " " held)))
    (should-not (string-match-p (regexp-quote "...") held))
    (should (> (length (split-string held "\n")) 2))
    (should (= (length (split-string cut "\n")) 2))
    (should (string-suffix-p "..." cut))))

(ert-deftest romacs-truncate-a-held-toast-makes-no-way ()
  ;; At one toast at most, newer messages show beside a held question, each
  ;; in the last one's place, never in the question's.
  (let ((romacs-layer--toasts nil) (romacs-layer--toast-lasting nil) (romacs-layer-toast-max 1))
    (cl-letf (((symbol-function 'romacs-layer--toast-buffer) (lambda () (generate-new-buffer " *toast*")))
              ((symbol-function 'romacs-layer--toast-area) (lambda () (list nil nil nil nil 40)))
              ((symbol-function 'romacs-layer--frame) (lambda (_) (selected-frame)))
              ((symbol-function 'romacs-layer-glass-parameters) #'ignore)
              ((symbol-function 'modify-frame-parameters) #'ignore)
              ((symbol-function 'set-window-start) #'ignore)
              ((symbol-function 'romacs-layer--toast-stack) #'ignore)
              ((symbol-function 'romacs-layer-hide) #'ignore))
      (unwind-protect
          (progn
            (romacs-layer-toast (propertize "Quit anyway? (y/n)" 'romacs-layer-hold t))
            (romacs-layer-toast "Mail from someone")
            (romacs-layer-toast "Another message")
            (should (equal (mapcar (lambda (toast) (substring-no-properties (nth 3 toast))) romacs-layer--toasts)
                           '("Another message" "Quit anyway? (y/n)"))))
        (dolist (toast romacs-layer--toasts) (cancel-timer (nth 2 toast)) (kill-buffer (car toast)))))))

(provide 'romacs-truncate-tests)
;;; romacs-truncate-tests.el ends here
