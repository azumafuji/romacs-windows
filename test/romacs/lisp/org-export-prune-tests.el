;;; org-export-prune-tests.el --- Org export pruning -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; `org-export--prune-tree' removes each skipped child of an element in
;; place and tracks its previous sibling.  These tests pin what GNU
;; produces: blank lines a removed comment leaves on its previous
;; sibling, spaces kept for removed objects, parent pointers, table
;; ignores and the live tree later predicates read.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'ox)
(require 'ox-org)

(defun org-export-prune-tests--export (doc &optional body-only)
  "Export DOC to Org syntax, deterministically, BODY-ONLY if non-nil."
  (let ((org-export-with-author nil)
        (org-export-with-date nil)
        (org-export-with-creator nil)
        (org-export-time-stamp-file nil)
        (org-export-use-babel nil))
    (with-temp-buffer
      (insert doc)
      (org-mode)
      (org-export-as 'org nil nil body-only))))

(defun org-export-prune-tests--pruned (doc fun &optional types)
  "Prune DOC's tree and call FUN with the tree and the export info.
With TYPES, also pass FUN the nodes of those types before pruning."
  (with-temp-buffer
    (insert doc)
    (org-mode)
    (let* ((backend (org-export-get-backend 'org))
           (info (org-combine-plists
                  (org-export--get-export-attributes backend nil nil nil)
                  (org-export--get-buffer-attributes)
                  (org-export-get-environment backend nil nil)))
           (tree (org-element-parse-buffer nil nil 'defer))
           (before (and types (org-element-map tree types #'identity))))
      (plist-put info :back-end backend)
      (org-export--prune-tree tree info)
      (if types (funcall fun tree info before) (funcall fun tree info)))))

(ert-deftest org-export-prune-comments-leave-blank-lines ()
  "A removed comment gives its previous sibling the larger blank count."
  (should (equal (org-export-prune-tests--export
                  "Para 1.\n# c1\n\n\nPara 2.\n\n# c2\nPara 3.\n# c3\n# c4\n\n\n\nPara 4.\n" t)
                 "Para 1.\n\n\nPara 2.\n\nPara 3.\n\n\n\nPara 4.\n")))

(ert-deftest org-export-prune-objects-keep-spaces ()
  "A removed object keeps its spaces unless its previous sibling has some."
  (should (equal (org-export-prune-tests--export
                  "#+OPTIONS: stat:nil\nw0.[1/9] [0%]x w1. [2/9]. end.[3/9]\n" t)
                 "w0. x w1. . end.\n")))

(ert-deftest org-export-prune-snippets-keep-spaces ()
  "A snippet for another backend transcodes to the spaces after it."
  (should (equal (org-export-prune-tests--export
                  (concat "A space@@ascii:*@@ character. B.@@latex:x@@ c,"
                          " @@html:<b>@@ d.@@ascii:y@@e\n")
                  t)
                 "A space character. B. c, d.e\n")))

(ert-deftest org-export-prune-timestamps-read-the-pruned-paragraph ()
  "A timestamp stands alone or not in its paragraph as pruned so far."
  (should (equal (org-export-prune-tests--export
                  (concat "#+OPTIONS: stat:nil <:nil\n[1/2] <2026-12-18 Fri>\n\n"
                          "<2026-12-18 Fri>[1/2] <2026-12-19 Sat>\n")
                  t)
                 "\n\n<2026-12-18 Fri>\n")))

(ert-deftest org-export-prune-secondary-strings ()
  "Headline titles and keyword values prune as GNU does."
  (should (string-search
           "* Task stuff end\n"
           (org-export-prune-tests--export
            "#+OPTIONS: stat:nil\n* Task [1/3] stuff [50%] end\nBody.\n")))
  ;; GNU walks a parsed keyword through each object's parent: the
  ;; second cookie survives.
  (should (string-search
           "#+title: [3/4] x y\n"
           (org-export-prune-tests--export
            "#+TITLE: [1/2][3/4] x [5/6]y\n#+OPTIONS: stat:nil\nText.\n"))))

(ert-deftest org-export-prune-select-tags-drop-the-first-section ()
  "With a select tag, unselected trees and the first section go."
  (should (equal (org-export-prune-tests--export
                  "Pre.\n* A :export:\na\n* B\nb\n* C :export:\nc\n" t)
                 (concat "* A" (make-string 66 ?\s) ":export:\na\n"
                         "* C" (make-string 66 ?\s) ":export:\nc\n"))))

(ert-deftest org-export-prune-parents-and-replacements ()
  "Removed nodes lose their parent; strings replacing them gain it."
  (org-export-prune-tests--pruned
   "#+OPTIONS: stat:nil\nw0.[1/9] [0%]x\n# gone\n"
   (lambda (tree _info removed)
     (let* ((paragraph (org-element-map tree 'paragraph #'identity nil t))
            (children (org-element-contents paragraph)))
       (should (equal (mapcar #'substring-no-properties children)
                      '("w0." " " "x\n")))
       (dolist (child children)
         (should (eq (org-element-parent child) paragraph)))
       (should (= (length removed) 3))
       (dolist (node removed)
         (should-not (org-element-parent node)))))
   '(statistics-cookie comment)))

(ert-deftest org-export-prune-wide-siblings ()
  "Hundreds of removed siblings in one list leave the survivors in order."
  (let* ((n 300)
         (doc (with-temp-buffer
                (dotimes (i n)
                  (insert (format "* H%d%s\n# c\nBody %d.\n"
                                  i (if (zerop (% i 7)) "" " :noexport:") i)))
                (buffer-string))))
    (org-export-prune-tests--pruned
     doc
     (lambda (tree _info)
       (let ((titles (org-element-map tree 'headline
                       (lambda (h) (org-element-property :raw-value h)))))
         (should (equal titles (cl-loop for i below n by 7 collect (format "H%d" i))))
         (should-not (org-element-map tree 'comment #'identity))
         (dolist (h (org-element-contents tree))
           (should (eq (org-element-parent h) tree))))))))

(ert-deftest org-export-prune-table-ignores-keep-order ()
  "Special column cells stay in their rows, last first in `:ignore-list'."
  (org-export-prune-tests--pruned
   "| / | <l> |\n| # | a |\n| ! | b |\n| # | c |\n"
   (lambda (tree info)
     (let* ((table (org-element-map tree 'table #'identity nil t))
            (rows (org-element-contents table)))
       (should (= (length rows) 4))
       (should (equal (plist-get info :ignore-list)
                      (reverse (mapcar (lambda (row) (car (org-element-contents row)))
                                       rows))))))))

(provide 'org-export-prune-tests)
;;; org-export-prune-tests.el ends here
