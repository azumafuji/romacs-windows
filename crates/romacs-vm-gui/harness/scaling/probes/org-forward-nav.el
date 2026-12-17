;;; org-forward-nav.el --- scaling probe  -*- lexical-binding: t -*-

;; Forward same-level Org navigation (`org-forward-heading-same-level',
;; `org-get-next-sibling' and `org-goto-sibling') jumping past N child
;; headings (512 to 16384 at k 32) to the next top-level sibling.  Warm,
;; the native Org index resolves subtree end in O(log N): budget 0.5.
(scaling-probe org-forward-nav :n 512 :k 32 :budget 0.5
  :setup (progn
           (require 'org)
           (with-current-buffer (get-buffer-create " scaling-org-forward-nav")
             (erase-buffer)
             (insert "* Left\n")
             (dotimes (_ n) (insert "** Child\n"))
             (let ((target (point)))
               (insert "* Right\n")
               (org-mode)
               (goto-char (point-min))
               (org-forward-heading-same-level 1)
               (unless (= (point) target)
                 (error "org-forward-nav: setup landed at %d, expected %d" (point) target))
               (cons (current-buffer) target))))
  :body (with-current-buffer (car it)
          (let ((target (cdr it)))
            (dotimes (_ 20)
              (goto-char (point-min))
              (org-forward-heading-same-level 1)
              (unless (= (point) target) (error "bad forward-heading point %d" (point)))
              (goto-char (point-min))
              (unless (= (org-get-next-sibling) target) (error "bad next-sibling point %d" (point)))
              (goto-char (point-min))
              (unless (and (org-goto-sibling) (= (point) target))
                (error "bad goto-sibling point %d" (point)))))))
