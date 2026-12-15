;;; romacs-mail-message.el --- Mail message content and quoted text -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Choose and decode MIME parts for a displayed message.  This is also
;; where quoted passages get their display treatment.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-key-hint)
(require 'romacs-mail)

(declare-function mm-dissect-buffer "mm-decode" (&optional no-strict-mime loose-mime from))
(declare-function mm-destroy-parts "mm-decode" (handles))
(declare-function mm-get-part "mm-decode" (handle &optional no-cache))
(declare-function shr-render-region "shr" (begin end &optional buffer))

(defvar mm-verify-option) (defvar mm-decrypt-option)
(defvar shr-width) (defvar shr-max-width) (defvar shr-use-fonts) (defvar shr-inhibit-images)

(defun romacs-mail-message-tags (msg)
  "Return the tags of a `show' message or `tree' row MSG as a list."
  (let ((tags (gethash "tags" msg)))
    (and (vectorp tags) (append tags nil))))

(defun romacs-mail-message-subject-heading (subject)
  "SUBJECT for a header line: its text plain, a `Re:' or `Fwd:' before it muted."
  (let ((case-fold-search t))
    (if (string-match "\\`\\(?:\\(?:re\\|fwd?\\|aw\\)\\(?:\\[[0-9]+\\]\\)?:\\s-*\\)+" subject)
        (concat (propertize (substring subject 0 (match-end 0)) 'face 'romacs-mail-muted)
                (propertize (substring subject (match-end 0)) 'face 'romacs-mail-header-subject))
      (propertize subject 'face 'romacs-mail-header-subject))))

;;; MIME and decoded bodies

(defvar-local romacs-mail-show--body-cache nil
  "Hash table caching decoded body plists (:text :html :sig-status :sig-info).")

(defun romacs-mail-show--html-to-text (html)
  "Render HTML string to plain text using `shr', falling back to tag stripping."
  (with-temp-buffer
    (insert html)
    (if (and (fboundp 'libxml-parse-html-region) (require 'shr nil t))
        (let ((shr-width 78) (shr-max-width 78) (shr-use-fonts nil) (shr-inhibit-images t))
          (shr-render-region (point-min) (point-max)))
      (goto-char (point-min))
      (while (re-search-forward "<[^>]+>" nil t) (replace-match "" t t)))
    (string-trim (buffer-string))))

(defun romacs-mail-show--find-part-by-prefix (handle prefix)
  "Find the first MIME leaf handle in HANDLE whose media type starts with PREFIX."
  (cond
   ((null handle) nil)
   ((stringp (car handle))
    (cl-some (lambda (sub) (romacs-mail-show--find-part-by-prefix sub prefix))
             (cdr handle)))
   ((bufferp (car handle))
    (let ((type (car-safe (nth 1 handle))))
      (and (stringp type) (string-prefix-p prefix type t) handle)))
   ((listp handle)
    (cl-some (lambda (sub) (romacs-mail-show--find-part-by-prefix sub prefix))
             handle))))

(defun romacs-mail-show--decode-part (part)
  "Return decoded UTF-8 text of MIME leaf handle PART, or nil."
  (when-let* ((raw (and part (mm-get-part part))) ((stringp raw)))
    (if (multibyte-string-p raw) raw (decode-coding-string raw 'utf-8))))

(defun romacs-mail-show--extract-parts (handles)
  "Extract (:text TEXT :html HTML) from MIME HANDLES."
  (let* ((plain (romacs-mail-show--decode-part (romacs-mail-show--find-part-by-prefix handles "text/plain")))
         (html (romacs-mail-show--decode-part (romacs-mail-show--find-part-by-prefix handles "text/html"))))
    (list :text (or plain (and html (romacs-mail-show--html-to-text html))) :html html)))

(defun romacs-mail-show--classify-sig (sec-error info)
  "Classify EPG verification SEC-ERROR and INFO as `good', `bad' or `unknown'."
  (cond
   (sec-error 'bad)
   ((not (stringp info)) 'unknown)
   ((string-match-p "\\b\\(Bad\\|Failed\\|Corrupted\\|Expired\\|Revoked\\)\\b" info) 'bad)
   ((string-match-p "\\b\\(Good\\|OK\\)\\b" info) 'good)
   (t 'unknown)))

(defun romacs-mail-show--verify-status (handles)
  "Inspect MIME HANDLES for EPG verification status: (STATUS . INFO)."
  (cond
   ((null handles) (cons 'unknown nil))
   ((stringp (car handles))
    (let* ((ctl (car handles))
           (sec-err (get-text-property 0 'sec-error ctl))
           (info (get-text-property 0 'gnus-info ctl))
           (own (romacs-mail-show--classify-sig sec-err info)))
      (if (not (eq own 'unknown))
          (cons own info)
        (or (cl-some (lambda (sub)
                       (let ((res (romacs-mail-show--verify-status sub)))
                         (and (not (eq (car res) 'unknown)) res)))
                     (cdr handles))
            (cons 'unknown info)))))
   ((listp handles)
    (or (cl-some (lambda (sub)
                   (let ((res (romacs-mail-show--verify-status sub)))
                     (and (not (eq (car res) 'unknown)) res)))
                 handles)
        (cons 'unknown nil)))
   (t (cons 'unknown nil))))

(defun romacs-mail-show--decode-crypto (path)
  "Decode an encrypted or signed RFC 5322 message at PATH via mm-decode/EPG.
Normalizes CRLF to LF and returns (:text :html :sig-status :sig-info)."
  (when (and (stringp path) (not (string-empty-p path)) (file-regular-p path) (file-readable-p path))
    (require 'mm-decode)
    (condition-case nil
        (with-temp-buffer
          (let ((coding-system-for-read 'no-conversion) (mm-verify-option 'always)
                (mm-decrypt-option 'always) (handles nil))
            (insert-file-contents path)
            (goto-char (point-min))
            (while (search-forward "\r\n" nil t) (replace-match "\n" t t))
            (unwind-protect
                (progn
                  (setq handles (mm-dissect-buffer t))
                  (let ((sig (romacs-mail-show--verify-status handles))
                        (parts (romacs-mail-show--extract-parts handles)))
                    (list :text (plist-get parts :text) :html (plist-get parts :html)
                          :sig-status (car sig) :sig-info (cdr sig))))
              (when handles (mm-destroy-parts handles)))))
      (error nil))))

(defun romacs-mail-show--compute-body-data (msg)
  "Compute (:text :html :sig-status :sig-info) for message hash table MSG."
  (let* ((body (gethash "body" msg))
         (body-file (gethash "body_file" msg))
         (path (gethash "path" msg))
         (crypto-p (or (eq (gethash "encrypted" msg) t) (eq (gethash "signed" msg) t)))
         (crypto (and crypto-p (romacs-mail-show--decode-crypto path)))
         (text (or (plist-get crypto :text)
                   (and (stringp body) body)
                   (and (stringp body-file) (file-readable-p body-file)
                        (with-temp-buffer (insert-file-contents body-file) (buffer-string)))
                   "")))
    (list :text text :html (plist-get crypto :html)
          :sig-status (or (plist-get crypto :sig-status) 'unknown)
          :sig-info (plist-get crypto :sig-info))))

(defun romacs-mail-show--message-data (msg &optional decode-if-needed)
  "Return cached body plist for MSG, decoding once when DECODE-IF-NEEDED."
  (let ((id (gethash "id" msg)))
    (or (and romacs-mail-show--body-cache (gethash id romacs-mail-show--body-cache))
        (when decode-if-needed
          (let ((data (romacs-mail-show--compute-body-data msg)))
            (when romacs-mail-show--body-cache
              (puthash id data romacs-mail-show--body-cache))
            data)))))

(defun romacs-mail-show-resolve-body (msg)
  "Return decoded plain-text body for message hash table MSG, using cache if live."
  (plist-get (or (romacs-mail-show--message-data msg t)
                 (romacs-mail-show--compute-body-data msg))
             :text))

;;; Quoted text

(defvar-local romacs-mail-show--open-folds nil
  "Hash table of (MESSAGE-ID . QUOTE-INDEX) keys for quotes shown unfolded.")
(defcustom romacs-mail-show-fold-depth 3
  "Minimum quote nesting depth that auto-folds when long.
Contiguous runs at this depth or deeper longer than
`romacs-mail-show-fold-lines' fold; shallower quotes stay inline for
reply context.  Nil disables automatic quote folding."
  :type '(choice (const :tag "Never auto-fold" nil) natnum)
  :group 'romacs-mail)

(defcustom romacs-mail-show-fold-lines 4
  "Contiguous deep quoted blocks longer than this many lines fold to one line."
  :type 'natnum
  :group 'romacs-mail)

(defun romacs-mail-show--body-blocks (text)
  "Split TEXT into text, shallow quote, and foldable deep-quote blocks."
  (romacs-mail-body-blocks text romacs-mail-show-fold-depth))

(defun romacs-mail-show--fold-line (key count open)
  "Return the line leading a fold KEY of COUNT deep quoted lines, OPEN or not."
  (propertize (concat (romacs-mail-glyph (if open 'open 'closed) 'romacs-mail-quote-rail-3)
                      (propertize (format " %d quoted lines" count) 'face 'romacs-mail-quoted-3)
                      "\n")
              'romacs-mail-fold key
              'romacs-mail-fold-line t
              'mouse-face 'highlight
              'help-echo (romacs-key-hint
                          (if open "\\[romacs-mail-show-open-or-toggle]: fold the quote"
                            "\\[romacs-mail-show-open-or-toggle]: show the quote"))))

(defun romacs-mail-show--insert-body (text &optional msg-id)
  "Insert message body TEXT of MSG-ID with depth-coded quotes and muted signature."
  (let ((index 0) (in-sig nil))
    (dolist (block (romacs-mail-show--body-blocks text))
      (pcase block
        (`(text . ,line)
         (when (member line '("-- " "--")) (setq in-sig t))
         (insert (cond (in-sig (propertize line 'face 'romacs-mail-context))
                       ((romacs-mail-attribution-p line) (propertize line 'face 'romacs-mail-muted))
                       (t line))
                 "\n"))
        (`(quote . ,lines)
         (dolist (line lines) (insert (romacs-mail-propertize-quote line))))
        (`(deep-quote . ,lines)
         (let ((key (cons msg-id index)))
           (setq index (1+ index))
           (if (<= (length lines) romacs-mail-show-fold-lines)
               (dolist (line lines) (insert (romacs-mail-propertize-quote line)))
             (let ((open (and romacs-mail-show--open-folds (gethash key romacs-mail-show--open-folds))))
               (insert (romacs-mail-show--fold-line key (length lines) open))
               (when open
                 (dolist (line lines) (insert (romacs-mail-propertize-quote line key))))))))))))

(provide 'romacs-mail-message)
;;; romacs-mail-message.el ends here
