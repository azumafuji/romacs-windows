;;; romacs-editing-style.el --- Optional modal editing  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Keep the Emacs startup independent of Evil.  A style selected in the
;; init file takes effect after the user's package and keymap setup.

;;; Code:

(declare-function evil-mode "evil-core" (&optional arg))
(declare-function evil-initial-state "evil-core" (mode &optional default follow-parent checked-modes))
(declare-function evil-define-minor-mode-key "evil-core" (state mode key def &rest bindings))
(declare-function evil-normalize-keymaps "evil-core" (&optional state))
(defvar evil-mode)
(defvar evil-emacs-state-modes)
(defvar evil-buffer-regexps)
(defvar evil-disable-insert-state-bindings)
(defvar romacs-evil-leader-map)

(defconst romacs-editing-style--landing '("\\`\\*Romacs\\*\\'")
  "Disable Evil on the landing screen, which has its own Space command.")

(defvar romacs-editing-style--saved nil
  "Previous Evil mode, insert option and modes added to Emacs state.
Non-nil also activates the Romacs leader in Evil's minor mode maps.")

(defun romacs-editing-style--enable ()
  "Install the leader and let Romacs views keep their own bindings."
  (require 'evil)
  (require 'romacs-evil-leader)
  (evil-define-minor-mode-key '(normal visual) 'romacs-editing-style--saved
    " " romacs-evil-leader-map)
  (let ((modes (seq-remove #'evil-initial-state
                           '(romacs-agent-composer-mode romacs-agent-log-mode
                             romacs-input-mode romacs-term-mode
                             special-mode dired-mode))))
    ;; Give any buffer-specific rules in the user's init priority.
    (add-to-list 'evil-buffer-regexps romacs-editing-style--landing t)
    (setq romacs-editing-style--saved
          (list evil-mode evil-disable-insert-state-bindings modes)
          evil-emacs-state-modes (append modes evil-emacs-state-modes)))
  (if evil-mode
      (dolist (buffer (buffer-list))
        (with-current-buffer buffer
          (when (bound-and-true-p evil-local-mode)
            (evil-normalize-keymaps))))
    (evil-mode 1)))

(defun romacs-editing-style--disable ()
  "Remove the leader and restore the settings Romacs took over."
  (when romacs-editing-style--saved
    (pcase-let ((`(,active ,insert ,modes) romacs-editing-style--saved))
      (setq romacs-editing-style--saved nil
            evil-buffer-regexps (delq romacs-editing-style--landing evil-buffer-regexps))
      (unless active (evil-mode -1))
      (dolist (mode modes)
        (setq evil-emacs-state-modes (remq mode evil-emacs-state-modes)))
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

;;;###autoload
(defun romacs-set-editing-style (style)
  "Switch this session to editing STYLE, one of emacs, vim and hybrid."
  (interactive
   (list (intern (completing-read "Editing style: " '("emacs" "vim" "hybrid")
                                  nil t nil nil (symbol-name romacs-editing-style)))))
  (romacs-editing-style--set 'romacs-editing-style style))

;;;###autoload
(defun romacs-save-editing-style (style)
  "Switch to editing STYLE immediately and persist it in `user-emacs-directory'.
Restore the previous selection if writing fails; never edit user init."
  (interactive
   (list (intern (completing-read "Editing style: " '("emacs" "vim" "hybrid")
                                  nil t nil nil (symbol-name romacs-editing-style)))))
  (let ((previous romacs-editing-style))
    (romacs-set-editing-style style)
    (condition-case err (romacs-editing-style--write style)
      ((error quit)
       (ignore-errors (romacs-set-editing-style previous))
       (signal (car err) (cdr err))))
    style))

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
