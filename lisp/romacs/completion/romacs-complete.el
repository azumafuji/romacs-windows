;;; romacs-complete.el --- Vertical minibuffer completion in a layer  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; Portions Copyright (C) 2021-2026 Free Software Foundation, Inc.,
;; from vertico.el by Daniel Mendler, kept as the GPL requires.

;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Keywords: convenience, files, matching, completion

;; Romacs: derived from vertico.el by Daniel Mendler
;; (https://github.com/minad/vertico), vertico commit c60d802 ("README:
;; Remove old section about Tramp"), version 2.15, with the sorting of
;; extensions/vertico-sort.el and the commands of
;; extensions/vertico-directory.el from the same commit.  What changed
;; is marked "Romacs:" below.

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

;; Romacs: vertico's completion UI, shown in a layer over the frame
;; instead of in the minibuffer window's overlays.  With
;; `romacs-complete-mode' on, the frame reserves no minibuffer line: the
;; minibuffer window is hosted by a child frame (`romacs--host-minibuffer'),
;; which shows the prompt and input and, for `completing-read', the
;; candidates below them in a floating glass panel, centred across the
;; frame near its top, its middle or its bottom (`romacs-complete-position'
;; places it and changes nothing else).  The minibuffer
;; stays GNU's buffer and window, with its contents, prompt, point, hooks,
;; history and recursion; only where it is drawn changes.  Messages show
;; as toasts in the frame's top-right corner and stay in *Messages*
;; (ledger/divergences VM2-MINI-COMPLETION-LAYER, VM2-ECHO-LAYER).
;;
;; `romacs-complete-state' reads the reader's table and predicate with
;; `completion-all-completions' and `completion-styles'.  It keeps the
;; selection local to each minibuffer.  `romacs-complete-panel' formats
;; the visible rows, places the layer and shows file previews.
;; The provided feature is `romacs-complete', so a vertico the user
;; installs is a separate package; enabling it turns this mode off.

;;; Code:

