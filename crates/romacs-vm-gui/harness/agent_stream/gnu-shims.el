;;; gnu-shims.el --- The least the pinned GNU needs to run stream.el  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Each stands in for something Romacs does natively; its cost is GNU's.

;;; Code:

(require 'cl-lib)

;; Agent diagnostics read Romacs's table of absent functions.  Load it
;; without leaving its replacements for GNU's own primitives installed.
;; Generating a native trampoline for the second needs the first.
(let ((native-comp-enable-subr-trampolines nil))
  (cl-letf (((symbol-function 'make-byte-code))
            ((symbol-function 'make-terminal-frame)))
    (require 'romacs-absent)))

(defun agent-stream--compile ()
  "Compile the agents on the command line and the local libraries stream.el loaded."
  (dolist (entry load-history)
    (when (and (car entry) (equal (file-name-directory (car entry)) default-directory))
      (cl-pushnew (file-name-nondirectory (car entry)) command-line-args-left :test #'equal)))
  ;; GNU also reports success for a file marked no-byte-compile.
  (while command-line-args-left
    (let ((file (pop command-line-args-left)))
      (unless (and (byte-compile-file file) (file-regular-p (byte-compile-dest-file file)))
        (error "No bytecode for %s" file)))))

(unless (fboundp 'romacs-icons-glyph)
  (defconst agent-stream--glyphs
    (with-temp-buffer
      (insert-file-contents (expand-file-name "assets/icons/glyphnames.json" (getenv "ROMACS_RUNTIME_ROOT")))
      (goto-char (point-min))
      (json-parse-buffer)))

  (defun romacs-icons-glyph (name)
    "Return the character for Nerd Fonts NAME, with or without its nf- prefix."
    (when-let* ((glyph (gethash (string-remove-prefix "nf-" name) agent-stream--glyphs))
                (code (gethash "code" glyph)))
      (string-to-number code 16))))

;; GNU's keymap.c invalidates its reverse lookup cache on these changes.
(unless (fboundp 'romacs--keymap-generation)
  (defvar agent-stream--keymap-generation 0)
  (dolist (function '(define-key set-keymap-parent))
    (advice-add function :after (lambda (&rest _) (cl-incf agent-stream--keymap-generation))))
  (defun romacs--keymap-generation () agent-stream--keymap-generation))

(unless (fboundp 'romacs--agent-rows-all)
  (defun romacs--agent-rows-all (root _parent exclude)
    "Check that ROOT has no disk sessions besides the loaded ones in EXCLUDE."
    (when (file-directory-p root)
      (dolist (id (directory-files root nil directory-files-no-dot-files-regexp))
        (unless (member id exclude)
          (error "Unexpected unloaded session under %s" root))))))

;; Romacs frames a process's output in lines (`set-process-framing'): the
;; filter gets a list of whole lines.  Here a Lisp filter does it.
(unless (fboundp 'set-process-framing)
  (defun set-process-framing (process _how &optional _limit)
    "Deliver complete lines to PROCESS's filter in batches."
    (let ((filter (process-filter process)) (pending ""))
      (set-process-filter
       process
       (lambda (proc string)
         (let ((lines (split-string (concat pending string) "\n")))
           (setq pending (car (last lines)))
           (when (cdr lines)
             (funcall filter proc (mapcar (lambda (l) (concat l "\n")) (butlast lines))))))))
    process))

;; No windows are deleted by the batch harness.
(unless (fboundp 'romacs--window-old-buffers)
  (defun romacs--window-old-buffers (frame)
    (mapcar #'window-old-buffer (window-list frame))))

;;; gnu-shims.el ends here
