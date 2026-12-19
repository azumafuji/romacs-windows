;;; treesit-distant-edits.el --- Tracking distant edits  -*- lexical-binding: t -*-

;; Keep the edit count fixed while growing the intervening newline count.
(scaling-probe treesit-distant-edits :n 4096 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-treesit-distant-edits")
           (erase-buffer)
           (insert (make-string n ?\n))
           (setq-local treesit-languages-require-line-column-tracking '(c))
           (unless (treesit-parser-tracking-line-column-p (treesit-parser-create 'c))
             (error "Parser is not tracking coordinates"))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 64)
            (goto-char (point-min)) (insert "x") (delete-char -1)
            (goto-char (point-max)) (insert "x") (delete-char -1))))
