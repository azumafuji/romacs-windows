;;; org-presentation-agenda.el --- Visual hierarchy for Org agendas  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'face-remap)
(require 'org-display)
(require 'org-display-items)

(defface org-presentation-agenda-heading
  '((t :inherit romacs-ui-info :weight bold :height 0.83))
  "Heading of an agenda block."
  :group 'org-faces)

(defface org-presentation-agenda-date
  '((t :inherit romacs-ui-muted :weight normal))
  "Ordinary day in the agenda."
  :group 'org-faces)

(defface org-presentation-agenda-now
  '((t :inherit romacs-ui-accent :weight bold :slant normal :underline nil))
  "Today's date and the current time."
  :group 'org-faces)

(defface org-presentation-agenda-secondary
  '((t :inherit romacs-ui-muted :weight normal))
  "Supporting details and completed entries."
  :group 'org-faces)

(defface org-presentation-agenda-imminent
  '((t :inherit romacs-ui-warning))
  "Deadline within the urgent period."
  :group 'org-faces)

(defface org-presentation-agenda-upcoming
  '((t :inherit default))
  "Upcoming deadline outside the urgent period."
  :group 'org-faces)

(defconst org-presentation-agenda--remaps
  '((org-agenda-structure . org-presentation-agenda-heading)
    (org-agenda-structure-secondary . org-presentation-agenda-secondary)
    (org-agenda-date . org-presentation-agenda-date)
    (org-agenda-date-weekend . org-presentation-agenda-date)
    (org-todo . org-presentation-items-open)
    (org-done . org-presentation-items-done)
    (org-priority . org-presentation-items-priority)
    (org-imminent-deadline . org-presentation-agenda-imminent)
    (org-upcoming-deadline . org-presentation-agenda-upcoming)
    (org-upcoming-distant-deadline . org-presentation-agenda-secondary)
    (org-agenda-date-today . org-presentation-agenda-now)
    (org-agenda-date-weekend-today . org-presentation-agenda-now)
    (org-agenda-current-time . org-presentation-agenda-now)
    (org-time-grid . org-presentation-agenda-secondary)
    (org-tag . org-presentation-agenda-secondary)
    (org-agenda-done . org-presentation-agenda-secondary))
  "Named relative face cookies that survive an agenda refresh.
`org-agenda-mode' retains `face-remapping-alist' across local variable
resets, so remove styles by name.")

(defun org-display--agenda (enable)
  "Emphasize today's date and current time in this Org agenda.
Only remap faces, leaving entries and their editing state intact."
  (when enable (org-presentation--local-faces))
  (dolist (cookie org-presentation-agenda--remaps)
    (let* ((face (car cookie))
           (style (cdr cookie))
           (active (memq style (ensure-list (alist-get face face-remapping-alist)))))
      (cond ((and enable (not active))
             (face-remap-add-relative face style))
            ((and active (not enable))
             (face-remap-remove-relative cookie))))))

(provide 'org-presentation-agenda)
;;; org-presentation-agenda.el ends here
