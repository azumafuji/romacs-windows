;;; romacs-live-report.el --- Show Live Update reports and the ledger  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Turn the same report into a summary, the ledger buffer and MCP data.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-live-forms)
(require 'romacs-live-source)

(defface romacs-live-patched '((t :inherit (bold font-lock-constant-face)))
  "The mark of a session running live-loaded files: an accent, not a warning."
  :group 'romacs-live)
(defface romacs-live-heading '((t :inherit bold))
  "A heading in the live update's buffer."
  :group 'romacs-live)
(defface romacs-live-path '((t :inherit default))
  "A file in the live update's buffer: plain, since a theme's string or
constant colour may be its error colour."
  :group 'romacs-live)
(defface romacs-live-partial '((t :inherit (bold warning)))
  "A file loaded in part, and a refusal: what wants a look, marked ◐ or ⊘
beside it so it reads apart from an error where a theme's warning colour
is its error colour."
  :group 'romacs-live)
(defface romacs-live-build '((t :inherit default))
  "The build's commit in the live update's buffer."
  :group 'romacs-live)
(defface romacs-live-dim '((t :inherit shadow))
  "Detail in the live update's buffer: blobs, sources, times, notes."
  :group 'romacs-live)
(defface romacs-live-ok '((t :inherit success))
  "What went as it should."
  :group 'romacs-live)
(defface romacs-live-warning '((t :inherit warning))
  "What the update left for you to look at."
  :group 'romacs-live)
(defface romacs-live-error '((t :inherit (bold error)))
  "What failed or was refused."
  :group 'romacs-live)

(defvar romacs-live-last-report nil
  "The last update's report, a plist (`romacs-live-update').")

(defun romacs-live--report-row (record &optional action)
  "Summarize RECORD with its planned action or the ACTION actually taken."
  (list :path (plist-get record :path) :action (or action (plist-get record :action))
        :diff (plist-get record :diff)))

(defun romacs-live--plan-report (plan)
  "Summarize PLAN's refusals or the changes it would apply."
  (let ((label (plist-get plan :label))
        (refusals (plist-get plan :refusals)))
    (if refusals
        (list :label label :refusals refusals :dropped (plist-get plan :dropped))
      (list :label label :plan t :warnings (plist-get plan :warnings)
            :rows (mapcar #'romacs-live--report-row (plist-get plan :records))))))

(defun romacs-live--retirement-warning (loaded)
  "How to clear effects after a LOADED or merely staged file was deleted."
  (concat (if loaded "Retired from replay. Runtime " "If loading was attempted, runtime ")
          "effects may remain. Run romacs-session-reset to return to the installed build."))

;;;; Summary

(defun romacs-live--outcome (report)
  "REPORT's outcome, a symbol: `refused', `stopped', `planned', `current',
`failed' or `done'."
  (cond ((plist-get report :refusals) 'refused)
        ((plist-get report :stopped) 'stopped)
        ((plist-get report :plan) 'planned)
        ((null (plist-get report :rows)) 'current)
        ((plist-get report :failed) 'failed)
        (t 'done)))

(defun romacs-live--counts (report)
  "REPORT's counts, joined by middle dots."
  (cl-loop for row in (plist-get report :rows)
           for action = (plist-get row :action)
           for failure = (plist-get row :error)
           count (and (memq action '(load revert dependent)) (not failure)) into loaded
           count failure into partial
           count (eq action 'stage) into staged
           finally return
           (string-join (delq nil (list (format "%d loaded" loaded)
                                        (and (> partial 0) (format "%d partial" partial))
                                        (and (> staged 0) (format "%d staged" staged))
                                        (and (plist-get report :gone) (format "%d gone" (length (plist-get report :gone))))
                                        (and (plist-get report :ms) (format "%d ms" (plist-get report :ms)))))
                        " · ")))

(defun romacs-live--dropped-text (report)
  "REPORT's dropped entries, by why: \"2 landed, 1 superseded\"."
  (let ((whys nil))
    (dolist (d (plist-get report :dropped)) (cl-incf (alist-get (plist-get d :why) whys 0)))
    (mapconcat (lambda (w) (format "%d %s" (cdr w) (car w))) (nreverse whys) ", ")))

(defun romacs-live--summary-counts (report)
  "REPORT's counts with the recovery advice for deleted live files."
  (concat (romacs-live--counts report)
          (when-let* ((warning (cl-loop for action in '(deleted unstage)
                                       thereis (cl-loop for row in (plist-get report :rows)
                                                        thereis (and (eq (plist-get row :action) action)
                                                                     (car (plist-get row :warnings)))))))
            (concat " · " warning))))

(defun romacs-live-summary (report)
  "One line saying what REPORT did."
  (pcase (romacs-live--outcome report)
    ('refused (format "Live update refused, nothing loaded: %s%s" (string-join (plist-get report :refusals) "; ")
                      (if (plist-get report :dropped) (concat "; " (romacs-live--dropped-text report)) "")))
    ('stopped (format "Live update %s" (plist-get report :stopped)))
    ('planned (format "Live update from %s would touch %d files" (plist-get report :label) (length (plist-get report :rows))))
    ('current (if (plist-get report :dropped)
                  (format "Live update from %s: nothing put back; %s" (or (plist-get report :label) "the source")
                          (romacs-live--dropped-text report))
                (format "Live update from %s: the session has it already" (or (plist-get report :label) "the source"))))
    ('failed (format "Live update from %s stopped at %s, its changes so far applied: %s" (plist-get report :label)
                     (plist-get report :failed) (romacs-live--summary-counts report)))
    (_ (format "Live update from %s: %s%s" (plist-get report :label) (romacs-live--summary-counts report)
               (if (plist-get report :dropped) (concat "; " (romacs-live--dropped-text report)) "")))))

;;;; Ledger and report buffer

(defconst romacs-live--state-width 9
  "The width of the state column, in the ledger and the report alike, so
paths start at one column.")

(defun romacs-live--build-label (build)
  "Return the abbreviated commit of BUILD, or \"unknown\"."
  (if-let* ((commit (plist-get build :commit))) (romacs-live--short commit) "unknown"))

(defun romacs-live--mode-line-mark (build entries map)
  "Describe ENTRIES beyond BUILD for the mode line, with mouse MAP."
  (let ((partial (cl-find 'partial entries :key (lambda (e) (plist-get e :state))))
        (count (length entries)))
    (propertize (format " Δ%d%s " count (if partial "!" ""))
                'face (if partial 'romacs-live-partial 'romacs-live-patched)
                'help-echo (format "Build %s + %d live files: %s\nmouse-1: the ledger"
                                   (romacs-live--build-label build) count
                                   (mapconcat (lambda (e) (plist-get e :path)) entries ", "))
                'mouse-face 'mode-line-highlight 'local-map map)))

(defun romacs-live--verb (row)
  "What ROW's file is now, as the report's state column says it."
  (if (plist-get row :error) "◐ partial"
    (pcase (plist-get row :action)
      ('load "loaded") ('stage "staged") ('revert "reverted") ('unstage "unstaged")
      ('dependent "reloaded") (action (symbol-name action)))))

(defun romacs-live--detail (kind text &optional face)
  "Insert a detail line under its path: KIND dim, TEXT in FACE."
  (insert (make-string (+ 3 romacs-live--state-width) ?\s)
          (propertize (format "%-9s" kind) 'face 'romacs-live-dim)
          (if face (propertize text 'face face) text) "\n"))

(defun romacs-live--row-effects (row)
  "Collect (NAME KIND EFFECT) details in ROW's display order."
  (nconc
   (cl-loop for map in (plist-get row :keymaps)
            collect (list (plist-get map :variable) 'keymap map))
   (cl-loop for value in (plist-get row :values)
            for option = (plist-get value :option)
            for face = (plist-get value :face)
            collect (cond (option (list option 'option value))
                          (face (list face 'face value))
                          (t (list (plist-get value :variable) 'variable value))))))

(defun romacs-live--insert-definitions (diff effects)
  "Group DIFF by kind in first-seen order, omitting names in EFFECTS."
  (pcase-dolist (`(,part . ,verb) '((:added . "added") (:changed . "changed") (:removed . "removed")))
    (let (by-kind)
      (dolist (key (plist-get diff part))
        (unless (assq (cadr key) effects)
          (push (cadr key) (alist-get (car key) by-kind))))
      (pcase-dolist (`(,kind . ,names) (nreverse by-kind))
        (romacs-live--detail (symbol-name kind)
                             (format "%s %s" (mapconcat #'symbol-name (nreverse names) ", ") verb))))))

(defun romacs-live--effect-text (name kind effect)
  "Describe what happened to NAME of KIND, as recorded in EFFECT."
  (cond
   ((plist-get effect :kept) (format "%s kept: %s" name (plist-get effect :kept)))
   ((eq kind 'keymap)
    (cond ((plist-get effect :conflicts)
           (propertize (format "%s replaced; your keys it now takes: %s" name
                               (mapconcat #'key-description (plist-get effect :conflicts) " "))
                       'face 'romacs-live-warning))
          ((plist-get effect :unchecked)
           (propertize (format "%s replaced; your own keys not checked" name) 'face 'romacs-live-warning))
          ((plist-get effect :user)
           (format "%s replaced; yours kept: %s" name
                   (mapconcat #'key-description (plist-get effect :user) " ")))
          (t (format "%s replaced" name))))
   ((plist-get effect :error)
    (propertize (format "%s: %s" name (plist-get effect :error)) 'face 'romacs-live-error))
   ((plist-get effect :respecified) (format "%s takes its new spec" name))
   (t (format "%s takes its new default" name))))

(defun romacs-live--insert-row (row)
  "Insert report ROW with definitions, effects and diagnostics under the path."
  (let ((effects (romacs-live--row-effects row))
        (failure (plist-get row :error))
        (ms (plist-get row :ms)))
    (insert "  " (propertize (string-pad (romacs-live--verb row) romacs-live--state-width) 'face
                             (if failure 'romacs-live-partial 'default))
            " " (propertize (plist-get row :path) 'face 'romacs-live-path)
            (if ms (propertize (format "  %d ms" ms) 'face 'romacs-live-dim) "")
            "\n")
    (romacs-live--insert-definitions (plist-get row :diff) effects)
    (pcase-dolist (`(,name ,kind ,effect) effects)
      (romacs-live--detail (symbol-name kind) (romacs-live--effect-text (symbol-name name) kind effect)))
    (dolist (warning (plist-get row :warnings))
      (romacs-live--detail "!" warning 'romacs-live-warning))
    (when failure
      (insert (make-string (+ 3 romacs-live--state-width) ?\s)
              (propertize (concat "✗ signalled: " failure) 'face 'romacs-live-error) "\n"))))

(defun romacs-live--insert-ledger ()
  (let* ((build (or (plist-get romacs-live-ledger :build) (romacs-live-build)))
         (entries (plist-get romacs-live-ledger :entries))
         (partial (cl-count 'partial entries :key (lambda (e) (plist-get e :state))))
         (width (apply #'max 0 (mapcar (lambda (e) (length (plist-get e :path))) entries))))
    (insert (propertize "Session" 'face 'romacs-live-heading) "  "
            (propertize "build " 'face 'romacs-live-dim)
            (propertize (romacs-live--build-label build) 'face 'romacs-live-build)
            (cond ((and (null entries) romacs-live--retired) "  no files to replay")
                  ((null entries) (concat "  as built " (propertize "✓" 'face 'romacs-live-ok)))
                  (t (concat (propertize (format "  + %d live" (length entries)) 'face 'romacs-live-patched)
                             (if (> partial 0) (propertize (format " · ◐ %d partial" partial) 'face 'romacs-live-partial) ""))))
            "\n")
    (if (null entries)
        (insert "  " (substitute-command-keys "\\[romacs-live-update] loads a branch's or a worktree's Lisp into this session")
                "\n")
      (dolist (e entries)
        (insert "  " (if (eq (plist-get e :state) 'partial)
                         (propertize (string-pad "◐ partial" romacs-live--state-width) 'face 'romacs-live-partial)
                       (string-pad (symbol-name (plist-get e :state)) romacs-live--state-width))
                " " (propertize (string-pad (plist-get e :path) width) 'face 'romacs-live-path)
                (format "  %s→%s  %s  " (if (plist-get e :base) (romacs-live--short (plist-get e :base)) "new      ")
                        (romacs-live--short (plist-get e :new)) (plist-get e :source))
                (propertize (format-time-string "%H:%M" (plist-get e :time)) 'face 'romacs-live-dim)
                "\n")))))

(defun romacs-live--insert-dropped (report)
  "Insert a row for each ledger entry REPORT's replay left out, and why."
  (dolist (d (plist-get report :dropped))
    (insert "  " (propertize (string-pad (format "%s" (plist-get d :why)) romacs-live--state-width) 'face
                             (if (eq (plist-get d :why) 'landed) 'romacs-live-ok 'romacs-live-partial))
            " " (propertize (plist-get d :path) 'face 'romacs-live-path)
            (propertize (pcase (plist-get d :why)
                          ('landed "  the build has it now")
                          ('superseded "  the build changed it since: not put back")
                          ('partial "  it failed to load before: not put back")
                          (_ "  its copy is gone from the store"))
                        'face 'romacs-live-dim)
            "\n")))

(defun romacs-live--insert-report (report)
  "Insert REPORT: its outcome first, then where it came from, then a row
a file."
  (insert "\n" (propertize "Last update" 'face 'romacs-live-heading) "  ")
  (let ((from (propertize (format "  from %s" (or (plist-get report :label) "the source")) 'face 'romacs-live-dim)))
    (pcase (romacs-live--outcome report)
      ('refused
       (insert (propertize "⊘ refused" 'face 'romacs-live-partial) " · nothing loaded" "\n")
       (dolist (reason (plist-get report :refusals)) (insert "  " reason "\n"))
       (romacs-live--insert-dropped report))
      ('stopped (insert (propertize (concat "✗ " (plist-get report :stopped)) 'face 'romacs-live-error) "\n"))
      (outcome
       (insert (pcase outcome
                 ('failed (concat (propertize "✗ stopped after a partial load" 'face 'romacs-live-error)
                                  " · " (romacs-live--counts report)))
                 ('current (propertize "already current" 'face 'romacs-live-ok))
                 ('planned (propertize (format "plan · %d files" (length (plist-get report :rows))) 'face 'romacs-live-ok))
                 (_ (romacs-live--counts report)))
               from "\n")
       (when (eq outcome 'failed)
         (insert "  Forms before the error ran, so some of its changes took effect; the rows list the file's changes.\n"))
       (dolist (row (plist-get report :rows)) (romacs-live--insert-row row))
       (dolist (w (plist-get report :warnings)) (insert "  " (propertize (concat "! " w) 'face 'romacs-live-warning) "\n"))
       (romacs-live--insert-dropped report)
       (when-let* ((gone (plist-get report :gone)))
         (insert "  " (propertize "gone " 'face 'romacs-live-dim) (mapconcat #'symbol-name gone ", ")
                 (propertize (if (plist-get report :unbound) "  unbound" "  still defined") 'face 'romacs-live-dim)
                 "\n"))))))

(defvar-keymap romacs-live-ledger-mode-map
  :doc "Keys of the live update's buffer."
  :parent special-mode-map
  "g" #'romacs-live-ledger-refresh)

(define-derived-mode romacs-live-ledger-mode special-mode "Live"
  "The session's ledger of live-loaded files and the last update's report."
  (setq-local revert-buffer-function (lambda (&rest _) (romacs-live-ledger-refresh))
              left-margin-width 1))

(defun romacs-live-ledger-refresh ()
  "Show the ledger and the last report again."
  (interactive nil romacs-live-ledger-mode)
  (let ((inhibit-read-only t))
    (erase-buffer)
    (romacs-live--insert-ledger)
    (when romacs-live-last-report (romacs-live--insert-report romacs-live-last-report))
    (goto-char (point-min))))

;;;; MCP report

(defun romacs-live--key-text (key)
  (format "%s %s" (car key) (cadr key)))

(defun romacs-live--json (value)
  "VALUE, a report, as JSON values: plists as objects, lists as arrays."
  (cond ((and (consp value) (keywordp (car value)))
         (let ((table (make-hash-table :test #'equal)))
           (cl-loop for (key item) on value by #'cddr
                    unless (memq key '(:forms :old-forms :bytes :text :old))
                    do (puthash (substring (symbol-name key) 1) (romacs-live--json item) table))
           table))
        ((and (consp value) (symbolp (car value)) (rassq (car value) romacs-live-forms--kinds))
         (romacs-live--key-text value))
        ((and (consp value) (vectorp (car value)) (cl-every #'vectorp value))
         (vconcat (mapcar #'key-description value)))
        ((consp value) (vconcat (mapcar #'romacs-live--json value)))
        ((eq value t) t)
        ((null value) :false)
        ((symbolp value) (symbol-name value))
        (t value)))

(provide 'romacs-live-report)
;;; romacs-live-report.el ends here
