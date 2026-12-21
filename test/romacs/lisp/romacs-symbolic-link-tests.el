;;; romacs-symbolic-link-tests.el --- Symbolic-link capability checks  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; `romacs-symbolic-link-check' must not probe or block links that a
;; file-name handler or remote host creates.  On Windows the local probe
;; reports the primitive's privilege refusal and removes its temporary files.

;;; Code:

(require 'cl-lib)
(require 'ert)

(defun romacs-symbolic-link-tests--handler (&rest _arguments)
  "Claim every operation; answer nil so only handler detection sees it."
  nil)

(defun romacs-symbolic-link-tests--remote (operation &rest _arguments)
  "Answer a remote prefix for OPERATION, nil for every other operation."
  (when (eq operation 'file-remote-p) "/remote:"))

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
