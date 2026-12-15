;;; romacs-agent-rows-output.el --- Read and summarize tool output -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The chat and tool renderers share one bound on how much of an answer
;; to inspect.  Summaries describe the answer and leave its text intact.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'romacs-agent-ui-marks)

;;; Bounded text

(defconst romacs-agent-rows-read-limit (* 1024 1024)
  "The most characters of a tool's output the chat reads on the main VM.
A longer output is read at its first or last this many only, and its
row says its size, not what its renderer would read in it: drawing a
call costs the same however much it answered.  RET shows all of it.")

(defun romacs-agent-rows-readable-p (text)
  "Whether TEXT is short enough for the chat to read whole
\(`romacs-agent-rows-read-limit')."
  (or (not (stringp text)) (<= (length text) romacs-agent-rows-read-limit)))

(defun romacs-agent-rows-clip (text)
  "TEXT as far as the chat reads it: whole, or its first
`romacs-agent-rows-read-limit' characters."
  (if (romacs-agent-rows-readable-p text) text (substring text 0 romacs-agent-rows-read-limit)))

(defun romacs-agent-rows-size (text)
  "How long TEXT is, as a row says it: \"9.7M characters\"."
  (format "%s characters" (file-size-human-readable (length text) 'si)))

(defun romacs-agent-rows--line (text)
  "TEXT's first line that says something, trimmed: read from its start,
no further than its first 4096 characters."
  (let* ((text (or text ""))
         (head (substring text 0 (min (length text) 4096)))
         (from (if (string-match "\\`[ \t\n\r]*" head) (match-end 0) 0)))
    (string-trim (substring head from (string-search "\n" head from)))))

(defun romacs-agent-rows--lines (text)
  "How many lines TEXT spans, a string's, 0 for none; past
`romacs-agent-rows-read-limit', how many its first part spans."
  (if (or (not (stringp text)) (string-empty-p text)) 0
    (with-temp-buffer
      (insert (romacs-agent-rows-clip text))
      (max 1 (count-lines (point-min) (point-max))))))

(defun romacs-agent-rows--plural (n word)
  (format "%d %s%s" n word (if (= n 1) "" "s")))

(defun romacs-agent-rows-extent (text)
  "How much TEXT holds, as a row says it: its lines, or its size past
`romacs-agent-rows-read-limit'."
  (if (romacs-agent-rows-readable-p text)
      (romacs-agent-rows--plural (romacs-agent-rows--lines text) "line")
    (romacs-agent-rows-size text)))

(defun romacs-agent-rows-glimpse (text limit &optional width blanks)
  "TEXT's first LIMIT lines, and how many lines it
spans without its trailing BLANKS (characters, line breaks unless
given): (LINES . COUNT).  WIDTH, when given, cuts each line to as many
characters, read no further.  TEXT is read as `romacs-agent-rows-clip'
has it, walked by the buffer's own motion, never split whole in Lisp;
past the bound COUNT is nil."
  (with-temp-buffer
    (insert (romacs-agent-rows-clip text))
    (skip-chars-backward (or blanks "\n"))
    (narrow-to-region (point-min) (point))
    (let ((count (count-lines (point-min) (point-max)))
          (cut (lambda (start end) (buffer-substring start (if width (min end (+ start width)) end)))))
      (goto-char (point-min))
      (cons (cl-loop repeat (min limit count)
                     collect (prog1 (funcall cut (line-beginning-position) (line-end-position))
                               (forward-line 1)))
            (and (romacs-agent-rows-readable-p text) count)))))

;;; JSON records

(defun romacs-agent-rows--get (table key)
  "TABLE's KEY when TABLE is a hash table, whatever it holds, else nil."
  (and (hash-table-p table) (gethash key table)))

(defun romacs-agent-rows--field (table key)
  "TABLE's KEY when TABLE is a hash table and KEY holds a string."
  (let ((value (romacs-agent-rows--get table key)))
    (and (stringp value) value)))

(defun romacs-agent-rows--json-value (output)
  "Decode OUTPUT when it fits the read limit, treating false and null as nil."
  (when (and (stringp output) (romacs-agent-rows-readable-p output))
    (ignore-errors (json-parse-string output :null-object nil :false-object nil))))

(defun romacs-agent-rows--json (output)
  "OUTPUT read as a JSON object, or nil; unread past
`romacs-agent-rows-read-limit'."
  (let ((value (romacs-agent-rows--json-value output)))
    (and (hash-table-p value) value)))

(defun romacs-agent-rows--records (output key)
  "Return the object records from OUTPUT's JSON array at KEY, in order."
  (let ((items (romacs-agent-rows--get (romacs-agent-rows--json output) key)))
    (and (vectorp items) (seq-filter #'hash-table-p items))))

;;; Details and summaries

(defun romacs-agent-rows--dim (text)
  (propertize text 'face 'romacs-agent-dim))

(defun romacs-agent-rows--value-words (value)
  "Describe JSON VALUE in the details of a tool's answer."
  (cond ((stringp value)
         (if (string-search "\n" value)
             (concat "\n" (replace-regexp-in-string "^" "  " (string-trim-right value)))
           value))
        ((numberp value) (number-to-string value))
        ((eq value t) "yes")
        ((vectorp value)
         (if (cl-every (lambda (item) (or (stringp item) (numberp item))) value)
             (mapconcat (lambda (item) (format "%s" item)) value ", ")
           (format "%d items" (length value))))
        ((hash-table-p value) (format "%d fields" (hash-table-count value)))))

(defun romacs-agent-rows-words (output)
  "OUTPUT, a tool's answer, as words: a JSON object's keys and values a
line each (a text of several lines in full under its key, a list as its
items, or how many when they are records), any other text as it is."
  (if-let* ((record (romacs-agent-rows--json output)))
      (string-join
       (cl-loop for key being the hash-keys of record using (hash-values value)
                for said = (romacs-agent-rows--value-words value)
                when (and said (not (string-empty-p said)))
                collect (concat (romacs-agent-rows--dim (concat key "  ")) said))
       "\n")
    (or output "")))

(defun romacs-agent-rows--record-said (record)
  "What RECORD, a JSON object a call answered, came to: its status or
state and its title, name or id, else how many fields it has."
  (let ((state (or (romacs-agent-rows--field record "status") (romacs-agent-rows--field record "state")))
        (what (seq-some (lambda (key) (romacs-agent-rows--field record key)) '("title" "name" "id"))))
    (if (or state what)
        (string-join (delq nil (list state (and what (truncate-string-to-width (romacs-agent-rows--line what) 48 nil nil "…"))))
                     " · ")
      (romacs-agent-rows--plural (hash-table-count record) "field"))))

(defun romacs-agent-rows--text-said (output)
  "What OUTPUT, a text, came to: its one line's first clause, without the
tool's own name the row says already; else how many lines."
  (let ((count (romacs-agent-rows--lines output)))
    (if (/= count 1) (romacs-agent-rows--plural count "line")
      (let ((line (romacs-agent-rows--line output)))
        (truncate-string-to-width (string-trim (car (split-string (substring line 0 (min (length line) 200)) " *[(;]")))
                                  48 nil nil "…")))))

(defun romacs-agent-rows-outcome (output)
  "What OUTPUT, a call's answer, came to as a row says it after the call,
after a dim dot: a JSON object's error, in the error face; else its
status or state and its title, name or id, else how many fields it has;
a list's length; a text's one line, else how many lines; nothing for no
output."
  (if (not (romacs-agent-rows-readable-p output))
      (romacs-agent-rows--dim (concat " · " (romacs-agent-rows-size output)))
    (let* ((value (and (stringp output) (string-match-p "\\`[ \t\n]*[[{]" output)
                       (romacs-agent-rows--json-value output)))
           (error (romacs-agent-rows--field value "error"))
           (said (cond (error nil)
                       ((hash-table-p value) (romacs-agent-rows--record-said value))
                       ((vectorp value) (romacs-agent-rows--plural (length value) "item"))
                       ((or (not (stringp output)) (not (string-match-p "[^ \t\n\r]" output))) nil)
                       (t (romacs-agent-rows--text-said output)))))
      (cond (error (concat (romacs-agent-rows--dim " · ") (propertize (romacs-agent-rows--line error) 'face 'romacs-agent-error)))
            ((or (null said) (string-empty-p said)) "")
            (t (romacs-agent-rows--dim (concat " · " said)))))))

(provide 'romacs-agent-rows-output)
;;; romacs-agent-rows-output.el ends here