(eval-when-compile
  (require 'cl-lib)
  (require 'subr-x))
(require 'romacs-layer)
(require 'romacs-complete-state)

(defcustom romacs-complete-sort-function #'romacs-complete-sort-history-length-alpha
  "Default sorting function, used if no `display-sort-function' is specified."
  :group 'romacs-complete
  :type '(choice
          (const :tag "No sorting" nil)
          (const :tag "By history, length and alpha" romacs-complete-sort-history-length-alpha)
          (const :tag "By length and alpha" romacs-complete-sort-length-alpha)
          (function :tag "Custom function")))

(defcustom romacs-complete-sort-override-function nil
  "Override sort function which overrides the `display-sort-function'."
  :group 'romacs-complete
  :type '(choice (const nil) function))

(require 'romacs-complete-panel)

(defvar-keymap romacs-complete-map
  :doc "Minibuffer keymap of `romacs-complete-mode'.
It inherits from `minibuffer-local-map'."
  :parent minibuffer-local-map
  "<remap> <beginning-of-buffer>" #'romacs-complete-first
  "<remap> <minibuffer-beginning-of-buffer>" #'romacs-complete-first
  "<remap> <end-of-buffer>" #'romacs-complete-last
  "<remap> <scroll-down-command>" #'romacs-complete-scroll-down
  "<remap> <scroll-up-command>" #'romacs-complete-scroll-up
  "<remap> <next-line>" #'romacs-complete-next
  "<remap> <previous-line>" #'romacs-complete-previous
  "<remap> <next-line-or-history-element>" #'romacs-complete-next
  "<remap> <previous-line-or-history-element>" #'romacs-complete-previous
  "<remap> <backward-paragraph>" #'romacs-complete-previous-group
  "<remap> <forward-paragraph>" #'romacs-complete-next-group
  "<remap> <exit-minibuffer>" #'romacs-complete-directory-enter
  "<remap> <kill-ring-save>" #'romacs-complete-save
  "M-RET" #'romacs-complete-exit-input
  ;; Romacs: fido's M-j too: exit with the input as typed.
  "M-j" #'romacs-complete-exit-input
  "TAB" #'romacs-complete-insert
  ;; Romacs: vertico-directory's file name editing, on by default.
  "DEL" #'romacs-complete-directory-delete-char
  "M-DEL" #'romacs-complete-directory-delete-word)

(defvar romacs-complete--locals
  '((scroll-margin . 0)
    (completion-auto-help . nil)
    ;; Romacs: the layer grows with the input, never the frame's windows.
    (truncate-lines . nil))
  "Minibuffer local variables of `romacs-complete-mode'.")

;;;; Minibuffer updates

(defun romacs-complete--order-candidates (all field file default)
  "Return (CANDIDATES . GROUPS) for ALL, promoting FIELD and DEFAULT.
For FILE completion filter ignored names first and prefer FIELD's directory."
  (when file
    (setq all (romacs-complete--filename-try-filter all field)))
  (setq all (funcall (or romacs-complete-sort-override-function
                         (romacs-complete--metadata-get 'display-sort-function)
                         romacs-complete-sort-function #'identity)
                     all))
  (when (and (stringp default) (not (equal default "")))
    (setq all (romacs-complete--move-to-front default all)))
  (unless (equal field "")
    (when (and file (not (string-suffix-p "/" field)))
      (setq all (romacs-complete--move-to-front (concat field "/") all)))
    (setq all (romacs-complete--move-to-front field all)))
  (setq all (delete-consecutive-dups all))
  (if-let* ((group (and all (romacs-complete--metadata-get 'group-function))))
      (romacs-complete--group-by group all)
    (list all)))

(defun romacs-complete--compute (input)
  "Return the state for INPUT without changing the displayed selection."
  (pcase-let* ((`(,str . ,pt) input)
               (table minibuffer-completion-table)
               (pred minibuffer-completion-predicate)
               (field (romacs-complete--field str pt table pred))
               (file (eq 'file (romacs-complete--metadata-get 'category)))
               (`(,all ,base ,hilit) (romacs-complete--completions str pt table pred))
               (romacs-complete--base base)
               (default (romacs-complete--default))
               (rm minibuffer--require-match)
               (`(,candidates . ,groups) (romacs-complete--order-candidates all field file default))
               (missing (and default (equal str "") (not (member default candidates))))
               (allowed (romacs-complete--prompt-allowed-p str table pred rm missing))
               (lock (romacs-complete--locked-index candidates allowed)))
    `((romacs-complete--input . ,input)
      (romacs-complete--base . ,romacs-complete--base)
      (romacs-complete--metadata . ,romacs-complete--metadata)
      (romacs-complete--candidates . ,candidates)
      (romacs-complete--total . ,(length candidates))
      (romacs-complete--hilit . ,hilit)
      (romacs-complete--allow-prompt . ,allowed)
      (romacs-complete--lock-candidate . ,lock)
      (romacs-complete--groups . ,groups)
      (romacs-complete--index
       . ,(cond (lock)
                ((or missing (eq romacs-complete-preselect 'prompt) (not candidates)) -1)
                ((and file (eq romacs-complete-preselect 'directory)
                      (= (length romacs-complete--base) (length str))
                      (test-completion str table pred)) -1)
                (t 0))))))

(defun romacs-complete--update (&optional interruptible)
  "Update state, optionally INTERRUPTIBLE."
  (let* ((pt (max 0 (- (point) (minibuffer-prompt-end))))
         (str (minibuffer-contents-no-properties))
         (input (cons str pt)))
    (unless (or (and interruptible (input-pending-p)) (equal romacs-complete--input input))
      ;; Romacs: no redisplay before the candidates are computed (vertico
      ;; shows the input first, gh:minad/vertico#89): a redisplay here
      ;; paints and waits for the frame, which costs a key more than the
      ;; computation; `while-no-input' still lets typing interrupt it.
      (pcase (let ((romacs-complete--metadata (completion-metadata (substring str 0 pt)
                                                                   minibuffer-completion-table
                                                                   minibuffer-completion-predicate)))
               ;; If Tramp is used, do not compute the candidates in an
               ;; interruptible fashion, since this will break the Tramp
               ;; password and user name prompts (See gh:minad/vertico#23).
               (if (or (not interruptible)
                       (and (eq 'file (romacs-complete--metadata-get 'category))
                            (or (romacs-complete--remote-p str) (romacs-complete--remote-p default-directory))))
                   (romacs-complete--compute input)
                 (let ((non-essential t))
                   (while-no-input (romacs-complete--compute input)))))
        ('nil (abort-recursive-edit))
        ((and state (pred consp))
         (dolist (s state) (set (car s) (cdr s))))))))

(defun romacs-complete--debug (&rest _)
  "Debugger used by `romacs-complete--protect'."
  (let ((inhibit-message t))
    (require 'backtrace)
    (declare-function backtrace-to-string "backtrace")
    (message "romacs-complete detected an error:\n%s" (backtrace-to-string)))
  (let (message-log-max)
    (message "%s %s"
             (propertize "romacs-complete detected an error:" 'face 'error)
             (substitute-command-keys "Press \\[view-echo-area-messages] to see the stack trace")))
  nil)

(defun romacs-complete--protect (fun)
  "Protect FUN such that errors are caught.
The stack trace of an error is shown in the *Messages* buffer."
  (ignore-errors
    (handler-bind ((error #'romacs-complete--debug))
      (funcall fun))))

(defun romacs-complete--exhibit ()
  "Exhibit completion UI."
  (romacs-complete--protect
   (lambda ()
     (let ((buffer-undo-list t)) ;; Overlays affect point position and undo list!
       (romacs-complete--update 'interruptible)
       (romacs-complete--prompt-selection)
       (romacs-complete--display-count)
       ;; Romacs: as many rows as the panel has room for, below the
       ;; input as it wraps at the panel's width.
       (romacs--resize-mini-window)
       (let ((romacs-complete-count (romacs-complete--rows)))
         (romacs-complete--display-candidates (romacs-complete--arrange-candidates)))
       (romacs-complete--preview)))))

(defun romacs-complete-refresh (minibuffer)
  "Compute MINIBUFFER's candidates anew and show them, when this UI shows
them: for a table whose candidates change while it is open."
  (when-let* (((buffer-live-p minibuffer))
              ((buffer-local-value 'romacs-complete--count-ov minibuffer))
              (window (get-buffer-window minibuffer t)))
    (with-selected-window window
      (setq romacs-complete--input t)
      (romacs-complete--exhibit))))

(defun romacs-complete--prepare ()
  "Ensure that the state is prepared before running the next command."
  (when-let* ((cmd (and (symbolp this-command) (symbol-name this-command)))
              ((string-prefix-p "romacs-complete-" cmd))
              ((not (and romacs-complete--metadata (string-prefix-p "romacs-complete-directory-" cmd)))))
    (romacs-complete--update)))

(defun romacs-complete--setup ()
  "Setup completion UI."
  (remove-hook 'minibuffer-setup-hook #'romacs-complete--setup)
  ;; Romacs: icomplete, when the user enables it, owns its minibuffers.
  (unless (bound-and-true-p icomplete-mode)
    (dolist (var romacs-complete--locals)
      (set (make-local-variable (car var)) (cdr var)))
    (setq-local romacs-complete--input t
                romacs-complete--file-preview romacs-complete-file-preview
                romacs-complete--count-ov (make-overlay (point-min) (point-min) nil t t))
    ;; Romacs: the prompt's label recedes; the input is what the panel shows.
    (let ((inhibit-read-only t))
      (add-face-text-property (point-min) (minibuffer-prompt-end) 'romacs-complete-prompt))
    (overlay-put romacs-complete--count-ov 'priority 1) ;; For `minibuffer-depth-indicate-mode'
    (use-local-map romacs-complete-map)
    (add-hook 'pre-command-hook #'romacs-complete--prepare nil 'local)
    (add-hook 'post-command-hook #'romacs-complete--exhibit nil 'local)))

(defun romacs-complete--advice (&rest app)
  "Advice for completion function, apply APP."
  (unwind-protect ;; Do not use `minibuffer-setup-hook' for idempotency.
      (dlet ((completion-eager-display nil))
        (add-hook 'minibuffer-setup-hook #'romacs-complete--setup)
        (apply app))
    (remove-hook 'minibuffer-setup-hook #'romacs-complete--setup)))

;;;; Commands

(defun romacs-complete-first ()
  "Go to first candidate, or to the prompt when the first candidate is selected."
  (interactive)
  (romacs-complete--goto (if (> romacs-complete--index 0) 0 -1)))

(defun romacs-complete-last ()
  "Go to last candidate."
  (interactive)
  (romacs-complete--goto (1- romacs-complete--total)))

(defun romacs-complete-scroll-down (&optional n)
  "Go back by N pages."
  (interactive "p")
  (romacs-complete--goto (max 0 (- romacs-complete--index (* (or n 1) (romacs-complete--rows))))))

(defun romacs-complete-scroll-up (&optional n)
  "Go forward by N pages."
  (interactive "p")
  (romacs-complete-scroll-down (- (or n 1))))

(defun romacs-complete-next (&optional n)
  "Go forward N candidates."
  (interactive "p")
  (let ((index (+ romacs-complete--index (or n 1))))
    (romacs-complete--goto
     (cond
      ((not romacs-complete-cycle) index)
      ((= romacs-complete--total 0) -1)
      (romacs-complete--allow-prompt (1- (mod (1+ index) (1+ romacs-complete--total))))
      (t (mod index romacs-complete--total))))))

(defun romacs-complete-previous (&optional n)
  "Go backward N candidates."
  (interactive "p")
  (romacs-complete-next (- (or n 1))))

(defun romacs-complete--match-p (input)
  "Return t if INPUT is a valid match."
  (let ((rm minibuffer--require-match))
    (or (memq rm '(nil confirm-after-completion))
        (equal "" input) ;; Null completion, returns default value
        (if (functionp rm) (funcall rm input) ;; require-match can be a function
          (test-completion input minibuffer-completion-table minibuffer-completion-predicate))
        (if (eq rm 'confirm) (eq (ignore-errors (read-char "Confirm")) 13)
          (minibuffer-message "Match required") nil))))

(defun romacs-complete-exit (&optional arg)
  "Exit minibuffer with current candidate or input if prefix ARG is given."
  (interactive "P")
  (when (and (not arg) (>= romacs-complete--index 0))
    (romacs-complete-insert))
  (when (romacs-complete--match-p (minibuffer-contents-no-properties))
    (exit-minibuffer)))

(defun romacs-complete-next-group (&optional n)
  "Cycle N groups forward.
When the prefix argument is 0, the group order is reset."
  (interactive "p")
  (when (cdr romacs-complete--groups)
    (setq romacs-complete--groups (and (not (eq n 0))
                                       (romacs-complete--cycle romacs-complete--groups
                                                               (let ((len (length romacs-complete--groups)))
                                                                 (- len (mod (- (or n 1)) len)))))
          romacs-complete--lock-groups romacs-complete--groups
          romacs-complete--lock-candidate nil
          romacs-complete--input nil)))

(defun romacs-complete-previous-group (&optional n)
  "Cycle N groups backward.
When the prefix argument is 0, the group order is reset."
  (interactive "p")
  (romacs-complete-next-group (- (or n 1))))

(defun romacs-complete-exit-input ()
  "Exit minibuffer with input."
  (interactive)
  (romacs-complete-exit t))

(defun romacs-complete-save ()
  "Save current candidate to kill ring."
  (interactive)
  (if (or (use-region-p) (not transient-mark-mode))
      (call-interactively #'kill-ring-save)
    (kill-new (substring-no-properties (romacs-complete--candidate)))))

(defun romacs-complete-insert ()
  "Insert current candidate in minibuffer.
It takes the place of the field at point, as the completion table's
boundaries end it; the input after that field stays."
  (interactive)
  (when (> romacs-complete--total 0)
    (let* ((romacs-complete--index (max 0 romacs-complete--index))
           (cand (romacs-complete--candidate))
           (at (max (point) (minibuffer-prompt-end)))
           (before (buffer-substring-no-properties (minibuffer-prompt-end) at))
           (after (buffer-substring-no-properties at (point-max)))
           (end (cdr (completion-boundaries before minibuffer-completion-table
                                            minibuffer-completion-predicate after))))
      (delete-minibuffer-contents)
      (insert cand)
      ;; "~/a/li|/calc" to "~/a/lisp/" keeps "calc", as `completion-basic' does.
      (save-excursion
        (insert (completion--merge-suffix cand (length before) (substring after end)))))))

;;;; Sorting (vertico-sort.el)

(defvar-local romacs-complete-sort--history nil
  "History hash table and corresponding base string.")

(defcustom romacs-complete-sort-history-duplicate 10
  "History position shift for duplicate history elements.
The more often a duplicate element occurs in the history, the earlier it
appears in the completion list.  The shift decays exponentially with
`romacs-complete-sort-history-decay'.  Note that duplicates occur only if
`history-delete-duplicates' is disabled."
  :group 'romacs-complete-faces
  :type 'number)

(defcustom romacs-complete-sort-history-decay 10
  "Exponential decay for the position shift of duplicate elements.
The shift will decay away after `romacs-complete-sort-history-duplicate' times
`romacs-complete-sort-history-decay' history elements."
  :group 'romacs-complete-faces
  :type 'number)

(defun romacs-complete-sort--history ()
  "Recompute history hash table and return it."
  (or (and (equal (car romacs-complete-sort--history) romacs-complete--base) (cdr romacs-complete-sort--history))
      (let* ((base romacs-complete--base)
             (base-len (length base))
             (hist (and (not (eq minibuffer-history-variable t)) ;; Disabled for `t'.
                        (symbol-value minibuffer-history-variable)))
             (ht (make-hash-table :test #'equal :size (length hist)))
             (file-p (and (> base-len 0) ;; Step-wise completion, unlike `project-find-file'
                          (eq minibuffer-history-variable 'file-name-history)))
             (curr-file (when-let* ((win (and file-p (minibuffer-selected-window)))
                                    (file (buffer-file-name (window-buffer win))))
                          (abbreviate-file-name file)))
             (decay (/ -1.0 (* romacs-complete-sort-history-duplicate romacs-complete-sort-history-decay))))
        (cl-loop for elem in hist for idx from 0
                 when (and (not (equal curr-file elem))
                           (or (= base-len 0) (string-prefix-p base elem)))
                 do (let* ((sep (and file-p (string-search "/" elem base-len)))
                           (key (if (= base-len 0) elem (substring elem base-len (and sep (1+ sep)))))
                           (prior (gethash key ht))
                           (rank (cond (prior (- prior (round (* romacs-complete-sort-history-duplicate
                                                                (exp (* decay idx))))))
                                       ((= idx 0) (/ most-negative-fixnum 2))
                                       (t idx))))
                      (puthash key rank ht)))
        (cdr (setq romacs-complete-sort--history (cons base ht))))))

(defun romacs-complete-sort-history-length-alpha (candidates)
  "Sort CANDIDATES by history, length, alpha."
  (let ((hhash (romacs-complete-sort--history)) hcands rest)
    (dolist (cand candidates)
      (if-let* ((idx (gethash cand hhash))) (push (cons idx cand) hcands) (push cand rest)))
    (setq hcands (sort hcands #'car-less-than-car))
    (cl-loop for item on hcands do (setcar item (cdar item)))
    (nconc hcands (minibuffer--sort-by-length-alpha (nreverse rest)))))

(defun romacs-complete-sort-length-alpha (candidates)
  "Sort CANDIDATES by length, alpha."
  (minibuffer--sort-by-length-alpha candidates))

;;;; File names (vertico-directory.el)

(defun romacs-complete-directory-enter (&optional arg)
  "Enter directory or exit completion with current candidate.
Exit with current input if prefix ARG is given."
  (interactive "P")
  ;; Romacs: RET runs this in every minibuffer, and `romacs-complete--prepare'
  ;; leaves directory commands to the state the last key left; keys typed
  ;; faster than candidates compute leave that state behind the input.
  (romacs-complete--update)
  (if-let* (((not arg))
            ((>= romacs-complete--index 0))
            ((eq 'file (romacs-complete--metadata-get 'category)))
            ;; Check romacs-complete--base for stepwise file path completion
            ((not (equal romacs-complete--base "")))
            (cand (romacs-complete--candidate))
            ((or (string-suffix-p "/" cand)
                 (and (romacs-complete--remote-p cand)
                      (string-suffix-p ":" cand))))
            ;; Handle /./ and /../ manually instead of via `expand-file-name'
            ;; and `abbreviate-file-name', such that we don't accidentally
            ;; perform unwanted substitutions in the existing completion.
            ((progn
               (setq cand (string-replace "/./" "/" cand))
               (unless (string-suffix-p "/../../" cand)
                 (setq cand (replace-regexp-in-string "/[^/|:]+/\\.\\./\\'" "/" cand)))
               (not (equal (minibuffer-contents-no-properties) cand)))))
      (progn
        (delete-minibuffer-contents)
        (insert cand))
    (romacs-complete-exit arg)))

(defun romacs-complete-directory-up (&optional n)
  "Delete N names before point."
  (interactive "p")
  (when (and (> (point) (minibuffer-prompt-end))
             (eq 'file (romacs-complete--metadata-get 'category)))
    (let ((path (buffer-substring-no-properties (minibuffer-prompt-end) (point)))
          found)
      (when (string-match-p "\\`~[^/]*/\\'" path)
        (delete-minibuffer-contents)
        (insert (expand-file-name path)))
      (dotimes (_ (or n 1) found)
        (save-excursion
          (let ((end (point)))
            (goto-char (1- end))
            (when (search-backward "/" (minibuffer-prompt-end) t)
              (delete-region (1+ (point)) end)
              (setq found t))))))))

(defun romacs-complete-directory-delete-char (n)
  "Delete N directories or chars before point."
  (interactive "p")
  (unless (and (not (and (use-region-p) delete-active-region (= n 1)))
               (eq (char-before) ?/) (romacs-complete-directory-up n))
    (with-no-warnings (delete-backward-char n))))

(defun romacs-complete-directory-delete-word (n)
  "Delete N directories or words before point."
  (interactive "p")
  (unless (and (eq (char-before) ?/) (romacs-complete-directory-up n))
    (delete-region (prog1 (point) (backward-word n)) (point))))

(defun romacs-complete-directory-tidy ()
  "Tidy shadowed file names, see `rfn-eshadow-overlay'."
  (when (and romacs-complete-mode (eq this-command #'self-insert-command))
    (dolist (ov '(tramp-rfn-eshadow-overlay rfn-eshadow-overlay))
      (when (and (boundp ov)
                 (setq ov (symbol-value ov))
                 (overlay-buffer ov)
                 (= (point) (point-max))
                 (> (point) (overlay-end ov)))
        (delete-region (overlay-start ov) (overlay-end ov))))))

;;;; Minibuffer hooks

(defun romacs-complete--prompt-follow (buffer)
  "Refit BUFFER's visible panel when its prompt geometry changes."
  (let ((frame romacs-complete--layer))
    (when (and romacs-complete-mode (frame-live-p frame))
      (let ((prompt (and (romacs-complete--prompt-only-p buffer) buffer)))
        (when (and (romacs-complete--prompt-record frame prompt t) (frame-visible-p frame))
          (romacs-complete--refit-panel frame 0)
          (when prompt
            (setq romacs-complete--prompt-height
                  (window-pixel-height (minibuffer-window (frame-parent frame))))))))))

(defun romacs-complete--prompt-hooks-off ()
  "Take the prompt width's edit hook out of every minibuffer, as the mode
turns off."
  (romacs-complete--prompt-clear-metrics)
  (dolist (buffer (buffer-list))
    (when (string-prefix-p " *Minibuf-" (buffer-name buffer))
      (with-current-buffer buffer (remove-hook 'after-change-functions #'romacs-complete--prompt-edited t)))))

(defun romacs-complete--prompt-edited (&rest _)
  "`after-change-functions' of a prompt-only minibuffer: its text changed
\(typed, deleted, the prompt replaced), so its widest line may have."
  (romacs-complete--prompt-follow (current-buffer)))

(defun romacs-complete--minibuffer-setup ()
  "Hide the message toasts, as the minibuffer replaces the echo area's
message (minibuf.c `clear_message').  Show the minibuffer's layer for a
minibuffer without candidates, as wide as its prompt asks; a completion
one records no prompt width."
  (romacs-layer-toast-clear)
  (romacs-complete--preview-clear)
  (if (local-variable-p 'romacs-complete--input)
      (romacs-complete--prompt-clear-metrics)
    (let ((frame (romacs-complete--frame)))
      (romacs-complete--prompt-record frame (current-buffer))
      (add-hook 'after-change-functions #'romacs-complete--prompt-edited nil t)
      (let ((buffer (romacs-complete--candidates-buffer)))
        (with-current-buffer buffer (let ((inhibit-read-only t)) (erase-buffer)))
        (romacs-complete--show buffer 0))
      (setq romacs-complete--prompt-height
            (window-pixel-height (minibuffer-window (frame-parent frame)))))))

(defun romacs-complete--minibuffer-exit ()
  "Hide the minibuffer's layer as the outermost minibuffer exits; else
show the enclosing minibuffer's candidates again."
  (romacs-complete--preview-clear)
  (when (frame-live-p romacs-complete--layer)
    (if (<= (minibuffer-depth) 1)
        (progn (romacs-complete--prompt-clear-metrics)
               (romacs-floater-hide-frame romacs-complete--layer :keep-focus t))
      (let* ((depth (1- (minibuffer-depth)))
             (outer (get-buffer (format " *romacs-complete-%d*" depth)))
             (outer-minibuffer (get-buffer (format " *Minibuf-%d*" depth))))
        ;; This hook runs before the outer minibuffer is current again:
        ;; measure the outer one's own buffer, not this one.
        (if (romacs-complete--prompt-only-p outer-minibuffer)
            (romacs-complete--prompt-record romacs-complete--layer outer-minibuffer)
          (romacs-complete--prompt-clear-metrics))
        (when outer
          (romacs-complete--show outer (with-current-buffer outer
                                         (if (= (buffer-size) 0) 0 (count-lines (point-min) (point-max)))))
          (when outer-minibuffer
            (with-current-buffer outer-minibuffer (romacs-complete--preview))))))))

;;;; Messages (Romacs): toasts (romacs-layer.el)

(defvar romacs-echo-area-functions nil
  "Functions the host calls with the echo area's new message, a string,
or nil once the echo area is cleared.")

(defun romacs-complete--message (text)
  "Show TEXT, the echo area's new message, as a toast, unless a function
of `romacs-layer-echo-claim-functions' shows it otherwise, which hides a
toast of the same text.  TEXT nil,
the echo area's clearing, hides the toasts, as GNU's echo area clears;
a clearing that makes way for the message a command left keeps that
message's kind (`romacs-layer-toast-kind')."
  (cond
   ((null text)
    (unless (current-message) (setq romacs-layer--command-error nil))
    (romacs-layer-toast-clear))
   ((equal text ""))
   ((seq-some (lambda (regexp) (string-match-p regexp text)) romacs-layer-toast-ignore)
    (setq romacs-layer--command-error nil))
   ((run-hook-with-args-until-success 'romacs-layer-echo-claim-functions text)
    (setq romacs-layer--command-error nil)
    (romacs-layer-toast-hide-text text))
   (t (romacs-layer-toast text (romacs-layer-toast-kind)))))

;;;; The mode

(defun romacs-complete--command-p (_sym buffer)
  "Return non-nil if `romacs-complete-mode' is active in BUFFER."
  (buffer-local-value 'romacs-complete--input buffer))

;;;###autoload
(define-minor-mode romacs-complete-mode
  "Vertical minibuffer completion, with the minibuffer shown in a layer.
The frame then reserves no minibuffer line: the prompt, the input and
the candidates show in a panel, a child frame over the frame's windows,
placed by `romacs-complete-position', and messages show briefly as toasts in the
frame's top-right corner (`romacs-layer-toast').  Turning it on turns
`fido-mode' and `fido-vertical-mode' off."
  :global t :group 'romacs-complete
  (dolist (fun '(completing-read-default completing-read-multiple))
    (if romacs-complete-mode
        (advice-add fun :around #'romacs-complete--advice)
      (advice-remove fun #'romacs-complete--advice)))
  (cond
   (romacs-complete-mode
    (dolist (mode '(fido-vertical-mode fido-mode icomplete-vertical-mode icomplete-mode))
      (when (and (boundp mode) (symbol-value mode))
        (funcall mode -1)
        (message "romacs-complete-mode turned %s off" mode)))
    (add-hook 'minibuffer-setup-hook #'romacs-complete--minibuffer-setup)
    (add-hook 'minibuffer-exit-hook #'romacs-complete--minibuffer-exit)
    (add-hook 'window-size-change-functions #'romacs-complete--preview-resize)
    (add-hook 'romacs-echo-area-functions #'romacs-complete--message)
    (advice-add 'romacs--cmd-error :before #'romacs-layer--note-command-error)
    (advice-add 'undefined :before #'romacs-layer--note-undefined)
    (add-hook 'rfn-eshadow-update-overlay-hook #'romacs-complete-directory-tidy)
    (add-hook 'after-make-frame-functions #'romacs-complete--host)
    (mapc #'romacs-complete--host (frame-list))
    (romacs-complete--frame))
   (t
    (remove-hook 'after-make-frame-functions #'romacs-complete--host)
    (remove-hook 'minibuffer-setup-hook #'romacs-complete--minibuffer-setup)
    (remove-hook 'minibuffer-exit-hook #'romacs-complete--minibuffer-exit)
    (remove-hook 'window-size-change-functions #'romacs-complete--preview-resize)
    (remove-hook 'romacs-echo-area-functions #'romacs-complete--message)
    (advice-remove 'romacs--cmd-error #'romacs-layer--note-command-error)
    (advice-remove 'undefined #'romacs-layer--note-undefined)
    (remove-hook 'rfn-eshadow-update-overlay-hook #'romacs-complete-directory-tidy)
    (romacs-layer-toast-clear)
    (romacs-complete--preview-clear)
    (romacs-complete--prompt-hooks-off)
    (dolist (frame (frame-list))
      (when (frame-parameter frame 'romacs-complete-host) (delete-frame frame)))
    (setq romacs-complete--layer nil))))

;; Do not show the mode's commands in M-X
(dolist (sym '( romacs-complete-next romacs-complete-next-group romacs-complete-previous
                romacs-complete-previous-group romacs-complete-scroll-down romacs-complete-scroll-up
                romacs-complete-exit romacs-complete-insert romacs-complete-exit-input
                romacs-complete-save romacs-complete-first romacs-complete-last
                romacs-complete-directory-up romacs-complete-directory-enter
                romacs-complete-directory-delete-char romacs-complete-directory-delete-word))
  (put sym 'completion-predicate #'romacs-complete--command-p))

(provide 'romacs-complete)
;;; romacs-complete.el ends here
