;;; completion-project-files.el --- Repeated project completions over one table  -*- lexical-binding: t -*-

;; Grow both the file list and the number of refinement keys through the
;; public `completion-all-completions' path over `project--file-completion-table'.
;; Rebuilding the candidate list on every key would be quadratic.
(scaling-probe completion-project-files :n 5000
  :setup (progn
           (require 'project)
           (require 'romacs-fzf)
           (let ((files (list "zygote-process-manager.rs")))
             (dotimes (i n)
               (push (format "src/project/module-%d/other.rs" i) files))
             (project--file-completion-table files)))
  :body (let ((completion-styles '(fzf))
              (completion-category-defaults nil)
              (completion-category-overrides nil)
              (target "zygote-process-manager.rs"))
          (dotimes (i (max 1 (/ n 1000)))
            (let* ((query (substring target 0 (min (+ i 2) (length target))))
                   (hits (completion-all-completions query it nil (length query))))
              (unless (and (equal (car hits) target) (atom (cdr hits)))
                (error "Wrong project completion for %s: %S" query hits))))))
