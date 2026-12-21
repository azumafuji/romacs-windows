;;; vc-git-status-tests.el --- The git backend of status buffers  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'cl-lib)
(require 'vc-git)

;;;; Parsers, on output git 2.56 wrote

(defconst vc-git-status-tests--normal
  (concat "# branch.oid 826e79a3702920420b4278d3401c598743706346\0# branch.head main\0"
          "# branch.upstream origin/main\0# branch.ab +1 -2\0# stash 3\0"
          "1 MM N... 100644 100644 100644 1191247b6d9a206f6ba3d8ac79e26d041dd86941 01e79c32a8c99c557f0757da7cb6d65b3414466d a.txt\0"
          "1 D. N... 100644 000000 000000 61780798228d17af2d34fce4cfbdf35556832472 0000000000000000000000000000000000000000 b.txt\0"
          "1 .A N... 000000 000000 100644 0000000000000000000000000000000000000000 0000000000000000000000000000000000000000 ita.txt\0"
          "2 R. N... 100644 100644 100644 587be6b4c3f93f93c489c0111bba5596147a26cb 587be6b4c3f93f93c489c0111bba5596147a26cb R100 new name.txt\0old.txt\0"
          "1 .M N... 100644 100644 100644 1191247b6d9a206f6ba3d8ac79e26d041dd86941 1191247b6d9a206f6ba3d8ac79e26d041dd86941 R100 x\0"
          "? b.txt\0? d/\0? un tracked.txt\0")
  "A branch with an upstream and stashes: a file staged and changed again,
a staged deletion, an intent to add, a staged rename to a path with a
space, a tracked path that starts like a rename's score; untracked files.")

(ert-deftest vc-git-status-parse-files ()
  (let* ((status (vc-git-status-parse vc-git-status-tests--normal))
         (files (plist-get status :files)))
    (should (equal (plist-get status :oid) "826e79a3702920420b4278d3401c598743706346"))
    (should (equal (plist-get status :branch) "main"))
    (should (equal (plist-get status :upstream) "origin/main"))
    (should (equal (list (plist-get status :ahead) (plist-get status :behind) (plist-get status :stash-count))
                   '(1 2 3)))
    (should (equal (mapcar (lambda (f) (list (plist-get f :section) (plist-get f :file) (plist-get f :status))) files)
                   '((staged "a.txt" modified) (unstaged "a.txt" modified)
                     (staged "b.txt" deleted) (unstaged "ita.txt" added)
                     (staged "new name.txt" renamed) (unstaged "R100 x" modified)
                     (untracked "b.txt" untracked) (untracked "d/" untracked)
                     (untracked "un tracked.txt" untracked))))
    (let ((staged (nth 0 files)) (unstaged (nth 1 files)) (renamed (nth 4 files)))
      (should (equal (plist-get staged :new-oid) "01e79c32a8c99c557f0757da7cb6d65b3414466d"))
      (should (equal (plist-get unstaged :old-oid) "01e79c32a8c99c557f0757da7cb6d65b3414466d"))
      (should-not (plist-get unstaged :new-oid))
      (should (equal (plist-get renamed :old) "old.txt"))
      (should-not (plist-get (nth 2 files) :new-oid)))))

(ert-deftest vc-git-status-parse-heads ()
  (let ((unborn (vc-git-status-parse "# branch.oid (initial)\0# branch.head main\0")))
    (should-not (plist-get unborn :oid))
    (should (equal (plist-get unborn :branch) "main"))
    (should-not (plist-get unborn :files)))
  (let ((detached (vc-git-status-parse "# branch.oid 826e79a3702920420b4278d3401c598743706346\0# branch.head (detached)\0")))
    (should (plist-get detached :oid))
    (should-not (plist-get detached :branch))
    (should-not (plist-get detached :upstream))))

(ert-deftest vc-git-status-parse-conflicts ()
  (let ((files (plist-get (vc-git-status-parse
                           (concat "# branch.oid a61bd2ebfe729efa5be9bcd0e45a4081266d204e\0# branch.head main\0"
                                   "u UU N... 100644 100644 100644 100644 1191247b6d9a206f6ba3d8ac79e26d041dd86941 28ce6a8b26aa170e1de65536fe8abe1832bd3242 13e7564ea0c889e81bcba6f8e496b2a74cdb32fa a b.txt\0"))
                          :files)))
    (should (equal files '((:section conflict :file "a b.txt" :status unmerged :conflict "UU"))))))

(ert-deftest vc-git-status-parse-logs ()
  (should (equal (vc-git-status-parse-log "7baeb67\x1f\ local\nabc\x1f\ a\x1f\ b\n")
                 '((:id "7baeb67" :subject "local") (:id "abc" :subject "a\x1f\ b"))))
  (should (equal (vc-git-status-parse-stashes "stash@{0}\x1f\ 9de7f96\x1f\ WIP on main: 7baeb67 local\n")
                 '((:name "stash@{0}" :id "9de7f96" :subject "WIP on main: 7baeb67 local"))))
  (should (equal (vc-git-status-parse-timed-stashes "stash@{0}\x1f\ 9de7f96\x1f\ 1700000000\x1f\ WIP on main\n")
                 '((:name "stash@{0}" :id "9de7f96" :time 1700000000 :subject "WIP on main"))))
  (let ((commits (vc-git-status-parse-commits
                  "0126bc56\x1f\ 0126bc5\x1f\ HEAD -> refs/heads/beta, tag: refs/tags/v0.1.0\x1f\ Thanos\x1f\ 1700000000\x1f\ hi\x1f\ there\n")))
    (should (= (length commits) 1))
    (should (equal (plist-get (car commits) :short) "0126bc5"))
    (should (equal (plist-get (car commits) :refs) '((current . "beta") (tag . "v0.1.0"))))
    (should (equal (plist-get (car commits) :author) "Thanos"))
    (should (equal (plist-get (car commits) :time) 1700000000))
    (should (equal (plist-get (car commits) :subject) "hi\x1f\ there"))))

(ert-deftest vc-git-status-parse-describe-and-numstat ()
  (should (equal (vc-git-status-parse-describe "v0.1.0-19-g0126bc56a\n") '(:name "v0.1.0" :distance 19)))
  (should (equal (vc-git-status-parse-describe "my-tag-0-gabcdef0\n") '(:name "my-tag" :distance 0)))
  (should-not (vc-git-status-parse-describe "not-a-describe\n"))
  (let ((stats (vc-git-status-parse-numstat "3\t1\ta.txt\0-\t-\timg.png\0 5\t2\t\0old.txt\0new.txt\0")))
    (should (equal (gethash "a.txt" stats) '(:added 3 :deleted 1 :binary nil)))
    (should (equal (gethash "img.png" stats) '(:added 0 :deleted 0 :binary t)))
    (should (equal (gethash "new.txt" stats) '(:added 5 :deleted 2 :binary nil)))))

(ert-deftest vc-git-status-operations ()
  (let ((dir (make-temp-file "vc-git-status-op" t)))
    (unwind-protect
        (progn
          (should-not (vc-git-status-operation dir))
          (write-region "" nil (expand-file-name "BISECT_LOG" dir))
          (should (eq (vc-git-status-operation dir) 'bisect))
          (write-region "" nil (expand-file-name "MERGE_HEAD" dir))
          (should (eq (vc-git-status-operation dir) 'merge))
          (make-directory (expand-file-name "rebase-apply" dir))
          (should (eq (vc-git-status-operation dir) 'rebase))
          (write-region "" nil (expand-file-name "rebase-apply/applying" dir))
          (should (eq (vc-git-status-operation dir) 'am))
          ;; A linked worktree's git directory is where its .git file points.
          (write-region "gitdir: /r/.git/worktrees/w\n" nil (expand-file-name ".git" dir))
          (should (equal (vc-git--status-git-dir dir) (expand-file-name "/r/.git/worktrees/w"))))
      (delete-directory dir t))))

;;;; Against a repository

(defmacro vc-git-status-tests--with-repo (&rest body)
  "BODY with `root', a repository of one commit (a.txt), git configured
only there."
  (declare (indent 0))
  `(let* ((scratch (make-temp-file "vc-git-status-" t))
          (root (file-name-as-directory (expand-file-name "repo" scratch)))
          (process-environment
           (append (list (concat "HOME=" scratch)
                         (concat "GIT_CONFIG_GLOBAL=" (expand-file-name "gitconfig" scratch))
                         "GIT_CONFIG_NOSYSTEM=1")
                   process-environment)))
     (unwind-protect
         (progn
           (make-directory root)
           (vc-git-status-tests--git root "init" "-q" "-b" "main")
           (vc-git-status-tests--git root "config" "user.name" "t")
           (vc-git-status-tests--git root "config" "user.email" "t@t")
           (vc-git-status-tests--git root "config" "commit.gpgsign" "false")
           (write-region "1\n" nil (expand-file-name "a.txt" root) nil 'silent)
           (vc-git-status-tests--git root "add" "a.txt")
           (vc-git-status-tests--git root "commit" "-q" "-m" "one")
           ,@body)
       (delete-directory scratch t))))

(defun vc-git-status-tests--git (root &rest args)
  "Run git ARGS in ROOT and return its output."
  (with-temp-buffer
    (let ((default-directory root))
      (should (zerop (apply #'call-process "git" nil t nil args)))
      (buffer-string))))

(defun vc-git-status-tests--wait (start)
  "Call START with a callback, wait for it and return its arguments."
  (let ((result nil) (deadline (+ (float-time) 20)))
    (funcall start (lambda (&rest args) (setq result (or args '(nil)))))
    (while (and (null result) (< (float-time) deadline))
      (accept-process-output nil 0.05))
    result))

(ert-deftest vc-git-status-of-a-repository ()
  (vc-git-status-tests--with-repo
    (write-region "2\n" nil (expand-file-name "a.txt" root) nil 'silent)
    (write-region "n\n" nil (expand-file-name "n.txt" root) nil 'silent)
    ;; No upstream: the unpushed and unpulled parts come empty, not as an error.
    (pcase-let ((`(,status ,error) (vc-git-status-tests--wait (lambda (k) (vc-git-status root nil k)))))
      (should-not error)
      (should (equal (plist-get status :subject) "one"))
      (should (equal (plist-get status :branch) "main"))
      (should-not (plist-get status :unpushed))
      (should-not (plist-get status :operation))
      (should (equal (mapcar (lambda (f) (plist-get f :section)) (plist-get status :files)) '(unstaged untracked))))
    ;; Stage, unstage, commit and amend.
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-stage root '("a.txt" "n.txt") k))) '(nil)))
    (should (equal (vc-git-status-tests--git root "diff" "--cached" "--name-only") "a.txt\nn.txt\n"))
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-unstage root '("n.txt") k))) '(nil)))
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-commit root "two\n\nbody\n" k))) '(nil)))
    (should (equal (vc-git-status-tests--git root "log" "-1" "--format=%B") "two\n\nbody\n\n"))
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-commit-message root "HEAD" k))) '("two\n\nbody" nil)))
    ;; Reword takes only the message, never the index.
    (vc-git-status-tests--git root "add" "n.txt")
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-commit root "two again" k :reword t))) '(nil)))
    (should (equal (vc-git-status-tests--git root "diff" "--cached" "--name-only") "n.txt\n"))
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-commit root nil k :extend t))) '(nil)))
    (should (equal (vc-git-status-tests--git root "log" "-1" "--format=%s" "--name-only") "two again\n\na.txt\nn.txt\n"))
    ;; A fixup never waits on an editor.
    (write-region "3\n" nil (expand-file-name "a.txt" root) nil 'silent)
    (vc-git-status-tests--git root "add" "a.txt")
    (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-commit root nil k :squash "HEAD"))) '(nil)))
    (should (equal (vc-git-status-tests--git root "log" "-1" "--format=%s") "squash! two again\n"))
    ;; A failure comes with git's words.
    (pcase-let ((`(,error) (vc-git-status-tests--wait (lambda (k) (vc-git-commit root "empty" k)))))
      (should (string-match-p "nothing" error))
      (should-not (string-match-p "Process" error)))
    ;; A commit held to a HEAD that moved is refused, nothing written.
    (pcase-let ((`(,error) (vc-git-status-tests--wait
                            (lambda (k) (vc-git-commit root "x" k :reword t :head (make-string 40 ?0) :branch "main")))))
      (should (string-match-p "HEAD moved" error)))
    (should (equal (vc-git-status-tests--git root "log" "-1" "--format=%s") "squash! two again\n"))))

;; A session declares `values' special (romacs-editing.el, as GNU's
;; simple.el does); a join binding that name lost its results and the
;; status never came.
(ert-deftest vc-git-status-with-values-special ()
  (let ((was (special-variable-p 'values)))
    (unwind-protect
        (progn
          (eval '(defvar values nil) t)
          (should (special-variable-p 'values))
          (vc-git-status-tests--with-repo
            (pcase-let ((`(,status ,error) (vc-git-status-tests--wait (lambda (k) (vc-git-status root nil k)))))
              (should-not error)
              (should (equal (plist-get status :subject) "one")))))
      (unless was (internal-make-var-non-special 'values)))))

(ert-deftest vc-git-status-unborn-branch ()
  (let* ((scratch (make-temp-file "vc-git-status-" t))
         (process-environment (append (list (concat "HOME=" scratch)
                                            (concat "GIT_CONFIG_GLOBAL=" (expand-file-name "gitconfig" scratch)))
                                      process-environment)))
    (unwind-protect
        (progn
          (vc-git-status-tests--git scratch "init" "-q")
          (write-region "x\n" nil (expand-file-name "x" scratch) nil 'silent)
          (vc-git-status-tests--git scratch "add" "x")
          (pcase-let ((`(,status ,error) (vc-git-status-tests--wait (lambda (k) (vc-git-status scratch nil k)))))
            (should-not error)
            (should-not (plist-get status :oid))
            (should-not (plist-get status :subject))
            (should (equal (mapcar (lambda (f) (plist-get f :status)) (plist-get status :files)) '(added))))
          (should (equal (vc-git-status-tests--wait (lambda (k) (vc-git-unstage scratch '("x") k))) '(nil)))
          (should (equal (vc-git-status-tests--git scratch "status" "--porcelain") "?? x\n")))
      (delete-directory scratch t))))

(provide 'vc-git-status-tests)
;;; vc-git-status-tests.el ends here
