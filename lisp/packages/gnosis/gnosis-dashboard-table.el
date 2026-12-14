;;; gnosis-dashboard-table.el --- Native rows for dashboard tables  -*- lexical-binding: t; -*-
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;; Copyright (C) 2023-2026  Free Software Foundation, Inc.

;; Author: Thanos Apollo <public@thanosapollo.org>
;; Keywords: extensions
;; URL: https://thanosapollo.org/projects/gnosis

;; This program is free software; you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; This program is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with this program.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; A dashboard table is a `tabulated-list': it prints, sorts, filters and
;; widens its columns natively (`tabulated-list-print').  What a dashboard
;; adds are rows changed in place, without printing the rest again: rows
;; appended as a collection streams in, one row replaced or deleted after an
;; edit, and a hook to decorate rows (marks) whenever any are drawn.

;;; Code:

(require 'tabulated-list)
(require 'romacs-list)

(defvar gnosis-dashboard-table-after-insert-functions nil
  "Hook run with the bounds BEG and END of rows just drawn.
Every print of the table runs it over the whole table, native commands'
too (sorting, filtering, widening a column), once the table was printed
by `gnosis-dashboard-table-print'; appended and replaced rows run it
over themselves.  Use buffer-local functions for decorations, such as
marks.")

(defun gnosis-dashboard-table--drawn (&optional beg end)
  "Run `gnosis-dashboard-table-after-insert-functions' over BEG..END.
They default to the whole table, as `romacs-list-highlight-hook' runs
this after every print."
  (run-hook-with-args 'gnosis-dashboard-table-after-insert-functions
                      (or beg (point-min)) (or end (point-max))))

(defun gnosis-dashboard-table-print (&optional remember-pos)
  "Print `tabulated-list-entries' anew, as `tabulated-list-print' does.
A function `tabulated-list-groups' is called first, so a view can refuse.
With REMEMBER-POS, point stays on its row and column.  This and every
later print of the table run `gnosis-dashboard-table-after-insert-functions'."
  (add-hook 'romacs-list-highlight-hook #'gnosis-dashboard-table--drawn nil t)
  (tabulated-list-print remember-pos))

(defun gnosis-dashboard-table--insert (entries)
  "Print ENTRIES at point, then run the after-insert hook over them."
  (let ((beg (point)) (inhibit-read-only t))
    (tabulated-list-print-entries entries nil nil nil)
    (gnosis-dashboard-table--drawn beg (point))))

(defun gnosis-dashboard-table-append (entries)
  "Print ENTRIES after the table's last row, leaving point.
Under a filter (`tabulated-list-filter') only those it shows print."
  (save-excursion
    (goto-char (point-max))
    (gnosis-dashboard-table--insert (tabulated-list--filtered entries))))

(defun gnosis-dashboard-table-goto (id)
  "Move to the row of ID when it is shown; return non-nil if so.
IDs compare with `equal'.  A number or symbol, as `eq' compares it, is
found in C, as a bulk edit replaces rows one ID at a time."
  (if (or (fixnump id) (symbolp id))
      (when-let* ((at (text-property-any (point-min) (point-max) 'tabulated-list-id id)))
        (goto-char at))
    (romacs-list-goto id)))

(defun gnosis-dashboard-table-replace (id cols)
  "Print the row of ID anew with COLS, in place."
  (save-excursion
    (when (gnosis-dashboard-table-goto id)
      (tabulated-list-delete-entry)
      (gnosis-dashboard-table--insert (list (list id cols))))))

(defun gnosis-dashboard-table--flush-run (beg end entries)
  "Replace buffer region BEG..END with printed ENTRIES and return end point."
  (delete-region beg end)
  (goto-char beg)
  (tabulated-list-print-entries (nreverse entries) nil nil nil)
  (point))

(defun gnosis-dashboard-table-replace-many (replacements)
  "Print rows whose IDs appear in REPLACEMENTS anew, in one buffer pass.
REPLACEMENTS is a hash table mapping row IDs to column vectors.
Run `gnosis-dashboard-table-after-insert-functions' once over the updated span."
  (let ((remaining (hash-table-count replacements)))
    (when (> remaining 0)
      (let ((orig-pt (copy-marker (point) t))
            (orig-bol (copy-marker (pos-bol) t))
            orig-replaced)
        (unwind-protect
            (let ((inhibit-read-only t) first-beg last-end)
              (goto-char (point-min))
              (while (and (not (eobp)) (> remaining 0))
                (let* ((id (tabulated-list-get-id))
                       (cols (and id (gethash id replacements))))
                  (if (not cols)
                      (forward-line 1)
                    (let ((run-beg (point)) run-entries)
                      (unless first-beg (setq first-beg run-beg))
                      (when (= run-beg orig-bol)
                        (set-marker-insertion-type orig-bol nil)
                        (setq orig-replaced t))
                      (while (and (not (eobp)) (> remaining 0)
                                  (not (and run-entries (= (point) orig-bol)))
                                  (setq id (tabulated-list-get-id))
                                  (setq cols (gethash id replacements)))
                        (push (list id cols) run-entries)
                        (setq remaining (1- remaining))
                        (forward-line 1))
                      (setq last-end (gnosis-dashboard-table--flush-run
                                      run-beg (point) run-entries))))))
              (when first-beg
                (gnosis-dashboard-table--drawn first-beg last-end)))
          (goto-char (if orig-replaced orig-bol orig-pt))
          (set-marker orig-pt nil)
          (set-marker orig-bol nil))))))

(defun gnosis-dashboard-table-delete (id)
  "Remove the row of ID."
  (save-excursion
    (when (gnosis-dashboard-table-goto id)
      (tabulated-list-delete-entry))))

(defun gnosis-dashboard-table-delete-many (id-set)
  "Remove all rows whose IDs appear in hash table ID-SET, in one pass."
  (let ((remaining (hash-table-count id-set)))
    (when (> remaining 0)
      (save-excursion
        (let ((inhibit-read-only t))
          (goto-char (point-min))
          (while (and (not (eobp)) (> remaining 0))
            (let ((id (tabulated-list-get-id)))
              (if (not (and id (gethash id id-set)))
                  (forward-line 1)
                (let ((run-beg (point)))
                  (while (and (not (eobp)) (> remaining 0)
                              (setq id (tabulated-list-get-id))
                              (gethash id id-set))
                    (setq remaining (1- remaining))
                    (forward-line 1))
                  (delete-region run-beg (point)))))))))))

(provide 'gnosis-dashboard-table)
;;; gnosis-dashboard-table.el ends here
