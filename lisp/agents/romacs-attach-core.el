;;; romacs-attach-core.el --- Attachment options, items and consumer plans  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Keep attachments in draft order.  `romacs-attach-plan' tells each
;; consumer what it can send before it prepares any files.

;;; Code:

(require 'seq)
(require 'subr-x)

(declare-function mailcap-extension-to-mime "mailcap" (extn))

(defgroup romacs-attach nil
  "Attaching files to what a composer sends."
  :group 'romacs-popup)

(defcustom romacs-attach-jobs 4
  "Most helper processes preparing outgoing copies at once."
  :type 'natnum)

(defface romacs-attach-chip '((t :inherit romacs-layer-glass :weight normal))
  "An attachment chip in a tray: plain weight, whatever line it shows on.")

(defface romacs-attach-selected '((t :inherit romacs-layer-selection :weight bold))
  "The chip edit mode selected: bold on the selection's band, legible
whatever the theme's accent.")

(defface romacs-attach-badge '((t :inherit romacs-popup-dim))
  "A chip's badge: what the plan does with it.")

(defface romacs-attach-refused '((t :inherit romacs-layer-toast-error))
  "A refused chip's badge.")

(defcustom romacs-attach-tool-program nil
  "The `romacs-attach-tool' helper; nil for the one beside the running
binary, else on PATH."
  :type '(choice (const nil) file))

