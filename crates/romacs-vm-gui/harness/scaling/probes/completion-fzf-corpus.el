;;; completion-fzf-corpus.el --- Repeated filters over one directory  -*- lexical-binding: t -*-

;; The first pass builds the index after the harness collects. Grow both
;; the source and the number of keys, retaining one match throughout.
;; Scanning the full source again per refinement would be quadratic.
(scaling-probe completion-fzf-corpus :n 5000
  :setup (let ((files (list "zygote-process-manager.rs")))
           (dotimes (i n files)
             (push (format "src/project/module-%d/other.rs" i) files)))
  :body (let ((target "zygote-process-manager.rs"))
          (dotimes (i (max 1 (/ n 1000)))
            (let ((query (substring target 0 (min (+ i 2) (length target)))))
              (unless (equal (romacs--fzf-filter it query 'smart nil) (list target))
                (error "Wrong completion for %s" query))))))
