;;; romacs-agent-shell.el --- Shell command titles for chat and workers -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; Format shell commands for chat titles and worker activity displays.

;;; Code:

(require 'cl-lib)

(defconst romacs-agent-shell--names '("sh" "bash" "dash" "zsh" "ksh"))

(defconst romacs-agent-shell--wrapper
  (rx string-start (optional (or "/bin/" "/usr/bin/")) (group (+ alpha))
      (+ blank) (or "-c" "-lc") (+ blank)
      (or (seq "'" (group (* (or (not "'") "'\\''" "'\"'\"'"))) "'")
          (seq "\"" (group (* (not (any "\"$\\`")))) "\"")
          (group (+ (any alnum "_./-"))))
      string-end)
  "One shell invocation whose script is a single literal word.")

(defconst romacs-agent-shell--setup
  (rx string-start
      (+ (or "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE"
             (seq "set " (or "-eo" "-euo") " pipefail"))
         (* blank) (any ";\n") (* (any " \t\r\n"))))
  "Routine setup before the command an agent runs.")

(defun romacs-agent-shell--script (text)
  "Remove a recognized shell wrapper and setup from TEXT for display."
  (let* ((case-fold-search nil)
         (script (if (and (string-match romacs-agent-shell--wrapper text)
                          (member (match-string 1 text) romacs-agent-shell--names))
                     (or (match-string 4 text) (match-string 3 text)
                         (replace-regexp-in-string (rx (or "'\\''" "'\"'\"'")) "'" (match-string 2 text) t t))
                   text)))
    (when (and (string-match romacs-agent-shell--setup script) (< (match-end 0) (length script)))
      (setq script (substring script (match-end 0))))
    (if (string-match (rx string-start "env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE " (group "git ")) script)
        (substring script (match-beginning 1))
      script)))

(defun romacs-agent-shell--line (text)
  "First nonblank line of TEXT, reading at most 4096 characters."
  (let ((head (string-trim-left (substring text 0 (min 4096 (length text))))))
    (string-trim-right (substring head 0 (string-search "\n" head)))))

(defun romacs-agent-shell-command (command &optional compact)
  "First line of COMMAND, a string or argument vector.
With COMPACT, omit routine shell setup and the string's shell wrapper."
  (let ((text (cond ((stringp command) command)
                    ((and (vectorp command) (cl-every #'stringp command))
                     (if (and (= 3 (length command))
                              (or (not compact)
                                  (member (file-name-nondirectory (aref command 0)) romacs-agent-shell--names))
                              (member (aref command 1) '("-c" "-lc")))
                         (aref command 2)
                       (string-join command " ")))
                    (t ""))))
    (romacs-agent-shell--line
     (if (and compact (<= (length text) 65536)) (romacs-agent-shell--script text) text))))

(defun romacs-agent-shell-title (input &optional style)
  "Describe shell INPUT for a tool row or worker activity.
Use a known action, a script heading, a description for a long command,
or the command itself, passing just that command through STYLE if given."
  (let* ((command (romacs-agent-shell-command (gethash "command" input) t))
         (description (gethash "description" input))
         (path (gethash "path" input)))
    (cond ((gethash "file_path" input) (concat "Read " (gethash "file_path" input)))
          ((gethash "pattern" input) (concat "Search " (gethash "pattern" input) (and path (concat " in " path))))
          ((gethash "directory" input) (if (equal (gethash "directory" input) ".") "List files"
                                         (concat "List " (gethash "directory" input))))
          ((gethash "read_paths" input) (concat "Read " (string-join (gethash "read_paths" input) ", ")))
          ((and (string-prefix-p "# " command) (not (string-blank-p (substring command 2))))
           (string-trim-left (substring command 2)))
          ((and (stringp description) (> (string-width command) 60) (not (string-blank-p description)))
           (romacs-agent-shell--line description))
          ((string-empty-p command) "Running a command")
          (style (funcall style command))
          (t command))))

(provide 'romacs-agent-shell)
;;; romacs-agent-shell.el ends here
