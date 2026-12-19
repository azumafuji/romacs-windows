;;; vc-git-visit.el --- Local Git file visits across repo sizes  -*- lexical-binding: t -*-

;; Visiting a fixed number of tracked files in a local Git repository of
;; N committed files should keep VM work flat in N and spawn at most 2
;; git processes per visit (ls-files + scoped status --porcelain=v2).
;; At 400 files, run-to-run variation reached 241k instructions over
;; 20 visits. Use 3200 to 12800 files to resolve growth above that noise.
(scaling-probe vc-git-visit :n 3200 :k 4 :slope 200
  :setup (let* ((dir (file-name-as-directory (make-temp-file "scaling-vc-git-" t)))
                (home (file-name-as-directory (make-temp-file "scaling-vc-home-" t)))
                (default-directory dir)
                (process-environment
                 (append (list (concat "HOME=" (directory-file-name home))
                               "GIT_CONFIG_GLOBAL=/dev/null"
                               "GIT_CONFIG_NOSYSTEM=1"
                               "GIT_AUTHOR_NAME=A" "GIT_AUTHOR_EMAIL=a@b.c"
                               "GIT_COMMITTER_NAME=A" "GIT_COMMITTER_EMAIL=a@b.c")
                         process-environment)))
           (require 'vc-git)
           (call-process vc-git-program nil nil nil "init" "-q" "-b" "main")
           (call-process vc-git-program nil nil nil "config" "commit.gpgsign" "false")
           (dotimes (i n)
             (write-region (format "line %d\n" i) nil
                           (expand-file-name (format "f%04d.txt" i) dir) nil 'silent))
           (call-process vc-git-program nil nil nil "add" ".")
           ;; Finish packing before cleanup removes the temporary repository.
           (call-process vc-git-program nil nil nil "-c" "maintenance.autoDetach=false"
                         "commit" "-q" "-m" "init")
           (vc-git--program-version)
           (list dir home nil))
  :body (let* ((dir (nth 0 it))
               (vc-handled-backends '(Git))
               (spawns 0)
               (orig (symbol-function #'process-file))
               (bufs nil))
          (cl-letf (((symbol-function #'process-file)
                     (lambda (&rest args)
                       (setq spawns (1+ spawns))
                       (apply orig args))))
            (dotimes (i 20)
              (let ((buf (find-file-noselect
                          (expand-file-name (format "f%04d.txt" i) dir))))
                (push buf bufs)
                (with-current-buffer buf
                  (unless (equal (substring-no-properties vc-mode) " Git-main")
                    (error "Unexpected vc-mode: %S" vc-mode))))))
          (setcar (nthcdr 2 it) bufs)
          (unless (= spawns 40)
            (error "Expected 40 git spawns for 20 visits, got %d" spawns)))
  :cleanup (progn
             (dolist (buf (nth 2 it))
               (when (buffer-live-p buf) (kill-buffer buf)))
             (delete-directory (nth 0 it) t)
             (delete-directory (nth 1 it) t)))
