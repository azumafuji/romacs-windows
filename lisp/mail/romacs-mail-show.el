;;; romacs-mail-show.el --- Mail thread viewer -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Thread view for `romacs-mail': messages oldest first, collapsed except
;; unread ones and the last, full-width header strips, tag chips, clickable
;; attachments via `part', and live `changed' refreshes.  The shared message
;; library owns decoded bodies and quoted text.
;; Long quotes fold to one line.  The same mode shows one message opened
;; from a thread tree (romacs-mail-tree.el); `romacs-mail-show' opens
;; a thread the way `romacs-mail-thread-view' says.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'keymap-popup)
(require 'romacs-key-hint)
(require 'romacs-mail)
(require 'romacs-mail-commands)
(require 'romacs-mail-find)
(require 'romacs-mail-html)
(require 'romacs-mail-message)

(declare-function romacs-mail-compose "romacs-mail-send" (&optional to subject other-headers continue switch-function yank-action send-actions return-action))
(declare-function romacs-mail-reply "romacs-mail-send" (message &optional all))
(declare-function romacs-mail-forward "romacs-mail-send" (message))
(declare-function romacs-mail-search "romacs-mail-search" (query))
(declare-function romacs-mail-tree "romacs-mail-tree" (thread-id &optional query))

(defvar-local romacs-mail-show--thread-id nil
  "Integer thread id displayed in this buffer.")
(defvar-local romacs-mail-show--messages nil
  "List of message hash tables currently displayed, oldest first.")
(defvar-local romacs-mail-show--message-id nil
  "Database id of the one message this buffer shows, or nil for a whole thread.")
(defvar-local romacs-mail-show--tree nil
  "The tree buffer this message buffer was opened from, or nil.")
(defvar-local romacs-mail-show--tree-ops nil
  "Plist of callbacks from `romacs-mail-show--tree': :step :last-p :target :read.")
(defvar-local romacs-mail-show--expanded nil
  "Hash table mapping message id to non-nil when expanded.")
(defvar-local romacs-mail-show--generation 0
  "Monotonic generation guarding async `show' replies for this buffer.")
(defvar-local romacs-mail-show--visit nil
  "Identity of the current selection, preserved across tag refreshes.")
(defvar-local romacs-mail-show--rendered nil
  "Ids of the messages last rendered, to keep the view when they render again.")
(defvar-local romacs-mail-show--rendering nil
  "Non-nil while `romacs-mail-show--render' is in progress.")
(defvar-local romacs-mail-show--pending-refresh nil
  "Non-nil when a refresh arrived while rendering and must run once it ends.")
(defvar-local romacs-mail-show--last-width nil
  "Window body width in columns used for the last header render.")

(defun romacs-mail-show--tree-op (key)
  "Return tree callback KEY when `romacs-mail-show--tree' is live."
  (and (buffer-live-p romacs-mail-show--tree) (plist-get romacs-mail-show--tree-ops key)))

;;; Message expansion

(defun romacs-mail-show--initial-expanded (messages)
  "Return a hash table of initially expanded message ids for MESSAGES.
Unread messages and the last message start expanded; others start collapsed."
  (let ((table (make-hash-table :test #'eql)))
    (cl-loop for (msg . rest) on messages
             when (or (null rest) (member "unread" (romacs-mail-message-tags msg)))
             do (puthash (gethash "id" msg) t table))
    table))

(defun romacs-mail-show--any-unread-p (messages)
  "Return non-nil when any message in MESSAGES carries the `unread' tag."
  (cl-some (lambda (msg) (member "unread" (romacs-mail-message-tags msg)))
           messages))

;;; Rendering

(defun romacs-mail-show--sig-face (sig-status)
  "Return the semantic face for EPG verification SIG-STATUS."
  (pcase sig-status
    ('good 'success)
    ('bad 'error)
    (_ 'romacs-mail-muted)))

(defun romacs-mail-show--sig-badge (msg sig-status sig-info)
  "Return a compact inline signature badge for MSG with full text in `help-echo'."
  (if (not (eq (gethash "signed" msg) t))
      ""
    (let* ((face (romacs-mail-show--sig-face sig-status))
           (icon (romacs-mail-icon (if (eq sig-status 'bad) 'error 'mail-signed) face))
           (label (if (eq sig-status 'bad) "bad sig" "signed"))
           (tip (or (and (stringp sig-info) (not (string-empty-p sig-info)) sig-info)
                    (format "PGP signature: %s" (or sig-status 'unknown)))))
      (propertize (concat "  " (if (string-empty-p icon) "" (concat icon " "))
                          (propertize label 'face face))
                  'help-echo tip))))

(defun romacs-mail-show--fit-meta (msg sig-status sig-info date att-count budget)
  "Fit date, encryption, signature, and attachment badges into BUDGET cols;
a bad-signature warning gets priority."
  (let* ((parts `((date . ,(concat "  " (propertize date 'face 'romacs-mail-date)))
                  (enc . ,(if (eq (gethash "encrypted" msg) t)
                              (concat " " (romacs-mail-icon 'mail-encrypted 'romacs-working-waiting)) ""))
                  (sig . ,(romacs-mail-show--sig-badge msg sig-status sig-info))
                  (att . ,(romacs-mail-show--attach-badge att-count))))
         (used 0) (kept nil))
    (dolist (k (if (eq sig-status 'bad) '(sig enc date att) '(date enc sig att)))
      (let ((w (string-width (alist-get k parts))))
        (when (and (> w 0) (<= (+ used w) budget)) (setq used (+ used w)) (push k kept))))
    (mapconcat (lambda (k) (if (memq k kept) (alist-get k parts) "")) '(date enc sig att) "")))

(defun romacs-mail-show--attach-badge (att-count)
  "Return compact attachment badge for ATT-COUNT (omitting count when 1)."
  (if (<= att-count 0) ""
    (concat "  " (romacs-mail-icon 'mail-attach 'romacs-mail-attach-mark)
            (when (> att-count 1)
              (propertize (format " %d" att-count) 'face 'romacs-mail-count)))))

(defun romacs-mail-show--window-width ()
  "Return target column width for fitting message header strips."
  (let ((win (get-buffer-window (current-buffer))))
    (max 20 (- (if win (window-body-width win) (frame-width)) 4))))

(defun romacs-mail-show--split-from (from)
  "Split FROM into (NAME . ADDR); either may be nil."
  (let ((from (string-trim (or from ""))))
    (if (string-match "\\`\"?\\([^\"<]*?\\)\"?[ \t]*<\\([^>]+\\)>" from)
        (let ((name (string-trim (match-string 1 from)))
              (addr (string-trim (match-string 2 from))))
          (cons (unless (string-empty-p name) name) addr))
      (cons from nil))))

(defun romacs-mail-show--build-header-line (msg expanded sig-status sig-info max-w)
  "Build a single-line header strip for MSG fitting inside MAX-W columns.
Shows bold sender name with muted address, date, crypto/attachment badges,
and tag chips when collapsed."
  (pcase-let* ((one romacs-mail-show--message-id)
               (from (or (gethash "from" msg) ""))
               (`(,name . ,addr) (romacs-mail-show--split-from from))
               (date (cond ((and (or one expanded) (>= max-w 44))
                            (romacs-mail-full-date (gethash "date" msg)))
                           ((< max-w 44) (romacs-mail-compact-date (gethash "date" msg)))
                           (t (romacs-mail-relative-date (gethash "date" msg)))))
               (tags (romacs-mail-message-tags msg))
               (atts (gethash "attachments" msg))
               (att-count (if (vectorp atts) (length atts) 0))
               (prefix (concat " " (romacs-mail-glyph (if expanded 'open 'closed) 'romacs-mail-count) " "))
               (meta (romacs-mail-show--fit-meta msg sig-status sig-info date att-count (max 0 (- max-w (string-width prefix) 4))))
               (room (max 4 (- max-w (string-width prefix) (string-width meta))))
               (primary (or name addr from))
               (chips-budget (- room (string-width primary) 2))
               (chips (if (and (not expanded) tags (>= chips-budget 4))
                          (romacs-mail-format-tags-bounded tags nil chips-budget)
                        ""))
               (chips-tail (if (string-empty-p chips) "" (concat "  " chips)))
               (sender-room (max 4 (- room (string-width chips-tail))))
               (addr-str (if (and name addr (<= (+ (string-width name) 2 (string-width addr)) sender-room))
                             (concat "  " (propertize addr 'face 'romacs-mail-muted))
                           ""))
               (name-fit (romacs-mail-truncate-width primary (max 4 (- sender-room (string-width addr-str)))))
               (name-face (if (or expanded (member "unread" tags))
                              (list 'bold (romacs-mail-author-face from))
                            (romacs-mail-author-face from))))
    (concat prefix (propertize name-fit 'face name-face) addr-str meta chips-tail "\n")))

(defun romacs-mail-show--insert-header (msg expanded sig-status sig-info max-w)
  "Insert the single-line summary header strip for MSG sized to MAX-W columns."
  (let ((id (gethash "id" msg))
        (strip-face (if expanded 'romacs-mail-header-strip-open 'romacs-mail-header-strip))
        (start (point)))
    (insert (romacs-mail-show--build-header-line msg expanded sig-status sig-info max-w))
    (add-face-text-property start (point) strip-face t)
    (add-text-properties start (point)
                         (list 'romacs-mail-header t 'romacs-mail-message msg
                               'romacs-mail-message-id id 'mouse-face 'highlight))))

(defun romacs-mail-show--insert-field (label value)
  "Insert a message detail header line for LABEL and VALUE when non-empty."
  (when (and (stringp value) (not (string-empty-p value)))
    (insert "  "
            (propertize (concat label ": ") 'face 'romacs-mail-header-label)
            (propertize value 'face 'romacs-mail-header-value)
            "\n")))

(defun romacs-mail-show--insert-tags (msg)
  "Insert a line of MSG's tags as chips, when it has any."
  (when-let* ((tags (romacs-mail-message-tags msg)))
    (insert "  " (propertize "Tags: " 'face 'romacs-mail-header-label)
            (romacs-mail-format-tags tags) "\n")))

(defun romacs-mail-show--insert-attachments (msg)
  "Insert interactive attachment rows for MSG."
  (let ((atts (gethash "attachments" msg))
        (msg-id (gethash "id" msg)))
    (when (and (vectorp atts) (> (length atts) 0))
      (seq-doseq (att atts)
        (let* ((part (gethash "part" att))
               (name (or (gethash "name" att) (format "part-%s" part)))
               (ctype (or (gethash "type" att) "application/octet-stream"))
               (size (gethash "size" att))
               (size-str (if (integerp size) (file-size-human-readable size) ""))
               (icon (romacs-mail-icon 'mail-attach 'romacs-mail-attachment))
               (start (point)))
          (insert "  "
                  (if (string-empty-p icon) "" (concat icon " "))
                  (propertize name 'face 'romacs-mail-attachment)
                  "  "
                  (propertize (format "%s (%s)" ctype size-str) 'face 'romacs-mail-muted)
                  "\n")
          (add-text-properties start (point)
                               (list 'romacs-mail-attachment
                                     (list :message msg-id :part part :name name)
                                     'mouse-face 'highlight)))))))

(defun romacs-mail-show--insert-message (msg max-w)
  "Insert MSG into the thread buffer according to its expanded state."
  (let* ((id (gethash "id" msg))
         (expanded (gethash id romacs-mail-show--expanded))
         (data (romacs-mail-show--message-data msg nil))
         (sig-status (plist-get data :sig-status))
         (sig-info (plist-get data :sig-info))
         (start (point)))
    (romacs-mail-show--insert-header msg expanded sig-status sig-info max-w)
    (when expanded
      (romacs-mail-show--insert-field "To" (gethash "to" msg))
      (romacs-mail-show--insert-field "Cc" (gethash "cc" msg))
      (romacs-mail-show--insert-tags msg)
      (romacs-mail-show--insert-attachments msg)
      (romacs-mail-html-insert-row msg data #'romacs-mail-html-open)
      (insert (romacs-ui-rule) "\n")
      (romacs-mail-show--insert-body (or (plist-get data :text) "") id)
      (insert "\n"))
    (put-text-property start (point) 'romacs-mail-message msg)
    (put-text-property start (point) 'romacs-mail-message-id id)))

(defun romacs-mail-show--warm-cache (messages)
  "Pre-decode all expanded messages in MESSAGES before mutating the buffer."
  (dolist (msg messages)
    (when (and romacs-mail-show--expanded
               (gethash (gethash "id" msg) romacs-mail-show--expanded))
      (romacs-mail-show--message-data msg t))))

(defun romacs-mail-show--flush-pending (buf)
  "Schedule a deferred refresh for BUF when one arrived during rendering."
  (when (and (buffer-live-p buf)
             (with-current-buffer buf romacs-mail-show--pending-refresh))
    (with-current-buffer buf (setq romacs-mail-show--pending-refresh nil))
    (run-at-time 0 nil
                 (lambda ()
                   (when (buffer-live-p buf)
                     (with-current-buffer buf
                       (when romacs-mail-show--thread-id
                         (romacs-mail-show--fetch romacs-mail-show--thread-id nil))))))))

(defconst romacs-mail-show--header-hints
  '(romacs-mail-show-open-or-toggle romacs-mail-show-help romacs-mail-show-reply
    romacs-mail-show-reply-all romacs-mail-show-archive-then-next romacs-mail-show-forward)
  "Commands the thread header line names as space permits, in order.")

(defun romacs-mail-show--header-line (subject max-w &optional _from)
  "Build thread header line for SUBJECT with whole key hints fitting MAX-W."
  (let* ((icon (romacs-mail-icon 'mail 'romacs-mail-section))
         (prefix (if (string-empty-p icon) " " (concat " " icon " ")))
         (avail (- max-w (string-width prefix)))
         (whole (ceiling (* 1.1 (string-width subject))))
         (subject (if (<= (+ whole 3 24) avail)
                      subject
                    (romacs-mail-truncate-width subject (max 8 (floor (* 0.6 avail) 1.1)))))
         (subj-str (concat prefix (romacs-mail-message-subject-heading subject)))
         (room (- avail (ceiling (* 1.1 (string-width subject))) 3))
         (hints (if (> room 6)
                    (romacs-key-hints romacs-mail-show--header-hints 'romacs-mail-muted room)
                  "")))
    (if (string-empty-p hints) subj-str (concat subj-str "   " hints))))

(defvar-local romacs-mail-show-terms nil
  "Words this buffer's messages were found by (a search's, a filter's),
marked where they show; a trailing `*' marks a prefix.")

(defconst romacs-mail-show--most-marks 500
  "Most places one word is marked: a one-letter filter is not worth more.")

(defun romacs-mail-show-mark-terms (terms)
  "Mark TERMS, words, where this buffer shows them, as `romacs-mail-show-terms'."
  (setq romacs-mail-show-terms terms)
  (remove-overlays (point-min) (point-max) 'romacs-mail-term t)
  (let ((case-fold-search t))
    (dolist (term terms)
      (let ((word (string-trim-right term "\\*"))
            (left romacs-mail-show--most-marks))
        (unless (string-empty-p word)
          (save-excursion
            (goto-char (point-min))
            (while (and (> left 0) (search-forward word nil t))
              (setq left (1- left))
              (let ((ov (make-overlay (match-beginning 0) (match-end 0))))
                (overlay-put ov 'romacs-mail-term t)
                (overlay-put ov 'evaporate t)
                (overlay-put ov 'face 'romacs-mail-match)))))))))

(defun romacs-mail-show--draw (messages width)
  "Replace the viewer contents with MESSAGES laid out for WIDTH columns."
  (let ((first (car messages)))
    (setq romacs-mail-show--last-width width
          header-line-format (romacs-mail-show--header-line
                              (or (and first (gethash "subject" first)) "(no subject)") width
                              (and romacs-mail-show--message-id first (gethash "from" first)))))
  (with-silent-modifications
    (erase-buffer)
    (if messages
        (dolist (msg messages) (romacs-mail-show--insert-message msg width))
      (insert (propertize (if romacs-mail-show--message-id "Loading message...\n" "Loading thread...\n")
                          'face 'romacs-mail-muted)))))

(defun romacs-mail-show--render (&optional keep-id)
  "Render all messages in `romacs-mail-show--messages', keeping point on KEEP-ID.
Non-reentrant: a refresh arriving while EPG decodes is deferred until
render ends."
  (if romacs-mail-show--rendering
      (setq romacs-mail-show--pending-refresh t)
    (let* ((buf (current-buffer))
           (target-id (or keep-id (get-text-property (point) 'romacs-mail-message-id)))
           (ids (mapcar (lambda (m) (gethash "id" m)) romacs-mail-show--messages))
           ;; The same messages again (a tag changed): keep point and each window's start.
           (saved (and (null keep-id) ids (equal ids romacs-mail-show--rendered) (point)))
           (starts (and saved (mapcar (lambda (w) (cons w (window-start w)))
                                      (get-buffer-window-list buf nil t))))
           (romacs-mail-show--rendering t))
      (unwind-protect
          (progn
            (romacs-mail-show--warm-cache romacs-mail-show--messages)
            (let ((inhibit-read-only t))
              (romacs-mail-show--draw romacs-mail-show--messages (romacs-mail-show--window-width))
              (setq romacs-mail-show--rendered ids)
              (goto-char (point-min))
              (cond
               (saved
                (goto-char (min saved (point-max)))
                (pcase-dolist (`(,w . ,start) starts)
                  (set-window-start w (min start (point-max)) t)
                  (set-window-point w (point))))
               (target-id
                (when-let* ((pos (text-property-any (point-min) (point-max)
                                                    'romacs-mail-message-id target-id)))
                  (goto-char pos))))
              (when romacs-mail-show-terms
                (romacs-mail-show-mark-terms romacs-mail-show-terms))))
        (romacs-mail-show--flush-pending buf)))))

;;; Loading and live refresh

(defun romacs-mail-show--apply-fetch (thread-id one mark-read result)
  "Render `show' RESULT for THREAD-ID, marking unread when MARK-READ is non-nil."
  (let* ((buf (current-buffer)) (visit romacs-mail-show--visit)
         (vec (and (hash-table-p result) (gethash "messages" result)))
         (msgs (and (vectorp vec) (append vec nil))))
    (setq-local romacs-mail-author-palette
                (if (buffer-live-p romacs-mail-show--tree)
                    (buffer-local-value 'romacs-mail-author-palette romacs-mail-show--tree)
                  (romacs-mail-author-palette msgs)))
    (setq romacs-mail-show--messages msgs
          romacs-mail-show--expanded (or romacs-mail-show--expanded (romacs-mail-show--initial-expanded msgs)))
    (when msgs (romacs-mail-rename-for-subject "*romacs-mail-message:" "Message" (gethash "subject" (car msgs))))
    (romacs-mail-show--render)
    (when mark-read
      (when (romacs-mail-show--any-unread-p msgs)
        (if one
            (progn
              (romacs-mail-tag-message (gethash "message_id" (car msgs)) nil '("unread"))
              (when-let* ((on-read (romacs-mail-show--tree-op :read))) (funcall on-read one)))
          (romacs-mail-tag-thread thread-id nil '("unread"))))
      (when-let* ((win (get-buffer-window buf)))
        (romacs-mail-html-maybe-auto-open
         msgs (lambda (m) (romacs-mail-show--message-data m t))
         (list :buffer buf :window win
               :valid-p (lambda () (eq visit (buffer-local-value 'romacs-mail-show--visit buf)))))))))

(defun romacs-mail-show--fetch (thread-id &optional mark-read)
  "Fetch THREAD-ID asynchronously and render it in the current buffer.
In a buffer showing one message, fetch only `romacs-mail-show--message-id'.
When MARK-READ is non-nil, remove `unread' if any message shown is unread."
  (when mark-read (setq romacs-mail-show--visit (cons thread-id romacs-mail-show--message-id)))
  (if romacs-mail-show--rendering
      (setq romacs-mail-show--pending-refresh t)
    (let ((buf (current-buffer))
          (gen (cl-incf romacs-mail-show--generation))
          (one romacs-mail-show--message-id))
      (setq romacs-mail-show--thread-id thread-id)
      (romacs-mail-request
       "show" (if one (romacs-agent-rpc-object "message" one) (romacs-agent-rpc-object "thread" thread-id))
       (lambda (result err)
         (when (buffer-live-p buf)
           (with-current-buffer buf
             (when (= romacs-mail-show--generation gen)
               (if err
                   (romacs-mail--notify (format "Show failed: %s" (or (gethash "message" err) "error")) 'error)
                 (romacs-mail-show--apply-fetch thread-id one mark-read result))))))))))

(defun romacs-mail-show--refresh-buffers (&optional ids)
  "Refresh open thread buffers matching thread IDS, or all when IDS is nil."
  (dolist (buf (buffer-list))
    (when (buffer-live-p buf)
      (with-current-buffer buf
        (when (and (derived-mode-p 'romacs-mail-show-mode) romacs-mail-show--thread-id
                   (or (null ids) (member romacs-mail-show--thread-id ids)))
          (if romacs-mail-show--rendering
              (setq romacs-mail-show--pending-refresh t)
            (romacs-mail-show--fetch romacs-mail-show--thread-id nil)))))))

(defun romacs-mail-show--on-changed (params)
  "Refresh open thread buffers whose thread id appears in `changed' PARAMS."
  (let ((vec (and (hash-table-p params) (gethash "threads" params))))
    (romacs-mail-show--refresh-buffers (and (vectorp vec) (append vec nil)))))

(defun romacs-mail-show--on-reconnect ()
  "Refresh all open thread buffers after daemon reconnect."
  (romacs-mail-show--refresh-buffers nil))

(defun romacs-mail-show--on-resize (_frame)
  "Refit thread header strips when a thread buffer's window width changes."
  (dolist (buf (buffer-list))
    (when (buffer-live-p buf)
      (with-current-buffer buf
        (when (and (derived-mode-p 'romacs-mail-show-mode)
                   romacs-mail-show--messages
                   (not romacs-mail-show--rendering)
                   (get-buffer-window buf))
          (let ((w (romacs-mail-show--window-width)))
            (when (and romacs-mail-show--last-width (/= w romacs-mail-show--last-width))
              (romacs-mail-show--render))))))))

(add-hook 'romacs-mail-changed-functions #'romacs-mail-show--on-changed)
(add-hook 'romacs-mail-reconnect-functions #'romacs-mail-show--on-reconnect)
(add-hook 'window-size-change-functions #'romacs-mail-show--on-resize)

;;; Commands

(defun romacs-mail-show--current-message ()
  "Return the message hash table at point, or signal `user-error'."
  (or (get-text-property (point) 'romacs-mail-message)
      (car (last romacs-mail-show--messages))
      (user-error "No message at point")))

(defun romacs-mail-show-next ()
  "Move point to the next message header in the thread.
In a message opened from a tree, show the tree's next matching message."
  (interactive nil romacs-mail-show-mode)
  (if-let* ((step (romacs-mail-show--tree-op :step)))
      (funcall step 1 romacs-mail-show--message-id (current-buffer))
    (romacs-mail-show--next)))

(defun romacs-mail-show-previous ()
  "Move point to the previous message header in the thread.
In a message opened from a tree, show the tree's previous matching message."
  (interactive nil romacs-mail-show-mode)
  (if-let* ((step (romacs-mail-show--tree-op :step)))
      (funcall step -1 romacs-mail-show--message-id (current-buffer))
    (romacs-mail-show--previous)))

(defun romacs-mail-show--next ()
  "Move point to the next message header in the thread."
  (let ((cur (get-text-property (point) 'romacs-mail-message-id))
        (pos (point)))
    (while (and (< pos (point-max))
                (let ((at-id (get-text-property pos 'romacs-mail-message-id)))
                  (or (null at-id) (eql at-id cur)
                      (not (get-text-property pos 'romacs-mail-header)))))
      (setq pos (or (next-single-property-change pos 'romacs-mail-header) (point-max))))
    (when (< pos (point-max))
      (goto-char pos))))

(defun romacs-mail-show--previous ()
  "Move point to the previous message header in the thread."
  (let ((cur (get-text-property (point) 'romacs-mail-message-id))
        (pos (point)))
    (while (and (> pos (point-min))
                (let ((prev (or (previous-single-property-change pos 'romacs-mail-header)
                                (point-min))))
                  (setq pos prev)
                  (let ((at-id (get-text-property pos 'romacs-mail-message-id)))
                    (or (null at-id) (eql at-id cur)
                        (not (get-text-property pos 'romacs-mail-header)))))))
    (when (get-text-property pos 'romacs-mail-header)
      (goto-char pos))))

(defun romacs-mail-show-toggle ()
  "Fold or unfold the quote at point, or collapse or expand the message."
  (interactive nil romacs-mail-show-mode)
  (if-let* ((fold (get-text-property (point) 'romacs-mail-fold)))
      (romacs-mail-show--toggle-fold fold)
    (let* ((msg (romacs-mail-show--current-message))
           (id (gethash "id" msg)))
      (unless romacs-mail-show--expanded
        (setq romacs-mail-show--expanded (make-hash-table :test #'eql)))
      (puthash id (not (gethash id romacs-mail-show--expanded)) romacs-mail-show--expanded)
      (romacs-mail-show--render id))))

(defun romacs-mail-show--toggle-fold (key)
  "Show the quote folded under KEY, or fold it, the window staying put.
Point goes to the fold's first line."
  (unless romacs-mail-show--open-folds
    (setq romacs-mail-show--open-folds (make-hash-table :test #'equal)))
  (puthash key (not (gethash key romacs-mail-show--open-folds)) romacs-mail-show--open-folds)
  (let* ((pos (or (text-property-any (point-min) (point-max) 'romacs-mail-fold key) (point)))
         (win (get-buffer-window (current-buffer)))
         (start (and win (window-start win))))
    (romacs-mail-show--render)
    (goto-char (min pos (point-max)))
    (when win
      (set-window-start win (min start (point-max)) t)
      (set-window-point win (point)))))

(defun romacs-mail-show-next-button ()
  "Move to the next HTML view, fold, or attachment line."
  (interactive nil romacs-mail-show-mode)
  (let ((pos (pos-eol)) (found nil))
    (while (and (not found) (< pos (point-max)))
      (setq pos (min (point-max) (1+ pos)))
      (when (or (get-text-property pos 'romacs-mail-attachment)
                (get-text-property pos 'romacs-mail-html)
                (get-text-property pos 'romacs-mail-fold-line))
        (setq found pos))
      (setq pos (save-excursion (goto-char pos) (pos-eol))))
    (if found (goto-char found) (message "No more buttons"))))

(defun romacs-mail-show-open-or-toggle ()
  "Open the HTML view or attachment at point, or fold or toggle.
Opens HTML in the browser on an HTML row, fetches an attachment via daemon
`part', folds or unfolds a quote, else toggles the message at point."
  (interactive nil romacs-mail-show-mode)
  (let ((att (get-text-property (point) 'romacs-mail-attachment)))
    (cond
     ((get-text-property (point) 'romacs-mail-html) (romacs-mail-html-open))
     (att
      (romacs-mail-request
       "part" (romacs-agent-rpc-object "message" (plist-get att :message) "part" (plist-get att :part))
       (lambda (result err)
         (if err
             (romacs-mail--notify (format "Attachment failed: %s" (or (gethash "message" err) "error")) 'error)
           (when-let* ((path (and (hash-table-p result) (gethash "path" result))))
             (find-file path))))))
     (t (romacs-mail-show-toggle)))))

(defun romacs-mail-show--target ()
  "What the shared mail commands act on: the message at point, or in a
message opened from a tree, that message from the tree before its body comes."
  (if-let* ((target (romacs-mail-show--tree-op :target)))
      (funcall target romacs-mail-show--message-id)
    (romacs-mail-show--own-target)))

(defun romacs-mail-show--own-target ()
  "What the shared mail commands act on in a thread: the message at point."
  (let* ((msg (romacs-mail-show--current-message))
         (thread (format "thread:%d" (or romacs-mail-show--thread-id (user-error "No thread loaded")))))
    (list :query (format "id:%S" (gethash "message_id" msg))
          :tags (romacs-mail-message-tags msg)
          :all thread
          :with-message (lambda (fn) (funcall fn msg))
          :stash (list :id (gethash "message_id" msg) :from (gethash "from" msg)
                       :to (gethash "to" msg) :subject (gethash "subject" msg)
                       :path (gethash "path" msg) :tags (romacs-mail-message-tags msg)
                       :query thread))))

(defun romacs-mail-show--last-message-p ()
  "Return non-nil when the message at point is the last one shown."
  (eq (romacs-mail-show--current-message) (car (last romacs-mail-show--messages))))

(defun romacs-mail-show-archive-then-next ()
  "Archive the message at point, then move to the next one."
  (interactive nil romacs-mail-show-mode)
  (romacs-mail-archive)
  (romacs-mail-show-next))

(defun romacs-mail-show-archive-then-next-or-exit ()
  "Archive the message at point, then move to the next one, or quit after the last."
  (interactive nil romacs-mail-show-mode)
  (let ((last (if-let* ((last-p (romacs-mail-show--tree-op :last-p)))
                  (funcall last-p romacs-mail-show--message-id)
                (romacs-mail-show--last-message-p))))
    (romacs-mail-archive)
    (if last (romacs-mail-show-quit) (romacs-mail-show-next))))

(defun romacs-mail-show-archive-thread ()
  "Archive every message of the thread."
  (interactive nil romacs-mail-show-mode)
  (romacs-mail-tag-thread (or romacs-mail-show--thread-id (user-error "No thread loaded"))
                          '("archived") '("inbox" "unread")))

(defun romacs-mail-show-archive-thread-then-exit ()
  "Archive every message of the thread, then quit."
  (interactive nil romacs-mail-show-mode)
  (romacs-mail-show-archive-thread)
  (romacs-mail-show-quit))

(defun romacs-mail-show-reply ()
  "Reply to the message at point."
  (interactive nil romacs-mail-show-mode)
  (require 'romacs-mail-send)
  (romacs-mail-reply (romacs-mail-show--current-message) nil))

(defun romacs-mail-show-reply-all ()
  "Reply to all recipients of the message at point."
  (interactive nil romacs-mail-show-mode)
  (require 'romacs-mail-send)
  (romacs-mail-reply (romacs-mail-show--current-message) t))

(defun romacs-mail-show-forward ()
  "Forward the message at point."
  (interactive nil romacs-mail-show-mode)
  (require 'romacs-mail-send)
  (romacs-mail-forward (romacs-mail-show--current-message)))

(defun romacs-mail-html-open (&optional remote-media)
  "Open the message at point's HTML part in `romacs-browser'.
With prefix argument REMOTE-MEDIA, allow remote images, styles, and media."
  (interactive "P" romacs-mail-show-mode)
  (let* ((msg (romacs-mail-show--current-message))
         (data (romacs-mail-show--message-data msg t)))
    (unless (romacs-mail-html-has-html-p msg data)
      (user-error "Message has no HTML part"))
    (romacs-mail-html-open-message msg (and remote-media t) (plist-get data :html))))

(defun romacs-mail-show-signature ()
  "Show full PGP signature verification details for the message at point."
  (interactive nil romacs-mail-show-mode)
  (let* ((msg (romacs-mail-show--current-message))
         (data (romacs-mail-show--message-data msg t))
         (status (plist-get data :sig-status))
         (info (plist-get data :sig-info)))
    (cond
     ((not (eq (gethash "signed" msg) t))
      (message "Message is not signed"))
     ((and (stringp info) (not (string-empty-p info)))
      (romacs-mail--notify info (if (eq status 'bad) 'error nil)
                           'mail-signed (romacs-mail-show--sig-face status)))
     (t (message "PGP signature status: %s" (or status 'unknown))))))

(defun romacs-mail-show-toggle-view ()
  "Show this thread the other way: as a tree, or flat."
  (interactive nil romacs-mail-show-mode)
  (let ((thread romacs-mail-show--thread-id)
        (tree romacs-mail-show--tree))
    (unless thread (user-error "No thread loaded"))
    (if (buffer-live-p tree)
        (progn
          (romacs-mail-show-quit)
          (romacs-mail-show-flat thread t))
      (require 'romacs-mail-tree)
      (romacs-mail-tree thread))))

(defun romacs-mail-show-quit ()
  "Quit this window; return to the thread tree with its current row."
  (interactive nil romacs-mail-show-mode)
  (let* ((tree romacs-mail-show--tree)
         (live (buffer-live-p tree))
         (tree-win (and live (get-buffer-window tree)))
         (tree-point (and live (with-current-buffer tree (point)))))
    (quit-window)
    (cond ((and tree-win (window-live-p tree-win)) (select-window tree-win))
          ((and live (eq (current-buffer) tree)) (goto-char tree-point) (romacs-mail-find-mark-row)))))

(defun romacs-mail-show-refresh ()
  "Reload the current thread from the daemon, clearing the decode cache."
  (interactive nil romacs-mail-show-mode)
  (when romacs-mail-show--thread-id
    (when romacs-mail-show--body-cache (clrhash romacs-mail-show--body-cache))
    (romacs-mail-show--fetch romacs-mail-show--thread-id nil)))

(keymap-popup-define romacs-mail-show-mode-map
  "Mail Thread"
  :parent special-mode-map
  :group "Read"
  "n" ("Next message" romacs-mail-show-next)
  "p" ("Previous message" romacs-mail-show-previous)
  "RET" ("Open or fold" romacs-mail-show-open-or-toggle)
  "TAB" ("Next button" romacs-mail-show-next-button)
  :group "View"
  "H" ("View HTML" romacs-mail-html-open)
  "T" ("Tree / flat view" romacs-mail-show-toggle-view)
  "$" ("Signature details" romacs-mail-show-signature)
  :group "Tag"
  "a" ("Archive & next" romacs-mail-show-archive-then-next)
  "x" ("Archive, next or quit" romacs-mail-show-archive-then-next-or-exit)
  "A" ("Archive thread" romacs-mail-show-archive-thread)
  "X" ("Archive thread, quit" romacs-mail-show-archive-thread-then-exit)
  "+" ("Add tags" romacs-mail-add-tag)
  "-" ("Remove tags" romacs-mail-remove-tag)
  "*" ("Tag thread" romacs-mail-tag-all)
  "k" ("Tag menu" romacs-mail-tag-jump)
  :group "Message"
  "d" ("Delete" romacs-mail-delete)
  "c" ("Copy" :keymap romacs-mail-stash-map)
  "V" ("Raw message" romacs-mail-view-raw)
  "w" ("Save attachment" romacs-mail-save-attachment)
  "|" ("Pipe message" romacs-mail-pipe-message)
  :group "Compose"
  "r" ("Reply" romacs-mail-show-reply)
  "R" ("Reply all" romacs-mail-show-reply-all)
  "f" ("Forward" romacs-mail-show-forward)
  "m" ("New message" romacs-mail-compose)
  :group "Mail"
  "s" ("Search" romacs-mail-search)
  "t" ("Search by tag" romacs-mail-search-by-tag)
  "j" ("Saved search" romacs-mail-jump)
  "G" ("Sync" romacs-mail-sync)
  "=" ("Refresh" romacs-mail-show-refresh)
  "?" ("Help" romacs-mail-show-help)
  "q" ("Quit" romacs-mail-show-quit))
;; Keys that repeat another's command: bound, not listed in the menu.
(keymap-set romacs-mail-show-mode-map "N" #'romacs-mail-show-next)
(keymap-set romacs-mail-show-mode-map "P" #'romacs-mail-show-previous)
(keymap-set romacs-mail-show-mode-map "g" #'romacs-mail-show-refresh)

(defun romacs-mail-show-help ()
  "Open the floating glass command menu for `romacs-mail-show-mode'."
  (interactive nil romacs-mail-show-mode)
  (keymap-popup romacs-mail-show-mode-map))

(define-derived-mode romacs-mail-show-mode special-mode "Mail-Show"
  "Major mode for viewing a mail thread.
\\{romacs-mail-show-mode-map}"
  :interactive nil
  (setq-local word-wrap t
              truncate-lines nil
              romacs-mail-target-function #'romacs-mail-show--target
              romacs-mail-show--body-cache (make-hash-table :test #'eql)
              revert-buffer-function (lambda (&rest _) (romacs-mail-show-refresh))))

;;;###autoload
(defun romacs-mail-show (thread-id &optional query single terms)
  "Display mail thread THREAD-ID as `romacs-mail-thread-view' says.
QUERY marks matches in tree view; SINGLE (one message) opens flat with TERMS."
  (interactive "nThread ID: ")
  (if (or single (eq romacs-mail-thread-view 'flat))
      (romacs-mail-show-flat thread-id nil terms)
    (require 'romacs-mail-tree)
    (romacs-mail-tree thread-id query)))

(defun romacs-mail-show-flat (thread-id &optional keep-unread terms)
  "Display every message of thread THREAD-ID in `romacs-mail-show-mode'.
With KEEP-UNREAD leave unread messages unread; mark TERMS when non-nil."
  (interactive "nThread ID: ")
  (let ((buf (get-buffer-create (format "*romacs-mail-thread: %s*" thread-id))))
    (with-current-buffer buf
      (unless (derived-mode-p 'romacs-mail-show-mode)
        (romacs-mail-show-mode))
      (setq romacs-mail-show--expanded nil romacs-mail-show--messages nil
            romacs-mail-show-terms terms
            romacs-mail-show--body-cache (make-hash-table :test #'eql))
      (romacs-mail-show--render)
      (romacs-mail-show--fetch thread-id (not keep-unread)))
    (pop-to-buffer-same-window buf)))

(defun romacs-mail-show-message-in (buffer thread-id message-id tree &optional terms ops)
  "Show message MESSAGE-ID of THREAD-ID alone in BUFFER, opened from TREE,
TERMS marked (`romacs-mail-show-terms').  OPS is the plist of tree callbacks
(:step :last-p :target :read).  Marks the message read once it shows."
  (with-current-buffer buffer
    (unless (derived-mode-p 'romacs-mail-show-mode)
      (romacs-mail-show-mode))
    (setq romacs-mail-show--tree tree
          romacs-mail-show-terms terms)
    (when ops (setq romacs-mail-show--tree-ops ops))
    (unless (eql romacs-mail-show--message-id message-id)
      (setq romacs-mail-show--message-id message-id
            romacs-mail-show--messages nil
            romacs-mail-show--expanded nil)
      (romacs-mail-show--render))
    (romacs-mail-show--fetch thread-id t)))

(provide 'romacs-mail-show)
;;; romacs-mail-show.el ends here
