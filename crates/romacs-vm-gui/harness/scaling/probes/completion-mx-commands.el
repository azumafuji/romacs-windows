;;; completion-mx-commands.el --- Repeated M-x completions over one table  -*- lexical-binding: t -*-

;; Grow both the command set and the number of refinement keys through the
;; public `completion-all-completions' path over `romacs-commands--table'.
;; Rebuilding the candidate list on every key would be quadratic.
(scaling-probe completion-mx-commands :n 5000
  :setup (progn
           (require 'romacs-commands)
           (require 'romacs-fzf)
           (setq read-extended-command-predicate #'command-completion-default-include-p
                 romacs-commands--kept nil)
           (defalias (intern "qxj-zygote-process-manager-cmd") (lambda () (interactive)))
           (dolist (name (scaling--names "scaling-mx-cmd" n))
             (defalias (intern name) (lambda () (interactive))))
           (let* ((buf (current-buffer))
                  (pred (romacs-commands--predicate buf))
                  (table (romacs-commands--table pred buf)))
             (romacs-commands--candidates pred buf)
             (cons table pred)))
  :body (let ((completion-styles '(fzf))
              (completion-category-defaults nil)
              (completion-category-overrides nil)
              (target "qxj-zygote-process-manager-cmd")
              (table (car it))
              (pred (cdr it)))
          (dotimes (i (max 1 (/ n 1000)))
            (let* ((query (substring target 0 (min (+ i 3) (length target))))
                   (hits (completion-all-completions query table pred (length query))))
              (unless (and (equal (car hits) target) (atom (cdr hits)))
                (error "Wrong M-x completion for %s: %S" query hits))))))
