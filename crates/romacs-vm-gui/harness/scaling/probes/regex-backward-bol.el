;;; regex-backward-bol.el --- scaling probe  -*- lexical-binding: t -*-

;; Backward regexp search: a failing greedy pattern (`[ \t]+bar`) over a
;; growing run of N spaces (O(N^2) without the linear backward Pike VM,
;; O(N) with it) paired with `^\s(` (`beginning-of-defun`) jumping
;; line-to-line via `memrchr`.  Total work stays linear in N (:budget 1.25).
(scaling-probe regex-backward-bol :n 8000 :k 8 :budget 1.25
  :setup (with-current-buffer (get-buffer-create " *scaling-regex-backward-bol*")
           (erase-buffer)
           (insert "(defun root ()\n")
           (insert (make-string n ?\s))
           (insert "\n")
           (dotimes (_ (/ n 64))
             (insert "  (let ((x 1) (y 2)) (+ x y))\n"))
           (current-buffer))
  :body (with-current-buffer it
          (goto-char (point-max))
          (re-search-backward "[ \t]+bar" nil t)
          (goto-char (point-max))
          (re-search-backward "^\\s(" nil t)))
