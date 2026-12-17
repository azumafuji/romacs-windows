;;; replace-matching-lines-bulk.el --- scaling probe  -*- lexical-binding: t -*-

;; Bulk `copy-matching-lines' and `kill-matching-lines' over N matching lines
;; (varying accumulated kill output from 256 KiB to 1 MiB across N -> 4*N)
;; with ordinary clipboard hooks and GC active (`scaling-collecting'):
;; batching pieces and joining once via `mapconcat' (plus native span deletion
;; for `kill-matching-lines') keeps work O(N) instead of quadratic O(N^2)
;; prefix concatenation.
(scaling-probe replace-matching-lines-bulk :n 1024 :k 4 :budget 1.25
  :setup (progn
           (require 'replace)
           (let ((copy-buf (get-buffer-create " scaling-replace-copy"))
                 (kill-buf (get-buffer-create " scaling-replace-kill"))
                 (pad (make-string 240 ?x)))
             (dolist (buf (list copy-buf kill-buf))
               (with-current-buffer buf
                 (erase-buffer)
                 (buffer-enable-undo)
                 (dotimes (i n)
                   (insert (format "hit %06d %s\n" i pad))
                   (insert (format "mis %06d %s\n" i pad)))
                 (setq buffer-undo-list nil)
                 (goto-char (point-min))))
             (cons copy-buf kill-buf)))
  :body (scaling-collecting
         (let ((kill-ring nil)
               (kill-ring-yank-pointer nil)
               (last-command nil)
               (interprogram-cut-function nil)
               (interprogram-paste-function nil))
           (with-current-buffer (car it)
             (let ((copied (copy-matching-lines "^hit")))
               (unless (and (= copied n) (= (length (car kill-ring)) (* 252 n)))
                 (error "Unexpected copy-matching-lines result"))))
           (setq kill-ring nil
                 kill-ring-yank-pointer nil
                 last-command nil)
           (with-current-buffer (cdr it)
             (let ((killed (kill-matching-lines "^hit")))
               (unless (and (= killed n) (= (length (car kill-ring)) (* 252 n)))
                 (error "Unexpected kill-matching-lines result")))))))
