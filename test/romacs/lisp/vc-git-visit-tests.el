;;; vc-git-visit-tests.el --- Tests for scoped local Git visit status  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'vc)
(require 'vc-git)
(require 'vc-git-visit)

(defmacro vc-git-visit-tests--with-repo (dir &rest body)
  "Run BODY in an isolated temporary Git repository bound to DIR."
  (declare (indent 1))
  `(let* ((,dir (file-name-as-directory (make-temp-file "vc-git-visit-" t)))
          (home (file-name-as-directory (make-temp-file "vc-git-visit-home-" t)))
          (default-directory ,dir)
          (vc-handled-backends '(Git))
          (process-environment
           (append (list (concat "HOME=" (directory-file-name home))
                         "GIT_CONFIG_GLOBAL=/dev/null"
                         "GIT_CONFIG_NOSYSTEM=1"
                         "GIT_AUTHOR_NAME=Tester"
                         "GIT_AUTHOR_EMAIL=tester@example.com"
                         "GIT_COMMITTER_NAME=Tester"
                         "GIT_COMMITTER_EMAIL=tester@example.com")
                   process-environment)))
     (unwind-protect
         (progn
           (should (zerop (call-process vc-git-program nil nil nil
                                        "init" "-q" "-b" "main")))
           (should (zerop (call-process vc-git-program nil nil nil
                                        "config" "commit.gpgsign" "false")))
           (vc-git--program-version)
           ,@body)
       (delete-directory ,dir t)
       (delete-directory home t))))

(defun vc-git-visit-tests--git (&rest args)
  "Run git ARGS in `default-directory', signaling on failure."
  (with-temp-buffer
    (let ((exit (apply #'call-process vc-git-program nil t nil args)))
      (unless (zerop exit)
        (error "git %S failed (%s): %s" args exit (buffer-string)))
      (string-trim (buffer-string)))))

(defun vc-git-visit-tests--count-visit (file)
  "Visit FILE via `find-file-noselect', returning (BUFFER . SPAWN-COUNT)."
  (let ((spawns 0)
        (orig (symbol-function #'process-file)))
    (cl-letf (((symbol-function #'process-file)
               (lambda (&rest args)
                 (setq spawns (1+ spawns))
                 (apply orig args))))
      (cons (find-file-noselect file) spawns))))

(ert-deftest vc-git-visit-test-parse-v2 ()
  "Pure parser handles headers, statuses, renames, conflicts and filtering."
  (let* ((sha "0123456789abcdef0123456789abcdef01234567")
         (clean (vc-git-visit--parse-v2
                 (concat "# branch.oid " sha "\0"
                         "# branch.head main\0")
                 "a.txt")))
    (should (eq (plist-get clean :state) 'up-to-date))
    (should (plist-get clean :oid-seen))
    (should (equal (plist-get clean :oid) sha))
    (should (plist-get clean :symref-seen))
    (should (equal (plist-get clean :symref) "main")))
  (let ((unborn (vc-git-visit--parse-v2
                 (concat "# branch.oid (initial)\0"
                         "# branch.head main\0"
                         "1 A. N... 000000 100644 100644 0000000 1111111 a.txt\0")
                 "a.txt")))
    (should (eq (plist-get unborn :state) 'added))
    (should (plist-get unborn :oid-seen))
    (should (null (plist-get unborn :oid)))
    (should (equal (plist-get unborn :symref) "main")))
  (let ((detached (vc-git-visit--parse-v2
                   (concat "# branch.oid 0123456789abcdef0123456789abcdef01234567\0"
                           "# branch.head (detached)\0"
                           "1 .M N... 100644 100644 100644 1111 1111 a b.txt\0")
                   "a b.txt")))
    (should (eq (plist-get detached :state) 'edited))
    (should-not (plist-get detached :symref-seen))
    (should (null (plist-get detached :symref))))
  (let ((null-head (vc-git-visit--parse-v2
                    (concat "# branch.oid 0123456789abcdef0123456789abcdef01234567\0"
                            "# branch.head (null)\0")
                    "a.txt")))
    (should-not (plist-get null-head :symref-seen)))
  (let ((rm-cached (vc-git-visit--parse-v2
                    (concat "# branch.oid 0123456789abcdef0123456789abcdef01234567\0"
                            "# branch.head main\0"
                            "2 R. N... 100644 100644 100644 1111 1111 R100 other.txt\0a.txt\0"
                            "1 D. N... 100644 000000 000000 1111 0000 a.txt\0"
                            "? a.txt\0")
                    "a.txt")))
    (should (eq (plist-get rm-cached :state) 'unregistered)))
  (let ((conflict (vc-git-visit--parse-v2
                   (concat "# branch.oid 0123456789abcdef0123456789abcdef01234567\0"
                           "# branch.head main\0"
                           "u UU N... 100644 100644 100644 100644 1111 2222 3333 c.txt\0")
                   "c.txt")))
    (should (eq (plist-get conflict :state) 'conflict)))
  (let ((ignored (vc-git-visit--parse-v2
                  (concat "# branch.oid 0123456789abcdef0123456789abcdef01234567\0"
                          "# branch.head main\0"
                          "! ign.txt\0")
                  "ign.txt")))
    (should (eq (plist-get ignored :state) 'ignored))))

(ert-deftest vc-git-visit-test-ordinary-visit-spawns-and-scope ()
  "Ordinary local visits use 2 spawns and never leak scoped cache."
  (skip-unless (and (executable-find vc-git-program)
                    (version<= "2.17" (vc-git--program-version))))
  (vc-git-visit-tests--with-repo dir
    (let ((f1 (expand-file-name "one.txt" dir))
          (f2 (expand-file-name "two.txt" dir)))
      (write-region "alpha\n" nil f1 nil 'silent)
      (write-region "beta\n" nil f2 nil 'silent)
      (vc-git-visit-tests--git "add" ".")
      (vc-git-visit-tests--git "commit" "-q" "-m" "init")
      (let ((head (vc-git-visit-tests--git "rev-parse" "HEAD"))
            (r1 (vc-git-visit-tests--count-visit f1))
            (r2 (vc-git-visit-tests--count-visit f2)))
        (unwind-protect
            (progn
              (should-not vc--visit-cache)
              (should (= (cdr r1) 2))
              (should (= (cdr r2) 2))
              (with-current-buffer (car r1)
                (should (eq (vc-state f1) 'up-to-date))
                (should (equal (vc-working-revision f1 'Git) head))
                (should (equal (vc-git--symbolic-ref f1) "main"))
                (should (equal (substring-no-properties vc-mode) " Git-main")))
              ;; External commit is visible on next visit without stale cache.
              (write-region "alpha2\n" nil f1 nil 'silent)
              (vc-git-visit-tests--git "commit" "-q" "-am" "second")
              (let ((head2 (vc-git-visit-tests--git "rev-parse" "HEAD")))
                (with-current-buffer (car r1)
                  (vc-refresh-state)
                  (should (equal (vc-working-revision f1 'Git) head2)))))
          (kill-buffer (car r1))
          (kill-buffer (car r2)))))))

(ert-deftest vc-git-visit-test-backdated-and-external-edits ()
  "External edits, including same-size backdated mtime and chmod, stay fresh."
  (skip-unless (and (executable-find vc-git-program)
                    (version<= "2.17" (vc-git--program-version))))
  (vc-git-visit-tests--with-repo dir
    (let ((f1 (expand-file-name "a.txt" dir))
          (f2 (expand-file-name "b.txt" dir)))
      (write-region "hello\n" nil f1 nil 'silent)
      (write-region "world\n" nil f2 nil 'silent)
      (vc-git-visit-tests--git "add" ".")
      (vc-git-visit-tests--git "commit" "-q" "-m" "init")
      (let ((orig-mtime (file-attribute-modification-time (file-attributes f2)))
            (r1 (vc-git-visit-tests--count-visit f1)))
        (unwind-protect
            (progn
              (should (eq (with-current-buffer (car r1) (vc-state f1)) 'up-to-date))
              ;; Same-size external edit with mtime restored to exact original mtime.
              (write-region "WORLD\n" nil f2 nil 'silent)
              (set-file-times f2 orig-mtime)
              (let ((r2 (vc-git-visit-tests--count-visit f2)))
                (unwind-protect
                    (with-current-buffer (car r2)
                      (should (= (cdr r2) 2))
                      (should (eq (vc-state f2) 'edited))
                      (should (equal (substring-no-properties vc-mode) " Git:main")))
                  (kill-buffer (car r2))))
              ;; Same-size external edit backdated far into the past.
              (write-region "HELLO\n" nil f1 nil 'silent)
              (set-file-times f1 (encode-time '(0 0 0 1 1 2000 nil nil 0)))
              (with-current-buffer (car r1)
                (vc-refresh-state)
                (should (eq (vc-state f1) 'edited)))
              ;; Mode-only change (chmod +x) is detected.
              (vc-git-visit-tests--git "checkout" "-q" "--" "a.txt")
              ;; Windows has no executable file mode to change.
              (unless (eq system-type 'windows-nt)
                (set-file-modes f1 #o755)
                (with-current-buffer (car r1)
                  (vc-refresh-state)
                  (should (eq (vc-state f1) 'edited)))))
          (kill-buffer (car r1)))))))

(ert-deftest vc-git-visit-literal-detached-branch ()
  "A branch named like the porcelain sentinel retains its name."
  (vc-git-visit-tests--with-repo dir
    (let ((file (expand-file-name "file.txt" dir)))
      (write-region "v1\n" nil file nil 'silent)
      (vc-git-visit-tests--git "add" "file.txt")
      (vc-git-visit-tests--git "commit" "-q" "-m" "init")
      (vc-git-visit-tests--git "checkout" "-q" "-b" "(detached)")
      (let ((buffer (find-file-noselect file)))
        (unwind-protect
            (with-current-buffer buffer
              (should (equal (substring-no-properties vc-mode) " Git-(detached)")))
          (kill-buffer buffer))))))

(ert-deftest vc-git-visit-test-worktree-detached-unborn-and-short-rev ()
  "Linked worktrees, detached HEAD, unborn branches, non-branch symrefs, short rev."
  (skip-unless (and (executable-find vc-git-program)
                    (version<= "2.17" (vc-git--program-version))))
  (vc-git-visit-tests--with-repo dir
    (let ((f (expand-file-name "file.txt" dir)))
      ;; Unborn branch: staged file visits in 2 spawns with nil revision.
      (write-region "v1\n" nil f nil 'silent)
      (vc-git-visit-tests--git "add" "file.txt")
      (let ((ru (vc-git-visit-tests--count-visit f)))
        (unwind-protect
            (with-current-buffer (car ru)
              (should (= (cdr ru) 2))
              (should (eq (vc-state f) 'added))
              (should (null (vc-working-revision f 'Git)))
              (should (equal (vc-git--symbolic-ref f) "main"))
              (should (equal (substring-no-properties vc-mode) " Git@main")))
          (kill-buffer (car ru))))
      ;; Commit, then test detached HEAD.
      (vc-git-visit-tests--git "commit" "-q" "-m" "init")
      (let ((head (vc-git-visit-tests--git "rev-parse" "HEAD")))
        (vc-git-visit-tests--git "checkout" "-q" "--detach" "HEAD")
        (let ((rd (vc-git-visit-tests--count-visit f)))
          (unwind-protect
              (with-current-buffer (car rd)
                (should (= (cdr rd) 3))
                (should (equal (vc-working-revision f 'Git) head))
                (should (null (vc-git--symbolic-ref f)))
                (should (equal (substring-no-properties vc-mode)
                               (concat " Git-" (substring head 0 7)))))
            (kill-buffer (car rd))))
        ;; Short revision falls back to git rev-parse --short HEAD.
        (vc-git-visit-tests--git "checkout" "-q" "main")
        (let* ((vc-use-short-revision t)
               (short (vc-git-visit-tests--git "rev-parse" "--short" "HEAD"))
               (rs (vc-git-visit-tests--count-visit f)))
          (unwind-protect
              (with-current-buffer (car rs)
                (should (= (cdr rs) 3))
                (should (equal (vc-working-revision f 'Git) short)))
            (kill-buffer (car rs))))
        ;; Non-branch symref (# branch.head (null)) falls back to symbolic-ref.
        (vc-git-visit-tests--git "update-ref" "refs/tags/pinned" "HEAD")
        (vc-git-visit-tests--git "symbolic-ref" "HEAD" "refs/tags/pinned")
        (let ((rt (vc-git-visit-tests--count-visit f)))
          (unwind-protect
              (with-current-buffer (car rt)
                (should (equal (vc-git--symbolic-ref f) "refs/tags/pinned")))
            (kill-buffer (car rt))))
        (vc-git-visit-tests--git "checkout" "-q" "main")
        ;; Linked worktree with backdated external edit.
        (let ((wt (make-temp-file "vc-git-visit-wt-" t)))
          (unwind-protect
              (progn
                (delete-directory wt)
                (vc-git-visit-tests--git "worktree" "add" "-q" "-b" "wt-branch" wt)
                (let* ((wtf (expand-file-name "file.txt" wt))
                       (rw (vc-git-visit-tests--count-visit wtf)))
                  (unwind-protect
                      (with-current-buffer (car rw)
                        (should (= (cdr rw) 2))
                        (should (eq (vc-state wtf) 'up-to-date))
                        (should (equal (vc-working-revision wtf 'Git) head))
                        (should (equal (substring-no-properties vc-mode) " Git-wt-branch"))
                        (let ((orig-m (file-attribute-modification-time
                                       (file-attributes wtf))))
                          (write-region "V2\n" nil wtf nil 'silent)
                          (set-file-times wtf orig-m)
                          (vc-refresh-state)
                          (should (eq (vc-state wtf) 'edited))))
                    (kill-buffer (car rw)))))
            (ignore-errors (delete-directory wt t))))))))

(provide 'vc-git-visit-tests)
;;; vc-git-visit-tests.el ends here
