;;; romacs-agent-service-commands.el --- Accept session commands once and replay their results  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent)
(require 'romacs-agent-rpc)
(require 'romacs-agent-renew)
(require 'romacs-agent-service-peer)
(require 'romacs-agent-service-subscriptions)
(require 'romacs-agent-service-list)

;;; Persistent command results

(defconst romacs-agent-service--command-life (* 24 60 60)
  "The seconds a command run is kept for its repeats (Commands, Repeats).")

(defconst romacs-agent-service--command-most 10000
  "The most commands kept; the oldest go first.")

(defvar romacs-agent-service--commands (make-hash-table :test #'equal)
  "The commands this service ran, by key: (DIGEST TIME . OUTCOME), OUTCOME
the JSON of its result, or (waiting RESPOND ...) while its admission is
kept, those its repeats wait with.  Authoritative in memory while this
process holds `owner.lock'; persisted to `service-commands.json'.")

(defvar romacs-agent-service--commands-json (make-hash-table :test #'equal)
  "Pre-encoded JSON member strings for each persisted command key.")

(defvar romacs-agent-service--commands-root nil
  "Cons `(STATE-ROOT . TABLE)' naming the table loaded from disk.")

(defvar romacs-agent-service--commands-empty nil
  "Non-nil when `romacs-agent-service--commands' was loaded empty.")

(defun romacs-agent-service--commands-file ()
  "Path to the service's kept commands JSON file under the agents' state root."
  (expand-file-name "service-commands.json" (romacs-agent--state-root)))

(defun romacs-agent-service--command-json-entry (key digest outcome at)
  "Encode one `service-commands.json' member string for KEY."
  (format "%s:%s"
          (romacs-agent--json key)
          (romacs-agent--json (romacs-agent-rpc-object "digest" digest "outcome" outcome "at" at))))

(defun romacs-agent-service--commands-evict (before)
  "Drop expired (older than BEFORE) and excess entries over cap from memory.
Return alist of dropped `(KEY CMD . JSON)' for rollback on write failure."
  (let ((expired nil) (oldest-key nil) (oldest-at nil) (dropped nil))
    (maphash (lambda (key kept)
               (let ((at (cadr kept)) (waiting (eq (car-safe (cddr kept)) 'waiting)))
                 (cond ((and (not waiting) (< at before)) (push key expired))
                       ((and (not waiting) (or (null oldest-at) (< at oldest-at))) (setq oldest-key key oldest-at at)))))
             romacs-agent-service--commands)
    (cl-flet ((drop (k)
                (push (cons k (cons (gethash k romacs-agent-service--commands)
                                    (gethash k romacs-agent-service--commands-json)))
                      dropped)
                (remhash k romacs-agent-service--commands)
                (remhash k romacs-agent-service--commands-json)))
      (mapc #'drop expired)
      (let ((excess (- (hash-table-count romacs-agent-service--commands-json) romacs-agent-service--command-most)))
        (cond ((and (= excess 1) oldest-key) (drop oldest-key))
              ((> excess 1)
               (let ((ordered nil))
                 (maphash (lambda (k v) (push (cons k (cadr v)) ordered)) romacs-agent-service--commands)
                 (dolist (d (nthcdr romacs-agent-service--command-most (sort ordered (lambda (a b) (> (cdr a) (cdr b))))))
                   (drop (car d))))))))
    dropped))

(defun romacs-agent-service--commands-flush (before)
  "Flush `romacs-agent-service--commands' from memory to `service-commands.json'.
Drops expired entries older than BEFORE and caps at
`romacs-agent-service--command-most'.  Return `(ok t)' or `(error ERR)'."
  (let ((dropped nil) (written nil))
    (unwind-protect
        (condition-case err
            (progn
              (romacs-agent-store--require-owner)
              (setq dropped (romacs-agent-service--commands-evict before))
              (let ((file (romacs-agent-service--commands-file)))
                (make-directory (file-name-directory file) t)
                (romacs-agent--write-json
                 file (cons :raw (concat "{" (string-join (hash-table-values romacs-agent-service--commands-json) ",") "}")))
                (setq romacs-agent-service--commands-empty (zerop (hash-table-count romacs-agent-service--commands))
                      written t)
                '(ok t)))
          (error (list 'error err)))
      (unless written
        (dolist (e dropped)
          (when (cadr e) (puthash (car e) (cadr e) romacs-agent-service--commands))
          (when (cddr e) (puthash (car e) (cddr e) romacs-agent-service--commands-json)))))))

(defun romacs-agent-service--commands-ingest (key digest outcome at)
  "Insert KEY into in-memory command tables."
  (puthash key (cons digest (cons at outcome)) romacs-agent-service--commands)
  (puthash key (romacs-agent-service--command-json-entry key digest outcome at)
           romacs-agent-service--commands-json))

(defun romacs-agent-service--commands-read-file (file before)
  "Ingest unexpired entries (at >= BEFORE) from JSON FILE into memory."
  (let ((raw (romacs-agent--read-json file)))
    (when (hash-table-p raw)
      (maphash (lambda (key entry)
                 (when (hash-table-p entry)
                   (let ((digest (gethash "digest" entry))
                         (outcome (gethash "outcome" entry))
                         (at (gethash "at" entry)))
                     (when (and (stringp digest) (stringp outcome) (numberp at) (>= at before))
                       (romacs-agent-service--commands-ingest key digest outcome at)))))
               raw))))

(defun romacs-agent-service--legacy-commands (file before)
  "Load unexpired rows from legacy SQLite `commands' table (leaving it untouched).
Acquires ownership first, re-checks FILE under ownership, and signals on a
legacy DB read error so the table remains unloaded and migration retries later."
  (when (file-attributes (romacs-agent-store--file))
    (let ((owned (romacs-agent-store--ensure-owner)))
      (if (file-exists-p file)
          (romacs-agent-service--commands-read-file file before)
        (let ((loaded nil))
          (pcase-dolist (`(,key ,digest ,outcome ,at)
                         (romacs-agent-store--legacy-rows
                          "commands" "select key, digest, outcome, at from commands where at >= ?"
                          (list before)))
            (when (and (stringp key) (stringp digest) (stringp outcome) (numberp at))
              (romacs-agent-service--commands-ingest key digest outcome at)
              (setq loaded t)))
          (when (and loaded owned)
            (romacs-agent-service--commands-flush before)))))))

(defun romacs-agent-service--commands-load ()
  "Load `service-commands.json' (or legacy SQLite `commands') into memory once.
On read error, leaves the table unloaded so admission is refused and retried."
  (let ((root (romacs-agent--state-root)))
    (unless (and (equal (car-safe romacs-agent-service--commands-root) root)
                 (eq (cdr-safe romacs-agent-service--commands-root) romacs-agent-service--commands)
                 (or (> (hash-table-count romacs-agent-service--commands) 0)
                     romacs-agent-service--commands-empty))
      (clrhash romacs-agent-service--commands-json)
      (let ((before (- (float-time) romacs-agent-service--command-life))
            (file (romacs-agent-service--commands-file)))
        (if (file-exists-p file)
            (romacs-agent-service--commands-read-file file before)
          (romacs-agent-service--legacy-commands file before)))
      (setq romacs-agent-service--commands-root (cons root romacs-agent-service--commands)
            romacs-agent-service--commands-empty (zerop (hash-table-count romacs-agent-service--commands))))))

(defun romacs-agent-service--command-put (key digest outcome at)
  "Update KEY in memory and flush `service-commands.json' from memory."
  (romacs-agent-service--commands-load)
  (let* ((prev-cmd (gethash key romacs-agent-service--commands))
         (prev-at (and prev-cmd (cadr prev-cmd)))
         (waiting (and prev-cmd (eq (car-safe (cddr prev-cmd)) 'waiting)))
         (prev-json (gethash key romacs-agent-service--commands-json)))
    (if waiting
        (setcar (cdr prev-cmd) at)
      (puthash key (cons digest (cons at outcome)) romacs-agent-service--commands))
    (puthash key (romacs-agent-service--command-json-entry key digest outcome at)
             romacs-agent-service--commands-json)
    (let ((written (romacs-agent-service--commands-flush (- at romacs-agent-service--command-life))))
      (unless (equal written '(ok t))
        (cond (waiting (setcar (cdr prev-cmd) prev-at))
              (prev-cmd (puthash key prev-cmd romacs-agent-service--commands))
              (t (remhash key romacs-agent-service--commands)))
        (if prev-json (puthash key prev-json romacs-agent-service--commands-json)
          (remhash key romacs-agent-service--commands-json)))
      written)))

;;; Command admission

(defvar romacs-agent-service--progress nil
  "While a command's effect runs, a function keeping what it reached, a
result's table: a repeat after the service stops gets that.")

(defun romacs-agent-service--ordered-json (value)
  "Return JSON VALUE with its object keys in a stable order."
  (cond ((hash-table-p value)
         (let ((ordered (make-hash-table :test #'equal)))
           (dolist (key (sort (hash-table-keys value) #'string<))
             (puthash key (romacs-agent-service--ordered-json (gethash key value)) ordered))
           ordered))
        ((vectorp value) (vconcat (mapcar #'romacs-agent-service--ordered-json value)))
        (t value)))

(defun romacs-agent-service--command-digests (method params)
  "Return the current and legacy digests of METHOD with PARAMS, ignoring cid."
  (let ((arguments (copy-hash-table params)))
    (remhash "cid" arguments)
    (list (concat "v2:" (secure-hash 'sha1
                                    (concat method " " (json-serialize (romacs-agent-service--ordered-json arguments)))))
          (secure-hash 'sha1 (concat method " " (json-serialize arguments))))))

(defun romacs-agent-service--command-finish (key entry result &optional kept-at outcome)
  "Reply to ENTRY's waiting calls with RESULT, keeping OUTCOME at KEPT-AT."
  (let ((waiting (cdr (cddr entry))))
    (if outcome
        (setcdr entry (cons kept-at outcome))
      (remhash key romacs-agent-service--commands))
    (dolist (respond waiting) (funcall respond result))))

(defun romacs-agent-service--command-run (key digest effect finish)
  "Run admitted command EFFECT, then keep its result before calling FINISH."
  (cl-flet ((complete (result)
              (let* ((json (json-serialize (if (eq (car-safe result) 'error)
                                               (romacs-agent-rpc-object "refused" (vconcat (cdr result)))
                                             result)))
                     (at (float-time))
                     (written (romacs-agent-service--command-put key digest json at)))
                (if (equal written '(ok t))
                    (funcall finish result at json)
                  (funcall finish '(error -32018 "not-kept" "How the command ended was not kept: it may have taken effect")
                           at "{\"state\":\"unknown\"}")))))
    (condition-case err
        (let* ((romacs-agent-service--progress
                (lambda (outcome &optional done)
                  (let ((written (romacs-agent-service--command-put key digest (json-serialize outcome) (float-time))))
                    (when done (funcall done written)))))
               (result (funcall effect)))
          (if (functionp result)
              (funcall result (lambda (result) (complete result)))
            (complete result)))
      ((romacs-agent-service-error error quit)
       (complete (if (eq (car err) 'romacs-agent-service-error)
                     (list 'error (nth 1 err) (nth 2 err) (nth 3 err))
                   (list 'error -32603 "internal" (error-message-string err))))))))

(defun romacs-agent-service--command-admit (key digests effect respond)
  "Keep one admission by KEY before running EFFECT, then call RESPOND.
DIGESTS includes the legacy digest for rows written by an older service."
  (condition-case err
      (progn
        (romacs-agent-service--commands-load)
        (let* ((digest (car digests))
               (at (float-time))
               (before (- at romacs-agent-service--command-life))
               (existing (gethash key romacs-agent-service--commands))
               (entry (list digest at 'waiting respond))
               (finish (lambda (result &optional kept-at outcome)
                         (romacs-agent-service--command-finish key entry result kept-at outcome))))
          (cond
           ((and existing (>= (cadr existing) before) (not (eq (car-safe (cddr existing)) 'waiting)))
            (if (member (car existing) digests)
                (funcall respond (romacs-agent-service--kept-result (cddr existing)))
              (funcall respond '(error -32015 "cid-conflict" "This cid named another command"))))
           (t
            (puthash key entry romacs-agent-service--commands)
            (puthash key (romacs-agent-service--command-json-entry key digest "{\"state\":\"unknown\"}" at)
                     romacs-agent-service--commands-json)
            (if (equal (romacs-agent-service--commands-flush before) '(ok t))
                (romacs-agent-service--command-run key digest effect finish)
              (remhash key romacs-agent-service--commands-json)
              (funcall finish '(error -32603 "internal" "The command was not kept: not run")))))))
    (error
     (funcall respond (list 'error -32603 "internal"
                            (format "The command ledger could not be read: %s" (error-message-string err)))))))

(defun romacs-agent-service--command (rpc method params effect)
  "Run METHOD with PARAMS once for RPC's peer and the client's cid.
A matching repeat gets the kept result or waits for the original reply.
A different call with the same cid gets cid-conflict.  Run EFFECT only
after admission is kept, even if the service lost the original result."
  (let* ((peer (romacs-agent-rpc-data rpc)) (cid (gethash "cid" params)))
    (unless (stringp cid) (romacs-agent-service--fail -32602 "bad-params" "A command carries its cid"))
    (let* ((key (concat (romacs-agent-service--peer-key peer) " " cid))
           (digests (romacs-agent-service--command-digests method params))
           (load-err nil)
           (kept (condition-case err (romacs-agent-service--kept key)
                   (error (setq load-err err) nil))))
      (cond
       (load-err
        (lambda (respond)
          (funcall respond (list 'error -32603 "internal"
                                 (format "The command ledger could not be read: %s"
                                         (error-message-string load-err))))))
       ((and kept (not (member (car kept) digests)))
        (romacs-agent-service--fail -32015 "cid-conflict" "This cid named another command"))
       ((and kept (eq (car-safe (cddr kept)) 'waiting))
        (lambda (respond) (setcdr (cddr kept) (cons respond (cdr (cddr kept))))))
       (kept (let ((result (romacs-agent-service--kept-result (cddr kept))))
               (if (eq (car-safe result) 'error) (apply #'romacs-agent-service--fail (cdr result)) result)))
       (t (lambda (respond) (romacs-agent-service--command-admit key digests effect respond)))))))

(defun romacs-agent-service--kept-result (json)
  "The result JSON, a kept command's, says: unknown when it says none,
\(error CODE KIND MESSAGE) when it was refused.  A start kept queued is
its session's as it is now: run, refused, or queued still."
  (let ((result (ignore-errors (json-parse-string json :null-object :null :false-object :false))))
    (cond ((null result) (romacs-agent-rpc-object "state" "unknown"))
          ((vectorp (gethash "refused" result)) (cons 'error (append (gethash "refused" result) nil)))
          ((and (equal (gethash "state" result) "queued") (stringp (gethash "id" result)))
           (let ((session (romacs-agent-loaded (gethash "id" result))))
             (pcase (and session (romacs-agent-service--launch-state session))
               ((or 'nil 'waiting) result)
               (outcome outcome))))
          (t result))))

(defun romacs-agent-service--kept (key)
  "The command KEY names as it is kept, (DIGEST TIME . OUTCOME), within its
life: served from the authoritative in-memory table (loaded once)."
  (romacs-agent-service--commands-load)
  (let ((kept (gethash key romacs-agent-service--commands)))
    (if (and kept (> (- (float-time) (cadr kept)) romacs-agent-service--command-life))
        (progn
          (remhash key romacs-agent-service--commands)
          (remhash key romacs-agent-service--commands-json)
          nil)
      kept)))

(defun romacs-agent-service--commands-prune ()
  "Let go of the commands past their life, and of all but the newest
`romacs-agent-service--command-most': at idle, never per command."
  (when (ignore-errors (romacs-agent-service--commands-load) t)
    (let ((before (- (float-time) romacs-agent-service--command-life))
          (count (hash-table-count romacs-agent-service--commands)))
      (when (and (> count 0) (romacs-agent-store--ensure-owner))
        (romacs-agent-service--commands-flush before)))))

;;; Session commands

(defun romacs-agent-service--live-session (params)
  "The session PARAMS name by id, loaded to act on: unknown-session when
there is none."
  (let ((id (gethash "id" params)))
    (or (and (stringp id) (romacs-agent-get id))
        (romacs-agent-service--fail -32010 "unknown-session" "No such session"))))

(defun romacs-agent-service--submitted (answer)
  "The result of `agents/send' for ANSWER, `romacs-agent-submit''s: its
state, queued with its place in the queue while it waits, written, or
unconfirmed (its line cut short as it went: it goes no second time); a
refusal as the protocol's error for its reason
\(`romacs-agent-submit-refusals')."
  (cond ((plist-get answer :reason)
         (append (list 'error) (or (cdr (assq (plist-get answer :reason) romacs-agent-submit-refusals))
                                   (cdr (assq 'owner-unavailable romacs-agent-submit-refusals)))
                 (list (plist-get answer :message))))
        ((eq (plist-get answer :status) 'unconfirmed) (romacs-agent-rpc-object "state" "unconfirmed"))
        ((plist-get answer :queued) (romacs-agent-rpc-object "state" "queued" "queued" (plist-get answer :queued)))
        ;; A slash command ran: what it said goes with it.
        ((plist-get answer :command)
         (apply #'romacs-agent-rpc-object "state" "written" "command" (plist-get answer :command)
                (and (plist-get answer :message) (list "message" (plist-get answer :message)))))
        (t (romacs-agent-rpc-object "state" "written"))))

(defun romacs-agent-service--send (rpc params)
  "`agents/send': the user's TEXT to session ID, MODE now (into the turn
under way, when one runs), steer (the same), next (once it ends) or
interrupt (first of what waits, the turn under way interrupted), as
`romacs-agent-submit' admits a draft, under its DRAFTID (a fresh one
when it names none) kept per caller: a draft sent again under its id is
sent once while this editor runs."
  (romacs-agent-service--command
   rpc "agents/send" params
   (lambda ()
     (let ((scope (romacs-agent-service--peer-key (romacs-agent-rpc-data rpc)))
           (images (gethash "images" params)))
       (lambda (respond)
         (romacs-agent--submit-draft
          scope (gethash "id" params)
          (list :draft-id (gethash "draftId" params (romacs-agent--uuid))
                :kind (cdr (assoc (gethash "mode" params) romacs-agent-submit-modes))
                :text (gethash "text" params) :attachments (if (vectorp images) (append images nil) images))
          (lambda (answer) (funcall respond (romacs-agent-service--submitted answer)))))))))

(defun romacs-agent-service--interrupt (rpc params)
  "`agents/interrupt': session ID's turn under way interrupted."
  (romacs-agent-service--command
   rpc "agents/interrupt" params
   (lambda ()
     (condition-case err
         (progn (romacs-agent-interrupt (romacs-agent-service--live-session params))
                (romacs-agent-rpc-object "state" "written"))
       (user-error (romacs-agent-service--fail -32012 "not-live" (error-message-string err)))))))

(defun romacs-agent-service--selection (session params)
  "What `agents/select''s PARAMS ask SESSION to run on, (PROVIDER MODEL
EFFORT): each one named, else as SESSION runs now; under another account
than its own, that account's own model and effort where none is named."
  (let* ((named (lambda (key) (let ((value (gethash key params))) (and (stringp value) (not (string-empty-p value)) value))))
         (wanted (romacs-agent--wanted session))
         (provider (or (funcall named "provider") (plist-get wanted :provider)))
         (own (equal provider (plist-get wanted :provider))))
    (list provider (or (funcall named "model") (and own (plist-get wanted :model)))
          (or (funcall named "effort") (and own (plist-get wanted :effort))))))

(defun romacs-agent-service--select (rpc params)
  "`agents/select': session ID run on MODEL at EFFORT under PROVIDER
\(`romacs-agent-service--selection'): within its harness from its next turn
on, another harness's in a new conversation briefed on this one, now when
it is idle, else once its turn ends (`romacs-agent-run-on').  Its state:
written, queued while a harness switch waits for the turn's end, or
unchanged when it runs on that already."
  (romacs-agent-service--command
   rpc "agents/select" params
   (lambda ()
     (let ((session (romacs-agent-service--live-session params)))
       (condition-case err
           (romacs-agent-rpc-object
            "state" (pcase (apply #'romacs-agent-run-on session
                                  (append (romacs-agent-service--selection session params)
                                          ;; A switch failing later is said in its chat.
                                          (list nil (romacs-agent-renew--told session "Switch"))))
                      ('nil "unchanged") ('soon "queued") (_ "written")))
         (user-error (romacs-agent-service--fail -32602 "bad-params" (error-message-string err))))))))

(defun romacs-agent-service--settle (rpc params)
  "`agents/settle': settle session ID when ON is true, else bring it back,
loaded or not, as the board does (`romacs-agent-log-settle-recorded').  Its
state: applied, or unknown when there is no such session; and the
list's revision once its row is made again."
  (romacs-agent-service--command
   rpc "agents/settle" params
   (lambda ()
     (let ((id (gethash "id" params)) (on (gethash "on" params)))
       (unless (and (stringp id) (memq on '(t :false)))
         (romacs-agent-service--fail -32602 "bad-params" "Settle takes an id and on, true or false"))
       (let ((applied (romacs-agent-log-settle-recorded id (eq on :false))))
         (when applied
           (push id romacs-agent-service--dirty)
           (romacs-agent-service--refresh))
         (romacs-agent-rpc-object "state" (if applied "applied" "unknown")
                                  "revision" (romacs-agent-service--list-revision romacs-agent-service--list)))))))

(defun romacs-agent-service--rename (rpc params)
  "`agents/rename': name session ID TITLE (`romacs-agent-rename').
Its state: applied, or unknown when there is no such session; and the
list's revision once its row is made again."
  (romacs-agent-service--command
   rpc "agents/rename" params
   (lambda ()
     (let* ((id (gethash "id" params))
            (raw (gethash "title" params))
            (title (and (stringp raw) (string-trim raw))))
       (unless (and (stringp id) title (not (string-empty-p title)))
         (romacs-agent-service--fail -32602 "bad-params" "Rename takes an id and a non-empty title"))
       (let ((applied (and (romacs-agent-get id)
                           (progn (romacs-agent-rename id title) t))))
         (when applied
           (push id romacs-agent-service--dirty)
           (romacs-agent-service--refresh))
         (romacs-agent-rpc-object "state" (if applied "applied" "unknown")
                                  "revision" (romacs-agent-service--list-revision romacs-agent-service--list)))))))

(defun romacs-agent-service--asked-by (session handle)
  "The harness's id of what SESSION waits on that HANDLE (a table) names,
and its approval event, or nil."
  (let ((found nil))
    (maphash (lambda (id asked)
               (let ((own (romacs-agent-service--request-handle asked)))
                 (when (and (equal (gethash "id" own) (gethash "id" handle)) (equal (gethash "run" own) (gethash "run" handle)))
                   (setq found (cons id (romacs-agent-service--request-event asked))))))
             (romacs-agent-service--requests session))
    found))

(defun romacs-agent-service--given-answers (event answers)
  "ANSWERS, a table of question id to {options, text}, as the harness
takes them for EVENT's questions: ((QUESTION . ANSWER) ...)."
  (cl-loop for (text . props) in (plist-get event :questions) for q from 1
           for given = (and (hash-table-p answers) (gethash (format "q%d" q) answers))
           when (hash-table-p given)
           collect (cons text (string-join
                               (append (cl-loop for option across (or (gethash "options" given) [])
                                                for index = (and (stringp option) (string-prefix-p "o" option)
                                                                 (string-to-number (substring option 1)))
                                                for label = (and index (> index 0) (nth (1- index) (plist-get props :options)))
                                                when label collect label)
                                       (let ((free (gethash "text" given))) (and (stringp free) (list free))))
                               ", "))))

(defun romacs-agent-service--answer-request (rpc params)
  "`agents/answer': session ID's request HANDLE answered: DECISION allow
or deny, SCOPE once or session, REASON told the agent when it denies,
ANSWERS to its questions.  A request is answered once
\(`romacs-agent-respond'): a second answer, a policy's too, finds it gone."
  (romacs-agent-service--command
   rpc "agents/answer" params
   (lambda ()
     (let* ((session (romacs-agent-service--live-session params)) (handle (gethash "handle" params))
            (decision (gethash "decision" params)) (scope (gethash "scope" params)) (reason (gethash "reason" params))
            (asked (and (hash-table-p handle) (romacs-agent-service--asked-by session handle))))
       (unless (member decision '("allow" "deny"))
         (romacs-agent-service--fail -32602 "bad-params" "decision allow or deny"))
       (unless asked
         (romacs-agent-service--fail -32011 "request-gone" "That request is answered, settled or gone"))
       (condition-case err
           (progn
             (romacs-agent-respond
              session (car asked)
              (and (equal decision "allow")
                   (let ((answers (romacs-agent-service--given-answers (cdr asked) (gethash "answers" params))))
                     (cond (answers (list :answers answers)) ((equal scope "session") (list :always t)) (t t))))
              (and (stringp reason) reason) (romacs-agent-service--actor rpc))
             (romacs-agent-rpc-object "state" "written"))
         (user-error (romacs-agent-service--fail -32011 "request-gone" (error-message-string err)))
         (error (romacs-agent-service--fail -32012 "not-live" (error-message-string err))))))))

;;; Starting sessions

(defun romacs-agent-service--start (rpc params)
  "`agents/start': a session started in directory CWD under PROVIDER
\(an instance's name; the default by default), with MODEL, EFFORT,
TITLE and PARENT when given, sent PROMPT when given.  Its host runs in a
unit of its own, never untracked.  Its id is kept once it is made, so a
repeat after the service stops names it."
  (romacs-agent-service--command
   rpc "agents/start" params
   (lambda ()
     (let* ((get (lambda (key) (let ((value (gethash key params))) (and (stringp value) (not (string-empty-p value)) value))))
            (cwd (funcall get "cwd")) (progress romacs-agent-service--progress))
       (unless (and cwd (file-name-absolute-p cwd) (file-directory-p cwd))
         (romacs-agent-service--fail -32602 "bad-params" "cwd, a directory on the agents' host"))
       ;; Its id made, and kept, before anything of it is: a repeat after a
       ;; stop names it, whatever came of its start.
       (let ((id (romacs-agent--uuid)))
         (lambda (finish)
           (funcall progress (romacs-agent-rpc-object "state" "unknown" "id" id "milestone" "allocated")
                    (lambda (answer)
                      (let ((result
                               (if (not (equal answer '(ok t)))
                                   (list 'error -32603 "internal" "Its id was not kept: not started")
                                 (condition-case err
                                     (let ((session (romacs-agent-start
                                                     cwd (funcall get "prompt") (funcall get "title") (funcall get "provider")
                                                     (append (list :id id :tracked t)
                                                             (and (funcall get "model") (list :model (funcall get "model")))
                                                             (and (funcall get "effort") (list :effort (funcall get "effort")))
                                                             (and (funcall get "parent") (list :parent (funcall get "parent")))))))
                                       ;; Its host started, or waited for: answered as its
                                       ;; launch comes out.
                                       (romacs-agent-service--launched session finish (+ (float-time) romacs-agent-start-deadline))
                                       'later)
                                   (user-error (list 'error -32602 "bad-params" (error-message-string err)))
                                   ((error quit) (list 'error -32603 "internal" (error-message-string err)))))))
                        (unless (eq result 'later) (funcall finish result)))))))))))

(defun romacs-agent-service--launched (session finish deadline)
  "Call FINISH with how SESSION's start came out: written once its host
runs (a per-turn session's at once), refused once it is unstarted, still
queued at DEADLINE (a repeat then reads it again,
`romacs-agent-service--kept-result')."
  (pcase (romacs-agent-service--launch-state session)
    ('waiting
     (if (> (float-time) deadline)
         (funcall finish (romacs-agent-rpc-object "state" "queued" "id" (romacs-agent-id session)))
       (run-at-time 0.2 nil #'romacs-agent-service--launched session finish deadline)))
    (outcome (funcall finish outcome))))

(defun romacs-agent-service--launch-state (session)
  "How SESSION's start comes out: written, refused, or `waiting'."
  (let ((id (romacs-agent-id session)))
    (cond ((or (romacs-agent-unit session) (romacs-agent--per-turn-p session))
           (romacs-agent-rpc-object "state" "written" "id" id))
          ((memq (romacs-agent-state session) '(unstarted ended))
           (list 'error -32012 "not-live"
                 (format "Session %s did not start: %s" id (or (romacs-agent-reply session) "its host did not"))))
          (t 'waiting))))

(provide 'romacs-agent-service-commands)
;;; romacs-agent-service-commands.el ends here
