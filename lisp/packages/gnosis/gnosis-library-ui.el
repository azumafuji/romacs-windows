;;; gnosis-library-ui.el --- Library and search view for Gnosis sources  -*- lexical-binding: t; -*-

;; Copyright (C) 2026  Free Software Foundation, Inc.
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `M-x gnosis-library': a student's documents (textbooks, lecture notes,
;; papers) as a keyboard-driven list, and the pages a phrase search finds
;; across them, grouped by source.  One buffer, two states: the sources,
;; and a search's hits (the list's level, `gnosis-library-ui--search').
;;
;; This file only shows and asks.  The catalog (gnosis-library.el) owns
;; sources and their Org source notes, where a source is organized (title,
;; author, course tags); the index (gnosis-library-index.el) owns page
;; extraction, status and search; citations (gnosis-library-cite.el) own
;; links and backlinks.  Statuses are read once per draw, in a batch, and
;; the list draws again as each indexing job finishes.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'gnosis-library)
(require 'gnosis-library-index)
(require 'gnosis-library-cite)
(require 'keymap-popup)
(require 'romacs-list)
(require 'romacs-key-hint)
(require 'romacs-ui)

(declare-function gnosis-dashboard-output-nodes "gnosis-dashboard-nodes" (&optional node-ids))
(declare-function gnosis-dashboard-output-themata "gnosis-dashboard-themata"
                  (thema-ids &optional restore-id))
(declare-function org-find-entry-with-id "org" (ident))

(defconst gnosis-library-ui-buffer-name "*Gnosis Library*"
  "Name of the buffer showing the Gnosis library.")

(defcustom gnosis-library-ui-status-marks
  '((ready . "✔") (pending . "○") (stale . "↻") (unindexed . "○")
    (missing . "!") (failed . "✗"))
  "The mark each index status shows in the sources' gutter.
Keep each mark one column wide: every title starts after it."
  :type '(alist :key-type symbol :value-type string)
  :group 'gnosis)

(defcustom gnosis-library-ui-search-limit 200
  "Most hits one library search shows."
  :type 'natnum
  :group 'gnosis)

;;; Faces

(defface gnosis-library-ui-title '((t :inherit bold))
  "Face of a source's title."
  :group 'gnosis)

(defface gnosis-library-ui-muted '((t :inherit romacs-ui-row-muted))
  "Face of secondary text: authors, years, tags, counts and hints."
  :group 'gnosis)

(defface gnosis-library-ui-ready '((t :inherit (romacs-ui-success bold)))
  "Face of a source whose pages are indexed and searchable."
  :group 'gnosis)

(defface gnosis-library-ui-pending '((t :inherit romacs-ui-info))
  "Face of a source being indexed."
  :group 'gnosis)

(defface gnosis-library-ui-attention '((t :inherit romacs-ui-warning))
  "Face of a source not indexed yet, or changed since it was."
  :group 'gnosis)

(defface gnosis-library-ui-failed '((t :inherit romacs-ui-error))
  "Face of a source whose document is missing or failed to index."
  :group 'gnosis)

(defface gnosis-library-ui-page '((t :inherit romacs-ui-accent))
  "Face of a hit's page."
  :group 'gnosis)

(defface gnosis-library-ui-match
  '((t :inherit (romacs-ui-accent bold) :underline t))
  "Face of the searched phrase within a hit's snippet: a foreground,
weight and underline, no background, so it holds under the row band."
  :group 'gnosis)

;;; State

(defvar-local gnosis-library-ui--tag nil
  "The course tag the sources are filtered by, or nil for all.")

(defvar-local gnosis-library-ui--filter nil
  "Text the sources are narrowed by (title, author or tag), or nil.")

(defvar-local gnosis-library-ui--search nil
  "The search shown, or nil for the sources: a plist of :text, :scope
\(source IDs, nil for all), :where (what the scope is called), :hits and
:origin (the source row searched from, to return to).")

(defvar-local gnosis-library-ui--tally nil
  "What the rows drawn hold, for the header: a plist.")

(defvar-local gnosis-library-ui--fields nil
  "The optional fields some source drawn has: of :author, :tags and :year.
A column none has is left out, its room the titles'.")

(defvar-local gnosis-library-ui--width 80
  "The width the list was last drawn at, which its empty state fills to.")

(defvar gnosis-library-ui--search-history nil
  "Phrases searched in the library.")

;;; Sources, pure

(defun gnosis-library-ui--tags (sources)
  "The tags of SOURCES, unique and sorted."
  (sort (delete-dups (apply #'append (mapcar (lambda (s) (copy-sequence (plist-get s :tags)))
                                             sources)))
        #'string<))

(defun gnosis-library-ui--matches-p (source tag filter)
  "Whether SOURCE carries TAG (nil: any) and contains FILTER (nil: any)."
  (and (or (null tag) (member tag (plist-get source :tags)))
       (or (null filter) (string-empty-p filter)
           (let ((case-fold-search t)
                 (text (mapconcat (lambda (v) (format "%s" v))
                                  (delq nil (append (list (plist-get source :title)
                                                          (plist-get source :author)
                                                          (plist-get source :file))
                                                    (plist-get source :tags)))
                                  " ")))
             (string-match-p (regexp-quote filter) text)))))

(defun gnosis-library-ui--visible (sources tag filter)
  "SOURCES carrying TAG and containing FILTER, by title."
  (sort (seq-filter (lambda (s) (gnosis-library-ui--matches-p s tag filter)) sources)
        (lambda (a b) (string-lessp (downcase (gnosis-library-ui--name a))
                                    (downcase (gnosis-library-ui--name b))))))

(defun gnosis-library-ui--name (source)
  "SOURCE's title, its whitespace collapsed, else its document's file name."
  (let ((title (gnosis-library-ui--collapse (plist-get source :title))))
    (if (string-empty-p title)
        (file-name-nondirectory (or (plist-get source :file) ""))
      title)))

(defun gnosis-library-ui--source-rows (sources statuses)
  "Rows of SOURCES, each with its status from STATUSES, a hash table."
  (mapcar (lambda (source)
            (let* ((id (plist-get source :id))
                   (status (or (gethash id statuses) 'unindexed)))
              (list :id id :kind 'source :source source :status status
                    :note (gnosis-library-ui--note status)
                    :error (and (eq status 'failed) (gnosis-library-index-error id)))))
          sources))

(defun gnosis-library-ui--hit-rows (hits sources)
  "Rows of HITS grouped by source, groups in rank order of their best hit.
SOURCES, the catalog, names each group; a group's :best is its best hit,
what it opens and cites.  A hit's id is its source, page and how many
hits on that page came before it, so it names the same hit across a
search run again."
  (let ((groups nil) (seen (make-hash-table :test #'equal)))
    (dolist (hit hits)
      (let* ((id (plist-get hit :id))
             (page (list id (plist-get hit :page)))
             (group (or (assoc id groups) (car (push (list id) groups)))))
        (puthash page (1+ (gethash page seen -1)) seen)
        (push (append (list :id (list 'hit id (plist-get hit :page) (gethash page seen))
                            :kind 'hit :source-id id)
                      hit)
              (cdr group))))
    (cl-loop for (id . rows) in (nreverse groups)
             for source = (seq-find (lambda (s) (equal (plist-get s :id) id)) sources)
             for hits = (mapcar (lambda (hit) (append hit (list :source source))) (reverse rows))
             collect (list :id (list 'group id) :kind 'group :source-id id :best (car hits)
                           :source source :count (length hits))
             append hits)))

(defun gnosis-library-ui--collapse (text)
  "TEXT with runs of whitespace as one space, trimmed."
  (string-trim (replace-regexp-in-string "[ \t\n\r\f\v]+" " " (or text ""))))

(defun gnosis-library-ui--paragraphs (text)
  "TEXT on one line, its paragraphs (blocks after a blank line, as a
heading and its body) joined by a dot."
  (mapconcat #'identity
             (seq-remove #'string-empty-p
                         (mapcar #'gnosis-library-ui--collapse
                                 (split-string (or text "") "\n[ \t\r\f\v]*\n")))
             " · "))

(defun gnosis-library-ui--snippet (snippet phrase lead)
  "SNIPPET on one line, PHRASE in `gnosis-library-ui-match'.
Text before the first match longer than LEAD columns is cut to about
LEAD, at a word, so the match shows in the room the snippet has."
  (let* ((line (gnosis-library-ui--paragraphs snippet))
         (needle (regexp-quote (gnosis-library-ui--collapse phrase)))
         (case-fold-search t)
         (first (and (not (string-empty-p needle)) (string-match needle line))))
    (when (and first (> first lead))
      (let ((cut (or (string-search " " line (- first lead)) first)))
        (setq line (concat "…" (substring line (min first (1+ cut)))))))
    (let ((start 0))
      (while (and (not (string-empty-p needle)) (string-match needle line start))
        (add-face-text-property (match-beginning 0) (match-end 0) 'gnosis-library-ui-match nil line)
        (setq start (match-end 0))))
    line))

;;; Cells and lines

(defconst gnosis-library-ui--statuses
  '((ready nil gnosis-library-ui-ready)
    (pending "indexing…" gnosis-library-ui-pending)
    (stale "changed · \\[gnosis-library-ui-index-source] reindex" gnosis-library-ui-attention)
    (unindexed "not indexed · \\[gnosis-library-ui-index-source] index" gnosis-library-ui-attention)
    (missing "missing · \\[gnosis-library-ui-relocate] relocate" gnosis-library-ui-failed)
    (failed "unreadable · \\[gnosis-library-ui-index-source] retry" gnosis-library-ui-failed))
  "Each index status, as (STATUS NOTE FACE), its mark in
`gnosis-library-ui-status-marks'.  A searchable source has no note: only
the exceptions say what is wrong and the command that mends it.")

(defun gnosis-library-ui--cell-mark (row)
  "ROW's status mark, a one-column gutter; its note or error on hover."
  (pcase-let ((`(,_ ,_ ,face) (assq (plist-get row :status) gnosis-library-ui--statuses)))
    (propertize (or (alist-get (plist-get row :status) gnosis-library-ui-status-marks) "?")
                'face (or face 'gnosis-library-ui-muted)
                'help-echo (or (plist-get row :error) (plist-get row :note)))))

(defun gnosis-library-ui--note (status)
  "What a source in STATUS says beside its title, its key live, or nil."
  (pcase-let ((`(,_ ,note ,face) (assq status gnosis-library-ui--statuses)))
    (and note (romacs-key-hint note face))))

(defun gnosis-library-ui--cell-byline (row)
  "ROW's status note when it needs action, a failure's full error on
hover; else its author.  One slot, so a note never moves with its title."
  (let* ((note (plist-get row :note))
         (progress (and (eq (plist-get row :status) 'pending)
                        (gnosis-library-index-progress (plist-get row :id)))))
    (cond (progress (propertize (format "indexing %d/%d" (car progress) (cadr progress))
                                'face 'gnosis-library-ui-pending))
          (note (propertize note 'help-echo (plist-get row :error)))
          (t (gnosis-library-ui--cell-author row)))))

(put 'gnosis-library-ui--cell-byline 'romacs-list-live t)

(defun gnosis-library-ui--cell-title (row)
  "ROW's title, and its edition when known."
  (let ((source (plist-get row :source)))
    (concat (propertize (gnosis-library-ui--name source) 'face 'gnosis-library-ui-title)
            (when-let* ((edition (plist-get source :edition)))
              (propertize (concat " · " (gnosis-library-ui--edition edition))
                          'face 'gnosis-library-ui-muted)))))

(defun gnosis-library-ui--edition (edition)
  "EDITION as a title shows it: \"ed.\" added unless it already says so."
  (let ((text (gnosis-library-ui--collapse (format "%s" edition)))
        (case-fold-search t))
    (if (string-match-p "\\_<ed\\(?:\\.\\|ition\\)" text) text (concat text " ed."))))

(defun gnosis-library-ui--cell-author (row)
  "ROW's author."
  (when-let* ((author (plist-get (plist-get row :source) :author)))
    (propertize (gnosis-library-ui--collapse author) 'face 'gnosis-library-ui-muted)))

(defun gnosis-library-ui--cell-year (row)
  "ROW's year."
  (when-let* ((year (plist-get (plist-get row :source) :year)))
    (propertize (format "%s" year) 'face 'gnosis-library-ui-muted)))

(defun gnosis-library-ui--cell-tags (row)
  "ROW's course tags, separated by dots."
  (propertize (mapconcat #'identity (plist-get (plist-get row :source) :tags) " · ")
              'face 'gnosis-library-ui-muted))

(defconst gnosis-library-ui--byline-width 22
  "Columns of the slot holding a source's author or status note.")

(defun gnosis-library-ui--source-columns (width)
  "The source columns a line WIDTH wide has room for, most useful first:
the mark gutter and title always, so every title starts in one column,
then the author or status slot, present whatever the statuses are, so
no column moves as indexing starts or ends."
  (let ((has (lambda (key) (memq key gnosis-library-ui--fields))))
    (append (list (cons #'gnosis-library-ui--cell-mark 1)
                  (cons #'gnosis-library-ui--cell-title 'fill))
            (when (>= width 70)
              (list (cons #'gnosis-library-ui--cell-byline gnosis-library-ui--byline-width)))
            (when (and (>= width 90) (funcall has :tags))
              (list (cons #'gnosis-library-ui--cell-tags (min 26 (/ width 5)))))
            (when (and (>= width 110) (funcall has :year))
              (list (cons #'gnosis-library-ui--cell-year 4))))))

(defun gnosis-library-ui--align-title (line)
  "LINE with the space after its mark stretched to the title's column, so
a mark the font draws narrower or wider never moves the title."
  (when (and (> (length line) 2) (eq (aref line 2) ?\s))
    (put-text-property 2 3 'display '(space :align-to 5) line))
  line)

(defun gnosis-library-ui--spill (columns row)
  "COLUMNS for ROW, the empty cells right after its title left out: the
title's `fill' takes their room and gaps exactly, so later columns keep
their place."
  (let* ((head (seq-take columns 2))
         (rest (nthcdr 2 columns)))
    (while (and rest (string-empty-p (or (funcall (caar rest) row) "")))
      (setq rest (cdr rest)))
    (append head rest)))

(defun gnosis-library-ui--group-line (row width)
  "ROW, a source heading its hits, WIDTH wide."
  (let ((count (plist-get row :count)))
    (romacs-list-cell
     (concat (propertize (gnosis-library-ui--name (plist-get row :source)) 'face 'gnosis-library-ui-title)
             (propertize (format "  %d %s" count (if (= count 1) "page" "pages"))
                         'face 'gnosis-library-ui-muted)
             (when-let* ((author (plist-get (plist-get row :source) :author)))
               (propertize (concat " · " author) 'face 'gnosis-library-ui-muted)))
     width)))

(defun gnosis-library-ui--cell-page (row)
  "ROW's page: its printed label when it has one, else its physical page."
  (propertize (format "p. %s" (or (plist-get row :label) (plist-get row :page)))
              'face 'gnosis-library-ui-page))

(defun gnosis-library-ui--cell-snippet (row)
  "ROW's snippet, the searched phrase marked."
  (gnosis-library-ui--snippet (plist-get row :snippet) (plist-get gnosis-library-ui--search :text)
                              (max 8 (min 40 (/ (- gnosis-library-ui--width 14) 3)))))

(defun gnosis-library-ui--line (row width)
  "ROW as a line WIDTH wide."
  (pcase (plist-get row :kind)
    ('source (gnosis-library-ui--align-title
              (romacs-list-cells (gnosis-library-ui--spill (gnosis-library-ui--source-columns width) row)
                                 row width " " (eq (plist-get row :status) 'pending))))
    ('group (gnosis-library-ui--group-line row width))
    ('hit (romacs-list-cells (list (cons #'gnosis-library-ui--cell-page 10)
                                   (cons #'gnosis-library-ui--cell-snippet 'fill))
                             row width "   "))))

;;; Header, hints and empty states

(defun gnosis-library-ui--chip (text)
  "TEXT as a chip, as the header shows a filter."
  (romacs-ui-chip text :tone 'accent))

(defun gnosis-library-ui--header ()
  "The header line: the library's filter and size, or the search shown."
  (let ((tally gnosis-library-ui--tally))
    (if-let* ((search gnosis-library-ui--search))
        (concat " " (propertize (format "“%s”" (plist-get search :text)) 'face 'gnosis-library-ui-title)
                (propertize (format "  in %s" (plist-get search :where)) 'face 'gnosis-library-ui-muted)
                (propertize (format "  ·  %d %s in %d %s"
                                    (plist-get tally :hits) (if (= 1 (plist-get tally :hits)) "page" "pages")
                                    (plist-get tally :groups) (if (= 1 (plist-get tally :groups)) "source" "sources"))
                            'face 'gnosis-library-ui-muted))
      (concat (when (zerop (plist-get tally :total)) (propertize " Library" 'face 'gnosis-library-ui-title))
              (when gnosis-library-ui--tag (concat " " (gnosis-library-ui--chip gnosis-library-ui--tag)))
              (when gnosis-library-ui--filter (concat " " (gnosis-library-ui--chip (concat "/" gnosis-library-ui--filter))))
              (gnosis-library-ui--size tally gnosis-library-ui--tag gnosis-library-ui--filter)))))

(defun gnosis-library-ui--size (tally tag filter)
  "The library's size in TALLY as the header says it: how many sources
show (of how many, under TAG or FILTER) and how many are searchable."
  (let ((total (plist-get tally :total)) (shown (plist-get tally :shown)))
    (unless (zerop total)
      (propertize
       (concat (format "  %s%d %s · %d searchable"
                       (if (or tag filter) (format "%d of " shown) "")
                       total (if (= 1 total) "source" "sources") (plist-get tally :ready))
               (when (> (plist-get tally :pending) 0) (format " · %d indexing" (plist-get tally :pending)))
               (when (> (plist-get tally :failed) 0) (format " · %d unreadable" (plist-get tally :failed))))
       'face 'gnosis-library-ui-muted))))

(defconst gnosis-library-ui--source-hints
  '((gnosis-library-ui-open . "open") (gnosis-library-ui-search . "search")
    (gnosis-library-ui-filter-tag . "course") (gnosis-library-ui-add . "add")
    (gnosis-library-ui-copy-citation . "cite")
    (gnosis-library-ui-menu . "more"))
  "Commands the sources' hint line names, most useful first.")

(defconst gnosis-library-ui--hit-hints
  '((gnosis-library-ui-open . "open page") (gnosis-library-ui-copy-citation . "cite page")
    (gnosis-library-ui-search . "search again") (gnosis-library-ui-back . "library")
    (gnosis-library-ui-menu . "more"))
  "Commands a search's hint line names, most useful first.")

(defconst gnosis-library-ui--empty-hints
  '((gnosis-library-ui-add . "add a document") (gnosis-library-ui-back . "quit"))
  "Commands the empty library's hint line names.")

(defun gnosis-library-ui--hints (width)
  "The hint line, WIDTH wide, for what the list shows."
  (concat "\n" (romacs-key-hints (cond (gnosis-library-ui--search gnosis-library-ui--hit-hints)
                                       ((zerop (plist-get gnosis-library-ui--tally :total))
                                        gnosis-library-ui--empty-hints)
                                       (t gnosis-library-ui--source-hints))
                                 'gnosis-library-ui-muted width)))

(defun gnosis-library-ui--empty ()
  "What the list says with no row: an empty library, a filter hiding
every source, or a search finding nothing."
  (cl-flet ((say (title text)
              (string-fill (concat (propertize title 'face 'gnosis-library-ui-title) "\n\n"
                                   (romacs-key-hint (replace-regexp-in-string "\n" " " text)
                                                    'gnosis-library-ui-muted))
                           (max 20 (- gnosis-library-ui--width 2)))))
    (cond (gnosis-library-ui--search
           (say (format "No indexed page mentions “%s”." (plist-get gnosis-library-ui--search :text))
                "Sources not yet indexed are not searched.  \\[gnosis-library-ui-back] returns to the library."))
          ((zerop (plist-get gnosis-library-ui--tally :total))
           (say "Your library is empty."
                "Add a textbook, lecture notes or a paper with \\[gnosis-library-ui-add].
Each gets a source note to organize it by course, and its pages are
indexed so one search finds them across everything you read."))
          (t (say "No source matches this filter."
                  "\\[gnosis-library-ui-filter-tag] picks another course; \\[gnosis-library-ui-filter] narrows by text.")))))

;;; Drawing

(defun gnosis-library-ui--rows (sources statuses)
  "The rows to draw from SOURCES and STATUSES, and the tally they make."
  (let* ((visible (gnosis-library-ui--visible sources gnosis-library-ui--tag gnosis-library-ui--filter))
         (states (mapcar (lambda (s) (gethash (plist-get s :id) statuses)) visible))
         (hits (plist-get gnosis-library-ui--search :hits))
         (rows (if gnosis-library-ui--search
                   (gnosis-library-ui--hit-rows hits sources)
                 (gnosis-library-ui--source-rows visible statuses))))
    (setq gnosis-library-ui--fields
          (seq-filter (lambda (key) (seq-some (lambda (s) (plist-get s key)) visible))
                      '(:author :tags :year)))
    (setq gnosis-library-ui--tally
          (list :total (length sources) :shown (length visible)
                :ready (cl-count 'ready states) :pending (cl-count 'pending states) :failed (cl-count 'failed states)
                :hits (length hits)
                :groups (cl-count 'group rows :key (lambda (r) (plist-get r :kind)))))
    rows))

(defun gnosis-library-ui--redraw (&optional fresh)
  "Draw the library anew; FRESH, a search shown is run again first."
  (when (and fresh gnosis-library-ui--search)
    (let ((search gnosis-library-ui--search))
      (setq gnosis-library-ui--search
            (append (gnosis-library-ui--run (plist-get search :text) (plist-get search :scope)
                                            (plist-get search :where))
                    (list :origin (plist-get search :origin))))))
  (gnosis-library-ui--draw (romacs-list-columns (current-buffer))))

(defun gnosis-library-ui--draw (width)
  "Draw the library WIDTH columns wide from the catalog and index now."
  (let ((sources (gnosis-library-sources)))
    (setq gnosis-library-ui--width width)
    (romacs-list-render (current-buffer)
                        (gnosis-library-ui--rows sources (gnosis-library-index-statuses sources))
                        width)
    (gnosis-library-ui--select)))

(defun gnosis-library-ui--select ()
  "Put point on a row when the draw left it on none, as when an empty
list fills: the first hit of a search, else the first source.  A list
with no row highlights no line."
  (let ((rows (and (text-property-not-all (point-min) (point-max) 'romacs-list-row nil) t)))
    (unless (eq rows (bound-and-true-p hl-line-mode))
      (hl-line-mode (if rows 1 -1))))
  (unless (romacs-list-row)
    (if gnosis-library-ui--search
        (gnosis-library-ui--first-hit)
      (goto-char (point-min))
      (romacs-list-next 1))
    (dolist (window (get-buffer-window-list (current-buffer) nil t))
      (set-window-point window (point)))
    (romacs-list-highlight)))

(defun gnosis-library-ui--live-p (rows)
  "Whether ROWS have a source being indexed: the banner moves then."
  (seq-some (lambda (row) (eq (plist-get row :status) 'pending)) rows))

(defun gnosis-library-ui--indexed (_id)
  "Draw the library again as an indexing job finishes, when it shows; a
search shown is run again, as its hits may have changed."
  (when-let* ((buffer (get-buffer gnosis-library-ui-buffer-name)))
    (with-current-buffer buffer
      (when (derived-mode-p 'gnosis-library-ui-mode)
        (gnosis-library-ui--redraw t)))))

(add-hook 'gnosis-library-index-hook #'gnosis-library-ui--indexed)

;;; The row at point

(defun gnosis-library-ui--row ()
  "The row at point, or a `user-error'."
  (or (romacs-list-row) (user-error "No source here")))

(defun gnosis-library-ui--row-id ()
  "The source ID of the row at point."
  (let ((row (gnosis-library-ui--row)))
    (if (eq (plist-get row :kind) 'source) (plist-get row :id) (plist-get row :source-id))))

(defun gnosis-library-ui--row-source ()
  "The catalogued source of the row at point.
A source removed since the list was drawn is refused, and the list drawn
again without it."
  (let ((id (gnosis-library-ui--row-id))
        (drawn (plist-get (gnosis-library-ui--row) :source)))
    (or (gnosis-library-source id)
        (progn (gnosis-library-ui--redraw t)
               (user-error "%s is no longer in the library"
                           (if drawn (gnosis-library-ui--name drawn) id))))))

(defun gnosis-library-ui--present (source)
  "SOURCE when its document is on disk, else a `user-error' naming the way out."
  (unless (and (plist-get source :file) (file-exists-p (plist-get source :file)))
    (user-error "%s" (romacs-key-hint (format "Document of %s is missing; \\[gnosis-library-ui-relocate] points to it"
                                              (gnosis-library-ui--name source)))))
  source)

;;; Searching

(defun gnosis-library-ui--run (text scope where)
  "Search TEXT in SCOPE, source IDs (nil for all), called WHERE; the search."
  (list :text text :scope scope :where where
        :hits (gnosis-library-search text scope gnosis-library-ui-search-limit)))

(defun gnosis-library-ui--scope ()
  "The sources a search from the list covers: (IDS . WHERE).
IDS nil is every source; a filter matching none is refused, as nil would
search them all."
  (if (not (or gnosis-library-ui--tag gnosis-library-ui--filter))
      (cons nil "all sources")
    (let ((ids (mapcar (lambda (s) (plist-get s :id))
                       (gnosis-library-ui--visible (gnosis-library-sources)
                                                gnosis-library-ui--tag gnosis-library-ui--filter))))
      (unless ids (user-error "No source matches this filter to search"))
      (cons ids (if gnosis-library-ui--tag (format "course %s" gnosis-library-ui--tag) "filtered sources")))))

(defun gnosis-library-ui--read-phrase (where)
  "Read a phrase to search in WHERE."
  (let ((text (gnosis-library-ui--collapse
               (read-string (format "Search %s for: " where) nil 'gnosis-library-ui--search-history
                            (plist-get gnosis-library-ui--search :text)))))
    (when (string-empty-p text) (user-error "Enter a phrase to search"))
    text))

(defun gnosis-library-ui--show-search (text scope where)
  "Show the hits of TEXT in SCOPE, called WHERE.
The source row it was searched from is kept, to return to."
  (let ((origin (if gnosis-library-ui--search
                    (plist-get gnosis-library-ui--search :origin)
                  (plist-get (romacs-list-row) :id))))
    (romacs-list-enter (append (gnosis-library-ui--run text scope where) (list :origin origin)))
    (gnosis-library-ui--first-hit)))

(defun gnosis-library-ui--first-hit ()
  "Put point on the first hit, past its source's heading."
  (goto-char (point-min))
  (while (and (not (eobp)) (not (eq (plist-get (romacs-list-row) :kind) 'hit)))
    (forward-line 1))
  (unless (romacs-list-row) (goto-char (point-min))))

;;; Commands

(defun gnosis-library-ui-search (text)
  "Search the library for the phrase TEXT and show the pages found.
Searches the sources the list shows: every one, or the course or filter
it is narrowed to."
  (interactive (list (gnosis-library-ui--read-phrase
                      (cdr (if gnosis-library-ui--search
                               (cons nil (plist-get gnosis-library-ui--search :where))
                             (gnosis-library-ui--scope)))))
               gnosis-library-ui-mode)
  (if gnosis-library-ui--search
      (gnosis-library-ui--show-search text (plist-get gnosis-library-ui--search :scope)
                                   (plist-get gnosis-library-ui--search :where))
    (pcase-let ((`(,ids . ,where) (gnosis-library-ui--scope)))
      (gnosis-library-ui--show-search text ids where))))

(defun gnosis-library-ui-search-source (text)
  "Search the source at point alone for the phrase TEXT."
  (interactive (list (gnosis-library-ui--read-phrase
                      (gnosis-library-ui--name (gnosis-library-ui--row-source))))
               gnosis-library-ui-mode)
  (let ((source (gnosis-library-ui--row-source)))
    (gnosis-library-ui--show-search text (list (plist-get source :id)) (gnosis-library-ui--name source))))

(defun gnosis-library-ui-back ()
  "Return from a search to the library; in the library, quit its window."
  (interactive nil gnosis-library-ui-mode)
  (if-let* ((search gnosis-library-ui--search))
      (progn (romacs-list-up)
             (unless (romacs-list-goto (plist-get search :origin))
               (goto-char (point-min))
               (romacs-list-next 1)))
    (quit-window)))

(defun gnosis-library-ui--hit (source)
  "The hit at point of SOURCE, a group's best hit, or nil on a source row.
A hit whose source was indexed again since the search is refused, and
the search run again: its page may no longer hold what it showed."
  (let* ((row (gnosis-library-ui--row))
         (hit (pcase (plist-get row :kind) ('hit row) ('group (plist-get row :best)))))
    (when (and hit (not (eq (gnosis-library-index-status (plist-get source :id)) 'ready)))
      (gnosis-library-ui--redraw t)
      (user-error "%s changed since this search; its hits are shown again"
                  (gnosis-library-ui--name source)))
    hit))

(defun gnosis-library-ui-open ()
  "Open the source at point; on a hit, at its physical page; on a
search's source heading, at its best hit's page."
  (interactive nil gnosis-library-ui-mode)
  (let* ((source (gnosis-library-ui--present (gnosis-library-ui--row-source)))
         (hit (gnosis-library-ui--hit source)))
    (if hit
        (gnosis-library-open (plist-get source :id) (plist-get hit :page))
      (gnosis-library-open (plist-get source :id)))))

(defun gnosis-library-ui-open-page (page)
  "Open the source at point at physical PAGE, counted from 1."
  (interactive (list (read-number "Open at page: " (plist-get (romacs-list-row) :page)))
               gnosis-library-ui-mode)
  (unless (and (natnump page) (> page 0)) (user-error "Pages count from 1"))
  (gnosis-library-open (plist-get (gnosis-library-ui--present (gnosis-library-ui--row-source)) :id) page))

(defun gnosis-library-ui-copy-citation (&optional ask)
  "Copy an Org citation of the row at point: a hit's page (a search's
source heading, its best hit's), else the whole source.  With ASK (a
prefix argument), read the page to cite."
  (interactive "P" gnosis-library-ui-mode)
  (let* ((source (gnosis-library-ui--row-source))
         (hit (gnosis-library-ui--hit source))
         (page (if ask (read-number "Cite page: " (plist-get hit :page)) (plist-get hit :page)))
         (link (gnosis-library-citation (plist-get source :id) page)))
    (kill-new link)
    (message "Copied %s" link)))

(defun gnosis-library-ui-visit-note ()
  "Visit the source note of the source at point, where it is organized:
its title, author, edition and course tags."
  (interactive nil gnosis-library-ui-mode)
  (let* ((source (gnosis-library-ui--row-source))
         (file (plist-get source :node-file)))
    (unless (and file (file-exists-p file)) (user-error "Source note of %s is missing" (gnosis-library-ui--name source)))
    (require 'org)
    (find-file file)
    (widen)
    (goto-char (or (org-find-entry-with-id (plist-get source :id)) (point-min)))))

(defun gnosis-library-ui-index-source ()
  "Index the pages of the source at point in the background, again if
it changed or failed; the list shows when it is searchable."
  (interactive nil gnosis-library-ui-mode)
  (let ((source (gnosis-library-ui--present (gnosis-library-ui--row-source))))
    (gnosis-library-index (plist-get source :id))
    (gnosis-library-ui--redraw)
    (message "Indexing %s" (gnosis-library-ui--name source))))

(defun gnosis-library-ui-add (file)
  "Add the document FILE to the library and index its pages.
A course the list is filtered to tags it.  Point lands on its row."
  (interactive (list (read-file-name "Add document: " nil nil t)) gnosis-library-ui-mode)
  (let* ((source (gnosis-library-add (expand-file-name file)
                                     (and gnosis-library-ui--tag (list :tags (list gnosis-library-ui--tag)))))
         (id (plist-get source :id)))
    (gnosis-library-index id)
    (when gnosis-library-ui--search (setq gnosis-library-ui--search nil))
    (gnosis-library-ui--redraw)
    (romacs-list-goto id)
    (message "Added %s; indexing its pages" (gnosis-library-ui--name source))))

(defun gnosis-library-ui-relocate (file)
  "Point the source at point to its document FILE, moved or renamed, and
index it again.  Its notes and citations keep their links."
  (interactive (list (let ((old (plist-get (gnosis-library-ui--row-source) :file)))
                       (read-file-name "Document now at: " (and old (file-name-directory old)) nil t)))
               gnosis-library-ui-mode)
  (let ((source (gnosis-library-relocate (gnosis-library-ui--row-id) (expand-file-name file))))
    (gnosis-library-index (plist-get source :id))
    (gnosis-library-ui--redraw)
    (message "%s now reads %s" (gnosis-library-ui--name source) (abbreviate-file-name file))))

(defun gnosis-library-ui--backlinks (key what show)
  "Show the source at point's backlinks under KEY through SHOW.
With none, say that no WHAT cites it."
  (let* ((source (gnosis-library-ui--row-source))
         (ids (plist-get (gnosis-library-backlinks (plist-get source :id)) key)))
    (if ids
        (funcall show ids)
      (message "No %s cites %s yet" what (gnosis-library-ui--name source)))))

(defun gnosis-library-ui-show-notes ()
  "Show the notes that link or cite the source at point."
  (interactive nil gnosis-library-ui-mode)
  (require 'gnosis-dashboard)
  (gnosis-library-ui--backlinks :nodes "note" #'gnosis-dashboard-output-nodes))

(defun gnosis-library-ui-show-themata ()
  "Show the themata that cite the source at point."
  (interactive nil gnosis-library-ui-mode)
  (require 'gnosis-dashboard)
  (gnosis-library-ui--backlinks :themata "thema" #'gnosis-dashboard-output-themata))

(defun gnosis-library-ui-filter-tag (tag)
  "Show only the sources tagged TAG, a course; empty shows every source."
  (interactive (list (completing-read "Course (empty for all): "
                                      (gnosis-library-ui--tags (gnosis-library-sources)) nil t))
               gnosis-library-ui-mode)
  (setq gnosis-library-ui--tag (and tag (not (string-empty-p tag)) tag)
        gnosis-library-ui--search nil)
  (gnosis-library-ui--redraw))

(defun gnosis-library-ui-filter ()
  "Narrow the sources to those whose title, author or tags contain the
text typed, as it is typed."
  (interactive nil gnosis-library-ui-mode)
  (when gnosis-library-ui--search (setq gnosis-library-ui--search nil))
  (romacs-list-read-filter gnosis-library-ui--filter
                           (lambda (text)
                             (setq gnosis-library-ui--filter (and text (not (string-empty-p text)) text))
                             (gnosis-library-ui--redraw))))

(keymap-popup-define gnosis-library-ui-mode-map
  "Gnosis Library"
  :description "Gnosis Library"
  :parent romacs-list-mode-map
  :group "Read"
  "RET" ("Open" gnosis-library-ui-open)
  "o" ("Open at page" gnosis-library-ui-open-page)
  "w" ("Copy citation" gnosis-library-ui-copy-citation)
  :group "Search"
  "s" ("Search library" gnosis-library-ui-search)
  "S" ("Search this source" gnosis-library-ui-search-source)
  "c" ("Course" gnosis-library-ui-filter-tag)
  "/" ("Filter" gnosis-library-ui-filter)
  :group "Organize"
  "a" ("Add document" gnosis-library-ui-add)
  "e" ("Source note" gnosis-library-ui-visit-note)
  "i" ("Index pages" gnosis-library-ui-index-source)
  "L" ("Relocate document" gnosis-library-ui-relocate)
  :group "Cited by"
  "b" ("Notes" gnosis-library-ui-show-notes)
  "t" ("Themata" gnosis-library-ui-show-themata)
  :group "View"
  "g" ("Refresh" revert-buffer)
  "q" ("Back or quit" gnosis-library-ui-back))

(defun gnosis-library-ui-menu ()
  "Show every command of the library."
  (interactive nil gnosis-library-ui-mode)
  (keymap-popup gnosis-library-ui-mode-map))

(keymap-set gnosis-library-ui-mode-map "?" #'gnosis-library-ui-menu)

(define-derived-mode gnosis-library-ui-mode romacs-list-mode "Library"
  "A student's library: documents, their index status and course tags,
and the pages a phrase search finds across them.
\\{gnosis-library-ui-mode-map}"
  :interactive nil
  (setq-local romacs-list-redraw-function #'gnosis-library-ui--redraw
              romacs-list-line-function #'gnosis-library-ui--line
              romacs-list-group-kind 'group
              romacs-list-empty-function #'gnosis-library-ui--empty
              romacs-list-hint-function #'gnosis-library-ui--hints
              romacs-list-live-function #'gnosis-library-ui--live-p
              romacs-list-level-variable 'gnosis-library-ui--search
              romacs-list-banner t
              header-line-format '((:eval (gnosis-library-ui--header)))))

;;;###autoload
(defun gnosis-library ()
  "Show the Gnosis library: add, organize, index and search documents."
  (interactive)
  (let ((buffer (get-buffer-create gnosis-library-ui-buffer-name)))
    (with-current-buffer buffer
      (unless (derived-mode-p 'gnosis-library-ui-mode) (gnosis-library-ui-mode))
      (gnosis-library-ui--redraw))
    (pop-to-buffer-same-window buffer)))

(provide 'gnosis-library-ui)
;;; gnosis-library-ui.el ends here
