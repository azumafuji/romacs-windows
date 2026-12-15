;;; romacs-agent-board-view.el --- Session sources, rows and board rendering  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Build the board from session summaries and history.  A filter reuses
;; the listing.  Row commands live in romacs-agent-board.el.

;;; Code:
(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent)
(require 'romacs-agent-summary)
(require 'romacs-agent-rows)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-ui)
(require 'romacs-agent-ui-marks)
(require 'romacs-agent-log-core)
(require 'romacs-key-hint)
(require 'romacs-truncate)
(require 'romacs-agent-history-read)
(require 'romacs-list)
(require 'romacs-popup)

;;; Faces and options

(defface romacs-agent-board-row '((t :inherit romacs-layer-selection :extend t))
  "The agent board's selected item across both of its lines."
  :group 'romacs-agent)

(defface romacs-agent-board-bar '((t :inherit (romacs-popup-key romacs-layer-selection)))
  "The accent bar along the left edge of the selected board item."
  :group 'romacs-agent)

(defface romacs-agent-board-header '((t :inherit romacs-popup-title))
  "The agent board's header title."
  :group 'romacs-agent)

(defface romacs-agent-board-project '((t :inherit romacs-popup-also :weight semi-bold))
  "The project name in a board item's subtitle."
  :group 'romacs-agent)

(defface romacs-agent-board-meta '((t :inherit romacs-agent-dim))
  "Secondary metadata (model, context) in a board item's subtitle."
  :group 'romacs-agent)

(defface romacs-agent-board-settled '((t :inherit romacs-popup-also))
  "A settled or idle thread's title, quieter than active items yet legible."
  :group 'romacs-agent)

(defface romacs-agent-board-filter '((t :inherit romacs-popup-key))
  "Active filter terms shown in the board's header."
  :group 'romacs-agent)

(defconst romacs-agent-board--name "*romacs-agents*")

(defcustom romacs-agent-board-window-limit 64
  "Unloaded root sessions read on initial unfiltered board paint.
Set nil to read every session on disk at open."
  :type '(choice (const :tag "Read all" nil) integer)
  :group 'romacs-agent)

(defcustom romacs-agent-board-display 'drawer
  "How `romacs-agents' presents the board on graphic displays.
`drawer' floats it as a glass side drawer over the frame; `window' shows
it in the selected window.  A matching `display-buffer-alist' entry
always takes precedence."
  :type '(choice (const :tag "Floating side drawer" drawer)
                 (const :tag "Regular window" window))
  :group 'romacs-agent)

(defcustom romacs-agent-board-drawer-side 'left
  "Which side of the frame the floating board drawer docks to."
  :type '(choice (const left) (const right))
  :group 'romacs-agent)

(defcustom romacs-agent-board-drawer-width 56
  "Width of the floating board drawer: columns (integer) or frame fraction."
  :type '(choice integer float)
  :group 'romacs-agent)

(defcustom romacs-agent-board-history-limit 20
  "Transcripts shown in the Settled view before `h' expands all of them."
  :type 'natnum
  :group 'romacs-agent)

;;; The view: what the user chose, kept in the board's buffer

(defvar-local romacs-agent-board--settled nil "Non-nil: the Settled view shows.")
(defvar-local romacs-agent-board--words nil "Filter terms every thread shown matches, or nil.")
(defvar-local romacs-agent-board--all-history nil "Every transcript shows in Settled, not only the newest slice.")
(defvar-local romacs-agent-board--window-size nil "Current unloaded root window size, growing as the user scrolls.")
(defvar-local romacs-agent-board--more-sessions 0 "Unscanned older sessions beyond the current board window.")
(defvar-local romacs-agent-board--finished-count 0 "Number of finished threads on the drawn board.")
(defconst romacs-agent-board--context-threshold 60
  "Minimum context fill percentage shown in a board item's subtitle.")

(defvar-local romacs-agent-board--drawn-source nil
  "The source whose sessions the board shows, drawn whole; `drawing' mid-draw.")

(defvar-local romacs-agent-board--footer-cache nil
  "Cached (KEY . STRING) for the footer, cleared whenever the rows change.")

(defun romacs-agent-board--view ()
  "The board's view, from its buffer's choices, for `romacs-agent-board-rows'."
  (list :settled romacs-agent-board--settled
        :words romacs-agent-board--words
        :all-history romacs-agent-board--all-history))

;;; Session sources

(defvar romacs-agent-board-source romacs-agent-log-local
  "Whose sessions the board shows and opens: this editor's or a remote's.")

(cl-defgeneric romacs-agent-board-source-live (source id)
  "SOURCE's session ID to act on, as it is now, or nil when it is gone.")

(cl-defmethod romacs-agent-board-source-live ((_source romacs-agent-log-local-source) id)
  "Session ID, loaded first when it is not."
  (romacs-agent-get id))

(cl-defgeneric romacs-agent-board-source-machine (_source)
  "The name of the machine SOURCE's sessions run on, nil for this one's."
  nil)

(cl-defgeneric romacs-agent-board-source-history (_source)
  "The harness transcripts the board lists with SOURCE's sessions, newest first."
  nil)

(cl-defmethod romacs-agent-board-source-history ((_source romacs-agent-log-local-source))
  (when romacs-agent-board--settled
    (romacs-agent-history-items
     (unless (eq romacs-agent-summary--unloaded-rows :unbound)
       romacs-agent-summary--unloaded-rows))))

;;; Rows

(defun romacs-agent-board--children-of (summaries)
  "Map each parent id in SUMMARIES to its direct child summaries."
  (let ((children (make-hash-table :test #'equal)))
    (dolist (summary (reverse summaries))
      (when-let* ((parent (romacs-agent-summary-parent summary)))
        (push summary (gethash parent children))))
    children))

(defun romacs-agent-board--short-project (dir &optional disambiguate)
  "Short label for abbreviated project directory DIR.
When DISAMBIGUATE is non-nil, prepend its parent directory name."
  (let ((base (file-name-nondirectory dir)))
    (cond ((string-empty-p base) dir)
          ((not disambiguate) base)
          (t (let* ((parent (file-name-directory dir))
                    (up (and parent (file-name-nondirectory (directory-file-name parent)))))
               (if (and up (not (string-empty-p up))) (concat up "/" base) base))))))

(defun romacs-agent-board--project-labels (cwds)
  "Map directories in CWDS to short labels, qualifying shared basenames."
  (let ((counts (make-hash-table :test #'equal))
        (labels (make-hash-table :test #'equal)))
    (dolist (cwd cwds)
      (unless (gethash cwd labels)
        (let ((base (romacs-agent-board--short-project cwd)))
          (puthash cwd base labels)
          (cl-incf (gethash base counts 0)))))
    (maphash (lambda (cwd base)
               (when (> (gethash base counts) 1)
                 (puthash cwd (romacs-agent-board--short-project cwd t) labels)))
             labels)
    labels))

(defun romacs-agent-board--text (summary)
  "What a filter's words match in SUMMARY: title, project, provider, model."
  (downcase (string-join (delq nil (list (romacs-agent-summary-title summary)
                                         (romacs-agent-summary-cwd summary)
                                         (romacs-agent-summary-provider summary)
                                         (romacs-agent-summary-model summary)))
                         " ")))

(defun romacs-agent-board--text-matches-p (text words &optional parent)
  "Whether lower-case TEXT and PARENT match all filter terms in WORDS."
  (cl-every (lambda (word)
              (if (string-prefix-p "parent:" word)
                  (equal parent (substring word (length "parent:")))
                (string-search (downcase word) text)))
            words))

(defun romacs-agent-board--matches-p (summary words)
  "Whether SUMMARY matches all filter terms in WORDS."
  (or (null words)
      (romacs-agent-board--text-matches-p (romacs-agent-board--text summary) words
                                          (romacs-agent-summary-parent summary))))

(defun romacs-agent-board--sorted (summaries keys)
  "SUMMARIES by rank of their KEYS (a table), then the newest first."
  (sort (copy-sequence summaries)
        (lambda (a b)
          (let ((x (romacs-agent-ui--rank (gethash a keys)))
                (y (romacs-agent-ui--rank (gethash b keys))))
            (if (= x y)
                (> (or (romacs-agent-summary-last-time a) 0) (or (romacs-agent-summary-last-time b) 0))
              (< x y))))))

(defun romacs-agent-board--parent-filter-p (words)
  "Whether filter WORDS include an explicit `parent:ID' drill-down."
  (and (cl-some (lambda (word) (string-prefix-p "parent:" word)) words) t))

(defun romacs-agent-board--child-keys (session children keys)
  "Unsettled state keys of SESSION's direct delegated children."
  (if-let* ((direct (gethash (romacs-agent-summary-id session) children)))
      (cl-loop for child in direct
               for key = (gethash child keys)
               unless (eq key 'settled)
               collect key)
    (cl-loop for row in (romacs-agent-summary-children-rows session)
             for key = (plist-get row :key)
             when (and (plist-get row :id) (not (eq key 'settled)))
             collect key)))

(defun romacs-agent-board--thread-row (session children keys labels)
  "Flat board row plist for SESSION using CHILDREN, KEYS, and project LABELS."
  (let ((cwd (romacs-agent-summary--project-directory (romacs-agent-summary-cwd session))))
    (list :kind 'thread :id (romacs-agent-summary-id session) :summary session
          :key (gethash session keys) :cwd cwd
          :project (or (gethash cwd labels) (romacs-agent-board--short-project cwd))
          :children (romacs-agent-board--child-keys session children keys))))

(defun romacs-agent-board--history-text (item cwd)
  "Lower-case searchable text for transcript ITEM in project CWD."
  (downcase (string-join (delq nil (list (plist-get item :title) cwd
                                         (when-let* ((h (plist-get item :harness))) (format "%s" h))))
                         " ")))

(defun romacs-agent-board--history-rows (history view labels)
  "Flat transcript rows from newest-first HISTORY for VIEW using LABELS."
  (let* ((words (plist-get view :words))
         (items (seq-filter (lambda (item)
                              (or (null words)
                                  (romacs-agent-board--text-matches-p
                                   (romacs-agent-board--history-text item (romacs-agent-summary--project-directory (plist-get item :cwd)))
                                   words)))
                            history))
         (limit (if (and (boundp 'romacs-agent-history-per-project)
                         (< romacs-agent-history-per-project romacs-agent-board-history-limit)
                         (not (eql romacs-agent-history-per-project 3)))
                    romacs-agent-history-per-project
                  romacs-agent-board-history-limit))
         (shown (if (plist-get view :all-history) items (seq-take items limit))))
    (append (mapcar (lambda (item)
                      (let ((cwd (romacs-agent-summary--project-directory (plist-get item :cwd))))
                        (list :kind 'history :id (plist-get item :path) :item item
                              :cwd cwd :project (or (gethash cwd labels) (romacs-agent-board--short-project cwd)))))
                    shown)
            (and (> (length items) (length shown))
                 (list (list :kind 'more :id 'more :count (- (length items) (length shown))))))))

(defun romacs-agent-board--prepare (sessions history)
  "Index SESSIONS, sort roots across all projects, and compute project labels."
  (let ((children (romacs-agent-board--children-of sessions))
        (keys (make-hash-table :test #'eq))
        cwds)
    (dolist (session sessions)
      (puthash session (romacs-agent-summary-state-key session) keys)
      (push (romacs-agent-summary--project-directory (romacs-agent-summary-cwd session)) cwds))
    (dolist (item history)
      (push (romacs-agent-summary--project-directory (plist-get item :cwd)) cwds))
    (let* ((sorted (romacs-agent-board--sorted sessions keys))
           (roots (seq-filter (lambda (session) (null (romacs-agent-summary-parent session))) sorted)))
      (list sorted children keys roots history (romacs-agent-board--project-labels cwds)))))

(defun romacs-agent-board--listing-rows (listing view)
  "Project a prepared LISTING into flat rows for VIEW."
  (pcase-let* ((`(,sessions ,children ,keys ,roots ,history ,labels) listing)
               (words (plist-get view :words))
               (settled-view (and (plist-get view :settled) t))
               (pool (if (romacs-agent-board--parent-filter-p words) sessions roots))
               (threads (cl-loop for session in pool
                                 when (and (eq (eq (gethash session keys) 'settled) settled-view)
                                           (romacs-agent-board--matches-p session words))
                                 collect (romacs-agent-board--thread-row session children keys labels))))
    (append threads
            (when settled-view
              (or (romacs-agent-board--history-rows history view labels)
                  (and (plist-get view :reading)
                       (list (list :kind 'reading :id 'reading))))))))

(defun romacs-agent-board-rows (sessions history view)
  "The board's flat rows for SESSIONS and HISTORY in VIEW.
Active view lists unsettled root sessions across projects ordered by
urgency then recency; Settled view lists settled root sessions followed
by harness transcripts.  An explicit `parent:ID' filter term in VIEW's
:words lists that parent's delegated children flat.
Each row is a plist of :kind (`thread', `history', `more', or `reading'),
:id, and for threads/history :project and :cwd."
  (romacs-agent-board--listing-rows (romacs-agent-board--prepare sessions history) view))

;;; Cells and subtitles

(defun romacs-agent-board-state (row)
  "ROW's state: its 1-cell HUD mark when glyphs are on, else its word."
  (when-let* ((key (plist-get row :key)))
    (let* ((state (romacs-agent-ui--state-of key (romacs-agent-summary-watch-unit (plist-get row :summary))))
           (word (nth 2 state)))
      (if romacs-agent-glyphs
          (let ((mark (if (eq key 'settled)
                          (propertize (romacs-agent-glyph 'board-settled) 'face 'romacs-agent-dim)
                        (romacs-agent-ui--mark (romacs-agent-ui--chip-kind key)))))
            (if word (propertize mark 'help-echo word) mark))
        (romacs-agent-ui--label state)))))

(defun romacs-agent-board-state-width ()
  "The state column's width: 1 cell with monochrome glyphs, else up to 9."
  (if romacs-agent-glyphs
      1
    (min 9 (apply #'max 1 (mapcar (lambda (state) (string-width (or (romacs-agent-ui--label state) "")))
                                  romacs-agent-ui--states)))))

(defun romacs-agent-board-title (row)
  "ROW's title: bold unread, crisp active, softer when idle or settled."
  (let* ((summary (plist-get row :summary))
         (key (plist-get row :key))
         (text (or (romacs-agent-summary-title summary) "")))
    (propertize text
                'help-echo text
                'face (cond ((eq key 'settled) 'romacs-agent-board-settled)
                            ((romacs-agent--unseen-p (romacs-agent-summary-seen-seq summary)
                                                     (romacs-agent-summary-done-seq summary))
                             'romacs-agent-unread)
                            ((memq key '(idle ended detached)) 'romacs-agent-board-settled)
                            (t 'default)))))

(defun romacs-agent-board--status-word (row)
  "Short semantic status cue for ROW when glyph mode hides the state word."
  (when romacs-agent-glyphs
    (pcase (plist-get row :key)
      ('approval (propertize "approval" 'face 'romacs-agent-approval))
      ('question (propertize "question" 'face 'romacs-agent-approval))
      ('failed (propertize "failed" 'face 'romacs-agent-error))
      ('watching (let* ((unit (romacs-agent-summary-watch-unit (plist-get row :summary)))
                        (label (and unit (nth 2 (romacs-agent-ui--state-of 'watching unit)))))
                   (propertize (or label "watching") 'face 'romacs-agent-running)))
      ('working (propertize "working" 'face 'romacs-agent-running)))))

(defun romacs-agent-board-doing (row)
  "ROW's worker rollup, active tool, or concise status cue."
  (let ((children (plist-get row :children)))
    (or (and children
             (if romacs-agent-glyphs
                 (romacs-agent-ui--kind-counts children)
               (romacs-agent-ui--rollup children)))
        (and (eq (plist-get row :key) 'working)
             (when-let* ((tool (romacs-agent-summary-active-tool (plist-get row :summary))))
               (propertize (romacs-agent-rows-name tool) 'face 'romacs-agent-running)))
        (and children romacs-agent-glyphs
             (let ((n (length children)))
               (propertize (format "%s %d" (romacs-agent-glyph 'delegate) n)
                           'face 'romacs-agent-board-meta
                           'help-echo (format "%d delegated thread%s" n (if (= n 1) "" "s")))))
        (romacs-agent-board--status-word row))))

(defun romacs-agent-board-context (row)
  "How full ROW's context is when it meets the display threshold.
Returns nil below `romacs-agent-board--context-threshold' percent."
  (when-let* ((summary (plist-get row :summary))
              (used (romacs-agent-summary-context-used summary))
              (window (romacs-agent-summary-context-window summary))
              ((and (numberp used) (numberp window) (> window 0)))
              (pct (round (* 100.0 (/ used (float window)))))
              ((>= pct romacs-agent-board--context-threshold)))
    (propertize (format "%d%%" pct)
                'face (if (>= pct 85) 'warning 'romacs-agent-board-meta))))

(defun romacs-agent-board-instance (row)
  "ROW's harness and model; its account on hover."
  (let* ((summary (plist-get row :summary))
         (harness (romacs-agent-summary-harness summary))
         (model (or (romacs-agent-summary-model summary)
                    (romacs-agent-summary-selected-model summary)))
         (short (if (and model harness) (string-remove-prefix (concat (symbol-name harness) "-") model) model))
         (icon (and romacs-agent-glyphs (fboundp 'romacs-agent-ui--harness-icon)
                    (romacs-agent-ui--harness-icon harness)))
         (text (if icon
                   (concat icon (if (and short (not (string-empty-p short))) (concat " " short) ""))
                 (romacs-agent-ui--instance (and harness (symbol-name harness)) harness model nil))))
    (propertize text 'face 'romacs-agent-board-meta
                'help-echo (format "account %s" (romacs-agent-summary-provider summary)))))

(defun romacs-agent-board--span (seconds)
  "SECONDS, compactly."
  (cond ((< seconds 60) (format "%ds" seconds))
        ((< seconds 3600) (format "%dm" (/ seconds 60)))
        (t (format "%dh" (/ seconds 3600)))))

(defun romacs-agent-board-time (row)
  "How long ROW's turn has run, else how long ago it last did something."
  (let* ((summary (plist-get row :summary)) (start (romacs-agent-summary-turn-start summary)))
    (propertize (if (and (eq (plist-get row :key) 'working) (numberp start))
                    (romacs-agent-board--span (floor (- (float-time) start)))
                  (romacs-agent-ui--ago (romacs-agent-summary-last-time summary)))
                'face 'romacs-popup-also)))

(defun romacs-agent-board--right-cell (text width)
  "Right-align TEXT inside WIDTH columns."
  (let* ((text (or text ""))
         (cut (if (<= (string-width text) width) text (romacs-truncate text width)))
         (pad (max 0 (- width (string-width cut)))))
    (concat (make-string pad ?\s) cut)))

(defun romacs-agent-board--time-cell (row)
  "Right-aligned 4-column time cell for ROW."
  (romacs-agent-board--right-cell (romacs-agent-board-time row) 4))

(defun romacs-agent-board--subtitle-text (row)
  "Second-line subtitle for thread ROW: project, activity/rollup, model, context."
  (let* ((sep (propertize " · " 'face 'romacs-agent-board-meta))
         (project (when-let* ((name (plist-get row :project)))
                    (propertize name 'face 'romacs-agent-board-project
                                'help-echo (plist-get row :cwd))))
         (parts (delq nil (list project
                                (romacs-agent-board-doing row)
                                (let ((inst (romacs-agent-board-instance row)))
                                  (and (not (string-empty-p inst)) inst))
                                (romacs-agent-board-context row)))))
    (mapconcat #'identity parts sep)))

;;; Lines (2-line todo cards)

(defun romacs-agent-board--align-pad (text col &optional align-col)
  "Pad TEXT to width COL, snapping visually to ALIGN-COL (default COL)."
  (let ((n (max 1 (- col (string-width text)))))
    (concat text (propertize (make-string n ?\s) 'display `(space :align-to ,(or align-col col))))))

(defun romacs-agent-board--align-right (left right width &optional right-margin)
  "Place RIGHT flush against WIDTH's right edge (less RIGHT-MARGIN) after LEFT."
  (let* ((margin (or right-margin 1))
         (rw (string-width right))
         (extra (ceiling (* 0.65 (cl-count-if (lambda (c) (>= c #x2500)) right))))
         (target (+ rw extra margin))
         (gap (max 1 (- width (string-width left) target))))
    (concat left
            (propertize (make-string gap ?\s) 'display `(space :align-to (- right ,target)))
            right)))

(defun romacs-agent-board--state-cell (row width)
  "State mark for ROW padded to WIDTH columns."
  (romacs-list-cell (romacs-agent-board-state row) width))

(defun romacs-agent-board--live-cell (fn row width live)
  "Format FN on ROW to WIDTH, marking it live when LIVE is non-nil."
  (let ((cell (romacs-list-cell (funcall fn row) width)))
    (if live (propertize cell 'romacs-list-live (list fn width)) cell)))

(defun romacs-agent-board--thread-glyph-line (row width)
  "Thread ROW with 1-cell HUD mark, crisp title, and subtitle, WIDTH cols wide."
  (let* ((gutter (if romacs-list-selection-bar 1 0))
         (live (eq (plist-get row :key) 'working))
         (title-col 2)
         (time-w 4)
         (head (romacs-agent-board--align-pad (or (romacs-agent-board-state row) "")
                                              title-col (+ gutter title-col)))
         (title (romacs-truncate (romacs-agent-board-title row) (max 8 (- width title-col time-w 2))))
         (time (romacs-agent-board--live-cell #'romacs-agent-board--time-cell row time-w live))
         (line1 (romacs-agent-board--align-right (concat head title) time width 1))
         (lead2 (romacs-agent-board--align-pad "" title-col (+ gutter title-col)))
         (sub-w (max 8 (- width title-col 2)))
         (sub (if live
                  (romacs-agent-board--live-cell #'romacs-agent-board--subtitle-text row sub-w t)
                (romacs-truncate (romacs-agent-board--subtitle-text row) sub-w))))
    (concat line1 "\n" lead2 sub)))

(defun romacs-agent-board--thread-plain-line (row width)
  "Thread ROW rendered as plain text when `romacs-agent-glyphs' is nil."
  (let* ((lead (if romacs-list-selection-bar "" " "))
         (state-w (romacs-agent-board-state-width))
         (head (concat lead (romacs-agent-board--state-cell row state-w) " "))
         (live (eq (plist-get row :key) 'working))
         (time-w 4)
         (title-w (max 8 (- width (string-width head) 1 time-w)))
         (time (romacs-agent-board--live-cell #'romacs-agent-board--time-cell row time-w live))
         (line1 (concat head (romacs-list-cell (romacs-agent-board-title row) title-w) " " time))
         (sub-lead (concat lead "  "))
         (sub-w (max 8 (- width (string-width sub-lead))))
         (sub (romacs-agent-board--live-cell #'romacs-agent-board--subtitle-text row sub-w live)))
    (concat (if (<= (string-width line1) width) line1 (romacs-truncate line1 width))
            "\n" sub-lead sub)))

(defun romacs-agent-board--thread-line (row width)
  "Thread ROW rendered as two lines WIDTH columns wide."
  (if romacs-agent-glyphs
      (romacs-agent-board--thread-glyph-line row width)
    (romacs-agent-board--thread-plain-line row width)))

(defun romacs-agent-board--history-line (row width)
  "Transcript ROW rendered as two lines WIDTH columns wide."
  (let* ((gutter (if romacs-list-selection-bar 1 0))
         (item (plist-get row :item))
         (glyph (propertize (romacs-agent-glyph 'board-history) 'face 'romacs-agent-dim))
         (title-col (if romacs-agent-glyphs 2 (+ (if romacs-list-selection-bar 0 1) (romacs-agent-board-state-width) 1)))
         (head (if romacs-agent-glyphs
                   (romacs-agent-board--align-pad glyph title-col (+ gutter title-col))
                 (concat (if romacs-list-selection-bar "" " ")
                         (romacs-list-cell glyph (romacs-agent-board-state-width)) " ")))
         (raw-title (or (plist-get item :title) ""))
         (title (propertize (romacs-truncate raw-title (max 8 (- width title-col 6)))
                            'face 'romacs-agent-board-settled 'help-echo raw-title))
         (age (romacs-agent-board--right-cell
               (propertize (romacs-agent-ui--ago (plist-get item :mtime)) 'face 'romacs-popup-also) 4))
         (line1 (romacs-agent-board--align-right (concat head title) age width 1))
         (sub-lead (if romacs-agent-glyphs
                       (romacs-agent-board--align-pad "" title-col (+ gutter title-col))
                     (concat (if romacs-list-selection-bar "" " ") "  ")))
         (harness (when-let* ((h (plist-get item :harness))) (propertize (format "%s" h) 'face 'romacs-agent-board-meta)))
         (project (when-let* ((p (plist-get row :project)))
                    (propertize p 'face 'romacs-agent-board-project 'help-echo (plist-get row :cwd))))
         (sub (mapconcat #'identity (delq nil (list project harness)) (propertize " · " 'face 'romacs-agent-board-meta))))
    (concat line1 "\n" sub-lead (romacs-truncate sub (max 8 (- width (string-width sub-lead) 2))))))

(defun romacs-agent-board--line (row width)
  "ROW as one or two lines WIDTH columns wide."
  (pcase (plist-get row :kind)
    ('thread (romacs-agent-board--thread-line row width))
    ('history (romacs-agent-board--history-line row width))
    ('more (romacs-key-hint
            (format "  %s %d more  (\\[romacs-agent-board-history] shows all)"
                    (romacs-agent-glyph 'board-history) (plist-get row :count))
            'romacs-popup-also))
    ('reading (propertize
               (romacs-truncate (concat "  " (romacs-agent-glyph 'board-history) " Reading harness transcripts...")
                                (max 1 width))
               'face 'romacs-agent-dim))))

(defun romacs-agent-board--finished-p (row)
  "Whether ROW shows a thread with nothing going on that can be settled."
  (and (eq (plist-get row :kind) 'thread)
       (let ((key (plist-get row :key)))
         (not (or (eq key 'settled) (memq key romacs-agent-ui--live-keys))))))

(defun romacs-agent-board--keys-of (rows)
  "The states of every thread ROWS show."
  (delq nil (mapcar (lambda (row) (and (eq (plist-get row :kind) 'thread) (plist-get row :key))) rows)))

(defun romacs-agent-board--live-p (rows)
  "Whether one of the threads ROWS show works: the banner moves."
  (and (seq-intersection (romacs-agent-board--keys-of rows) romacs-agent-ui--live-keys) t))

;;; Header

(defun romacs-agent-board--header (width rows)
  "Show title, filter and counts for ROWS on one line WIDTH columns wide."
  (let* ((machine (and (not (eq romacs-agent-board--drawn-source 'drawing))
                       (romacs-agent-board-source-machine (or romacs-agent-board--drawn-source romacs-agent-board-source))))
         (raw-title (concat " " (propertize (if romacs-agent-board--settled "Settled" "Agents")
                                            'face 'romacs-agent-board-header)
                            (if machine (propertize (concat " · " machine) 'face 'romacs-popup-also) "")
                            (if romacs-agent-board--words
                                (concat "  " (propertize (concat "/ " (string-join romacs-agent-board--words " "))
                                                         'face 'romacs-agent-board-filter))
                              "")))
         (count (cl-count-if (lambda (r) (memq (plist-get r :kind) '(thread history))) rows))
         (rollup (unless romacs-agent-board--settled
                   (let ((keys (romacs-agent-board--keys-of rows)))
                     (if romacs-agent-glyphs
                         (romacs-agent-ui--kind-counts keys)
                       (romacs-agent-ui--rollup keys)))))
         (summary (propertize (number-to-string count) 'face 'romacs-popup-also))
         (right (concat (if rollup (concat rollup (propertize " · " 'face 'romacs-agent-dim)) "") summary))
         (title (romacs-truncate raw-title (max 8 (- width (string-width right) 3)))))
    (romacs-agent-board--align-right title right width 1)))

;;; Drawing

(defun romacs-agent-board--empty ()
  "What the board says with no row: a calm line in the text's own colour,
then a quiet one; the footer names the commands."
  (concat (propertize (if romacs-agent-board--settled "Nothing is settled" "All settled") 'face 'bold) "\n"
          (propertize (if romacs-agent-board--settled "No settled sessions" "No active sessions") 'face 'romacs-agent-dim)))

(defvar-local romacs-agent-board--listing nil
  "The board's prepared listing as (SOURCE LOADED-LIMIT . DATA).")

(defun romacs-agent-board--full-needed-p (source)
  "Whether the current board view requires reading every session on disk."
  (or romacs-agent-board--words
      romacs-agent-board--settled
      (null romacs-agent-board-window-limit)
      (not (romacs-agent-log-local-source-p source))))

(defun romacs-agent-board--listing (source)
  "Return the current listing from SOURCE, reading it once after a change.
Unfiltered opens read `romacs-agent-board--window-size' (default
`romacs-agent-board-window-limit') rows; filtering or Settled upgrades to full."
  (let* ((full (romacs-agent-board--full-needed-p source))
         (target (unless full (or romacs-agent-board--window-size romacs-agent-board-window-limit)))
         (cached romacs-agent-board--listing)
         (loaded (and cached (cadr cached)))
         (usable (and cached (eq (car cached) source)
                      (or (null loaded) (and (not full) (integerp loaded) (<= target loaded))))))
    (unless usable
      (let* ((romacs-agent-summary--window-more 0)
             (romacs-agent-summary--unloaded-rows nil)
             (summaries (if target
                            (romacs-agent-summary nil source target)
                          (romacs-agent-summary nil source)))
             (more (if target romacs-agent-summary--window-more 0))
             (prepared (romacs-agent-board--prepare summaries (romacs-agent-board-source-history source))))
        (setq romacs-agent-board--more-sessions more
              romacs-agent-board--listing (cl-list* source (and (> more 0) target) prepared))))
    (cddr romacs-agent-board--listing)))

(defun romacs-agent-board--render (buffer &optional columns)
  "Draw BUFFER's board COLUMNS wide, by default as wide as its windows."
  (with-current-buffer buffer
    (let* ((source romacs-agent-board-source)
           (rows (romacs-agent-board--listing-rows (romacs-agent-board--listing source)
                                                   (romacs-agent-board--view)))
           (width (or columns (romacs-list-columns buffer))))
      (setq romacs-agent-board--drawn-source 'drawing
            romacs-agent-board--finished-count
            (if romacs-agent-board--settled 0 (cl-count-if #'romacs-agent-board--finished-p rows))
            romacs-list-banner (not romacs-agent-board--settled)
            romacs-agent-board--footer-cache nil)
      (romacs-list-render buffer rows width)
      (setq romacs-agent-board--drawn-source source
            header-line-format (romacs-agent-board--header width rows))
      (force-mode-line-update))))

(defun romacs-agent-board--fresh (row)
  "ROW of its session's summary read again, for its live cells."
  (let ((summary (or (romacs-agent-summary-kept (plist-get row :id))
                     (romacs-agent-summary (plist-get row :id) romacs-agent-board-source))))
    (if (or (null summary) (eq summary (plist-get row :summary))) row
      (plist-put (copy-sequence row) :summary summary))))

(defun romacs-agent-board--shown ()
  "The board's buffer, while it shows."
  (when-let* ((buffer (get-buffer romacs-agent-board--name))
              ((romacs-list-windows buffer)))
    buffer))

(defun romacs-agent-board--refresh ()
  "Invalidate the listing and draw it again while the board shows."
  (let ((shown (romacs-agent-board--shown)))
    (when-let* ((buffer (or shown (get-buffer romacs-agent-board--name))))
      (with-current-buffer buffer (setq romacs-agent-board--listing nil))
      (when shown (romacs-agent-board--render buffer)))))

(defun romacs-agent-board--local-refresh ()
  "Refresh the board when its listing is this editor's own."
  (when (romacs-agent-log-local-source-p romacs-agent-board-source)
    (romacs-agent-board--refresh)))

(defun romacs-agent-board--listing-event (_session event)
  "Invalidate the local listing when EVENT can move its filter inputs."
  (when-let* (((memq (plist-get event :type) '(changed selection cwd title)))
              ((romacs-agent-log-local-source-p romacs-agent-board-source))
              (buffer (get-buffer romacs-agent-board--name)))
    (with-current-buffer buffer (setq romacs-agent-board--listing nil))))

(add-hook 'romacs-agent-event-functions #'romacs-agent-board--listing-event)
(add-hook 'romacs-agent-ui-changed-hook #'romacs-agent-board--local-refresh)

(defun romacs-agent-board--redraw (&optional listing-changed)
  "Draw the board, re-reading the listing when LISTING-CHANGED is non-nil."
  (when listing-changed (setq romacs-agent-board--listing nil))
  (romacs-agent-board--render (current-buffer)))

(provide 'romacs-agent-board-view)
;;; romacs-agent-board-view.el ends here
