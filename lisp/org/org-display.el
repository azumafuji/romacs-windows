;;; org-display.el --- Org document and agenda display  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'face-remap)
(require 'romacs-ui-faces)

(defvar org-hide-emphasis-markers)
(defvar-local org-display--active nil)
(defvar-local org-display--hide-markers nil)
(defvar-local org-display--remaps nil)
(defvar org-presentation-blocks--editing)

(defun org-display--set (option value)
  (set-default option value)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer
      (when (derived-mode-p 'org-mode 'org-agenda-mode)
        (org-display-refresh)))))

(defcustom org-presentation nil
  "Use the built-in Org document and agenda presentation.
Romacs enables this by default in interactive sessions.  Set it to
nil to supply your own appearance.  Use \\[org-display-refresh] to
apply a local change in an existing buffer."
  :group 'org-appearance
  :type 'boolean
  :initialize #'custom-initialize-default
  :set #'org-display--set
  :safe #'booleanp)

(defface org-display-level-1 '((t))
  "What a styled buffer's level 1 headings take over their theme's face:
nothing, or the kit's accent where the theme draws level 1 in plain text
or near error red (`org-display--lead').")

(defface org-display-level-2 '((t))
  "What a styled buffer's level 2 headings take over their theme's face:
nothing, or a calm non-error secondary accent (`romacs-ui-info') when
the theme draws level 2 near error red (`org-display--lead').")

(defun org-display--near-error-p (colour err)
  "Return non-nil when COLOUR lies within 35 degrees of ERR in Oklch."
  (let ((h1 (and colour (romacs-ui-faces--hue colour)))
        (he (and err (romacs-ui-faces--hue err))))
    (and h1 he (not (romacs-ui-faces--apart-p h1 (list he) 35)))))

(defun org-display--lead (&rest _)
  "Harmonize `org-display-level-1' and `org-display-level-2'
off plain-text or error-red theme slots so headings stay calm and cohesive."
  (when (facep 'org-level-2)
    (let* ((hex (lambda (face) (romacs-color-hex (face-foreground face nil t))))
           (text (funcall hex 'default))
           (l1 (funcall hex 'org-level-1))
           (l2 (funcall hex 'org-level-2))
           (err (funcall hex 'error))
           (spec1 (if (and text
                           (or (and (equal l1 text) (not (equal l2 text)))
                               (org-display--near-error-p l1 err)))
                      '((t :inherit romacs-ui-accent :weight bold))
                    '((t))))
           (spec2 (if (and l2 err (org-display--near-error-p l2 err))
                      '((t :inherit romacs-ui-info :weight semibold))
                    '((t :weight semibold)))))
      (unless (equal spec1 (get 'org-display-level-1 'face-defface-spec))
        (face-spec-set 'org-display-level-1 spec1 'face-defface-spec))
      (unless (equal spec2 (get 'org-display-level-2 'face-defface-spec))
        (face-spec-set 'org-display-level-2 spec2 'face-defface-spec)))))

(add-hook 'romacs-chrome-faces-functions #'org-display--lead)

(defun org-presentation--local-faces ()
  "Make inherited face entries private before remapping them in place."
  (when-let* ((shared (default-value 'face-remapping-alist)))
    (setq-local face-remapping-alist
                (mapcar (lambda (entry) (if (memq entry shared) (copy-tree entry) entry))
                        face-remapping-alist))))

(defun org-display--setup ()
  "Initialize the display of this Org buffer once."
  (require 'org-presentation-blocks)
  (require 'org-display-items)
  (require 'org-display-headings)
  (require 'org-table-display)
  (setq org-display--active t)
  (add-hook 'change-major-mode-hook #'org-display--teardown nil t)
  (org-presentation--local-faces)
  (unless (or (local-variable-p 'org-hide-emphasis-markers)
              (get 'org-hide-emphasis-markers 'saved-value)
              (get 'org-hide-emphasis-markers 'customized-value))
    (setq-local org-hide-emphasis-markers t)
    (setq org-display--hide-markers t))
  (org-display--lead)
  (setq org-display--remaps
        (list (face-remap-add-relative 'org-level-1 'org-display-level-1)
              (face-remap-add-relative 'org-level-2 'org-display-level-2)))
  (org-presentation-blocks--reveal)
  (add-hook 'post-command-hook #'org-presentation-blocks--reveal nil t)
  (org-display-items--setup)
  (org-display-headings--setup)
  (org-table-display--setup)
  (save-restriction (widen) (font-lock-flush)))

(defun org-display--clear (beg end)
  "Remove only our decorations between BEG and END."
  (org-presentation-blocks--clear beg end)
  (org-display-items--clear beg end)
  (org-display-headings--clear beg end))

(defun org-display--teardown ()
  "Release this buffer's display state, including outside narrowing."
  (remove-hook 'change-major-mode-hook #'org-display--teardown t)
  (remove-hook 'post-command-hook #'org-presentation-blocks--reveal t)
  (setq org-display--active nil
        org-presentation-blocks--editing nil)
  (save-restriction
    (widen)
    (org-table-display--teardown)
    (org-display-headings--teardown)
    (org-display-items--teardown)
    (unless (and (buffer-base-buffer)
                 (buffer-local-value 'org-display--active (buffer-base-buffer)))
      (with-silent-modifications (org-display--clear (point-min) (point-max))))
    (mapc #'face-remap-remove-relative org-display--remaps)
    (setq org-display--remaps nil)
    (when org-display--hide-markers
      (kill-local-variable 'org-hide-emphasis-markers)
      (setq org-display--hide-markers nil))
    (font-lock-flush)))

(defun org-display-refresh ()
  "Apply `org-presentation' in the current document or agenda."
  (interactive)
  (cond
   ((derived-mode-p 'org-agenda-mode)
    (when (or org-presentation (featurep 'org-presentation-agenda))
      (require 'org-presentation-agenda)
      (org-display--agenda org-presentation)))
   ((derived-mode-p 'org-mode)
    (cond ((and org-presentation (not org-display--active)) (org-display--setup))
          ((and (not org-presentation) org-display--active) (org-display--teardown))))))

(defun org-display--finish (beg end)
  "Apply the common display rules after Org has fontified BEG to END."
  (save-excursion
    (save-match-data
      (with-silent-modifications
        (org-display-items--fontify beg end)
        (org-display-headings--fontify beg end)
        (org-table-display--fontify beg end)))))

(provide 'org-display)
;;; org-display.el ends here
