;;; warm-restart-buffer.el --- Restore a buffer and wake its deferred modes  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Recreate one buffer from its record.  A buffer can recover its contents
;; before the packages that provide its modes have loaded.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'desktop)
(require 'warm-restart-image)
(require 'warm-restart-paths)
(require 'warm-restart-handler)
(require 'warm-restart-text)

(defvar vc-follow-symlinks)

(defvar warm-restart--defer nil
  "Non-nil while a record no window shows is restored: its buffer's modes
wait until it is shown (`warm-restart--wake').")

(defvar-local warm-restart--deferred nil
  "In a buffer restored unseen, (RECORD . FILE): RECORD's major mode,
minor modes and locals wait for it to be shown; FILE non-nil when it
visits a file whose own mode, local variables and `find-file-hook' wait
too.")

(defvar warm-restart--deferred-buffers nil
  "The buffers restored unseen whose modes wait, newest first.")

(defvar warm-restart--wake-timer nil
  "The idle timer that gives the next unseen buffer its modes, or nil.")

(defvar warm-restart-lock-pending nil
  "Buffer-local, set: lock this buffer's file at its next edit though it is
modified.  GNU locks only at the first edit of an unmodified buffer; a
restored buffer is modified already, so a lock another editor held at the
restore would never be asked about.  lisp/vm/insdel.el locks while this
is local and removes it once `lock-file' returns; a refusal refuses the
edit and the next one asks again.  Permanent: a change of major mode
leaves the buffer modified, so it must keep the pending lock too.")
(put 'warm-restart-lock-pending 'permanent-local t)

(defvar-local warm-restart--transcript-of nil
  "The shell mode this buffer's restored transcript came from, or nil.")

(defun warm-restart--follow-symlinks ()
  "`vc-follow-symlinks' for a buffer restored or woken with no one to ask:
`ask' follows nothing, so the buffer stays the file its image names."
  (let ((follow (bound-and-true-p vc-follow-symlinks)))
    (unless (eq follow 'ask) follow)))

;;;; Restoring a buffer

(defun warm-restart--load-mode (mode library)
  "Make MODE defined and its library loaded (an autoload counts as not
loaded: the library may register MODE's desktop handler), from LIBRARY,
where it was defined, if need be."
  (when (and mode (fboundp mode)) (desktop-load-file mode))
  (when (and mode (not (fboundp mode)) library)
    (with-demoted-errors "warm-restart: %S" (load library t t)))
  (when (and mode (not (fboundp mode))) (desktop-load-file mode)))

(declare-function hexl-mode "hexl" (&optional arg))

(defun warm-restart--set-mode (record &optional force)
  "Put the current buffer in RECORD's major mode (even when already active if
FORCE).  A shell's mode gives `fundamental-mode' and marks it a transcript
\(`warm-restart--transcript-of') for images written before transcripts."
  (let ((mode (plist-get record :mode)))
    (warm-restart--load-mode mode (plist-get record :library))
    (cond ((warm-restart--shell-mode-p mode)
           (fundamental-mode)
           (setq warm-restart--transcript-of mode)
           (unless (warm-restart--transcript-name-p (buffer-name))
             (rename-buffer (warm-restart--transcript-name (buffer-name) #'get-buffer))))
          ((and (eq mode 'hexl-mode) (plist-get record :blob)) (hexl-mode 0))
          ((or force (not (eq major-mode mode)))
           (funcall (if (and mode (fboundp mode)) mode #'fundamental-mode))))))

(defun warm-restart--apply-modes (record)
  "Enable RECORD's minor modes the mode did not, and set its locals.  A
restored transcript takes none of its shell's, only a header naming it."
  (if warm-restart--transcript-of
      (setq-local header-line-format (warm-restart--transcript-header warm-restart--transcript-of))
    (warm-restart--apply-minor-modes-and-locals record)))

(defun warm-restart--apply-minor-modes-and-locals (record)
  "Enable RECORD's minor modes the mode did not, and set its locals."
  (dolist (mode (plist-get record :minor-modes))
    (unless (memq mode local-minor-modes)
      (desktop-load-file mode)
      (let ((handler (cdr (assq mode desktop-minor-mode-handlers))))
        (with-demoted-errors "warm-restart: %S"
          (cond (handler (funcall handler (plist-get record :locals)))
                ((functionp mode) (funcall mode 1)))))))
  (pcase-dolist (`(,var . ,value) (plist-get record :locals))
    (set (make-local-variable var) value)))

(defun warm-restart--apply-common (record)
  "Apply RECORD's positions, directory and read-only flag."
  (let ((clamp (lambda (n) (and n (max (point-min) (min n (1+ (buffer-size))))))))
    (widen)
    (setq default-directory (plist-get record :directory))
    (when-let* ((mark (funcall clamp (plist-get record :mark)))) (set-marker (mark-marker) mark))
    (setq mark-ring (mapcar (lambda (n) (copy-marker (funcall clamp n))) (plist-get record :mark-ring)))
    (when (plist-get record :mark-active) (setq mark-active t))
    (goto-char (funcall clamp (plist-get record :point)))
    (when-let* ((narrowing (plist-get record :narrowing)))
      (narrow-to-region (funcall clamp (car narrowing)) (funcall clamp (cdr narrowing))))
    (setq buffer-read-only (plist-get record :read-only))))

(defun warm-restart--initialize-modes (record text file-mode)
  "Initialize RECORD's modes on TEXT, visiting in FILE-MODE first when requested."
  (if warm-restart--defer
      (warm-restart--defer-modes record file-mode)
    (let ((buffer (current-buffer)) (force (eq (plist-get record :strategy) 'text)))
      (warm-restart--preserve-edits
       text (plist-get record :properties)
       (lambda ()
         (when (and text file-mode)
           (save-current-buffer (normal-mode t) (run-hooks 'find-file-hook)))
         (when (buffer-live-p buffer)
           (let ((inhibit-read-only (or force inhibit-read-only)))
             (warm-restart--set-mode record force))
           (warm-restart--apply-modes record))))
      (unless (buffer-live-p buffer) (error "Buffer killed while restoring its modes")))))

(defun warm-restart--restore-file (record blobs)
  "Visit RECORD's file, put its carried text back, and return the buffer.
A buffer with carried text keeps the old visited-file modtime, so saving
over a file changed on disk still asks.  A clean file's text lives on
disk, or in a live buffer still visiting it: with neither, it is
reported, not restored empty."
  (unless (or (plist-get record :blob) (file-exists-p (plist-get record :file))
              (get-file-buffer (plist-get record :file)))
    (error "%s no longer exists" (plist-get record :file)))
  (let* ((enable-local-variables :safe) (large-file-warning-threshold nil)
         (text (warm-restart--carried-text record blobs))
         (file-mode (not (plist-get record :transcript-of)))
         (buffer (if (and (not warm-restart--defer) (not text) file-mode)
                     (find-file-noselect (plist-get record :file) t (plist-get record :unibyte))
                   ;; Unseen, transcript, or carried text: modes wait for final text.
                   (let ((auto-mode-alist nil) (magic-mode-alist nil) (magic-fallback-mode-alist nil)
                         (interpreter-mode-alist nil) (enable-local-variables nil) (find-file-hook nil))
                     (find-file-noselect (plist-get record :file) t (plist-get record :unibyte))))))
    (with-current-buffer buffer
      (when-let* ((coding (plist-get record :coding)))
        (when (coding-system-p coding) (set-buffer-file-coding-system coding t t)))
      (when text
        (warm-restart--put-text text (plist-get record :unibyte))
        (set-buffer-modified-p (plist-get record :modified))
        (ignore-errors (set-visited-file-modtime (plist-get record :modtime)))
        (when (plist-get record :modified) (setq-local warm-restart-lock-pending t)))
      (warm-restart--put-properties (plist-get record :properties))
      (warm-restart--initialize-modes record text file-mode)
      (when text (set-buffer-modified-p (plist-get record :modified)))
      (warm-restart--apply-common record)
      (when (and (warm-restart--put-undo record) (plist-get record :undo))
        (push (list :buffer (plist-get record :name) :reason "file changed on disk; reopened, undo dropped")
              warm-restart--problems))
      (unless (or (equal (buffer-name) (plist-get record :name)) (plist-get record :uniquify))
        (rename-buffer (plist-get record :name) t)))
    buffer))

(defun warm-restart--restore-text (record blobs)
  "Recreate RECORD's buffer from its carried text and return it."
  (with-current-buffer (get-buffer-create (plist-get record :name))
    (setq default-directory (plist-get record :directory))
    (let ((text (warm-restart--carried-text record blobs)))
      (warm-restart--put-text text (plist-get record :unibyte))
      (warm-restart--put-properties (plist-get record :properties))
      (warm-restart--initialize-modes record text nil))
    (set-buffer-modified-p (plist-get record :modified))
    (warm-restart--apply-common record)
    (warm-restart--put-undo record)
    (current-buffer)))

(defun warm-restart--restore-indirect (record buffers)
  "Recreate RECORD's indirect buffer of its restored base in BUFFERS."
  (let ((base (gethash (plist-get record :base) buffers)))
    (unless (buffer-live-p base) (error "Its base buffer was not restored"))
    (with-current-buffer (make-indirect-buffer base (generate-new-buffer-name (plist-get record :name)) nil t)
      (let ((inhibit-read-only t) (inhibit-modification-hooks t))
        (warm-restart--initialize-modes record nil nil))
      (warm-restart--apply-common record)
      (current-buffer))))

(defun warm-restart--restore-handler (record buffers)
  "Recreate RECORD through its desktop handler, recording declines in BUFFERS."
  (warm-restart--load-mode (plist-get record :mode) (plist-get record :library))
  (when-let* ((result (warm-restart--call-desktop-handler record (warm-restart--directory) buffers)))
    (with-current-buffer result
      (unless (equal (buffer-name) (plist-get record :name)) (rename-buffer (plist-get record :name) t))
      (warm-restart--apply-modes record)
      (when-let* ((point (plist-get record :point))) (goto-char (min point (point-max))))
      (setq buffer-read-only (plist-get record :read-only)))
    result))

(defun warm-restart--rescued-text (record blobs condition)
  "What a rescue buffer of RECORD holds after CONDITION: its carried text,
or its handler's saved data printed, or nil."
  (or (warm-restart--carried-text record blobs)
      (and (plist-get record :misc)
           (format ";; %s could not restore this buffer: %s\n;; What it saved:\n%s\n"
                   (plist-get record :mode) (error-message-string condition)
                   (let ((print-length nil) (print-level nil)) (pp-to-string (plist-get record :misc)))))))

(defun warm-restart--rescue (record blobs condition)
  "After CONDITION, put RECORD's carried text, or its handler's saved data,
in a new fundamental-mode buffer so it is never lost; return that buffer,
or nil when there is neither."
  (when-let* ((text (warm-restart--rescued-text record blobs condition)))
    (with-current-buffer (generate-new-buffer (plist-get record :name))
      (warm-restart--put-text text (plist-get record :unibyte))
      (when (and (plist-get record :file) (plist-get record :blob)) (setq buffer-file-name (plist-get record :file)))
      (set-buffer-modified-p t)
      (setq default-directory (plist-get record :directory))
      (push (list :buffer (plist-get record :name) :text t
                  :reason (format "restored as plain text: %s" (error-message-string condition)))
            warm-restart--problems)
      (current-buffer))))

(defun warm-restart--made-buffer (record)
  "The buffer RECORD's restore makes or reuses, if it exists."
  (or (and (plist-get record :file) (find-buffer-visiting (plist-get record :file)))
      (get-buffer (plist-get record :name))))

(defun warm-restart--discard (buffer)
  "Kill BUFFER, half made by a failed restore, without asking."
  (with-current-buffer buffer (set-buffer-modified-p nil))
  (let ((kill-buffer-query-functions nil) (kill-buffer-hook nil)) (kill-buffer buffer)))

(defun warm-restart--beside (record blobs existing)
  "EXISTING, a buffer edited here before RECORD's turn in the restore came,
which keeps its edits; RECORD's carried text goes in a new buffer beside
it, and the problem names both."
  (when-let* ((text (warm-restart--carried-text record blobs)))
    (with-current-buffer (generate-new-buffer (format "%s (restored)" (plist-get record :name)))
      (warm-restart--put-text text (plist-get record :unibyte))
      (setq default-directory (plist-get record :directory))
      (push (list :buffer (plist-get record :name) :text t
                  :reason (format "edited in %s before its turn in the restore, which kept the edits; the carried text is in %s"
                                  (buffer-name existing) (buffer-name)))
            warm-restart--problems)))
  existing)

;;;; Transcripts in older images

(defun warm-restart--prepare (form)
  "FORM's records, ready to restore.  An image written before shells were
carried as transcripts (no `:transcripts') may name a shell's mode for a
file, text or indirect buffer: each such record carries `:legacy-names',
a table of the image's names shared by them all, for
`warm-restart--legacy-destination' to choose its buffer's name from at
its own turn, before its buffer is made."
  (let ((records (plist-get form :buffers)))
    (if (plist-get form :transcripts)
        records
      (let ((names (make-hash-table :test #'equal)))
        (dolist (record records) (puthash (plist-get record :name) t names))
        (mapcar (lambda (record)
                  (if (memq (plist-get record :strategy) '(file text indirect))
                      (plist-put (copy-sequence record) :legacy-names names)
                    record))
                records)))))

(defun warm-restart--legacy-destination (record)
  "RECORD, or, for a record of an older image (`:legacy-names') whose mode
is a shell's, the record under its transcript's name, which no record of
the image nor a live buffer has: its buffer is made under that name, so
it never lands in a live shell nor waits unseen under the shell's name.
A mode not loaded yet is loaded here with each parent not loaded yet, at
the record's own turn and within its passive restore, to know it; one
that cannot be resolved so is taken for a shell's.  Either way the record
is its transcript's (`warm-restart--inert-record'): nothing retries the
mode."
  (let ((names (plist-get record :legacy-names)) (mode (plist-get record :mode)))
    (if (not (and names mode (symbolp mode)))
        record
      (let ((inert (or (memq mode warm-restart--shell-modes)
                       (not (condition-case nil (warm-restart--mode-resolved-p mode (plist-get record :library))
                              (error nil)))
                       (warm-restart--shell-mode-p mode))))
        (if (not inert)
            record
          (let ((name (warm-restart--transcript-name (plist-get record :name)
                                                     (lambda (n) (or (gethash n names) (get-buffer n))))))
            (puthash name t names)
            (plist-put (warm-restart--inert-record record mode) :name name)))))))

(defun warm-restart--inert-record (record mode)
  "RECORD as the record of a transcript of a MODE buffer: `fundamental-mode',
no library, minor modes or uniquify, its locals only the header naming
MODE, `:transcript-of' MODE."
  (let ((record (copy-sequence record)))
    (dolist (pair `((:mode . fundamental-mode) (:library . nil) (:minor-modes . nil) (:transcript-of . ,mode) (:uniquify . nil)
                    (:locals . ((header-line-format . ,(warm-restart--transcript-header mode))))))
      (setq record (plist-put record (car pair) (cdr pair))))
    record))

(defun warm-restart--mode-resolved-p (mode library)
  "Load MODE, from LIBRARY if need be, and each of its parents not loaded
yet, through the libraries their autoloads name, an alias's target
included; non-nil when MODE and every parent are then defined.  May
signal, as a load may."
  (warm-restart--load-mode mode library)
  (let ((each mode) (resolved t) (seen nil))
    (while (and resolved each (not (memq each seen)))
      (push each seen)
      (when (and (fboundp each) (autoloadp (symbol-function each)))
        (autoload-do-load (symbol-function each) each))
      (let ((definition (and (fboundp each) (symbol-function each))))
        (cond ((and definition (symbolp definition)) (setq each definition)) ; an alias: its target
              ((and definition (not (autoloadp definition))) (setq each (get each 'derived-mode-parent)))
              (t (setq resolved nil)))))
    resolved))

;;;; Restoring one record

(defun warm-restart--restore-buffer (record blobs buffers)
  "Restore RECORD; record its buffer under its id in BUFFERS.
When it fails, a buffer the attempt made is replaced by the rescue.  A
buffer it would reuse that was edited here first is left as it is
\(`warm-restart--beside')."
  (let* ((record (warm-restart--legacy-destination record))
         (existing (warm-restart--made-buffer record))
         ;; One made here meanwhile keeps the modes it has, and a modified
         ;; file, which a save may write, has its own at once: no deferral.
         (warm-restart--defer (and warm-restart--defer (not (buffer-live-p existing))
                                   (not (and (eq (plist-get record :strategy) 'file) (plist-get record :modified)))))
         (buffer
         (if (and (buffer-live-p existing) (buffer-modified-p existing)
                  (memq (plist-get record :strategy) '(file text)))
             (warm-restart--beside record blobs existing)
         (condition-case condition
             (let ((buffer (pcase (plist-get record :strategy)
                             ('file (warm-restart--restore-file record blobs))
                             ('text (warm-restart--restore-text record blobs))
                             ('indirect (warm-restart--restore-indirect record buffers))
                             ('handler (warm-restart--restore-handler record buffers)))))
               (when buffer
                 (with-current-buffer buffer (setq warm-restart-buffer-id (cons (plist-get record :id) buffer))))
               buffer)
           (error (let ((made (warm-restart--made-buffer record)))
                    (when (and made (not (eq made existing))) (warm-restart--discard made)))
                  (or (warm-restart--rescue record blobs condition)
                      (progn (push (list :buffer (plist-get record :name) :reason (error-message-string condition))
                                   warm-restart--problems)
                             nil)))))))
    (when buffer
      (puthash (plist-get record :id) buffer buffers)
      ;; Shown already (a window took its name meanwhile): its modes now.
      (when (get-buffer-window buffer t) (warm-restart--wake buffer)))))

(defun warm-restart--restore-one (record blobs buffers)
  "Restore RECORD with BLOBS into BUFFERS: passively, locking nothing, and
asking nothing, since no one may be there to answer (a prompt signals,
and the buffer is rescued as text).  Its problems."
  (let ((warm-restart-passive t) (create-lockfiles nil) (inhibit-interaction t)
        (vc-follow-symlinks (warm-restart--follow-symlinks)) (warm-restart--problems nil))
    ;; Whatever fails in one record, the next ones are restored.
    (condition-case err (warm-restart--restore-buffer record blobs buffers)
      (error (push (list :buffer (plist-get record :name) :reason (format "not restored: %s" (error-message-string err)))
                   warm-restart--problems)))
    warm-restart--problems))

;;;; Deferred mode setup

(defun warm-restart--defer-modes (record file)
  "Let the current buffer's modes wait for it to be shown: RECORD's, and
FILE's own first when it visits one (`warm-restart--deferred')."
  (setq warm-restart--deferred (cons record file))
  (push (current-buffer) warm-restart--deferred-buffers)
  (add-hook 'window-buffer-change-functions #'warm-restart--wake-shown)
  (add-hook 'before-save-hook #'warm-restart--wake-current)
  ;; Code that reads a file's buffer (an agenda) finds it through this.
  (advice-add 'find-file-noselect :filter-return #'warm-restart--wake-found))

(defun warm-restart--wake (buffer)
  "Give BUFFER, restored unseen, the modes its record names: its file's
own mode, local variables and `find-file-hook' first when it visits one,
then the record's major mode, minor modes and locals.
It asks nothing, as it often runs on an idle timer with no one to answer:
a question signals, and a link into version control stays the file its
image names unless `vc-follow-symlinks' says to follow."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (when-let* ((deferred warm-restart--deferred))
        (setq warm-restart--deferred nil)
        (let ((record (car deferred)) (modified (buffer-modified-p)) (inhibit-read-only t)
              (inhibit-interaction t) (vc-follow-symlinks (warm-restart--follow-symlinks)))
          (warm-restart--preserve-edits
           (and (plist-get record :blob) (save-restriction (widen) (buffer-string))) nil
           (lambda ()
             (when (cdr deferred)
               (warm-restart--on-whole-text buffer (lambda ()
                                                     (let ((enable-local-variables :safe)) (normal-mode t))
                                                     (run-hooks 'find-file-hook))))
             (warm-restart--on-whole-text buffer (lambda ()
                                                   (warm-restart--set-mode record)
                                                   (warm-restart--apply-modes record)))))
          (when (buffer-live-p buffer)
            (with-current-buffer buffer (set-buffer-modified-p modified)))))))
  (setq warm-restart--deferred-buffers
        (cl-remove-if-not (lambda (b) (and (buffer-live-p b) (buffer-local-value 'warm-restart--deferred b)))
                          warm-restart--deferred-buffers))
  (unless warm-restart--deferred-buffers
    (remove-hook 'window-buffer-change-functions #'warm-restart--wake-shown)
    (remove-hook 'before-save-hook #'warm-restart--wake-current)
    (advice-remove 'find-file-noselect #'warm-restart--wake-found)))

(defun warm-restart--on-whole-text (buffer function)
  "Call FUNCTION in BUFFER, when it is live, on its whole text, as at a
visit, its errors demoted; its point and narrowing stay."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (save-excursion
        (save-restriction
          (widen)
          (with-demoted-errors "warm-restart: %S" (funcall function)))))))

(defun warm-restart--wake-found (buffer)
  "BUFFER, which `find-file-noselect' found, woken first."
  (warm-restart--wake buffer)
  buffer)

(defun warm-restart--wake-shown (frame)
  "Wake each buffer FRAME's windows show (`window-buffer-change-functions')."
  (dolist (window (window-list frame 'never))
    (warm-restart--wake (window-buffer window))))

(defun warm-restart--wake-current ()
  "Wake the buffer about to be saved (`before-save-hook')."
  (warm-restart--wake (current-buffer)))

(defun warm-restart--wake-soon ()
  "Wake the unseen buffers when the editor is idle, the oldest first, one
an idle moment, while no key waits: code that reads a buffer unshown (an
agenda reading its files) finds its mode soon."
  (when (and warm-restart--deferred-buffers (not warm-restart--wake-timer))
    (setq warm-restart--wake-timer
          (run-with-idle-timer (+ (if-let* ((idle (current-idle-time))) (float-time idle) 0) 0.5) nil
                               #'warm-restart--wake-idle))))

(defun warm-restart--wake-idle ()
  (setq warm-restart--wake-timer nil)
  (when-let* ((buffer (car (last warm-restart--deferred-buffers))))
    (unless (input-pending-p) (warm-restart--wake buffer))
    (warm-restart--wake-soon)))

(provide 'warm-restart-buffer)
;;; warm-restart-buffer.el ends here
