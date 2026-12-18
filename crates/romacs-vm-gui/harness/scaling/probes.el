;;; probes.el --- scaling probes: one workload at size N and k*N  -*- lexical-binding: t -*-

;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; scaling_live.py runs each probe of `scaling-probes' in a fresh session
;; at N and at K*N and compares the work by the evaluating thread's
;; instruction count (`romacs-instructions'): its empirical exponent,
;; log(work(K*N) / work(N)) / log(K), must stay within the probe's
;; budget.  A probe holds a growing collection of one subsystem, at sizes
;; real sessions reach.
;;
;; A probe is (scaling-probe NAME :n N [:k K] [:budget B] [:known TICKET]
;; [:gui t] [:steps R] :setup FORM :body FORM):
;;   :setup  runs uncounted with `n' bound; its value is `it' in :body.
;;   :body   the counted work at size `n'.  A batch probe's body runs once
;;           with collection held off, so where a collection lands does
;;           not decide the count (one that counts on collections wraps
;;           itself in `scaling-collecting'); a :gui probe's body is one step, run
;;           :steps R times from timers, each laid out by the host before
;;           the next, `i' bound to the step.
;;   :budget the largest exponent allowed (default 1.25: n log n).
;;   :slope  instead, the most instructions the work may grow by per unit
;;           of N, per step: (work(K*N) - work(N)) / ((K - 1) * N * steps).
;;           For a probe whose claim is that N costs nothing, where an
;;           exponent over total work moves whenever a fixed cost does.
;;   :known  a ticket naming a known super-linear cost: the probe still
;;           runs and reports, but over budget it is debt, not a failure.
;;   :ready  a GUI probe's condition for its next step, besides the host's
;;           redisplay of the step before: the chain waits for it, as it
;;           does for the redisplay, rather than for a time.
;;   :gap    how often, in seconds, a GUI probe looks for its step's
;;           redisplay (default 0.1).
;;   :idle   a GUI probe whose steps change nothing shown: each step's
;;           instructions are reported apart, and the harness counts the
;;           steps no paint followed (the host repaints for reasons of its
;;           own now and then), where any other probe's measurement is
;;           refused unless every step paints.
;;   :stack  also report how much native stack the body keeps
;;           (`romacs-native-stack-room' at `scaling-stack-mark' calls).
;;   :bytes  also report the bytes read recorded by the body
;;           (`scaling-bytes-add'): N and K*N must read the same positive
;;           byte count.
;;   :cleanup optional form run uncounted after :body with `n' and `it' bound.
;;
;; This file provides the probe macro, shared helpers, and runner.
;; Each probe lives in probes/NAME.el.
;;
;; Batch: romacs -Q --batch -l probes.el --eval '(scaling-run (quote NAME) N)'
;; prints one line, SCALING <json>.  Run `scaling-list' separately to discover
;; the probes.

;;; Code:

(require 'cl-lib)

(defvar scaling-probes nil
  "The probes, newest first: (NAME . PLIST).")

(defmacro scaling-probe (name &rest plist)
  "Define probe NAME from PLIST, its :setup, :body, :ready and :cleanup forms made functions."
  (let ((setup (plist-get plist :setup)) (body (plist-get plist :body))
        (ready (plist-get plist :ready)) (cleanup (plist-get plist :cleanup)))
    `(setf (alist-get ',name scaling-probes)
           (list ,@(cl-loop for (key value) on plist by #'cddr
                            unless (memq key '(:setup :body :ready :cleanup)) append (list key value))
                 :setup (lambda (n) (ignore n) ,setup)
                 :body (lambda (n it &optional i) (ignore n it i) ,body)
                 ,@(and ready `(:ready (lambda () ,ready)))
                 ,@(and cleanup `(:cleanup (lambda (n it) (ignore n it) ,cleanup)))))))

(defvar scaling-stack-marks nil
  "`romacs-native-stack-room' at each `scaling-stack-mark' of a body.")

(defun scaling-stack-mark ()
  "Record the native stack room here, for a :stack probe."
  (push (romacs-native-stack-room) scaling-stack-marks))

(defvar scaling-bytes nil
  "Total bytes read recorded by `scaling-bytes-add' during a :bytes probe, or nil.")

(defun scaling-bytes-add (bytes)
  "Add BYTES read during a :bytes probe's body."
  (setq scaling-bytes (+ (or scaling-bytes 0) bytes)))

(defmacro scaling-collecting (&rest body)
  "Run BODY with collections paced as outside the runner's binding, which
holds every collection off, minors too: for a body that counts on them."
  `(let ((gc-cons-threshold (default-toplevel-value 'gc-cons-threshold))
         (gc-cons-percentage (default-toplevel-value 'gc-cons-percentage)))
     ,@body))

(defun scaling--names (prefix n)
  "N strings PREFIX-0 ... PREFIX-(N-1)."
  (let (names) (dotimes (i n) (push (format "%s-%d" prefix i) names)) (nreverse names)))

(defun scaling--card-order ()
  "Sort key-hint cards as an interactive session does, by Romacs's
`which-key-sort-order' (romacs-defaults sets it; a probe's session may
not run them)."
  (require 'which-key)
  (setq which-key-sort-order #'romacs-popup-key-order))

(defun scaling--card-command (i)
  "A command of its own, the I-th: a key-hint card shows one row for each
key bound to it, where keys bound to one command share a row."
  (defalias (intern (format "scaling-card-%d" i)) #'forward-char))

(defun scaling--lines-buffer (name n)
  "A buffer NAME of N numbered lines of prose."
  (with-current-buffer (get-buffer-create name)
    (erase-buffer)
    (dotimes (i n) (insert (format "line %d of some ordinary prose text, about sixty bytes\n" i)))
    (goto-char (point-min))
    (current-buffer)))

(defun scaling--file (n form-of)
  "A temporary .el file of N top-level forms, (FORM-OF I) the I-th."
  (let ((file (make-temp-file "scaling-" nil ".el")))
    (with-temp-file file
      (insert ";;; -*- lexical-binding: t -*-\n")
      (dotimes (i n) (prin1 (funcall form-of i) (current-buffer)) (insert "\n")))
    file))

(defun scaling--defun-form (i)
  "The I-th generated form: a defun with a body worth expanding, and every
thousandth a stack mark."
  (if (= (% i 1000) 999)
      '(scaling-stack-mark)
    `(defun ,(intern (format "scaling-f%d" i)) (x)
       (let ((a x) (b ,i))
         (setq a (if (> a 0) (* b 2) (- b 1)))
         (list a ,(format "s%d" i) '(q . ,i))))))

(defun scaling--candidates (n)
  "N file-like completion candidates."
  (let (names)
    (dotimes (i n)
      (push (format "src/module-%d/%s-%d.el" (% i 37) (nth (% i 5) '("abbrev" "buffer" "cabinet" "dired" "editor")) i)
            names))
    (nreverse names)))

;;;; User options (lisp/romacs/session/romacs-option.el)

(defun scaling--declare-options (prefix n)
  "Declare N integer options named from PREFIX in one group, and name them."
  (require 'romacs-option)
  (mapcar (lambda (name)
            (let ((option (intern name)))
              (custom-declare-variable option 0 "A scaling option." :type 'integer :group 'scaling-options)
              option))
          (scaling--names prefix n)))

;;;; Faces

;; A preview's save and restore: what it copies grows with the faces, and
;; with the frames that have faces of their own, and not with those that
;; show another's.
(defun scaling--preview-theme ()
  (deftheme scaling-candidate "One face.")
  (custom-theme-set-faces 'scaling-candidate '(highlight ((t :foreground "#102030")))))

(defun scaling--frames (n owned)
  "N child frames, OWNED ones with faces of their own."
  (unless (fboundp 'pgtk-register-dnd-targets) (defalias 'pgtk-register-dnd-targets #'ignore))
  (dotimes (_ n)
    (let ((frame (make-frame `((parent-frame . ,(selected-frame)) (visibility . nil) (minibuffer . nil)))))
      (when owned (set-face-attribute 'highlight frame :weight 'bold)))))

(defun scaling--preview-once (buffer)
  (romacs-theme-preview--session
    (romacs-theme-preview--show 'scaling-candidate))
  (with-current-buffer buffer (insert "x")))

;; N terminals open, each with a table of its own, which what is shown
;; must not walk: an ordinary buffer finds none, the last terminal opened
;; finds its own, and a face change makes it again.  Constant in N.
(defvar romacs-keeper-enabled)
(defun scaling--terminals (n)
  "N terminals, each shown once; the last.
In this process: what is measured is their display, not a keeper."
  (require 'romacs-term)
  (setq romacs-keeper-enabled nil)
  (dotimes (_ n) (romacs-term "/bin/cat") (redisplay t))
  (current-buffer))

;; A tab bar of N characters, each in a face of its own colour, so N rows
;; (each_distinct_face_in_the_tab_bar_is_published_once): found on each step, and made
;; again on each step after a face change.
(defun scaling--tab-bar (n)
  "A tab bar of N distinct faces, and a buffer to type in."
  (let* ((faces (mapcar #'intern (scaling--names "scaling-tab" n)))
         (row (let ((i 0))
                (mapconcat
                 (lambda (face)
                   (setq i (1+ i))
                   (custom-declare-face face `((t :foreground ,(format "#%06x" (* 7 i)))) "A scaling face." :group 'scaling)
                   (propertize "x" 'face face))
                 faces ""))))
    (defalias 'romacs--tab-bar-string (lambda () row))
    (modify-frame-parameters nil '((tab-bar-lines . 1)))
    (switch-to-buffer (get-buffer-create "scaling-tab"))))

;;;; Buffers, markers, overlays, text properties, undo

;;;; Lambda lists

;;;; Tree-sitter

;;;; Syntax summaries (crates/romacs-vm/src/syntax_index.rs)

(defun scaling--syntax-buffer (name n &optional lines)
  "A buffer NAME of N copies of LINES (C-like code by default), in a C
comment and string syntax, its summaries made by one parse to the end."
  (with-current-buffer (get-buffer-create name)
    (erase-buffer)
    (let ((table (make-char-table 'syntax-table)))
      (set-char-table-parent table (standard-syntax-table))
      (dolist (entry '((?/ . ". 124b") (?* . ". 23") (?\n . "> b") (?\" . "\"") (?\\ . "\\") (?# . "' 14") (?| . "\" 23bn")))
        (modify-syntax-entry (car entry) (cdr entry) table))
      (set-syntax-table table))
    (dotimes (i n)
      (insert (or lines (format "int f%d(int a) { /* (c */ return a + \"s(\" + %d; } // d {\n" i i))))
    (parse-partial-sexp (point-min) (point-max))
    (current-buffer)))

;;;; Windows

;;;; Symbols, hash tables, features

;;;; Loading and evaluating many forms

;;;; Completion

(defmacro scaling--completion-probe (name style &optional library)
  `(scaling-probe ,name :n 2000
     :setup (progn (require 'minibuffer) ,@(and library `((require ',library))) (scaling--candidates n))
     :body (let ((completion-styles '(,style)) (completion-ignore-case nil))
             (completion-all-completions "ed" it nil 2)
             (completion-try-completion "ed" it nil 2))))

;;;; Processes and timers

;;;; Input methods (read_char, crates/romacs-vm/src/command_loop/read_char.rs)

;;;; Pane headers (lisp/romacs/ui/romacs-pane-header.el)

(defvar scaling-mode-line-hook nil)

;;;; Redisplay (GUI: the host lays out each step's change)

;;;; Server clients and agent sessions (romacs-server.el, romacs-agent*.el)

(defun scaling--server ()
  "romacs-server.el's waiter index with its GNU advice, and no socket."
  (require 'romacs-server)
  (advice-add 'server-buffer-done :before #'romacs-server--buffer-done)
  (advice-add 'server-done :around #'romacs-server--done))

(defun scaling--agent ()
  "romacs-agent.el with a private state directory."
  (setenv "XDG_STATE_HOME" (make-temp-file "scaling-state-" t))
  (require 'romacs-agent))

;; The agent board over N projects of one session each, and over N roots in one project.
(defun scaling--agent-sessions (n project)
  (scaling--agent)
  (clrhash romacs-agent--sessions)
  (dotimes (i n)
    (let ((s (romacs-agent--make :id (format "%08d-proj" i) :harness 'claude :provider "claude"
                                 :title (format "session %d" i) :cwd (funcall project i)
                                 :last-time (+ 1e9 i) :state 'idle :turns 1)))
      (puthash (romacs-agent-id s) s romacs-agent--sessions)))
  (scaling--agent-board))

(defun scaling--agent-board ()
  "The agent board's buffer, not shown."
  (require 'romacs-agent-board)
  (romacs-agent-board--buffer))

;; The harnesses' history: N Claude Code transcripts in one configuration
;; directory, listed (stat only) once described, and listed and described anew.
(defun scaling--history (n)
  "A Claude Code configuration directory of N transcripts over 7 projects."
  (scaling--agent)
  (require 'romacs-agent-history)
  (let ((dir (make-temp-file "scaling-claude-" t)))
    (dotimes (i n)
      (let ((project (expand-file-name (format "projects/-tmp-project-%d" (% i 7)) dir)))
        (make-directory project t)
        (with-temp-file (expand-file-name (format "%08x-0000-4000-8000-%012x.jsonl" i i) project)
          (insert (format "{\"type\":\"user\",\"cwd\":\"/tmp/project-%d\",\"message\":{\"role\":\"user\",\"content\":\"task %d\"}}\n"
                          (% i 7) i)))))
    (setq romacs-agent-history-limit (max n 1)
          romacs-agent-history--descriptions (make-hash-table :test #'equal))
    dir))

(defmacro scaling--with-history-place (dir &rest body)
  "BODY with DIR as the only place history is kept."
  `(cl-letf (((symbol-function 'romacs-agent-history--places) (lambda () (list (list ,dir 'claude "claude" ,dir)))))
     ,@body))

;; The endpoint sweep over N sessions, N routes of sessions gone, N ended
;; editors' sockets and N earlier builds' directories: one pass each.
(defvar romacs-mcp--socket)
;; The history's places over N provider instances.
(defvar romacs-agent-providers)
;; The instances of N Lisp entries and T3's settings of N instances: one
;; read of the file, one name table, linear; read again (as after the file
;; changed) or kept from the last read.
(defun scaling--t3-instances (n)
  (scaling--agent)
  (require 'romacs-agent-t3)
  (let ((file (make-temp-file "scaling-t3-" nil ".json"))
        (instances (make-hash-table :test #'equal)))
    (dotimes (i n)
      (puthash (format "claudeAgent_%d" i)
               (romacs-mcp--object "driver" "claudeAgent" "displayName" (format "Claude %d" i)
                                   "config" (romacs-mcp--object "homePath" (format "/tmp/t3-claude-%d" i)
                                                                "launchArgs" "--chrome --x 'a b'"))
               instances))
    (with-temp-file file (insert (json-serialize (romacs-mcp--object "providerInstances" instances))))
    (cons (list 't3 :settings file)
          (cl-loop for i below n collect (cons (format "claude-lisp-%d" i) (format "/tmp/claude-config-%d" i))))))

;; T3's thread titles: a store of N threads read cold, read again after
;; its file changed (as its write-ahead log does), and kept (the read
;; skipped, 200 lookups).
(defun scaling--t3-store (n)
  (scaling--agent)
  (require 'romacs-agent-t3)
  (let* ((dir (make-temp-file "scaling-t3s-" t))
         (store (expand-file-name "statev2.sqlite" dir))
         (db (sqlite-open store)))
    (sqlite-execute db "create table orchestration_v2_projection_threads (thread_id text, title text)")
    (sqlite-execute db "create table orchestration_v2_projection_provider_threads (thread_id text, payload_json text, updated_at text, provider_instance_id text)")
    (sqlite-transaction db)
    (dotimes (i n)
      (sqlite-execute db "insert into orchestration_v2_projection_threads values (?, ?)" (list (format "t%d" i) (format "Title %d" i)))
      (sqlite-execute db "insert into orchestration_v2_projection_provider_threads values (?, ?, '1', 'claudeAgent')"
                      (list (format "t%d" i) (format "{\"nativeThreadRef\":{\"nativeId\":\"n%d\"}}" i))))
    (sqlite-commit db)
    (sqlite-close db)
    store))

;; A chat of N characters over a fixed 100 turns.
(defun scaling--big-chat (n)
  (scaling--agent)
  (let ((session (romacs-agent--make :id "scaling-big-chat" :harness 'claude :provider "claude" :title "big"
                                     :dir temporary-file-directory))
        (reply (concat (make-string (max 1 (/ n 100)) ?x) "\n")))
    (romacs-agent-show session)
    (dotimes (i 100)
      (let ((seq (* 10 i)) (id (format "m%d" i)))
        (romacs-agent-log--on-event session (list :type 'input :text "a prompt" :seq (+ seq 1) :last t))
        (romacs-agent-log--on-event session (list :type 'delta :text reply :message id :seq (+ seq 2) :last t))
        (romacs-agent-log--on-event session (list :type 'done :duration 1.0 :seq (+ seq 3) :last t))))
    (romacs-agent-log-chat session)))

;;;; Session images (lisp/romacs/session/restart/warm-restart.el)

(defun scaling--session (n)
  "N text buffers, and a private image directory."
  (require 'warm-restart)
  (setq warm-restart-directory (make-temp-file "scaling-images-" t))
  (dolist (name (scaling--names "scaling-session" n))
    (with-current-buffer (get-buffer-create name) (text-mode) (insert name "\nsecond line\n"))))

;; Motion and measurement in one long wrapped line of N words, around its
;; middle: a step's rows are laid out from the line's start, so the work
;; is linear in the line; a rescan per row would make it quadratic.
(defun scaling--wrapped-line (n word-wrap)
  "Show one line of N words, wrapped at words when WORD-WRAP; return its buffer."
  (switch-to-buffer (get-buffer-create "scaling-wrapped")) (erase-buffer)
  (dotimes (i n) (insert (format "word%d " i)))
  (insert "\n")
  (setq-local truncate-lines nil)
  (if word-wrap (visual-line-mode 1) (setq-local word-wrap nil))
  (goto-char (/ (point-max) 2))
  (current-buffer))

(defun scaling--wrapped-step (i)
  "Move vertically from the middle, to the visual line's ends, and measure."
  (goto-char (/ (point-max) 2))
  (vertical-motion (if (cl-evenp i) 3 -3))
  (end-of-visual-line)
  (beginning-of-visual-line)
  (window-text-pixel-size nil (line-beginning-position) (point)))

;;;; Fontsets (fontsets.rs, romacs_layout_input::fontset)

;; Each edit publishes, so a snapshot holds what the next edit touches, as
;; one edit per redisplay does: N disjoint rules, N alternatives on one
;; range, N fontsets each found by name, and an edit and a lookup among N
;; unrelated rules, N unrelated fontsets.
(defvar scaling--fontset-serial 0)
(defun scaling--fontset-name ()
  (format "-misc-fixed-medium-r-normal--0-0-0-0-c-0-fontset-p%d"
          (setq scaling--fontset-serial (1+ scaling--fontset-serial))))

;;;; Images (prim/leaf/graphics.rs: the semantic image cache)

;; N distinct images, each measured, then all N again from the cache: a
;; lookup is one hash of the spec's copied plist, so the work is linear
;; in the images and a lookup never scans the cache.
(defun scaling--image-specs (n)
  "N distinct SVG image specs, a size each."
  (let (specs)
    (dotimes (i n)
      (push (list 'image :type 'svg
                  :data (format "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"%d\" height=\"8\"/>" (1+ i)))
            specs))
    (nreverse specs)))

(defun scaling--image-buffer (n)
  "A buffer of N lines, each showing its own image beside text; return it."
  (switch-to-buffer (get-buffer-create "scaling-images")) (erase-buffer)
  (let ((i 0))
    (dolist (spec (scaling--image-specs n))
      (insert (format "line %d " i))
      (insert-image spec)
      (insert " text\n")
      (setq i (1+ i))))
  (goto-char (point-min))
  (current-buffer))

;;;; Attachments (lisp/romacs/agents/romacs-attach.el)

(defun scaling--attach-files (n)
  "N small distinct PNG files in a temporary directory: their names."
  (let ((dir (make-temp-file "scaling-attach" t)) (files nil)
        (png (base64-decode-string "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==")))
    (dotimes (i n)
      (let ((file (expand-file-name (format "a%d.png" i) dir)))
        (let ((coding-system-for-write 'binary)) (write-region png nil file nil 'silent))
        (push file files)))
    (nreverse files)))

(defun scaling--attach-host (files)
  "The attach test host with FILES attached: its buffer."
  (romacs-attach-test-host)
  (romacs-attach-set-items nil)
  (erase-buffer)
  (when files (romacs-attach-files files))
  (current-buffer))

;;;; Collection

(defvar scaling--keeper nil
  "The cons each `gc-free-lists' round keeps above its garbage.")

(defun scaling--churn (n)
  "Garbage in every table: N conses, N/2 vectors and N/100 strings, N/10
closures over a mutable variable (each a closure and a cell)."
  (make-list n nil)
  (dotimes (_ (/ n 2)) (make-vector 1 nil))
  (dotimes (_ (/ n 100)) (make-string 16 ?x))
  (dotimes (i (/ n 10)) (let ((x i)) (lambda () (setq x (1+ x))))))

(defvar scaling--live nil
  "What the `gc-mark' and `gc-long-vector' probes keep alive.")

(defvar scaling--finalized 0
  "Finalizers the `gc-doomed-finalizers' collection has run.")

;; Code retirement (request_code.rs, Program::retire_code): N functions
;; compiled, lowered by a call and dropped in each step, each with a site
;; on a primitive and one on a leaf; the host's idle
;; pass between steps collects at the top level, the only place request
;; code retires, and the next step takes their sites and cache slots back.
;; The probe sets the idle collection's delay and factor so the idle pass
;; collects at once, and a session no key has reached shows a startup
;; message, which it clears.  Each step waits (:ready) for a collection
;; after the last, however long a loaded host takes to reach one.  Retirement that scanned its free lists, or
;; rebuilt tables per function, would grow faster than N.
(defvar scaling--retire-collections 0
  "`gcs-done' when the last `gc-retired-code' step ended.")

;; Compiled `(lambda ...)' lists (source_cache.rs `lambda_lists'): what a
;; collection costs with N live entries, each list called once.  An entry,
;; its closure and the snapshot a call compares, is traced by the weak
;; round that finds its list live (gc.rs `weak_round'), and a dead list's
;; entry goes after the mark.  Every list here is live by the first round,
;; so the rounds do not grow with N: that each entry is traced once per
;; collection is `a_live_entry_is_traced_once_per_collection''s, in
;; crates/romacs-vm/src/source_cache/cache_tests.rs, not this probe's.
(defvar scaling--lambda-lists nil
  "The lists the `gc-lambda-lists' probe calls and keeps.")

;; The debugger's frame model: `backtrace-get-frames' (every frame with
;; its locals, as a *Backtrace* buffer is built) over a stack N deep with a
;; dynamic binding per frame.  One walk (`backtrace--frames-and-locals');
;; GNU's per-frame `backtrace--locals' would be quadratic.
(defvar scaling--bt-depth nil)
(defun scaling--bt-frames (n)
  (let ((scaling--bt-depth n))
    (if (> n 0) (scaling--bt-frames (1- n)) (length (backtrace-get-frames)))))
;; A snapshot of the stack (`romacs--inspect-frames') walks within a work
;; budget: the time is flat in the size of an argument, and in the depth of
;; the stack past the frames it keeps.
(defun scaling--inspect-value (_value) (romacs--inspect-frames))
(defun scaling--inspect-deep (n)
  (if (> n 0) (list (scaling--inspect-deep (1- n))) (romacs--inspect-frames)))
;; `save-excursion' records nested N deep, then `backtrace-eval' at the
;; outermost frame, whose unrewind swaps all N excursions and bindings and
;; back: linear in N.
(defun scaling--bt-excursions (n top)
  (let ((scaling--bt-depth n))
    (save-excursion
      (if (> n 0) (scaling--bt-excursions (1- n) top)
        (backtrace-eval '(list scaling--bt-depth (point)) top 'scaling--bt-excursions)))))
;; `backtrace-debug' flags: every frame of a stack N deep flags itself and
;; clears the flag before it returns, then N calls each leave theirs set
;; (whose tokens go stale once they return): O(log N) amortized a flag.
(defun scaling--bt-flag-deep (n)
  (backtrace-debug 0 t 'scaling--bt-flag-deep)
  (prog1 (if (> n 0) (scaling--bt-flag-deep (1- n)) 0)
    (backtrace-debug 0 nil 'scaling--bt-flag-deep)))
(defun scaling--bt-flag-leave () (backtrace-debug 0 t 'scaling--bt-flag-leave) nil)
(defun scaling--bt-flag-any (n)
  ;; Flags the N frames below the leaf newest to oldest, then clears them
  ;; oldest first: insertion and removal away from the end of the set.
  (if (> n 0) (scaling--bt-flag-any (1- n))
    (let ((depth (length (backtrace-frames 'scaling--bt-flag-any))))
      (dotimes (i depth) (backtrace-debug i t 'scaling--bt-flag-any))
      (dotimes (i depth) (backtrace-debug (- depth 1 i) nil 'scaling--bt-flag-any)))))
;; `backtrace-eval' over N buffer-local bindings whose locals are gone (each
;; becomes inert in place) below N live bindings: one unrewind, linear.
(defun scaling--bt-dead-inner () (backtrace-eval nil 1 'scaling--bt-dead-inner))
(defun scaling--bt-dead-outer (locals globals)
  (cl-progv locals (make-list (length locals) 1)
    (kill-all-local-variables)
    (cl-progv globals (make-list (length globals) 2)
      (scaling--bt-dead-inner))))
;;;; Running

(defconst scaling--probe-directory
  (expand-file-name "probes" (file-name-directory (or load-file-name buffer-file-name))))

(defun scaling--load-probe (file)
  "Load FILE and return its one probe, or nil for a file that defines none."
  (let ((scaling-probes nil))
    (load file nil t)
    (when scaling-probes
      (unless (and (null (cdr scaling-probes))
                   (string= (symbol-name (caar scaling-probes)) (file-name-base file)))
        (error "%s must define one probe named %s" file (file-name-base file)))
      (car scaling-probes))))

(defun scaling--probe (name)
  (or (cdr (scaling--load-probe
            (expand-file-name (concat (symbol-name name) ".el") scaling--probe-directory)))
      (error "No scaling probe %s" name)))

(defun scaling--print (plist)
  "Print PLIST as one SCALING line of JSON."
  (princ (format "SCALING %s\n" (json-encode plist))))

(defun scaling-list ()
  "Discover probes and print their parameters, one SCALING line each."
  (require 'json)
  (dolist (file (directory-files scaling--probe-directory t "\\.el\\'"))
    (when-let* ((probe (scaling--load-probe file))
                (plist (cdr probe)))
      (scaling--print (list :name (symbol-name (car probe)) :n (plist-get plist :n)
                            :k (or (plist-get plist :k) 4) :budget (or (plist-get plist :budget) 1.25)
                            :slope (plist-get plist :slope)
                            :known (or (plist-get plist :known) nil) :gui (if (plist-get plist :gui) t :json-false)
                            :steps (or (plist-get plist :steps) 1) :stack (if (plist-get plist :stack) t :json-false)
                            :bytes (if (plist-get plist :bytes) t :json-false)
                            :idle (if (plist-get plist :idle) t :json-false))))))

(defun scaling--perf (command)
  "Send COMMAND to the `perf record --control' fifo SCALING_PERF_CTL names, if any.
scaling_live.py --record profiles a probe's body alone this way."
  (let ((fifo (getenv "SCALING_PERF_CTL")))
    (when fifo
      (call-process "sh" nil nil nil "-c" (format "printf '%s\\n' > %s" command (shell-quote-argument fifo)))
      (sleep-for 0.1))))

(defvar scaling--offset nil
  "Conses kept live before a batch probe's setup (`scaling-run').")

(defun scaling-run (name n &optional offset)
  "Run batch probe NAME at size N: print its counted instructions.
With OFFSET, first keep that many conses live: the heap a probe sets up
in then lies elsewhere, which the runner varies to count work, not where
objects landed."
  (require 'json)
  (setq scaling--offset (make-list (or offset 0) nil))
  (let ((tail scaling--offset) (i 0))
    (while tail (setcar tail (cons i i)) (setq tail (cdr tail) i (1+ i))))
  (let* ((plist (scaling--probe name))
         (it (funcall (plist-get plist :setup) n))
         (body (plist-get plist :body))
         (cleanup (plist-get plist :cleanup))
         (start nil) (end nil))
    (unwind-protect
        (progn
          (garbage-collect)
          (setq scaling-stack-marks nil
                scaling-bytes nil)
          (scaling--perf "enable")
          (let ((gc-cons-threshold most-positive-fixnum) (gc-cons-percentage 1.0))
            (setq start (romacs-instructions))
            (funcall body n it)
            (setq end (romacs-instructions)))
          (scaling--perf "disable")
          (scaling--print (list :name (symbol-name name) :n n
                                :instructions (if (and start end) (- end start) nil)
                                :stack (vconcat (nreverse scaling-stack-marks))
                                :bytes scaling-bytes)))
      (when cleanup (funcall cleanup n it)))))

(defun scaling--quiet ()
  "Hide the toasts start-up left (the startup message's): one hides
`romacs-layer-toast-timeout' after it showed, which on a quick host lands
in the first steps, redisplays its window in each of them and paints once
as it goes.  Called before a setup: the toasts a setup makes are what its
probe measures (`toasts-clear', `toasts-follow')."
  (when (fboundp 'romacs-layer-toast-clear) (romacs-layer-toast-clear)))

(defun scaling--mark (plist)
  "Append PLIST as a JSON line to stderr, among the host's paint diagnostics.
It opens a line of its own: written on its own file description, outside
the lock the host's writers share, it can follow a line another writer
has not ended yet (its newline still to come), which would take it in."
  (write-region (concat "\n" (json-encode plist) "\n") nil "/dev/stderr" t 'silent))

(defun scaling--differences (readings)
  "The differences of consecutive READINGS as a vector, nil where one is nil."
  (vconcat (cl-mapcar (lambda (before after) (and before after (- after before))) readings (cdr readings))))

(defun scaling--guard (out fn)
  "FN as a function that ends the session at an error in it: the error's
message goes to OUT as JSON (:error MESSAGE) and to stderr, and Emacs
exits 1.  An error in a timer is only logged: the chain of timers it ran
would stop, and the session wait for the harness's time-out."
  (lambda ()
    (condition-case err
        (funcall fn)
      (error (let ((text (error-message-string err)))
               ;; Stderr too, and neither may stop the exit: an unwritable OUT
               ;; would signal here, inside the timer, and the session wait.
               (ignore-errors (require 'json) (scaling--mark (list :scaling "error" :message text)))
               (ignore-errors (with-temp-file out (insert (json-encode (list :error text)))))
               (kill-emacs 1))))))

(defun scaling--gui-steps (name n out plist it)
  "Run the steps of GUI probe NAME, PLIST, at size N on IT, each from a timer
after the host's redisplay of the step before; then write the count to OUT
and kill Emacs (`scaling-gui-start')."
  (let* ((steps (or (plist-get plist :steps) 1))
         (body (plist-get plist :body))
         (gap (or (plist-get plist :gap) 0.1))
         (idle (plist-get plist :idle))
         (ready (or (plist-get plist :ready) #'always))
         (start (romacs-instructions)) (i 0) readings step laid-out)
    (setq laid-out (scaling--guard out (lambda ()
                                         (if (and (romacs--redisplay-since-mark) (funcall ready))
                                             (funcall step)
                                           (run-with-timer gap nil laid-out)))))
    (setq step (lambda ()
                 ;; An :idle probe's steps are counted one by one.
                 (when idle (push (romacs-instructions) readings))
                 (if (< i steps)
                     (progn (scaling--mark (list :scaling "step" :i i))
                            (funcall body n it i) (setq i (1+ i))
                            (romacs--redisplay-since-mark t)
                            (run-with-timer gap nil laid-out))
                   (let ((end (romacs-instructions)))
                     (scaling--mark (list :scaling "end"))
                     (with-temp-file out
                       (insert (json-encode
                                `(:name ,(symbol-name name) :n ,n :instructions ,(and start end (- end start))
                                  ,@(and idle (list :steps (scaling--differences (nreverse readings))))))))
                     (kill-emacs 0)))))
    (funcall step)))

(defun scaling-gui-start (name n out)
  "Run GUI probe NAME at size N in this session, then exit.
Once the session is idle, set the probe up; then run its steps from a chain
of timers, each after the host's redisplay of the step before: a paint still
being drawn holds the next one back, so no fixed time means the step was
laid out.  Count the instructions from before the first step to after the
last step's layout; write (:name :n :instructions), and for an :idle probe
each step's instructions (:steps), to OUT as JSON and kill Emacs.  Stderr marks the start, each step and the end among the paint
diagnostics, so the harness can check a paint was submitted after each
step, before the next step or the count's end.  An error in any of it
writes (:error MESSAGE) to OUT and exits 1 (`scaling--guard')."
  (require 'json)
  (funcall
   (scaling--guard
    out (lambda ()
          (let ((plist (scaling--probe name)))
            (setq blink-cursor-mode nil)
            (run-with-idle-timer
             0.5 nil
             (scaling--guard
              out (lambda ()
                    (scaling--quiet)
                    (let ((it (funcall (plist-get plist :setup) n)))
                      (garbage-collect)
                      (run-with-timer 0.5 nil (scaling--guard out (lambda ()
                                                                    (scaling--mark (list :scaling "start"))
                                                                    (scaling--gui-steps name n out plist it)))))))))))))

(provide 'scaling-probes)
;;; probes.el ends here
