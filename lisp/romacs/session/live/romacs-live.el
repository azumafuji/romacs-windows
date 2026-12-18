;;; romacs-live.el --- Load changed Lisp into the running session  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `romacs-live-update' makes the running session's Lisp equal to a
;; source's: landed beta, a branch or commit, a worktree, or a set of
;; files.  The session is its build (its runtime root's build.json) plus
;; the files of `romacs-live-ledger', each at a git blob.  What it has
;; loaded of a file is the ledger's blob, else the build's own copy, which
;; an install never changes; so only the files whose content differs from
;; what the session has are loaded, all of them, in the order their
;; `require's give.  A session without a build.json takes named files only.
;;
;; An update is a survey, a plan, then an apply.  The survey (git, the
;; files' two texts) is data and runs in a worker VM in an interactive
;; session.  The plan in romacs-live-source.el reads both texts as
;; definitions (romacs-live-forms.el) and decides what each
;; changed definition needs; it refuses the whole update for a struct
;; whose layout changed, a runtime epoch or a `lisp/vm/' file.  The apply
;; loads each file by its library name from the content store
;; (`romacs-live-directory', one directory a blob), so the compiled-Lisp
;; store keys it the same in every process and compiles it off the main
;; VM, and handles what a plain `load' leaves wrong:
;; - a keymap the file defines keeps its object, which takes the new
;;   map's contents, so every buffer, derived map and text property that
;;   holds it has the new keys; the keys the user bound stay;
;; - an option the user left alone takes its new default;
;; - a `defvar' keeps its value, but for a literal nobody changed;
;; - a face nobody customized takes its new spec;
;; - advice and the user's hook functions stay, as `load' keeps them.
;; A file the session has not loaded is staged: its directory goes first
;; on `load-path', so a later `require' gets it.  romacs-live-report.el
;; shows the ledger and the changes, file by file and definition by definition.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-live-forms)
(require 'romacs-live-source)

(declare-function isolate-spawn "isolate" (function &rest args))
(declare-function isolate-on-done "isolate" (future callback))
(declare-function isolate-await "isolate" (future &optional timeout))
(declare-function isolate-main-p "isolate" ())
(declare-function romacs-mcp-defer "romacs-mcp-peer" (poll &optional deadline cleanup))
(declare-function romacs-mcp-check-instance "romacs-mcp-peer" (arguments))

(defgroup romacs-live nil
  "Loading changed Lisp into the running session."
  :group 'lisp
  :prefix "romacs-live-")

(defcustom romacs-live-repository nil
  "The git repository `romacs-live-update' takes a branch or commit from.
nil means the repository of the current buffer's directory, when it is a
Romacs source tree."
  :type '(choice (const nil) directory))

(defcustom romacs-live-store-keep-days 7
  "Days a content store directory no session image names is kept after
it was last used: a session with live files marks its own as used when it
updates and every hour, so a reset of another one keeps them."
  :type 'natnum)

(defcustom romacs-live-directory nil
  "The content store of live-loaded files; nil means romacs/live-lisp/
under the XDG state directory."
  :type '(choice (const nil) directory))

(require 'romacs-live-report)

(defvar romacs-live-mode-line nil
  "The mode line's mark of the ledger, or nil when it is empty.")
(put 'romacs-live-mode-line 'risky-local-variable t)

(defvar romacs-live-keymap-defaults-function #'romacs-live--worker-keymap-defaults
  "Function given (FILES LIBRARY VARIABLES CALLBACK): call CALLBACK with an
alist of each keymap variable in VARIABLES to its bindings as LIBRARY alone
makes them, flattened (`romacs-live-forms-keymap-flat'), after loading
FILES; or with nil when that cannot be known.  nil: never known.")

(defvar romacs-live--running nil "The update in progress, or nil.")

(defvar romacs-live-last-source nil
  "The source of the last update from one (`romacs-live-survey''s
`:source'): where `romacs-live-test' finds the suites.")

;;;; The content store

(defun romacs-live--store ()
  (file-name-as-directory
   (expand-file-name (or romacs-live-directory
                         (expand-file-name "romacs/live-lisp/" (or (getenv "XDG_STATE_HOME") "~/.local/state"))))))

(defun romacs-live--store-put (blob name bytes)
  "Keep BYTES, content BLOB, in the store once, as NAME (its file name
relative to its `load-path' directory); return its file."
  (let ((file (expand-file-name name (expand-file-name blob (romacs-live--store)))))
    (unless (file-exists-p file)
      (with-file-modes #o700 (make-directory (file-name-directory file) t))
      (let ((temporary (make-temp-file (expand-file-name ".put-" (file-name-directory file))))
            (coding-system-for-write 'no-conversion))
        (write-region bytes nil temporary nil 'silent)
        (rename-file temporary file t)))
    ;; Used now: a reset elsewhere keeps it from here.  The blob's own
    ;; directory, whatever subdirectory a qualified name puts the file in.
    (ignore-errors (set-file-times (expand-file-name blob (romacs-live--store))))
    file))

;;;; Pruning the store

(declare-function warm-restart--directory "warm-restart-paths" ())
(declare-function romacs-restart--directory "warm-restart-launch" ())

(defvar romacs-live--touch-timer nil
  "The hourly timer marking the ledger's store directories used.")

(defun romacs-live--touch-ledger ()
  "Mark the store directories the ledger names used now."
  (dolist (entry (plist-get romacs-live-ledger :entries))
    (when-let* ((dir (plist-get entry :dir)) ((file-directory-p dir)))
      (ignore-errors (set-file-times dir)))))

(defun romacs-live--keep-touching ()
  "Mark the ledger's directories used now, and hourly while it has entries."
  (romacs-live--touch-ledger)
  (cond ((and (plist-get romacs-live-ledger :entries) (not romacs-live--touch-timer))
         ;; Hourly: well inside the shortest keep time, a day.
         (setq romacs-live--touch-timer (run-at-time 3600 3600 #'romacs-live--touch-ledger)))
        ((and (not (plist-get romacs-live-ledger :entries)) romacs-live--touch-timer)
         (cancel-timer romacs-live--touch-timer)
         (setq romacs-live--touch-timer nil))))

(defun romacs-live--imaged-blobs ()
  "The store blobs the session images on disk name: a restart's pending
image, a kept one, a rollback's; `unreadable' when an image could not be
read, whose blobs are then unknown."
  (require 'warm-restart)
  ;; The store's path as an image prints it: `prin1''s escapes in place.
  (let ((pattern (concat (regexp-quote (substring (prin1-to-string (romacs-live--store)) 1 -1))
                         "\\([0-9a-f]\\{40,64\\}\\)/"))
        (blobs nil))
    (catch 'unreadable
      (dolist (dir (list (warm-restart--directory) (romacs-restart--directory)))
        (when (file-directory-p dir)
          (dolist (image (directory-files dir t "\\.image\\'"))
            (with-temp-buffer
              (set-buffer-multibyte nil)
              ;; Gone since the listing (a restore renamed it) or unread:
              ;; nothing is known safe to delete.
              (unless (ignore-errors (insert-file-contents-literally image) t)
                (throw 'unreadable 'unreadable))
              (goto-char (point-min))
              (while (re-search-forward pattern nil t)
                (push (match-string 1) blobs))))))
      (delete-dups blobs))))

(defun romacs-live-prune-store (&optional days)
  "Delete the content store's blob directories nothing needs: none a
session image names, none the ledger names, none used in the last DAYS
\(default `romacs-live-store-keep-days', at least one).  Nothing goes
when a session image cannot be read.  The deleted directories."
  (let* ((store (romacs-live--store))
         (days (max 1 (or days romacs-live-store-keep-days)))
         (imaged (romacs-live--imaged-blobs))
         (named (append (and (listp imaged) imaged)
                        (mapcar (lambda (e) (plist-get e :new)) (plist-get romacs-live-ledger :entries))))
         (old (time-subtract nil (days-to-time days)))
         (removed nil))
    (when (and (file-directory-p store) (listp imaged))
      (dolist (dir (directory-files store t "\\`[0-9a-f]\\{40,64\\}\\'"))
        (unless (or (member (file-name-nondirectory dir) named)
                    (time-less-p old (file-attribute-modification-time (file-attributes dir))))
          (when (ignore-errors (delete-directory dir t) t)
            (push dir removed)))))
    removed))

;;;; Keymaps, in place

(defun romacs-live--keymap-variables (entry)
  "The variables a load-history ENTRY defines whose value is a keymap list."
  (delete-dups
   (cl-loop for item in (cdr entry)
            when (and (symbolp item) (boundp item) (keymapp (default-value item)) (consp (default-value item)))
            collect item)))

(defun romacs-live--substitute-in (map pairs seen)
  "Make every NEW of PAIRS ((NEW . OLD) ...) held in MAP's cells OLD."
  (unless (memq map seen)
    (push map seen)
    (let ((tail map))
      (while (consp tail)
        (let ((item (car tail)))
          (cond ((char-table-p item)
                 (map-char-table (lambda (key value)
                                   (if-let* ((old (cdr (assq value pairs)))) (set-char-table-range item key old)
                                     (when (and (consp value) (keymapp value)) (setq seen (romacs-live--substitute-in value pairs seen)))))
                                 item))
                ((assq item pairs) (setcar tail (cdr (assq item pairs))))
                ((and (consp item) (keymapp item)) (setq seen (romacs-live--substitute-in item pairs seen)))
                ((consp item)
                 (let ((binding (cdr item)))
                   (cond ((assq binding pairs) (setcdr item (cdr (assq binding pairs))))
                         ((and (eq (car-safe binding) 'menu-item) (assq (nth 2 binding) pairs)) (setcar (nthcdr 2 binding) (cdr (assq (nth 2 binding) pairs))))
                         ((and (consp binding) (keymapp binding)) (setq seen (romacs-live--substitute-in binding pairs seen))))))))
        (when (assq (cdr-safe tail) pairs) (setcdr tail (cdr (assq (cdr tail) pairs))))
        (setq tail (cdr-safe tail)))))
  seen)

(defun romacs-live--substitute (pairs)
  "Put back each OLD keymap of PAIRS ((NEW . OLD) ...) wherever the load
left its NEW: inside the swapped maps (their parents and prefix maps), the
minor modes' map lists and the function cells of the file's prefix commands."
  (let ((seen nil))
    (dolist (pair pairs) (setq seen (romacs-live--substitute-in (cdr pair) pairs seen))))
  (dolist (alist (append (list minor-mode-map-alist minor-mode-overriding-map-alist)
                         (mapcar (lambda (e) (if (symbolp e) (and (boundp e) (symbol-value e)) e))
                                 emulation-mode-map-alists)))
    (dolist (cell alist)
      (when-let* ((old (and (consp cell) (cdr (assq (cdr cell) pairs))))) (setcdr cell old)))))

(defun romacs-live--before-keymaps (entry defaults)
  "Unbind the keymap variables ENTRY's file defines, so its load makes them
anew; their old objects, with the user's bindings (from DEFAULTS, an alist
of variable to its library's bindings, or :unknown)."
  (let ((saved (cl-loop for var in (romacs-live--keymap-variables entry)
                        collect (let* ((old (default-value var))
                                       (default (and (listp defaults) (assq var defaults))))
                                  (list var old (and default (romacs-live-forms-user-bindings
                                                              (romacs-live-forms-keymap-flat old t) (cdr default)))
                                        (and default t))))))
    (dolist (item saved) (makunbound (car item)))
    saved))

(defun romacs-live--after-keymaps (saved entry)
  "Give each old keymap in SAVED the contents its variable now has, set the
variable back to it and bind the user's keys again; the report rows."
  (let ((pairs nil) (rows nil))
    (pcase-dolist (`(,var ,old ,user ,known) saved)
      (let ((new (and (boundp var) (default-value var))))
        (cond ((not (and (consp new) (keymapp new)))
               (set-default var old)
               (push (list :variable var :kept "the file no longer makes it") rows))
              (t
               ;; A map the file gives no parent keeps the one it had: a
               ;; derived mode's map gets its parent when the mode runs.
               (let ((parent (keymap-parent old)))
                 (setcdr old (cdr new))
                 (when (and parent (not (keymap-parent old))) (set-keymap-parent old parent)))
               (set-default var old)
               (push (cons new old) pairs)
               ;; The user's keys, bound again; one whose prefix the map
               ;; now binds to a command is said instead.
               (let ((bound nil) (conflicts nil))
                 (pcase-dolist (`(,key . ,binding) user)
                   (if (condition-case nil (progn (define-key old key binding) t) (error nil))
                       (push key bound)
                     (push key conflicts)))
                 (push (list :variable var :replaced t :unchecked (not known)
                             :user (nreverse bound) :conflicts (nreverse conflicts))
                       rows))))))
    (romacs-live--substitute pairs)
    (dolist (item (cdr entry))
      (when-let* ((function (and (eq (car-safe item) 'defun) (cdr item)))
                  (old (and (fboundp function) (cdr (assq (symbol-function function) pairs)))))
        (fset function old)))
    (nreverse rows)))

(defun romacs-live--worker-keymap-defaults (files library variables callback)
  "`romacs-live-keymap-defaults-function' in a worker VM: the world alone,
FILES loaded, then LIBRARY."
  (if (not (and (not noninteractive) (fboundp 'isolate-spawn) (isolate-main-p)))
      (funcall callback nil)
    (condition-case nil
        (isolate-on-done
         (isolate-spawn '(lambda (files library variables)
                           (dolist (file files) (load file nil t))
                           (load library nil t)
                           (mapcar (lambda (var) (cons var (and (boundp var) (keymapp (symbol-value var))
                                                                (romacs-live-forms-keymap-flat (symbol-value var)))))
                                   variables))
                        files library variables :require '(romacs-live-forms) :fresh t)
         (lambda (future) (funcall callback (condition-case nil (isolate-await future 0) (error nil)))))
      (error (funcall callback nil)))))

;;;; Options, variables, faces

(defun romacs-live--untouched-option-p (var standard)
  "Whether option VAR has the value its STANDARD gives and nobody set it."
  (and (not (or (get var 'saved-value) (get var 'customized-value) (get var 'theme-value)))
       (default-boundp var)
       (condition-case nil (equal (default-value var) (eval (car standard) t)) (error nil))))

(defun romacs-live--before-values (entry record)
  "What ENTRY's file holds now that its load could leave wrong: options
with the standard before a failed load (`romacs-live-standard'), faces
with their spec, and literal `defvar's whose literal RECORD's diff changes."
  (let* ((old-defs (car (romacs-live-forms-definitions (plist-get record :old-forms))))
         (new-defs (car (romacs-live-forms-definitions (plist-get record :forms)))))
    (list :options (cl-loop for item in (cdr entry)
                            for standard = (and (symbolp item) (or (get item 'romacs-live-standard) (get item 'standard-value)))
                            when standard collect (list item (put item 'romacs-live-standard standard) (romacs-live--untouched-option-p item standard)))
          ;; `defface' names a face in load-history only when it first
          ;; defines it: the old text names it on every later update.
          :faces (cl-loop for face in (delete-dups
                                       (append (cl-loop for item in (cdr entry)
                                                        when (eq (car-safe item) 'defface) collect (cdr item))
                                               (cl-loop for (key) in old-defs
                                                        when (and (eq (car key) 'face) (facep (cadr key))) collect (cadr key))))
                          collect (progn
                                    (list face (get face 'face-defface-spec)
                                          (not (or (get face 'face-modified) (get face 'saved-face)
                                                   (get face 'customized-face) (get face 'theme-face))))))
          :literals (cl-loop for key in (plist-get (plist-get record :diff) :changed)
                             for var = (cadr key)
                             for old = (romacs-live-forms-initial (cdr (assoc key old-defs)))
                             for new = (romacs-live-forms-initial (cdr (assoc key new-defs)))
                             when (and (eq (car key) 'variable) old new
                                       (romacs-live-forms-literal-p (car old)) (romacs-live-forms-literal-p (car new))
                                       (not (get var 'romacs-live-keep)) (default-boundp var)
                                       (not (and (consp (default-value var)) (keymapp (default-value var)))))
                             collect (list var (equal (default-value var) (romacs-live-forms-literal-value (car old)))
                                           (romacs-live-forms-literal-value (car new))))
          :specs (cl-loop for (key . form) in new-defs when (eq (car key) 'face)
                          collect (cons (cadr key) (romacs-live-forms-face-spec form))))))

(defun romacs-live--after-values (saved)
  "Give what SAVED holds its new defaults where nobody changed it; the
report rows."
  (append
   (cl-loop for (var old untouched) in (plist-get saved :options)
            for new = (get var 'standard-value) do (put var 'romacs-live-standard nil)
            unless (equal old new)
            collect (if untouched
                        (condition-case err
                            (progn (funcall (or (get var 'custom-set) #'set-default) var (eval (car new) t))
                                   (list :option var :defaulted t))
                          (error (list :option var :error (error-message-string err))))
                      (list :option var :kept "you set it")))
   (cl-loop for (face old untouched) in (plist-get saved :faces)
            for form = (assq face (plist-get saved :specs))
            ;; A nil spec is a spec: only a missing or failing one is none.
            for new = (and form (condition-case nil (list (eval (cdr form) t)) (error nil)))
            when (and new (not (equal old (car new))))
            collect (if untouched
                        (progn (face-spec-set face (car new) 'face-defface-spec) (list :face face :respecified t))
                      (list :face face :kept "you set it")))
   (cl-loop for (var untouched new) in (plist-get saved :literals)
            collect (if untouched
                        (progn (set-default var new) (list :variable var :defaulted t))
                      (list :variable var :kept "its value changed since it was defined")))))

;;;; Apply

(defun romacs-live--load-name (path roots)
  "PATH's file name relative to the deepest `load-path' directory holding
its build copy: the name `load' and `require' find it by, a qualified one
\(semantic/wisent/grammar.el) for a file below a directory on the path.
Its base name when no directory holds it."
  (let ((places (if (string-prefix-p "lisp/" path)
                    (mapcar (lambda (root) (expand-file-name (substring path 5) root)) roots)
                  (list (expand-file-name path))))
        (best nil))
    (dolist (dir load-path)
      (when (stringp dir)
        (let ((dir (file-name-as-directory (expand-file-name dir))))
          (dolist (place places)
            (when (and (string-prefix-p dir place) (or (null best) (< (- (length place) (length dir)) (length best))))
              (setq best (substring place (length dir))))))))
    (or best (file-name-nondirectory path))))

(defun romacs-live--forget-history (keep path roots previous)
  "Drop the load-history entries of PATH's other copies than KEEP, so one
entry says what the session has of it: PREVIOUS, the name it was loaded
by before, and any other copy of the build's or the ledger's."
  (setq load-history
        (cl-remove-if (lambda (entry)
                        (let ((file (car-safe entry)))
                          (and (stringp file) (not (equal file keep))
                               (equal (or (and (equal file previous) path)
                                          (car (rassoc file romacs-live--retired))
                                          (romacs-live--relative file roots)
                                          (let ((e (cl-find-if (lambda (e) (equal (plist-get e :file) file))
                                                               (plist-get romacs-live-ledger :entries))))
                                            (plist-get e :path))
                                          file)
                                      path))))
                      load-history)))

(defun romacs-live--set-entry (entry)
  "Put ENTRY in the ledger in place of PATH's, or drop PATH's when ENTRY
has only `:path', with its directory first on `load-path' in place of the
old one's."
  (let* ((path (plist-get entry :path))
         (old (romacs-live--entry path))
         (others (cl-remove path (plist-get romacs-live-ledger :entries) :key (lambda (e) (plist-get e :path)) :test #'equal)))
    (when-let* ((dir (plist-get old :dir))
                ((not (equal dir (plist-get entry :dir))))
                ((not (cl-find dir others :key (lambda (e) (plist-get e :dir)) :test #'equal))))
      (setq load-path (delete dir load-path)))
    (when-let* ((dir (plist-get entry :dir)))
      (setq load-path (cons dir (delete dir load-path))))
    (setq romacs-live-ledger
          (list :build (or (plist-get romacs-live-ledger :build) (romacs-live-build))
                :entries (if (plist-get entry :file) (append others (list entry)) others)))
    (unless (plist-get romacs-live-ledger :entries) (setq romacs-live-ledger nil))))

(defun romacs-live--foreign-setq-warnings (record)
  "Warnings for RECORD's top-level `setq's of variables other files define."
  (let ((defined (cl-loop for (key) in (car (romacs-live-forms-definitions (plist-get record :forms)))
                          when (memq (car key) '(variable constant option keymap)) collect (cadr key))))
    (mapcar (lambda (var) (format "sets %s, a variable another file defines" var))
            (romacs-live-forms-foreign-setqs (plist-get record :forms) defined))))

(defun romacs-live--entry-fields (record store label)
  "The ledger entry RECORD's file makes, its copy STORE, from LABEL's source
unless RECORD names its own; its `:state' still to add."
  (let ((path (plist-get record :path)))
    (list :path path :file store :dir (directory-file-name (expand-file-name (plist-get record :new) (romacs-live--store)))
          :base (plist-get record :base) :new (plist-get record :new)
          ;; The build's own copy, whatever patches came between.
          :origin (or (plist-get (romacs-live--entry path) :origin) (plist-get record :build-blob))
          :source (or (plist-get record :source) label) :time (float-time))))

(defun romacs-live--reload (record name loaded-p defaults roots)
  "Load RECORD by NAME, updating keymaps, values and load history.
LOADED-P names the previous copy.  DEFAULTS and ROOTS come from the plan."
  (let* ((path (plist-get record :path))
         (entry (romacs-live--history-entry loaded-p))
         (values (romacs-live--before-values entry record))
         (exact (plist-get record :exact))
         (target (or exact (locate-file (file-name-sans-extension name) load-path (get-load-suffixes))))
         (keymaps nil) (start (float-time)) (keymap-rows nil)
         (failure (unwind-protect
                      (condition-case err
                          (progn (setq keymaps (romacs-live--before-keymaps
                                                entry (if defaults (cdr (assoc path defaults)) :unknown)))
                                 (load (or exact (file-name-sans-extension name)) nil t)
                                 nil)
                        (error (error-message-string err))
                        (quit "stopped by C-g"))
                    ;; Whatever happened, every map is bound again.
                    (setq keymap-rows (romacs-live--after-keymaps keymaps entry))))
         (ms (round (* 1000 (- (float-time) start))))
         ;; The load's own entry, wherever an after-load hook's
         ;; loads put theirs.
         (loaded-as (if (assoc target load-history) target (car-safe (car load-history))))
         (value-rows (and (not failure) (romacs-live--after-values values))))
    (when (and (not failure) (stringp loaded-as)) (romacs-live--forget-history loaded-as path roots loaded-p))
    (list :ms ms :keymaps keymap-rows :values value-rows
          :warnings (romacs-live--foreign-setq-warnings record) :error failure)))

(defun romacs-live--load (record loaded label defaults roots)
  "Load RECORD's file over the session, handling what a `load' leaves
wrong; its report row.  A file loads by its name on `load-path': a store
copy from its directory, put first; a file back to its build's content
from the build's tree, once its copy's directory is gone."
  (let* ((path (plist-get record :path))
         (loaded-p (gethash path loaded))
         ;; Loaded since the survey: it loads now.
         (action (pcase (plist-get record :action)
                   ('stage (if loaded-p 'load 'stage))
                   ('revert (if loaded-p 'revert 'unstage))
                   (action action)))
         (name (romacs-live--load-name path roots))
         (store (and (memq action '(load stage)) (romacs-live--store-put (plist-get record :new) name (plist-get record :bytes))))
         (fields (and store (romacs-live--entry-fields record store label)))
         (row (romacs-live--report-row record action)))
    (pcase action
      ((or 'stage 'unstage)
       (romacs-live--set-entry (if fields (append fields (list :state 'staged)) (list :path path)))
       (setq romacs-live--retired (assoc-delete-all path romacs-live--retired))
       row)
      (_
       (let ((previous (romacs-live--entry path)))
         (unless (eq action 'dependent) (romacs-live--set-entry (or fields (list :path path))))
         (let ((result (romacs-live--reload record name loaded-p defaults roots)))
           (if (plist-get result :error)
               (when-let* ((partial (or fields previous)))
                 (romacs-live--set-entry (plist-put (copy-sequence partial) :state 'partial)))
             (setq romacs-live--retired (assoc-delete-all path romacs-live--retired))
             (when fields (romacs-live--set-entry (append fields (list :state 'loaded)))))
           (append row result)))))))

(defun romacs-live--delete (record loaded)
  "Retire RECORD from replay, keeping the identity of its LOADED code."
  (let* ((path (plist-get record :path))
         (entry (romacs-live--entry path))
         (file (or (gethash path loaded) (car (romacs-live--history-entry (plist-get entry :file)))))
         (action (if (and entry (not file)) 'unstage 'deleted))
         (row (romacs-live--report-row record action)))
    (when entry
      (romacs-live--set-entry (list :path path))
      (when file (setf (alist-get path romacs-live--retired nil nil #'equal) file))
      (setq row (plist-put row :warnings (list (romacs-live--retirement-warning file)))))
    row))

(defun romacs-live--gone (rows)
  "The functions the report ROWS say their files no longer define and no
loaded file does: those another file defines (moved, or defined twice)
are not gone."
  (let ((load-history (if romacs-live--retired
                          (cl-remove-if (lambda (item) (rassoc (car item) romacs-live--retired)) load-history)
                        load-history)))
    (cl-loop for row in rows
             append (cl-loop for key in (plist-get (plist-get row :diff) :removed)
                             when (and (memq (car key) '(function macro)) (fboundp (cadr key))
                                       (not (symbol-file (cadr key) 'defun)))
                             collect (cadr key)))))

(defun romacs-live-apply (plan &optional unbind-gone)
  "Load PLAN's files; the report, a plist: `:label', `:rows' (one a file),
`:gone' (functions no file defines any more), `:unbound', `:warnings',
`:failed' (the file that stopped the update, or nil) and `:ms'.  An
update stops at a file that signals; the files after it are not loaded.
UNBIND-GONE: `fmakunbound' the gone functions (a function, asked with
their list, or t)."
  (let* ((roots (romacs-live--lisp-roots (plist-get (romacs-live-build) :root)))
         (loaded (romacs-live--loaded roots))
         (defaults (plist-get plan :keymap-defaults))
         (romacs-live-forms--declared (plist-get plan :declared))
         ;; Loaded since the survey, so staged by the plan: checked now,
         ;; before any file loads.
         (late (cl-loop for r in (plist-get plan :records)
                        when (and (eq (plist-get r :action) 'stage) (gethash (plist-get r :path) loaded))
                        append (romacs-live--layout-refusals (plist-get r :path) (plist-get r :old-forms) (plist-get r :forms))))
         (start (float-time)))
    (if late
        (list :label (plist-get plan :label) :refusals late)
      (romacs-live--apply-records plan loaded defaults roots start unbind-gone))))

(defun romacs-live--apply-records (plan loaded defaults roots start unbind-gone)
  "Load PLAN's records with LOADED, DEFAULTS and ROOTS, begun at START,
and UNBIND-GONE; the report (`romacs-live-apply')."
  (let ((rows nil) (failed nil))
    (cl-loop for record in (plist-get plan :records)
             until failed
             do (if (memq (plist-get record :action) '(deleted unstage))
                    (push (romacs-live--delete record loaded) rows)
                  (let ((row (romacs-live--load record loaded (plist-get plan :label) defaults roots)))
                    (push row rows)
                    (when (plist-get row :error) (setq failed (plist-get row :path))))))
    (setq rows (nreverse rows))
    (let* ((gone (romacs-live--gone rows))
           (unbound (and gone unbind-gone
                         (or (eq unbind-gone t) (condition-case nil (funcall unbind-gone gone) (quit nil)))
                         (progn (mapc #'fmakunbound gone) gone))))
      (romacs-live--refresh-mode-line)
      (list :label (plist-get plan :label) :rows rows :gone gone :unbound unbound
            :warnings (plist-get plan :warnings) :failed failed
            :ms (round (* 1000 (- (float-time) start)))))))

;;;; The update

(defun romacs-live--worker-p ()
  (and (not noninteractive) (fboundp 'isolate-spawn) (fboundp 'isolate-main-p) (isolate-main-p)))

(defun romacs-live--survey-then (request callback)
  "Survey REQUEST in a worker VM, or here in batch; CALLBACK gets the
survey, or signals' text as (:error TEXT)."
  (let ((source (plist-get request :source))
        (answer (lambda (thunk) (funcall callback (condition-case err (funcall thunk)
                                                     (error (list :error (error-message-string err))))))))
    (cond
     ((eq (plist-get source :kind) 'ledger)
      ;; A replay reads the store and the build's own files: no git.
      (funcall answer (lambda () (romacs-live--replay-survey (plist-get source :ledger)))))
     ((romacs-live--worker-p)
      (isolate-on-done (isolate-spawn 'romacs-live-survey request :require '(romacs-live-source))
                       (lambda (future) (funcall answer (lambda () (isolate-await future 0))))))
     (t (funcall answer (lambda () (romacs-live-survey request)))))))

(defun romacs-live--defaults-then (plan callback)
  "PLAN with `:keymap-defaults' (path to its keymaps' library defaults),
given to CALLBACK."
  (let* ((roots (romacs-live--lisp-roots (plist-get (romacs-live-build) :root)))
         (loaded (romacs-live--loaded roots))
         (wanted (cl-loop for r in (plist-get plan :records)
                          for vars = (and (memq (plist-get r :action) '(load revert dependent))
                                          (romacs-live--keymap-variables (romacs-live--history-entry (gethash (plist-get r :path) loaded))))
                          when vars collect (list (plist-get r :path) (gethash (plist-get r :path) loaded) vars)))
         (ledger (mapcar (lambda (e) (plist-get e :file)) (plist-get romacs-live-ledger :entries)))
         (results nil))
    (if (or (null wanted) (null romacs-live-keymap-defaults-function))
        (funcall callback plan)
      (let ((pending (length wanted)))
        (pcase-dolist (`(,path ,file ,vars) wanted)
          (funcall romacs-live-keymap-defaults-function (remove file ledger) file vars
                   (lambda (defaults)
                     (push (cons path defaults) results)
                     (when (zerop (cl-decf pending))
                       (funcall callback (append plan (list :keymap-defaults
                                                            (cl-remove-if-not #'cdr results))))))))))))

(defun romacs-live-start (source callback &rest options)
  "Update the session from SOURCE (`romacs-live-survey''s `:source') and
call CALLBACK with the report, or with (:refusals REASONS) when nothing
loaded.  OPTIONS: `:plan-only' (CALLBACK gets the plan's summary, nothing
loads) and `:unbind-gone' (as `romacs-live-apply')."
  (when romacs-live--running (user-error "A live update is already running"))
  (setq romacs-live--running source)
  (let ((finish (lambda (report) (setq romacs-live--running nil romacs-live-last-report report)
                  ;; The tree the ledger came from: where its suites are.
                  (when (and (cl-some (lambda (r) (memq (plist-get r :action) '(load stage revert dependent)))
                                      (plist-get report :rows))
                             (not (plist-get report :plan))
                             (not (eq (plist-get source :kind) 'ledger)))
                    (setq romacs-live-last-source source))
                  (funcall callback report))))
    (condition-case err
        (romacs-live--survey-then
         (romacs-live--request source)
         (lambda (survey)
           (condition-case err
               (if (plist-get survey :error)
                   (funcall finish (list :refusals (list (plist-get survey :error))))
                 (let* ((roots (romacs-live--lisp-roots (plist-get (romacs-live-build) :root)))
                        (plan (romacs-live-plan survey (romacs-live--loaded roots))))
                   (if (or (plist-get plan :refusals) (plist-get options :plan-only))
                       (funcall finish (romacs-live--plan-report plan))
                     (romacs-live--defaults-then
                      plan (lambda (plan)
                             (funcall finish (condition-case err
                                                 (append (romacs-live-apply plan (plist-get options :unbind-gone))
                                                         (list :dropped (plist-get plan :dropped)))
                                               ((error quit) (list :stopped (romacs-live--stopped err))))))))))
             ((error quit) (funcall finish (list :refusals (list (romacs-live--stopped err))))))))
      ((error quit) (setq romacs-live--running nil) (signal (car err) (cdr err))))))

(defun romacs-live--stopped (condition)
  "What CONDITION, an error or a quit, says of the update it stopped."
  (if (eq (car condition) 'quit)
      "Stopped by C-g: the ledger says what loaded"
    (error-message-string condition)))

(defun romacs-live--repository ()
  "The repository a branch or commit comes from."
  (or romacs-live-repository
      (when-let* ((top (locate-dominating-file default-directory #'romacs-live--tree-p)))
        (expand-file-name top))
      (user-error "No repository: set `romacs-live-repository' or update from a worktree")))

(defun romacs-live-source (text &optional repository)
  "The source TEXT names: an existing directory is a worktree, an existing
file a file, anything else a branch or commit of REPOSITORY."
  (let ((file (expand-file-name text)))
    (cond ((and (file-directory-p file) (romacs-live--tree-p file))
           (list :kind 'worktree :directory file))
          ((file-regular-p file) (list :kind 'files :files (list file)))
          (t (list :kind 'rev :rev text :repository (or repository (romacs-live--repository)))))))

;;;; Across a restart, and back to the build

(defun romacs-live--image-part ()
  "The ledger as a session image's part (`warm-restart-image-part-functions'):
the successor puts its files back (`romacs-live-restore-ledger')."
  (and (plist-get romacs-live-ledger :entries)
       (cons 'romacs-live-restore-ledger (copy-tree romacs-live-ledger))))

(add-hook 'warm-restart-image-part-functions #'romacs-live--image-part)

;;;###autoload
(defun romacs-live-restore-ledger (ledger done)
  "Put LEDGER's live files back over this session, then call DONE: a
restart's successor does, from its image (`romacs-live--image-part'),
before any buffer comes back.  The files the build has since taken, or
whose base it no longer has, are left out, and the report
\(`romacs-live-ledger') says so.  A session with live files or an update
of its own refuses: its patches would run unrecorded."
  (when (or romacs-live--running (plist-get romacs-live-ledger :entries))
    (user-error "This session runs live files of its own: the image's ledger is not put back"))
  (romacs-live-start (list :kind 'ledger :ledger ledger)
                     (lambda (report)
                       (message "%s" (romacs-live-summary report))
                       (romacs-live--refresh-mode-line)
                       (funcall done))))

;;;###autoload
(defun romacs-session-reset-target ()
  "The installed build a reset goes to: the one the server watches
\(`romacs-server-build-watch'), else this session's own executable with
its runtime (`warm-restart--target'): never another build, one a restart
command names or one beside the runtime."
  (let ((watch (bound-and-true-p romacs-server-build-watch)))
    (if (and (stringp watch) (file-exists-p watch))
        watch
      (expand-file-name invocation-name invocation-directory))))

;;;###autoload
(defun romacs-session-reset (&optional keep-buffers)
  "Restart onto the installed build with a fresh session: its image and
init only, no live files (`romacs-live-ledger'), kill ring, registers,
histories or kept globals; the content store loses what no session needs
\(`romacs-live-prune-store').  Unsaved text is carried, as every restart
carries it, and so are agent sessions and the keeper's terminals, the
user's work outside the session.  With a prefix argument, KEEP-BUFFERS:
the file buffers and their windows too.  The same supervised restart as
`romacs-restart', once the editor is idle (`warm-restart-request')."
  (interactive (list current-prefix-arg))
  (require 'warm-restart)
  (let ((target (romacs-session-reset-target))
        (live (length (plist-get romacs-live-ledger :entries))))
    (when (or (not (called-interactively-p 'any))
              (yes-or-no-p (format "Reset onto %s%s, dropping histories and the kill ring%s? "
                                   (abbreviate-file-name target)
                                   (if (> live 0) (format " without its %d live files" live) "")
                                   (if keep-buffers "" " and every buffer but unsaved ones"))))
      (warm-restart-request :target target :fresh (if keep-buffers 'buffers 'unsaved))
      ;; What no session needs goes from the store with the reset.
      (romacs-live-prune-store)
      (message "Resetting once the editor is idle"))))

;;;; Interactive updates

;;;###autoload
(defun romacs-live-ledger ()
  "Show what this session runs beyond its build, and the last update."
  (interactive)
  (with-current-buffer (get-buffer-create "*romacs-live*")
    (romacs-live-ledger-mode)
    (romacs-live-ledger-refresh)
    (pop-to-buffer (current-buffer))))

(defun romacs-live--refresh-mode-line ()
  "Show the ledger's mark in the mode line while it has entries, its
store directories marked used."
  (romacs-live--keep-touching)
  (let ((entries (plist-get romacs-live-ledger :entries)))
    (setq romacs-live-mode-line
          (and entries
               (romacs-live--mode-line-mark (plist-get romacs-live-ledger :build) entries
                                            (make-mode-line-mouse-map 'mouse-1 #'romacs-live-ledger))))
    (when (and entries (not (and (listp global-mode-string) (memq 'romacs-live-mode-line global-mode-string))))
      ;; A list headed by a string: one headed by a symbol is a conditional.
      (setq global-mode-string (append (cond ((null global-mode-string) (list ""))
                                             ((and (listp global-mode-string) (stringp (car global-mode-string)))
                                              global-mode-string)
                                             (t (list "" global-mode-string)))
                                       '(romacs-live-mode-line))))
    (force-mode-line-update t)))

;;;###autoload
(defun romacs-live-update (source &optional unbind-gone)
  "Load into this session the Lisp SOURCE has that it lacks.
SOURCE is beta, a branch or a commit of `romacs-live-repository', a
worktree directory, or a file.  Every file whose content differs from
what the session loaded loads, in dependency order; a file the session has
not loaded waits, first on `load-path'.  With a prefix argument
\(UNBIND-GONE), offer to unbind the functions the files no longer define.
The report is in the *romacs-live* buffer (`romacs-live-ledger')."
  (interactive (list (read-string (format-prompt "Live update from (beta, a branch, a worktree or a file)" "beta")
                                  nil nil "beta")
                     current-prefix-arg))
  (romacs-live-start (if (stringp source) (romacs-live-source source) source)
                       (lambda (report)
                         (message "%s" (romacs-live-summary report))
                         (when (get-buffer "*romacs-live*")
                           (with-current-buffer "*romacs-live*" (romacs-live-ledger-refresh))))
                       :unbind-gone (and unbind-gone
                                         (lambda (gone) (y-or-n-p (format "Unbind %s? " (mapconcat #'symbol-name gone ", ")))))))

;;;; As an MCP tool

;;;###autoload
(defun romacs-live-mcp-update (arguments)
  "The `romacs_live_update' tool: ARGUMENTS name the source."
  (romacs-mcp-check-instance arguments)
  (let* ((files (gethash "files" arguments)) (text (gethash "source" arguments)) (repo (gethash "repository" arguments))
         (source (cond ((and files (> (length files) 0))
                        (list :kind 'files :files (mapcar (lambda (f) (expand-file-name f repo)) (append files nil))))
                       (text (romacs-live-source text repo))
                       (t (user-error "Give source or files"))))
         (done nil))
    (romacs-live-start source (lambda (report) (setq done (list (romacs-live--json (append (list :summary (romacs-live-summary report)) report)))))
                       :plan-only (eq (gethash "plan" arguments) t)
                       :unbind-gone (eq (gethash "unbindGone" arguments) t))
    (romacs-mcp-defer (lambda () done))))

(provide 'romacs-live)
;;; romacs-live.el ends here
