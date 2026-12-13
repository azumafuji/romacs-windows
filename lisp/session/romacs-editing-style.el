;;; romacs-editing-style.el --- Optional modal editing  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Keep the Emacs startup independent of Evil.  A style selected in the
;; init file takes effect after the user's package and keymap setup.

;;; Code:

(declare-function romacs-evil-defaults-enable "romacs-evil-defaults" ())
(declare-function romacs-evil-defaults-disable "romacs-evil-defaults" ())
(declare-function romacs-evil-agent-enable "romacs-evil-agent" (&optional preserve))
(declare-function romacs-evil-agent-disable "romacs-evil-agent" ())
(declare-function romacs-evil-navigation-sync "romacs-evil-navigation" ())
(declare-function romacs-evil-views-emacs-state-modes "romacs-evil-views" ())
(declare-function romacs-evil-views-enable "romacs-evil-views" (prefix))
(declare-function romacs-evil-views-disable "romacs-evil-views" ())
(declare-function evil-mode "evil-core" (&optional arg))
(declare-function evil-initial-state "evil-core" (mode &optional default follow-parent checked-modes))
(declare-function evil-get-minor-mode-keymap "evil-core" (state mode))
(declare-function evil-normalize-keymaps "evil-core" (&optional state))
(declare-function evil-initial-state-for-buffer "evil-core" (&optional buffer))
(declare-function evil-change-state "evil-core" (state &optional message))
(declare-function evil-local-mode "evil-core" (&optional arg))
(declare-function evil-visual-type "evil-states" (&optional selection))
(declare-function evil-visual-make-selection "evil-states" (mark point &optional type message))
(defvar evil-state)
(defvar evil-previous-state)
(defvar evil-visual-mark)
(defvar evil-visual-point)
(defvar evil-mode)
(defvar evil-echo-state)
(defvar romacs-pane-header-segments)
(defvar evil-emacs-state-modes)
(defvar evil-motion-state-modes)
(defvar evil-disable-insert-state-bindings)

(with-eval-after-load 'evil (require 'romacs-evil-repeat))

