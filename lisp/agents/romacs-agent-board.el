;;; romacs-agent-board.el --- Agent threads as a flat todo drawer  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A drawer of unsettled root sessions across projects, ordered by urgency
;; and recency. Delegated children stay in their parent chat and can be
;; reached via a `parent:ID' filter. Settling moves a thread to the Settled
;; view and records it for undo. Harness transcripts count as settled.
;; On graphic displays the default drawer floats over the left edge of the
;; frame; opening a thread uses the underlying window.

;;; Code:
(require 'cl-lib)
(require 'keymap-popup)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent)
(require 'romacs-agent-board-view)
(require 'romacs-agent-history)
(require 'romacs-agent-log)
(require 'romacs-agent-summary)
(require 'romacs-agent-ui)
(require 'romacs-key-hint)
(require 'romacs-list)
(require 'romacs-popup)

(declare-function romacs-mode-menu-register "romacs-mode-menu" (mode target))

;;; Commands

(defvar-local romacs-agent-board--settled-undo nil "Stack of recently settled session ID lists for undo.")

(defun romacs-agent-board--acting ()
  "Refuse unless this editor acts on the sessions the board shows, drawn whole."
  (unless (and (not (eq romacs-agent-board--drawn-source 'drawing))
               (romacs-agent-log-source-commands-p (or romacs-agent-board--drawn-source romacs-agent-board-source)))
    (user-error "These sessions are another machine's: shown, not acted on from here")))

(defun romacs-agent-board--session ()
  "The session on this item, to act on."
  (romacs-agent-board--acting)
  (romacs-agent-board--live (or (plist-get (romacs-list-row) :summary) (user-error "No thread on this line"))))

(defconst romacs-agent-board--here '(display-buffer-same-window)
  "Where what the board opens shows: in its window (or the user's, from a drawer).")

(defun romacs-agent-board--show-chat (session)
  "Show SESSION's chat."
  (romacs-agent-show session romacs-agent-board--here romacs-agent-board-source))

(defun romacs-agent-board--open-row (row)
  "Open ROW, a thread, transcript, or \"more\" row."
  (pcase (plist-get row :kind)
    ('thread (romacs-agent-board--show-chat (romacs-agent-board--live (plist-get row :summary))))
    ('history (romacs-agent-history-open (plist-get row :item) romacs-agent-board--here))
    ('more (romacs-agent-board-history))))

(defun romacs-agent-board-open ()
  "Open the thread on this item, the transcript read-only, or expand
all transcripts."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-board--open-row (or (romacs-list-row) (user-error "Nothing on this line"))))

(defun romacs-agent-board-mouse-open (event)
  "Select and open the board item clicked by mouse EVENT."
  (interactive "e" romacs-agent-board-mode)
  (when-let* ((pos (posn-point (event-start event))))
    (goto-char pos)
    (when-let* ((bounds (romacs-list-row-bounds)))
      (goto-char (car bounds))
      (romacs-list-highlight)
      (romacs-agent-board-open))))

(defun romacs-agent-board-scroll-up ()
  "Scroll the board forward by a few lines."
  (interactive nil romacs-agent-board-mode)
  (ignore-errors (scroll-up 4)))

(defun romacs-agent-board-scroll-down ()
  "Scroll the board backward by a few lines."
  (interactive nil romacs-agent-board-mode)
  (ignore-errors (scroll-down 4)))

(defun romacs-agent-board--live (summary)
  "The session of SUMMARY as it is now, unless gone: then redraw the board."
  (or (romacs-agent-board-source-live romacs-agent-board-source (romacs-agent-summary-id summary))
      (progn (romacs-agent-board--redraw t)
             (user-error "That thread is gone: the board is drawn again"))))

(defun romacs-agent-board-approve ()
  "Allow the tool call this thread waits on; a question opens its chat."
  (interactive nil romacs-agent-board-mode)
  (let* ((session (romacs-agent-board--session))
         (asks (romacs-agent-asks session))
         (tool (car (seq-difference asks (romacs-agent-questions session)))))
    (cond (tool (romacs-agent-respond session tool t nil 'user))
          (asks (romacs-agent-board--show-chat session))
          (t (user-error "%s waits on no approval" (romacs-agent-title session))))))

(defun romacs-agent-board-interrupt ()
  "Interrupt this thread's turn."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-interrupt (romacs-agent-board--session)))

(defun romacs-agent-board-stop ()
  "Stop this thread's harness."
  (interactive nil romacs-agent-board-mode)
  (let ((session (romacs-agent-board--session)))
    (when (yes-or-no-p (format "Stop %s? " (romacs-agent-title session)))
      (romacs-agent-stop session))))

(defun romacs-agent-board-resume ()
  "Resume this thread, or go on with this transcript as a thread."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-board--acting)
  (let ((row (romacs-list-row)))
    (if (eq (plist-get row :kind) 'history)
        (romacs-agent-history-resume (plist-get row :item) romacs-agent-board--here)
      (romacs-agent-resume (romacs-agent-board--session)))))

(defun romacs-agent-board--live-workers-p (summary)
  "Whether SUMMARY has any delegated worker still live."
  (cl-some (lambda (child)
             (and (plist-get child :id)
                  (memq (plist-get child :key) romacs-agent-ui--live-keys)))
           (romacs-agent-summary-children-rows summary)))

(defun romacs-agent-board-settle ()
  "Hide this thread in Settled or restore it.  Keep unfinished drafts open."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-board--acting)
  (let* ((row (romacs-list-row))
         (summary (or (plist-get row :summary) (user-error "No thread on this line")))
         (id (romacs-agent-summary-id summary))
         (was-settled (eq (plist-get row :key) 'settled)))
    (unless (romacs-agent-log-settle-recorded id was-settled) (user-error "That thread is gone"))
    (unless was-settled
      (push (list id) romacs-agent-board--settled-undo))
    (romacs-agent-board--redraw t)
    (unless was-settled
      (if (romacs-agent-board--live-workers-p summary)
          (message "Delegated tasks are still at work. Their results will wait until you bring this thread back.")
        (message "%s" (romacs-key-hint "Settled (\\[romacs-agent-board-undo-settle] to undo)"))))))

(defun romacs-agent-board-undo-settle ()
  "Restore the most recently settled thread or batch on this board."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-board--acting)
  (unless romacs-agent-board--settled-undo
    (user-error "Nothing to undo"))
  (let* ((ids (pop romacs-agent-board--settled-undo))
         (restored (cl-remove-if-not (lambda (id) (romacs-agent-settle-recorded id t)) ids)))
    (unless restored
      (user-error "That thread is gone"))
    (romacs-agent-board--redraw t)
    (romacs-list-goto (car restored))
    (romacs-list-highlight)
    (message "Restored %d thread%s" (length restored) (if (cdr restored) "s" ""))))

(declare-function romacs-agent-adopt "romacs-agent-delegate" (child parent &optional steal))
(declare-function romacs-agent-read-adoption "romacs-agent-delegate" (&optional child))

(defun romacs-agent-board-adopt ()
  "Move this thread under another thread, read, as its parent
\(`romacs-agent-adopt')."
  (interactive nil romacs-agent-board-mode)
  (apply #'romacs-agent-adopt (romacs-agent-read-adoption (romacs-agent-id (romacs-agent-board--session))))
  (romacs-agent-board--redraw t))

