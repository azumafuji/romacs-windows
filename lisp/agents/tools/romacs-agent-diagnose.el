;;; romacs-agent-diagnose.el --- What an agent's failed Lisp likely means -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Agents write Elisp from GNU habits.  When an agent's romacs_eval
;; fails, its answer is the error's message and then the error as data,
;; one JSON line (`romacs-agent-diagnose-text'): the error's symbol and
;; data, the failing form, the frames from the signal out to the call
;; (each function and its arguments, printed short, a secret's redacted),
;; and, when the error matches a pattern agents fall into
;; (`romacs-agent-diagnose-patterns'), its likely cause, the next step
;; the Romacs way, and the `romacs-dev-guide' query that says more.
;;
;; The frames are kept as the signal is made, before anything unwinds
;; (`romacs-agent-diagnose-call'), and only of a signal no handler of the
;; agent's own code takes.  Lexical frames carry no locals here, so the
;; data says so rather than give none.  romacs_debug_inspect, the busy
;; evaluator's stack, is answered by the relay and the VM, not here.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-absent)
(require 'romacs-agent-budget)

(defconst romacs-agent-diagnose--frame-limit 12
  "The frames an error's data shows, innermost first.")

(defconst romacs-agent-diagnose--bytes 8192
  "The most bytes a diagnosis's JSON line takes: past them, its outer
frames go first, then all of them.")

(defconst romacs-agent-diagnose--answer-bytes 131072
  "The most bytes an answer may take as JSON, as `romacs-mcp--output-limit'
sends one: a message that leaves no room for its diagnosis goes alone.")

(defconst romacs-agent-diagnose--envelope-bytes 3072
  "Bytes an answer's JSON-RPC envelope may take beside its text: the
wrapper and a request id of up to 1024 bytes (`romacs-mcp--id-limit').")

(defconst romacs-agent-diagnose--waits
  '(sleep-for sit-for accept-process-output call-process call-process-region
    process-file romacs--call-process-run)
  "The functions a call waits in synchronously, holding the main VM.")

(defconst romacs-agent-diagnose--secret
  "auth-source\\|password\\|passwd\\|secret\\|token\\|api[_-]?key\\|credential"
  "What makes a printed argument a secret, redacted, in any case.")

(defvar romacs-agent-diagnose--frames nil
  "The frames of the last signal that left the agent's code, as
`romacs-agent-diagnose--frames-of' prints them.")

(defun romacs-agent-diagnose--secret-p (text)
  "Whether TEXT reads as a secret (`romacs-agent-diagnose--secret')."
  (let ((case-fold-search t)) (string-match-p romacs-agent-diagnose--secret text)))

(defun romacs-agent-diagnose--print (value)
  "VALUE printed short, a long string cut before it is printed, or
redacted when it reads as a secret."
  (let* ((print-length 6) (print-level 3) (print-escape-newlines t)
         (value (if (and (stringp value) (> (length value) 100)) (substring value 0 100) value))
         (text (truncate-string-to-width (prin1-to-string value) 100 nil nil "...")))
    (if (romacs-agent-diagnose--secret-p text) "<redacted>" text)))

(defun romacs-agent-diagnose--print-all (values)
  "VALUES each printed (`romacs-agent-diagnose--print'), and a value that
follows a key that reads as a secret, a symbol (:token SECRET) or a
string (\"token\" SECRET), redacted."
  (let ((secret nil))
    (mapcar (lambda (value)
              (prog1 (if secret "<redacted>" (romacs-agent-diagnose--print value))
                (setq secret (and (or (symbolp value) (stringp value))
                                  (romacs-agent-diagnose--secret-p (format "%s" value))))))
            values)))

(defun romacs-agent-diagnose--frames-of (frames)
  "FRAMES (`backtrace-frames') from the signal out to the agent's code's
call, each (FUNCTION . ARGUMENTS) printed: the recorder's frame dropped,
and the evaluation's own (`romacs-mcp-eval-string', the budget's) cut.
A function whose name reads as a secret has its arguments redacted."
  (cl-loop for (_evald function arguments) in (cdr frames)
           for name = (if (symbolp function) function (romacs-agent-diagnose--print function))
           until (memq name '(romacs-mcp-eval-string romacs-agent-diagnose--run))
           collect (cons name (if (romacs-agent-diagnose--secret-p (format "%s" name)) (list "<redacted>")
                                (romacs-agent-diagnose--print-all (seq-take arguments 6))))
           into kept
           finally return (seq-take (if (eq (car (car (last kept))) 'eval) (butlast kept) kept)
                                    romacs-agent-diagnose--frame-limit)))

(defun romacs-agent-diagnose--record (_err)
  "Keep the frames of the signal being made (`romacs-agent-diagnose--frames'):
none when they cannot be read, as the signal must go on as it was."
  (setq romacs-agent-diagnose--frames
        (ignore-errors (romacs-agent-diagnose--frames-of (backtrace-frames #'romacs-agent-diagnose--record)))))

(defun romacs-agent-diagnose--run (run)
  "Call RUN, keeping the frames of a signal that leaves it."
  (handler-bind (((error quit) #'romacs-agent-diagnose--record))
    (funcall run)))

;;; The patterns

(defun romacs-agent-diagnose--deadline (err frames)
  "A call past its budget: a synchronous wait on its stack held the main
VM, or, with none there, the work itself took that long."
  (when (eq (car err) 'romacs-agent-deadline)
    (if-let* ((wait (cl-find-if (lambda (frame) (memq (car frame) romacs-agent-diagnose--waits))
                                frames)))
        (list :cause (format "a synchronous wait in `%s' held the main VM past budgetMs" (car wait))
              :next "start a timer (run-at-time), a process sentinel or a worker VM (isolate-spawn), \
return at once, and read its result in a later call"
              :guide "sleep-for")
      (list :cause "the code computed past budgetMs on the main VM, with no wait on its stack"
            :next "run the work in a worker VM (isolate-spawn), or in chunks from timers (run-at-time), \
and read its result in a later call; or give it a larger budgetMs"
            :guide "isolate-spawn"))))

(defun romacs-agent-diagnose--absent (err _frames)
  "A GNU primitive Romacs leaves out by design (`romacs-absent-functions')."
  (when-let* (((memq 'void-function (get (car err) 'error-conditions)))
              (instead (alist-get (cadr err) romacs-absent-functions)))
    (list :cause (format "`%s' is absent from Romacs by design" (cadr err))
          :next instead :guide (symbol-name (cadr err)))))

(defun romacs-agent-diagnose--argument (string)
  "STRING as a step's argument: printed when short and no secret, else
a placeholder, so a step never echoes more than it shows."
  (let ((shown (romacs-agent-diagnose--print string)))
    (if (or (> (length string) 80) (equal shown "<redacted>")) "ID-OR-TITLE" shown)))

(defun romacs-agent-diagnose--session-type (err _frames)
  "A session's id or title given where its record is wanted."
  (when (and (eq (car err) 'wrong-type-argument) (eq (cadr err) 'romacs-agent)
             (stringp (nth 2 err)))
    (list :cause "a session's id or title was given where its record (a `romacs-agent') is wanted"
          :next (let ((name (romacs-agent-diagnose--argument (nth 2 err))))
                  (format "(romacs-agent-find %s) gives the record; (romacs-agent-info %s) the session as a plist"
                          name name))
          :guide "romacs-agent-find")))

(defun romacs-agent-diagnose--agent-internal (err _frames)
  "A session reader that is internal, renamed or never existed."
  (when (and (eq (car err) 'void-function) (symbolp (cadr err))
             (string-prefix-p "romacs-agent-" (symbol-name (cadr err))))
    (list :cause (format "`%s' is no function here: an agent internal renamed, or one that never existed"
                         (cadr err))
          :next "read sessions through the public API: (romacs-agent-list), (romacs-agent-find SESSION), \
\(romacs-agent-info SESSION) with :id :title :state :provider :model :cwd :parent :conversation"
          :guide "romacs-agent-info")))

(defun romacs-agent-diagnose--library (symbol)
  "The library whose name is the longest `-' prefix of SYMBOL's that
names one, when it is not loaded (no feature, no `load-history' entry),
else nil."
  (let ((parts (split-string (symbol-name symbol) "-" t)) found)
    (while (and parts (not found))
      (let ((name (string-join parts "-")))
        (when (locate-library name)
          (setq found (if (or (featurep (intern name))
                              (load-history-filename-element (load-history-regexp name)))
                          'loaded name))))
      (setq parts (butlast parts)))
    (and (stringp found) found)))

(defun romacs-agent-diagnose--unloaded (err _frames)
  "A function of a library not loaded yet: a missing `require'."
  (when-let* (((memq (car err) '(void-function invalid-function)))
              ((symbolp (cadr err)))
              ((cadr err))
              (library (romacs-agent-diagnose--library (cadr err))))
    (list :cause (format "`%s' is likely defined by the library %s, which is not loaded" (cadr err) library)
          :next (format "(require '%s) first" library)
          :guide (symbol-name (cadr err)))))

(defun romacs-agent-diagnose--not-a-function (err _frames)
  "A macro or a non-function called as a function."
  (when (and (eq (car err) 'invalid-function) (null (cadr err)))
    (list :cause "something called is not a function: a macro given to funcall, apply or mapcar, \
or a list or number first in a call"
          :next "write a macro as a form, (MACRO ...), or wrap it in a lambda; check the car of the failing form")))

(defvar romacs-agent-diagnose-patterns
  '(romacs-agent-diagnose--deadline romacs-agent-diagnose--absent romacs-agent-diagnose--session-type
    romacs-agent-diagnose--agent-internal romacs-agent-diagnose--unloaded
    romacs-agent-diagnose--not-a-function)
  "Functions that say what an agent's failed Lisp likely means, the first
to answer wins: each called with the error (SYMBOL . DATA) and its frames
\((FUNCTION . PRINTED-ARGUMENTS) ..., innermost first), returning nil or a
plist of :cause, :next (the Romacs way) and :guide (a `romacs-dev-guide'
query).")

;;; The diagnosis

(defun romacs-agent-diagnose--form (err frames)
  "The failing form of ERR, printed: the call of a missing function,
else the innermost call on FRAMES but `signal'."
  (if (and (memq (car err) '(void-function romacs-absent-by-design)) (symbolp (cadr err)))
      (format "(%s ...)" (cadr err))
    (when-let* ((frame (cl-find-if-not (lambda (frame) (eq (car frame) 'signal))
                                       frames)))
      (format "(%s)" (string-join (cons (format "%s" (car frame)) (cdr frame)) " ")))))

(defun romacs-agent-diagnose (err &optional frames)
  "What ERR, an error (SYMBOL . DATA) an agent's Lisp failed with, likely
means, as a plist: :error, :data, :form, :frames, :cause, :next, :guide.
FRAMES are its frames, (FUNCTION . PRINTED-ARGUMENTS) innermost first;
:data and :form are printed short, a secret's redacted.  :cause, :next
and :guide come from the first of `romacs-agent-diagnose-patterns' that
knows ERR, nil when none does: a call past its budget (a synchronous
wait, or work), a GNU primitive absent by design, a session's id or
title passed where its record is wanted, an agent internal that is not
there, a missing `require', a macro called as a function."
  (let ((found (cl-some (lambda (pattern) (funcall pattern err frames)) romacs-agent-diagnose-patterns)))
    (list :error (car err) :data (romacs-agent-diagnose--print-all (cdr err))
          :form (romacs-agent-diagnose--form err frames) :frames frames
          :cause (plist-get found :cause) :next (plist-get found :next) :guide (plist-get found :guide))))

(defun romacs-agent-diagnose--json (err found frames)
  "The diagnosis FOUND of ERR (`romacs-agent-diagnose'), with FRAMES, as
one line of JSON text, its Unicode decoded."
  (let ((guide (plist-get found :guide)))
    (decode-coding-string
     (json-serialize
      (list :error (symbol-name (car err)) :data (vconcat (plist-get found :data))
            :failingForm (or (plist-get found :form) :null)
            :frames (vconcat (mapcar (lambda (frame) (list :fn (format "%s" (car frame)) :args (vconcat (cdr frame))))
                                     frames))
            :locals "unavailable: lexical frames carry none"
            :likelyCause (or (plist-get found :cause) :null)
            :nextStep (or (plist-get found :next) :null)
            :devGuideQuery (if guide (format "(romacs-dev-guide %S)" guide) :null))
      :null-object :null :false-object :false)
     'utf-8)))

(defun romacs-agent-diagnose-text (err frames)
  "ERR's message, then its diagnosis (`romacs-agent-diagnose' of ERR
and FRAMES) as one line of JSON, as a failed romacs_eval answers.  The
line keeps within `romacs-agent-diagnose--bytes', its outer frames
dropped first; a message too long to leave room for it goes alone."
  (let* ((found (romacs-agent-diagnose err frames))
         (said (error-message-string err))
         (frames (plist-get found :frames))
         (line (romacs-agent-diagnose--json err found frames)))
    (while (and frames (> (string-bytes line) romacs-agent-diagnose--bytes))
      (setq frames (butlast frames) line (romacs-agent-diagnose--json err found frames)))
    (let ((text (concat said "\n" line)))
      (if (and (<= (string-bytes line) romacs-agent-diagnose--bytes)
               (< (+ (string-bytes (json-serialize text)) romacs-agent-diagnose--envelope-bytes)
                  romacs-agent-diagnose--answer-bytes))
          text
        said))))

(defun romacs-agent-diagnose-call (arguments run)
  "Call RUN within the budget ARGUMENTS give (`romacs-agent-budget-call'),
as romacs_eval runs an agent's code, and return its value.  An error that
leaves it is signalled again as an `error' whose message is its
diagnosis (`romacs-agent-diagnose-text'); a quit and a `user-error' go
on as they are."
  (let ((romacs-agent-diagnose--frames nil))
    (condition-case err
        (romacs-agent-budget-call arguments (lambda () (romacs-agent-diagnose--run run)))
      (user-error (signal (car err) (cdr err)))
      ;; A diagnosis that fails to be made never hides the error.
      (error (signal 'error (list (or (ignore-errors (romacs-agent-diagnose-text err romacs-agent-diagnose--frames))
                                      (error-message-string err))))))))

(provide 'romacs-agent-diagnose)
;;; romacs-agent-diagnose.el ends here