(defvar-keymap romacs-evil-prefix-map
  :doc "Keys shared by the modal editing styles in their navigation states.
Rebind the prefix here to change both the active maps and the preview."
  "SPC" 'romacs-evil-leader)

(defconst romacs-editing-style-names
  '(("Enlightened (Emacs)" . emacs) ("Evil (Vim)" . vim) ("Hybrid" . hybrid))
  "Display names paired with the symbols used in init files and saved preferences.")

(defvar romacs-editing-style--saved nil
  "Previous Evil mode, insert option, added Emacs modes, echo and Motion modes,
then the buffers that ran Evil locally while global Evil was off.
Non-nil also activates the Romacs leader in Evil's minor mode maps.")

(defvar-local romacs-editing-style--prior-state nil)

(defun romacs-editing-style--forget-state ()
  "Leave future state changes under the user's control."
  (kill-local-variable 'romacs-editing-style--prior-state)
  (remove-hook 'evil-emacs-state-exit-hook #'romacs-editing-style--forget-state t))

(defun romacs-editing-style--local-states (buffers)
  "Return (BUFFER STATE PREVIOUS POINT MARK ACTIVE VISUAL) for Evil BUFFERS.
VISUAL is (TYPE MARK POINT) of a Visual selection, else nil."
  (let (states)
    (dolist (buffer buffers (nreverse states))
      (when (buffer-live-p buffer)
        (with-current-buffer buffer
          (when (bound-and-true-p evil-local-mode)
            (push (list buffer evil-state evil-previous-state (point) (mark t) mark-active
                        (and (eq evil-state 'visual)
                             (list (evil-visual-type) (marker-position evil-visual-mark)
                                   (marker-position evil-visual-point))))
                  states)))))))

(defun romacs-editing-style--resume-states (states)
  "Run Evil in each live buffer of STATES with its saved states, point and mark.
`evil-mode' resets or ends them, so Insert moves point and Visual drops
its selection."
  (pcase-dolist (`(,buffer ,state ,previous ,point ,mark ,active ,visual) states)
    (when (buffer-live-p buffer)
      (with-current-buffer buffer
        (unless evil-local-mode (evil-local-mode 1))
        (pcase visual
          (`(,type ,mark ,point) (evil-visual-make-selection mark point type))
          (_ (evil-change-state state)
             (set-marker (mark-marker) mark)
             (setq mark-active active)
             (goto-char point)))
        (setq evil-previous-state previous)))))

(defun romacs-editing-style--toggle-evil (arg states)
  "Call `evil-mode' with ARG, then resume STATES even if that fails."
  (unwind-protect (evil-mode arg)
    (romacs-editing-style--resume-states states)))

(defun romacs-editing-style--update-buffers (modes)
  "Apply new Emacs-state defaults in MODES without resetting explicit states."
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer
      (when (bound-and-true-p evil-local-mode)
        (if (and (apply #'derived-mode-p modes)
                 (null evil-previous-state)
                 (memq evil-state '(normal motion))
                 (eq (evil-initial-state-for-buffer) 'emacs))
            (progn
              (setq romacs-editing-style--prior-state evil-state)
              (add-hook 'evil-emacs-state-exit-hook #'romacs-editing-style--forget-state nil t)
              (evil-change-state 'emacs))
          (evil-normalize-keymaps))))))

(defun romacs-editing-style--restore-buffers (modes)
  "Restore initial states in existing views and those opened under MODES."
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer
      (let ((prior romacs-editing-style--prior-state))
        (when prior (romacs-editing-style--forget-state))
        (when (and (bound-and-true-p evil-local-mode) (eq evil-state 'emacs))
          (when-let* ((state (or prior
                                 (and (null evil-previous-state) modes
                                      (apply #'derived-mode-p modes)
                                      (evil-initial-state-for-buffer))))
                      ((not (eq state 'emacs))))
            (evil-change-state state)
            (setq evil-previous-state nil)))))))

(defun romacs-editing-style--sync-echo ()
  "Let the pane state indicator replace Evil's duplicate echo message."
  (when (nth 3 romacs-editing-style--saved)
    (setq-default evil-echo-state
                  (not (and (bound-and-true-p romacs-pane-header-mode)
                            (assq 'editing romacs-pane-header-segments))))))

(defun romacs-editing-style--enable ()
  "Install the leader and let Romacs views keep their own bindings."
  (require 'evil)
  (require 'romacs-evil-defaults)
  (require 'romacs-evil-leader)
  (require 'romacs-evil-views)
  (require 'romacs-evil-agent)
  (require 'romacs-evil-navigation)
  (dolist (state '(normal visual motion))
    (set-keymap-parent (evil-get-minor-mode-keymap state 'romacs-editing-style--saved)
                       romacs-evil-prefix-map))
  (let* ((motion (seq-intersection (romacs-evil-views-emacs-state-modes)
                                   evil-motion-state-modes))
         (modes (append (seq-difference motion evil-emacs-state-modes)
                        (seq-remove #'evil-initial-state
                                    '(romacs-agent-composer-mode romacs-agent-log-mode
                                      romacs-input-mode romacs-term-mode
                                      special-mode dired-mode))))
         (locals (unless evil-mode (romacs-editing-style--local-states (buffer-list)))))
    (setq romacs-editing-style--saved
          (list evil-mode evil-disable-insert-state-bindings modes
                (default-value 'evil-echo-state) evil-motion-state-modes
                (mapcar #'car locals))
          evil-motion-state-modes (seq-difference evil-motion-state-modes motion)
          evil-emacs-state-modes (append modes evil-emacs-state-modes))
    (add-hook 'romacs-pane-header-mode-hook #'romacs-editing-style--sync-echo)
    (romacs-editing-style--sync-echo)
    (if evil-mode (romacs-editing-style--update-buffers (append modes motion))
      (romacs-editing-style--toggle-evil 1 locals)))
  (romacs-evil-defaults-enable)
  (romacs-evil-views-enable romacs-evil-prefix-map)
  (romacs-evil-agent-enable (or (car romacs-editing-style--saved)
                                (nth 5 romacs-editing-style--saved)))
  (romacs-evil-navigation-sync))

(defun romacs-editing-style--disable ()
  "Remove the leader and restore the settings Romacs took over."
  (when romacs-editing-style--saved
    (pcase-let ((`(,active ,insert ,modes ,echo ,motion ,locals) romacs-editing-style--saved))
      (romacs-evil-defaults-disable)
      (romacs-evil-views-disable)
      (remove-hook 'romacs-pane-header-mode-hook #'romacs-editing-style--sync-echo)
      (when echo (setq-default evil-echo-state echo))
      (setq romacs-editing-style--saved nil)
      (romacs-evil-navigation-sync)
      (dolist (mode modes)
        (setq evil-emacs-state-modes (remq mode evil-emacs-state-modes)))
      (let* ((removed (seq-intersection (romacs-evil-views-emacs-state-modes) motion))
             (expected (seq-difference motion removed)))
        (if (equal expected evil-motion-state-modes)
            (setq evil-motion-state-modes motion)
          (dolist (mode removed)
            (unless (evil-initial-state mode)
              (add-to-list 'evil-motion-state-modes mode))))
        (romacs-evil-agent-disable)
        (if active (romacs-editing-style--restore-buffers (append modes removed))
          (romacs-editing-style--toggle-evil
           -1 (romacs-editing-style--local-states locals))))
      (setopt evil-disable-insert-state-bindings insert))))

(defun romacs-editing-style--set (symbol style)
  "Apply STYLE and set SYMBOL only after successful activation."
  (pcase style
    ('emacs (romacs-editing-style--disable))
    ((or 'vim 'hybrid)
     (let ((active romacs-editing-style--saved))
       (condition-case err
           (progn
             (unless active (romacs-editing-style--enable))
             (setopt evil-disable-insert-state-bindings (eq style 'hybrid)))
         ((error quit)
          (unless active (romacs-editing-style--disable))
          (signal (car err) (cdr err))))))
    (_ (user-error "Unknown editing style %S" style)))
  (set-default symbol style))

(defcustom romacs-editing-style 'emacs
  "Editing style to apply at startup.
Use ‘vim’ for Evil or ‘hybrid’ for Evil with Emacs insert bindings.
Both load the bundled Evil package.  ‘emacs’ leaves existing user
bindings alone.  Use `romacs-set-editing-style' to switch for this
session or `romacs-save-editing-style' to persist a default."
  :type '(choice (const emacs) (const vim) (const hybrid))
  :initialize #'custom-initialize-default
  :set #'romacs-editing-style--set
  :group 'editing)

(defun romacs-editing-style--read ()
  "Read the persisted editing style from `user-emacs-directory', or nil."
  (let ((path (expand-file-name "editing-style" user-emacs-directory)))
    (when (or (file-exists-p path) (file-symlink-p path))
      (when (file-directory-p path) (error "Editing style preference is a directory: %s" path))
      (let ((text (with-temp-buffer
                    (set-buffer-multibyte nil)
                    (insert-file-contents-literally path nil 0 65)
                    (when (> (buffer-size) 64) (error "Editing style preference is too large: %s" path))
                    (string-trim (decode-coding-string (buffer-string) 'utf-8)))))
        (pcase text
          ("emacs" 'emacs) ("vim" 'vim) ("hybrid" 'hybrid)
          (_ (error "Invalid editing style preference %S in %s" text path)))))))

(defun romacs-editing-style--write (style)
  "Atomically write STYLE to `editing-style' in `user-emacs-directory'."
  (let* ((path (expand-file-name "editing-style" user-emacs-directory))
         (dir (file-name-directory path)) (temp nil))
    (when (file-directory-p path) (error "Editing style preference is a directory: %s" path))
    (unless (file-directory-p dir) (with-file-modes #o700 (make-directory dir t)))
    (unwind-protect
        (let ((coding-system-for-write 'utf-8-unix) (create-lockfiles nil)
              (write-region-inhibit-fsync nil))
          (with-file-modes #o600
            (setq temp (make-temp-file (expand-file-name ".editing-style-" dir)))
            (write-region (concat (symbol-name style) "\n") nil temp nil 'silent))
          (rename-file temp path t)
          (setq temp nil))
      (when (and temp (file-exists-p temp)) (ignore-errors (delete-file temp))))))

(defun romacs-editing-style--choose ()
  "Read a display name and return its stable editing style symbol."
  (let* ((styles romacs-editing-style-names)
         (current (car (rassq romacs-editing-style styles)))
         (choice (completing-read "Editing style: " styles nil t nil nil current)))
    (cdr (assoc choice styles))))

;;;###autoload
(defun romacs-set-editing-style (style)
  "Switch this session to editing STYLE, one of emacs, vim and hybrid."
  (interactive (list (romacs-editing-style--choose)))
  (romacs-editing-style--set 'romacs-editing-style style))

;;;###autoload
(defun romacs-save-editing-style (style)
  "Switch to editing STYLE and persist it in `user-emacs-directory'.
With a modal style live, write first: a failed write changes nothing
live.  Otherwise activate first and undo it if the write fails.
Never edit user init.  Return STYLE."
  (interactive (list (romacs-editing-style--choose)))
  (unless (rassq style romacs-editing-style-names)
    (user-error "Unknown editing style %S" style))
  (if romacs-editing-style--saved
      (progn (romacs-editing-style--write style)
             (romacs-set-editing-style style))
    (let ((previous romacs-editing-style))
      (romacs-set-editing-style style)
      (condition-case err (romacs-editing-style--write style)
        ((error quit)
         (ignore-errors (romacs-editing-style--disable))
         (set-default 'romacs-editing-style previous)
         (signal (car err) (cdr err))))))
  style)

(defun romacs-editing-style-load-default ()
  "Load the persisted default into `romacs-editing-style' unless `-Q' is active.
Warn and leave `romacs-editing-style' unchanged on read or format errors."
  (unless inhibit-x-resources
    (condition-case err
        (when-let* ((style (romacs-editing-style--read)))
          (set-default 'romacs-editing-style style))
      (error (display-warning 'initialization (error-message-string err)) nil))))

(provide 'romacs-editing-style)
;;; romacs-editing-style.el ends here
