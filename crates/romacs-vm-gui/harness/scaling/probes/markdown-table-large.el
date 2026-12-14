;;; markdown-table-large.el --- scaling probe  -*- lexical-binding: t -*-

;; GFM pipe tables (crate::markdown::spans & crate::markdown::table):
;; fontifying, grid rendering, and aligning an N-row x 8-column table with
;; inline markup and links stay linear in the number of cells.
(scaling-probe markdown-table-large :n 250 :k 4
  :setup (let* ((hdr "| H1 | H2 | H3 | H4 | H5 | H6 | H7 | H8 |\n")
                (sep "|---|---|---|---|---|---|---|---|\n")
                (row "| *a* | `b` | [c](u) | **d** | ~~e~~ | `f\\|g` | h | i |\n"))
           (concat hdr sep (apply #'concat (make-list n row))))
  :body (progn
          (romacs-markdown--table-align it)
          ;; LITERAL=nil enables descriptive link hiding (`link_hide' + `shown').
          (romacs-markdown--table-grid it 120 nil nil)
          (with-temp-buffer
            (insert it)
            (with-silent-modifications
              (romacs-markdown--fontify (point-min) (point-max) nil nil t)))))
