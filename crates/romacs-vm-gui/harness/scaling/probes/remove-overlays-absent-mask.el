;;; remove-overlays-absent-mask.el --- scaling probe  -*- lexical-binding: t -*-

;; `remove-overlays' for an absent non-nil property value across N unrelated
;; `face' overlays: the overlay property mask proves no overlay can match and
;; short-circuits in O(1) through the shipped `subr.el' binding.
(scaling-probe remove-overlays-absent-mask :n 1000 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-remove-overlays-absent-mask")
           (erase-buffer)
           (insert "0123456789abcdefghij\n")
           (dotimes (_ n)
             (overlay-put (make-overlay 1 11) 'face 'bold))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 400)
            (remove-overlays nil nil 'diff-mode 'fine))))
