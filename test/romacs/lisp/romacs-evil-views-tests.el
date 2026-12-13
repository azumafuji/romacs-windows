;;; romacs-evil-views-tests.el --- Vim keys in Dired and vc-status  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'dired)
(require 'wdired)
(require 'vc-status)
(require 'romacs-editing-style)
(require 'romacs-evil-views)

(defconst romacs-evil-views-tests--keys '("j" "k" "J" "K" "h" "x" "s" "g" "q" "RET" "SPC" "SPC f f")
  "Keys whose bindings the layer may change or must keep.")

(defun romacs-evil-views-tests--bindings ()
  "Return the current buffer's binding of each test key."
  (mapcar (lambda (key) (cons key (key-binding (kbd key))))
          romacs-evil-views-tests--keys))

(defun romacs-evil-views-tests--call (fn)
  "Call FN with a Dired buffer and a vc-status buffer, the layer off after."
  (let* ((dir (make-temp-file "romacs-evil-views-" t))
         (dired (dired-noselect dir))
         (status (generate-new-buffer " *evil-views-status*")))
    (unwind-protect
        (progn
          (with-current-buffer status (vc-status-mode))
          (funcall fn dired status))
      (romacs-set-editing-style 'emacs)
      (dolist (buffer (list dired status))
        (when (buffer-live-p buffer)
          (with-current-buffer buffer
            (when (eq major-mode 'wdired-mode) (wdired-change-to-dired-mode)))
          (kill-buffer buffer)))
      (delete-directory dir t))))

(defmacro romacs-evil-views-tests--with (bindings &rest body)
  "Run BODY with BINDINGS, (DIRED STATUS), bound to fresh view buffers."
  (declare (indent 1))
  `(romacs-evil-views-tests--call (lambda ,bindings ,@body)))

(ert-deftest romacs-evil-views-dired-keys ()
  "Dired gains j, k and the leader and keeps its native keys."
  (romacs-evil-views-tests--with (dired _status)
    (with-current-buffer dired
      (romacs-set-editing-style 'vim)
      (should (eq (key-binding "j") 'dired-next-line))
      (should (eq (key-binding "k") 'dired-previous-line))
      (should (keymapp (key-binding (kbd "SPC"))))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file))
      (should (eq (key-binding "J") 'dired-goto-file))
      (should (eq (key-binding "K") 'dired-do-kill-lines))
      (should (eq (key-binding "x") 'dired-do-flagged-delete))
      (should (eq (key-binding "g") 'revert-buffer))
      (should (eq (key-binding "q") 'quit-window)))))

(ert-deftest romacs-evil-views-status-keys-and-hints ()
  "vc-status moves Discard to x, keeps its native keys, and hints follow."
  (romacs-evil-views-tests--with (_dired status)
    (with-current-buffer status
      (romacs-set-editing-style 'vim)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "k") 'previous-line))
      (should (eq (key-binding "x") 'vc-status-discard))
      (let ((menu (romacs-mode-menu--target-keymap (romacs-mode-menu--registered-minor))))
        (should (eq (keymap-lookup menu "x") 'vc-status-discard))
        (should (eq (keymap-lookup menu "k") 'previous-line)))
      (should (eq (key-binding "s") 'vc-status-stage))
      (should (eq (key-binding "g") 'vc-status-refresh))
      (should (eq (key-binding "q") 'quit-window))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file))
      (should (equal (substitute-command-keys "\\[vc-status-discard]") "x"))
      (should (equal (where-is-internal 'vc-status-discard) '([?x])))
      (romacs-set-editing-style 'emacs)
      (should (equal (substitute-command-keys "\\[vc-status-discard]") "k")))))

(ert-deftest romacs-evil-views-teardown-restores-native-keys ()
  "Disabling restores every binding, in old and new buffers alike."
  (romacs-evil-views-tests--with (dired status)
    (let ((before (mapcar (lambda (buffer)
                            (with-current-buffer buffer
                              (romacs-evil-views-tests--bindings)))
                          (list dired status))))
      (romacs-set-editing-style 'vim)
      (romacs-set-editing-style 'emacs)
      (should-not (memq #'romacs-evil-views--enter evil-emacs-state-entry-hook))
      (should-not (memq #'romacs-evil-views--leave evil-emacs-state-exit-hook))
      (should (equal before
                     (mapcar (lambda (buffer)
                               (with-current-buffer buffer
                                 (should-not romacs-evil-views--active)
                                 (should-not (assq 'romacs-evil-views--active
                                                   minor-mode-overriding-map-alist))
                                 (romacs-evil-views-tests--bindings)))
                             (list dired status))))
      (with-current-buffer status
        (vc-status-mode)
        (should-not romacs-evil-views--active)
        (should (eq (key-binding "k") 'vc-status-discard))))))

(ert-deftest romacs-evil-views-future-buffers-and-other-modes ()
  "Views made later get the layer; other buffers never do."
  (romacs-evil-views-tests--with (_dired status)
    (romacs-set-editing-style 'vim)
    (with-current-buffer status
      (vc-status-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "k") 'previous-line))
      (fundamental-mode)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding "j") 'evil-next-line)))
    (with-temp-buffer
      (text-mode)
      (evil-insert-state)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding (kbd "SPC")) 'self-insert-command)))))

(ert-deftest romacs-evil-views-wdired-types-then-returns ()
  "WDired types j, k and SPC; returning to Dired brings the layer back."
  (romacs-evil-views-tests--with (dired _status)
    (with-current-buffer dired
      (wdired-change-to-wdired-mode)
      (let ((native (romacs-evil-views-tests--bindings)))
        (wdired-change-to-dired-mode)
        (romacs-set-editing-style 'vim)
        (wdired-change-to-wdired-mode)
        (should-not romacs-evil-views--active)
        (should (eq (key-binding "j") 'wdired--self-insert))
        (should (equal (romacs-evil-views-tests--bindings) native)))
      (wdired-change-to-dired-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'dired-next-line)))))

(ert-deftest romacs-evil-views-follow-state-changes ()
  (romacs-evil-views-tests--with (dired status)
    (romacs-set-editing-style 'hybrid)
    (dolist (buffer (list dired status))
      (with-current-buffer buffer
        (should (eq evil-state 'emacs))
        (should (eq (key-binding " ff") 'find-file))
        (evil-insert-state)
        (should-not romacs-evil-views--active)
        (evil-emacs-state)
        (should romacs-evil-views--active)
        (should (memq (key-binding "j") '(next-line dired-next-line)))))))

(ert-deftest romacs-evil-views-menus-follow-the-view ()
  (romacs-evil-views-tests--with (dired status)
    (romacs-set-editing-style 'vim)
    (let (shown)
      (cl-letf (((symbol-function 'keymap-popup) (lambda (map) (setq shown map))))
        (with-current-buffer status
          (call-interactively (key-binding "h"))
          (should (eq (keymap-lookup shown "k") 'previous-line))
          (should (eq (keymap-lookup shown "x") 'vc-status-discard)))
        (with-current-buffer dired
          (setq shown nil)
          (call-interactively (key-binding " m"))
          (should (keymapp shown))
          (should (eq (keymap-lookup shown "j") 'dired-next-line))
          (should (eq (keymap-lookup shown "k") 'dired-previous-line))
          (should (eq (keymap-lookup shown "C-x C-q") 'dired-toggle-read-only)))))))

(ert-deftest romacs-evil-views-existing-evil ()
  (require 'evil)
  (unwind-protect
      (progn
        (evil-mode 1)
        (romacs-evil-views-tests--with (dired status)
          (with-current-buffer dired (evil-motion-state))
          (with-current-buffer status
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'vim)
            (should (eq evil-state 'emacs))
            (should (eq (key-binding "x") 'vc-status-discard))
            (should (eq (buffer-local-value 'evil-state dired) 'motion))
            (romacs-set-editing-style 'emacs)
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'hybrid)
            (should (eq (key-binding "x") 'vc-status-discard))
            (evil-motion-state)
            (evil-emacs-state)
            (romacs-set-editing-style 'emacs)
            (should (eq evil-state 'emacs))
            (should (eq evil-previous-state 'motion)))))
    (evil-mode -1)))

;;; romacs-evil-views-tests.el ends here
