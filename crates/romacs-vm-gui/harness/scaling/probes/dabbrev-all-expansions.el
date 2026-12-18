;;; dabbrev-all-expansions.el --- scaling probe  -*- lexical-binding: t -*-

;; `dabbrev-completion' gathers every expansion of a prefix: N distinct
;; words, each found twice, each checked against the expansions found
;; before it, which a scan of the list makes quadratic.
(scaling-probe dabbrev-all-expansions :n 2000
  :setup (with-current-buffer (generate-new-buffer " *scaling-dabbrev*")
           (require 'dabbrev)
           (dotimes (i n)
             (insert (format "(org-word-%d x) org-word-%d\n" i (- n i 1))))
           (insert "org-")
           (current-buffer))
  :body (with-current-buffer it
          (dabbrev--reset-global-variables)
          (setq dabbrev--check-other-buffers nil)
          (unless (= (length (dabbrev--find-all-expansions "org-" nil)) n)
            (error "Expected %d expansions" n))))
