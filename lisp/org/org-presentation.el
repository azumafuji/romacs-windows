;;; org-presentation.el --- Present Org documents and agendas in Romacs  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'face-remap)
(require 'romacs-ui-faces)

(autoload 'org-presentation-agenda-mode "org-presentation-agenda")
(autoload 'org-presentation-items-mode "org-presentation-items")
(autoload 'romacs-org-table-mode "romacs-org-table")
(autoload 'romacs-org-chrome-mode "romacs-org-chrome")

(defvar org-hide-emphasis-markers)
(defvar org-mode-hook)
(defvar org-agenda-finalize-hook)
(defvar org-modern-mode-hook)
(defvar romacs-org-chrome-headings)
(defvar romacs-org-chrome-blocks)
(defvar romacs-org-chrome-motion)
(defvar romacs-org-chrome-study-polish)

(defgroup org-presentation nil
  "Reading and editing Org documents in Romacs."
  :group 'org-appearance)

(defcustom romacs-org-modern-tables t
  "When non-nil, render Org tables with responsive Romacs UI surfaces."
  :type 'boolean
  :group 'org-presentation)

(defcustom romacs-org-modern-headings t
  "When non-nil, render Org headings with GPU geometric nodes and trailing rules."
  :type 'boolean
  :group 'org-presentation)

(defcustom romacs-org-modern-blocks t
  "When non-nil, style Org quote, callout, and source blocks with Org faces."
  :type 'boolean
  :group 'org-presentation)

(defcustom romacs-org-modern-motion t
  "When non-nil, enable subtle GPU motion in styled Org buffers.
Includes the active-section beacon and unfold/completion flashes."
  :type 'boolean
  :group 'org-presentation)

(defcustom romacs-org-modern-study-polish t
  "When non-nil, enable study polish in styled Org buffers.
Dims emphasis markers and checked items, and prettifies prose arrows."
  :type 'boolean
  :group 'org-presentation)

(defvar-local org-presentation--remaps nil
  "The remaps that lead this buffer's level 1 and 2 headings
\=(`romacs-org-modern-level-1' / `-2'), while the mode styles it.")

(defvar-local org-presentation--title-base nil
  "The user's own `org-document-title' base remap that `romacs-org-modern-title'
replaced in this buffer, given back when the mode lets the buffer go.")

(defface romacs-org-modern-title '((t :weight bold))
  "A styled buffer's title in place of its theme's `org-document-title':
that face's colour and weight (`org-presentation--title-face'), at a consistent
size above the headings.")

(defun org-presentation--title-face (&rest _)
  "Give `romacs-org-modern-title' the theme title's colour and weight.
A relative remap cannot drop the theme's height, so the face copies the rest."
  (when (facep 'org-document-title)
    (let ((weight (face-attribute 'org-document-title :weight nil t)))
      (romacs-faces-derive 'romacs-org-modern-title
                          (list :foreground (face-foreground 'org-document-title nil t)
                                :height 1.6 :weight (if (eq weight 'unspecified) 'bold weight))))))

(add-hook 'romacs-chrome-faces-functions #'org-presentation--title-face)

(defface romacs-org-modern-level-1 '((t))
  "What a styled buffer's level 1 headings take over their theme's face:
nothing, or the kit's accent where the theme draws level 1 in plain text
or near error red (`org-presentation--lead').")

(defface romacs-org-modern-level-2 '((t))
  "What a styled buffer's level 2 headings take over their theme's face:
nothing, or a calm non-error secondary accent (`romacs-ui-info') when
the theme draws level 2 near error red (`org-presentation--lead').")

(defun org-presentation--near-error-p (colour err)
  "Return non-nil when COLOUR lies within 35 degrees of ERR in Oklch."
  (let ((h1 (and colour (romacs-ui-faces--hue colour)))
        (he (and err (romacs-ui-faces--hue err))))
    (and h1 he (not (romacs-ui-faces--apart-p h1 (list he) 35)))))

(defun org-presentation--lead (&rest _)
  "Harmonize `romacs-org-modern-level-1' and `romacs-org-modern-level-2'
off plain-text or error-red theme slots so headings stay calm and cohesive."
  (when (facep 'org-level-2)
    (let* ((hex (lambda (face) (romacs-color-hex (face-foreground face nil t))))
           (text (funcall hex 'default))
           (l1 (funcall hex 'org-level-1))
           (l2 (funcall hex 'org-level-2))
           (err (funcall hex 'error))
           (spec1 (if (and text
                           (or (and (equal l1 text) (not (equal l2 text)))
                               (org-presentation--near-error-p l1 err)))
                      '((t :inherit romacs-ui-accent :weight bold))
                    '((t))))
           (spec2 (if (and l2 err (org-presentation--near-error-p l2 err))
                      '((t :inherit romacs-ui-info :weight semibold))
                    '((t :weight semibold)))))
      (unless (equal spec1 (get 'romacs-org-modern-level-1 'face-defface-spec))
        (face-spec-set 'romacs-org-modern-level-1 spec1 'face-defface-spec))
      (unless (equal spec2 (get 'romacs-org-modern-level-2 'face-defface-spec))
        (face-spec-set 'romacs-org-modern-level-2 spec2 'face-defface-spec)))))

(add-hook 'romacs-chrome-faces-functions #'org-presentation--lead)

(defun org-presentation--title (on)
  "Base this buffer's `org-document-title' on `romacs-org-modern-title' when ON,
saving a base of the user's own; else give that base back, if ours is on."
  (let ((base (car (last (assq 'org-document-title face-remapping-alist)))))
    (cond (on
           (unless (eq base 'romacs-org-modern-title)
             (setq org-presentation--title-base
                   (unless (memq base '(nil org-document-title)) base)))
           (org-presentation--title-face)
           (face-remap-set-base 'org-document-title 'romacs-org-modern-title))
          ((eq base 'romacs-org-modern-title)
           (if org-presentation--title-base
               (face-remap-set-base 'org-document-title org-presentation--title-base)
             (face-remap-reset-base 'org-document-title))
           (setq org-presentation--title-base nil)))))

(defvar-local org-presentation--started nil
  "Modes started here by `org-presentation-mode'.")

(defvar-local org-presentation--options nil)

(defun org-presentation--start (mode)
  "Start MODE unless the user already started it."
  (unless (and (boundp mode) (symbol-value mode))
    (funcall mode 1)
    (push mode org-presentation--started)))

(defun org-presentation--local-faces ()
  "Make inherited face entries private before remapping them in place."
  (when-let* ((shared (default-value 'face-remapping-alist)))
    (setq-local face-remapping-alist
                (mapcar (lambda (entry) (if (memq entry shared) (copy-tree entry) entry))
                        face-remapping-alist))))

(defun org-presentation--document ()
  "Set up the current document once, yielding to explicit org-modern use."
  (unless (or org-presentation--started (bound-and-true-p org-modern-mode))
    (org-presentation--local-faces)
    (when (and romacs-org-modern-study-polish
               (not (local-variable-p 'org-hide-emphasis-markers))
               (not (get 'org-hide-emphasis-markers 'saved-value))
               (not (get 'org-hide-emphasis-markers 'customized-value)))
      (setq-local org-hide-emphasis-markers t)
      (push 'org-hide-emphasis-markers org-presentation--options))
    (org-presentation--title t)
    (org-presentation--lead)
    (setq org-presentation--remaps
          (list (face-remap-add-relative 'org-level-1 'romacs-org-modern-level-1)
                (face-remap-add-relative 'org-level-2 'romacs-org-modern-level-2)))
    (when romacs-org-modern-tables
      (org-presentation--start 'romacs-org-table-mode))
    (unless (bound-and-true-p romacs-org-chrome-mode)
      (dolist (pair `((romacs-org-chrome-headings . ,romacs-org-modern-headings)
                      (romacs-org-chrome-blocks . ,romacs-org-modern-blocks)
                      (romacs-org-chrome-motion . ,romacs-org-modern-motion)
                      (romacs-org-chrome-study-polish . ,romacs-org-modern-study-polish)))
        (unless (or (cdr pair) (local-variable-p (car pair)))
          (set (make-local-variable (car pair)) nil)
          (push (car pair) org-presentation--options)))
      (org-presentation--start 'romacs-org-chrome-mode))
    (org-presentation--start 'org-presentation-items-mode)))

(defun org-presentation--agenda ()
  "Style the agenda unless the user already styled it with org-modern."
  ;; Agenda refresh keeps remaps but resets the list of started modes.
  (if (memq 'org-modern--pre-redisplay pre-redisplay-functions)
      (when (featurep 'org-presentation-agenda)
        (org-presentation-agenda-mode -1)
        (setq org-presentation--started (delq 'org-presentation-agenda-mode org-presentation--started)))
    (org-presentation--start 'org-presentation-agenda-mode)))

(defun org-presentation--release ()
  "Give back the current buffer without rebuilding it."
  (when org-presentation--started
    (dolist (mode org-presentation--started)
      (funcall mode -1))
    (mapc #'kill-local-variable org-presentation--options)
    (setq org-presentation--options nil)
    (setq org-presentation--started nil))
  (when org-presentation--remaps
    (mapc #'face-remap-remove-relative org-presentation--remaps)
    (setq org-presentation--remaps nil)
    (org-presentation--title nil)))

(defvaralias 'romacs-org-modern-mode 'org-presentation-mode)

(define-minor-mode org-presentation-mode
  "Present Org documents and agendas with the current Romacs theme.
Apply to existing and future buffers.  Disabling restores their own
faces without rebuilding agendas or disturbing pending undo.
An explicit `org-modern-mode' takes precedence in its own buffer."
  :global t :group 'org-presentation
  (if org-presentation-mode
      (progn
        (add-hook 'org-mode-hook #'org-presentation--document 90)
        (add-hook 'org-agenda-finalize-hook #'org-presentation--agenda 90)
        (add-hook 'org-modern-mode-hook #'org-presentation--release))
    (remove-hook 'org-mode-hook #'org-presentation--document)
    (remove-hook 'org-agenda-finalize-hook #'org-presentation--agenda)
    (remove-hook 'org-modern-mode-hook #'org-presentation--release))
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer
      (cond ((not org-presentation-mode) (org-presentation--release))
            ((derived-mode-p 'org-mode) (org-presentation--document))
            ((derived-mode-p 'org-agenda-mode) (org-presentation--agenda))))))

(defalias 'romacs-org-modern-mode #'org-presentation-mode)

(provide 'org-presentation)
;;; org-presentation.el ends here
