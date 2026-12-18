;;; romacs-landing.el --- The *Romacs* logo and workspace launcher  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The Romacs mark, its red R and blue crescent, over the wordmark, at the
;; top of the *Romacs* startup screen, drawn in braille cells (renderer in
;; crates/romacs-logo).  Lisp draws a still frame into the buffer
;; (`romacs--logo-frame') and registers it with lisp/romacs/ui/romacs-animate.el as
;; a display element in every window of the frame that shows it.  On a GPU
;; the display draws the element as a scene over those cells
;; (render_thread/page_scenes in romacs-display-runtime): sparks spiral
;; into the R, the crescent sends a wave through the ribbons and the
;; letters rise in succession.  The mark tilts toward the pointer.
;; Elsewhere braille dots spiral into place and a ring lights the
;; letters.  Either way no Lisp runs per frame.  Where motion is off
;; (`romacs-animation', `romacs-animate-motion-p') it stands still, on a
;; GPU in its posed, lit still frame.  The launcher's buttons and the floating
;; keys menu run the same commands. Style choices apply immediately.

;;; Code:

(require 'keymap-popup)
(require 'romacs-animate)
(require 'romacs-ui-motion)
(require 'romacs-key-hint)
(require 'button)
(require 'romacs-editing-style)

(declare-function romacs-agent-start "romacs-agent-session" (cwd &optional prompt title provider options known))
(declare-function evil-local-mode "evil-core" (&optional arg))
(defvar evil-buffer-regexps)
(defvar romacs-pane-header)
(defvar romacs-floater-show-functions)
(defvar romacs-floater-hide-functions)

(defvar romacs-landing-hook nil
  "Run in *Romacs* once its logo and controls are in place, with point
after them, where further landing content goes.")

(defvar-local romacs-landing--drawn nil
  "The last rendered (COLS ROWS ASPECT ACTIVE-STYLE START WINDOWS).")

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
(defface romacs-landing-choice '((t :weight bold))
  "Active editing style in the launcher." :group 'romacs-faces)
(defface romacs-landing-experimental '((t :inherit romacs-ui-muted :weight normal))
  "Status of the modal editing styles." :group 'romacs-faces)

(defface romacs-landing-key '((t :inherit (keymap-popup-key help-key-binding)))
  "Keys in the welcome launcher." :group 'romacs-faces)

(defconst romacs-landing--styles
  '((emacs "Emacs" romacs-landing-emacs romacs-landing-use-emacs)
    (vim "Vim" romacs-landing-vim romacs-landing-use-vim)
    (hybrid "Hybrid" romacs-landing-hybrid romacs-landing-use-hybrid))
  "Style, compact label, ribbon face and command.")

(defvar-local romacs-landing--showing-keys nil)
(defvar-local romacs-landing--parent nil)
(defvar-local romacs-landing--key-generation nil)

(defun romacs-landing--style ()
  (assq romacs-editing-style romacs-landing--styles))

(defun romacs-landing--pad (text width &optional face)
  (let ((line (truncate-string-to-width text width nil ?\s)))
    (when face (add-face-text-property 0 (length line) face t line))
    line))

(defun romacs-landing--invoke (command)
  "Run COMMAND in the pane where its button was activated."
  (let ((window (and (mouse-event-p last-command-event)
                     (posn-window (event-start last-command-event)))))
    (cond ((and (window-live-p window) (eq (window-buffer window) (current-buffer)))
           (select-window window))
          ((not (eq (window-buffer) (current-buffer)))
           (select-window (get-buffer-window (current-buffer))))))
  (call-interactively (or (command-remapping command) command)))

(defun romacs-landing--button (command label)
  "Make LABEL invoke COMMAND immediately, preserving its key hint."
  (add-face-text-property 0 (length label) 'romacs-landing-word t label)
  (make-text-button label nil 'follow-link t 'mouse-face 'highlight
                    'romacs-landing-command command
                    'action (lambda (_) (romacs-landing--invoke command))))

(defun romacs-landing--entry (command label width &optional active)
  "A key and LABEL, highlighting the ACTIVE choice."
  (let* ((key (romacs-key-hint-key command))
         (cap (if key (propertize (romacs-key-hint-description key) 'face 'romacs-landing-key) ""))
         (text (concat "  " cap (if active
                                   (propertize " • " 'face (nth 2 (romacs-landing--style)))
                                 "   ")
                       label))
         (line (romacs-landing--pad text width 'romacs-layer-glass)))
    (when active (put-text-property 0 (length line) 'romacs-landing-active t line))
    (romacs-landing--button command line)))

(defun romacs-landing--option (style width)
  (pcase-let* ((`(,value ,short ,face ,command) style)
               (active (eq value romacs-editing-style))
               (name (if (< width 37) short (car (rassq value romacs-editing-style-names))))
               (text (if active
                         (propertize name 'face (list 'romacs-landing-choice face))
                       (propertize name 'face 'romacs-landing-word)))
               (label (if (or (eq value 'emacs) (< width 31)) text
                        (concat (romacs-landing--pad text (- width 20))
                                (propertize "Experimental" 'face 'romacs-landing-experimental)))))
    (romacs-landing--entry command label width active)))

(defun romacs-landing--section (icon title width entries &optional accent)
  (let* ((face (or accent 'romacs-ui-rule-accent))
         (glyph (romacs-icon icon face))
         (heading (concat "  " (when glyph (concat glyph "  "))
                          (propertize title 'face 'romacs-ui-section-heading))))
    (append (list (romacs-landing--pad heading width)
                  (romacs-ui-rule :width width :face face))
            entries)))

(defun romacs-landing--workspace (width)
  (romacs-landing--section
   'worktree "Workspace" width
   (list (romacs-landing--entry 'find-file "Open file" width)
         (romacs-landing--entry 'project-switch-project "Open project" width)
         (romacs-landing--entry 'romacs-agent-start "Start agent" width))))

(defun romacs-landing--editing (width)
  (romacs-landing--section
   'keyboard "Editing style" width
   (mapcar (lambda (s) (romacs-landing--option s width)) romacs-landing--styles)
   (nth 2 (romacs-landing--style))))

(defun romacs-landing--hint (command label)
  "Prefer the active global menu shortcut to a sequence under the leader."
  (let ((key (and (eq command 'romacs-mode-menu)
                  (seq-find (lambda (k) (eq (key-binding k) command))
                            (where-is-internal command (current-global-map))))))
    (when-let* ((binding (or key (romacs-key-hint-key command))))
      (let ((hint (concat (propertize (romacs-key-hint-description binding) 'face 'romacs-landing-key)
                          " " (propertize label 'face 'romacs-ui-muted))))
        (if (eq command 'romacs-evil-leader) hint
          (romacs-landing--button command hint))))))

(defun romacs-landing--footer (width)
  (let ((specs (list '(romacs-mode-menu "all keys") '(romacs-startup-screen-close "close")
                     (if (eq romacs-editing-style 'emacs)
                         (list 'romacs-landing-pause (romacs-key-hint-label 'romacs-landing-pause))
                       '(romacs-evil-leader "leader"))
                     '(help-with-tutorial "tutorial")))
        (line ""))
    (pcase-dolist (`(,command ,label) specs)
      (when-let* ((hint (romacs-landing--hint command label)))
        (let ((next (concat line (unless (string-empty-p line) "    ") hint)))
          (when (<= (string-width next) width)
            (setq line next)))))
    line))

(defun romacs-landing--controls (cols height)
  "Render the launcher's two sections, stacked in a narrow pane."
  (let* ((wide (>= cols 55))
         (width (min cols (if wide 72 40)))
         (right (if wide (min 40 (- width 23)) width))
         (styles (romacs-landing--editing right))
         (lines (cond (wide
                       (cl-mapcar (lambda (a b) (concat a "   " b))
                                  (romacs-landing--workspace (- width right 3)) styles))
                      ((< height 19) styles)
                      (t (append (romacs-landing--workspace width) (list "") styles))))
         (tail (romacs-landing--footer cols)))
    (mapconcat (lambda (line)
                 (concat (make-string (max 0 (/ (- cols (string-width line)) 2)) ?\s) line))
               (append lines (when (< width 31)
                               (list (propertize "Vim/Hybrid · Experimental"
                                                 'face 'romacs-landing-experimental)))
                       (when (>= height 21) (list ""))
                       (list tail))
               "\n")))

(defun romacs-landing--focus (windows)
  "Remember the button focused in each of WINDOWS before replacing the launcher."
  (cl-loop for window in windows
           for command = (get-text-property (window-point window) 'romacs-landing-command)
           when command collect (cons window command)))

(defun romacs-landing--restore-focus (focus)
  (pcase-dolist (`(,window . ,command) focus)
    (when-let* ((pos (text-property-any (point-min) romacs-landing--end
                                        'romacs-landing-command command)))
      (set-window-point window pos))))

(defun romacs-landing--replace (text windows)
  "Make TEXT the logo's, keeping point and the window's start where they
were relative to the text after it."
  (let* ((inhibit-read-only t)
         (inhibit-modification-hooks t)
         (window (get-buffer-window (current-buffer) (selected-frame)))
         (end (marker-position romacs-landing--end))
         (delta (- (length text) (- end (point-min))))
         (point (point))
         (focus (romacs-landing--focus windows))
         (start (and window (window-start window))))
    (save-excursion
      (goto-char (point-min))
      (delete-region (point-min) end)
      (insert text)
      (set-marker romacs-landing--end (point)))
    (goto-char (if (> point end) (+ point delta) (point-min)))
    (romacs-landing--restore-focus focus)
    (when (and start (> start end))
      (set-window-start window (+ start delta) t))
    (set-buffer-modified-p nil)))

(defun romacs-landing--logo-rows (budget windows)
  "Keep the mark above the floating menu in each of WINDOWS."
  (let ((limit (min 31 budget)))
    (when (and romacs-landing--showing-keys (frame-live-p romacs-landing--showing-keys))
      (let ((top (cdr (frame-position romacs-landing--showing-keys))))
        (dolist (window windows)
          (let ((space (- top (nth 1 (window-pixel-edges window)))))
            (setq limit (min limit (1- (/ space (default-line-height)))))))))
    (max 1 limit)))

(defun romacs-landing--layout (height controls windows)
  "Return (TOP ROWS) to centre the mark and CONTROLS in HEIGHT lines."
  (let* ((body (+ 2 (cl-count ?\n controls)))
         (budget (- height body))
         (margin (cond ((< height 21) 0) ((< height 32) 1) (t 3)))
         (rows (romacs-landing--logo-rows (- budget margin) windows))
         (top (max 0 (/ (- budget rows) 2))))
    (list (if romacs-landing--showing-keys 0 top) rows)))

(defun romacs-landing--margin (top)
  "Give each of TOP rows a blank braille glyph.
The renderer measures the animation offset from the first text glyph."
  (apply #'concat (make-list top "⠀\n")))

(defun romacs-landing--panes ()
  "Return the visible top-level panes that share this launcher."
  (seq-remove (lambda (w) (frame-parent (window-frame w)))
              (get-buffer-window-list (current-buffer) 'nomini 'visible)))

(defvar-local romacs-landing--margins nil
  "Entries (WINDOW ORIGINAL APPLIED EDGES) for panes padded by this launcher.")

(defun romacs-landing--inherited-margin (window left)
  "Find the padded pane split to create WINDOW with left margin LEFT."
  (when (and (> left 0) (not (memq window (nth 5 romacs-landing--drawn))))
    (pcase-let ((`(,x ,y ,right ,bottom) (window-pixel-edges window)))
      (cl-loop for entry in romacs-landing--margins
               for (source _ applied (x0 y0 x1 y1)) = entry
               when (and (= applied left) (window-live-p source)
                         (eq (window-frame source) (window-frame window))
                         (<= x0 x right x1) (<= y0 y bottom y1))
               return entry))))

(defun romacs-landing--pane (window)
  "Return WINDOW, its unpadded width and its original left margin.
An externally changed margin becomes the new baseline."
  (let* ((left (or (car (window-margins window)) 0))
         (saved (or (assq window romacs-landing--margins)
                    (romacs-landing--inherited-margin window left)))
         (base (if (eql left (nth 2 saved)) (cadr saved) left)))
    (list window (+ (window-body-width window) (- left base)) base)))

(defun romacs-landing--centre (windows)
  "Centre the shared launcher in WINDOWS and return its column count."
  (let* ((panes (mapcar #'romacs-landing--pane windows))
         (width (min 401 (apply #'min (mapcar #'cadr panes)))))
    (setq romacs-landing--margins
          (seq-filter (lambda (entry)
                        (let ((w (car entry)))
                          (and (not (memq w windows)) (window-live-p w)
                               (eq (window-buffer w) (current-buffer)))))
                      romacs-landing--margins))
    (pcase-dolist (`(,window ,available ,base) panes)
      (let ((margins (window-margins window))
            (left (+ base (/ (- available width) 2))))
        (unless (= left (or (car margins) 0))
          (set-window-margins window left (cdr margins)))
        (when (> left base)
          (push (list window base left (window-pixel-edges window))
                romacs-landing--margins))))
    (max 1 (1- width))))

(defun romacs-landing--frame (_dt)
  "Draw the still frame to fit every pane displaying the launcher."
  (unless (eq (nth 3 romacs-landing--drawn) romacs-editing-style)
    (romacs-landing--bind-style))
  (let ((windows (romacs-landing--panes)))
    (when windows
      (let* ((cols (romacs-landing--centre windows))
             (height (floor (apply #'min (mapcar (lambda (w) (window-body-height w t)) windows))
                            (default-line-height)))
             (controls (romacs-landing--controls cols height))
             (layout (romacs-landing--layout height controls windows))
             (margin (romacs-landing--margin (car layout)))
             (rows (cadr layout))
             (aspect (max 0.05 (min 2.0 (/ (float (frame-char-width)) (frame-char-height))))))
        (setq romacs-landing--key-generation (romacs-key-hint-generation)
              romacs-landing--drawn (list cols rows aspect romacs-editing-style
                                           (+ (point-min) (length margin)) windows))
        (romacs-landing--replace
         (concat margin (romacs--logo-frame cols rows aspect) "\n\n"
                 (unless romacs-landing--showing-keys controls)) windows)))))

(defun romacs-landing--open-keys (frame _)
  "Leave the space below the logo clear under a floating keys menu."
  (when (eq (frame-parameter frame 'romacs-popup-kind) 'panel)
    (when-let* ((owner (romacs-animate-buffer 'romacs-landing)))
      (when (eq (window-buffer (selected-window)) owner)
        (with-current-buffer owner
          (setq romacs-landing--showing-keys frame)
          (romacs-animate-redraw 'romacs-landing))))))

(defun romacs-landing--close-keys (frame &optional _)
  "Restore the landing controls when their panel is hidden or deleted."
  (when-let* ((owner (romacs-animate-buffer 'romacs-landing)))
    (with-current-buffer owner
      (when (eq romacs-landing--showing-keys frame)
        (setq romacs-landing--showing-keys nil)
        (romacs-animate-redraw 'romacs-landing)))))

(defun romacs-landing--cleanup ()
  (remove-hook 'post-command-hook #'romacs-landing--refresh-style)
  (remove-hook 'romacs-floater-show-functions #'romacs-landing--open-keys)
  (remove-hook 'romacs-floater-hide-functions #'romacs-landing--close-keys)
  (remove-hook 'after-delete-frame-functions #'romacs-landing--close-keys))

(defun romacs-landing--refresh-style (&rest _)
  "Refresh the launcher when its visible panes, style or shortcuts change."
  (when-let* ((owner (romacs-animate-buffer 'romacs-landing)))
    (with-current-buffer owner
      (when-let* ((drawn romacs-landing--drawn)
                  (panes (romacs-landing--panes)))
        (when (or (not (eq (nth 3 drawn) romacs-editing-style))
                  (not (eql romacs-landing--key-generation (romacs-key-hint-generation)))
                  (not (= (length panes) (length (nth 5 drawn))))
                  (not (cl-subsetp panes (nth 5 drawn) :test #'eq)))
          (with-selected-window (car panes)
            (romacs-animate-redraw 'romacs-landing)))))))

(defun romacs-landing--element (_window)
  "What the display draws in a window that shows the landing
\(romacs-animate): the still frame's block below the top margin, and
the logo's motion.  The display places it wherever the window scrolls."
  (when romacs-landing--drawn
    (list :start (nth 4 romacs-landing--drawn)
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

(defun romacs-landing--choose (value)
  (romacs-save-editing-style value)
  (romacs-landing--refresh-style)
  (when (and (romacs-animate-motion-p) (not (romacs-animate-paused-p 'romacs-landing)))
    (when-let* ((hit (text-property-any (point-min) romacs-landing--end 'romacs-landing-active t)))
      (romacs-ui-flash hit (next-single-property-change hit 'romacs-landing-active nil
                                                       (marker-position romacs-landing--end))
                       :face (nth 2 (romacs-landing--style)) :duration-ms 360))))

(defun romacs-landing-use-emacs ()
  "Switch to Emacs bindings now and remember them."
  (interactive)
  (romacs-landing--choose 'emacs))

(defun romacs-landing-use-vim ()
  "Switch to Evil's Vim bindings now and remember them."
  (interactive)
  (romacs-landing--choose 'vim))

(defun romacs-landing-use-hybrid ()
  "Use Vim navigation with Emacs insert bindings now and remember it."
  (interactive)
  (romacs-landing--choose 'hybrid))

(defvar-keymap romacs-landing-map
  :doc "Welcome commands in *Romacs*."
  "SPC" #'romacs-landing-pause
  "r" #'romacs-landing-restart
  "t" #'help-with-tutorial
  "f" #'find-file
  "o" #'project-switch-project
  "a" #'romacs-agent-start
  "E" #'romacs-landing-use-emacs
  "V" #'romacs-landing-use-vim
  "H" #'romacs-landing-use-hybrid)

(defvar-keymap romacs-landing-modal-map
  :doc "Keep the workspace leader available while the landing screen has focus."
  :parent romacs-evil-prefix-map
  "p" #'romacs-landing-pause)

(defun romacs-landing--bind-style ()
  "Keep local overrides while changing the landing screen's Space binding."
  (set-keymap-parent (current-local-map)
                     (make-composed-keymap
                      (if (eq romacs-editing-style 'emacs) romacs-landing-map
                        (list romacs-landing-modal-map romacs-landing-map))
                      romacs-landing--parent)))

(defun romacs-landing--home-keymap ()
  (let ((map (make-sparse-keymap)))
    (keymap-popup-annotate map
      :description (lambda () (concat "Romacs · " (cadr (romacs-landing--style))))
      :exit-key "C-g" :persistent nil
      :group "Workspace"
      find-file "Open file"
      project-switch-project "Open project"
      romacs-agent-start "Start agent"
      :group "Editing style"
      romacs-landing-use-emacs "Enlightened (Emacs)"
      romacs-landing-use-vim (lambda () (if (< (window-body-width) 45)
                                        "Vim · Experimental" "Evil (Vim) · Experimental"))
      romacs-landing-use-hybrid "Hybrid · Experimental"
      :group "Welcome"
      help-with-tutorial "Tutorial"
      romacs-landing-pause (lambda () (if (romacs-animate-paused-p 'romacs-landing)
                                         "Resume" "Pause"))
      romacs-landing-restart "Restart"
      romacs-startup-screen-close "Close")
    map))

(defun romacs-landing--command-p (_symbol buffer)
  "Whether BUFFER shows the logo these commands act on."
  (buffer-local-value 'romacs-landing--end buffer))

(dolist (command '(romacs-landing-pause romacs-landing-restart
                   romacs-landing-use-emacs romacs-landing-use-vim romacs-landing-use-hybrid))
  (put command 'completion-predicate #'romacs-landing--command-p))

(defun romacs-landing ()
  "Put the logo and its controls at the top of the current buffer, the
startup screen, whose keymap becomes the parent of `romacs-landing-map';
then run `romacs-landing-hook'."
  (setq-local evil-buffer-regexps '(("")))
  (when (bound-and-true-p evil-local-mode) (evil-local-mode -1))
  (buffer-disable-undo)
  (setq romacs-landing--parent (current-local-map))
  (use-local-map (romacs-landing--home-keymap))
  (romacs-landing--bind-style)
  (let ((inhibit-read-only t))
    (goto-char (point-min))
    (setq romacs-landing--end (copy-marker (point)))
    (insert "\n\n")
    (set-buffer-modified-p nil))
  (setq cursor-type nil)
  (when (and (display-graphic-p) (not noninteractive))
    (setq-local romacs-pane-header nil)
    (add-hook 'romacs-floater-show-functions #'romacs-landing--open-keys)
    (add-hook 'romacs-floater-hide-functions #'romacs-landing--close-keys)
    (add-hook 'after-delete-frame-functions #'romacs-landing--close-keys))
  (add-hook 'kill-buffer-hook #'romacs-landing--cleanup nil t)
  (add-hook 'post-command-hook #'romacs-landing--refresh-style)
  (dolist (hook '(window-selection-change-functions window-buffer-change-functions))
    (add-hook hook #'romacs-landing--refresh-style nil t))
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
