;;; romacs-dired.el --- Directory browsing -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; Directory browsing for Romacs.

;;; Code:

(require 'romacs-find-file)
(require 'romacs-buffer-switch)

(defvar dired-directory nil
  "Absolute directory name of the current Dired listing.")
(defvar dired-mode-hook nil
  "Hook run after enabling Dired mode.")
(defvar romacs-dired-rows nil
  "Dired rows in display order, each (FILENAME-POSITION PATH LINE-START).")
(defvar romacs-dired-return-buffer nil
  "Buffer to return to when quitting this Dired buffer.")
(defvar romacs--file-attribute-names nil
  "When non-nil, (FILE USERS . GROUPS) for a local `file-attributes' call.
Dired binds this for FILE itself, matched by `eq', when requesting names.
USERS and GROUPS are separate `eq' tables mapping numeric IDs to names
for the duration of one directory listing.")
(defvar dired-mode-map
  (let ((map (make-sparse-keymap)))
    (define-key map [110] 'dired-next-line)
    (define-key map [112] 'dired-previous-line)
    (define-key map [13] 'dired-find-file)
    (define-key map [94] 'dired-up-directory)
    (define-key map [103] 'dired-revert)
    (define-key map [113] 'dired-quit-window)
    map)
  "Keymap for browsing directories in Dired mode.")

(defun romacs-dired-label (name)
  "Escape a filename into one display line without changing its stored path."
  (let ((start 0) pieces)
    (dotimes (i (length name))
      (let* ((character (aref name i))
             (escape (cond ((= character ?\\) "\\\\")
                           ((= character ?\n) "\\n")
                           ((= character ?\t) "\\t")
                           ((= character ?\r) "\\r")
                           ((or (< character 32) (= character 127)) (format "\\x%02x" character)))))
        (when escape
          (when (< start i) (push (substring name start i) pieces))
          (push escape pieces)
          (setq start (1+ i)))))
    (when (< start (length name)) (push (substring name start) pieces))
    (mapconcat #'identity (nreverse pieces))))

(defun romacs-dired-directory (directory)
  "Return an expanded local directory name ending in a slash."
  (let ((name (romacs-find-file-local-name directory)))
    (unless (file-directory-p name)
      (signal 'file-missing (list "Directory does not exist" name)))
    (if (equal (substring name -1) "/") name (concat name "/"))))

(defface dired-header '((t (:foreground "#00b8ad"))) "Directory header.")
(defface dired-directory '((t (:foreground "#72b6e4"))) "Directory names.")
(defface dired-symlink '((t (:foreground "#00a6a6"))) "Symbolic links.")
(defface dired-broken-symlink '((t (:foreground "#d8796f"))) "Broken symbolic links.")
(defface dired-perm-write '((t (:foreground "#756b59"))) "Group and other write permissions.")
(defface dired-set-id '((t (:foreground "#e89e30"))) "Set-id permissions.")

(defun romacs-dired-pad (text width &optional right)
  "Pad TEXT to WIDTH, right-aligning when RIGHT is non-nil."
  (let ((padding (make-string (max 0 (- width (length text))) 32)))
    (if right (concat padding text) (concat text padding))))

(defun romacs-dired-date (time now)
  "Format TIME with GNU's recent-file or old-file date columns."
  (let ((age (- now (float-time time))))
    (format-time-string (if (and (>= age -3600) (< age 15778476))
                            "%b %e %H:%M" "%b %e  %Y") time)))

(defun romacs-dired-permissions (mode)
  "Apply semantic permission faces without changing the mode string."
  (let ((text (propertize mode)))
    (dolist (position '(5 8))
      (when (= (aref text position) 119)
        (put-text-property position (1+ position) 'face 'dired-perm-write text)))
    (dolist (position '(3 6))
      (when (or (= (aref text position) 115) (= (aref text position) 83))
        (put-text-property position (1+ position) 'face 'dired-set-id text)))
    text))

(defun romacs-dired-free-space (directory)
  "Describe available bytes using GNU's default IEC display convention."
  (let ((available (nth 2 (file-system-info directory)))
        (units '("B" "KiB" "MiB" "GiB" "TiB" "PiB" "EiB")))
    (when available
      (while (and (>= available 1024) (cdr units))
        (setq available (/ available 1024.0) units (cdr units)))
      (if (and (< available 10) (>= (mod available 1.0) 0.05)
               (< (mod available 1.0) 0.95))
          (let ((tenths (round (* available 10))))
            (format "%d.%d %s" (/ tenths 10) (mod tenths 10) (car units)))
        (format "%d %s" (round available) (car units))))))

(defun romacs-dired--header (directory)
  (let* ((name (if (equal directory "/") "/" (substring directory 0 -1)))
         (label (propertize (concat (romacs-dired-label name) ":") 'face 'dired-header))
         (space (romacs-dired-free-space directory)))
    (concat "  " label (when space (concat " (" space " available)")) "\n")))

(defun romacs-dired--entry-path (name directory)
  "Resolve a directory entry or link target NAME literally in DIRECTORY."
  (expand-file-name (if (= (aref name 0) ?~) (concat "./" name) name) directory))

(defun romacs-dired--records (directory entries)
  "Return column widths and (NAME PATH ATTRIBUTES FIELDS) records for ENTRIES.
The variable-width fields are link count, owner, group and size."
  (let ((widths (make-vector 4 1))
        (names (cons (make-hash-table :test 'eq) (make-hash-table :test 'eq)))
        records)
    (dolist (name entries)
      (let* ((path (romacs-dired--entry-path name directory))
             (attributes (let ((romacs--file-attribute-names (cons path names)))
                           (file-attributes path 'string))))
        (when attributes
          (let ((fields (mapcar (lambda (i) (format "%s" (nth i attributes))) '(1 2 3 7)))
                (column 0))
            (dolist (field fields)
              (aset widths column (max (aref widths column) (length field)))
              (setq column (1+ column)))
            (push (list name path attributes fields) records)))))
    (cons widths (nreverse records))))

(defun romacs-dired--prefix (attributes fields widths now)
  (concat "  " (romacs-dired-permissions (nth 8 attributes)) " "
          (romacs-dired-pad (nth 0 fields) (aref widths 0) t) " "
          (romacs-dired-pad (nth 1 fields) (aref widths 1)) " "
          (romacs-dired-pad (nth 2 fields) (aref widths 2)) " "
          (romacs-dired-pad (nth 3 fields) (aref widths 3) t) " "
          (romacs-dired-date (nth 5 attributes) now) " "))

(defun romacs-dired--filename (name kind target)
  (let ((label (propertize (romacs-dired-label name) 'dired-filename t 'mouse-face 'highlight))
        (face (cond ((eq kind t) 'dired-directory)
                    ((stringp kind) (if target 'dired-symlink 'dired-broken-symlink)))))
    (when face (put-text-property 0 (length label) 'face face label))
    label))

(defun romacs-dired--link-target (kind target)
  (when (stringp kind)
    (concat (propertize " -> " 'face 'dired-symlink)
            (propertize (romacs-dired-label kind) 'face
                        (cond ((eq (car target) t) 'dired-directory)
                              (target 'default)
                              (t 'dired-broken-symlink))))))

(defun romacs-dired-listing (directory)
  "Return (TEXT ROWS FIRST-ENTRY) for DIRECTORY without changing any buffer.
TEXT is the long listing.  ROWS records the exact paths and positions for
`romacs-dired-rows'.  FIRST-ENTRY is the position of the first filename
other than `.' or `..', or nil if there is none."
  (let* ((entries (directory-files directory nil nil nil 4097))
         (header (romacs-dired--header directory))
         (now (float-time))
         (lines (list header))
         (start (1+ (length header)))
         rows first-entry)
    (when (> (length entries) 4096)
      (signal 'file-error (list "Directory listing exceeds 4096 entries" directory)))
    (let* ((table (romacs-dired--records directory entries))
           (widths (car table)))
      (dolist (record (cdr table))
        (let* ((name (car record)) (path (nth 1 record)) (attributes (nth 2 record))
               (kind (car attributes))
               (target (and (stringp kind)
                            (condition-case nil (romacs-dired-entry-attributes path) (file-error nil))))
               (label (romacs-dired--filename name kind target))
               (prefix (romacs-dired--prefix attributes (nth 3 record) widths now))
               (position (+ start (length prefix)))
               (line (concat prefix label (romacs-dired--link-target kind target) "\n")))
          (push (list position path start) rows)
          (unless (or first-entry (member name '("." ".."))) (setq first-entry position))
          (push line lines)
          (setq start (+ start (length line))))))
    (list (mapconcat #'identity (nreverse lines)) (nreverse rows) first-entry)))

(defun romacs-dired-current-row ()
  "Return the stored row containing point, never a path parsed from text."
  (let ((position (point)) (rows romacs-dired-rows))
    (while (and (cdr rows) (<= (nth 2 (nth 1 rows)) position))
      (setq rows (cdr rows)))
    (and rows (<= (nth 2 (car rows)) position)
         (or (cdr rows) (< position (point-max)))
         (car rows))))

(defun dired-get-filename (&optional localp noerror)
  "Return the exact path at point, or its basename when LOCALP is non-nil."
  (let ((row (romacs-dired-current-row)))
    (if row
        (if localp (file-name-nondirectory (car (cdr row))) (car (cdr row)))
      (unless noerror (signal 'user-error '("No directory entry at point"))))))

(defun romacs-dired--row-for-path (path)
  (let ((rows romacs-dired-rows))
    (while (and rows (not (equal (nth 1 (car rows)) path)))
      (setq rows (cdr rows)))
    (car rows)))

(defun dired-goto-file (file)
  "Move to the stored row for FILE and return non-nil if present.
For a bare tilde name, prefer the literal entry to a home directory."
  (let ((row (or (and (string-match-p "\\`~[^/]*\\'" file)
                      (romacs-dired--row-for-path
                       (romacs-dired--entry-path file default-directory)))
                 (romacs-dired--row-for-path (expand-file-name file default-directory)))))
    (when row (goto-char (car row)) t)))

(defun romacs-dired--insert-listing (listing &optional selected)
  (insert (car listing))
  (setq romacs-dired-rows (nth 1 listing))
  (goto-char (or (nth 2 listing) (car (car romacs-dired-rows)) (point-min)))
  (when selected (dired-goto-file selected))
  (set-buffer-modified-p nil))

(defun dired-revert (&optional ignore-auto noconfirm)
  "Refresh this directory, preserving the selected path if it still exists.
Enumeration failure leaves the old listing and path mapping unchanged."
  (interactive nil dired-mode)
  (let* ((selected (dired-get-filename nil t))
         (listing (romacs-dired-listing dired-directory))
         (inhibit-read-only t))
    (erase-buffer)
    (romacs-dired--insert-listing listing selected)))

(defun dired-mode ()
  "Enable Romacs's read-only local directory browser.
This browsing slice has no delete, rename, copy, marking or shell operations."
  (interactive)
  (make-local-variable 'major-mode)
  (make-local-variable 'mode-name)
  (make-local-variable 'mode-line-format)
  (setq major-mode 'dired-mode mode-name "Dired"
        mode-line-format '("  %b   (Dired by name)"))
  (use-local-map dired-mode-map)
  (setq buffer-read-only t)
  (run-hooks 'dired-mode-hook))

(defun dired-noselect (directory &optional switches)
  "Return a reusable buffer for local DIRECTORY without selecting it.
SWITCHES, remote names and non-UTF-8 filenames are unsupported."
  (when switches (signal 'user-error '("Dired listing switches are unsupported")))
  (let ((directory (romacs-dired-directory directory))
        (entry (current-buffer)) (buffers (buffer-list)) (buffer nil))
    (while (and buffers (not buffer))
      (when (with-current-buffer (car buffers)
              (and (eq major-mode 'dired-mode) (equal dired-directory directory)))
        (setq buffer (car buffers)))
      (setq buffers (cdr buffers)))
    (unless buffer
      (let ((listing (romacs-dired-listing directory)) (completed nil))
        (setq buffer (get-buffer-create (generate-new-buffer-name
                                        (if (equal directory "/") "/"
                                          (file-name-nondirectory (substring directory 0 -1))))))
        (unwind-protect
            (progn
              (with-current-buffer buffer
                (make-local-variable 'default-directory)
                (make-local-variable 'dired-directory)
                (make-local-variable 'romacs-dired-rows)
                (make-local-variable 'romacs-dired-return-buffer)
                (setq default-directory directory dired-directory directory
                      romacs-dired-return-buffer entry buffer-file-name nil buffer-file-truename nil)
                (romacs-dired--insert-listing listing)
                (dired-mode))
              (setq completed t))
          (when (and (not completed) (buffer-live-p buffer))
            (let ((kill-buffer-query-functions nil) (kill-buffer-hook nil)) (kill-buffer buffer))))))
    buffer))

(defun dired (directory &optional switches)
  "Browse a local DIRECTORY in the selected window using GNU-style keys."
  (interactive (list (read-file-name "Dired (directory): ")))
  (romacs-select-buffer (dired-noselect directory switches)))

(defun dired-next-line (&optional count)
  "Move COUNT rows forward, clamped to the available directory entries."
  (interactive "p" dired-mode)
  (let* ((current (romacs-dired-current-row))
         (rows romacs-dired-rows)
         (size (length rows))
         (index (- size (length (or (memq current rows) rows)))))
    (when rows
      (let ((target (max 0 (min (1- size) (+ index (or count 1))))))
        (goto-char (car (nth target rows)))))))

(defun dired-previous-line (&optional count)
  "Move COUNT rows backward within this directory."
  (interactive "p" dired-mode)
  (dired-next-line (- (or count 1))))

(defun romacs-dired-entry-attributes (file)
  "Inspect an entry through at most forty links, returning nil if missing."
  (let ((attributes (file-attributes file 'integer)) (links 0))
    (while (and attributes (stringp (car attributes)))
      (when (>= links 40) (signal 'file-error (list "Too many symbolic links" file)))
      (setq file (romacs-dired--entry-path (car attributes) (file-name-directory file))
            attributes (file-attributes file 'integer) links (1+ links)))
    attributes))

(defun dired-find-file ()
  "Open the exact entry at point, refusing removed entries and dangling links."
  (interactive nil dired-mode)
  (let* ((file (dired-get-filename))
         (attributes (romacs-dired-entry-attributes file)))
    (unless attributes
      (signal 'file-missing (list "Directory entry no longer exists" file)))
    (unless (or (eq (car attributes) t) (= (aref (nth 8 attributes) 0) 45))
      (signal 'file-error (list "Only regular files and directories can be visited" file)))
    (find-file file)))

(defun dired-up-directory ()
  "Visit the lexical parent and select the child directory just departed."
  (interactive nil dired-mode)
  (let* ((child (if (equal dired-directory "/") "/" (substring dired-directory 0 -1)))
         (parent (or (file-name-directory child) "/")))
    (dired parent)
    (dired-goto-file child)))

(defun dired-quit-window ()
  "Return to the entry buffer without killing it or the directory buffer."
  (interactive nil dired-mode)
  (let ((target romacs-dired-return-buffer))
    (unless (and (buffer-live-p target) (not (eq target (current-buffer))))
      (setq target (romacs-buffer-default))
      (when (eq target (current-buffer)) (setq target (get-buffer-create "*scratch*"))))
    (romacs-select-buffer target)))

;; Only the workspace regime loads this file: help's completion must not
;; load it by a prefix of its names into a --loadup session.
;; Local Variables:
;; autoload-compute-prefixes: nil
;; End:
