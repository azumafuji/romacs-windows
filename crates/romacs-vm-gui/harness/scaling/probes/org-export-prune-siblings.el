;;; org-export-prune-siblings.el --- scaling probe  -*- lexical-binding: t -*-

;; `org-export--prune-tree' over an Org document with N comments
;; between paragraphs in one section, N statistics cookies in one
;; paragraph under stat:nil, and N top-level headings, most of them
;; :noexport:.  Each removal splices its sibling list in place and
;; knows the previous sibling without a scan: work grows O(N), not
;; O(N^2).
(scaling-probe org-export-prune-siblings :n 500 :k 4
  :setup (progn
           (require 'ox)
           (require 'ox-ascii)
           (with-current-buffer (get-buffer-create " scaling-org-export-prune")
             (erase-buffer)
             (insert "#+OPTIONS: stat:nil\n")
             (dotimes (i n) (insert (format "Para %d.\n# comment %d\n\n" i i)))
             (dotimes (i n) (insert (format "w%d.[%d/9] " i (% i 9))))
             (insert "\n\n")
             (dotimes (i n)
               (insert (format "* H%d%s\nBody %d.\n" i (if (zerop (% i 8)) "" " :noexport:") i)))
             (org-mode)
             (let* ((backend (org-export-get-backend 'ascii))
                    (info (org-combine-plists
                           (org-export--get-export-attributes backend nil nil nil)
                           (org-export--get-buffer-attributes)
                           (org-export-get-environment backend nil nil))))
               (plist-put info :back-end backend)
               (list (current-buffer) (org-element-parse-buffer nil nil 'defer) info))))
  :body (with-current-buffer (car it)
          (let ((tree (nth 1 it)))
            (org-export--prune-tree tree (nth 2 it))
            (let ((kept (length (org-element-map tree 'headline #'identity))))
              (unless (= kept (/ (+ n 7) 8))
                (error "org-export-prune-siblings: kept %d headings of %d" kept n))))))
