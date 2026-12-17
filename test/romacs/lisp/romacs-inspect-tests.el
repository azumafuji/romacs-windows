;;; romacs-inspect-tests.el --- Inspect flushed stalls  -*- lexical-binding: t; -*-
(require 'ert)
(require 'cl-lib)
(require 'romacs-usage-log)
(require 'romacs-inspect)

(ert-deftest romacs-inspect-bounded-history ()
  (let* ((row "{\"during\":\"session\",\"kind\":\"stall\",\"ms\":1000,\"met_ms\":17,\"t\":3}\n")
         (tail (concat row "{\"kind\":\"stall\",\"during\":\"session\",\"ms\":8}\n"
                       "{\"kind\":\"stall\",\"during\":\"startup\",\"ms\":9,\"t\":3,\"met_ms\":17}\n"
                       "{\"kind\":\"stall\""))
         (file (make-temp-file "inspect" nil nil (concat row tail))))
    (unwind-protect
        (dolist (extra '(0 8))
          (let* ((romacs-inspect--bytes (+ extra (string-bytes tail)))
                 (history (romacs-inspect--history file)))
            (should (= (length history) 1))
            (should (= (plist-get (car history) :met_ms) 17))))
      (delete-file file))))

(ert-deftest romacs-inspect-input-delay-and-frame ()
  (with-temp-buffer
    (romacs-inspect--recent
     '((:met_ms 7 :ms 7000 :t 61 :span 1 :sample_missing "no-safe-point")
       (:met_ms 9 :ms 1000 :t 62 :span 2 :samples [["romacs-inspect"] []])))
    (goto-char (point-min))
    (should (search-forward "Span 2" nil t))
    (should (search-forward "romacs-inspect" nil t))
    (let (target)
      (cl-letf (((symbol-function 'find-function) (lambda (fn) (setq target fn))))
        (button-activate (button-at (1- (point)))))
      (should (eq target 'romacs-inspect)))
    (should (search-forward "Span 1" nil t))
    (should (search-forward "no-safe-point" nil t))))

(ert-deftest romacs-inspect-command-and-refresh ()
  (let ((romacs-usage-log-file nil))
    (save-window-excursion
      (unwind-protect
          (progn
            (romacs-inspect)
            (should (derived-mode-p 'romacs-inspect-mode))
            (should buffer-read-only)
            (should (search-forward "Session logging is off." nil t))
            (cl-letf (((symbol-function 'romacs-turn-waits)
                       (lambda () (list (cons 42 (current-buffer)) '(13 . poll)))))
              (revert-buffer nil t))
            (should (search-forward "#42  *Romacs Inspect*" nil t))
            (should (search-forward "#13  poll" nil t)))
        (when (get-buffer "*Romacs Inspect*") (kill-buffer "*Romacs Inspect*"))))))

(provide 'romacs-inspect-tests)
;;; romacs-inspect-tests.el ends here
