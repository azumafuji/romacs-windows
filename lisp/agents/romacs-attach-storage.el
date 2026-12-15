;;; romacs-attach-storage.el --- Staged files, outgoing copies and clipboard images  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Stage selected files and clipboard images, prepare outgoing copies and
;; track which temporary files Romacs owns.

;;; Code:

(require 'seq)
(require 'subr-x)
(require 'romacs-attach-core)

(declare-function xdg-user-dir "xdg" (name))

;;;; File ownership

(defun romacs-attach-delete-owned (items)
  "Delete the files of ITEMS that Romacs made (`:owned')."
  (dolist (item items)
    (when (plist-get item :owned) (ignore-errors (delete-file (plist-get item :path))))))

(defun romacs-attach-cache-directory ()
  "Where the attach cache lives: $XDG_CACHE_HOME/romacs/attach/."
  (expand-file-name "romacs/attach/" (or (getenv "XDG_CACHE_HOME") (expand-file-name "~/.cache"))))

(defun romacs-attach-staging-directory ()
  "This process's staging directory, for owned files of hosts without
saved drafts, made (mode 0700) when missing."
  (let ((dir (expand-file-name (format "staging/%d/" (emacs-pid)) (romacs-attach-cache-directory))))
    (unless (file-directory-p dir)
      (with-file-modes #o700 (make-directory dir t)))
    dir))

(defun romacs-attach-reconcile (directory items)
  "Delete the files in DIRECTORY (an owner's own, such as a chat's
drafts) that no item of ITEMS names: one listing, nothing by age."
  (let ((named (make-hash-table :test 'equal :size (length items))))
    (dolist (item items) (puthash (expand-file-name (plist-get item :path)) t named))
    (dolist (file (directory-files directory t directory-files-no-dot-files-regexp t))
      (unless (or (gethash file named) (file-directory-p file))
        (delete-file file)))))

(defun romacs-attach--program ()
  "The helper `romacs-attach-tool-program' names, else the one beside the
running binary, else on PATH."
  (let ((beside (expand-file-name "romacs-attach-tool" invocation-directory)))
    (cond (romacs-attach-tool-program)
          ((file-executable-p beside) beside)
          (t (or (executable-find "romacs-attach-tool") "romacs-attach-tool")))))

(defvar romacs-attach--swept nil
  "Whether this session ran the startup sweep of the attach cache.")

(defun romacs-attach--sweep ()
  "Sweep the attach cache once a session, off the evaluator: dead
processes' staging directories, and received/ over its bounds."
  (unless romacs-attach--swept
    (setq romacs-attach--swept t)
    (ignore-errors
      (make-process :name "romacs-attach-sweep" :noquery t :buffer nil :connection-type 'pipe
                    :command (list (romacs-attach--program) "sweep" (romacs-attach-cache-directory)
                                   "--budget" (number-to-string romacs-attach-received-budget)
                                   "--max-files" (number-to-string romacs-attach-received-max-files))))))

;;;; Preparing outgoing copies

(defun romacs-attach--max-image-size ()
  "GNU's `max-image-size' as the helper's W,H, or nil without a limit."
  (cond ((integerp max-image-size) (format "%d,%d" max-image-size max-image-size))
        ((floatp max-image-size)
         (format "%d,%d" (floor (* max-image-size (frame-pixel-width)))
                 (floor (* max-image-size (frame-pixel-height)))))))

(defun romacs-attach--arguments (item kind limits directory)
  "The helper's command line preparing ITEM as KIND under LIMITS into
DIRECTORY."
  (let ((size (and (eq kind 'image) (romacs-attach--max-image-size))))
    `("prepare" ,(plist-get item :path) "--into" ,directory
      ,@(when-let* ((edge (plist-get limits :max-edge))) (list "--max-edge" (number-to-string edge)))
      ,@(when-let* ((bytes (and (eq kind 'image) (plist-get limits :max-bytes))))
          (list "--max-bytes" (number-to-string bytes)))
      ,@(when-let* ((formats (plist-get limits :formats))) (list "--formats" (string-join formats ",")))
      ,@(and (plist-get limits :still) '("--still"))
      ,@(and (plist-get limits :strip) '("--strip"))
      ,@(and (eq kind 'text) '("--text"))
      ,@(and size (list "--max-image-size" size)))))

(defun romacs-attach--prepared-p (entry)
  "Whether plan ENTRY needs an outgoing copy: a planned item whose kind
sends bytes (not a path reference)."
  (not (memq (plist-get (cdr entry) :kind) '(nil path file))))

(defun romacs-attach--prepared-entry (entry reply)
  "ENTRY of a plan once the helper copied it, REPLY its answer: its item
gains `:sent-path', `:sha256' and `:sent-mime'."
  (cons (append (car entry)
                (list :sent-path (plist-get reply :path)
                      :sha256 (plist-get reply :sha256)
                      :sent-mime (or (plist-get reply :mime) (plist-get (car entry) :mime))))
        (cdr entry)))

(defun romacs-attach--prepare-finish (handle result)
  "End the preparation HANDLE with RESULT, once: its helpers stopped,
then its callback called."
  (unless (plist-get handle :done)
    (plist-put handle :done t)
    (romacs-attach-cancel handle)
    (funcall (plist-get handle :callback) result)))

(defun romacs-attach--helper-reply (output)
  "The helper's answer in its buffer OUTPUT, a plist, or nil."
  (with-current-buffer output
    (ignore-errors
      (goto-char (point-min))
      (json-parse-buffer :object-type 'plist :null-object nil))))

(defun romacs-attach--prepare-reply (handle index entry process output)
  "Take PROCESS's answer, in its buffer OUTPUT: the helper copied ENTRY,
the INDEXth of HANDLE's plan.  The entry is prepared and the next copy
started, or HANDLE finishes, with the plan or the first error."
  (plist-put handle :running (1- (plist-get handle :running)))
  (let ((reply (romacs-attach--helper-reply output))
        (status (process-exit-status process)))
    (kill-buffer output)
    (cond
     ((plist-get handle :done))
     ((or (/= status 0) (null reply) (plist-get reply :error))
      (romacs-attach--prepare-finish handle (list :error (or (plist-get reply :error)
                                                             (format "romacs-attach-tool exited %d" status)))))
     (t
      (aset (plist-get handle :entries) index (romacs-attach--prepared-entry entry reply))
      (if (or (plist-get handle :pending) (> (plist-get handle :running) 0))
          (romacs-attach--prepare-start handle)
        (romacs-attach--prepare-finish handle (append (plist-get handle :entries) nil)))))))

(defun romacs-attach--prepare-launch (handle index)
  "Start the helper copying the INDEXth entry of HANDLE's plan."
  (let ((entry (aref (plist-get handle :entries) index))
        (output (generate-new-buffer " *romacs-attach-tool*" t)))
    (condition-case err
        (let ((process
               (make-process
                :name "romacs-attach-tool" :buffer output :noquery t :connection-type 'pipe
                :command (cons (romacs-attach--program)
                               (romacs-attach--arguments (car entry) (plist-get (cdr entry) :kind)
                                                         (plist-get (cdr entry) :prep) (plist-get handle :directory)))
                :stderr (get-buffer-create " *romacs-attach-tool-errors*")
                :sentinel (lambda (process _event)
                            (unless (process-live-p process)
                              (romacs-attach--prepare-reply handle index entry process output))))))
          (push process (plist-get handle :processes))
          (plist-put handle :running (1+ (plist-get handle :running))))
      (error
       (kill-buffer output)
       (romacs-attach--prepare-finish handle (list :error (error-message-string err)))))))

(defun romacs-attach--prepare-start (handle)
  "Start HANDLE's pending copies, `romacs-attach-jobs' at most running."
  (while (and (plist-get handle :pending) (< (plist-get handle :running) romacs-attach-jobs)
              (not (plist-get handle :done)))
    (romacs-attach--prepare-launch handle (pop (plist-get handle :pending)))))

(defun romacs-attach-prepare (plan directory callback)
  "Make the outgoing copies PLAN needs in DIRECTORY with the helper, at
most `romacs-attach-jobs' at once, then call CALLBACK with the plan, each
prepared item gaining `:sent-path', `:sha256' and `:sent-mime', or with
\(:error MESSAGE) on the first failure.  Returns a handle for
`romacs-attach-cancel'."
  (let* ((entries (vconcat plan))
         (pending (seq-filter (lambda (i) (romacs-attach--prepared-p (aref entries i)))
                              (number-sequence 0 (1- (length entries)))))
         (handle (list :processes nil :done nil :entries entries :pending pending :running 0
                       :directory directory :callback callback)))
    ;; Nothing to copy: delivered through the finish too, so a cancel stops it.
    (if pending
        (romacs-attach--prepare-start handle)
      (run-at-time 0 nil #'romacs-attach--prepare-finish handle plan))
    handle))

(defun romacs-attach-cancel (handle)
  "Stop the preparation HANDLE: its helpers are killed, its callback not
called."
  (plist-put handle :done t)
  (dolist (process (plist-get handle :processes))
    (when (process-live-p process) (delete-process process))))

;;;; Saving owned files

(defun romacs-attach--save-directory ()
  "The directory owned images go to when attached in mail."
  (file-name-as-directory
   (or romacs-attach-save-directory
       (expand-file-name "Screenshots" (or (and (require 'xdg nil t) (xdg-user-dir "PICTURES")) "~/Pictures")))))

(defun romacs-attach--free-name (directory name)
  "NAME in DIRECTORY, numbered (NAME-1.EXT ...) past the files there."
  (let ((file (expand-file-name name directory)) (n 0))
    (while (file-exists-p file)
      (setq n (1+ n)
            file (expand-file-name (format "%s-%d%s" (file-name-sans-extension name) n
                                           (or (file-name-extension name t) ""))
                                   directory)))
    file))

(defun romacs-attach--move (from to)
  "Move the file FROM to TO: a rename, else (another filesystem, which
Romacs's `rename-file' refuses) a copy and then FROM's deletion; a real
failure is the copy's."
  (condition-case nil
      (rename-file from to)
    (error
     (copy-file from to)
     (delete-file from))))

(defun romacs-attach--save-owned (file directory name)
  "Move FILE to DIRECTORY as NAME or a numbered variant and return the path."
  (make-directory directory t)
  (let ((target (romacs-attach--free-name directory name)))
    (romacs-attach--move file target)
    target))

(defun romacs-attach--users (item)
  "ITEM's file as the user's: an owned one is moved into
`romacs-attach-save-directory' first, and a toast names it."
  (let ((file (plist-get item :path)))
    (if (not (plist-get item :owned)) file
      (let ((target (romacs-attach--save-owned file (romacs-attach--save-directory) (plist-get item :name))))
        (message "Saved %s" (abbreviate-file-name target))
        target))))

;;;; The clipboard's image

(defconst romacs-attach--clipboard-seconds 10
  "How long reading the clipboard, or comparing a file with it, may take
before it is given up.")

(defun romacs-attach-clipboard-image-type ()
  "The MIME type to read the clipboard's image as, image/png when it is
offered (a screenshot's own type), or nil when the clipboard holds none."
  (when (executable-find "wl-paste")
    ;; The offer's types come from the compositor, not the clipboard's
    ;; owner; bounded all the same, as the command waits on them.
    (let ((types (process-lines-ignore-status "timeout" "1" "wl-paste" "--list-types")))
      (or (car (member "image/png" types))
          (seq-find (lambda (type) (string-prefix-p "image/" type)) types)))))

(defun romacs-attach--image-extension (type)
  "The file name extension of an image of MIME TYPE, with its dot."
  (pcase (substring type (length "image/"))
    ("jpeg" ".jpg") ("svg+xml" ".svg") (subtype (concat "." subtype))))

(defun romacs-attach--run (command then)
  "Run COMMAND, a program and its arguments, off the command loop, and
call THEN once with whether it exited 0: a run past
`romacs-attach--clipboard-seconds', or one that cannot start, fails."
  (let* ((done nil)
         (timer nil)
         (settle (lambda (ok)
                   (unless done
                     (setq done t)
                     (when timer (cancel-timer timer))
                     (funcall then ok))))
         (process (condition-case nil
                      (make-process :name "romacs-attach-clipboard" :command command :buffer nil
                                    :noquery t :connection-type 'pipe
                                    :sentinel (lambda (process _event)
                                                (unless (process-live-p process)
                                                  (funcall settle (eql 0 (process-exit-status process))))))
                    (error nil))))
    (if (not process) (funcall settle nil)
      (setq timer (run-at-time romacs-attach--clipboard-seconds nil
                               (lambda ()
                                 (when (process-live-p process) (delete-process process))
                                 (funcall settle nil)))))))

(defun romacs-attach--recent-of-size (directory size)
  "The newest `romacs-attach-clipboard-recent' files in DIRECTORY, newest
first, those of SIZE bytes among them."
  (let ((files (seq-filter (lambda (entry) (null (file-attribute-type (cdr entry))))
                           (directory-files-and-attributes directory t "\\`[^.]" t))))
    (mapcar #'car
            (seq-filter (lambda (entry) (eql (file-attribute-size (cdr entry)) size))
                        (seq-take (sort files (lambda (a b)
                                                (time-less-p (file-attribute-modification-time (cdr b))
                                                             (file-attribute-modification-time (cdr a)))))
                                  romacs-attach-clipboard-recent)))))

(defun romacs-attach--same-bytes (file candidates then)
  "Call THEN with the first of CANDIDATES whose bytes are FILE's, or nil."
  (if (null candidates) (funcall then nil)
    (romacs-attach--run (list "cmp" "-s" "--" file (car candidates))
                        (lambda (same)
                          (if same (funcall then (car candidates))
                            (romacs-attach--same-bytes file (cdr candidates) then))))))

(defun romacs-attach-clipboard-file (type then)
  "Call THEN with the user's file of the clipboard's image, read as MIME
TYPE, or with nil when it cannot be read.  It is the file the image was
copied from, when one of the recent ones in `romacs-attach-save-directory'
has its bytes (a screenshot saved and copied at once): nothing is copied.
Else the image is saved there once, named by the time.  Off the command
loop: the clipboard is read into this process's staging directory, and
compared with `cmp'."
  (let* ((directory (romacs-attach--save-directory))
         (extension (romacs-attach--image-extension type))
         (read (make-temp-file (expand-file-name "clipboard-" (romacs-attach-staging-directory)) nil extension))
         (finish (lambda (file)
                   (when (file-exists-p read) (delete-file read))
                   (funcall then file)))
         (keep (lambda (found)
                 (funcall finish
                          (or found
                              (ignore-errors
                                (romacs-attach--save-owned
                                 read directory (format-time-string (concat "clipboard-%Y-%m-%d_%H-%M-%S" extension)))))))))
    (romacs-attach--run
     (list "sh" "-c" "exec wl-paste --type \"$1\" > \"$2\"" "sh" type read)
     (lambda (ok)
       (let ((size (and ok (file-attribute-size (file-attributes read)))))
         (if (and size (> size 0))
             (romacs-attach--same-bytes
              read (and (file-directory-p directory) (romacs-attach--recent-of-size directory size)) keep)
           (funcall finish nil)))))))

(provide 'romacs-attach-storage)
;;; romacs-attach-storage.el ends here
