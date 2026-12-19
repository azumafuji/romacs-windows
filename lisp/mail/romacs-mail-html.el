;;; romacs-mail-html.el --- HTML email rendering in romacs-browser -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Privacy-first HTML email rendering in `romacs-browser': options, pure
;; CSP and HTML hardening for decrypted PGP/MIME messages, daemon `html'
;; RPC dispatch, clickable HTML rows, and `romacs-mail-html-view-mode'.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-rpc)
(require 'romacs-key-hint)
(require 'romacs-mail)
(require 'romacs-mail-find)

(declare-function browse-url-file-url "browse-url" (file))
(declare-function romacs-browser-cef-runtime "romacs-browser" ())
(declare-function romacs-browser-open-url "romacs-browser-mode" (url &optional new-buffer))
(declare-function romacs-browser-other-window "romacs-browser-mode" (url))

;;; Options

(defcustom romacs-mail-html-display 'on-demand
  "How `romacs-mail' presents messages that contain an HTML part.
`on-demand' shows plain text with an action row; `browser' opens HTML
messages automatically in `romacs-browser' when CEF is available."
  :type '(choice (const :tag "On demand" on-demand) (const :tag "Open in browser" browser))
  :group 'romacs-mail)

(defcustom romacs-mail-html-allow-scripts nil
  "When non-nil, allow JavaScript execution in rendered HTML emails."
  :type 'boolean :group 'romacs-mail)

(defcustom romacs-mail-html-allow-remote-media nil
  "When non-nil, allow remote images, styles, fonts, and media in HTML emails."
  :type 'boolean :group 'romacs-mail)

(defcustom romacs-mail-html-block-forms t
  "When non-nil, block HTML form submissions in rendered HTML emails."
  :type 'boolean :group 'romacs-mail)

(defcustom romacs-mail-html-window 'same
  "Window placement for opening an HTML email: `same' or `other'."
  :type '(choice (const :tag "Same window" same) (const :tag "Other window" other))
  :group 'romacs-mail)

;;; Pure policy and HTML hardening

(defun romacs-mail-html-policy (&optional remote-media)
  "Return the privacy policy plist for HTML email rendering.
When REMOTE-MEDIA is non-nil, force `:allow-remote-media' to t."
  (list :allow-scripts (and romacs-mail-html-allow-scripts t)
        :allow-remote-media (and (or remote-media romacs-mail-html-allow-remote-media) t)
        :block-forms (and romacs-mail-html-block-forms t)))

(defun romacs-mail-html-csp (policy)
  "Build a Content-Security-Policy string from POLICY plist."
  (let* ((remote (plist-get policy :allow-remote-media))
         (scripts (plist-get policy :allow-scripts))
         (media (if remote "data: https: http:" "data:"))
         (script-src (cond ((not scripts) "'none'")
                           (remote "'unsafe-inline' data: https: http:")
                           (t "'unsafe-inline' data:")))
         (parts (list "default-src 'none'" "object-src 'none'" "frame-src 'none'"
                      "connect-src 'none'" "base-uri 'none'"
                      (concat "img-src " media) (concat "style-src 'unsafe-inline' " media)
                      (concat "font-src " media) (concat "media-src " media)
                      (concat "script-src " script-src))))
    (when (plist-get policy :block-forms)
      (setq parts (append parts (list "form-action 'none'"))))
    (mapconcat #'identity parts "; ")))

(defun romacs-mail-html--tag-delim-p (ch)
  "Return non-nil when CH terminates an HTML tag name (HTML5 whitespace, / or >)."
  (memq ch '(?\s ?\t ?\n ?\f ?\r ?/ ?>)))

(defun romacs-mail-html--find-tag (lower from name)
  "Return start offset of the next `<NAME' tag in LOWER at or after FROM, or nil."
  (let* ((pat (concat "<" name))
         (plen (length pat))
         (len (length lower))
         (at from)
         (found nil))
    (while (and (not found) (setq at (string-search pat lower at)))
      (let ((next (+ at plen)))
        (if (or (>= next len) (romacs-mail-html--tag-delim-p (aref lower next)))
            (setq found at)
          (setq at (1+ at)))))
    found))

