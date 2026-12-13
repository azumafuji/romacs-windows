;;; romacs-landing.el --- The *Romacs* logo and editing style picker  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The Romacs mark, its red R and blue crescent, over the wordmark, at the
;; top of the *Romacs* startup screen, drawn in braille cells (renderer in
;; crates/romacs-logo).  Lisp draws a still frame into the buffer
;; (`romacs--logo-frame') and registers it with lisp/ui/romacs-animate.el as
;; a display element in every window of the frame that shows it.  On a GPU
;; the display draws the element as a scene over those cells
;; (render_thread/page_scenes in romacs-display-runtime): braille dots rain
;; into the mark, swell into a lit, extruded R that turns slowly in a warm
;; rim light, a band of light crosses it, and the wordmark rises in as a
;; vector.  Elsewhere the render thread sweeps light across the braille
;; letters.  Either way no Lisp runs per frame.  Where motion is off
;; (`romacs-animation', `romacs-animate-motion-p') it stands still, on a
;; GPU in its posed, lit still frame.  Under the logo the two main
;; editing styles, Enlightened (Emacs) and Evil (Vim), sit side by side;
;; choosing one opens the style picker on it, which also offers Hybrid.
;; The picker changes the ribbons' colour without restarting the motion
;; or switching bindings until the user saves their choice.

;;; Code:

