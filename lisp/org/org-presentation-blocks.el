;;; org-presentation-blocks.el --- Read and edit Org blocks  -*- lexical-binding: t; -*-

;;; Code:

(require 'org)
(require 'romacs-ui-faces)

(defface org-presentation-blocks-quotation
  '((t :slant italic))
  "Text of a quotation."
  :group 'org-faces)

(defface org-presentation-blocks-label
  '((t :inherit romacs-ui-accent :weight semibold))
  "Language and callout names."
  :group 'org-faces)

(defvar-local org-presentation-blocks--editing nil
  "Marker on the delimiter currently revealed for editing.")

(defun org-presentation-blocks--label (type)
  (propertize (capitalize type) 'face
              (pcase type
                ("danger" 'error)
                ((or "warning" "important" "caution") 'warning)
                ("tip" 'success)
                ((or "note" "quote") 'romacs-ui-muted)
                (_ 'org-presentation-blocks-label))))

(defun org-presentation-blocks--delimiter (beg end label)
  (unless (text-property-not-all beg end 'display nil)
    (put-text-property beg end 'org-presentation-blocks label)
    (unless (and org-presentation-blocks--editing
                 (eq (marker-buffer org-presentation-blocks--editing) (current-buffer))
                 (<= beg org-presentation-blocks--editing end))
      (put-text-property beg end 'display label))))

(defun org-presentation-blocks--fontify (type beg head-end lang body close)
  (save-excursion
    (goto-char beg)
    (skip-chars-forward " \t" head-end)
    (let* ((start (point))
           (quote-p (equal type "quote"))
           (source (and (equal type "src") (org-string-nw-p lang)
                        (memq (char-after head-end) '(?\s ?\t))))
           (label (if source
                      (propertize lang 'face 'org-presentation-blocks-label)
                    (org-presentation-blocks--label type))))
      ;; The theme's delimiter faces may extend a background to the edge.
      (put-text-property beg body 'face 'romacs-ui-muted)
      (goto-char head-end)
      (when source
        (skip-chars-forward " \t" body)
        (forward-char (length lang)))
      (org-presentation-blocks--delimiter start (point) label)
      (goto-char close)
      (put-text-property close (line-beginning-position 2) 'face 'romacs-ui-muted)
      (skip-chars-forward " \t")
      ;; Keep a separator even when the next block immediately follows.
      (let ((end (+ (point) (length "#+end_") (length type))))
        (when (eq (char-after end) ?\n)
          ;; Edits on the following line can change the compact separator.
          (put-text-property end (1+ end) 'font-lock-multiline t)
          (when (eq (char-after (1+ end)) ?\n) (setq end (1+ end))))
        (org-presentation-blocks--delimiter (point) end " "))
      (when (and (member type '("src" "example")) (facep 'romacs-org-chrome-src-band))
        (add-face-text-property beg close 'romacs-org-chrome-src-band))
      (when (and quote-p (< body close))
        (add-face-text-property body close 'org-presentation-blocks-quotation t)
        (put-text-property body close 'org-presentation-blocks 'quotation)))))

(defun org-presentation-blocks--clear (beg end)
  (let ((pos beg))
    (while (setq pos (text-property-not-all pos end 'org-presentation-blocks nil))
      (let ((next (next-single-property-change pos 'org-presentation-blocks nil end))
            (value (get-text-property pos 'org-presentation-blocks)))
        (if (stringp value)
            (alter-text-property pos next 'display
                                 (lambda (old) (unless (eq old value) old)))
          (font-lock--remove-face-from-text-property
           pos next 'face 'org-presentation-blocks-quotation))
        (remove-text-properties pos next '(org-presentation-blocks nil))
        (setq pos next)))))

(defun org-presentation-blocks--toggle (start hide)
  (let* ((label (get-text-property start 'org-presentation-blocks))
         (display (get-text-property start 'display)))
    (when (and (stringp label) (if hide (null display) (eq display label)))
      (let ((end (next-single-property-change start 'org-presentation-blocks nil (point-max))))
        (with-silent-modifications
          (put-text-property start end 'display (and hide label)))))))

(defun org-presentation-blocks--reveal ()
  (save-restriction
    (when (buffer-narrowed-p) (widen))
    (let* ((old org-presentation-blocks--editing)
           (ours (and old (eq (marker-buffer old) (current-buffer))))
           (here (save-excursion
                   (beginning-of-line)
                   ;; A compact closer shares a row with the following
                   ;; blank line.  Keep it reachable with previous-line.
                   (when (and (eolp) (> (point) (point-min))
                              (stringp (get-text-property (1- (point)) 'org-presentation-blocks)))
                     (forward-line -1))
                   (skip-chars-forward " \t")
                   (and (eq (char-after) ?#) (point)))))
      (unless (or (and (not old) (not here)) (and ours here (= old here)))
        (when ours
          (org-presentation-blocks--toggle old t)
          (set-marker old nil))
        (setq org-presentation-blocks--editing (and here (copy-marker here)))
        (when here (org-presentation-blocks--toggle here nil))))))

(defun org-presentation-blocks--disable ()
  (remove-hook 'post-command-hook #'org-presentation-blocks--reveal t)
  (remove-hook 'change-major-mode-hook #'org-presentation-blocks--disable t)
  (setq org-presentation-blocks--editing nil)
  (org-with-wide-buffer
   (with-silent-modifications
     (org-presentation-blocks--clear (point-min) (point-max)))))

(define-minor-mode org-presentation-blocks-mode
  "Present complete Org blocks with compact, editable delimiters.
Move point onto a delimiter line to edit its original text.
Entries in `org-block-faces' take precedence."
  :group 'org-appearance
  (if org-presentation-blocks-mode
      (progn
        (org-presentation-blocks--reveal)
        (add-hook 'post-command-hook #'org-presentation-blocks--reveal nil t)
        (add-hook 'change-major-mode-hook #'org-presentation-blocks--disable nil t))
    (org-presentation-blocks--disable))
  (org-with-wide-buffer (font-lock-flush)))

(provide 'org-presentation-blocks)
;;; org-presentation-blocks.el ends here
