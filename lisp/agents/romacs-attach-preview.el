;;; romacs-attach-preview.el --- Attachment chips and file previews  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Use the same attachment items for a draft's inline chips and its
;; expanded preview.  File preparation lives in romacs-attach-storage.el.

;;; Code:

(require 'romacs-truncate)
(require 'seq)
(require 'romacs-agent-glyphs)
(require 'romacs-popup)
(require 'romacs-icons-roles)
(require 'romacs-key-hint)
(require 'romacs-attach-core)

(defun romacs-attach--item-size (item)
  "Format ITEM's pixel dimensions, when known, and size in bytes."
  (let ((pixels (plist-get item :pixels)))
    (concat (and pixels (format "%d×%d · " (car pixels) (cdr pixels)))
            (romacs-attach--size (or (plist-get item :bytes) 0)))))

(defun romacs-attach--icon-name (mime)
  "The `romacs-icon' for a file of MIME type."
  (cond ((string-prefix-p "image/" mime) 'image)
        ((string-prefix-p "text/" mime) 'text)
        ((equal mime "application/json") 'json)
        ((equal mime "application/pdf") 'info)
        ((string-match-p "zip\\|tar\\|compressed\\|7z\\|rar" mime) 'data)
        (t 'default)))

;;;; Chips

(defun romacs-attach--thumbnail (item)
  "A thumbnail of ITEM: a `:file' image the header probe sized, decoded
off the evaluator at chip size; else its type's icon.  The image is over
a no-break space: word wrap never parts it from its name."
  (if (plist-get item :pixels)
      (propertize " " 'display (create-image (plist-get item :path) nil nil
                                             :max-height '(2 . em) :max-width '(4 . em)
                                             :ascent 'center :margin 2))
    (or (romacs-icon (romacs-attach--icon-name (plist-get item :mime)) 'romacs-attach-chip)
        (romacs-agent-glyph 'attachment))))

(defun romacs-attach--glued (string)
  "STRING with each plain space a no-break space drawn as a plain one: a
chip is one word.  Word wrap classes an element by the text under it,
so a tray's line breaks between chips, never inside one."
  (dotimes (at (length string))
    (when (and (eq (aref string at) ?\s) (not (get-text-property at 'display string)))
      (aset string at ?\u00a0)
      (put-text-property at (1+ at) 'display '(space :width 1) string)))
  string)

(defun romacs-attach--chip (entry selected)
  "Plan ENTRY's chip, SELECTED or not."
  (let* ((item (car entry))
         (size (romacs-attach--item-size item))
         (refused (plist-get (cdr entry) :refused))
         (badge (if refused
                    (propertize (concat " " (romacs-agent-glyph 'warning) " " refused) 'face 'romacs-attach-refused)
                  (when-let* ((text (if (romacs-attach-changed-p item) "changed" (plist-get (cdr entry) :badge))))
                    (propertize (concat " " text) 'face 'romacs-attach-badge))))
         (caption (when-let* ((text (plist-get item :caption))) (concat " “" text "”")))
         (chip (propertize
                (romacs-attach--glued
                 (concat (romacs-attach--thumbnail item) " "
                         (romacs-truncate-middle (or (plist-get item :name) "") romacs-attach-label-width)
                         caption " "
                         (if selected size (propertize size 'face 'romacs-attach-badge)) badge " "))
                'romacs-attach-id (plist-get item :id)
                'help-echo (format "%s\n%s" (plist-get item :path) (plist-get item :mime)))))
    (add-face-text-property 0 (length chip) (if selected 'romacs-attach-selected 'romacs-attach-chip) t chip)
    chip))

(defun romacs-attach--shown (plan selected limit)
  "The slice of PLAN a tray of LIMIT chips shows: from the start, or
ending at the SELECTED entry when it is further; and how many are left
out before and after it."
  (let* ((index (or (seq-position plan selected (lambda (entry id) (equal (plist-get (car entry) :id) id))) 0))
         (start (max 0 (- index (1- limit))))
         (shown (seq-take (seq-drop plan start) limit)))
    (list shown start (- (length plan) start (length shown)))))

;;;; The viewer

(defconst romacs-attach--view-buffer " *romacs-attach-view*"
  "The viewer's buffer.")

(defvar romacs-attach--view nil
  "The viewer's state: a plist of `:thing', `:siblings', `:context' and
`:zoom'.")

(defun romacs-attach--thing (thing)
  "THING, an item or a file, as an item."
  (if (stringp thing) (romacs-attach-item thing) thing))

(defun romacs-attach--card (item)
  "The card for ITEM: icon, name, type, size and path."
  (insert (or (romacs-icon (romacs-attach--icon-name (plist-get item :mime))) "") " "
          (propertize (plist-get item :name) 'face 'romacs-popup-title) "\n"
          (propertize (format "%s · %s\n%s" (plist-get item :mime)
                              (romacs-attach--size (or (plist-get item :bytes) 0))
                              (plist-get item :path))
                      'face 'romacs-popup-dim)))

(defun romacs-attach--view-keys ()
  "The viewer's key row."
  (romacs-key-hint "\\<romacs-attach-view-map>\\[romacs-attach-view-next]/\\[romacs-attach-view-previous] next · \\[romacs-attach-view-zoom-in]/\\[romacs-attach-view-zoom-out] zoom · \\[romacs-attach-view-open] open · \\[romacs-attach-view-copy-path] copy path · \\[romacs-attach-view-quit] close"
                   'romacs-popup-dim))

(defun romacs-attach--fit (pixels width height zoom)
  "PIXELS (W . H) fitted inside WIDTH by HEIGHT, never enlarged, then
scaled by ZOOM."
  (let ((scale (* zoom (min 1.0 (/ (float width) (car pixels)) (/ (float height) (cdr pixels))))))
    (cons (max 1 (round (* scale (car pixels)))) (max 1 (round (* scale (cdr pixels)))))))

(defun romacs-attach-render (thing width height &optional zoom)
  "Fill the viewer's buffer with THING (an item or a local file) for a box
of WIDTH by HEIGHT pixels, at ZOOM (1 by default: fitted, never
enlarged), and return the buffer: an image the header probe sizes, the
first `romacs-attach-view-text-bytes' of a text file, or a card."
  (let ((item (romacs-attach--thing thing))
        (buffer (get-buffer-create romacs-attach--view-buffer)))
    (with-current-buffer buffer
      (let ((inhibit-read-only t)
            (pixels (plist-get item :pixels))
            (path (plist-get item :path)))
        (erase-buffer)
        (insert (propertize (plist-get item :name) 'face 'romacs-popup-title) "  "
                (propertize (romacs-attach--item-size item) 'face 'romacs-popup-dim) "\n")
        (cond
         (pixels
          (insert-image (create-image path nil nil :width (car (romacs-attach--fit pixels width height (or zoom 1.0)))))
          (insert "\n"))
         ((string-prefix-p "text/" (plist-get item :mime))
          (insert-file-contents path nil 0 romacs-attach-view-text-bytes)
          (goto-char (point-max)))
         (t (romacs-attach--card item) (insert "\n")))
        (insert (romacs-attach--view-keys))
        (setq-local mode-line-format nil cursor-type nil)
        (setq buffer-read-only t)
        (goto-char (point-min))))
    buffer))

(defun romacs-attach--view-box ()
  "The viewer's image box: 90% of the frame's width, 85% of its height
less the title and key rows."
  (cons (max 16 (round (* 0.9 (frame-pixel-width))))
        (max 16 (- (round (* 0.85 (frame-pixel-height))) (* 2 (frame-char-height))))))

(defun romacs-attach--view-show ()
  "Render and show the viewer's current thing."
  (let* ((box (romacs-attach--view-box))
         (zoom (plist-get romacs-attach--view :zoom))
         (item (romacs-attach--thing (plist-get romacs-attach--view :thing)))
         (buffer (romacs-attach-render item (car box) (cdr box) zoom))
         (pixels (plist-get item :pixels))
         (fitted (and pixels (romacs-attach--fit pixels (car box) (cdr box) zoom))))
    (romacs-popup-show 'viewer buffer
                       :columns (and fitted (max (1+ (string-width (romacs-attach--view-keys)))
                                                 (ceiling (car fitted) (frame-char-width))))
                       :lines (and fitted (+ 2 (ceiling (cdr fitted) (frame-char-height)))))))

(defun romacs-attach-view-next (n)
  "Show the sibling N after the viewed one."
  (interactive "p")
  (let* ((siblings (plist-get romacs-attach--view :siblings))
         (index (or (seq-position siblings (plist-get romacs-attach--view :thing)) 0)))
    (when siblings
      (plist-put romacs-attach--view :thing (nth (mod (+ index n) (length siblings)) siblings))
      (romacs-attach--view-show))))

(defun romacs-attach-view-previous (n)
  "Show the sibling N before the viewed one."
  (interactive "p")
  (romacs-attach-view-next (- n)))

(defun romacs-attach--view-zoom (zoom)
  "Set the viewer's ZOOM and redraw it."
  (plist-put romacs-attach--view :zoom zoom)
  (romacs-attach--view-show))

(defun romacs-attach-view-zoom-in ()
  "Zoom the viewer in."
  (interactive)
  (romacs-attach--view-zoom (* 1.25 (plist-get romacs-attach--view :zoom))))

(defun romacs-attach-view-zoom-out ()
  "Zoom the viewer out."
  (interactive)
  (romacs-attach--view-zoom (/ (plist-get romacs-attach--view :zoom) 1.25)))

(defun romacs-attach-view-zoom-reset ()
  "Fit the viewed image to the frame again."
  (interactive)
  (romacs-attach--view-zoom 1.0))

(defun romacs-attach-view-open ()
  "Visit the viewed file (image-mode for an image)."
  (interactive)
  (let ((path (plist-get (romacs-attach--thing (plist-get romacs-attach--view :thing)) :path)))
    (romacs-attach-view-quit)
    (find-file-other-window path)))

(defun romacs-attach-view-copy-path ()
  "Put the viewed file's path in the kill ring."
  (interactive)
  (let ((path (plist-get (romacs-attach--thing (plist-get romacs-attach--view :thing)) :path)))
    (kill-new path)
    (message "Copied %s" path)))

(defun romacs-attach-view-quit ()
  "Close the viewer, and its keys with it."
  (interactive)
  (let ((exit (plist-get romacs-attach--view :exit)))
    (setq romacs-attach--view nil)
    (romacs-popup-hide romacs-attach--view-buffer)
    (when exit (funcall exit))))

(defvar-keymap romacs-attach-view-map
  :doc "The viewer's keys, kept while it shows."
  "n" #'romacs-attach-view-next "f" #'romacs-attach-view-next
  "p" #'romacs-attach-view-previous "b" #'romacs-attach-view-previous
  "+" #'romacs-attach-view-zoom-in "=" #'romacs-attach-view-zoom-in
  "-" #'romacs-attach-view-zoom-out "0" #'romacs-attach-view-zoom-reset
  "o" #'romacs-attach-view-open "w" #'romacs-attach-view-copy-path
  "q" #'romacs-attach-view-quit "C-g" #'romacs-attach-view-quit "RET" #'romacs-attach-view-quit)

(put 'romacs-attach-view-next :advertised-binding [?n])
(put 'romacs-attach-view-previous :advertised-binding [?p])
(put 'romacs-attach-view-zoom-in :advertised-binding [?+])
(put 'romacs-attach-view-quit :advertised-binding [?q])

(provide 'romacs-attach-preview)
;;; romacs-attach-preview.el ends here