(defun romacs-agent-board--finished (rows)
  "The ids of the threads of ROWS with nothing going on."
  (cl-loop for row in rows
           when (and (eq (plist-get row :kind) 'thread)
                     (not (memq (plist-get row :key) romacs-agent-ui--live-keys))
                     (not (eq (plist-get row :key) 'settled)))
           collect (plist-get row :id)))

(defun romacs-agent-board-settle-finished ()
  "Settle every thread shown with nothing going on."
  (interactive nil romacs-agent-board-mode)
  (romacs-agent-board--acting)
  (let ((finished (romacs-agent-board--finished (romacs-list-shown-rows))))
    (unless finished (user-error "No finished threads"))
    (when (y-or-n-p (format "Settle %d finished thread%s? " (length finished) (if (cdr finished) "s" "")))
      (dolist (id finished)
        (romacs-agent-log-settle-recorded id))
      (push finished romacs-agent-board--settled-undo)
      (romacs-agent-board--redraw t)
      (message "%s" (romacs-key-hint
                     (format "Settled %d thread%s (\\[romacs-agent-board-undo-settle] to undo)"
                             (length finished) (if (cdr finished) "s" "")))))))

(defun romacs-agent-board-new (&optional source)
  "Start a new thread on SOURCE, offering this item's project directory."
  (interactive (list (romacs-agent-board--read-machine)) romacs-agent-board-mode)
  (let* ((source (or source romacs-agent-board-source))
         (row (romacs-list-row))
         (shown (or romacs-agent-board--drawn-source romacs-agent-board-source))
         (cwd (and (eq source shown)
                   (cond ((plist-get row :summary) (romacs-agent-summary-cwd (plist-get row :summary)))
                         ((plist-get row :item) (plist-get (plist-get row :item) :cwd))
                         ((plist-get row :cwd))))))
    (romacs-agent-board-source-new source cwd)))

(declare-function romacs-agent-remote--hosts "romacs-agent-remote-connection" ())
(declare-function romacs-agent-remote-source "romacs-agent-remote-connection" (name))

(defun romacs-agent-board--read-machine ()
  "The source of the machine a new thread runs on: local when alone, else read."
  (let* ((board (or romacs-agent-board--drawn-source romacs-agent-board-source))
         (shown (and (not (eq board 'drawing)) (romacs-agent-board-source-machine board))))
    (if (not (or shown (romacs-agent-machines-other) (bound-and-true-p romacs-agent-remote-hosts)))
        romacs-agent-log-local
      (require 'romacs-agent-remote)
      (let* ((here (or (car (romacs-agent-machine-here)) (system-name)))
             (others (mapcar #'car (romacs-agent-remote--hosts)))
             (names (delete-dups (append (list here) (and shown (list shown)) others)))
             (name (romacs-agent--read-ordered "Run on machine: " names nil nil t nil nil (or shown here))))
        (cond ((equal name here) romacs-agent-log-local)
              ((equal name shown) board)
              (t (romacs-agent-remote-source name)))))))

(cl-defgeneric romacs-agent-board-source-new (source cwd)
  "Start a session where SOURCE's sessions run, in directory CWD offered.")

(cl-defmethod romacs-agent-board-source-new ((_source romacs-agent-log-local-source) cwd)
  (apply #'funcall-interactively #'romacs-agent-start
         (romacs-agent--start-arguments (if cwd (file-name-as-directory cwd) (romacs-agent--project-default)))))

(defun romacs-agent-board-filter ()
  "Show only threads whose title, project, provider, or model match every word.
A parent:ID term matches threads directly delegated by session ID."
  (interactive nil romacs-agent-board-mode)
  (let ((board (current-buffer)) (before romacs-agent-board--words))
    (cl-flet ((filter (text)
                (with-current-buffer board
                  (setq romacs-agent-board--words (split-string text nil t))
                  (romacs-agent-board--redraw))))
      (condition-case nil
          (filter (minibuffer-with-setup-hook
                      (lambda ()
                        (add-hook 'after-change-functions
                                  (lambda (&rest _) (when (buffer-live-p board) (filter (minibuffer-contents-no-properties))))
                                  nil t))
                    (read-from-minibuffer "Filter: " (string-join before " "))))
        (quit (filter (string-join before " ")))))))

(defun romacs-agent-board-toggle-settled ()
  "Switch between the active todo inbox and the Settled view."
  (interactive nil romacs-agent-board-mode)
  (setq romacs-agent-board--settled (not romacs-agent-board--settled))
  (when romacs-agent-board--settled (romacs-agent-history-list))
  (romacs-agent-board--redraw t)
  (goto-char (point-min))
  (unless (romacs-list-row) (romacs-list-next 1))
  (dolist (win (romacs-list-windows (current-buffer)))
    (set-window-start win (point-min) t))
  (romacs-list-highlight))

(defun romacs-agent-board-history ()
  "Show every transcript in Settled, or toggle back to the newest slice."
  (interactive nil romacs-agent-board-mode)
  (if romacs-agent-board--settled
      (setq romacs-agent-board--all-history (not romacs-agent-board--all-history))
    (setq romacs-agent-board--settled t romacs-agent-board--all-history t))
  (romacs-agent-history-list)
  (romacs-agent-board--redraw t))

(defun romacs-agent-board--revert (&rest _)
  "Draw the board again, resetting its window; list transcripts when Settled."
  (setq romacs-agent-board--window-size nil)
  (when romacs-agent-board--settled (romacs-agent-history-list))
  (romacs-agent-board--redraw t))

(defun romacs-agent-board-close ()
  "Close the agent board drawer or window."
  (interactive nil romacs-agent-board-mode)
  (if (romacs-popup-drawer-p romacs-agent-board--name)
      (romacs-popup-dismiss romacs-agent-board--name)
    (quit-window)))

;;; Scrolling

(defvar-local romacs-agent-board--growing nil "Non-nil while auto-growing the board window.")
(defconst romacs-agent-board--scroll-margin 8
  "Lines from the end of the board at which the next window loads automatically.")

(defun romacs-agent-board--near-end-p (pos)
  "Whether buffer position POS is near `point-max' for auto-growing the window."
  (let* ((total (count-lines (point-min) (point-max)))
         (margin (min romacs-agent-board--scroll-margin (max 2 (/ total 3)))))
    (<= (count-lines pos (point-max)) margin)))

(defun romacs-agent-board--maybe-grow (&optional window start)
  "Load the next board window when point or WINDOW nears the end of loaded rows."
  (when (and (not romacs-agent-board--growing)
             (> romacs-agent-board--more-sessions 0)
             (integerp romacs-agent-board-window-limit)
             (not (romacs-agent-board--full-needed-p romacs-agent-board-source))
             (if window
                 (and (> start (point-min))
                      (romacs-agent-board--near-end-p (window-end window t)))
               (and (not (memq this-command '(romacs-agents revert-buffer)))
                    (> (point) (point-min))
                    (romacs-agent-board--near-end-p (point)))))
    (let ((romacs-agent-board--growing t)
          (base (or romacs-agent-board--window-size romacs-agent-board-window-limit)))
      (setq romacs-agent-board--window-size (* 2 (max base 1)))
      (romacs-agent-board--redraw))))

;;; Command hints

(defun romacs-agent-board--footer-specs (row &optional finished)
  "Prioritized (COMMAND . LABEL) hints for ROW and FINISHED count."
  (let ((kind (plist-get row :kind))
        (key (plist-get row :key))
        (hist-label (if romacs-agent-board--all-history "recent" "all")))
    (if romacs-agent-board--settled
        (delq nil
              (list (when (memq kind '(thread history)) '(romacs-agent-board-open . "open"))
                    (when (eq kind 'thread) '(romacs-agent-board-settle . "restore"))
                    (when (eq kind 'history) '(romacs-agent-board-resume . "resume"))
                    (cons 'romacs-agent-board-history hist-label)
                    '(romacs-agent-board-toggle-settled . "inbox")))
      (delq nil
            (list (when (memq key '(approval question)) '(romacs-agent-board-approve . "approve"))
                  (when row '(romacs-agent-board-open . "open"))
                  (when (eq kind 'thread) '(romacs-agent-board-settle . "settle"))
                  (when (and finished (> finished 0))
                    (cons 'romacs-agent-board-settle-finished (format "settle %d" finished)))
                  '(romacs-agent-board-toggle-settled . "settled")
                  (when romacs-agent-board--settled-undo '(romacs-agent-board-undo-settle . "undo"))
                  '(romacs-agent-board-filter . "filter")
                  '(romacs-agent-board-new . "new"))))))

(defun romacs-agent-board--footer-string (width row finished)
  "Pinned 1-line footer WIDTH columns wide for ROW and FINISHED count."
  (let* ((close (romacs-key-hints '((quit-window . "close")) 'romacs-popup-also))
         (limit (max 8 (- width (string-width close) 3)))
         (left (romacs-key-hints (romacs-agent-board--footer-specs row finished) 'romacs-popup-also limit "  ")))
    (romacs-agent-board--align-right (concat " " left) close width 1)))

(defun romacs-agent-board--footer ()
  "Cached pinned bottom footer for the board's `mode-line-format'."
  (let* ((row (romacs-list-row))
         (width (or romacs-list-drawn-width 55))
         (finished (if romacs-agent-board--settled 0
                     (length (romacs-agent-board--finished romacs-agent-board--last-rows))))
         (undo (and romacs-agent-board--settled-undo t))
         (bindings (romacs-key-hint-generation))
         (key (list romacs-agent-board--settled romacs-agent-board--all-history
                    finished undo (plist-get row :kind) (plist-get row :key) width)))
    (unless (and (equal key (car romacs-agent-board--footer-cache))
                 (eql (cadr romacs-agent-board--footer-cache) bindings))
      (setq romacs-agent-board--footer-cache
            (list key bindings (romacs-agent-board--footer-string width row finished))))
    (nth 2 romacs-agent-board--footer-cache)))

;;; Mode and drawer

(defvar-keymap romacs-agent-board-mode-map
  :doc "Keys of the agent board, besides `special-mode''s."
  :parent romacs-list-mode-map
  "RET" #'romacs-agent-board-open "c" #'romacs-agent-board-new
  "a" #'romacs-agent-board-approve "A" #'romacs-agent-board-adopt
  "i" #'romacs-agent-board-interrupt "k" #'romacs-agent-board-stop
  "r" #'romacs-agent-board-resume "h" #'romacs-agent-board-history
  "s" #'romacs-agent-board-settle "S" #'romacs-agent-board-settle-finished
  "u" #'romacs-agent-board-undo-settle "/" #'romacs-agent-board-filter
  "M-RET" #'romacs-agent-board-toggle-settled
  "<escape>" #'romacs-agent-board-close "C-g" #'romacs-agent-board-close
  "C-x C-a a" #'romacs-agent-board-close
  "<down-mouse-1>" #'ignore "<mouse-1>" #'romacs-agent-board-mouse-open
  "<wheel-up>" #'romacs-agent-board-scroll-down "<mouse-4>" #'romacs-agent-board-scroll-down
  "<wheel-down>" #'romacs-agent-board-scroll-up "<mouse-5>" #'romacs-agent-board-scroll-up)

(keymap-popup-annotate romacs-agent-board-mode-map
  :description "Agents" :exit-key "C-g"
  :group "Sessions" romacs-agent-board-open "Open" romacs-agent-board-new "New session"
  romacs-agent-board-resume "Resume" romacs-agent-board-history "History"
  :group "Running" romacs-agent-board-approve "Approve" romacs-agent-board-adopt "Adopt"
  romacs-agent-board-interrupt "Interrupt" romacs-agent-board-stop "Stop"
  :group "Settle" romacs-agent-board-settle "Settle session"
  romacs-agent-board-settle-finished "Settle finished" romacs-agent-board-undo-settle "Undo settle"
  :group "Board" romacs-agent-board-filter "Filter" romacs-agent-board-toggle-settled "Show active or settled")
(with-eval-after-load 'romacs-mode-menu
  (romacs-mode-menu-register 'romacs-agent-board-mode 'romacs-agent-board-mode-map))

(define-derived-mode romacs-agent-board-mode romacs-list-mode "Agents"
  "The agent board: every unsettled thread across projects, urgent first.
\\{romacs-agent-board-mode-map}"
  :interactive nil
  (setq-local cursor-type nil
              revert-buffer-function #'romacs-agent-board--revert
              hl-line-face 'romacs-agent-board-row
              mode-line-format '((:eval (romacs-agent-board--footer)))
              romacs-list-multiline t
              romacs-list-selection-bar (propertize "▎" 'face 'romacs-agent-board-bar)
              romacs-list-redraw-function #'romacs-agent-board--redraw
              romacs-list-line-function #'romacs-agent-board--line
              romacs-list-rule-face 'romacs-agent-rule
              romacs-list-empty-function #'romacs-agent-board--empty
              romacs-list-empty-mark 'romacs-agent-board-mark
              romacs-list-banner t
              romacs-list-live-function #'romacs-agent-board--live-p
              romacs-list-fresh-function #'romacs-agent-board--fresh)
  (add-hook 'post-command-hook #'romacs-agent-board--maybe-grow nil t)
  (add-hook 'window-scroll-functions #'romacs-agent-board--maybe-grow nil t))

(defun romacs-agent-board--buffer ()
  "Return the board buffer, creating and initializing it if needed."
  (or (get-buffer romacs-agent-board--name)
      (with-current-buffer (get-buffer-create romacs-agent-board--name)
        (romacs-agent-board-mode)
        (current-buffer))))

(defun romacs-agent-board--use-drawer-p ()
  "Whether `romacs-agents' should default to the floating glass side drawer."
  (and (eq romacs-agent-board-display 'drawer)
       (display-graphic-p)
       (not noninteractive)))

(defun romacs-agent-board--show ()
  "Show or refresh the agent board without toggling an open drawer closed."
  (romacs-agent-know-sessions)
  (let* ((buffer (romacs-agent-board--buffer))
         (drawer (romacs-agent-board--use-drawer-p))
         (action (if drawer
                     `((romacs-popup-drawer-display-buffer)
                       (side . ,romacs-agent-board-drawer-side)
                       (window-width . ,romacs-agent-board-drawer-width)
                       (footer . t))
                   '(display-buffer-same-window)))
         (window (display-buffer buffer action)))
    (with-current-buffer buffer
      (setq romacs-agent-board--window-size nil)
      (when romacs-agent-board--settled (romacs-agent-history-list))
      (romacs-agent-board--render buffer))
    (when window
      (set-window-start window (with-current-buffer buffer (point-min)) t)
      (unless (frame-parameter (window-frame window) 'no-accept-focus)
        (unless (eq (window-frame window) (selected-frame)) (select-frame-set-input-focus (window-frame window)))
        (select-window window)))))

;;;###autoload
(defun romacs-agents ()
  "Show the agent board: all unsettled sessions across projects as a todo list.
On graphic displays, opens as a floating glass side drawer by default
\(`romacs-agent-board-display'); calling it while the drawer is open
closes it.  A `display-buffer-alist' entry for `*romacs-agents*' overrides
the placement.  Its keys act on the selected thread.
\\{romacs-agent-board-mode-map}"
  (interactive)
  (if (romacs-popup-drawer-p romacs-agent-board--name)
      (romacs-popup-dismiss romacs-agent-board--name)
    (romacs-agent-board--show)))

(provide 'romacs-agent-board)
;;; romacs-agent-board.el ends here
