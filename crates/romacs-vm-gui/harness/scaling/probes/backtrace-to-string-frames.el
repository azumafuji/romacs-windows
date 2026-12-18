;;; backtrace-to-string-frames.el --- scaling probe  -*- lexical-binding: t -*-

;; `backtrace-to-string', as ERT's batch report prints a failure, over a
;; stack N calls deep, each through a closure and `apply'.  A Backtrace
;; buffer links each frame's function to its file, a `symbol-file' search
;; of all of `load-history' (twice for a primitive); the string drops the
;; links and searches none.  Held by its slope, instructions per level of
;; three frames: about 860,000 printing them.  A search of the batch
;; world's `load-history' costs about 4,300,000, so the budget fails a
;; single search a level returning; searching for every link, as the
;; string once did, cost 14,300,000.

(defun scaling--bt-string-stack (n)
  "The frames of a stack N calls of this function deep, each through a
closure and `apply'."
  (if (> n 0)
      (apply (lambda (m) (scaling--bt-string-stack m)) (list (1- n)))
    (backtrace-get-frames 'scaling--bt-string-stack)))

(scaling-probe backtrace-to-string-frames :n 200 :k 4 :slope 1500000
  :setup (progn (require 'backtrace) (require 'romacs-backtrace) (require 'help-fns)
                (setq max-lisp-eval-depth (max max-lisp-eval-depth (* 20 n)))
                (scaling--bt-string-stack n))
  :body (backtrace-to-string it))