(defun romacs-mail-html--tag-end (lower start)
  "Return offset past `>' closing tag at START in LOWER per HTML5 value quoting."
  (let ((i start) (len (length lower)) (state 'name) (quote nil) (done nil))
    (while (and (< i len) (not done))
      (let* ((ch (aref lower i))
             (ws (memq ch '(?\s ?\t ?\n ?\f ?\r))))
        (cond ((eq state 'quoted) (when (eql ch quote) (setq state 'name quote nil)))
              ((eql ch ?>) (setq done (1+ i)))
              ((eq state 'after-eq)
               (cond ((memq ch '(?\" ?\')) (setq state 'quoted quote ch))
                     ((not ws) (setq state 'unquoted))))
              ((eq state 'unquoted) (when ws (setq state 'name)))
              ((eql ch ?=) (setq state 'after-eq))))
      (setq i (1+ i)))
    (or done len)))

(defun romacs-mail-html--strip-tag (html name block)
  "Remove each `<NAME ...>' tag from HTML, through `</NAME>' when BLOCK is non-nil."
  (let* ((lower (downcase html))
         (close (and block (concat "/" name)))
         (parts nil)
         (last 0)
         (from 0)
         (start nil))
    (while (setq start (romacs-mail-html--find-tag lower from name))
      (let ((end (romacs-mail-html--tag-end lower start)))
        (when close
          (let ((cpos (romacs-mail-html--find-tag lower end close)))
            (setq end (if cpos (romacs-mail-html--tag-end lower cpos) (length lower)))))
        (push (substring html last start) parts)
        (setq last end from end)))
    (push (substring html last) parts)
    (apply #'concat (nreverse parts))))

(defun romacs-mail-html--strip-once (html policy)
  "Perform one pass stripping disallowed tags from HTML under POLICY."
  (let* ((out (romacs-mail-html--strip-tag (romacs-mail-html--strip-tag html "base" nil) "meta" nil))
         (out (if (plist-get policy :allow-remote-media) out (romacs-mail-html--strip-tag out "link" nil))))
    (if (plist-get policy :allow-scripts) out (romacs-mail-html--strip-tag out "script" t))))

(defun romacs-mail-html--strip-tags (html policy)
  "Repeatedly strip disallowed tags from HTML under POLICY until fixed point."
  (let ((cur html) (next (romacs-mail-html--strip-once html policy)))
    (while (not (equal next cur))
      (setq cur next next (romacs-mail-html--strip-once cur policy)))
    cur))

(defun romacs-mail-html-harden (html policy)
  "Return HTML hardened according to privacy POLICY plist.
Strips all meta, base, disallowed link, and disallowed script elements
iteratively, then places charset, no-referrer, and CSP meta tags before
any message content."
  (let* ((case-fold-search t)
         (clean (romacs-mail-html--strip-tags (or html "") policy))
         (lower (downcase clean))
         (meta (format "<meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><meta http-equiv=\"Content-Security-Policy\" content=\"%s\">"
                       (romacs-mail-html-csp policy))))
    (cond
     ((string-match "\\`[ \t\n\f\r]*<!doctype[^>'\"\n]*>" lower)
      (concat (substring clean 0 (match-end 0)) meta (substring clean (match-end 0))))
     ((cl-some (lambda (tag) (romacs-mail-html--find-tag lower 0 tag)) '("html" "head" "body"))
      (concat meta clean))
     (t
      (concat "<!doctype html><html><head>" meta "</head><body>" clean "</body></html>")))))

(defun romacs-mail-html-has-html-p (msg &optional body-data)
  "Return non-nil when message hash table MSG or BODY-DATA has an HTML part."
  (or (and (hash-table-p msg) (eq (gethash "has_html" msg) t))
      (stringp (plist-get body-data :html))))

(defun romacs-mail-html--rpc-params (msg policy)
  "Build daemon `html' RPC parameter object for MSG and POLICY plist."
  (romacs-agent-rpc-object
   "message" (gethash "id" msg)
   "allow_scripts" (if (plist-get policy :allow-scripts) t :false)
   "allow_remote_media" (if (plist-get policy :allow-remote-media) t :false)
   "block_forms" (if (plist-get policy :block-forms) t :false)))

;;; Temporary files and viewer minor mode

(defvar-local romacs-mail-html--temp-file nil
  "Path to the temporary hardened HTML file shown in this browser buffer.")
(defvar-local romacs-mail-html--temp-dir nil
  "Directory reported with this view's file, or nil for local and legacy files.")
(defvar-local romacs-mail-html--message nil
  "Message hash table currently displayed in this HTML browser buffer.")
(defvar-local romacs-mail-html--body-html nil
  "Locally decrypted raw HTML string for the displayed message, or nil.")
(defvar-local romacs-mail-html--remote-media nil
  "Non-nil when remote media is currently allowed in this HTML buffer.")
(defvar-local romacs-mail-html--generation 0
  "Monotonic counter guarding async remote-media reload replies.")

(defun romacs-mail-html--tmp-dir ()
  "Return the temporary directory used for hardened HTML email files."
  (expand-file-name "romacs/mail/tmp"
                    (or (getenv "XDG_RUNTIME_DIR") temporary-file-directory)))

(defun romacs-mail-html--owned-temp-p (path dir)
  "Return non-nil for a generated file PATH under DIR or the default mail tmp dir."
  (and (stringp path) (string-suffix-p ".html" path)
       (or (null dir)
           (and (stringp dir) (file-name-absolute-p dir)
                (string-match-p (rx bos "html-" (+ digit) "-" (+ digit) "-" (+ digit) ".html" eos)
                                (file-name-nondirectory path))))
       (file-regular-p path) (not (file-symlink-p path))
       (file-in-directory-p path (or dir (romacs-mail-html--tmp-dir)))))

(defun romacs-mail-html--delete-temp (path &optional dir)
  "Delete temporary HTML file PATH under its original daemon directory DIR."
  (when (romacs-mail-html--owned-temp-p path dir)
    (ignore-errors (delete-file path))))

(defun romacs-mail-html--write-temp (msg html)
  "Write hardened HTML for MSG into a mode 0600 file in the mail tmp dir."
  (let* ((dir (romacs-mail-html--tmp-dir))
         (id (or (and (hash-table-p msg) (gethash "id" msg)) 0)))
    (make-directory dir t)
    (ignore-errors (set-file-modes dir #o700))
    (let ((path (make-temp-file (expand-file-name (format "html-%s-" id) dir) nil ".html")))
      (set-file-modes path #o600)
      (let ((coding-system-for-write 'utf-8)) (write-region html nil path nil 'silent))
      path)))

(defun romacs-mail-html--cleanup-buffer ()
  "Delete this buffer's temporary HTML file when owned."
  (romacs-mail-html--delete-temp romacs-mail-html--temp-file romacs-mail-html--temp-dir)
  (setq romacs-mail-html--temp-file nil romacs-mail-html--temp-dir nil))

(defun romacs-mail-html--cleanup-all ()
  "Delete temporary HTML files owned by any live buffer on editor exit."
  (dolist (buf (buffer-list))
    (when (buffer-live-p buf)
      (with-current-buffer buf
        (when romacs-mail-html--temp-file
          (romacs-mail-html--cleanup-buffer))))))

(add-hook 'kill-emacs-hook #'romacs-mail-html--cleanup-all)

(defvar-keymap romacs-mail-html-view-mode-map
  :doc "Keymap for `romacs-mail-html-view-mode'."
  "C-c C-t" #'romacs-mail-html-toggle-remote-media)

(defun romacs-mail-html--lighter ()
  "Return the mode-line badge for `romacs-mail-html-view-mode'."
  (if romacs-mail-html--remote-media
      (concat " " (propertize "Mail-HTML+media" 'face 'warning))
    (concat " " (propertize "Mail-HTML" 'face 'romacs-mail-muted))))

(define-minor-mode romacs-mail-html-view-mode
  "Minor mode for browser buffers displaying an HTML email.
Cleans up temporary HTML files on `kill-buffer-hook' and provides
`romacs-mail-html-toggle-remote-media'."
  :lighter (:eval (romacs-mail-html--lighter))
  :keymap romacs-mail-html-view-mode-map
  (if romacs-mail-html-view-mode
      (add-hook 'kill-buffer-hook #'romacs-mail-html--cleanup-buffer nil t)
    (remove-hook 'kill-buffer-hook #'romacs-mail-html--cleanup-buffer t)))

;;; Browser opening and toggling

(defun romacs-mail-html--cef-available-p ()
  "Return non-nil when a CEF runtime is available for `romacs-browser'."
  (unless (fboundp 'romacs-browser-cef-runtime) (require 'romacs-browser nil t))
  (and (fboundp 'romacs-browser-cef-runtime) (romacs-browser-cef-runtime)))

(defun romacs-mail-html--use-local-p (msg body-html)
  "Return non-nil when MSG should use locally decrypted BODY-HTML.
Readable non-encrypted MIME HTML goes through the daemon so `cid:' parts
are inlined; local hardening is reserved for decrypted or daemon-unseen HTML."
  (and (stringp body-html)
       (or (eq (gethash "encrypted" msg) t)
           (not (eq (gethash "has_html" msg) t)))))

(defun romacs-mail-html--prepare (msg policy body-html callback)
  "Harden MSG under POLICY and call CALLBACK with file and daemon directory.
Uses local hardening when decrypted HTML must be used, else daemon RPC `html'."
  (if (romacs-mail-html--use-local-p msg body-html)
      (funcall callback (romacs-mail-html--write-temp msg (romacs-mail-html-harden body-html policy)) nil)
    (if (and (romacs-mail-connected-p) (not (romacs-mail-find-capable-p "html")))
        (romacs-mail--notify "Mail daemon does not support HTML rendering" 'error)
      (romacs-mail-request
       "html" (romacs-mail-html--rpc-params msg policy)
       (lambda (result err)
         (if err
             (romacs-mail--notify
              (format "HTML view failed: %s" (or (and (hash-table-p err) (gethash "message" err)) "error"))
              'error)
           (when-let* ((path (and (hash-table-p result) (gethash "path" result))))
             (funcall callback path (gethash "tmp_dir" result)))))))))

(defun romacs-mail-html--open-in-cef (url window)
  "Open URL in `romacs-browser' using WINDOW placement (`same' or `other')."
  (if (eq window 'other)
      (progn (unless (fboundp 'romacs-browser-other-window) (require 'romacs-browser-mode nil t))
             (romacs-browser-other-window url))
    (unless (fboundp 'romacs-browser-open-url) (require 'romacs-browser-mode nil t))
    (romacs-browser-open-url url t)))

(defun romacs-mail-html--origin-valid-p (origin)
  "Return non-nil when auto-open ORIGIN still displays its original view."
  (let ((buf (plist-get origin :buffer))
        (win (plist-get origin :window))
        (valid-p (plist-get origin :valid-p)))
    (and (buffer-live-p buf) (window-live-p win) (eq (window-buffer win) buf)
         (or (null valid-p) (funcall valid-p)))))

(defun romacs-mail-html--adopt-file (path dir msg body-html remote-media open)
  "Give PATH from DIR to the live view returned by OPEN, else remove it.
Keep MSG, BODY-HTML and REMOTE-MEDIA on that view, including on reload."
  (let (owner)
    (unwind-protect
        (when-let* ((buf (funcall open))
                    ((buffer-live-p buf)))
          (with-current-buffer buf
            (unless romacs-mail-html-view-mode
              (romacs-mail-rename-for-subject "*web*" "Mail HTML" (gethash "subject" msg))
              (romacs-mail-html-view-mode 1))
            (unless (equal path romacs-mail-html--temp-file)
              (romacs-mail-html--cleanup-buffer))
            (setq romacs-mail-html--temp-file path romacs-mail-html--temp-dir dir
                  romacs-mail-html--message msg romacs-mail-html--body-html body-html
                  romacs-mail-html--remote-media (and remote-media t)
                  owner buf)
            (force-mode-line-update)
            owner))
      (unless owner (romacs-mail-html--delete-temp path dir)))))

(defun romacs-mail-html--new-view (path window origin)
  "Display hardened HTML file PATH according to WINDOW placement.  When
ORIGIN is non-nil (auto-open), return nil if the view moved on."
  (cond
   ((and origin (not (romacs-mail-html--origin-valid-p origin))) nil)
   ((not (romacs-mail-html--cef-available-p))
    (romacs-mail--notify "No CEF runtime for romacs-browser; staying in plain-text view" 'warning)
    nil)
   (t
    (require 'browse-url)
    (let ((url (browse-url-file-url (expand-file-name path)))
          (win (and origin (plist-get origin :window))))
      (if (and win (window-live-p win))
          (with-selected-window win (romacs-mail-html--open-in-cef url window))
        (romacs-mail-html--open-in-cef url window))))))

(defun romacs-mail-html--display-file (path msg policy body-html window &optional origin dir)
  "Open MSG in WINDOW with POLICY and BODY-HTML, releasing unused PATH in DIR.
ORIGIN guards automatic opens against stale replies."
  (romacs-mail-html--adopt-file
   path dir msg body-html (plist-get policy :allow-remote-media)
   (lambda () (romacs-mail-html--new-view path window origin))))

(defun romacs-mail-html-open-message (msg &optional remote-media body-html origin)
  "Open HTML view for message hash table MSG in `romacs-browser'.
When REMOTE-MEDIA is non-nil, allow remote media for this view.  When
BODY-HTML is a string, harden it locally when needed (encrypted or
daemon-unseen HTML).  ORIGIN guards automatic opens against stale replies."
  (if (not (romacs-mail-html--cef-available-p))
      (unless origin
        (romacs-mail--notify "No CEF runtime for romacs-browser; staying in plain-text view" 'warning))
    (let ((policy (romacs-mail-html-policy remote-media))
          (window romacs-mail-html-window))
      (romacs-mail-html--prepare
       msg policy body-html
       (lambda (path dir) (romacs-mail-html--display-file path msg policy body-html window origin dir))))))

(defun romacs-mail-html--reload-in-buffer (buf gen path)
  "Return the browser opening PATH for BUF when its generation is still GEN."
  (when (and (buffer-live-p buf) (= (buffer-local-value 'romacs-mail-html--generation buf) gen))
    (require 'browse-url)
    (unless (fboundp 'romacs-browser-open-url) (require 'romacs-browser-mode nil t))
    (with-current-buffer buf
      (romacs-browser-open-url (browse-url-file-url (expand-file-name path))))))

(defun romacs-mail-html-toggle-remote-media ()
  "Toggle remote media in the current HTML email browser buffer and reload."
  (interactive nil romacs-mail-html-view-mode)
  (unless romacs-mail-html--message
    (user-error "Buffer is not displaying an HTML email"))
  (let* ((buf (current-buffer))
         (msg romacs-mail-html--message)
         (body-html romacs-mail-html--body-html)
         (next (not romacs-mail-html--remote-media))
         (gen (cl-incf romacs-mail-html--generation))
         (policy (let ((romacs-mail-html-allow-remote-media next)) (romacs-mail-html-policy))))
    (romacs-mail-html--prepare
     msg policy body-html
     (lambda (path dir)
       (when (romacs-mail-html--adopt-file
              path dir msg body-html next
              (lambda () (romacs-mail-html--reload-in-buffer buf gen path)))
         (message "HTML email remote media %s" (if next "allowed" "blocked")))))))

;;; Mail-show integration

(defun romacs-mail-html--click (event)
  "Open HTML view for the message at mouse EVENT."
  (interactive "e")
  (when-let* ((pos (posn-point (event-end event)))
              (win (posn-window (event-end event))))
    (select-window win)
    (goto-char pos)
    (when-let* ((fn (get-text-property pos 'romacs-mail-html-action)))
      (funcall fn))))

(defvar-keymap romacs-mail-html--row-map
  :doc "Mouse keymap on the HTML view action row."
  "<mouse-1>" #'romacs-mail-html--click
  "<mouse-2>" #'romacs-mail-html--click)

(defun romacs-mail-html-insert-row (msg body-data &optional open-cmd)
  "Insert a clickable HTML view action row when MSG or BODY-DATA has HTML.
OPEN-CMD is the interactive command run on click and named in the key hint."
  (when (romacs-mail-html-has-html-p msg body-data)
    (let ((icon (romacs-mail-icon 'web 'romacs-mail-attachment))
          (hint (if open-cmd
                    (romacs-key-hint (format "\\[%s] open in browser" open-cmd) 'romacs-mail-muted)
                  ""))
          (start (point)))
      (insert "  "
              (if (string-empty-p icon) "" (concat icon " "))
              (propertize "HTML view" 'face 'romacs-mail-attachment)
              (if (string-empty-p hint) "" (concat "  " hint))
              "\n")
      (add-text-properties start (point)
                           (list 'romacs-mail-html t 'romacs-mail-html-action open-cmd
                                 'mouse-face 'highlight 'keymap romacs-mail-html--row-map)))))

(defun romacs-mail-html-maybe-auto-open (messages &optional body-data-fn origin)
  "Auto-open the active message of MESSAGES in `romacs-browser' when configured.
Opens only when `romacs-mail-html-display' is `browser', a CEF runtime is
available, and the active message (single or last) has an HTML part.
BODY-DATA-FN returns the message body plist; ORIGIN guards async opens."
  (when (and (eq romacs-mail-html-display 'browser) messages (romacs-mail-html--cef-available-p))
    (let* ((msg (car (last messages)))
           (data (and body-data-fn (funcall body-data-fn msg))))
      (when (romacs-mail-html-has-html-p msg data)
        (romacs-mail-html-open-message msg nil (plist-get data :html) origin)))))

(provide 'romacs-mail-html)
;;; romacs-mail-html.el ends here
