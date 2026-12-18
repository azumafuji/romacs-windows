;;; romacs-complete-state.el --- Minibuffer candidates and selection  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; Portions Copyright (C) 2021-2026 Free Software Foundation, Inc.,
;; from vertico.el by Daniel Mendler, kept as the GPL requires.

;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Keywords: convenience, files, matching, completion

;; Romacs: derived from vertico.el by Daniel Mendler
;; (https://github.com/minad/vertico), vertico commit c60d802 ("README:
;; Remove old section about Tramp"), version 2.15.

;; This program is free software: you can redistribute it and/or modify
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

;; A completion pass reads a table, ranks and groups the matches, then
;; chooses which candidate or prompt to keep selected.  The reader installs
;; the resulting state only when the entire pass finishes.

;;; Code:

(eval-when-compile
  (require 'cl-lib)
  (require 'subr-x))

(defgroup romacs-complete nil
  "Vertical minibuffer completion in a layer over the frame."
  :group 'minibuffer
  :prefix "romacs-complete-")

(defcustom romacs-complete-count-format (cons "%-6s " "%s/%s")
  "Format string used for the candidate count."
  :type '(choice (const :tag "No candidate count" nil) (cons string string)))

(defcustom romacs-complete-group-format
  (concat #("    " 0 4 (face romacs-complete-group-separator))
          #(" %s " 0 4 (face romacs-complete-group-title))
          #(" " 0 1 (face romacs-complete-group-separator)))
  "Format string used for the group title."
  :type '(choice (const :tag "No group titles" nil) string))

;; Romacs: 12 compact rows by default (vertico: 10).
(defcustom romacs-complete-count 12
  "Maximal number of candidates to show."
  :type 'natnum)

(defcustom romacs-complete-preselect 'directory
  "Configure if the prompt or first candidate is preselected.
- prompt: Always select the prompt.
- first: Select the first candidate, allow prompt selection.
- no-prompt: Like first, but forbid selection of the prompt entirely.
- directory: Like first, but select the prompt if it is a directory."
  :type '(choice (const prompt) (const first) (const no-prompt) (const directory)))

(defcustom romacs-complete-scroll-margin 2
  "Number of lines at the top and bottom when scrolling.
The value should lie between 0 and romacs-complete-count/2."
  :type 'natnum)

(defcustom romacs-complete-cycle nil
  "Enable cycling for `romacs-complete-next' and `romacs-complete-previous'."
  :type 'boolean)

(defcustom romacs-complete-multiline
  (cons #("↲" 0 1 (face romacs-complete-multiline)) #("..." 0 3 (face romacs-complete-multiline)))
  "Replacements for multiline strings."
  :type '(cons (string :tag "Newline") (string :tag "Truncation")))

;;;; Minibuffer state

(defvar-local romacs-complete--hilit #'identity
  "Lazy candidate highlighting function.")

(defvar-local romacs-complete--index -1
  "Index of current candidate or negative for prompt selection.")

(defvar-local romacs-complete--scroll 0
  "Scroll position.")

(defvar-local romacs-complete--input nil
  "Cons of last minibuffer contents and point or t.")

(defvar-local romacs-complete--candidates nil
  "List of candidates.")

(defvar-local romacs-complete--metadata nil
  "Completion metadata.")

(defvar-local romacs-complete--base ""
  "Base string, which is concatenated with the candidate.")

(defvar-local romacs-complete--total 0
  "Length of the candidate list `romacs-complete--candidates'.")

(defvar-local romacs-complete--lock-candidate nil
  "Lock-in current candidate.")

(defvar-local romacs-complete--lock-groups nil
  "Lock-in current group order.")

(defvar-local romacs-complete--groups nil
  "List of current group titles.")

(defvar-local romacs-complete--allow-prompt nil
  "Prompt selection is allowed.")

(defun romacs-complete--metadata-get (prop)
  "Return PROP from completion metadata."
  (completion-metadata-get romacs-complete--metadata prop))

(defun romacs-complete--default ()
  "Return the first default offered by this reader."
  (or (car-safe minibuffer-default) minibuffer-default))

;;;; Completion table

(defun romacs-complete--field (str pt table pred)
  "Return the field around PT in STR for TABLE and PRED."
  (let* ((before (substring str 0 pt))
         (after (substring str pt))
         ;; bug#47678: partial-completion can fail before the slashes of "~//".
         (bounds (condition-case nil
                     (completion-boundaries before table pred after)
                   (t (cons 0 (length after))))))
    (substring str (car bounds) (+ pt (cdr bounds)))))

(defun romacs-complete--completions (str pt table pred)
  "Return (CANDIDATES BASE HIGHLIGHT) for STR at PT in TABLE with PRED."
  (dlet ((completion-lazy-hilit t) (completion-lazy-hilit-fn nil))
    (let* ((all (completion-all-completions str table pred pt romacs-complete--metadata))
           (tail (last all))
           (base (substring str 0 (or (cdr tail) 0))))
      (when tail (setcdr tail nil))
      (list all base (or completion-lazy-hilit-fn #'identity)))))

;; Romacs: vertico calls `completion-pcm--filename-try-filter', which
;; builds its regexp with `regexp-opt' and matches every candidate on
;; every key; the candidates of one directory are the same strings from
;; key to key (`romacs-completion-candidates' keeps the listing), so each
;; is matched once per minibuffer.
(defvar-local romacs-complete--ignored nil
  "(EXTENSIONS CASE-FOLD REGEXP MEMO): the regexp of
`completion-pcm--filename-try-filter' for `completion-ignored-extensions'
EXTENSIONS and `case-fold-search' CASE-FOLD, and whether each candidate
string (by identity) matched it.")

(defun romacs-complete--filename-try-filter (all field)
  "Filter ignored names from ALL, retaining an exact match for FIELD.
Keep ALL when every name is ignored."
  (when all
    (unless (and romacs-complete--ignored
                 (equal (nth 0 romacs-complete--ignored) completion-ignored-extensions)
                 (eq (nth 1 romacs-complete--ignored) case-fold-search))
      (setq romacs-complete--ignored
            (list (copy-sequence completion-ignored-extensions) case-fold-search
                  (concat "\\(?:\\`\\.\\.?/\\|" (regexp-opt completion-ignored-extensions) "\\)\\'")
                  (make-hash-table :test #'eq))))
    (pcase-let ((`(,_ ,_ ,re ,memo) romacs-complete--ignored) (try nil) (exact nil))
      (dolist (f all)
        (let* ((known (gethash f memo 'unknown))
               (ignored (if (eq known 'unknown) (puthash f (string-match-p re f) memo) known)))
          (cond ((not ignored) (push f try))
                ((equal f field) (setq exact field)))))
      (cond ((null try) all)
            ((and exact (not (equal field ""))) (cons field (nreverse try)))
            (t (nreverse try))))))

(defun romacs-complete--remote-p (path)
  "Return t if PATH is a remote path."
  (string-match-p "\\`/[^/|:]+:" (substitute-in-file-name path)))

;;;; Candidate order

(defun romacs-complete--move-to-front (elem list)
  "Move all ELEM (also duplicates) to front of LIST."
  (if (member elem list)
      (nconc (cl-loop for x in list if (equal x elem) collect x)
             (delete elem list))
    list))

(defun romacs-complete--cycle (list n)
  "Rotate LIST to position N."
  (nconc (copy-sequence (nthcdr n list)) (seq-take list n)))

(defun romacs-complete--group-by (fun elems)
  "Return (CANDIDATES . TITLES) grouped by FUN, preserving the order in ELEMS."
  (let ((groups (make-hash-table :test #'equal)) titles first)
    (cl-loop for tail on elems
             for title = (funcall fun (car tail) nil)
             for group = (gethash title groups)
             do (if group
                    (progn (setcdr (cdr group) tail)
                           (setcdr group tail))
                  (puthash title (cons tail tail) groups)
                  (push title titles)))
    (setq titles (nreverse titles))
    (when-let* ((title (seq-find (lambda (key) (gethash key groups))
                                 romacs-complete--lock-groups)))
      (setq titles (romacs-complete--cycle titles (seq-position titles title))))
    (dolist (title (reverse titles))
      (let ((group (gethash title groups)))
        (setcdr (cdr group) first)
        (setq first (car group))))
    (cons first titles)))

;;;; Selection

(defun romacs-complete--prompt-allowed-p (str table pred require-match missing)
  "Whether STR may be selected under REQUIRE-MATCH for TABLE and PRED.
MISSING means the default is absent from the candidates for empty input."
  (and (not (eq romacs-complete-preselect 'no-prompt))
       (or missing (eq romacs-complete-preselect 'prompt) (functionp require-match)
           (memq require-match '(nil confirm confirm-after-completion))
           (test-completion str table pred))))

(defun romacs-complete--locked-index (all allow-prompt)
  "Locate the previous selection in ALL, including the prompt if ALLOW-PROMPT."
  (when romacs-complete--lock-candidate
    (if (< romacs-complete--index 0)
        (and allow-prompt -1)
      (seq-position all (nth romacs-complete--index romacs-complete--candidates)))))

(defun romacs-complete--goto (index)
  "Go to candidate with INDEX."
  (setq romacs-complete--index
        (max (if (or romacs-complete--allow-prompt (= 0 romacs-complete--total)) -1 0)
             (min index (1- romacs-complete--total)))
        romacs-complete--lock-candidate (or (>= romacs-complete--index 0) romacs-complete--allow-prompt)))

(defun romacs-complete--compute-scroll ()
  "Compute new scroll position."
  (let ((off (max (min romacs-complete-scroll-margin (/ romacs-complete-count 2)) 0))
        (corr (if (= romacs-complete-scroll-margin (/ romacs-complete-count 2)) (1- (mod romacs-complete-count 2)) 0)))
    (setq romacs-complete--scroll (min (max 0 (- romacs-complete--total romacs-complete-count))
                                       (max 0 (+ romacs-complete--index off 1 (- romacs-complete-count))
                                            (min (- romacs-complete--index off corr) romacs-complete--scroll))))))

;;;; Selected candidate and highlighting

(defun romacs-complete--remove-face (beg end face &optional obj)
  "Remove FACE between BEG and END from OBJ."
  (while (< beg end)
    (let ((next (next-single-property-change beg 'face obj end)))
      (when-let* ((val (get-text-property beg 'face obj)))
        (put-text-property beg next 'face (remq face (ensure-list val)) obj))
      (setq beg next))))

(defun romacs-complete--hilit (cand)
  "Highlight CAND string with lazy highlighting."
  ;; bug#77754: Highlight unquoted string.
  (romacs-complete--accent
   (funcall romacs-complete--hilit (substring (or (get-text-property
                                                   0 'completion--unquoted cand) cand)))))

;; Romacs: matched characters in one face, whichever style matched them.
(defun romacs-complete--match-face-p (face)
  "Whether FACE is a completion style's face for matched characters."
  (and (symbolp face)
       (or (memq face '(romacs-fzf-match completions-common-part))
           (string-prefix-p "orderless-match-face-" (symbol-name face)))))

(defun romacs-complete--accent (str)
  "STR with the style's match faces replaced by `romacs-complete-match'."
  (let ((pos 0) (len (length str)))
    (while (< pos len)
      (let* ((next (next-single-property-change pos 'face str len))
             (faces (ensure-list (get-text-property pos 'face str))))
        (when (seq-some #'romacs-complete--match-face-p faces)
          (put-text-property pos next 'face
                             (cons 'romacs-complete-match (seq-remove #'romacs-complete--match-face-p faces))
                             str))
        (setq pos next)))
    str))

(defun romacs-complete--candidate (&optional hl)
  "Return current candidate string with optional highlighting if HL is non-nil."
  (let ((content (or (car-safe romacs-complete--input) (minibuffer-contents-no-properties))))
    (cond
     ((>= romacs-complete--index 0)
      (let ((cand (substring (nth romacs-complete--index romacs-complete--candidates))))
        ;; XXX Drop the completions-common-part face which is added by the
        ;; `completion--twq-all' hack.  This should better be fixed in Emacs
        ;; itself, the corresponding code is already marked as fixme.
        (romacs-complete--remove-face 0 (length cand) 'completions-common-part cand)
        (concat romacs-complete--base (if hl (romacs-complete--hilit cand) cand))))
     ((and (equal content "") (romacs-complete--default)))
     (t content))))

(provide 'romacs-complete-state)
;;; romacs-complete-state.el ends here
