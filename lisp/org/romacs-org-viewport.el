;;; romacs-org-viewport.el --- Visible ranges for Org presentation  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Heading and table display share the same visible lines and fold margins.
;; Compute these ranges without forcing redisplay of the overlays they own.

;;; Code:

(defvar-local romacs-org-viewport-change-hook nil
  "Hook run when presentation windows or their rendered ranges change.")

(declare-function org-fold-core-next-visibility-change "org-fold-core" (&optional pos limit ignore-hidden-p previous-p))
(declare-function org-fold-core-folded-p "org-fold-core" (&optional pos spec-or-alias))

(defun romacs-org-viewport-ranges (window)
  "Return half-open line ranges around WINDOW's visible text.
Allow eight extra lines on either side.  Skip the interiors of long
folds, keeping a few hidden lines ready for local cycling.
Do not ask redisplay to compute window-end from our own overlays."
  (save-excursion
    (save-restriction
      (widen)
      (goto-char (window-start window))
      (let ((rows (+ 8 (window-body-height window)))
            (start (point)) ranges)
        (forward-line -8)
        (let ((beg (point)))
          (goto-char start)
          (beginning-of-line)
          (while (and (> rows 0) (not (eobp)))
            (if (and (invisible-p (point)) (org-fold-core-folded-p))
                (let ((resume (org-fold-core-next-visibility-change nil nil t)))
                  (forward-line 4)
                  (when (< (point) resume)
                    (push (cons beg (point)) ranges)
                    (setq beg (save-excursion (goto-char resume) (line-beginning-position))))
                  (goto-char resume)
                  (unless (bolp) (forward-line 1)))
              (setq rows (1- rows))
              (forward-line 1)))
          (when (< beg (point)) (push (cons beg (point)) ranges)))
        (nreverse ranges)))))

(provide 'romacs-org-viewport)
;;; romacs-org-viewport.el ends here
