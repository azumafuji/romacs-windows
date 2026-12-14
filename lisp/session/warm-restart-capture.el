;;; warm-restart-capture.el --- Classify buffers and capture their records  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Decide what each live buffer needs to survive a restart and turn that
;; decision into a record and any text blobs it references.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'desktop)
(require 'warm-restart-image)
(require 'warm-restart-paths)
(require 'warm-restart-kept-out)
(require 'warm-restart-gnosis)

(declare-function romacs--session-image-write "session_image.rs" (file form buffers))

(defvar uniquify-managed)

(defcustom warm-restart-buffer-properties '(hard)
  "Text properties carried with a buffer's text: those a mode cannot
rebuild, such as `hard' newlines the user typed."
  :group 'warm-restart
  :type '(repeat symbol))

(defcustom warm-restart-regenerable-buffers
  '("\\`\\*Messages\\*\\'" "\\`\\*Completions\\*\\'" "\\`\\*Help\\*\\'"
    "\\`\\*Warnings\\*\\'" "\\`\\*Backtrace\\*\\'" "\\`\\*Compile-Log\\*\\'"
    "\\`\\*Apropos\\*\\'" "\\`\\*Buffer List\\*\\'" "\\`\\*Ibuffer\\*\\'"
    "\\`\\*Romacs\\*\\'" "\\`\\*Warm Restart\\*\\'")
  "Regexps naming generated buffers that are not carried."
  :group 'warm-restart
  :type '(repeat regexp))

(defcustom warm-restart-text-modes '(text-mode prog-mode)
  "Mode families whose buffers without a file are carried as text, besides
`fundamental-mode' itself."
  :group 'warm-restart
  :type '(repeat symbol))

;;;; Classifying buffers

(defun warm-restart--blocker ()
  "Why the current buffer cannot be handed over now, or nil."
  (run-hook-with-args-until-success 'warm-restart-blocker-functions))

(defun warm-restart-unsaved-p ()
  "Non-nil when the current buffer holds unsaved text someone typed: a
modified file buffer, or a modified writable buffer.  Not a read-only
view its package fills (a mail search, the agent board), nor a widget
buffer, whose text is generated and whose widgets, which make it work,
can't be carried.  A process's buffer only in a comint mode, whose
process mark ends the output: when text follows the mark (narrowing
aside), input typed and not yet sent, or when the mark is not placed."
  (and (buffer-modified-p)
       (or buffer-file-name
           (and (not buffer-read-only)
                (not (memq 'widget-before-change before-change-functions))
                (let ((process (get-buffer-process (current-buffer))))
                  (or (not process)
                      (and (derived-mode-p 'comint-mode)
                           (let ((mark (process-mark process)))
                             (or (not (eq (marker-buffer mark) (current-buffer)))
                                 (< mark (1+ (buffer-size))))))))))
       t))

(defun warm-restart--handler ()
  "The desktop handler restoring the current buffer, or nil."
  (or (and desktop-save-buffer (cdr (assq major-mode desktop-buffer-mode-handlers)))
      (and (warm-restart--gnosis-view-descriptor) #'warm-restart--gnosis-restore-view)))

(defun warm-restart--regenerable ()
  "Why the current buffer is a view rebuilt by its package, or nil."
  (cond ((warm-restart-unsaved-p) nil)
        ((cl-some (lambda (re) (string-match-p re (buffer-name))) warm-restart-regenerable-buffers)
         "generated buffer")
        ((stringp warm-restart-regenerable) warm-restart-regenerable)
        (warm-restart-regenerable "view; its package reopens it")))

(defun warm-restart--text-mode-p ()
  "Non-nil when the current buffer's mode is carried as text."
  (or (eq major-mode 'fundamental-mode) (apply #'derived-mode-p warm-restart-text-modes)))

(defun warm-restart--classify ()
  "The current buffer's (STRATEGY . REASON), or nil for an internal buffer.
STRATEGY is `blocked', `file', `text', `indirect', `handler' or `dropped'."
  (let ((blocker (warm-restart--blocker))
        (process (get-buffer-process (current-buffer)))
        (base (buffer-base-buffer))
        regenerable left-out)
    (cond
     (blocker (cons 'blocked blocker))
     ((setq left-out (warm-restart-kept-out-reason)) (cons 'dropped left-out))
     ((string-prefix-p " " (buffer-name)) nil)
     (base (cond ((memq (car (with-current-buffer base (warm-restart--classify))) '(file text))
                  (cons 'indirect (format "indirect buffer of %s" (buffer-name base))))
                 ((and (not (with-current-buffer base (warm-restart-kept-out-reason))) (warm-restart--text-at-risk-p))
                  (cons 'text (format "indirect buffer of %s, which is not carried: its text is carried apart" (buffer-name base))))
                 (t (cons 'dropped (format "indirect buffer of %s, which is not carried" (buffer-name base))))))
     ;; A view of a file, whose text is not the file's.
     ((and buffer-file-name (not (buffer-modified-p)) (warm-restart--handler))
      (cons 'handler (format "%s restores its file" major-mode)))
     (buffer-file-name (cons 'file (if (buffer-modified-p) "unsaved text carried" "visits a file")))
     ((warm-restart--handler) (cons 'handler (format "%s restores it" major-mode)))
     ((setq regenerable (warm-restart--regenerable)) (cons 'dropped regenerable))
     ((warm-restart--shell-mode-p major-mode) (cons 'text (format "transcript of %s, whose shell ends" major-mode)))
     (process (cons 'dropped (format "process %s ends: processes are not carried yet" (process-name process))))
     ((warm-restart--text-mode-p) (cons 'text (format "%s text" major-mode)))
     ((warm-restart-unsaved-p) (cons 'text (format "edited %s view carried as text" major-mode)))
     (t (cons 'dropped (format "%s view; reopen it" major-mode))))))

(defun warm-restart--processes ()
  "Each live process, which ends with this one: (:process NAME :type TYPE
:buffer NAME :query FLAG)."
  (cl-loop for process in (process-list)
           when (process-live-p process)
           collect (list :process (process-name process) :type (process-type process)
                         :buffer (and (process-buffer process) (buffer-name (process-buffer process)))
                         :query (and (process-query-on-exit-flag process) t))))

(defun warm-restart--entries (plan strategy)
  "PLAN's buffer entries of STRATEGY."
  (cl-remove-if-not (lambda (e) (eq (plist-get e :strategy) strategy)) (plist-get plan :buffers)))

(defun warm-restart--fresh-plan (plan)
  "PLAN as `warm-restart-fresh' trims it: the buffers a reset leaves out
are not in it, carried nor listed as lost.  A blocked buffer stays, so
a reset refuses as a restart does."
  (if (not warm-restart-fresh)
      plan
    (plist-put (copy-sequence plan) :buffers
               (cl-remove-if-not (lambda (e)
                                   (or (plist-get e :unsaved)
                                       (with-current-buffer (plist-get e :buffer) (warm-restart--text-at-risk-p))
                                       (memq (plist-get e :strategy) '(blocked handler))
                                       (and (eq warm-restart-fresh 'buffers)
                                            (memq (plist-get e :strategy) '(file indirect)))))
                                 (plist-get plan :buffers)))))

;;;; Capturing a buffer

(defun warm-restart--carried-string (string)
  "STRING with only the `warm-restart-buffer-properties' that are data,
each secret's characters starred (`warm-restart--redacted')."
  (let ((out (warm-restart--redacted string)))
    (dolist (prop warm-restart-buffer-properties)
      (let ((pos 0))
        (while (< pos (length string))
          (let ((value (get-text-property pos prop string))
                (next (next-single-property-change pos prop string (length string))))
            (when (and value (warm-restart--portable-p value)) (put-text-property pos next prop value out))
            (setq pos next)))))
    out))

(defun warm-restart--portable-undo (list)
  "Undo LIST as data: (ENTRIES . CUT), CUT non-nil when an entry that is
not data ended it there.  Marker adjustments are dropped: no marker
survives anyway."
  (if (eq list t)
      (cons t nil)
    (let (out cut)
      (catch 'stop
        (dolist (entry list)
          (pcase entry
            (`(,(pred markerp) . ,_) nil)
            (`(,(and (pred stringp) text) . ,(and (pred integerp) pos))
             (push (cons (warm-restart--carried-string text) pos) out))
            (_ (if (warm-restart--portable-p entry) (push entry out) (setq cut t) (throw 'stop nil))))))
      (cons (nreverse out) cut))))

(defun warm-restart--property-runs ()
  "Return the runs of `warm-restart-buffer-properties' in the buffer.
Each run is (PROP BEG END VALUE).
A unibyte buffer has none: its bytes are not typed text."
  (save-restriction
    (widen)
    (cl-loop for prop in (and enable-multibyte-characters warm-restart-buffer-properties)
             nconc (let ((pos (point-min)) runs)
                     (while (< pos (point-max))
                       (let ((value (get-text-property pos prop))
                             (next (next-single-property-change pos prop nil (point-max))))
                         (when (and value (warm-restart--portable-p value)) (push (list prop pos next value) runs))
                         (setq pos next)))
                     (nreverse runs)))))

(defun warm-restart--minor-modes ()
  "The buffer's enabled local minor modes, but those
`desktop-minor-mode-table' says not to restore."
  (cl-remove-if (lambda (mode)
                  (let ((special (assq mode desktop-minor-mode-table)))
                    (and special (not (cadr special)))))
                local-minor-modes))

(defun warm-restart--locals ()
  "The buffer's values of `desktop-locals-to-save' that are data, each
secret's text starred (`warm-restart--strip')."
  (cl-loop for var in desktop-locals-to-save
           for value = (and (local-variable-p var) (warm-restart--strip (symbol-value var) t))
           when (and (local-variable-p var) (warm-restart--portable-p value))
           collect (cons var value)))

(defvar warm-restart--libraries nil
  "During a write, a table from each major mode to the library defining it:
`symbol-file' scans `load-history', so each mode is looked up once.")

(defun warm-restart--library (mode)
  "The base name of the library that defined MODE, or nil."
  (let ((cached (if warm-restart--libraries (gethash mode warm-restart--libraries 'none) 'none)))
    (if (not (eq cached 'none))
        cached
      (let ((library (let ((file (symbol-file mode 'defun))) (and (stringp file) (file-name-base file)))))
        (when warm-restart--libraries (puthash mode library warm-restart--libraries))
        library))))

(defun warm-restart--common ()
  "What every carried buffer records."
  (list :id (warm-restart--buffer-id) :name (buffer-name) :mode major-mode
        :library (warm-restart--library major-mode)
        :directory default-directory :point (point) :mark (mark t) :mark-active (and mark-active t)
        :mark-ring (mapcar #'marker-position (cl-remove-if-not #'marker-position mark-ring))
        :read-only buffer-read-only :uniquify (and (bound-and-true-p uniquify-managed) t)
        :narrowing (and (buffer-narrowed-p) (cons (point-min) (point-max)))
        :minor-modes (warm-restart--minor-modes) :locals (warm-restart--locals)))

(define-error 'warm-restart-secret "its text holds a secret")

(defun warm-restart--buffer-secret-p ()
  "Whether any part of the current buffer holds a secret, even if narrowed."
  (save-restriction
    (widen)
    (text-property-not-all (point-min) (point-max) 'romacs-secret nil)))

(defun warm-restart--add-blob (buffer blobs)
  "Add BUFFER to BLOBS, the cell (COUNT . BUFFERS), and return its index."
  (push buffer (cdr blobs))
  (1- (cl-incf (car blobs))))

(defun warm-restart--text-record (strategy blobs)
  "The record of the current buffer, carried by STRATEGY `file' or `text'.
Its text goes in the image when it is not the file's: push the buffer
onto BLOBS, a cell (COUNT . BUFFERS), and name its index."
  (let* ((undo (warm-restart--portable-undo buffer-undo-list))
         (carry (or (eq strategy 'text) (buffer-modified-p) (not (file-exists-p buffer-file-name)))))
    ;; Its text would go as it is, a secret's too, and its stars, would it
    ;; go starred, could come back in its file's buffer: a companion takes
    ;; it (`warm-restart--record-or-companion').
    (when (and carry (warm-restart--buffer-secret-p))
      (signal 'warm-restart-secret nil))
    (append (warm-restart--common)
            (list :strategy strategy :hash (buffer-hash) :size (buffer-size)
                  :modified (and (buffer-modified-p) t) :undo (car undo) :undo-cut (cdr undo)
                  :unibyte (not enable-multibyte-characters) :properties (warm-restart--property-runs))
            (and buffer-file-name
                 (list :file buffer-file-name :modtime (visited-file-modtime) :coding buffer-file-coding-system))
            (and carry (list :blob (warm-restart--add-blob (current-buffer) blobs))))))

(defun warm-restart--record (entry blobs)
  "The image record of plan ENTRY's buffer, or a `lost' entry when its data
is not portable."
  (with-current-buffer (plist-get entry :buffer)
    (pcase (plist-get entry :strategy)
      ((and (or 'file 'text) strategy) (warm-restart--text-record strategy blobs))
      ('indirect (append (warm-restart--common)
                         (list :strategy 'indirect
                               :base (with-current-buffer (buffer-base-buffer) (warm-restart--buffer-id)))))
      ('handler
       (let ((misc (cond ((functionp desktop-save-buffer)
                          (let ((desktop-dirname (warm-restart--directory)))
                            (warm-restart--strip (funcall desktop-save-buffer desktop-dirname) t)))
                         ((warm-restart--gnosis-view-descriptor)))))
         (if (warm-restart--portable-p misc)
             (append (warm-restart--common) (list :strategy 'handler :misc misc :file buffer-file-name))
           (list :lost (buffer-name) :reason (format "%s data is not portable" major-mode))))))))

;;;; Capturing the session

(defun warm-restart--text-at-risk-p ()
  "Whether the current buffer's text is nowhere else: typed and not saved
\(`warm-restart-unsaved-p'), or a file's whose file is gone, or may be:
its existence could not be checked."
  (or (warm-restart-unsaved-p)
      (and buffer-file-name (condition-case nil (not (file-exists-p buffer-file-name)) (error t)))))

(defun warm-restart--failure (condition)
  "CONDITION as an image or a refusal may name it: its kind's message,
never its data, which may hold the text it failed on, a secret too."
  (format "%s" (or (get (car condition) 'error-message) (car condition))))

(defvar warm-restart--staging nil
  "During a write, a cell whose car lists the staging buffers made for its
blobs (`warm-restart--starred-copy'), killed once it is written.")

(defun warm-restart--starred-copy (buffer)
  "A staging buffer holding BUFFER's whole text, each secret's characters
starred one for one (`warm-restart--redacted')."
  (let ((stage (generate-new-buffer " *warm-restart staged*" t))
        (text (with-current-buffer buffer (save-restriction (widen) (buffer-string)))))
    (when warm-restart--staging (push stage (car warm-restart--staging)))
    (with-current-buffer stage
      (set-buffer-multibyte (buffer-local-value 'enable-multibyte-characters buffer))
      (insert (warm-restart--redacted text)))
    stage))

(defun warm-restart--companion (buffer label header blobs)
  "A text record carrying BUFFER's whole text under BUFFER's id, so what
pointed to BUFFER points to it: \"NAME (LABEL)\" in `fundamental-mode',
HEADER its header line, visiting no file, so any reader, an older one
included, brings it back as plain text.  Text holding a secret goes as
a starred copy (`warm-restart--starred-copy'); BUFFER itself is the blob
otherwise.  The blob is taken in BLOBS once the record is whole."
  (let* ((secret (with-current-buffer buffer (warm-restart--buffer-secret-p)))
         (blob (if secret (warm-restart--starred-copy buffer) buffer))
         (record (with-current-buffer blob
                   (list :id (with-current-buffer buffer (warm-restart--buffer-id))
                         :name (format "%s (%s)" (buffer-name buffer) label) :companion (buffer-name buffer)
                         :strategy 'text :mode 'fundamental-mode
                         :directory (buffer-local-value 'default-directory buffer)
                         :point (with-current-buffer buffer (point))
                         :hash (buffer-hash) :size (buffer-size) :unibyte (not enable-multibyte-characters)
                         :modified t :read-only nil
                         :locals (list (cons 'header-line-format header))))))
    (plist-put record :blob (warm-restart--add-blob blob blobs))))

(defun warm-restart--companion-why (strategy)
  "Why the current buffer, planned as STRATEGY, goes as a companion
\(`warm-restart--companion'), as (LABEL . HEADER), or nil: a shell's
transcript, whose input boundary no restored buffer knows, or an
indirect buffer whose base is not carried."
  (when (memq strategy '(file text))
    (cond ((warm-restart--shell-mode-p major-mode)
           (cons "transcript" (warm-restart--transcript-header major-mode)))
          ((buffer-base-buffer)
           (cons "carried text" (format "Text of %s, whose base buffer %s is not carried"
                                        (buffer-name) (buffer-name (buffer-base-buffer))))))))

(defun warm-restart--record-or-companion (entry blobs)
  "ENTRY's record, or a companion carrying its buffer's whole text
\(`warm-restart--companion'): when `warm-restart--companion-why' says
why, when the text the record would carry holds a secret
\(`warm-restart-secret'), or when the record cannot be made or its
handler's data is not portable while the text is at risk
\(`warm-restart--text-at-risk-p').  An
indirect buffer of a companion's buffer is left out: its text goes with
it.  A failed capture with no text at risk is a lost entry, marked so
the restore names it.  Signal `warm-restart-blocked' only when text at
risk cannot be carried even so: one buffer never stops the image
otherwise, and text at risk is never lost quietly."
  (let* ((buffer (plist-get entry :buffer)) (base (buffer-base-buffer buffer))
         (why (with-current-buffer buffer (warm-restart--companion-why (plist-get entry :strategy))))
         (failed nil) (count (car blobs)) (taken (cdr blobs))
         (companion (lambda (label header)
                      (condition-case err (warm-restart--companion buffer label header blobs)
                        (error (signal 'warm-restart-blocked
                                       (list (format "%s: cannot be saved, nor its text: %s"
                                                     (plist-get entry :name) (warm-restart--failure err)))))))))
    (cond
     (why (funcall companion (car why) (cdr why)))
     ((and base (eq (plist-get entry :strategy) 'indirect)
           (with-current-buffer base (warm-restart--companion-why (car (warm-restart--classify)))))
      (list :lost (plist-get entry :name) :reason (format "its text is carried with %s's" (buffer-name base))))
     (t
      (let ((record (condition-case err (warm-restart--record entry blobs)
                      (warm-restart-secret
                       (setq failed 'secret)
                       nil)
                      (error (setq failed (warm-restart--failure err))
                             ;; Text it took before it failed is never written.
                             (setcar blobs count) (setcdr blobs taken)
                             nil))))
        (cond ((and record (not (plist-member record :lost))) record)
              ;; Text the record would carry holds a secret: it goes starred.
              ((eq failed 'secret)
               (funcall companion "carried text" (format "Text of %s, its secrets starred" (plist-get entry :name))))
              ((not (with-current-buffer buffer (warm-restart--text-at-risk-p)))
               (append (or record (list :lost (plist-get entry :name) :reason (format "cannot be saved: %s" failed)))
                       (list :failed t)))
              (t (funcall companion "carried text"
                          (format "Text carried from %s, whose own record could not be saved: %s"
                                  (plist-get entry :name) (or failed (plist-get record :reason)))))))))))

(defun warm-restart--based (records)
  "RECORDS with each indirect one whose base none of them is a lost entry:
an image names no base it lacks.  Its base was left out with no text at
risk, and it shares that text."
  (let ((ids (cl-loop for r in records unless (plist-member r :lost) collect (plist-get r :id))))
    (mapcar (lambda (r)
              (if (and (eq (plist-get r :strategy) 'indirect) (not (member (plist-get r :base) ids)))
                  (list :lost (plist-get r :name) :reason "its base buffer could not be saved")
                r))
            records)))

(defun warm-restart--name-companions (records)
  "RECORDS with each companion's (`warm-restart--companion') name made
free of every other record's and of every buffer's a companion carries,
and the renames of the windows that showed those buffers, as (RECORDS
. RENAMES)."
  (let ((taken (make-hash-table :test #'equal)) renames)
    (dolist (record records) (puthash (or (plist-get record :companion) (plist-get record :name)) t taken))
    (cons (mapcar (lambda (record)
                    (if (not (plist-get record :companion))
                        record
                      (let ((name (warm-restart--free-name (plist-get record :name) (lambda (n) (gethash n taken)))))
                        (puthash name t taken)
                        (push (cons (plist-get record :companion) name) renames)
                        (plist-put (copy-sequence record) :name name))))
                  records)
          renames)))

(defun warm-restart--write-records (file entries capture assemble)
  "Write ENTRIES to FILE and return the image form.
CAPTURE takes a plan entry and the blob list.  ASSEMBLE takes the
resulting records and window renames.  Both session images and idle
checkpoints discard temporary copies even when a write fails."
  (let ((blobs (cons 0 nil))
        (warm-restart--staging (list nil))
        (warm-restart--libraries (make-hash-table :test #'eq)))
    (unwind-protect
        (let* ((records (mapcar (lambda (entry) (funcall capture entry blobs)) entries))
               (named (warm-restart--name-companions records))
               (form (funcall assemble (warm-restart--based (car named)) (cdr named))))
          (romacs--session-image-write file (warm-restart--print form) (nreverse (cdr blobs)))
          form)
      (mapc #'kill-buffer (car warm-restart--staging)))))

(provide 'warm-restart-capture)
;;; warm-restart-capture.el ends here
