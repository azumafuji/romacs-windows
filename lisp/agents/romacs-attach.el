;;; romacs-attach.el --- Attach files to a tray or insert them inline  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; `romacs-attach-define-consumer' declares what a composer takes.
;; Tray hosts call `romacs-attach-tray-setup' and send the plan from
;; `romacs-attach-take'.  Inline consumers insert each item at point.
;;
;; romacs-attach-core.el holds items, options and planning rules.
;; romacs-attach-storage.el owns staged files and helper processes.
;; romacs-attach-preview.el draws the chips and the shared viewer.

;;; Code:

(eval-when-compile (require 'cl-lib))
(require 'seq)
(require 'subr-x)
(require 'romacs-attach-core)
(require 'romacs-attach-storage)
(require 'romacs-attach-preview)

;;;###autoload
(cl-defun romacs-attach-define-consumer (name &key display (style 'tray) rules max-count max-total
                                              paste-text-limit insert)
  "Declare the consumer NAME, shown as DISPLAY.  STYLE `tray' keeps items
for the host's send; `inline' inserts each at attach with INSERT, called
with the item and the context.  RULES are ((MIME-REGEXP KIND . LIMITS)
...), the first match winning, or a function of the context returning
them; KIND is one of `image', `document', `text', `path', `upload' and
`file'; LIMITS hold `:max-bytes', `:max-edge', `:formats', `:still' and
`:strip'.  MAX-COUNT and MAX-TOTAL bound a message's items and bytes."
  (puthash name (list :display (or display (symbol-name name)) :style style :rules rules
                      :max-count max-count :max-total max-total
                      :paste-text-limit paste-text-limit :insert insert)
           romacs-attach--consumers)
  name)

;;;; The tray

(defvar-local romacs-attach-items nil
  "The current buffer's tray: its items, in order.")

(defvar-local romacs-attach--tray nil
  "The current buffer's tray host: a plist of `:consumer' (a symbol, or a
function returning (SYMBOL . CONTEXT)), `:anchor', `:redisplay', and the
cached `:plan', `:string' and `:overlay'.")

(defvar-local romacs-attach--selected nil
  "The id of the chip edit mode selected, or nil.")

