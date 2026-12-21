;;; romacs-symbolic-link-tests.el --- Symbolic-link capability checks  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; `romacs-symbolic-link-check' must not probe or block links that a
;; file-name handler or remote host creates.  On Windows the local probe
;; reports the primitive's privilege refusal and removes its temporary files.

;;; Code:

(require 'cl-lib)
(require 'dired)
(require 'dired-aux)
(require 'ert)
(require 'wdired)

(defun romacs-symbolic-link-tests--handler (&rest _arguments)
  "Claim every operation; answer nil so only handler detection sees it."
  nil)

(defun romacs-symbolic-link-tests--remote (operation &rest arguments)
  "Answer remote operations, passing `expand-file-name' names through."
  (pcase operation
    ('file-remote-p "/remote:")
    ('expand-file-name (car arguments))))

(ert-deftest romacs-symbolic-link-check-skips-remote-and-handled-paths ()
  "Remote and handler-owned links do not start a local probe."
  (skip-unless (eq system-type 'windows-nt))
  (let ((probed nil))
    (cl-letf (((symbol-function 'make-temp-file)
               (lambda (&rest _) (setq probed t) (error "local probe")))
              ((symbol-function 'make-symbolic-link)
               (lambda (&rest _) (setq probed t) (error "local probe"))))
      (let ((file-name-handler-alist
             (cons '("\\`/fake:" . romacs-symbolic-link-tests--handler)
                   file-name-handler-alist)))
        (should (eq t (romacs-symbolic-link-check "/fake:link"))))
      (put 'romacs-symbolic-link-tests--remote 'operations '(file-remote-p))
      (unwind-protect
          (let ((file-name-handler-alist
                 (cons '("\\`/remote:" . romacs-symbolic-link-tests--remote)
                       file-name-handler-alist)))
            (should (eq t (romacs-symbolic-link-check "/remote:link")))
            (let ((default-directory "/remote:/tmp/"))
              (should (eq t (romacs-symbolic-link-check "link")))))
        (put 'romacs-symbolic-link-tests--remote 'operations nil))
      (should-not probed))))

(ert-deftest romacs-symbolic-link-check-skips-probe-when-temp-dir-is-handled ()
  "A remote temporary directory does not start a local probe."
  (skip-unless (eq system-type 'windows-nt))
  (let ((probed nil))
    (cl-letf (((symbol-function 'make-temp-file)
               (lambda (&rest _) (setq probed t) (error "local probe")))
              ((symbol-function 'make-symbolic-link)
               (lambda (&rest _) (setq probed t) (error "local probe"))))
      (put 'romacs-symbolic-link-tests--remote 'operations '(file-remote-p))
      (unwind-protect
          (let ((file-name-handler-alist
                 (cons '("\\`/remote:" . romacs-symbolic-link-tests--remote)
                       file-name-handler-alist))
                (temporary-file-directory "/remote:/tmp/"))
            (should (eq t (romacs-symbolic-link-check "C:/local-link"))))
        (put 'romacs-symbolic-link-tests--remote 'operations nil))
      (should-not probed))))

(ert-deftest romacs-symbolic-link-check-reports-windows-privilege-refusal ()
  "A Windows privilege refusal signals `user-error' and cleans up."
  (skip-unless (eq system-type 'windows-nt))
  (let ((words "Creating symbolic links requires SeCreateSymbolicLinkPrivilege.")
        arguments)
    (cl-letf (((symbol-function 'make-symbolic-link)
               (lambda (target link &optional ok-if-already-exists)
                 (setq arguments (list target link ok-if-already-exists))
                 (signal 'file-error
                         (list "Making symbolic link" words target link)))))
      (let ((caught (condition-case err
                        (progn (romacs-symbolic-link-check
                                "C:/romacs-symbolic-link-test-link")
                               nil)
                      (error err))))
        (should (eq (car caught) 'user-error))
        (should (equal (error-message-string caught) words)))
      (should (equal (length arguments) 3))
      (should-not (file-exists-p (nth 0 arguments)))
      (should-not (file-symlink-p (nth 1 arguments))))))

(ert-deftest romacs-symbolic-link-check-leaves-windows-probe-errors-to-operation ()
  "An unrelated probe failure returns t and removes the temporary target."
  (skip-unless (eq system-type 'windows-nt))
  (let (target)
    (cl-letf (((symbol-function 'make-symbolic-link)
               (lambda (from to &optional _ok)
                 (setq target from)
                 (signal 'file-error
                         (list "Making symbolic link" "Unsupported" from to)))))
      (should (eq t (romacs-symbolic-link-check
                     "C:/romacs-symbolic-link-test-link")))
      (should target)
      (should-not (file-exists-p target)))))

(ert-deftest romacs-symbolic-link-check-skips-probe-when-temp-fails ()
  "A probe that cannot create its temporary target does not block links."
  (skip-unless (eq system-type 'windows-nt))
  (cl-letf (((symbol-function 'make-temp-file)
             (lambda (&rest _) (error "no temporary directory"))))
    (should (eq t (romacs-symbolic-link-check
                   "C:/romacs-symbolic-link-test-link")))))

(ert-deftest romacs-symbolic-link-check-dired-symlink-commands ()
  "Dired symlink commands check the target before changing files."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-dired-link-" t))))
    (unwind-protect
        (dolist (command '(dired-do-symlink dired-do-relsymlink))
          (let (checked changed)
            (cl-letf (((symbol-function 'dired-get-marked-files)
                       (lambda (&rest _)
                         (list (expand-file-name "source" dir))))
                      ((symbol-function 'dired-make-relative)
                       (lambda (file) (file-name-nondirectory file)))
                      ((symbol-function 'dired-dwim-target-directory)
                       (lambda () dir))
                      ((symbol-function 'dired-dwim-target-defaults)
                       (lambda (&rest _) nil))
                      ((symbol-function 'dired-mark-read-file-name)
                       (lambda (&rest _) dir))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (link)
                         (setq checked link)
                         (user-error "symlink refused")))
                      ((symbol-function 'dired-maybe-create-dirs)
                       (lambda (&rest _) (setq changed t)))
                      ((symbol-function 'dired-create-files)
                       (lambda (&rest _) (setq changed t))))
              (let ((err (should-error (funcall command))))
                (should (equal err '(user-error "symlink refused"))))
              (should (equal (directory-file-name (expand-file-name checked))
                             (directory-file-name (expand-file-name dir))))
              (should-not changed))))
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-dired-regexp-commands ()
  "Dired regexp symlink commands check before changing files."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-dired-regexp-" t))))
    (unwind-protect
        (dolist (command '(dired-do-symlink-regexp dired-do-relsymlink-regexp))
          (let (checked changed)
            (cl-letf (((symbol-function 'dired-get-marked-files)
                       (lambda (&rest _)
                         (list (expand-file-name "source" dir))))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (link)
                         (setq checked link)
                         (user-error "symlink refused")))
                      ((symbol-function 'dired-create-files)
                       (lambda (&rest _) (setq changed t))))
              (let ((err (should-error (funcall command "source" "target"))))
                (should (equal err '(user-error "symlink refused"))))
              (should (equal (directory-file-name (expand-file-name checked))
                             (directory-file-name (expand-file-name dir))))
              (should-not changed))))
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-dired-regexp-interactive ()
  "Interactive symlink regexp commands check before reading input."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-dired-regexp-" t)))
        checked prompted)
    (unwind-protect
        (let ((default-directory dir))
          (cl-letf (((symbol-function 'romacs-symbolic-link-check)
                     (lambda (link)
                       (setq checked link)
                       (user-error "symlink refused")))
                    ((symbol-function 'read-regexp)
                     (lambda (&rest _) (setq prompted t) "source"))
                    ((symbol-function 'read-string)
                     (lambda (&rest _) (setq prompted t) "target")))
            (dolist (command '(dired-do-symlink-regexp
                               dired-do-relsymlink-regexp))
              (let ((err (should-error (call-interactively command))))
                (should (equal err '(user-error "symlink refused")))))))
      (should checked)
      (should-not prompted)
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-dired-remote-target ()
  "A local Dired buffer may create a link for a remote target."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-dired-remote-" t)))
        (probed nil) created)
    (unwind-protect
        (progn
          (put 'romacs-symbolic-link-tests--remote 'operations
               '(file-remote-p expand-file-name))
          (let ((file-name-handler-alist
                 (cons '("\\`/remote:" . romacs-symbolic-link-tests--remote)
                       file-name-handler-alist)))
            (cl-letf (((symbol-function 'dired-get-marked-files)
                       (lambda (&rest _)
                         (list (expand-file-name "source" dir))))
                      ((symbol-function 'dired-make-relative)
                       (lambda (file) (file-name-nondirectory file)))
                      ((symbol-function 'dired-dwim-target-directory)
                       (lambda () dir))
                      ((symbol-function 'dired-dwim-target-defaults)
                       (lambda (&rest _) nil))
                      ((symbol-function 'dired-mark-read-file-name)
                       (lambda (&rest _) "/remote:link"))
                      ((symbol-function 'file-directory-p)
                       (lambda (&rest _) nil))
                      ((symbol-function 'make-temp-file)
                       (lambda (&rest _) (setq probed t) (error "local probe")))
                      ((symbol-function 'make-symbolic-link)
                       (lambda (&rest _) (setq probed t) (error "local probe")))
                      ((symbol-function 'dired-post-do-command) #'ignore)
                      ((symbol-function 'dired-create-files)
                       (lambda (&rest _) (setq created t) nil)))
              (dired-do-symlink)))
          (should-not probed)
          (should created))
      (put 'romacs-symbolic-link-tests--remote 'operations nil)
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-dired-local-target-from-remote ()
  "A remote listing checks a local target before creating links."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-dired-local-" t)))
        checked changed)
    (unwind-protect
        (progn
          (put 'romacs-symbolic-link-tests--remote 'operations
               '(file-remote-p expand-file-name))
          (let ((default-directory "/remote:/tmp/")
                (file-name-handler-alist
                 (cons '("\\`/remote:" . romacs-symbolic-link-tests--remote)
                       file-name-handler-alist)))
            (cl-letf (((symbol-function 'dired-get-marked-files)
                       (lambda (&rest _) (list "/remote:/tmp/source")))
                      ((symbol-function 'dired-make-relative)
                       (lambda (file) (file-name-nondirectory file)))
                      ((symbol-function 'dired-dwim-target-directory)
                       (lambda () "/remote:/tmp/"))
                      ((symbol-function 'dired-dwim-target-defaults)
                       (lambda (&rest _) nil))
                      ((symbol-function 'dired-mark-read-file-name)
                       (lambda (&rest _) dir))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (link)
                         (setq checked link)
                         (user-error "symlink refused")))
                      ((symbol-function 'dired-create-files)
                       (lambda (&rest _) (setq changed t))))
              (let ((err (should-error (dired-do-symlink))))
                (should (equal err '(user-error "symlink refused"))))
              (should (equal (directory-file-name (expand-file-name checked))
                             (directory-file-name (expand-file-name dir))))
              (should-not changed))))
      (put 'romacs-symbolic-link-tests--remote 'operations nil)
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-dired-copy-hint ()
  "Copying a symlink appends a dereference hint to the refusal."
  (let ((words "Creating symbolic links requires SeCreateSymbolicLinkPrivilege."))
    (cl-letf (((symbol-function 'file-attributes)
               (lambda (&rest _) (list "old-target")))
              ((symbol-function 'file-in-directory-p) (lambda (&rest _) nil))
              ((symbol-function 'make-symbolic-link)
               (lambda (&rest _)
                 (signal 'file-error
                         (list "Making symbolic link" words
                               "old-target" "/dst/link")))))
      (let ((err (condition-case caught
                     (progn (dired-copy-file-recursive
                             "/src/link" "/dst/link" nil nil t)
                            nil)
                   (error caught))))
        (should (eq (car err) 'file-error))
        (let ((message (error-message-string err)))
          (should (string-match-p "SeCreateSymbolicLinkPrivilege" message))
          (should (string-match-p "dired-copy-dereference" message)))
        (should (equal (nth 3 err) "old-target"))
        (should (equal (nth 4 err) "/dst/link"))))))

(ert-deftest romacs-symbolic-link-check-dired-copy-keeps-errors ()
  "An unrelated copy symlink error is re-signaled unchanged."
  (cl-letf (((symbol-function 'file-attributes)
             (lambda (&rest _) (list "old-target")))
            ((symbol-function 'file-in-directory-p) (lambda (&rest _) nil))
            ((symbol-function 'make-symbolic-link)
             (lambda (&rest _)
               (signal 'file-error
                       (list "Making symbolic link" "Unsupported"
                             "old-target" "/dst/link")))))
    (let ((err (condition-case caught
                   (progn (dired-copy-file-recursive
                           "/src/link" "/dst/link" nil nil t)
                          nil)
                 (error caught))))
      (should (eq (car err) 'file-error))
      (should (equal (nth 2 err) "Unsupported"))
      (should-not (string-match-p "dired-copy-dereference"
                                 (error-message-string err))))))

(ert-deftest romacs-symbolic-link-check-dired-copy-logs-hint ()
  "Dired logging records the refusal message and dereference hint."
  (let ((words "Creating symbolic links requires SeCreateSymbolicLinkPrivilege.")
        logged)
    (cl-letf (((symbol-function 'dired--create-files-goto)
               (lambda (&rest _) nil))
              ((symbol-function 'dired-make-relative) (lambda (file) file))
              ((symbol-function 'dired-log)
               (lambda (format &rest args)
                 (push (apply #'format format args) logged)))
              ((symbol-function 'dired-log-summary) (lambda (&rest _) nil))
              ((symbol-function 'message) #'ignore)
              ((symbol-function 'dired-move-to-filename) #'ignore)
              ((symbol-function 'file-directory-p) (lambda (&rest _) nil))
              ((symbol-function 'file-exists-p) (lambda (&rest _) nil))
              ((symbol-function 'file-attributes)
               (lambda (&rest _) (list "old-target")))
              ((symbol-function 'file-in-directory-p) (lambda (&rest _) nil))
              ((symbol-function 'make-symbolic-link)
               (lambda (&rest _)
                 (signal 'file-error
                         (list "Making symbolic link" words
                               "old-target" "/dst/link")))))
      (dired-create-files #'dired-copy-file-recursive "Copy"
                          '("/src/link") (lambda (_) "/dst/link"))
      (let ((text (apply #'concat logged)))
        (should (string-match-p "SeCreateSymbolicLinkPrivilege" text))
        (should (string-match-p "dired-copy-dereference" text))))))

(ert-deftest romacs-symbolic-link-check-dired-dnd-link ()
  "DnD link checks the target before prompting or creating a link."
  (let (checked prompted created)
    (cl-letf (((symbol-function 'dnd-get-local-file-name)
               (lambda (&rest _) "/src/file"))
              ((symbol-function 'dired-current-directory)
               (lambda () "/dst/"))
              ((symbol-function 'romacs-symbolic-link-check)
               (lambda (link)
                 (setq checked link)
                 (user-error "symlink refused")))
              ((symbol-function 'y-or-n-p)
               (lambda (&rest _) (setq prompted t) t))
              ((symbol-function 'make-symbolic-link)
               (lambda (&rest _) (setq created t))))
      (let ((err (should-error (dired-dnd-handle-local-file
                                "/src/file" 'link))))
        (should (equal err '(user-error "symlink refused"))))
      (should (equal checked "/dst/file"))
      (should-not prompted)
      (should-not created))))

(ert-deftest romacs-symbolic-link-check-wdired-unchanged ()
  "WDired does not probe when no link target changed."
  (let (checked)
    (with-temp-buffer
      (cl-letf (((symbol-function 'wdired-get-previous-link)
                 (lambda (&optional _old _move) nil))
                ((symbol-function 'wdired-get-filename)
                 (lambda (&rest _) "/link"))
                ((symbol-function 'romacs-symbolic-link-check)
                 (lambda (link) (setq checked link))))
        (should (equal (wdired-do-symlink-changes) '(nil . 0)))
        (should-not checked)))))

(ert-deftest romacs-symbolic-link-check-wdired-refusal ()
  "A refused capability check stops before modifying a WDired link."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-wdired-" t)))
        (responses (list "new" "old" nil))
        checked touched)
    (unwind-protect
        (let ((link (expand-file-name "link" dir)))
          (write-region "original" nil link nil 'silent)
          (with-temp-buffer
            (cl-letf (((symbol-function 'wdired-get-previous-link)
                       (lambda (&optional _old _move) (pop responses)))
                      ((symbol-function 'wdired-get-filename)
                       (lambda (&rest _) link))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (target)
                         (setq checked target)
                         (user-error "symlink refused")))
                      ((symbol-function 'make-symbolic-link)
                       (lambda (&rest _) (setq touched t)))
                      ((symbol-function 'rename-file)
                       (lambda (&rest _) (setq touched t)))
                      ((symbol-function 'delete-file)
                       (lambda (&rest _) (setq touched t))))
              (let ((err (should-error (wdired-do-symlink-changes))))
                (should (equal err '(user-error "symlink refused"))))
              (should (equal checked link))
              (should-not touched)
              (should (equal (with-temp-buffer
                               (insert-file-contents link)
                               (buffer-string))
                             "original")))))
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-wdired-creation-failure ()
  "A failed replacement creation leaves the original WDired link intact."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-wdired-" t)))
        (responses (list "new" "old" nil))
        (words "Creating symbolic links requires SeCreateSymbolicLinkPrivilege.")
        (replacement nil) logs)
    (unwind-protect
        (let ((link (expand-file-name "link" dir)))
          (write-region "original" nil link nil 'silent)
          (with-temp-buffer
            (cl-letf (((symbol-function 'wdired-get-previous-link)
                       (lambda (&optional _old _move) (pop responses)))
                      ((symbol-function 'wdired-get-filename)
                       (lambda (&rest _) link))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (&rest _) t))
                      ((symbol-function 'make-temp-name)
                       (lambda (base)
                         (setq replacement (concat base "tmp"))))
                      ((symbol-function 'make-symbolic-link)
                       (lambda (target temporary)
                         (should (equal target "new"))
                         (should (equal temporary replacement))
                         (signal 'file-error
                                 (list "Making symbolic link" words
                                       target temporary))))
                      ((symbol-function 'dired-log)
                       (lambda (format &rest args)
                         (push (apply #'format format args) logs))))
              (should (equal (wdired-do-symlink-changes) '(t . 1)))
              (should (string-match-p "SeCreateSymbolicLinkPrivilege"
                                      (apply #'concat logs)))
              (should (equal (with-temp-buffer
                               (insert-file-contents link)
                               (buffer-string))
                             "original")))))
      (delete-directory dir t))))

(ert-deftest romacs-symbolic-link-check-wdired-cleans-dangling-link ()
  "A failed rename removes a dangling temporary replacement link."
  (let ((responses (list "new" "old" nil))
        replacement deleted)
    (with-temp-buffer
      (cl-letf (((symbol-function 'wdired-get-previous-link)
                 (lambda (&optional _old _move) (pop responses)))
                ((symbol-function 'wdired-get-filename)
                 (lambda (&rest _) "/link"))
                ((symbol-function 'romacs-symbolic-link-check)
                 (lambda (&rest _) t))
                ((symbol-function 'make-temp-name)
                 (lambda (base)
                   (setq replacement (concat base "tmp"))))
                ((symbol-function 'make-symbolic-link)
                 (lambda (&rest _) nil))
                ((symbol-function 'rename-file)
                 (lambda (&rest _)
                   (signal 'file-error (list "Renaming" "denied"))))
                ((symbol-function 'file-symlink-p)
                 (lambda (file)
                   (and (equal file replacement) "missing-target")))
                ((symbol-function 'file-exists-p) (lambda (&rest _) nil))
                ((symbol-function 'delete-file)
                 (lambda (file &optional _trash) (setq deleted file)))
                ((symbol-function 'dired-log) (lambda (&rest _) nil)))
        (should (equal (wdired-do-symlink-changes) '(t . 1)))
        (should (equal deleted replacement))))))

(ert-deftest romacs-symbolic-link-check-wdired-rename-failure ()
  "A failed rename removes the replacement and keeps the original link."
  (let ((dir (file-name-as-directory (make-temp-file "romacs-wdired-" t)))
        (responses (list "new" "old" nil))
        (replacement nil))
    (unwind-protect
        (let ((link (expand-file-name "link" dir)))
          (write-region "original" nil link nil 'silent)
          (with-temp-buffer
            (cl-letf (((symbol-function 'wdired-get-previous-link)
                       (lambda (&optional _old _move) (pop responses)))
                      ((symbol-function 'wdired-get-filename)
                       (lambda (&rest _) link))
                      ((symbol-function 'romacs-symbolic-link-check)
                       (lambda (&rest _) t))
                      ((symbol-function 'make-temp-name)
                       (lambda (base)
                         (setq replacement (concat base "tmp"))))
                      ((symbol-function 'make-symbolic-link)
                       (lambda (_target temporary)
                         (write-region "temporary" nil temporary nil 'silent)))
                      ((symbol-function 'rename-file)
                       (lambda (&rest _)
                         (signal 'file-error (list "Renaming" "denied"))))
                      ((symbol-function 'dired-log) (lambda (&rest _) nil)))
              (should (equal (wdired-do-symlink-changes) '(t . 1)))
              (should replacement)
              (should-not (file-exists-p replacement))
              (should (equal (with-temp-buffer
                               (insert-file-contents link)
                               (buffer-string))
                             "original")))))
      (delete-directory dir t))))
