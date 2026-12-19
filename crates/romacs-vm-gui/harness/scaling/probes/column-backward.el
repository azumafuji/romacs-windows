;;; column-backward.el --- Columns during backward motion  -*- lexical-binding: t -*-

;; The tab affects the starting column but is outside the traversed suffix.
(scaling-probe column-backward :n 4096 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-column-backward")
           (erase-buffer)
           (setq-local tab-width 8)
           (insert "x\t" (make-string n ?λ))
           (unless (= (current-column) (+ 8 n)) (error "Wrong initial column"))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (i 512)
            (backward-char 1)
            (unless (= (current-column) (- (+ 8 n) i 1))
              (error "Wrong column after backward motion")))))
