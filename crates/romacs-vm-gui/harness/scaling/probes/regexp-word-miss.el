;;; regexp-word-miss.el --- Missing suffix after a word  -*- lexical-binding: t -*-

;; The word test consults the syntax table. A long run can fail with few retries.
(scaling-probe regexp-word-miss :n 4096 :k 4 :budget 1.25
  :setup (make-string n ?a)
  :body (let ((case-fold-search nil))
          (dotimes (_ 3)
            (when (string-match "\\w[a-z]+!" it) (error "Spurious suffix")))))