(require 'keymap-popup)
(require 'romacs-animate)
(require 'romacs-ui-faces)
(require 'romacs-key-hint)
(require 'button)
(require 'romacs-editing-style)

(defvar romacs-landing-hook nil
  "Run in *Romacs* once its logo and controls are in place, with point
after them, where further landing content goes.")

(defvar-local romacs-landing--drawn nil
  "The last rendered (COLS ROWS ASPECT ACTIVE-STYLE).")

(defvar-local romacs-landing--epoch 0
  "How many times the logo was restarted; the display restarts its motion
at each.")

(defvar-local romacs-landing--end nil
  "End of the logo and controls, before content added by hooks.")

(defface romacs-landing-emacs '((t :inherit romacs-landing-mark))
  "Light and selection for Emacs editing." :group 'romacs-faces)
(defface romacs-landing-vim '((t :inherit romacs-ui-hue-4))
  "Light and selection for Vim editing." :group 'romacs-faces)
(defface romacs-landing-hybrid '((t :inherit font-lock-keyword-face))
  "Light and selection for hybrid editing." :group 'romacs-faces)
(defface romacs-landing-choice '((t :weight bold :inverse-video t))
  "Highlighted editing style." :group 'romacs-faces)
(defface romacs-landing-experimental '((t :inherit romacs-ui-muted :weight normal))
  "Quiet note for experimental editing styles." :group 'romacs-faces)

(defconst romacs-landing--styles
  '((emacs "Emacs" romacs-landing-emacs)
    (vim "Vim" romacs-landing-vim)
    (hybrid "Hybrid" romacs-landing-hybrid))
  "Style, compact label and ribbon face in preview order.")

(defvar-local romacs-landing--showing-keys nil)
(defvar-local romacs-landing--preview nil)
(defvar-local romacs-landing--home-map nil)

(defun romacs-landing--style ()
  (assq (or romacs-landing--preview romacs-editing-style) romacs-landing--styles))

(defun romacs-landing--label (style short)
  "Return STYLE's display name, using the compact label when SHORT."
  (if short (cadr style) (car (rassq (car style) romacs-editing-style-names))))

(defun romacs-landing--describe (value width)
  "Describe editing style VALUE with a live key hint that fits WIDTH."
  (let* ((text
          (pcase value
            ('emacs (romacs-key-hint "\\[execute-extended-command] runs any command"))
            ('vim
             (if-let* ((key (where-is-internal 'romacs-evil-leader (list romacs-evil-prefix-map) t))
                       (hint (propertize (romacs-key-hint-description key) 'face 'help-key-binding))
                       (full (concat "In files, " hint " opens the leader menu in Normal state")))
                 (if (<= (string-width full) width) full (concat hint " leader in files"))
               "Vim modes and motions"))
            (_ (if (< width 40) "Vim + Emacs insert keys" "Vim motions, Emacs keys while inserting"))))
         (line (copy-sequence text)))
    (add-face-text-property 0 (length line) 'romacs-landing-word t line)
    line))

(defun romacs-landing--center (text width)
  (let ((line (truncate-string-to-width text width nil nil "…")))
    (concat (make-string (max 0 (/ (- width (string-width line)) 2)) ?\s) line)))

(defvar-keymap romacs-landing--button-map
  :doc "Pointer actions only.  The picker owns keyboard navigation and save."
  "<mouse-2>" #'push-button
  "<follow-link>" 'mouse-face
  "<touchscreen-down>" #'push-button)

(defun romacs-landing--action (command label face &optional suffix)
  (let ((hint (concat (romacs-key-hints (list (cons command label)) face) suffix)))
    (add-face-text-property 0 (length hint) 'default t hint)
    (make-text-button hint nil 'action (lambda (_) (call-interactively command))
                      'keymap romacs-landing--button-map 'follow-link t 'help-echo label)))

(defun romacs-landing--tab (style compact selected)
  "STYLE as a button that previews it, highlighted if SELECTED, its name
short if COMPACT.  On home, mark the active style with a dot."
  (let* ((active (and (not romacs-landing--preview) (eq (car style) romacs-editing-style)))
         (pad (if compact " " "  "))
         (label (concat pad (when active "● ") (romacs-landing--label style compact) pad)))
    (make-text-button
     (propertize label 'face (if selected (list 'romacs-landing-choice (nth 2 style))
                               'romacs-landing-word))
     nil 'action (lambda (_) (romacs-landing--select (car style)))
     'keymap romacs-landing--button-map 'follow-link t
     'help-echo (concat "Preview " (romacs-landing--label style nil)))))

(defun romacs-landing--tabs (styles selected width)
  "Return the rows for STYLES with SELECTED highlighted within WIDTH.
Use one shared caption when Hybrid is present or the window is narrow."
  (let* ((hybrid (assq 'hybrid styles))
         (row (seq-find (lambda (line) (<= (string-width line) width))
                        (mapcar (lambda (compact)
                                  (mapconcat (lambda (style)
                                               (romacs-landing--tab style compact (eq style selected)))
                                             styles (if compact " " "  ")))
                                '(nil t))))
         (inline (when (and row (not hybrid) (>= width 48))
                   (concat (if (eq (car selected) 'vim) row (string-trim-right row))
                           (propertize " · Experimental" 'face 'romacs-landing-experimental)))))
    (if (and inline (<= (string-width inline) width))
        (list inline)
      (list (or row (romacs-landing--tab selected t t))
            (propertize (concat (cond ((not hybrid) "Vim")
                                      ((< width 29) "Vim/Hybrid") (t "Vim and Hybrid"))
                                " · Experimental")
                        'face 'romacs-landing-experimental)))))

(defun romacs-landing--home (width)
  (let* ((active (assq romacs-editing-style romacs-landing--styles))
         (shown (seq-filter (lambda (style) (or (not (eq (car style) 'hybrid)) (eq style active)))
                            romacs-landing--styles))
         (title (if (< width 32) "Style" "Editing style")))
    (list (romacs-landing--action 'romacs-landing-edit-style title 'romacs-landing-word)
          ""
          (romacs-landing--tabs shown active width)
          ""
          (romacs-landing--describe romacs-editing-style width)
          ""
          (romacs-key-hints
           `((romacs-mode-menu . "show keys") (romacs-startup-screen-close . "close")
             (help-with-tutorial . "tutorial")
             (romacs-landing-pause . ,(romacs-key-hint-label 'romacs-landing-pause))
             (romacs-landing-restart . "restart"))
           'default width "   "))))

(defun romacs-landing--picker (width)
  (let* ((style (romacs-landing--style))
         (choices (romacs-landing--tabs romacs-landing--styles style width))
         (apply-style (romacs-landing--action 'romacs-landing-apply "save" 'romacs-landing-word))
         (cancel (romacs-landing--action 'romacs-landing-cancel "cancel" 'default))
         (actions (concat apply-style (if (< width 36) " " "   ") cancel))
         (cycle (romacs-key-hints '((romacs-landing-next . "next")) 'default))
         (row (concat cycle "   " actions))
         (room (- width (string-width row)))
         (help (romacs-key-hints '((romacs-mode-menu . "show keys")) 'default (max 0 (- room 3)))))
    (list (propertize (concat (when (>= width 36) "Editing style   ")
                              "● " (romacs-landing--label
                                    (assq romacs-editing-style romacs-landing--styles) t)
                              " active")
                      'face 'romacs-landing-word)
          ""
          choices
          ""
          (romacs-landing--describe (car style) width)
          (if (< room 0) cycle "")
          (cond ((< room 0) actions)
                ((string-empty-p help) row)
                (t (concat help "   " row))))))

(defun romacs-landing--controls (width height)
  (let* ((lines (if romacs-landing--preview
                    (romacs-landing--picker width)
                  (romacs-landing--home width)))
         (rows (flatten-tree lines))
         (body (if (< height 16) (delete "" rows) rows)))
    (mapconcat (lambda (line) (romacs-landing--center line width)) body "\n")))

(defvar-keymap romacs-landing-style-map
  :doc "Preview an editing style in the landing screen."
  "<left>" #'romacs-landing-previous
  "<up>" #'romacs-landing-previous
  "<backtab>" #'romacs-landing-previous
  "p" #'romacs-landing-previous
  "<right>" #'romacs-landing-next
  "<down>" #'romacs-landing-next
  "TAB" #'romacs-landing-next
  "n" #'romacs-landing-next
  "RET" #'romacs-landing-apply
  "<escape>" #'romacs-landing-cancel
  "q" #'romacs-landing-cancel
  "C-g" #'romacs-landing-cancel)

(put 'romacs-landing-next ':advertised-binding "\t")
(put 'romacs-landing-cancel ':advertised-binding "q")

(defun romacs-landing--select (style)
  (unless romacs-landing--home-map (user-error "Open the Romacs landing screen first"))
  (unless (and style romacs-landing--preview)
    (use-local-map (if style
                       (make-composed-keymap romacs-landing-style-map romacs-landing--home-map)
                     romacs-landing--home-map)))
  (setq romacs-landing--preview style)
  (romacs-animate-redraw 'romacs-landing))

(defun romacs-landing-edit-style ()
  "Preview editing styles without changing the active bindings."
  (interactive)
  (romacs-landing--select romacs-editing-style))

(defun romacs-landing--step (delta)
  (let* ((styles romacs-landing--styles)
         (index (cl-position (romacs-landing--style) styles)))
    (romacs-landing--select (car (nth (mod (+ index delta) (length styles)) styles)))))

(defun romacs-landing-next ()
  "Preview the next editing style."
  (interactive)
  (romacs-landing--step 1))

(defun romacs-landing-previous ()
  "Preview the preceding editing style."
  (interactive)
  (romacs-landing--step -1))

(defun romacs-landing-cancel ()
  "Return to the landing screen without applying the preview."
  (interactive)
  (romacs-landing--select nil))

(defun romacs-landing-apply ()
  "Use the previewed style now and remember it for future sessions."
  (interactive)
  (romacs-save-editing-style romacs-landing--preview)
  (romacs-landing--select nil))

(defun romacs-landing--replace (text)
  "Make TEXT the logo's, keeping point and the window's start where they
were relative to the text after it."
  (let* ((inhibit-read-only t)
         (inhibit-modification-hooks t)
         (window (get-buffer-window (current-buffer) (selected-frame)))
         (end (marker-position romacs-landing--end))
         (delta (- (length text) (- end (point-min))))
         (point (point))
         (start (and window (window-start window))))
    (save-excursion
      (goto-char (point-min))
      (delete-region (point-min) end)
      (insert text)
      (set-marker romacs-landing--end (point)))
    (goto-char (if (> point end) (+ point delta) (point-min)))
    (when (and start (> start end))
      (set-window-start window (+ start delta) t))
    (set-buffer-modified-p nil)))

(defun romacs-landing--frame (_dt)
  "Draw the logo's still frame, sized to fit every window of the selected
frame that shows it (romacs-animate)."
  (let ((windows (get-buffer-window-list (current-buffer) 'nomini (selected-frame))))
    (when windows
      (let* ((cols (max 1 (min 400 (1- (apply #'min (mapcar #'window-body-width windows))))))
             (height (floor (apply #'min (mapcar (lambda (w) (window-body-height w t)) windows))
                            (default-line-height)))
             (controls (unless romacs-landing--showing-keys
                         (romacs-landing--controls cols height)))
             ;; Leave room for the larger picker even when closed.  On tall
             ;; frames reserve a little more for leading and font scaling.
             (reserve (if (< height 16) 6 (+ 9 (/ height 24))))
             ;; Narrow menus stack their two groups in one column.
             (menu (if romacs-landing--showing-keys (if (< cols 48) 14 10) 0))
             (rows (max 1 (min 200 (- height (max menu reserve)))))
             (aspect (max 0.05 (min 2.0 (/ (float (frame-char-width)) (frame-char-height))))))
        (setq romacs-landing--drawn (list cols rows aspect romacs-editing-style))
        (romacs-landing--replace
         (concat (romacs--logo-frame cols rows aspect)
                 (if (< height 16) "\n" "\n\n") controls))))))

(defun romacs-landing--open-keys ()
  "Leave the space below the logo clear for the floating menu."
  (setq romacs-landing--showing-keys t)
  (romacs-animate-redraw 'romacs-landing))

(defun romacs-landing--close-keys ()
  "Restore the landing controls after the keys menu closes."
  (setq romacs-landing--showing-keys nil)
  (romacs-animate-redraw 'romacs-landing))

(defun romacs-landing--refresh-style ()
  "Reflect changes made outside the picker, including via the command menu."
  (when (and romacs-landing--drawn
             (not (eq (nth 3 romacs-landing--drawn) romacs-editing-style)))
    (romacs-animate-redraw 'romacs-landing)))

(defun romacs-landing--element (_window)
  "What the display draws in a window that shows the landing
\(romacs-animate): the still frame's block, which starts the buffer, and
the logo's motion.  The display places it wherever the window scrolls."
  (when romacs-landing--drawn
    (list :start (point-min)
          :cols (nth 0 romacs-landing--drawn) :rows (nth 1 romacs-landing--drawn)
          :kind (list 'logo (nth 2 romacs-landing--drawn) romacs-landing--epoch
                      (nth 2 (romacs-landing--style))))))

(defun romacs-landing-pause ()
  "Stop or restart the logo's motion."
  (interactive)
  (if (romacs-animate-paused-p 'romacs-landing)
      (romacs-animate-resume 'romacs-landing)
    (romacs-animate-pause 'romacs-landing))
  (romacs-animate-redraw 'romacs-landing))

(defun romacs-landing-restart ()
  "Start the logo's motion over."
  (interactive)
  (setq romacs-landing--epoch (1+ romacs-landing--epoch))
  (romacs-animate-resume 'romacs-landing)
  (romacs-animate-redraw 'romacs-landing))

(defvar romacs-landing-map
  (let ((map (make-sparse-keymap)))
    (define-key map " " #'romacs-landing-pause)
    (define-key map "r" #'romacs-landing-restart)
    (define-key map "e" #'romacs-landing-edit-style)
    (define-key map "t" #'help-with-tutorial)
    map)
  "The logo's keys in *Romacs*, over the startup screen's.")

(keymap-popup-annotate romacs-landing-style-map
  :description (lambda ()
                 (let ((style (romacs-landing--style)))
                   (if (eq (car style) romacs-editing-style)
                       (concat "Style · " (cadr style))
                     (concat (cadr (assq romacs-editing-style romacs-landing--styles))
                             " → " (cadr style)))))
  :persistent nil
  :exit-key "C-g"
  :group "Preview"
  romacs-landing-next "Next style"
  romacs-landing-previous "Previous style"
  :group "Choice"
  romacs-landing-apply "Save style"
  romacs-landing-cancel "Cancel")

(defun romacs-landing--home-keymap (parent)
  "Describe the landing commands together with the startup keys in PARENT."
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map (make-composed-keymap romacs-landing-map parent))
    (keymap-popup-annotate map
      :description (lambda () (concat "Romacs · " (cadr (romacs-landing--style))))
      :exit-key "C-g"
      :persistent nil
      :group ("Welcome" :if (lambda () (not romacs-landing--preview)))
      romacs-landing-edit-style "Editing style"
      help-with-tutorial "Tutorial"
      romacs-startup-screen-close "Close"
      :group ("Animation" :if (lambda () (not romacs-landing--preview)))
      romacs-landing-pause (lambda () (if (romacs-animate-paused-p 'romacs-landing)
                                         "Resume" "Pause"))
      romacs-landing-restart "Restart")
    map))

(defun romacs-landing--command-p (_symbol buffer)
  "Whether BUFFER shows the logo these commands act on."
  (buffer-local-value 'romacs-landing--end buffer))

(dolist (command '(romacs-landing-pause romacs-landing-restart romacs-landing-edit-style))
  (put command 'completion-predicate #'romacs-landing--command-p))

(dolist (command '(romacs-landing-next romacs-landing-previous romacs-landing-apply romacs-landing-cancel))
  (put command 'completion-predicate (lambda (_ buffer) (buffer-local-value 'romacs-landing--preview buffer))))

(defun romacs-landing ()
  "Put the logo and its controls at the top of the current buffer, the
startup screen, whose keymap becomes the parent of `romacs-landing-map';
then run `romacs-landing-hook'."
  (buffer-disable-undo)
  (setq romacs-landing--home-map (romacs-landing--home-keymap (current-local-map)))
  (use-local-map romacs-landing--home-map)
  (let ((inhibit-read-only t))
    (goto-char (point-min))
    (setq romacs-landing--end (copy-marker (point)))
    (insert "\n\n")
    (set-buffer-modified-p nil))
  (setq cursor-type nil)
  (add-hook 'keymap-popup-open-hook #'romacs-landing--open-keys 90 t)
  (add-hook 'keymap-popup-exit-hook #'romacs-landing--close-keys nil t)
  (add-hook 'post-command-hook #'romacs-landing--refresh-style nil t)
  (romacs-animate-start 'romacs-landing (current-buffer) 25 #'romacs-landing--frame
                        #'romacs-landing--element)
  (run-hooks 'romacs-landing-hook))

(declare-function romacs-gui-loadup-startup-buffer "romacs-gui-command-line")
(declare-function romacs-gui-loadup-startup-screen "romacs-gui-command-line")

(defun romacs-landing-show (&optional concise)
  "Show the *Romacs* landing: in another window if CONCISE, else in the
selected one (`romacs-gui-loadup-startup-screen').  Reuse the buffer, or
build it again as startup does: q kills it."
  (interactive)
  (romacs-gui-loadup-startup-screen (romacs-gui-loadup-startup-buffer "*Romacs*") concise))

(defun romacs-landing--empty-session-p ()
  "Whether the session holds nothing yet: only what startup leaves.
Hidden buffers, *Messages*, the landing and an untouched *scratch*."
  (seq-every-p (lambda (buffer)
                 (let ((name (buffer-name buffer)))
                   (or (string-prefix-p " " name)
                       (member name '("*Messages*" "*Romacs*"))
                       (and (equal name "*scratch*") (not (buffer-modified-p buffer))))))
               (buffer-list)))

(defun romacs-landing-new-client ()
  "Show the landing to a client with nothing to visit, on an empty session.
Where startup would: not with `initial-buffer-choice' or
`inhibit-startup-screen' set; and not over a prompt or a search under way."
  (when (and (not initial-buffer-choice) (not inhibit-startup-screen)
             (not isearch-mode) (not (active-minibuffer-window))
             (romacs-landing--empty-session-p))
    (romacs-landing-show)))

(provide 'romacs-landing)
;;; romacs-landing.el ends here
