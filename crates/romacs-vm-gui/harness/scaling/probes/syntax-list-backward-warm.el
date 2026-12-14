;;; syntax-list-backward-warm.el --- scaling probe  -*- lexical-binding: t -*-

;; A backward match from the closer of one list that holds the whole
;; buffer, N lines of about 64 characters (64K to 4M at k 64), as
;; show-paren-mode and backward-sexp ask.  Warm, the scan folds the
;; backward B-tree summaries between: O(log N), budget 0.5.
(scaling-probe syntax-list-backward-warm :n 1000 :k 64 :budget 0.5
  :setup (with-current-buffer (scaling--syntax-buffer " scaling-list-backward-warm" n)
           (setq-local parse-sexp-ignore-comments t)
           (goto-char (point-min))
           (insert "{\n")
           (goto-char (point-max))
           (insert "}\n")
           (scan-lists (point-max) -1 0)
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 20)
            (scan-lists (point-max) -1 0))))
