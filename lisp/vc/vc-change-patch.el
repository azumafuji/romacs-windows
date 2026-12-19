;;; vc-change-patch.el --- Unified patch text of a file's hunks  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The text a change view applies: a file's unified diff header, its
;; paths quoted as diff writes them, and a hunk cut to the changes of
;; some of its lines.  Pure string functions, shared by `vc-change'.

;;; Code:

(require 'cl-lib)
(require 'seq)

(defun vc-change--patch-header (entry &optional partial)
  "The unified diff header of ENTRY's file: its path on the sides it is on,
the null device on the other; on both with PARTIAL, a patch of part of
a file's lines, which neither creates nor deletes it."
  (let ((file (plist-get entry :file))
        (status (and (not partial) (plist-get entry :status))))
    (concat "--- " (if (memq status '(added untracked)) "/dev/null" (vc-change--patch-path "a/" file)) "\n"
            "+++ " (if (eq status 'deleted) "/dev/null" (vc-change--patch-path "b/" file)) "\n")))

(defun vc-change--patch-path (side file)
  "FILE under SIDE (a/ or b/) as a patch header names it.  A control
character would end or split the name, so such a path is C-quoted, as
diff writes it; a path with a space ends at a tab."
  (let ((path (concat side file)))
    (cond ((string-match-p (rx (any (0 . 31) 127)) path)
           (concat "\""
                   (replace-regexp-in-string
                    (rx (any ?\" ?\\ (0 . 31) 127))
                    (lambda (c) (pcase (aref c 0)
                                  (?\t "\\t") (?\n "\\n") (?\" "\\\"") (?\\ "\\\\")
                                  (char (format "\\%03o" char))))
                    path t t)
                   "\""))
          ((string-search " " path) (concat path "\t"))
          (t path))))

(defun vc-change--subset-lines (lines from to reverse)
  "LINES, a hunk's body lines, with only the changes of those between indices
FROM and TO: applied forward, or with REVERSE backward, a change left out
that would take a line out keeps it as context, one that would bring a
line in is dropped.  A `\\' line goes with the line before it."
  (let ((index 0) (dropped nil) (out nil))
    (dolist (line lines)
      (let ((char (and (> (length line) 0) (aref line 0))))
        (cond ((eq char ?\\) (unless dropped (push line out)))
              ((or (<= from index to) (not (memq char '(?+ ?-))))
               (setq dropped nil) (push line out))
              ((eq char (if reverse ?- ?+)) (setq dropped t))
              (t (setq dropped nil) (push (concat " " (substring line 1)) out))))
      (cl-incf index))
    (nreverse out)))

(defun vc-change--subset-start (start before after)
  "A hunk side's START line, the side BEFORE lines long then AFTER lines:
an empty side names the line before it, a side with lines its first."
  (cond ((and (> after 0) (= start 0)) 1)
        ((and (= after 0) (> before 0)) (max 0 (1- start)))
        (t start)))

(defun vc-change-hunk-subset (header lines from to reverse)
  "The hunk of HEADER, its @@ line, and LINES, its body lines, cut to the
changes of lines FROM to TO (`vc-change--subset-lines'), its line counts
made the cut's, as text; nil when no change is in it."
  (cl-loop for (line next) on lines for index from 0
           when (and next (string-prefix-p "\\" next) (string-match-p "\\`[-+]" line)
                     (not (<= from index to)))
           do (user-error "Select through the end of the file: its last line's newline changes"))
  (let ((cut (vc-change--subset-lines lines from to reverse)))
    (when (and (seq-some (lambda (l) (string-match-p "\\`[-+]" l)) cut)
               (string-match "\\`@@ -\\([0-9]+\\)\\(?:,\\([0-9]+\\)\\)? \\+\\([0-9]+\\)\\(?:,\\([0-9]+\\)\\)? @@\\(.*\\)" header))
      (let ((old (seq-count (lambda (l) (string-match-p "\\`[- ]" l)) cut))
            (new (seq-count (lambda (l) (string-match-p "\\`[+ ]" l)) cut))
            (count (lambda (n) (if (match-beginning n) (string-to-number (match-string n header)) 1))))
        (concat (format "@@ -%d,%d +%d,%d @@%s\n"
                        (vc-change--subset-start (string-to-number (match-string 1 header)) (funcall count 2) old) old
                        (vc-change--subset-start (string-to-number (match-string 3 header)) (funcall count 4) new) new
                        (match-string 5 header))
                (mapconcat (lambda (l) (concat l "\n")) cut ""))))))

(provide 'vc-change-patch)
;;; vc-change-patch.el ends here
