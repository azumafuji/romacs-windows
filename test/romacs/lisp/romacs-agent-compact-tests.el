;;; romacs-agent-compact-tests.el --- Compaction and thinking in the transcript -*- lexical-binding: t; -*-
(require 'ert)
(require 'romacs-mcp)
(require 'romacs-test-socket)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-history))

(defconst romacs-agent-compact-tests--summary "This session continues: **Kept** facts.")

(defun romacs-agent-compact-tests--lines ()
  "A /compact's stream, as Claude Code writes it."
  (mapcar
   #'json-parse-string
   (list "{\"type\":\"system\",\"subtype\":\"status\",\"status\":\"compacting\"}"
         "{\"type\":\"system\",\"subtype\":\"status\",\"status\":null,\"compact_result\":\"success\"}"
         "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"compact_metadata\":{\"trigger\":\"manual\"}}"
         (format "{\"type\":\"user\",\"isSynthetic\":true,\"parent_tool_use_id\":null,\"message\":{\"role\":\"user\",\"content\":\"%s\"}}"
                 romacs-agent-compact-tests--summary)
         "{\"type\":\"user\",\"isReplay\":true,\"parent_tool_use_id\":null,\"message\":{\"role\":\"user\",\"content\":\"<local-command-stdout>Compacted </local-command-stdout>\"}}")))

(defun romacs-agent-compact-tests--events (session lines)
  "Fold LINES and return the public events seen by SESSION's observers."
  (let* ((events nil)
         (romacs-agent-event-functions
          (list (lambda (_ event) (push (romacs-agent--without event '(:seq :last :time)) events)))))
    (dolist (line lines)
      (romacs-agent--record session (romacs-mcp--object "seq" (1+ (romacs-agent-seq session)) "out" line)))
    (nreverse events)))

(defmacro romacs-agent-compact-tests--with-chat (var &rest body)
  (declare (indent 1))
  `(let ((,var (romacs-agent--make :id "c" :harness 'claude :state 'running :title "t"
                                   :tools (make-hash-table :test #'equal))))
     (with-temp-buffer
       (romacs-agent-chat-mode)
       (setq romacs-agent-ui--session ,var)
       ,@body)))

(defun romacs-agent-compact-tests--draw (session &rest event)
  (romacs-agent-ui--draw session event (current-buffer)))

(ert-deftest romacs-agent-compaction-divider-follows-the-harness ()
  (require 'romacs-agent-log)
  (dolist (harness '(claude codex))
    (let* ((session (romacs-agent--make :id "c" :harness harness :state 'running))
           (item (romacs-mcp--object "type" "contextCompaction" "id" "a"))
           (lines (if (eq harness 'claude) (romacs-agent-compact-tests--lines)
                    (mapcar (lambda (method)
                              (romacs-mcp--object "method" method "params" (romacs-mcp--object "item" item)))
                            '("item/started" "item/completed")))))
      (with-temp-buffer
        (romacs-agent-log-mode)
        (setq romacs-agent-log--session session)
        (romacs-agent-compact-tests--events session (list (car lines)))
        (should (equal (romacs-agent-log--doing session) '(working . "Compacting context")))
        (romacs-agent-compact-tests--events session (cdr lines))
        (should (equal (romacs-agent-log--doing session) '(working)))
        (romacs-agent-compact-tests--events session (list (car lines)))
        (romacs-agent--apply-event session '(:type error :text "Interrupted"))
        (should (equal (romacs-agent-log--doing session) '(working)))))))

(ert-deftest romacs-agent-quiet-full-context-divider ()
  (require 'romacs-agent-log)
  (dolist (harness '(agy codex))
    (let* ((session (romacs-agent--make :id "c" :harness harness :state 'running))
           (line (if (eq harness 'agy)
                     (romacs-mcp--object "method" "session/update" "params"
                                         (romacs-mcp--object "update" (romacs-mcp--object
                                                                       "sessionUpdate" "usage_update"
                                                                       "used" 950 "size" 1000)))
                   (romacs-mcp--object "method" "thread/tokenUsage/updated" "params"
                                       (romacs-mcp--object "tokenUsage" (romacs-mcp--object
                                                                         "last" (romacs-mcp--object "totalTokens" 950)
                                                                         "modelContextWindow" 1000))))))
      (with-temp-buffer
        (romacs-agent-log-mode)
        (romacs-agent-compact-tests--events session (list line))
        (setq romacs-agent-log--session session
              romacs-agent-log--end (copy-marker (point-min) t)
              romacs-agent-log--input (point-min-marker))
        (setf (romacs-agent-last-time session) (- (float-time) 30))
        (should-not (romacs-agent-log--quiet-context session))
        (setf (romacs-agent-input-seq session) 1)
        (romacs-agent-log--separator t)
        (should (string-search "Waiting · last reported context 95%" (buffer-string)))
        (should (eq (romacs-agent-log--work romacs-agent-log--state) 'running))
        (romacs-agent-log-draw session '(:type tool :state started :id "build" :name "Bash"))
        (romacs-agent-log-draw session '(:type tool :state started :id "quick" :name "Bash"))
        (romacs-agent-log-draw session '(:type tool :state completed :id "quick" :output "ok"))
        (romacs-agent-log--separator)
        (should-not (string-search "Waiting" (buffer-string)))
        (romacs-agent-log-draw session '(:type tool :state completed :id "build" :output "ok"))
        (should (romacs-agent-log--quiet-context session))
        (setf (romacs-agent-last-time session) (float-time))
        (romacs-agent-log--separator)
        (should-not (string-search "Waiting" (buffer-string)))))))

(ert-deftest romacs-agent-quiet-context-belongs-to-the-current-turn-and-model ()
  (require 'romacs-agent-log)
  (let ((session (romacs-agent--make :id "c" :harness 'codex :state 'starting
                                     :last-time (- (float-time) 30) :input-seq 3 :done-seq 2
                                     :context-used 950 :context-window 1000 :driver-state (list :window 1000))))
    (with-temp-buffer
      (romacs-agent-log-mode)
      (setq romacs-agent-log--session session
            romacs-agent-log--end (copy-marker (point-min) t)
            romacs-agent-log--input (point-min-marker))
      (should-not (romacs-agent-log--quiet-context session))
      (setf (romacs-agent-state session) 'running)
      (romacs-agent-log--separator t)
      (romacs-agent-log-draw session '(:type tool :state started :id "build" :name "Bash"))
      (romacs-agent-log-draw session '(:type done :reason "interrupted"))
      (setf (romacs-agent-input-seq session) 5 (romacs-agent-done-seq session) 4)
      (should (romacs-agent-log--quiet-context session))
      (romacs-agent--apply-event session '(:type selection :from (:model "old") :to (:model "new")))
      (should-not (romacs-agent-context-percent session)))))

(ert-deftest romacs-agent-compaction-is-one-event ()
  (let ((session (romacs-agent--make :harness 'claude)))
    (should (equal (romacs-agent-compact-tests--events session (romacs-agent-compact-tests--lines))
                   `((:type handshake :state (:compaction t))
                     (:type handshake :state (:compaction nil))
                     (:type compacted :text ,romacs-agent-compact-tests--summary))))
    (should-not (romacs-agent-compacting session))))

(ert-deftest romacs-agent-failed-compaction-is-an-error ()
  (should (equal (romacs-agent--claude-status
                  (json-parse-string "{\"status\":null,\"compact_result\":\"failed\",\"compact_error\":\"too short\"}"))
                 '((:type error :text "Compaction failed: too short")))))

(ert-deftest romacs-agent-local-command-output-loses-its-tags ()
  (let ((session (romacs-agent--make :harness 'claude)))
    (should (equal (romacs-agent--claude-injected "<local-command-stdout>Total cost: $1</local-command-stdout>" nil)
                   '((:type status :text "Total cost: $1" :parent nil))))))

(ert-deftest romacs-agent-automatic-compaction-summary-is-blocks ()
  (let ((session (romacs-agent--make :harness 'claude)))
    (should (equal (romacs-agent-compact-tests--events
                    session (list (nth 2 (romacs-agent-compact-tests--lines))
                                  (json-parse-string
                                   "{\"type\":\"user\",\"isSynthetic\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Kept.\"}]}}")))
                   '((:type compacted :text "Kept."))))))

(ert-deftest romacs-agent-cut-short-compaction-claims-no-later-line ()
  (let ((session (romacs-agent--make :harness 'claude))
        (lines (romacs-agent-compact-tests--lines)))
    (romacs-agent--decode-driver-record session 'out (nth 2 lines))
    (should-not (romacs-agent-compacting session))
    (romacs-agent-compact-tests--events session (list (nth 2 lines)))
    (should (romacs-agent-compacting session))
    (should-not (cl-find 'compacted
                         (romacs-agent-compact-tests--events
                          session (list (json-parse-string "{\"type\":\"system\",\"subtype\":\"hook\"}") (nth 3 lines)))
                         :key (lambda (event) (plist-get event :type))))))

(ert-deftest romacs-agent-sweep-keeps-a-route-that-answers ()
  (let* ((root (romacs-test-socket-directory "rs")) (routes (expand-file-name "route/" root))
         (live (expand-file-name "live.sock" root)) (server nil)
         (answering (expand-file-name "a.sock" routes)) (dead (expand-file-name "d.sock" routes)))
    (unwind-protect
        (progn
          (make-directory routes)
          (set-file-modes routes #o700)
          (setq server (make-network-process :name "sweep-test" :family 'local :service live :server t :noquery t))
          (make-symbolic-link live answering)
          (make-symbolic-link (expand-file-name "gone.sock" root) dead)
          (cl-letf (((symbol-function 'romacs-agent--runtime-root) (lambda () root))
                    ((symbol-function 'romacs-agent--state-root) (lambda () (expand-file-name "state/" root)))
                    ((symbol-function 'romacs-agent--sessions-base) (lambda () (expand-file-name "none/" root))))
            (romacs-agent--sweep))
          (should (file-symlink-p answering))
          (should-not (file-symlink-p dead)))
      (when server (delete-process server))
      (delete-directory root t))))

(ert-deftest romacs-agent-history-keeps-the-compaction ()
  (let ((events (funcall (romacs-agent-history--get 'claude :events)
                 (list (json-parse-string
                        (format "{\"type\":\"user\",\"isCompactSummary\":true,\"message\":{\"content\":\"%s\"}}"
                                romacs-agent-compact-tests--summary))))))
    (should (equal events `((:type compacted :text ,romacs-agent-compact-tests--summary))))))

(ert-deftest romacs-agent-claude-asks-for-thinking-text ()
  (cl-letf (((symbol-function 'romacs-agent--write-json) #'ignore))
    (let ((argv (romacs-agent--claude-argv (romacs-agent--make :id "c" :harness 'claude) nil)))
      (should (equal (cadr (member "--thinking-display" argv)) "summarized")))))

(ert-deftest romacs-agent-unstreamed-thinking-is-shown ()
  (let* ((session (romacs-agent--make :harness 'claude :tools (make-hash-table :test #'equal)))
         (line (json-parse-string "{\"type\":\"assistant\",\"parent_tool_use_id\":null,\"message\":{\"id\":\"m\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"Weigh it.\"}]}}")))
    (should (equal (romacs-agent--decode-driver-record session 'out line)
                   '((:type thinking :text "Weigh it." :parent nil))))
    (puthash "m" t (romacs-agent-streamed session))
    (should-not (romacs-agent--decode-driver-record session 'out line))))