(defvar-local romacs-attach--removed nil
  "Removals edit mode can undo, newest first: (INDEX . ITEM), INDEX the
place ITEM had.
Their owned files are deleted when the mode ends.")

;;;###autoload
(cl-defun romacs-attach-tray-setup (&key consumer anchor redisplay)
  "Make the current buffer a tray host for CONSUMER (a symbol, or a
function returning (SYMBOL . CONTEXT)).  With REDISPLAY, a function, the
host draws `romacs-attach-tray-string' itself and REDISPLAY runs when it
changes; else the tray shows before ANCHOR, a marker.  Nothing is
installed until the first item arrives."
  (setq romacs-attach--tray (list :consumer consumer :anchor anchor :redisplay redisplay))
  (add-hook 'kill-buffer-hook #'romacs-attach--killed nil t))

(defun romacs-attach--killed ()
  "The tray's owned files go with its buffer."
  (romacs-attach-delete-owned romacs-attach-items)
  (romacs-attach-delete-owned (mapcar #'cdr romacs-attach--removed)))

(defun romacs-attach--consumer ()
  "The tray's (CONSUMER . CONTEXT)."
  (let ((consumer (plist-get romacs-attach--tray :consumer)))
    ;; A declared consumer's name, though also a command's, is the name.
    (if (gethash consumer romacs-attach--consumers) (cons consumer nil) (funcall consumer))))

(defun romacs-attach-set-items (items)
  "Install ITEMS as the current buffer's tray: plan them, drop the cached
string, and redraw it through the host."
  (unless romacs-attach--tray (error "Not a tray host: %s" (buffer-name)))
  (romacs-attach--sweep)
  (setq romacs-attach-items items)
  (let ((consumer (romacs-attach--consumer)))
    (plist-put romacs-attach--tray :plan (and items (romacs-attach-plan (car consumer) (cdr consumer) items))))
  (romacs-attach--redraw))

(defun romacs-attach--redraw ()
  "Invalidate the cached chips and ask the host or anchor overlay to show them."
  (plist-put romacs-attach--tray :string nil)
  (if-let* ((redisplay (plist-get romacs-attach--tray :redisplay)))
      (funcall redisplay)
    (let ((overlay (plist-get romacs-attach--tray :overlay))
          (string (romacs-attach-tray-string)))
      (when (and string (not (and overlay (overlay-buffer overlay))))
        (let ((anchor (plist-get romacs-attach--tray :anchor)))
          (setq overlay (make-overlay anchor anchor nil nil nil))
          (plist-put romacs-attach--tray :overlay overlay)))
      (when (and overlay (overlay-buffer overlay))
        (overlay-put overlay 'before-string string)))))

(defun romacs-attach-tray-string ()
  "The current buffer's tray as a string of chips ending in a newline,
cached until its items or plan change; nil without items."
  (when romacs-attach-items
    (or (plist-get romacs-attach--tray :string)
        (let ((string (romacs-attach--render-tray)))
          (plist-put romacs-attach--tray :string string)
          string))))

(defun romacs-attach--render-tray ()
  "The tray's chips, one string: at most `romacs-attach-tray-max-chips',
the others counted."
  (pcase-let ((`(,shown ,before ,after)
               (romacs-attach--shown (plist-get romacs-attach--tray :plan) romacs-attach--selected
                                     romacs-attach-tray-max-chips)))
    (concat (and (> before 0) (propertize (format "+%d  " before) 'face 'romacs-attach-badge))
            (mapconcat (lambda (entry)
                         (romacs-attach--chip entry (equal (plist-get (car entry) :id) romacs-attach--selected)))
                       shown "  ")
            (and (> after 0) (propertize (format "  +%d more" after) 'face 'romacs-attach-badge))
            "\n")))

;;;; Attaching

(defun romacs-attach-files (files &rest properties)
  "Attach FILES, with item PROPERTIES, to the current tray in one batch:
planned and redrawn once."
  (romacs-attach-set-items
   (romacs-attach-add romacs-attach-items (mapcar (lambda (file) (apply #'romacs-attach-item file properties)) files))))

(defun romacs-attach--here ()
  "The consumer the current buffer attaches to, (CONSUMER . CONTEXT): its
tray's, else mail's or org's by its mode, else nil."
  (cond (romacs-attach--tray (romacs-attach--consumer))
        ((derived-mode-p 'message-mode) (cons 'message nil))
        ((derived-mode-p 'org-mode) (cons 'org nil))))

;;;###autoload
(defun romacs-attach-file (file)
  "Attach FILE to the current buffer's tray, or insert it in an inline
consumer's buffer (mail, org) at point."
  (interactive (list (read-file-name "Attach file: " nil nil t)))
  (let* ((consumer (or (romacs-attach--here) (user-error "Nothing here takes attachments")))
         (declaration (romacs-attach-consumer (car consumer))))
    (if (eq (plist-get declaration :style) 'inline)
        (funcall (plist-get declaration :insert) (romacs-attach-item file) (cdr consumer))
      (romacs-attach-files (list file)))))

;;;; Sending

(defun romacs-attach-take ()
  "The tray's plan for a send, made now from the files as they are and the
consumer's current rules, and a function that clears the tray once the
consumer owns the message: (PLAN . COMMIT).  A send that fails never
calls COMMIT and leaves the tray as it was."
  (let* ((buffer (current-buffer))
         (consumer (romacs-attach--consumer))
         (plan (romacs-attach-plan (car consumer) (cdr consumer) (mapcar #'romacs-attach--now romacs-attach-items))))
    (cons plan
          (lambda ()
            (when (buffer-live-p buffer)
              (with-current-buffer buffer
                (romacs-attach-delete-owned (mapcar #'car plan))
                (romacs-attach-set-items nil)))))))

;;;; Edit mode

(defun romacs-attach--index ()
  "The selected chip's index in the tray."
  (seq-position romacs-attach-items romacs-attach--selected
                (lambda (item id) (equal (plist-get item :id) id))))

(defun romacs-attach--select (id)
  "Select chip ID and redraw."
  (setq romacs-attach--selected id)
  (romacs-attach--redraw))

(defun romacs-attach-edit-next (n)
  "Select the chip N after the selected one."
  (interactive "p")
  (when romacs-attach-items
    (let ((index (max 0 (min (1- (length romacs-attach-items)) (+ (or (romacs-attach--index) 0) n)))))
      (romacs-attach--select (plist-get (nth index romacs-attach-items) :id)))))

(defun romacs-attach-edit-previous (n)
  "Select the chip N before the selected one."
  (interactive "p")
  (romacs-attach-edit-next (- n)))

(defun romacs-attach-edit-move-right (n)
  "Move the selected chip N places right."
  (interactive "p")
  (romacs-attach-set-items (romacs-attach-move romacs-attach-items romacs-attach--selected n)))

(defun romacs-attach-edit-move-left (n)
  "Move the selected chip N places left."
  (interactive "p")
  (romacs-attach-edit-move-right (- n)))

(defun romacs-attach-edit-remove ()
  "Remove the selected chip; `u' brings it back while edit mode lasts."
  (interactive)
  (when-let* ((index (romacs-attach--index)))
    (let ((item (nth index romacs-attach-items)))
      (push (cons index item) romacs-attach--removed)
      (let ((items (romacs-attach-remove romacs-attach-items (plist-get item :id))))
        (setq romacs-attach--selected (plist-get (nth (min index (1- (length items))) items) :id))
        (romacs-attach-set-items items)))))

(defun romacs-attach-edit-undo ()
  "Bring back the last removed chip, at its place among the chips there
are now: what changed since stays."
  (interactive)
  (when-let* ((removal (pop romacs-attach--removed)))
    (setq romacs-attach--selected (plist-get (cdr removal) :id))
    (romacs-attach-set-items (romacs-attach--insert-at romacs-attach-items (car removal) (cdr removal)))))

(defun romacs-attach-edit-caption (caption)
  "Caption the selected chip CAPTION (empty for none)."
  (interactive (list (romacs-attach--read-caption)))
  (romacs-attach-set-items (romacs-attach-caption romacs-attach-items romacs-attach--selected
                                                  (and (not (string-empty-p caption)) caption))))

(defun romacs-attach-edit-view ()
  "View the selected chip, its siblings the tray's items."
  (interactive)
  (when-let* ((index (romacs-attach--index)))
    (romacs-attach-view (nth index romacs-attach-items) :siblings romacs-attach-items :context (current-buffer))))

(defun romacs-attach-edit-open ()
  "Visit the selected chip's file in another window."
  (interactive)
  (when-let* ((index (romacs-attach--index)))
    (find-file-other-window (plist-get (nth index romacs-attach-items) :path))))

(defun romacs-attach-edit-quit ()
  "Leave edit mode."
  (interactive))

(defvar-keymap romacs-attach-edit-map
  :doc "Edit mode's keys on a tray's chips."
  "f" #'romacs-attach-edit-next "n" #'romacs-attach-edit-next "C-f" #'romacs-attach-edit-next
  "<right>" #'romacs-attach-edit-next
  "b" #'romacs-attach-edit-previous "p" #'romacs-attach-edit-previous "C-b" #'romacs-attach-edit-previous
  "<left>" #'romacs-attach-edit-previous
  "M-f" #'romacs-attach-edit-move-right "M-b" #'romacs-attach-edit-move-left
  "d" #'romacs-attach-edit-remove "C-d" #'romacs-attach-edit-remove "DEL" #'romacs-attach-edit-remove
  "u" #'romacs-attach-edit-undo "C-/" #'romacs-attach-edit-undo
  "c" #'romacs-attach-edit-caption
  "RET" #'romacs-attach-edit-view "SPC" #'romacs-attach-edit-view "v" #'romacs-attach-edit-view
  "o" #'romacs-attach-edit-open
  "q" #'romacs-attach-edit-quit "C-g" #'romacs-attach-edit-quit)

(defun romacs-attach--in-maps (maps quit)
  "A transient map's keep predicate: the command just read is one of
MAPS' bindings for its keys, and not QUIT; or it runs in a minibuffer
one of them opened (a caption's prompt)."
  (lambda ()
    (or (minibufferp)
        (and (not (eq this-command quit))
             (seq-some (lambda (map) (eq this-command (lookup-key (symbol-value map) (this-command-keys-vector)))) maps)))))

(defvar romacs-attach--edit-exit nil
  "The function that ends edit mode's transient map while edit mode lasts,
else nil.")

(defun romacs-attach--read-caption ()
  "Read the selected chip's caption with edit mode's map set aside, so the
prompt's keys (RET) are the minibuffer's, and put the map back after only
when the same edit mode outlived the read: a command outside the prompt
ends it, and its map then stays gone."
  (let ((exit romacs-attach--edit-exit))
    (internal-pop-keymap romacs-attach-edit-map 'overriding-terminal-local-map)
    (unwind-protect
        (read-string "Caption: " (plist-get (nth (or (romacs-attach--index) 0) romacs-attach-items) :caption))
      (when (and exit (eq exit romacs-attach--edit-exit))
        (internal-push-keymap romacs-attach-edit-map 'overriding-terminal-local-map)))))

;;;###autoload
(defun romacs-attach-edit (&optional id)
  "Edit the current tray's chips, from chip ID (the last by default).
Keys in `romacs-attach-edit-map' keep the mode; any other leaves it and
runs as usual.  Removed owned files are deleted when it ends."
  (interactive)
  (unless romacs-attach-items (user-error "No attachments"))
  (let ((buffer (current-buffer)))
    (when romacs-attach--edit-exit (funcall romacs-attach--edit-exit))
    (romacs-attach--select (or id (plist-get (car (last romacs-attach-items)) :id)))
    ;; The viewer opened from a chip keeps the mode while it shows.
    (setq romacs-attach--edit-exit
          (set-transient-map romacs-attach-edit-map
                             (romacs-attach--in-maps '(romacs-attach-edit-map romacs-attach-view-map)
                                                     #'romacs-attach-edit-quit)
                             (lambda ()
                               (setq romacs-attach--edit-exit nil)
                               (when (buffer-live-p buffer)
                                 (with-current-buffer buffer
                                   (romacs-attach-delete-owned (mapcar #'cdr romacs-attach--removed))
                                   (setq romacs-attach--removed nil)
                                   (romacs-attach--select nil))))))))

(defun romacs-attach-delete-backward (fallback)
  "At ANCHOR's position with items, enter edit mode on the last chip;
else call FALLBACK, the host's own DEL command."
  (if (and romacs-attach-items (= (point) (marker-position (plist-get romacs-attach--tray :anchor))))
      (romacs-attach-edit)
    (call-interactively fallback)))

;;;; The viewer

;;;###autoload
(cl-defun romacs-attach-view (thing &key siblings context)
  "Show THING (an item or a local file) full size in the viewer, with
`n'/`p' over SIBLINGS.  CONTEXT is the tray host it came from, if any.
The viewer never takes focus; its keys are a transient map kept while
they are typed: any other key closes it and runs as usual."
  (setq romacs-attach--view (list :thing thing :siblings siblings :context context :zoom 1.0))
  (romacs-attach--view-show)
  (plist-put romacs-attach--view :exit
             (set-transient-map romacs-attach-view-map
                                (romacs-attach--in-maps '(romacs-attach-view-map) #'romacs-attach-view-quit)
                                (lambda () (when romacs-attach--view (romacs-attach-view-quit))))))

;;;; Mail and org: inline consumers

(declare-function mml-attach-file "mml" (file &optional type description disposition))
(declare-function mml-insert-tag "mml" (name &rest plist))
(declare-function mml-quote-region "mml" (beg end))
(declare-function org--dnd-local-file-handler "org" (url action &optional separator))

(defun romacs-attach--mail-insert (item _context)
  "Insert ITEM in a mail draft at point, as GNU's commands do: a text
snapshot (region, buffer, pasted text) as an inline text part quoted as
`mml-insert-buffer' quotes it, any other file through `mml-attach-file'
(inline for an image), an owned one made the user's file first."
  (require 'mml)
  (let ((caption (plist-get item :caption)))
    (if (memq (plist-get item :source) '(region buffer paste-text))
        (progn
          (apply #'mml-insert-tag 'part 'type "text/plain" 'disposition "inline"
                 (and caption (list 'description caption)))
          (let ((start (point))
                (end (copy-marker (point) t)))
            (insert-file-contents (plist-get item :path) nil 0 romacs-attach-snapshot-max)
            (mml-quote-region start end)
            (goto-char end)
            (unless (bolp) (insert "\n")))
          (insert "<#/part>\n")
          (romacs-attach-delete-owned (list item)))
      (let ((mime (plist-get item :mime)))
        (mml-attach-file (romacs-attach--users item) mime caption
                         (if (string-prefix-p "image/" mime) "inline" "attachment"))))))

(defvar org-yank-image-save-method)

(defun romacs-attach--org-insert (item _context)
  "Insert ITEM in an org buffer at point as org's own local-file drop
handler does, by `org-yank-dnd-method' and `org-yank-image-save-method'
\(a function's directory resolved first, which org's handler does not
do), attaching by `org-attach-method'.  An owned file becomes the user's
\(`romacs-attach-save-directory') first, so a link to it stays good."
  (require 'org)
  (let ((org-yank-image-save-method
         (if (functionp org-yank-image-save-method)
             (let ((directory (funcall org-yank-image-save-method)))
               (if (stringp directory) directory
                 (user-error "`org-yank-image-save-method' did not return a string: %S" directory)))
           org-yank-image-save-method)))
    (org--dnd-local-file-handler (concat "file://" (string-replace "%" "%25" (romacs-attach--users item)))
                                 'private "")))

(romacs-attach-define-consumer 'message
  :display "Mail" :style 'inline :rules '(("" file)) :insert #'romacs-attach--mail-insert)

(romacs-attach-define-consumer 'org
  :display "Org" :style 'inline :rules '(("" file)) :insert #'romacs-attach--org-insert)

;;;; A test host

(romacs-attach-define-consumer 'romacs-attach-test-host
  :display "The test host"
  :rules '(("\\`image/" image :max-edge 1568) ("\\`text/" text) ("" path)))

(defun romacs-attach-test-host-delete-backward ()
  "`DEL' in the test host: edit mode at the draft's start with chips."
  (interactive nil romacs-attach-test-host-mode)
  (romacs-attach-delete-backward #'delete-backward-char))

(defvar-keymap romacs-attach-test-host-mode-map
  :doc "Keys for attaching and editing files in the test host."
  "DEL" #'romacs-attach-test-host-delete-backward
  "C-c C-a" #'romacs-attach-file)

(define-derived-mode romacs-attach-test-host-mode text-mode "Attach test"
  "A composer with a tray of attachments above its draft."
  (romacs-attach-tray-setup :consumer 'romacs-attach-test-host :anchor (copy-marker (point-min))))

;;;###autoload
(defun romacs-attach-test-host ()
  "Show a composer-shaped buffer that takes attachments."
  (interactive)
  (pop-to-buffer-same-window (get-buffer-create "*attach test*"))
  (unless (derived-mode-p 'romacs-attach-test-host-mode) (romacs-attach-test-host-mode)))

;; Edit mode's and the viewer's keys are a transient map, which M-x would
;; leave: they are only ever typed.
(dolist (command '( romacs-attach-edit-next romacs-attach-edit-previous romacs-attach-edit-move-right
                    romacs-attach-edit-move-left romacs-attach-edit-remove romacs-attach-edit-undo
                    romacs-attach-edit-caption romacs-attach-edit-view romacs-attach-edit-open
                    romacs-attach-edit-quit romacs-attach-view-next romacs-attach-view-previous
                    romacs-attach-view-zoom-in romacs-attach-view-zoom-out romacs-attach-view-zoom-reset
                    romacs-attach-view-open romacs-attach-view-copy-path romacs-attach-view-quit))
  (put command 'completion-predicate #'ignore))

;; With the autoloads, so M-x does not offer them before this file loads,
;; and does not load it to ask.  `romacs-attach--here' says the same.
;;;###autoload
(put 'romacs-attach-file 'completion-predicate
     (lambda (_symbol buffer)
       (with-current-buffer buffer
         (or (bound-and-true-p romacs-attach--tray) (derived-mode-p 'message-mode 'org-mode)))))

;;;###autoload
(put 'romacs-attach-edit 'completion-predicate
     (lambda (_symbol buffer)
       (with-current-buffer buffer (bound-and-true-p romacs-attach-items))))

(provide 'romacs-attach)
;;; romacs-attach.el ends here