(defcustom romacs-attach-received-budget (* 512 1024 1024)
  "Bytes of received images the cache keeps; past it, a sweep cuts it to
80%, least recently used first."
  :type 'natnum)

(defcustom romacs-attach-received-max-files 4096
  "Received images the cache keeps; past it, a sweep cuts it to 80%."
  :type 'natnum)

(defcustom romacs-attach-label-width 28
  "Columns a chip's file name takes at most; a longer one loses its middle."
  :type 'natnum)

(defcustom romacs-attach-tray-max-chips 24
  "Most chips a tray shows: the rest are counted in a last chip, and edit
mode's selection brings them into view.  Redisplay's cost per key follows
the chips shown, not the items."
  :type 'natnum)

(defcustom romacs-attach-view-text-bytes 65536
  "Bytes of a text file the viewer shows."
  :type 'natnum)

(defcustom romacs-attach-save-directory nil
  "Where an image Romacs made (a screenshot, a clipboard image) becomes
the user's file when attached, in mail or to an agent; nil for the XDG
pictures directory's Screenshots/, where Omarchy's own screenshots go."
  :type '(choice (const nil) directory))

(defcustom romacs-attach-snapshot-max (* 1024 1024)
  "Bytes of a region or buffer an attachment takes as text."
  :type 'natnum)

(defcustom romacs-attach-clipboard-recent 8
  "How many of the newest files in `romacs-attach-save-directory' a
clipboard image is looked for among: a screenshot is saved there and
copied at once, so it is one of them."
  :type 'natnum)

;;;; Items

(defun romacs-attach--id ()
  "A random item id, unique within the session in practice."
  (format "%06x" (random #x1000000)))

(defun romacs-attach--mime (file)
  "FILE's MIME type: its image signature (256 bytes), else its extension,
else `application/octet-stream'."
  (let ((type (ignore-errors (image-type-from-file-header file))))
    (cond
     ((eq type 'svg) "image/svg+xml")
     ((eq type 'xpm) "image/x-xpixmap")
     ((eq type 'xbm) "image/x-xbitmap")
     ((eq type 'pbm) "image/x-portable-anymap")
     (type (format "image/%s" type))
     (t (or (when-let* (((require 'mailcap nil t)) (extension (file-name-extension file)))
              (mailcap-extension-to-mime extension))
            "application/octet-stream")))))

(defun romacs-attach--identity (file)
  "FILE's size and modification time, as an item records them."
  (let ((attributes (file-attributes file)))
    (cons (file-attribute-size attributes) (float-time (file-attribute-modification-time attributes)))))

(defun romacs-attach-item (file &rest properties)
  "An item for the local regular FILE, with PROPERTIES (`:owned',
`:source', `:origin', `:caption', `:name') over the sniffed ones."
  (let ((file (expand-file-name file)))
    (when (file-remote-p file) (user-error "Attach a local file"))
    (unless (file-regular-p file) (user-error "Not a regular file: %s" file))
    (let* ((mime (romacs-attach--mime file))
           (identity (romacs-attach--identity file)))
      (append properties
              (list :id (romacs-attach--id) :path file :name (file-name-nondirectory file)
                    :mime mime :bytes (car identity) :identity identity
                    :pixels (and (string-prefix-p "image/" mime) (fboundp 'romacs-image-header-size)
                                 (romacs-image-header-size file))
                    :source 'file)))))

(defun romacs-attach-changed-p (item)
  "Non-nil when ITEM's file is not what was attached (size or time)."
  (not (equal (ignore-errors (romacs-attach--identity (plist-get item :path))) (plist-get item :identity))))

(defun romacs-attach--now (item)
  "ITEM with its file's size as it is now: a send takes the file as it is."
  (let ((identity (ignore-errors (romacs-attach--identity (plist-get item :path)))))
    (if (or (null identity) (equal identity (plist-get item :identity))) item
      (append (list :bytes (car identity) :identity identity) item))))

(defun romacs-attach-add (items new)
  "ITEMS followed by the items NEW."
  (append items new))

(defun romacs-attach-remove (items id)
  "ITEMS without the item ID."
  (seq-remove (lambda (item) (equal (plist-get item :id) id)) items))

(defun romacs-attach--insert-at (items index item)
  "ITEMS with ITEM inserted at INDEX, or at the end if shorter."
  (append (seq-take items index) (cons item (seq-drop items index))))

(defun romacs-attach-move (items id delta)
  "ITEMS with the item ID moved DELTA places, within the list."
  (let* ((from (seq-position items id (lambda (item id) (equal (plist-get item :id) id))))
         (to (and from (max 0 (min (1- (length items)) (+ from delta))))))
    (if (or (null from) (= from to)) items
      (romacs-attach--insert-at (romacs-attach-remove items id) to (nth from items)))))

(defun romacs-attach-caption (items id caption)
  "ITEMS with the item ID captioned CAPTION (nil for none)."
  (mapcar (lambda (item)
            (if (equal (plist-get item :id) id) (plist-put (copy-sequence item) :caption caption) item))
          items))

(defun romacs-attach--size (bytes)
  "BYTES as a person reads a file's size: 307 B, 1.4 MB."
  (file-size-human-readable bytes 'si " " "B"))

;;;; Consumers

(defvar romacs-attach--consumers (make-hash-table :test 'eq)
  "NAME -> its declaration (a plist), from `romacs-attach-define-consumer'.")

(defun romacs-attach-consumer (name)
  "NAME's declaration, or an error."
  (or (gethash name romacs-attach--consumers) (error "No attach consumer %S" name)))

(defun romacs-attach--rules (declaration context)
  "DECLARATION's rules for CONTEXT."
  (let ((rules (plist-get declaration :rules)))
    (if (functionp rules) (funcall rules context) rules)))

(defconst romacs-attach--kind-names
  '((image . "images") (document . "documents") (text . "text") (path . "file paths")
    (upload . "files") (file . "files"))
  "How a refusal names what a consumer takes.")

(defun romacs-attach--takes (display rules)
  "DISPLAY takes the kinds RULES name, as words."
  (let* ((names (delete-dups (mapcar (lambda (rule) (alist-get (cadr rule) romacs-attach--kind-names)) rules)))
         (names (delq nil names)))
    (format "%s takes %s; this is neither" display
            (pcase names
              ('() "nothing")
              (`(,one) one)
              (_ (concat (string-join (butlast names) ", ") " and " (car (last names))))))))

(defun romacs-attach--subtype (mime)
  "The image format MIME names, as the helper's `--formats' names it."
  (when (string-prefix-p "image/" mime) (substring mime 6)))

(defun romacs-attach--conversion (item limits)
  "The badge text when the plan's LIMITS change image ITEM, or nil."
  (let* ((formats (plist-get limits :formats))
         (edge (plist-get limits :max-edge))
         (pixels (plist-get item :pixels))
         (format (romacs-attach--subtype (plist-get item :mime)))
         (other (and formats (not (member format formats)) (upcase (car formats))))
         (smaller (and edge pixels (> (max (car pixels) (cdr pixels)) edge) edge)))
    (cond ((and other smaller) (format "→ %s %d px" other smaller))
          (other (format "→ %s" other))
          (smaller (format "→ %d px" smaller)))))

(defun romacs-attach-plan (consumer context items)
  "What CONSUMER, in CONTEXT, does with each of ITEMS, purely: a list of
\(ITEM :kind KIND :prep LIMITS) or (ITEM :refused REASON), in order."
  (let* ((declaration (romacs-attach-consumer consumer))
         (display (plist-get declaration :display))
         (rules (romacs-attach--rules declaration context))
         (max-count (plist-get declaration :max-count))
         (max-total (plist-get declaration :max-total))
         (count 0) (total 0))
    (mapcar
     (lambda (item)
       (let* ((mime (plist-get item :mime))
              (bytes (or (plist-get item :bytes) 0))
              (rule (seq-find (lambda (rule) (string-match-p (car rule) mime)) rules))
              (kind (cadr rule))
              (limits (cddr rule))
              (max-bytes (and (not (eq kind 'image)) (plist-get limits :max-bytes))))
         (cond
          ((null rule) (list item :refused (romacs-attach--takes display rules)))
          ((and max-bytes (> bytes max-bytes))
           (list item :refused (format "%s takes files up to %s" display (romacs-attach--size max-bytes))))
          ((and max-count (>= count max-count))
           (list item :refused (format "%s takes at most %d attachments" display max-count)))
          ((and max-total (> (+ total bytes) max-total))
           (list item :refused (format "%s takes at most %s in one message" display
                                       (romacs-attach--size max-total))))
          (t (setq count (1+ count) total (+ total bytes))
             (append (list item :kind kind :prep limits)
                     (when-let* (((eq kind 'image)) (badge (romacs-attach--conversion item limits)))
                       (list :badge badge)))))))
     items)))

(provide 'romacs-attach-core)
;;; romacs-attach-core.el ends here
