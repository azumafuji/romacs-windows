;;; warm-restart-image.el --- Session image format and package protocol  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; The writer and reader share the record format here.  Packages can
;; describe a buffer in terms the next session can reconstruct.

;;; Code:

(require 'cl-lib)
(require 'subr-x)

(declare-function romacs--session-image-read "session_image.rs" (file))

;;;; The protocol packages use

(defvar warm-restart-passive nil
  "Non-nil while a session image is being applied.
Handlers that would attach live resources then add a function to
`warm-restart-activate-functions' instead.")

(defvar warm-restart-activate-functions nil
  "Functions called with no arguments once a restored session's buffers exist.")

(defvar warm-restart-before-handover-functions nil
  "Functions called with no arguments as a restart begins, before its
image is written and its successor started: what must be on disk for the
successor (a queue of writes) is put there, however long it takes.")

(defvar warm-restart-image-part-functions nil
  "Functions called with no arguments as an image is written, each giving
a part of it, (READER . DATA) with DATA printable, or nil.  The successor
calls READER, a function its own build defines, with DATA and DONE once it
has read the image; READER calls DONE, a function of no arguments, when
it is through, at once or later from a timer or a worker's answer, and no
buffer comes back before every reader is: what a package carries of the
session that is no buffer (romacs-live.el's ledger of live files).")

(defvar warm-restart-fresh nil
  "Non-nil while a reset writes its image (`romacs-session-reset'):
`buffers' carries the file buffers and their windows, `unsaved' only
the buffers holding unsaved text; neither carries the kill ring,
registers, histories, `warm-restart-globals' or any image part.  A
buffer a package restores (an agent's chat) is carried either way: what
it shows lives outside the session.")

(defvar warm-restart-blocker-functions nil
  "Abnormal hook naming why the current buffer cannot be handed over now.
Each function runs in a buffer and returns nil or a string.  May be set
buffer-locally.")

(defvar-local warm-restart-regenerable nil
  "Non-nil when this buffer is a view its package rebuilds.
A string is the reason listed.  A writable buffer with unsaved edits is
carried anyway.")

(defvar-local warm-restart-buffer-id nil
  "This buffer's identity in session images, made at its first image:
\(ID . BUFFER).  A clone copies the local with the other buffer in it,
so the clone makes an id of its own.")
(put 'warm-restart-buffer-id 'permanent-local t)

;;;; Options

(defgroup warm-restart nil
  "Carrying a session into a new Romacs process."
  :group 'environment)

(defcustom warm-restart-directory nil
  "Directory of session images; nil means romacs/warm-restart/ under the
XDG state directory."
  :type '(choice (const nil) directory))

(defconst warm-restart--schema 1 "The image form's schema.")

(defvar warm-restart--problems nil
  "What went wrong in the restore running now, as `lost'-style entries.")

(defvar warm-restart-last-report nil
  "What the last restore did, as a plist: the image, the buffers restored,
what the image did not carry (:lost), problems, and timings.")

(define-error 'warm-restart-blocked "Session cannot be handed over now")

;;;; Records and their names

(defun warm-restart--buffer-id ()
  "The current buffer's id, made on first use."
  (if (eq (cdr-safe warm-restart-buffer-id) (current-buffer))
      (car warm-restart-buffer-id)
    (let ((id (format "%d-%s-%d" (emacs-pid) (format-time-string "%s%N") (random 1000000))))
      (setq warm-restart-buffer-id (cons id (current-buffer)))
      id)))

(defconst warm-restart--shell-modes
  '(eshell-mode comint-mode term-mode inferior-emacs-lisp-mode)
  "Modes of a shell, and the modes they derive.  A shell's buffer revived
in its mode would read its whole transcript as input at the next RET.")

(defun warm-restart--shell-mode-p (mode)
  "Whether MODE, defined, is a shell's: one of `warm-restart--shell-modes'
or derived from one."
  (and mode (symbolp mode) (fboundp mode)
       (apply #'provided-mode-derived-p mode warm-restart--shell-modes)
       t))

(defun warm-restart--transcript-header (mode)
  "The header line of a restored transcript of a MODE shell."
  (format "Transcript of %s; its shell ended with the restart" mode))

(defun warm-restart--free-name (name taken)
  "NAME, or NAME<2>, NAME<3>..., the first TAKEN, a function of a name,
says is free."
  (let ((candidate name) (n 1))
    (while (funcall taken candidate)
      (setq candidate (format "%s<%d>" name (cl-incf n))))
    candidate))

(defun warm-restart--transcript-name (name taken)
  "The name of NAME's transcript, \"NAME (transcript)\", one TAKEN, a
function of a name, says is free (`warm-restart--free-name').  Not the
shell's own name: a shell opened later makes a buffer of its own, never
one over the transcript."
  (warm-restart--free-name (format "%s (transcript)" name) taken))

(defun warm-restart--transcript-name-p (name)
  "Whether NAME is a transcript's (`warm-restart--transcript-name')."
  (string-match-p " (transcript)\\(<[0-9]+>\\)?\\'" name))

;;;; Portable data

(defun warm-restart--portable-p (object)
  "Non-nil when OBJECT prints as data that reads back equal.
Markers, buffers, windows, frames, processes, records, compiled code and
the like are not; nor is a hash table of a test other than the built-in
three.  Shared and circular structure is walked once."
  (let ((seen (make-hash-table :test #'eq)))
    (cl-labels
        ((ok (x)
           (cond ((or (numberp x) (symbolp x) (bool-vector-p x)) t)
                 ((gethash x seen) t)
                 (t (puthash x t seen)
                    (cond ((stringp x) (cl-every #'ok (object-intervals x)))
                          ((consp x) (chain x))
                          ((and (vectorp x) (not (recordp x))) (cl-every #'ok x))
                          ((hash-table-p x)
                           (and (memq (hash-table-test x) '(eq eql equal))
                                (catch 'bad
                                  (maphash (lambda (k v) (unless (and (ok k) (ok v)) (throw 'bad nil))) x)
                                  t)))))))
         (chain (x)
           (let ((tail x) (good t))
             (while (and good (consp tail))
               (setq good (ok (car tail)) tail (cdr tail))
               (when (consp tail)
                 (if (gethash tail seen) (setq tail nil) (puthash tail t seen))))
             (and good (ok tail)))))
      (ok object))))

(defun warm-restart--redacted (text)
  "TEXT, a string, without its properties, each character marked
`romacs-secret' replaced by `*', one for one, so every position stays
where it was."
  (let ((pos 0) (end (length text)) pieces)
    (while (< pos end)
      (let ((next (or (next-single-property-change pos 'romacs-secret text) end)))
        (push (if (get-text-property pos 'romacs-secret text)
                  (make-string (- next pos) ?*)
                (substring-no-properties text pos next))
              pieces)
        (setq pos next)))
    (apply #'concat (nreverse pieces))))

(defun warm-restart--strip (object &optional keep)
  "OBJECT with each string in it starred where it holds a secret
\(`warm-restart--redacted') and, unless KEEP, without text properties."
  (cond ((stringp object) (if (or (not keep) (warm-restart--secret-p object)) (warm-restart--redacted object) object))
        ((proper-list-p object) (mapcar (lambda (o) (warm-restart--strip o keep)) object))
        ((consp object) (cons (warm-restart--strip (car object) keep) (warm-restart--strip (cdr object) keep)))
        (t object)))

(defun warm-restart--secret-p (value)
  "Whether VALUE is a string holding a secret, which no image holds: text
with the `romacs-secret' property anywhere, as the password manager
marks its secrets."
  (and (stringp value) (text-property-not-all 0 (length value) 'romacs-secret nil value) t))

(defun warm-restart--parts ()
  "The parts `warm-restart-image-part-functions' give, as printable data:
a part that is not data is left out."
  (let ((parts nil))
    (run-hook-wrapped 'warm-restart-image-part-functions
                      (lambda (function)
                        (when-let* ((part (condition-case nil (funcall function) (error nil))))
                          (when (and (symbolp (car-safe part)) (warm-restart--portable-p (cdr part)))
                            (push part parts)))
                        nil))
    (nreverse parts)))

;;;; Reading and writing

(defun warm-restart--print (form)
  "FORM printed under fixed bindings, so ambient printer settings never
reach an image."
  (let ((print-length nil) (print-level nil) (print-circle t) (print-gensym t)
        (print-escape-newlines nil) (print-escape-nonascii nil)
        (print-escape-multibyte nil) (print-escape-control-characters nil)
        (print-continuous-numbering nil) (print-number-table nil)
        (float-output-format nil) (print-integers-as-characters nil)
        (print-charset-text-property nil) (print-quoted t))
    (prin1-to-string form)))

(defun warm-restart--invalid (form blobs)
  "Why FORM, with BLOBS, is not an image this build can apply, or nil."
  (let ((ids (make-hash-table :test #'equal))
        (records (plist-get form :buffers)))
    (cond
     ((not (eql (plist-get form :schema) warm-restart--schema))
      (format "image schema %S; this build reads %d" (plist-get form :schema) warm-restart--schema))
     ((not (proper-list-p records)) "its buffers are not a list")
     (t (cl-loop for record in records
                 for id = (plist-get record :id)
                 for blob = (plist-get record :blob)
                 for strategy = (plist-get record :strategy)
                 unless (and (stringp id) (stringp (plist-get record :name)) (not (gethash id ids)))
                 return (format "record %S has no name or a repeated id" id)
                 do (puthash id t ids)
                 unless (memq strategy '(file text indirect handler))
                 return (format "record %S has strategy %S" id strategy)
                 unless (or (null blob) (and (natnump blob) (< blob (length blobs))))
                 return (format "record %S names blob %S of %d" id blob (length blobs))
                 when (and (eq strategy 'text) (null blob)) return (format "text record %S has no blob" id)
                 when (and (eq strategy 'file) (not (stringp (plist-get record :file))))
                 return (format "file record %S has no file" id)
                 finally return
                 (cl-loop for record in records
                          when (and (eq (plist-get record :strategy) 'indirect)
                                    (not (gethash (plist-get record :base) ids)))
                          return (format "indirect record %S has no base" (plist-get record :id))))))))

(defun warm-restart--fold-starred (form)
  "FORM, an image's, with the copies a build before this one set apart
\(`:starred': a file's text, its secrets starred) among its buffers, each
an inert text record headed as a companion is, offered to be saved at
exit, and the lost entries that named them for older readers gone.
Delete this once no installed image has a `:starred' list: one install
after the build that stopped writing them."
  (let ((starred (plist-get form :starred)))
    (if (not (and (consp starred) (proper-list-p starred) (proper-list-p (plist-get form :buffers))))
        form
      (thread-first form
                    (plist-put :buffers
                               (append (plist-get form :buffers)
                                       (mapcar (lambda (r)
                                                 (if (not (eq (plist-get r :strategy) 'starred))
                                                     r
                                                   (thread-first (copy-sequence r)
                                                                 (plist-put :strategy 'text) (plist-put :companion (plist-get r :copy-of))
                                                                 (plist-put :mode 'fundamental-mode) (plist-put :library nil)
                                                                 (plist-put :minor-modes nil) (plist-put :modified t)
                                                                 (plist-put :locals (append (plist-get r :locals)
                                                                                            (list (cons 'header-line-format
                                                                                                        (format "Text of %s, its secrets starred"
                                                                                                                (plist-get r :copy-of)))
                                                                                                  (cons 'buffer-offer-save t)))))))
                                               starred)))
                    (plist-put :starred nil)
                    (plist-put :lost (cl-remove-if (lambda (e) (plist-get e :starred)) (plist-get form :lost)))))))

(defun warm-restart--read (file)
  "The form and the blob vector of image FILE, checked whole before any of
it is applied."
  (pcase-let* ((`(,text . ,blobs) (romacs--session-image-read file))
               (`(,form . ,end) (read-from-string text))
               (form (warm-restart--fold-starred form)))
    (when-let* ((why (or (and (/= end (length text)) "text after the image's form")
                         (warm-restart--invalid form blobs))))
      (error "Not a usable session image: %s" why))
    (cons form blobs)))

(defun warm-restart--ordered (records)
  "RECORDS in the order they are restored: each indirect buffer after the
buffers it may be based on."
  (append (cl-remove 'indirect records :key (lambda (r) (plist-get r :strategy)))
          (cl-remove-if-not (lambda (r) (eq (plist-get r :strategy) 'indirect)) records)))

(provide 'warm-restart-image)
;;; warm-restart-image.el ends here
