;;; warm-restart-windows.el --- Rebuild the window layout and buffer histories  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Rebuild the saved splits and buffer histories using the buffers that
;; survived restore.  Reapply the layout when the frame changes size.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'warm-restart-image)

(declare-function romacs--lead-buffer-list "buffer_names.rs" (buffers))

(defun warm-restart--frames ()
  "The window state of each frame that is not a child frame, selected first."
  (let ((frames (cons (selected-frame) (delq (selected-frame) (frame-list)))))
    (cl-loop for frame in frames
             when (and (frame-live-p frame) (not (frame-parameter frame 'parent-frame))
                       (not (eq (frame-parameter frame 'minibuffer) 'only)))
             collect (list :selected (eq frame (selected-frame))
                           :state (warm-restart--strip (window-state-get (frame-root-window frame) t))))))

(defun warm-restart--renamed-in (tree renames)
  "TREE, a window state or a list of them, with each buffer name in
RENAMES, an alist (OLD . NEW), renamed: a leaf's buffer and the entries
of its previous and next buffers."
  (cond ((and (consp tree) (eq (car tree) 'buffer) (consp (cdr tree)) (assoc (cadr tree) renames))
         (cons 'buffer (cons (cdr (assoc (cadr tree) renames)) (warm-restart--renamed-in (cddr tree) renames))))
        ((and (consp tree) (memq (car tree) '(prev-buffers next-buffers)))
         (cons (car tree) (mapcar (lambda (entry)
                                    (cond ((and (stringp entry) (assoc entry renames)) (cdr (assoc entry renames)))
                                          ((and (consp entry) (assoc (car entry) renames))
                                           (cons (cdr (assoc (car entry) renames)) (cdr entry)))
                                          (t entry)))
                                  (cdr tree))))
        ((consp tree) (cons (warm-restart--renamed-in (car tree) renames) (warm-restart--renamed-in (cdr tree) renames)))
        (t tree)))

(defun warm-restart--shown (form)
  "The names of the buffers FORM's windows show."
  (let ((names nil))
    (cl-labels ((walk (x) (when (consp x)
                            (if (and (eq (car x) 'buffer) (stringp (car-safe (cdr x))))
                                (push (cadr x) names)
                              (walk (car x))
                              (walk (cdr x))))))
      (dolist (frame (plist-get form :frames)) (walk (plist-get frame :state))))
    names))

(defun warm-restart--split (form records)
  "RECORDS as (SHOWN . UNSEEN), each in restore order: those FORM's
windows show, with the buffers they are indirect to, and the rest."
  (let* ((names (warm-restart--shown form))
         (shown (cl-remove-if-not (lambda (record) (member (plist-get record :name) names)) records))
         (bases (cl-loop for record in shown
                         when (eq (plist-get record :strategy) 'indirect) collect (plist-get record :base)))
         (shown (cl-remove-if-not (lambda (record) (or (memq record shown) (member (plist-get record :id) bases)))
                                  records)))
    (cons (warm-restart--ordered shown)
          (warm-restart--ordered (cl-remove-if (lambda (record) (memq record shown)) records)))))

(defun warm-restart--order (records buffers)
  "Put the restored buffers first in the buffer list, in RECORDS' order,
which was the old buffer list's, as one change."
  (romacs--lead-buffer-list (delq nil (mapcar (lambda (r) (gethash (plist-get r :id) buffers)) records))))

(defun warm-restart--names (records buffers)
  "A table from each record's old name to (BUFFER . OWNED), its restored
buffer and whether a handler rebuilt that buffer's text."
  (let ((names (make-hash-table :test #'equal)))
    (dolist (record records)
      (when-let* ((buffer (gethash (plist-get record :id) buffers)))
        (puthash (plist-get record :name) (cons buffer (eq (plist-get record :strategy) 'handler)) names)))
    names))

;;;; Restoring the window tree

(defun warm-restart--previous-leaf (leaf buffer prev)
  "Show PREV in LEAF instead of its missing BUFFER, at PREV's positions."
  (mapcar (lambda (item)
            (if (eq item buffer)
                `(buffer ,(car prev) ,@(mapcar (lambda (prop)
                                                (pcase (car-safe prop)
                                                  ('start (cons 'start (nth 1 prev)))
                                                  ('point (cons 'point (nth 2 prev)))
                                                  (_ prop)))
                                              (cddr buffer)))
              item))
          leaf))

(defun warm-restart--live-leaf (leaf names)
  "Window state LEAF with its buffers renamed by NAMES, a table from old
names to (BUFFER . OWNED).  A window on an OWNED buffer, whose handler
rebuilt its text, shows the buffer's own point from its beginning
\(redisplay scrolls to point): the carried start and point were the old
text's, and a state with no start would leave the window's start marker
pointing nowhere, where `pos-visible-in-window-p' and `posn-at-point'
signal.  A leaf whose buffer is gone shows its first live previous
buffer."
  (let* ((rename (lambda (name) (let ((buffer (car (gethash name names))))
                                  (cond ((buffer-live-p buffer) (buffer-name buffer))
                                        ((get-buffer name) name)))))
         (own-point (lambda (name props)
                      (let ((entry (gethash name names)))
                        (if (and (cdr entry) (buffer-live-p (car entry)))
                            (with-current-buffer (car entry)
                              (append (list (cons 'start (point-min)) (cons 'point (point)))
                                      (cl-remove-if (lambda (p) (memq (car-safe p) '(point start))) props)))
                          props))))
         (leaf (mapcar (lambda (item)
                         (pcase item
                           (`(buffer ,name . ,props)
                            `(buffer ,(or (funcall rename name) name) ,@(funcall own-point name props)))
                           (`(,(and (or 'prev-buffers 'next-buffers) key) . ,entries)
                            ;; An entry is (NAME START POINT), or a bare name.
                            (cons key (cl-loop for entry in entries
                                               for live = (funcall rename (if (consp entry) (car entry) entry))
                                               when live collect (if (consp entry) (cons live (cdr entry)) live))))
                           (_ item)))
                       leaf))
         (buffer (assq 'buffer leaf)))
    (if (or (null buffer) (get-buffer (cadr buffer)))
        leaf
      (if-let* ((prev (cadr (assq 'prev-buffers leaf))))
          (warm-restart--previous-leaf leaf buffer prev)
        leaf))))

(defun warm-restart--live-tree (tree names)
  "Window state TREE with `warm-restart--live-leaf' applied to its leaves."
  (pcase (car-safe tree)
    ('leaf (warm-restart--live-leaf tree names))
    ((or 'hc 'vc) (mapcar (lambda (node) (warm-restart--live-tree node names)) tree))
    (_ tree)))

(defvar window-restore-killed-buffer-windows)

(defun warm-restart--put-frame (frame state)
  "Lay window STATE out in FRAME."
  (let ((window-restore-killed-buffer-windows t))
    (window-state-put state (frame-root-window frame) 'safe)))

(defun warm-restart--put-again-on-resize (frame state saved)
  "Lay STATE out in FRAME again if its size changes before the first
command: a new window gets its size from the compositor only after
startup, and the layout's sizes were the old frame's.  SAVED is the
image's state, for the windows' histories (`warm-restart--put-noted')."
  (let ((size (list (frame-pixel-width frame) (frame-pixel-height frame)))
        again stop)
    (setq stop (lambda ()
                 (remove-hook 'window-size-change-functions again)
                 (remove-hook 'pre-command-hook stop))
          again (lambda (changed)
                  (when (and (eq changed frame) (frame-live-p frame)
                             (not (equal size (list (frame-pixel-width frame) (frame-pixel-height frame)))))
                    (funcall stop)
                    (warm-restart--put-noted frame state saved))))
    (add-hook 'window-size-change-functions again)
    (add-hook 'pre-command-hook stop)))

(defvar warm-restart--histories nil
  "Each window a restore laid out before all its buffers were back, with
the buffers it had shown before and after as its image saved them:
\(WINDOW PREV NEXT), put back once they are (`warm-restart--restore-histories').")

(defvar warm-restart--history-names nil
  "Once a restore laid out early has every buffer back, its names
\(`warm-restart--names'): a layout put again
\(`warm-restart--put-again-on-resize') gives its windows their histories
at once.")

(defun warm-restart--put-noted (frame state saved)
  "Lay STATE out in FRAME and note the histories SAVED, its image's state,
gave its windows; give them those now when every buffer is back."
  (warm-restart--put-frame frame state)
  (warm-restart--note-histories frame saved)
  (when warm-restart--history-names (warm-restart--restore-histories warm-restart--history-names)))

(defun warm-restart--leaves (tree)
  "The leaves of window state TREE, in window order."
  (cond ((eq (car-safe tree) 'leaf) (list tree))
        ((memq (car-safe tree) '(vc hc)) (cl-mapcan #'warm-restart--leaves (cl-remove-if-not #'consp (cdr tree))))))

(defun warm-restart--note-histories (frame state)
  "Note the buffer histories window STATE gave FRAME's windows, in order."
  (let ((windows (window-list frame 'never (frame-first-window frame)))
        (leaves (warm-restart--leaves (cdr state))))
    (when (= (length windows) (length leaves))
      (cl-loop for window in windows for leaf in leaves
               do (push (list window (alist-get 'prev-buffers (cdr leaf)) (alist-get 'next-buffers (cdr leaf)))
                        warm-restart--histories)))))

(defun warm-restart--restore-histories (names)
  "Give each window laid out early the buffers it had shown before and
after that are back now (NAMES, `warm-restart--names''s), after those it
showed since."
  (let ((buffer-of (lambda (name) (let ((buffer (car (gethash name names)))) (and (buffer-live-p buffer) buffer)))))
    (pcase-dolist (`(,window ,prev ,next) warm-restart--histories)
      (when (window-live-p window)
        (let ((had (window-prev-buffers window)))
          (set-window-prev-buffers
           window (append had (cl-loop for (name start point) in prev
                                       for buffer = (funcall buffer-of name)
                                       when (and buffer (not (assq buffer had)) (not (eq buffer (window-buffer window))))
                                       collect (list buffer (warm-restart--marker buffer (or start 1))
                                                     (warm-restart--marker buffer (or point 1)))))))
        (let ((had (window-next-buffers window)))
          (set-window-next-buffers
           window (append had (cl-loop for entry in next
                                       for buffer = (funcall buffer-of (if (consp entry) (car entry) entry))
                                       when (and buffer (not (memq buffer had))) collect buffer)))))))
  (setq warm-restart--histories nil))

(defun warm-restart--restore-frames (frames names)
  "Lay out FRAMES' window states; NAMES is `warm-restart--live-leaf''s.
The first frame's goes in the selected frame; another needs a new frame."
  (cl-loop for spec in frames
           for first = t then nil
           for frame = (if first (selected-frame) (ignore-errors (make-frame)))
           for state = (let ((state (plist-get spec :state)))
                         (cons (car state) (warm-restart--live-tree (cdr state) names)))
           if (frame-live-p frame)
           do (warm-restart--put-noted frame state (plist-get spec :state))
           and do (warm-restart--put-again-on-resize frame state (plist-get spec :state))
           else do (push (list :frame (1+ (length warm-restart--problems)) :reason "no frame for its windows")
                         warm-restart--problems)))

(defun warm-restart--marker (buffer pos)
  "A marker at POS in BUFFER, or nil when BUFFER is not live."
  (and (buffer-live-p buffer) (with-current-buffer buffer (copy-marker (min pos (1+ (buffer-size)))))))

(defun warm-restart--show-windows (form records buffers)
  "Order BUFFERS by RECORDS and lay out FORM's windows, recording failures."
  (warm-restart--order records buffers)
  (condition-case err
      (warm-restart--restore-frames (plist-get form :frames) (warm-restart--names records buffers))
    (error (push (list :frame 1 :reason (error-message-string err)) warm-restart--problems))))

(provide 'warm-restart-windows)
;;; warm-restart-windows.el ends here
