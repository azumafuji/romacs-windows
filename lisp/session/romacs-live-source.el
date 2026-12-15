;;; romacs-live-source.el --- Read and compare Live Update sources  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A survey compares files from Git or disk with the session's build
;; and live copies.  The worker only needs the request.  The main VM
;; plans the changes against loaded definitions before applying any.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-live-forms)

(declare-function romacs-runtime-epoch "crates/romacs-vm/src/prims/sysname.rs" ())
(declare-function cl-struct-slot-info "cl-macs" (struct-type))

(defvar romacs-live-ledger nil
  "What this session runs beyond its build: a plist, `:build' (the build's
`:commit', `:tree' and `:root') and `:entries', one plist a file: `:path'
\(lisp/... in a Romacs tree, else absolute), `:file' (its copy in the
content store), `:base' and `:new' (git blobs: what the session had, what
it has), `:source', `:time' and `:state' (`loaded', `staged' or
`partial').  Nil when no files are staged or kept for replay.")

(defvar romacs-live--retired nil
  "Deleted live paths and their load-history filenames, for re-addition.
Local to this session.  No entry here is staged or replayed.")

;;;; The build and what the session loaded

(defun romacs-live--runtime-root ()
  "This session's runtime root: the directory holding its build.json, else
`ROMACS_RUNTIME_ROOT', else nil."
  (let ((candidates (delq nil (list (getenv "ROMACS_RUNTIME_ROOT") invocation-directory
                                    (and invocation-directory (expand-file-name ".." invocation-directory))))))
    (or (cl-find-if (lambda (dir) (file-exists-p (expand-file-name "build.json" dir))) candidates)
        (getenv "ROMACS_RUNTIME_ROOT"))))

