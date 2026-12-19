;;; overlay-change-hooks-mask.el --- scaling probe  -*- lexical-binding: t -*-

;; Editing at the boundary of N non-rear-advancing `face' overlays and writing
;; text properties across them: the conservative overlay property mask proves
;; no overlay carries modification/insert hooks or a category, so
;; `overlay_change_hooks' skips collecting and sorting the N overlays in O(1).
(scaling-probe overlay-change-hooks-mask :n 1000 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-overlay-hooks-mask")
           (erase-buffer)
           (insert "0123456789abcdefghij\n")
           (dotimes (_ n)
             (let ((ov (make-overlay 1 11)))
               (overlay-put ov 'face 'bold)))
           (current-buffer))
  :body (with-current-buffer it
          (let ((buffer-undo-list t))
            (dotimes (j 400)
              (goto-char 11)
              (insert "x")
              (delete-region 11 12)
              (put-text-property 2 9 'face (if (= (% j 2) 0) 'bold 'italic))))))
