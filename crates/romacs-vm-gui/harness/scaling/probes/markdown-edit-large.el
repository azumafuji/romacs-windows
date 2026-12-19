;;; markdown-edit-large.el --- scaling probe  -*- lexical-binding: t -*-

;; Incremental Markdown block index (crate::markdown::index): editing and
;; resyncing 40 times across a document of N paragraphs and N/10 link
;; reference definitions costs O(log N) per edit rather than O(N).
;; Measured 2026-12-14: residual slope ~12 ins/block (2.43M -> 2.50M for
;; N=2000 -> 8000); budget 200 holds >15x margin and catches any O(N) walk.
(scaling-probe markdown-edit-large :n 2000 :k 4 :slope 200
  :setup (let ((buf (generate-new-buffer " scaling-md-edit")))
           (with-current-buffer buf
             (setq buffer-undo-list t)
             (let ((n-defs (max 1 (/ n 10)))
                   (chunks nil))
               (dotimes (i n)
                 (push (format "Paragraph %d with *em* and [ref][d%d].\n\n" i (mod i n-defs)) chunks))
               (dotimes (i n-defs)
                 (push (format "[d%d]: https://example.org/%d\n\n" i i) chunks))
               (push "Tail paragraph.\n\n" chunks)
               (insert (apply #'concat (nreverse chunks))))
             (romacs-markdown--block-at (point-min))
             (let ((def-start (save-excursion
                                (goto-char (point-min))
                                (search-forward "[d0]:")
                                (line-beginning-position))))
               (cons buf def-start))))
  :body (with-current-buffer (car it)
          (let* ((lim (cdr it))
                 (positions (list 12 (max 12 (/ lim 4)) (max 12 (/ lim 2))
                                  (max 12 (/ (* 3 lim) 4)) (max 12 (- lim 400)))))
            (dotimes (i 40)
              (let ((pos (nth (mod i 5) positions)))
                (goto-char pos)
                (insert "x")
                (romacs-markdown--block-at pos)))))
  :cleanup (when (buffer-live-p (car it))
             (kill-buffer (car it))))