(defun romacs-live-build ()
  "This session's build as a plist with `:commit', `:tree', `:root' and `:epoch'.
The commit is nil when the runtime root has no build.json."
  (let* ((root (romacs-live--runtime-root))
         (file (and root (expand-file-name "build.json" root)))
         (record (and file (file-readable-p file)
                      (ignore-errors (with-temp-buffer (insert-file-contents file)
                                                       (json-parse-buffer :object-type 'plist :null-object nil))))))
    (list :commit (plist-get record :commit) :tree (plist-get record :tree) :root root
          :epoch (and (fboundp 'romacs-runtime-epoch) (romacs-runtime-epoch)))))

(defun romacs-live--lisp-roots (root)
  "The directory names under which ROOT's Lisp tree is loaded from."
  (delete-dups
   (cl-loop for dir in (delq nil (list (and root (expand-file-name "lisp" root))
                                       (and root (expand-file-name "share/romacs/lisp" root))
                                       (and (bound-and-true-p lisp-directory) lisp-directory)))
            when (file-directory-p dir)
            append (list (file-name-as-directory (expand-file-name dir))
                         (file-name-as-directory (file-truename dir))))))

(defun romacs-live--relative (file roots)
  "FILE as lisp/... when it is under one of ROOTS, else nil."
  (cl-loop for root in roots
           when (string-prefix-p root file) return (concat "lisp/" (substring file (length root)))))

(defun romacs-live--entry (path)
  "The ledger's entry for PATH, or nil."
  (cl-find path (plist-get romacs-live-ledger :entries) :key (lambda (e) (plist-get e :path)) :test #'equal))

(defun romacs-live--loaded (roots)
  "A table of the files the session loaded, each path (lisp/... or
absolute) to the name load-history has it by: the build's copy, a store
copy of the ledger's, or a file by its own name."
  (let ((table (make-hash-table :test #'equal))
        (stored (make-hash-table :test #'equal)))
    (pcase-dolist (`(,path . ,file) romacs-live--retired) (puthash file path stored))
    (dolist (entry (plist-get romacs-live-ledger :entries))
      (puthash (file-truename (plist-get entry :file)) (plist-get entry :path) stored))
    (dolist (entry (reverse load-history))
      (when-let* ((file (and (stringp (car entry)) (car entry))))
        (puthash (or (gethash file stored) (gethash (ignore-errors (file-truename file)) stored)
                     (romacs-live--relative file roots) file)
                 file table)))
    table))

(defun romacs-live--request (source)
  (let* ((build (or (plist-get romacs-live-ledger :build) (romacs-live-build)))
         (roots (romacs-live--lisp-roots (plist-get build :root))))
    (list :source source :build build
          ;; A partial entry's file loads again: it has no blob to compare.
          :ledger (mapcar (lambda (e) (list (plist-get e :path) (plist-get e :new) (plist-get e :file)
                                            (eq (plist-get e :state) 'partial)))
                          (plist-get romacs-live-ledger :entries))
          :retired romacs-live--retired
          :loaded (hash-table-keys (romacs-live--loaded roots)))))

;;;; Sources

(defun romacs-live--git (directory &rest args)
  "Git ARGS in DIRECTORY: its output as bytes; signal when it fails."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (let* ((coding-system-for-read 'no-conversion)
           (default-directory (file-name-as-directory directory))
           (status (apply #'call-process "git" nil (list t nil) nil args)))
      (unless (eql status 0)
        (error "git %s failed in %s" (string-join args " ") directory))
      (buffer-string))))

(defun romacs-live--z (bytes)
  "BYTES, a NUL-separated git listing, as decoded strings."
  (mapcar (lambda (s) (decode-coding-string s 'utf-8)) (split-string bytes "\0" t)))

(defun romacs-live--blob (bytes)
  "The git blob id of BYTES, as `git hash-object' names them."
  (secure-hash 'sha1 (concat (string-to-unibyte (format "blob %d\0" (length bytes))) bytes)))

(defun romacs-live--read-file (file)
  "FILE's (BLOB . BYTES), read once, or nil when it is no regular file."
  (and (file-regular-p file)
       (let ((bytes (romacs-live--bytes file))) (cons (romacs-live--blob bytes) bytes))))

(defun romacs-live--bytes (file)
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (let ((coding-system-for-read 'no-conversion)) (insert-file-contents-literally file))
    (buffer-string)))

(defconst romacs-live--epoch-directory "etc/romacs-runtime-epoch.d")

(defun romacs-live--tree-p (directory)
  "Whether DIRECTORY holds a Romacs runtime generation."
  (or (file-directory-p (expand-file-name romacs-live--epoch-directory directory))
      (file-regular-p (expand-file-name "etc/romacs-runtime-epoch" directory))))

(defun romacs-live--tree-of (file)
  "The Romacs tree whose lisp/ contains FILE, or nil."
  (when-let* ((dir (locate-dominating-file file #'romacs-live--tree-p)))
    (and (string-prefix-p (expand-file-name "lisp/" dir) (expand-file-name file)) (expand-file-name dir))))

(defun romacs-live--epoch-digest (names)
  "The runtime generation recorded by fragment NAMES, or nil."
  (when names
    (secure-hash 'sha256 (mapconcat (lambda (name) (concat name "\0")) (sort names #'string<) ""))))

(defun romacs-live--tree-epoch (tree)
  "Read the fragment names from TREE and return their runtime generation."
  (let ((dir (expand-file-name romacs-live--epoch-directory tree)))
    (when (file-directory-p dir)
      (romacs-live--epoch-digest (directory-files dir nil directory-files-no-dot-files-regexp t)))))

(defun romacs-live--revision-epoch (repo sha)
  "Read the fragment names from SHA in REPO and return their generation."
  (let ((dir (concat romacs-live--epoch-directory "/")))
    (romacs-live--epoch-digest
     (mapcar (lambda (path) (substring path (length dir)))
             (romacs-live--z (romacs-live--git repo "ls-tree" "-rz" "--name-only" sha "--" dir))))))

(defun romacs-live--epoch-refusals (epochs expected)
  "Why the source EPOCHS cannot load in a build of generation EXPECTED."
  (cl-loop for epoch in (delete-dups epochs)
           unless (and expected (equal epoch expected))
           collect (format "The runtime epoch is %s and this executable was built for %s. It needs an install"
                           (or epoch "unavailable") (or expected "an unknown generation"))))

(defun romacs-live--short (rev) (substring rev 0 (min 9 (length rev))))

(defun romacs-live--candidates (source commit)
  "Candidates from SOURCE compared to COMMIT as (LABEL NAMES EPOCHS READ).
NAMES are changed paths.  EPOCHS are the source runtime generations.
READ returns (BLOB . BYTES) for a path, or nil if absent."
  (pcase (plist-get source :kind)
    ('rev
     (let* ((repo (plist-get source :repository))
            (sha (string-trim (romacs-live--git repo "rev-parse" "--verify" (concat (plist-get source :rev) "^{commit}")))))
       (list (format "%s@%s" (plist-get source :rev) (romacs-live--short sha))
             (romacs-live--z (romacs-live--git repo "diff" "--name-only" "-z" commit sha))
             (list (romacs-live--revision-epoch repo sha))
             (lambda (path)
               (let ((line (romacs-live--git repo "ls-tree" sha "--" path)))
                 (when (string-match "\\`[0-9]+ blob \\([0-9a-f]+\\)\t" line)
                   (let ((blob (match-string 1 line)))
                     (cons blob (romacs-live--git repo "cat-file" "blob" blob)))))))))
    ('worktree
     (let* ((tree (file-name-as-directory (expand-file-name (plist-get source :directory))))
            (head (string-trim (romacs-live--git tree "rev-parse" "HEAD")))
            (dirty (not (string-empty-p (romacs-live--git tree "status" "--porcelain" "--" "lisp")))))
       (list (format "%s@%s%s" (file-name-nondirectory (directory-file-name tree)) (romacs-live--short head)
                     (if dirty "+dirty" ""))
             (delete-dups (append (romacs-live--z (romacs-live--git tree "diff" "--name-only" "-z" commit))
                                  (romacs-live--z (romacs-live--git tree "ls-files" "-z" "--others" "--exclude-standard" "--" "lisp"))))
             (list (romacs-live--tree-epoch tree))
             (lambda (path) (romacs-live--read-file (expand-file-name path tree))))))))

(defun romacs-live--files-candidates (files)
  "Candidates from explicit FILES as (LABEL NAMES EPOCHS READ)."
  (let (paths epochs)
    (dolist (file files)
      (let* ((file (expand-file-name file)) (tree (romacs-live--tree-of file))
             (key (if tree (file-relative-name file tree) file)))
        (when tree (push (romacs-live--tree-epoch tree) epochs))
        (unless (assoc key paths) (push (cons key file) paths))))
    (setq paths (nreverse paths))
    (list (if (cdr paths) (format "%d files" (length paths)) (file-name-nondirectory (cdar paths)))
          (mapcar #'car paths) epochs
          (lambda (path) (romacs-live--read-file (cdr (assoc path paths)))))))

(defun romacs-live--text (bytes)
  (and bytes (decode-coding-string bytes 'utf-8)))

;;;; The survey

(defun romacs-live--installed-file (path root)
  "Read PATH's build copy under Lisp ROOT, if it has one."
  (and root (string-prefix-p "lisp/" path)
       (romacs-live--read-file (expand-file-name (substring path 5) root))))

(defun romacs-live--survey-file (path read root request)
  "Compare PATH from READ with REQUEST's session and installed Lisp ROOT.
A partial load is retried.  A retired file loads again if it returns,
even when its text matches the build."
  (let* ((installed (romacs-live--installed-file path root))
         (stored (cdr (assoc path (plist-get request :ledger))))
         (previous (and (not stored) (cdr (assoc path (plist-get request :retired)))))
         (base (or (car stored) (car installed)))
         (got (funcall read path)))
    (unless (if previous (null got)
              (and base (not (nth 2 stored)) (equal (car got) base)))
      (let ((file (or previous (nth 1 stored))))
        (list :path path :base base :new (car got) :build-blob (car installed)
              :bytes (cdr got) :text (romacs-live--text (cdr got))
              :old (romacs-live--text
                    (cond ((and file (file-regular-p file)) (romacs-live--bytes file))
                          (previous (error "%s: retired copy missing. Run romacs-restart before reloading" path))
                          (t (cdr installed))))
              :loaded (and (member path (plist-get request :loaded)) t))))))

(defun romacs-live--survey-paths (names epochs request explicit)
  "Classify NAMES and EPOCHS for REQUEST into (PATHS REFUSALS WARNINGS).
Unless the files are EXPLICIT, also check live and retired paths.
They may have returned to the build's contents, absent from the diff."
  (let* ((build (plist-get request :build))
         (refusals (romacs-live--epoch-refusals epochs (plist-get build :epoch)))
         (paths nil) (rust 0))
    (dolist (name names)
      (cond ((or (string-prefix-p "lisp/vm/" name) (equal name "lisp/bundled.json"))
             (push (format "%s is read by the VM itself: it needs an install" name) refusals))
            ((and (string-suffix-p ".el" name) (or explicit (string-prefix-p "lisp/" name)))
             (push name paths))
            ((string-prefix-p "crates/" name) (cl-incf rust))))
    (unless explicit
      (dolist (entry (append (plist-get request :ledger) (plist-get request :retired)))
        (when (string-prefix-p "lisp/" (car entry))
          (cl-pushnew (car entry) paths :test #'equal))))
    (list (sort paths #'string<) (nreverse refusals)
          (when (> rust 0)
            (list (format "%d Rust files differ from build %s: Lisp that needs them waits for an install"
                          rust (romacs-live--short (plist-get build :commit))))))))

(defun romacs-live-survey (request)
  "What REQUEST's source has that this session lacks, as data.
REQUEST is a plist: `:source' (`:kind' `rev' with `:repository' and
`:rev', `worktree' with `:directory', `files' with `:files'), `:build'
\(`romacs-live-build'), `:ledger' (an alist of path to (BLOB FILE PARTIAL)),
`:retired' (paths to previous filenames) and `:loaded' (the paths the
session loaded).  The value is a plist:
`:label', `:files' (one plist a path that differs: `:path', `:base',
`:new' and `:build-blob' blobs, `:bytes', `:old' text, `:text', `:loaded'),
`:refusals' and `:warnings' (strings)."
  (let* ((source (plist-get request :source))
         (explicit (eq (plist-get source :kind) 'files))
         (build (plist-get request :build))
         (commit (plist-get build :commit))
         (root (and commit (car (romacs-live--lisp-roots (plist-get build :root))))))
    (if (not (or commit explicit))
        (list :label nil :files nil
              :refusals (list (format "This session's build is unknown: no build.json in %s; name the files instead"
                                      (or (plist-get build :root) "its runtime root")))
              :warnings nil)
      (pcase-let* ((`(,label ,names ,epochs ,read)
                    (if explicit (romacs-live--files-candidates (plist-get source :files))
                      (romacs-live--candidates source commit)))
                   (`(,paths ,refusals ,warnings)
                    (romacs-live--survey-paths names epochs request explicit)))
        (list :label label
              :files (cl-loop for path in paths
                              for file = (romacs-live--survey-file path read root request)
                              when file collect file)
              :refusals refusals :warnings warnings)))))

(defun romacs-live--replay-survey (ledger)
  "A survey (`romacs-live-survey''s value) that puts LEDGER's files back
over this session's build, each from its store file while its base is
still the build's copy.  An entry the build now has is `landed', one
whose base the build no longer has `superseded', a partial one or one
whose store file is gone `dropped': each left out, and said."
  (let* ((build (romacs-live-build))
         (roots (romacs-live--lisp-roots (plist-get build :root)))
         (root (and (plist-get build :commit) (car roots)))
         (loaded (romacs-live--loaded roots))
         (files nil) (dropped nil))
    (dolist (entry (plist-get ledger :entries))
      (let* ((path (plist-get entry :path))
             (installed (romacs-live--installed-file path root))
             (store (romacs-live--read-file (plist-get entry :file)))
             (origin (if (plist-member entry :origin) (plist-get entry :origin) (plist-get entry :base)))
             (why (cond ((equal (car installed) (plist-get entry :new)) 'landed)
                        ((not (equal (car installed) origin)) 'superseded)
                        ((eq (plist-get entry :state) 'partial) 'partial)
                        ((not (equal (car store) (plist-get entry :new))) 'lost))))
        (if why
            (push (list :path path :why why) dropped)
          (push (list :path path :base origin :new (plist-get entry :new)
                      :build-blob (car installed) :bytes (cdr store) :text (romacs-live--text (cdr store))
                      :old (romacs-live--text (cdr installed)) :source (plist-get entry :source)
                      :loaded (and (gethash path loaded) t))
                files))))
    (list :label "the ledger" :files (nreverse files) :refusals nil :warnings nil :dropped (nreverse dropped))))

;;;; The plan: decisions, before anything loads

(defun romacs-live--layout-now (name)
  "The slot names struct NAME has in this session, or nil."
  (and (get name 'cl--class) (fboundp 'cl-struct-slot-info)
       (ignore-errors (mapcar #'car (cdr (cl-struct-slot-info name))))))

(defun romacs-live--layout-refusals (path old new)
  "Why loading NEW over OLD (forms of PATH) would break records already
made: a struct or class whose layout changed."
  (let ((old-defs (car (romacs-live-forms-definitions old))))
    (cl-loop for (key . form) in (car (romacs-live-forms-definitions new))
             when (memq (car key) '(struct class))
             append (let* ((before (cdr (assoc key old-defs)))
                           (now (romacs-live-forms-layout form))
                           ;; With no old text, the slots the session's struct has.
                           (was (if before (romacs-live-forms-layout before)
                                  (and (eq (car key) 'struct) (romacs-live--layout-now (cadr key))
                                       (list (car now) (romacs-live--layout-now (cadr key)) (nth 2 now)))))
                           (names (lambda (slots) (mapcar (lambda (s) (if (consp s) (car s) s)) slots))))
                      (when (and was (not (equal was now)))
                        (list (format "%s: %s %s changes its layout (%s); live updates of a layout wait for live-structs, so restart onto a build"
                                      path (car key) (cadr key)
                                      (string-join
                                       (or (append (mapcar (lambda (s) (format "+%s" s))
                                                           (cl-set-difference (funcall names (cadr now)) (funcall names (cadr was))))
                                                   (mapcar (lambda (s) (format "-%s" s))
                                                           (cl-set-difference (funcall names (cadr was)) (funcall names (cadr now))))
                                                   (and (not (equal (car was) (car now))) (list "parent"))
                                                   (and (not (equal (nth 2 was) (nth 2 now))) (list "representation")))
                                           (list "slot order or allocation"))
                                       " "))))))))

(defun romacs-live--order (records)
  "RECORDS in the order their files' `require's give, ties by path."
  (let ((provider (make-hash-table :test #'eq))
        (seen (make-hash-table :test #'eq))
        out)
    (dolist (r records) (dolist (f (plist-get r :provides)) (puthash f r provider)))
    (cl-labels ((visit (r)
                  (unless (gethash r seen)
                    (puthash r t seen)
                    (dolist (f (plist-get r :requires))
                      (when-let* ((dep (gethash f provider))) (visit dep)))
                    (push r out))))
      (mapc #'visit records))
    (nreverse out)))

(defun romacs-live--history-entry (file)
  "FILE's load-history entry, by the name it was loaded by."
  (and file (assoc file load-history)))

(defun romacs-live--definition-changes (old new)
  "Describe the change from OLD to NEW forms for a plan record."
  (list :forms new :old-forms old :diff (romacs-live-forms-diff old new)
        :requires (romacs-live-forms-requires new) :provides (romacs-live-forms-provides new)))

(defun romacs-live--dependents (records loaded)
  "Records for the loaded files that require a feature RECORDS change a
macro or struct of, not among RECORDS: they load again after them."
  (let* ((features (cl-loop for r in records
                            when (and (memq (plist-get r :action) '(load revert))
                                      (romacs-live-forms-macro-change-p (plist-get r :diff)))
                            append (plist-get r :provides)))
         (paths (mapcar (lambda (r) (plist-get r :path)) records))
         (out nil))
    (when features
      (maphash (lambda (path file)
                 (unless (or (member path paths) (assoc path romacs-live--retired))
                   (when (cl-some (lambda (item) (and (eq (car-safe item) 'require) (memq (cdr item) features)))
                                  (cdr (romacs-live--history-entry file)))
                     (when-let* ((bytes (and (file-regular-p file) (romacs-live--bytes file)))
                                 (forms (ignore-errors (romacs-live-forms-read (romacs-live--text bytes) path))))
                       (push path paths)
                       (push (append (list :path path :action 'dependent :bytes bytes :file file :exact file
                                           :new (plist-get (romacs-live--entry path) :new))
                                     (romacs-live--definition-changes forms forms))
                             out)))))
               loaded))
    out))

(defun romacs-live--file-action (file loaded)
  "Choose the action for survey FILE given the LOADED files."
  (let ((path (plist-get file :path)))
    (cond ((null (plist-get file :new))
           (if (and (romacs-live--entry path) (not (gethash path loaded))) 'unstage 'deleted))
          ((and (equal (plist-get file :new) (plist-get file :build-blob))
                (or (romacs-live--entry path) (assoc path romacs-live--retired))) 'revert)
          ((plist-get file :loaded) 'load)
          (t 'stage))))

(defun romacs-live-plan (survey loaded)
  "The plan of SURVEY (`romacs-live-survey') for a session that LOADED
\(`romacs-live--loaded'): a plist `:label', `:records' in load order,
`:refusals' and `:warnings'.  A record is the survey's file with
`:action' (`load', `stage', `revert', `dependent', `unstage' or `deleted'), its
`:forms', `:old-forms', `:diff', `:requires' and `:provides'."
  (let* ((refusals (copy-sequence (plist-get survey :refusals)))
         (warnings (copy-sequence (plist-get survey :warnings)))
         (records nil)
         (parsed (cl-loop for file in (plist-get survey :files)
                          collect (condition-case err
                                      (list file (and (plist-get file :text)
                                                      (romacs-live-forms-read (plist-get file :text) (plist-get file :path)))
                                            (and (plist-get file :old)
                                                 (ignore-errors (romacs-live-forms-read (plist-get file :old) (plist-get file :path)))))
                                    (romacs-live-unreadable
                                     (push (format "%s does not read at %s: %s" (nth 1 err) (nth 2 err) (nth 3 err)) refusals)
                                     nil))))
         ;; What the source declares holds as it is read, loaded or not.
         (romacs-live-forms--declared (cl-loop for (_ new) in parsed append (romacs-live-forms-declarations new))))
    (pcase-dolist (`(,file ,new ,old) (delq nil parsed))
      (let ((path (plist-get file :path))
            (action (romacs-live--file-action file loaded)))
        (when (memq action '(load revert))
          (setq refusals (append refusals (romacs-live--layout-refusals path old new))))
        (when (and (memq action '(load stage)) (romacs-live-forms-beside-itself-p new))
          (push (format "%s reads files beside it in the installation: restart onto a build to load it" path)
                refusals))
        (push (append (list :action action) (romacs-live--definition-changes old new) file) records)))
    (setq records (nreverse records))
    ;; The files that use a changed macro join the changed ones in one
    ;; order, so a changed file that requires them loads after them.
    (let ((dependents (romacs-live--dependents records loaded)))
      (list :label (plist-get survey :label) :declared romacs-live-forms--declared :dropped (plist-get survey :dropped)
            :records (romacs-live--order (append records dependents))
            :refusals refusals
            :warnings (append warnings (romacs-live--relocation-warnings records))))))

(defun romacs-live--relocation-warnings (records)
  "Warnings for RECORDS' files that find files beside themselves: they load
from their store copy, where those files are not."
  (cl-loop for r in records
           when (and (memq (plist-get r :action) '(load stage)) (plist-get r :text)
                     (string-match-p "\\_<load-\\(?:true-\\)?file-name\\_>" (plist-get r :text)))
           collect (format "%s reads load-file-name: it runs from its store copy, so files it finds beside itself are looked up there"
                           (plist-get r :path))))

(provide 'romacs-live-source)
;;; romacs-live-source.el ends here
