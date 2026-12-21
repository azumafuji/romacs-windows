;;; w32-fns.el --- Lisp routines for 32-bit Windows  -*- lexical-binding: t; -*-

;; Copyright (C) 1994, 2001-2026 Free Software Foundation, Inc.

;; Author: Geoff Voelker <voelker@cs.washington.edu>
;; Keywords: internal
;; Package: emacs

;; This file is part of GNU Emacs.

;; GNU Emacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; GNU Emacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with GNU Emacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Romacs keeps GNU's "Shells" part of this file, and `w32-system-shells'
;; from w32-vars.el: what a Windows system shell is; and its process coding
;; systems: Windows programs end their lines with CR LF.  `shell-quote-argument'
;; asks it (subr.el), as do comint, dired-aux and eglot, and a process whose
;; program is such a shell takes a switch and one command as written
;; (lisp/vm/subprocess.el, the `CreateProcessW' line in
;; crates/romacs-vm/src/host/proc_windows/quote.rs).  The loadup bootstrap
;; (lisp/session/romacs-loadup-bootstrap.el) loads it on Windows alone, as
;; GNU's loadup.el does.  The rest of GNU's file (its shell configuration
;; check, printing, DOS-era names) is not taken.

;;; Code:

(defvar explicit-shell-file-name)

(defcustom w32-system-shells '("cmd" "cmd.exe" "command" "command.com"
                               "4nt" "4nt.exe" "4dos" "4dos.exe"
                               "tcc" "tcc.exe" "ndos" "ndos.exe")
  "List of strings recognized as Windows system shells."
  :type '(repeat string)
  :group 'environment)

;;;; Shells

(defun w32-shell-name ()
  "Return the name of the shell being used."
  (or (bound-and-true-p shell-file-name)
      (getenv "ESHELL")
      (getenv "SHELL")
      (and (fboundp 'w32-using-nt) (w32-using-nt) "cmd.exe")
      "command.com"))

(defun w32-system-shell-p (shell-name)
  "Return non-nil if SHELL-NAME names one of `w32-system-shells'.
The comparison ignores the directory and the case."
  (and shell-name
       (member (downcase (file-name-nondirectory shell-name))
	       w32-system-shells)))

(defun w32-shell-dos-semantics ()
  "Return non-nil if current interactive shell expects MS-DOS shell semantics."
  (or (w32-system-shell-p (w32-shell-name))
      (and (member (downcase (file-name-nondirectory (w32-shell-name)))
		   '("cmdproxy" "cmdproxy.exe"))
	   (w32-system-shell-p (getenv "COMSPEC")))))

;;;; Coding-systems, locales, etc.

;; Romacs draws Unicode on every frame and has no tty frontend.  GNU's
;; Windows locale step sets the terminal coding from the console codepage
;; (mule-cmds.el) only when C defined `w32-ansi-code-page', which this
;; build does not; UTF-8 keeps terminal-coding-system and
;; char-displayable-p honest for Unicode text.
(setq default-terminal-coding-system 'utf-8)
(set-terminal-coding-system-internal 'utf-8 nil)

;; Override setting chosen at startup.
(defun w32-set-default-process-coding-system ()
  "Decode processes' output with DOS line ends, and encode their input with
Unix ones; cmdproxy and plink take DOS line ends both ways."
  ;; Most programs on Windows will accept Unix line endings on input
  ;; (and some programs ported from Unix require it) but most will
  ;; produce DOS line endings on output.
  (setq default-process-coding-system
	'(undecided-dos . undecided-unix))
  ;; Make cmdproxy default to using DOS line endings for input,
  ;; because some Windows programs (including command.com) require it.
  (add-to-list 'process-coding-system-alist
	       '("[cC][mM][dD][pP][rR][oO][xX][yY]"
		 . (undecided-dos . undecided-dos)))
  ;; plink needs DOS input when entering the password.
  (add-to-list 'process-coding-system-alist
	       '("[pP][lL][iI][nN][kK]"
		 . (undecided-dos . undecided-dos))))
;; GNU runs it from `before-init-hook'; Romacs's startup runs no such hook
;; (lisp/session/romacs-loadup-bootstrap.el), so it runs here, at loadup:
;; `set-locale-environment' then keeps these line ends as it sets each
;; session's coding systems (mule-cmds.el).
(w32-set-default-process-coding-system)

;;;; Symbolic links

(defun romacs-symbolic-link--handled-p (link)
  "Return non-nil when LINK is remote or has a file-name handler.
A relative LINK also checks `default-directory', which places it."
  (and link
       (or (file-remote-p link)
           (find-file-name-handler link 'make-symbolic-link)
           (and (not (file-name-absolute-p link))
                (or (file-remote-p default-directory)
                    (find-file-name-handler default-directory
                                            'make-symbolic-link))))))

(defun romacs-symbolic-link--probe ()
  "Probe whether this Windows user may create local symbolic links.
Signal `user-error' with the host's message when Windows refuses the probe
for lack of privilege; leave other failures for the real operation."
  (let ((target (condition-case nil
                    (make-temp-file "romacs-symlink-check-")
                  (error nil))))
    (when target
      (let ((link (concat target "-link"))
            created)
        (unwind-protect
            (condition-case err
                (progn
                  (make-symbolic-link target link)
                  (setq created t))
              (file-error
               (let ((words (and (eq (car err) 'file-error)
                                 (nth 2 err))))
                 (when (and (stringp words)
                            (string-match-p "SeCreateSymbolicLinkPrivilege"
                                            words))
                   (user-error "%s" words))))
              (error nil))
          (when created (ignore-errors (delete-file link)))
          (ignore-errors (delete-file target)))))))

(defun romacs-symbolic-link--check-windows (&optional link)
  "Check local symbolic-link creation for LINK on Windows.
Return t for a remote or handled LINK, or when the probe cannot run; the
real operation reports its own error then.  Otherwise probe this user's
privilege and signal `user-error' with the host's message on refusal."
  (unless (or (romacs-symbolic-link--handled-p link)
              (romacs-symbolic-link--handled-p temporary-file-directory))
    (romacs-symbolic-link--probe))
  t)

(provide 'w32-fns)

;;; w32-fns.el ends here
