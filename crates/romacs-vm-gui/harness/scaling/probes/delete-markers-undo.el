;;; delete-markers-undo.el --- scaling probe  -*- lexical-binding: t -*-

;; 500 `delete-char' edits with undo enabled in a buffer holding N/2 markers
;; (including stationary boundary markers and moving markers) and N overlays:
;; `moving_on_delete' and `Referrers' anchor index make each deletion
;; O(log M + k log k) instead of scanning all M+O referrers in O(D * (M + O)).
;; Held by slope (measured residual ~168 across 500 deletes = ~0.34 insns per
;; extra marker/overlay per delete; linear scan costs ~50,000 per unit of N).
(scaling-probe delete-markers-undo :n 2000 :slope 600
  :setup (with-current-buffer (get-buffer-create " scaling-delete-markers-undo")
           (erase-buffer)
           (insert (make-string (+ 2000 (* 2 n)) ?a))
           (let ((ms nil) (os nil))
             (push (copy-marker 1 nil) ms)
             (dotimes (i (/ n 2))
               (push (copy-marker (+ 2 i)) ms))
             (dotimes (i n)
               (push (make-overlay (+ 1000 i) (+ 1001 i)) os))
             (setq buffer-undo-list nil)
             (list (current-buffer) ms os)))
  :body (with-current-buffer (car it)
          (goto-char 1)
          (dotimes (_ 500)
            (delete-char 1))
          (length buffer-undo-list)))
