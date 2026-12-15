;;; romacs-mail-tree-rows.el --- Visible thread rows and lazy paging -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Decide which messages a filter or fold leaves visible, keep the
;; selection and fetch the next page as the view grows.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-mail-find)
(require 'romacs-mail-message)
(require 'romacs-mail-tree-format)
(require 'romacs-rows)
(require 'romacs-list-rows)

(defvar-local romacs-mail-tree--rows nil "Vector of the daemon's row hash tables, in tree order.")
(defvar-local romacs-mail-tree--by-id nil "Hash table from message id to its row.")
(defvar-local romacs-mail-tree--visible nil "Vector of the rows shown, in order.")
(defvar-local romacs-mail-tree--context nil "Hash table of the ids shown only as context.")
(defvar-local romacs-mail-tree--places nil "Each shown row's `romacs-mail-tree-place', as `romacs-mail-tree--visible'.")
(defvar-local romacs-mail-tree--index nil "Hash table from a shown message id to its index in `romacs-mail-tree--visible'.")
(defvar-local romacs-mail-tree--descendant-counts nil "Hash table from message id to reply count in `romacs-mail-tree--rows'.")
(defvar-local romacs-mail-tree--formatted nil "Vector of the shown rows as list rows, each nil until a page asks for it.")
(defvar-local romacs-mail-tree--source nil "The source of the shown rows.")
(defvar-local romacs-mail-tree--format nil "Function making shown row I a list row.")
(defvar-local romacs-mail-tree--summary-cache nil "`romacs-mail-tree--summary' of rows until changed.")
(defvar-local romacs-mail-tree--collapsed nil "Hash table of message ids whose replies are hidden.")
(defvar-local romacs-mail-tree--only nil "Sender (`from') whose messages alone match, or nil.")
(defvar-local romacs-mail-tree--filter nil "Filter text the messages match, or nil.")
(defvar-local romacs-mail-tree--found nil "Daemon matches for the filter's words (id -> match), or nil to match locally.")
(defvar-local romacs-mail-tree--query-matches nil "Hash table of message ids the search matches, or nil.")
(defvar-local romacs-mail-tree--query-terms nil "The search's text terms.")

;;; Filtering and folding

(defun romacs-mail-tree--terms (filter)
  "Return FILTER's words, downcased; `tag:T' words match a tag."
  (and filter (split-string (downcase filter) nil t)))

(defun romacs-mail-tree--text-terms (filter)
  "Return FILTER's words that match text, not tags."
  (seq-remove (lambda (term) (string-prefix-p "tag:" term)) (romacs-mail-tree--terms filter)))

(defun romacs-mail-tree--matcher (filter only &optional found)
  "Return a predicate over rows for FILTER and sender ONLY, or nil when neither.
A row matches when it is from ONLY, has every `tag:T' of FILTER as a tag,
and FILTER's words: as FOUND (a hash table of message ids) says, else
each in its author, subject or snippet."
  (let ((terms (romacs-mail-tree--terms filter)))
    (when (or terms only)
      (lambda (row)
        (and (or (null only) (equal (gethash "from" row) only))
             (cl-every
              (lambda (term)
                (cond
                 ((string-prefix-p "tag:" term)
                  (member (substring term 4) (romacs-mail-message-tags row)))
                 (found (gethash (gethash "id" row) found))
                 (t (cl-some (lambda (key)
                               (let ((text (gethash key row)))
                                 (and (stringp text) (string-search term (downcase text)))))
                             '("name" "from" "subject" "snippet")))))
              terms))))))

(defun romacs-mail-tree--marked-terms ()
  "The words rows and opened messages mark: the filter's, else the search's."
  (mapcar (lambda (term) (string-trim-right term "\\*"))
          (or (romacs-mail-tree--text-terms romacs-mail-tree--filter)
              romacs-mail-tree--query-terms)))

(defun romacs-mail-tree--searching-p ()
  "Whether rows show as matches of a search or a filter, others as context."
  (and (or romacs-mail-tree--filter romacs-mail-tree--only romacs-mail-tree--query-matches) t))

(defun romacs-mail-tree--shown (rows by-id collapsed match)
  "Return (SHOWN . CONTEXT) for ROWS, hiding replies under COLLAPSED ids.
A MATCH predicate keeps matches and their ancestors (found via BY-ID).
A MATCH table of search hits keeps every row.  CONTEXT maps the ids of
nonmatching rows that still show.  With nil MATCH all rows match."
  (let ((keep (and (functionp match) (make-hash-table :test #'eql)))
        (marked (and (hash-table-p match) match))
        (context (make-hash-table :test #'eql))
        (out nil) (skip nil))
    (when keep
      (seq-doseq (row rows)
        (when (funcall match row)
          (puthash (gethash "id" row) 'match keep)
          (let ((parent (gethash "parent" row)))
            (while (and (integerp parent) (not (gethash parent keep)))
              (puthash parent 'context keep)
              (setq parent (let ((up (gethash parent by-id))) (and up (gethash "parent" up)))))))))
    (seq-doseq (row rows)
      (let ((depth (romacs-mail-tree--depth row))
            (id (gethash "id" row)))
        (when (and skip (<= depth skip)) (setq skip nil))
        (unless skip
          (let ((kind (if keep (gethash id keep) 'match)))
            ;; A fold hides replies only under a row that shows with its count.
            (when kind
              (push row out)
              (when (or (eq kind 'context) (and marked (not (gethash id marked))))
                (puthash id t context))
              (when (and collapsed (gethash id collapsed)) (setq skip depth)))))))
    (cons (vconcat (nreverse out)) context)))

(defun romacs-mail-tree--descendants (rows index)
  "Return how many rows of ROWS after INDEX reply under it."
  (let ((depth (romacs-mail-tree--depth (aref rows index)))
        (n 0) (i (1+ index)))
    (while (and (< i (length rows)) (> (romacs-mail-tree--depth (aref rows i)) depth))
      (setq n (1+ n) i (1+ i)))
    n))

(defun romacs-mail-tree--descendant-counts (rows)
  "Return an `eql' hash table mapping each row id in ROWS to its reply count."
  (let ((n (length rows)) (counts (make-hash-table :test #'eql :size (length rows))) (stack nil))
    (dotimes (i n)
      (let* ((row (aref rows i)) (d (romacs-mail-tree--depth row)))
        (while (and stack (>= (cddr (car stack)) d))
          (let ((top (pop stack))) (puthash (car top) (- i (cadr top) 1) counts)))
        (push (cons (gethash "id" row) (cons i d)) stack)))
    (while stack (let ((top (pop stack))) (puthash (car top) (- n (cadr top) 1) counts)))
    counts))

(defun romacs-mail-tree--fold-count (rows id)
  "Return how many of ROWS reply under message ID."
  (if (and (eq rows romacs-mail-tree--rows) romacs-mail-tree--descendant-counts)
      (gethash id romacs-mail-tree--descendant-counts 0)
    (let ((index (cl-position id rows :key (lambda (r) (gethash "id" r)))))
      (if index (romacs-mail-tree--descendants rows index) 0))))

(defun romacs-mail-tree--summary (rows)
  "Return a plist summarising ROWS: :count, :unread, :first, :last dates,
:authors (the three names with most messages), :others (how many more)
and :common, the tags every row has."
  (let ((counts (make-hash-table :test #'equal))
        (common (and (> (length rows) 0) (romacs-mail-message-tags (aref rows 0))))
        (unread 0) (first nil) (last nil))
    (seq-doseq (row rows)
      (let ((date (gethash "date" row)) (tags (romacs-mail-message-tags row)))
        (when common (setq common (seq-intersection common tags)))
        (when (member "unread" tags) (cl-incf unread))
        (when (integerp date)
          (setq first (if first (min first date) date)
                last (if last (max last date) date)))
        (cl-incf (gethash (romacs-mail-tree--name row) counts 0))))
    (let ((names nil))
      (maphash (lambda (name n) (push (cons name n) names)) counts)
      (setq names (sort names (lambda (a b) (or (> (cdr a) (cdr b))
                                                (and (= (cdr a) (cdr b)) (string< (car a) (car b)))))))
      (list :count (length rows) :unread unread :first first :last last
            :authors (mapcar #'car (take 3 names))
            :others (max 0 (- (length names) 3))
            :common common))))

(defun romacs-mail-tree--thread-summary ()
  "`romacs-mail-tree--summary' of this tree's rows, kept until they change."
  (or romacs-mail-tree--summary-cache
      (setq romacs-mail-tree--summary-cache (romacs-mail-tree--summary romacs-mail-tree--rows))))

;;; Selection

(defun romacs-mail-tree--find (rows from step pred)
  "Return the index of the first row of ROWS past FROM going STEP that PRED keeps."
  (cl-loop for i = (+ from step) then (+ i step)
           while (and (>= i 0) (< i (length rows)))
           when (funcall pred (aref rows i)) return i))

(defun romacs-mail-tree--find-unread (rows from step)
  "Return the index of the first unread row of ROWS past FROM going STEP, or nil."
  (romacs-mail-tree--find rows from step #'romacs-mail-tree--unread-p))

(defun romacs-mail-tree--sibling (rows index step)
  "Return the index of the sibling of row INDEX in ROWS going STEP, or nil."
  (let* ((depth (romacs-mail-tree--depth (aref rows index)))
         (i (romacs-mail-tree--find rows index step (lambda (row) (<= (romacs-mail-tree--depth row) depth)))))
    (and i (= depth (romacs-mail-tree--depth (aref rows i))) i)))

(defun romacs-mail-tree--parent-index (rows index)
  "Return the index of the nearest row above INDEX in ROWS that it replies under."
  (let ((depth (romacs-mail-tree--depth (aref rows index))))
    (romacs-mail-tree--find rows index -1 (lambda (row) (< (romacs-mail-tree--depth row) depth)))))

(defun romacs-mail-tree--goto (id &optional quiet)
  "Move to the row of message ID, growing the list to it; return its start.
Unless QUIET, report when the row is not shown, as under a filter."
  (let ((pos (or (romacs-list-goto id)
                 (progn (romacs-list-rows-grow) (romacs-list-goto id)))))
    (if pos
        (progn
          (when (eq (window-buffer (selected-window)) (current-buffer))
            (set-window-point (selected-window) pos))
          (romacs-mail-find-mark-row)
          (romacs-mail-tree--mark-ancestors)
          pos)
      (unless quiet (message "That message is not shown here"))
      nil)))

(defun romacs-mail-tree--id-at-point ()
  "Return the message id of the row at point, or nil."
  (get-text-property (pos-bol) 'romacs-list-id))

(defun romacs-mail-tree--row-at-point ()
  "Return the row hash at point, or signal `user-error'."
  (or (and romacs-mail-tree--by-id
           (gethash (romacs-mail-tree--id-at-point) romacs-mail-tree--by-id))
      (user-error "No message on this line")))

(defun romacs-mail-tree--visible-index (&optional id)
  "Return the visible index of message ID, falling back to the row at point."
  (or (and id romacs-mail-tree--index (gethash id romacs-mail-tree--index))
      (gethash (gethash "id" (romacs-mail-tree--row-at-point)) romacs-mail-tree--index)
      (user-error "No message on this line")))

(defun romacs-mail-tree--matching-p (row)
  "Return non-nil when ROW shows as a match, not only as context."
  (not (gethash (gethash "id" row) romacs-mail-tree--context)))

(defun romacs-mail-tree--matching-index (step &optional id)
  "Find the next match going STEP from message ID or the row at point."
  (romacs-mail-tree--find romacs-mail-tree--visible (romacs-mail-tree--visible-index id)
                          step #'romacs-mail-tree--matching-p))

(defun romacs-mail-tree--first-row (visible)
  "Index in VISIBLE of the row a tree opens on: the first unread match,
else the first match (rows that show as context do not match), else the
first unread row, else the first."
  (or (and romacs-mail-tree--query-matches
           (or (romacs-mail-tree--find visible -1 1
                                       (lambda (row) (and (romacs-mail-tree--matching-p row)
                                                          (romacs-mail-tree--unread-p row))))
               (romacs-mail-tree--find visible -1 1 #'romacs-mail-tree--matching-p)))
      (romacs-mail-tree--find-unread visible -1 1)
      0))

(defun romacs-mail-tree--move-to-index (index)
  "Move to the shown row at INDEX, or say there is none."
  (if index
      (romacs-mail-tree--goto (gethash "id" (aref romacs-mail-tree--visible index)))
    (message "No such message")))

(defvar-local romacs-mail-tree--ancestor-overlays nil
  "Overlays lighting the graph of the selected row's path up its thread.")

(defun romacs-mail-tree--light (bol eol lit)
  "Light the graph on the line from BOL to EOL as LIT, (RAILS . BRANCH)."
  (when-let* ((start (text-property-any bol eol 'romacs-mail-graph t))
              (end (next-single-property-change start 'romacs-mail-graph nil eol))
              (ov (make-overlay start end)))
    (overlay-put ov 'face 'romacs-mail-tree-active)
    (overlay-put ov 'priority 5)
    (when-let* ((spec (get-text-property start 'display)))
      (overlay-put ov 'display `(tree :active-rails ,(car lit) :active ,(cdr lit) ,@(cdr spec))))
    (push ov romacs-mail-tree--ancestor-overlays)))

(defun romacs-mail-tree--mark-ancestors (&rest _)
  "Light the graph of the selected row's path up its thread."
  (mapc #'delete-overlay romacs-mail-tree--ancestor-overlays)
  (setq romacs-mail-tree--ancestor-overlays nil)
  (when-let* ((id (romacs-mail-tree--id-at-point))
              (index (and romacs-mail-tree--index (gethash id romacs-mail-tree--index)))
              (places romacs-mail-tree--places)
              (path (romacs-mail-tree--path places index))
              (win (get-buffer-window (current-buffer)))
              (end (min (point-max) (window-end win t))))
    (save-excursion
      (goto-char (window-start win))
      (while (< (point) end)
        (when-let* ((rid (get-text-property (point) 'romacs-list-id))
                    (i (gethash rid romacs-mail-tree--index))
                    (lit (romacs-mail-tree--lit places path i))
                    ((or (/= (car lit) 0) (cdr lit))))
          (romacs-mail-tree--light (point) (pos-eol) lit))
        (forward-line 1)))))

;;; Lazy paging and redisplay

(defun romacs-mail-tree--lazy-source (rows format)
  "A source over the vector ROWS, row I made a list row by (FORMAT I) on demand.
The list rows are kept in `romacs-mail-tree--formatted'."
  (let* ((cache (make-vector (length rows) nil))
         (inner (romacs-rows-sequence cache :id 0)))
    (setq romacs-mail-tree--formatted cache)
    (romacs-rows-source
     (lambda (view anchor n land)
       (let* ((page (funcall (romacs-rows-source-ask inner) view anchor n land))
              (start (plist-get page :start)))
         (dotimes (k (plist-get page :n))
           (let ((i (+ start k)))
             (unless (aref cache i) (aset cache i (funcall format i)))))
         page))
     :id 0
     :key (romacs-rows-source-key inner))))

(defun romacs-mail-tree--formatter (visible width places)
  "Return a function making shown row I of VISIBLE a list row, WIDTH wide,
its graph drawn at its one of PLACES."
  (let* ((narrow (romacs-mail-tree--narrow-p width))
         (room (max 0 (- width (romacs-mail-tree--graph-col narrow))))
         (char-px (and (display-graphic-p) (default-font-width)))
         (buffer (current-buffer)) (rows romacs-mail-tree--rows)
         (collapsed romacs-mail-tree--collapsed) (context romacs-mail-tree--context)
         (ctx (list :now (float-time) :narrow narrow :room room :char-px char-px
                    :step (romacs-mail-tree--step places (* room (or char-px 8)))
                    :searching (romacs-mail-tree--searching-p) :terms (romacs-mail-tree--marked-terms)
                    :found romacs-mail-tree--found :common (plist-get (romacs-mail-tree--thread-summary) :common)
                    :root (and (> (length rows) 0) (gethash "id" (aref rows 0))))))
    (lambda (i)
      (with-current-buffer buffer
        (let* ((row (aref visible i)) (id (gethash "id" row))
               (n (and collapsed (gethash id collapsed) (romacs-mail-tree--fold-count romacs-mail-tree--rows id))))
          (romacs-mail-tree--format-row row ctx (aref places i) (and n (> n 0) n) (gethash id context)))))))

(defvar-local romacs-mail-tree--width nil "Last window column width laid out for this tree.")

(defun romacs-mail-tree--redisplay (&optional keep-id)
  "Rebuild visible rows, moving point to message KEEP-ID when given.
When KEEP-ID is `keep', preserve each window's selected row."
  (pcase-let* ((match (if (or romacs-mail-tree--filter romacs-mail-tree--only)
                          (romacs-mail-tree--matcher romacs-mail-tree--filter romacs-mail-tree--only
                                                     romacs-mail-tree--found)
                        romacs-mail-tree--query-matches))
               (`(,visible . ,context) (romacs-mail-tree--shown
                                       romacs-mail-tree--rows romacs-mail-tree--by-id
                                       romacs-mail-tree--collapsed match))
               (index (make-hash-table :test #'eql))
               (width (romacs-list-columns (current-buffer))))
    (seq-do-indexed (lambda (row i) (puthash (gethash "id" row) i index)) visible)
    (setq romacs-mail-tree--visible visible
          romacs-mail-tree--context context
          romacs-mail-tree--index index
          romacs-mail-tree--places (romacs-mail-tree--topology visible)
          romacs-mail-tree--width width
          romacs-list-rows-columns (romacs-mail-tree--columns-for (romacs-mail-tree--narrow-p width))
          romacs-mail-tree--format (romacs-mail-tree--formatter visible width romacs-mail-tree--places)
          romacs-mail-tree--source (romacs-mail-tree--lazy-source visible romacs-mail-tree--format)))
  (romacs-list-rows-show romacs-mail-tree--source nil (eq keep-id 'keep))
  (when (and keep-id (not (eq keep-id 'keep))) (romacs-mail-tree--goto keep-id t))
  (romacs-mail-find-mark-row)
  (romacs-mail-tree--mark-ancestors))

(defun romacs-mail-tree--resized (window)
  "Lay the tree out again when WINDOW's column width or layout changes."
  (with-current-buffer (window-buffer window)
    (let ((width (romacs-list-columns (current-buffer))))
      (when (and romacs-mail-tree--source
                 (or (not (eql width romacs-mail-tree--width))
                     (not (eq (romacs-mail-tree--narrow-p width)
                              (eq romacs-list-rows-columns romacs-mail-tree--narrow-columns)))))
        (romacs-mail-tree--redisplay 'keep)))))

(defun romacs-mail-tree--refresh-in-place (&optional ids)
  "Draw the shown rows again from their rows' current state, each in its place.
With IDS, only the rows of those message ids changed.  A row already
drawn is formatted again at once, so the list finds it by its id."
  (let* ((visible romacs-mail-tree--visible) (formatted romacs-mail-tree--formatted)
         (one (lambda (i id)
                (aset visible i (gethash id romacs-mail-tree--by-id (aref visible i)))
                (when (aref formatted i) (aset formatted i (funcall romacs-mail-tree--format i))))))
    (if (and ids romacs-mail-tree--index)
        (dolist (id ids) (when-let* ((i (gethash id romacs-mail-tree--index))) (funcall one i id)))
      (dotimes (i (length visible))
        (let ((id (gethash "id" (aref visible i))))
          (when (or (null ids) (memq id ids)) (funcall one i id))))))
  (romacs-rows-changed romacs-mail-tree--source ids))

(provide 'romacs-mail-tree-rows)
;;; romacs-mail-tree-rows.el ends here
