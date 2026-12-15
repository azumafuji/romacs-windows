;;; display_stages.el --- what one redisplay costs, by scenario  -*- lexical-binding: t -*-

;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; display_stages_live.py runs each scenario of `display-stages-scenarios'
;; in a fresh session, after scaling/probes.el (its helpers).  A scenario
;; is a buffer shown one way and a step that changes it; each step runs
;; from a timer, then the host redisplays, and the next step starts once
;; the step has settled (`display-stages--settled-p'): its redisplay ran,
;; no timer is ripe, and a redisplay ran after any timer that ran since.
;; So the redisplays a step sets off, such as jit-lock's
;; `jit-lock-force-redisplay', count in it however fast the host is.  At
;; the start of each step, and once the last one settled, the session
;; keeps what Romacs ran for the steps so far (`display-stages--work'
;; and `romacs--display-stats'), and `gcs-done': the differences are
;; what a step cost in all, what its redisplays cost alone, and whether
;; a collection fell in it.  Every reading is taken before anything is
;; serialized.
;;
;; A scenario is (display-stages-scenario NAME [:paints t] :setup FORM
;; :body FORM): :setup's value is `it' in :body, `i' the step; :paints
;; says each step changes what the frame shows, so the host submits a
;; frame for it (a scenario without it must submit none).  All buffers are
;; synthetic.

;;; Code:

(require 'cl-lib)
(require 'json)

(defvar display-stages-scenarios nil
  "The scenarios, newest first: (NAME . PLIST).")

(defmacro display-stages-scenario (name &rest plist)
  "Define scenario NAME from PLIST, its :baseline, :setup and :body forms
made functions.  :baseline, when given, sets up what the scenario's own
:setup adds to: the session measures a collection there
(`display-stages--baseline') before :setup runs.  :collects says each
step runs a full collection of its own (`display-stages--collection'),
and is refused when one did not."
  (declare (indent 1))
  `(setf (alist-get ',name display-stages-scenarios)
         (list :paints ,(plist-get plist :paints)
               :collects ,(plist-get plist :collects)
               :baseline ,(and (plist-member plist :baseline) `(lambda () ,(plist-get plist :baseline)))
               :setup (lambda () ,(plist-get plist :setup))
               :body (lambda (it i) (ignore it i) ,(plist-get plist :body)))))

(defun display-stages--elements (name n)
  "A buffer NAME of N lines, each with invisible text and a `display' string."
  (with-current-buffer (get-buffer-create name)
    (erase-buffer)
    (dotimes (i n)
      (insert (format "line %d " i) (propertize "hidden words " 'invisible t)
              (propertize "x" 'display "[shown instead]") " of some ordinary prose text\n"))
    (goto-char (point-min))
    (current-buffer)))

(defun display-stages--show (buffer)
  "Show BUFFER in the selected window from its start; return it."
  (switch-to-buffer buffer)
  (goto-char (point-min))
  buffer)

(defvar romacs-agent-log--ticker)
(defvar romacs-agent-composer-floating)

(defun display-stages--chat (chars)
  "Show an agent chat of CHARS characters over 100 turns, point at its end;
return its buffer.  Its session says what one in use says, so its header
does: a permission mode, a model, how full its context is, a turn running.
The chat's 1 s ticker is stopped: whether a tick of the wall clock lands in
a step is the host's load, so `chat-tick' runs what it does as its step."
  ;; Inline-composer chat geometry matches the single-window stage bars;
  ;; `agent_live.py' covers the default floating composer end-to-end.
  (require 'romacs-agent-composer)
  (let* ((buffer (let ((romacs-agent-composer-floating nil))
                   (scaling--big-chat chars)))
         (session (buffer-local-value 'romacs-agent-log--session buffer)))
    (advice-add 'romacs-agent-log--tick-start :override #'ignore)
    (dolist (event '((:type session :model "claude-opus-5-5" :permission-mode "acceptEdits")
                     (:type usage :context-used 440000)
                     (:type done :context-window 1000000)
                     (:type input :text "a prompt")))
      (romacs-agent--raise session event))
    (when (timerp romacs-agent-log--ticker)
      (cancel-timer romacs-agent-log--ticker)
      (setq romacs-agent-log--ticker nil))
    (switch-to-buffer buffer)
    (goto-char (point-max))
    buffer))

(defun display-stages--turn (buffer seconds)
  "Make the chat BUFFER's session one whose turn began SECONDS ago; return BUFFER."
  (romacs-agent--raise (buffer-local-value 'romacs-agent-log--session buffer)
                       (list :type 'input :text "a prompt" :time (- (float-time) seconds)))
  buffer)

(defun display-stages--second (buffer)
  "A second passes in the running turn of the chat BUFFER's session, as a
tick finds it, no event raised: its turn began a second earlier.  Return
BUFFER.  (The slot by name: this file loads before the session's type.)"
  (cl-decf (cl-struct-slot-value 'romacs-agent 'turn-start
                                 (buffer-local-value 'romacs-agent-log--session buffer)))
  buffer)

(defun display-stages--streaming-chat (chars)
  "`display-stages--chat', a reply about to stream at its end."
  (let ((buffer (display-stages--chat chars)))
    (romacs-agent-log--on-event (buffer-local-value 'romacs-agent-log--session buffer)
                                (list :type 'input :text "another prompt" :seq 5001 :last t))
    (goto-char (point-max))
    buffer))

(defun display-stages--delta (buffer i)
  "Stream the I-th 20-character delta of the reply into the chat BUFFER, as
its session raises it: drawn, and every view of the session told."
  (romacs-agent--raise (buffer-local-value 'romacs-agent-log--session buffer)
                       (list :type 'delta :text "some streamed words " :message "stream"
                             :seq (+ 5002 i) :last t)))

;; Fontification: what the functions are asked for, counted where a
;; scenario asks (`display-stages--counting-fontified'), and synthetic text
;; in the real modes, with the worker off so that a step measures the mode.

(defvar display-stages--fontified nil
  "Characters `jit-lock' asked its functions for, once a scenario counts them.")

(defun display-stages--count-fontified (start end)
  "Add the characters from START to END to `display-stages--fontified'."
  (setq display-stages--fontified (+ display-stages--fontified (- end start))))

(defun display-stages--counting-fontified ()
  "Count from now the characters `jit-lock' asks its functions for."
  (setq display-stages--fontified 0)
  (advice-add 'jit-lock--run-functions :before #'display-stages--count-fontified))

(defvar romacs-fontify-isolate)

(defun display-stages--org (name headings)
  "An Org buffer NAME, titled with its name, of HEADINGS top-level
headings, folded to them; return it.  Each heading is over five parts of
ten items of four lines of marked-up prose, about 22 KB: the shape of
Org's own news file, whose 15 headings fold 329 KB."
  (require 'org)
  (setq romacs-fontify-isolate nil)
  (with-current-buffer (get-buffer-create name)
    (erase-buffer)
    (insert (format "#+title: %s\n" name))
    (dotimes (h headings)
      (insert (format "* Release %d of the program\n" h))
      (dotimes (p 5)
        (insert (format "** Changes to part %d of release %d\n" p h))
        (dotimes (i 10)
          (insert (format "*** Item %d of part %d\n" i p))
          (dotimes (l 4)
            (insert (format "Line %d says what *changed* in =part-%d=, with a [[https://example.org/%d][link]] and ~words~ of prose.\n"
                            l p (+ (* 1000 h) (* 10 i) l)))))))
    (org-mode)
    (org-cycle-overview)
    (goto-char (point-min))
    (current-buffer)))

(defun display-stages--image (name)
  "A buffer NAME showing a large image between two lines, decoded; return
it.  The image is an SVG of 3000x2000 pixels and 4,000 circles, sized by
its root so that it decodes off the evaluator, shown at most 600 pixels
wide; `image-size' waits for its decode."
  (let ((svg (with-temp-buffer
               (insert "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"3000\" height=\"2000\">")
               (dotimes (i 4000)
                 (insert (format "<circle cx=\"%d\" cy=\"%d\" r=\"%d\" fill=\"#%06x\" fill-opacity=\"0.5\"/>"
                                 (% (* i 7919) 3000) (% (* i 104729) 2000) (+ 20 (% i 180)) (% (* i 40503) #x1000000))))
               (insert "</svg>")
               (buffer-string))))
    (with-current-buffer (get-buffer-create name)
      (erase-buffer)
      (insert "Before the image\n")
      (insert-image (create-image svg 'svg t :max-width 600))
      (insert "\nAfter the image\n")
      (let ((size (image-size (create-image svg 'svg t :max-width 600) t)))
        (unless (equal size '(600 . 400))
          (error "The stages image decoded as %S, not 600x400" size)))
      (goto-char (point-min))
      (current-buffer))))

(defun display-stages--elisp (name n)
  "An Emacs Lisp buffer NAME of N generated forms, point mid-buffer at a
line's end; return it."
  (setq romacs-fontify-isolate nil)
  (with-current-buffer (get-buffer-create name)
    (erase-buffer)
    (dotimes (i n) (prin1 (scaling--defun-form i) (current-buffer)) (insert "\n"))
    (emacs-lisp-mode)
    (goto-char (/ (point-max) 2))
    (end-of-line)
    (current-buffer)))

;; A timer ran and nothing changed: the frame is frozen and compared.
(display-stages-scenario plain-idle
  :setup (display-stages--show (scaling--lines-buffer "stages" 20000))
  :body nil)
;; The same in a window showing a large image whose decode has landed.
(display-stages-scenario image-idle
  :setup (display-stages--show (display-stages--image "stages"))
  :body nil)
;; The same in an agent chat of 1,000-character lines.
(display-stages-scenario chat-idle
  :setup (display-stages--chat 100000)
  :body nil)
;; What the chat's ticker does each second of a turn: its header made
;; again, the transcript untouched.
(display-stages-scenario chat-tick
  :setup (display-stages--chat 100000)
  :body (with-current-buffer it (romacs-agent-log--tick)))
;; The same in a second the running turn's clock moved in: the header
;; says a second more.
(display-stages-scenario chat-tick-second :paints t
  :setup (display-stages--turn (display-stages--chat 100000) 0)
  :body (with-current-buffer (display-stages--second it)
          (romacs-agent-log--tick)))
;; Point moves in the chat's composer: the frame changes, its header does not.
(display-stages-scenario chat-cursor :paints t
  :setup (with-current-buffer (display-stages--chat 100000)
           (insert "some words typed in the composer")
           (current-buffer))
  :body (if (cl-evenp i) (backward-char 1) (forward-char 1)))
;; Collections.  A full collection marks all that lives: the world, the
;; libraries loaded, what a scenario made.  What a session ran before
;; moves it too: a symbol's name, once made, is kept and marked by every
;; later collection (romacs#403).  So the world's collection is reported,
;; not held, and a scenario holds what its setup adds to the collection
;; (`above_instructions'), above a baseline measured in its own session
;; before that setup; its whole step is reported beside it.

;; The world's own collection, with a small buffer shown.
(display-stages-scenario plain-collected :collects t
  :setup (display-stages--show (scaling--lines-buffer "stages" 2000))
  :body (display-stages--collection))
;; What loading the agents adds to a collection, over the world's.
(display-stages-scenario agents-collected :collects t
  :baseline (display-stages--show (scaling--lines-buffer "stages" 2000))
  :setup (progn (scaling--agent) (window-buffer (selected-window)))
  :body (display-stages--collect-above))
;; A collection in a chat: nothing shown changed.  What the chat adds to
;; it, over the agents loaded.
(display-stages-scenario chat-collected :collects t
  :baseline (scaling--agent)
  :setup (display-stages--chat 100000)
  :body (display-stages--collect-above))
;; Point moves along a row the window shows.
(display-stages-scenario cursor-move :paints t
  :setup (display-stages--show (scaling--lines-buffer "stages" 20000))
  :body (forward-char 1))
;; A screen-full scrolled, down then up again (C-v, M-v).
(display-stages-scenario scroll-page :paints t
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 20000))
           (goto-char (point-min)) (forward-line 200) (recenter 0))
  :body (if (= (% i 2) 0) (scroll-up-command) (scroll-down-command)))
;; Twenty screen lines down from point, which stays put: the motion alone.
(display-stages-scenario vertical-motion
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 20000))
           (goto-char (point-min)) (forward-line 200))
  :body (save-excursion (vertical-motion 20)))
;; One character typed at point.
(display-stages-scenario typed :paints t
  :setup (display-stages--show (scaling--lines-buffer "stages" 20000))
  :body (insert "a"))
;; Text arrives at the end of a buffer whose window shows its start.
(display-stages-scenario append-unseen
  :setup (display-stages--show (scaling--lines-buffer "stages" 20000))
  :body (with-current-buffer it
          (save-excursion (goto-char (point-max)) (insert "an appended line\n"))))
;; One character typed among invisible and `display' text.
(display-stages-scenario typed-elements :paints t
  :setup (display-stages--show (display-stages--elements "stages" 20000))
  :body (insert "a"))
;; A reply streams into a chat whose lines are 1,000 and 10,000 characters.
(display-stages-scenario chat-stream-1k :paints t
  :setup (display-stages--streaming-chat 100000)
  :body (display-stages--delta it i))
(display-stages-scenario chat-stream-10k :paints t
  :setup (display-stages--streaming-chat 1000000)
  :body (display-stages--delta it i))

;; A folded Org buffer is opened: its first paint fontifies what it shows.
;; The window has laid none of it out to fontify ahead from, so it lays the
;; window out for point's visibility, then again once jit-lock has
;; fontified what that showed.  The chunk jit-lock fontifies after each
;; folded body reaches back into it, so a second redisplay may follow
;; (`jit-lock-force-redisplay', as in GNU), laying it out once: up to two
;; redisplays and three layouts a step.  Its property change makes the frame
;; stale whether or not it redraws anything, so whether it runs depends on
;; what jit-lock fontified before: the cycles are reported, not held.
(display-stages-scenario fontify-open-org-folded :paints t
  :setup (display-stages--counting-fontified)
  :body (switch-to-buffer (display-stages--org (format "stages-%d.org" i) 15)))
;; One character typed at the end of a shown heading of a folded Org buffer.
(display-stages-scenario fontify-typed-org-folded :paints t
  :setup (prog1 (display-stages--show (display-stages--org "stages.org" 15))
           (org-next-visible-heading 4) (end-of-line)
           (display-stages--counting-fontified))
  :body (insert "a"))
;; A folded heading's parts are shown, from the last heading up, so that
;; the window keeps its start and the step is the unfold, not a scroll.
;; As in opening one, jit-lock's chunks reach back into the folds: a second
;; redisplay may follow a step's own.
(display-stages-scenario fontify-unfold-org :paints t
  :setup (prog1 (display-stages--show (display-stages--org "stages.org" 30))
           (display-stages--counting-fontified))
  :body (progn (goto-char (point-max))
               (re-search-backward "^\\* " nil t (1+ i))
               (org-fold-show-children)))
;; One character typed in an Emacs Lisp buffer, as a key types it.
(display-stages-scenario fontify-typed-elisp :paints t
  :setup (prog1 (display-stages--show (display-stages--elisp "stages.el" 5000))
           (goto-char (/ (point-max) 2)) (end-of-line)
           (display-stages--counting-fontified))
  :body (let ((last-command-event ?a)) (self-insert-command 1)))

;; The redisplay trigger (romacs-vm display/display_trigger.rs): Lisp between
;; keys that leaves the frame as it was runs no redisplay; Lisp that changes
;; what it shows still paints.  `plain-idle' above is a timer that only
;; keeps its own books.

(defvar display-stages--dir (file-name-directory (or load-file-name buffer-file-name))
  "This harness's directory, where its fixtures are.")

(defvar display-stages--bytes 0
  "Bytes the quiet filter consumed.")

(defvar display-stages--label "one"
  "What the bands of the band scenarios show.")

;; show-paren's idle timer where point is at no paren: no overlay shown.
(display-stages-scenario show-paren-plain
  :setup (prog1 (display-stages--show (display-stages--elisp "stages.el" 200))
           (re-search-forward "(defun ")
           (show-paren-mode 1))
  :body (show-paren-function))
;; A process filter that consumes its output, showing none of it.
(display-stages-scenario filter-quiet
  :setup (prog1 (display-stages--show (scaling--lines-buffer "stages" 2000))
           (make-process :name "stages-ticks" :noquery t :connection-type 'pipe
                         :command '("sh" "-c" "while :; do echo tick; sleep 0.01; done")
                         :filter (lambda (_ text) (setq display-stages--bytes (+ display-stages--bytes (length text))))))
  :body nil)
;; An overlay with a face comes and goes on a shown line.
(display-stages-scenario overlay-toggle :paints t
  :setup (display-stages--show (scaling--lines-buffer "stages" 2000))
  :body (if (cl-evenp i)
            (overlay-put (make-overlay 1 20 nil) 'face 'bold)
          (mapc #'delete-overlay (overlays-in 1 20))))
;; A shown line's `face' property changes.
(display-stages-scenario property-toggle :paints t
  :setup (display-stages--show (scaling--lines-buffer "stages" 2000))
  :body (put-text-property 1 20 'face (and (cl-evenp i) 'bold)))
;; The same through an indirect buffer no window shows, which shares the
;; shown buffer's text.
(display-stages-scenario indirect-property-toggle :paints t
  :setup (prog1 (display-stages--show (scaling--lines-buffer "stages" 2000))
           (make-indirect-buffer "stages" "stages-sibling"))
  :body (with-current-buffer "stages-sibling" (put-text-property 1 20 'face (and (cl-evenp i) 'bold))))
;; A face the shown text names changes colour.
(display-stages-scenario face-toggle :paints t
  :setup (prog1 (display-stages--show (scaling--lines-buffer "stages" 2000))
           (defface display-stages-face '((t :foreground "#ff0000")) "A face the stages toggle.")
           (put-text-property 1 20 'face 'display-stages-face))
  :body (set-face-attribute 'display-stages-face nil :foreground (if (cl-evenp i) "#00ff00" "#ff0000")))
;; A header line's `:eval' reads a variable a timer sets: no
;; `force-mode-line-update'.
(display-stages-scenario header-eval :paints t
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 2000))
           (setq-local header-line-format '(:eval display-stages--label))
           (current-buffer))
  :body (setq display-stages--label (format "step %d" i)))
;; The same in a window's own mode line, on a frame without pane headers
;; (which own every window's mode line, and like GNU's mode line expand
;; again only when what they depend on moved: `force-mode-line-update').
(display-stages-scenario mode-line-eval :paints t
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 2000))
           (modify-frame-parameters nil '((romacs-pane-header . nil)))
           (setq-local mode-line-format '(:eval display-stages--label))
           (current-buffer))
  :body (setq display-stages--label (format "step %d" i)))
;; A window's mode line hidden and shown again by its `mode-line-format'
;; parameter, without pane headers: the band the frame painted goes.
(display-stages-scenario mode-line-hidden :paints t
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 2000))
           (modify-frame-parameters nil '((romacs-pane-header . nil)))
           (setq-local mode-line-format "KEPT MODE LINE")
           (current-buffer))
  :body (set-window-parameter nil 'mode-line-format (and (cl-evenp i) 'none)))
;; A header whose `:eval' returns a new label once each step: the check
;; that runs its Lisp hands the label to the cycle, which paints it.
(defvar display-stages--pulse nil)
(display-stages-scenario header-pulse :paints t
  :setup (with-current-buffer (display-stages--show (scaling--lines-buffer "stages" 2000))
           (setq-local header-line-format
                       '(:eval (prog1 (if display-stages--pulse (format "pulse %d" display-stages--pulse) "header")
                                 (setq display-stages--pulse nil))))
           (current-buffer))
  :body (setq display-stages--pulse i))
;; An animated image's timer shows its next frame: its plist changes in
;; place and `force-window-update' asks for the window (image.el).
(display-stages-scenario image-frame :paints t
  :setup (with-current-buffer (display-stages--show (get-buffer-create "stages"))
           (erase-buffer)
           (insert "Before the image\n")
           (let ((image (create-image (expand-file-name "fixtures/images/anim.gif" display-stages--dir))))
             (plist-put (cdr image) :animate-buffer (current-buffer))
             (insert-image image)
             (insert "\nAfter the image\n")
             (goto-char (point-min))
             image))
  :body (image-show-frame it (% (1+ i) 2) t))
;; A window grows and shrinks by a line.
(display-stages-scenario window-resize :paints t
  :setup (prog1 (display-stages--show (scaling--lines-buffer "stages" 2000))
           (split-window))
  :body (enlarge-window (if (cl-evenp i) 1 -1)))

(defun display-stages-list ()
  "Print each scenario's name and whether its steps paint, one SCALING line each."
  (dolist (scenario (reverse display-stages-scenarios))
    (scaling--print (list :name (symbol-name (car scenario))
                          :paints (if (plist-get (cdr scenario) :paints) t :json-false)
                          :collects (if (plist-get (cdr scenario) :collects) t :json-false)
                          :baseline (if (plist-get (cdr scenario) :baseline) t :json-false)))))

;; A step settles by the order of events, not by a wait.  A poll that
;; finds it unsettled is owed a redisplay already: the step's own, one
;; after a timer that ran, or one after a ripe timer, which runs in the
;; poll's own pass (`romacs--timer-check' runs every ripe one).  So the
;; redisplay after the poll is that one, and polls add none.
;;
;; What a step cost is what Romacs ran for it: its change, the timers it
;; set off and its redisplays, each counted once.  The loop's own polls
;; and the host's wait for a frame to render are left out: they grow with
;; the host's load, and a frame drawn slowly polled for as long as it
;; took.  So are the host's own passes between them, which no scenario
;; sets work for (process output, the echo area's sync after a message);
;; collections fall where allocating makes them due, inside what is
;; counted, as the host collects on its idle pass no more while steps run.
;; A change or timer that waits, running a timer or a redisplay inside
;; itself, would count its waiting as its work: it makes the scenario no
;; measurement (`display-stages--waited').

(defvar display-stages--poll nil
  "The step loop's own timer function, which sets off no redisplay of a step's.")

(defvar display-stages--work 0
  "Instructions the steps' own Lisp ran outside redisplay: their changes
and the timers they set off, the loop's own polls not.")

(defvar display-stages--measuring nil
  "Non-nil while a step's change or a timer it set off runs.")

(defvar display-stages--waited nil
  "Why the steps are no measurement: a change or timer that waited.")

(defvar display-stages--owed nil
  "Display passes run when the last timer other than the step loop's ran,
until a pass after it has run: then nil.")

(defun display-stages--cycles ()
  "Redisplay cycles run so far."
  (alist-get 'cycles (romacs--display-stats)))

(defun display-stages--passes ()
  "Completed display passes: redisplay cycles and checks finding the frame current.
A stale check requests a cycle that may still be waiting for a paint in flight."
  (let ((stats (romacs--display-stats)))
    (+ (alist-get 'cycles stats)
       (- (alist-get 'trigger-checks stats 0) (alist-get 'trigger-stale stats 0)))))

(defun display-stages--work (run &rest args)
  "Call RUN with ARGS, counting the instructions it ran as a step's work.
Inside another such call it is a wait (`display-stages--waited'), as is a
redisplay inside it: what waits is counted no further."
  (if display-stages--measuring
      (progn (setq display-stages--waited "a step's change or timer ran a timer: it waited")
             (apply run args))
    (let* ((display-stages--measuring t)
           (cycles (display-stages--cycles))
           (start (romacs-instructions)))
      (unwind-protect (apply run args)
        (let ((end (romacs-instructions)))
          (when (and start end)
            (setq display-stages--work (+ display-stages--work (- end start)))))
        (unless (eql cycles (display-stages--cycles))
          (setq display-stages--waited "a step's change or timer redisplayed: it waited"))))))

(defun display-stages--run-timer (run timer)
  "Run TIMER through RUN (`timer-event-handler').  Unless it is the step
loop's own, what it runs is the step's work, and a redisplay is owed
after it."
  (if (eq (timer--function timer) display-stages--poll)
      (funcall run timer)
    (setq display-stages--owed (display-stages--passes))
    (display-stages--work run timer)))

(defun display-stages--settled-p ()
  "Whether the step marked last has settled: its redisplay ran (or the
redisplay trigger found the frame current), no timer is ripe, idle timers
included, and a display pass ran after the last timer other than the
loop's own."
  (and (romacs--redisplay-since-mark)
       ;; No timer ripe, ordinary or (while idle) idle, as the host's
       ;; own pass chooses them (`romacs--timer-next').
       (not (eql (romacs--timer-delay) 0))
       (or (null display-stages--owed)
           (and (> (display-stages--passes) display-stages--owed)
                (progn (setq display-stages--owed nil) t)))))

(defvar display-stages--baseline nil
  "What one full collection ran in the scenario's session after its
:baseline, before its :setup; nil for a scenario without one.")

(defvar display-stages--above nil
  "What the steps' collections ran above `display-stages--baseline', in all.")

(defvar display-stages--collected 0
  "The full collections the scenario asked for and saw through: not the
host's own, which `gcs-done' counts too.")

(defun display-stages--collection ()
  "The instructions one full collection runs now, counted as one of the
scenario's own (`display-stages--collected') once it ran; nil when it did
not (collection inhibited) or nothing counts instructions."
  (when-let* ((start (romacs-instructions))
              ((garbage-collect))
              (end (romacs-instructions)))
    (setq display-stages--collected (1+ display-stages--collected))
    (- end start)))

(defun display-stages--measure-baseline ()
  "Set `display-stages--baseline': a collection's median over five, once
one has collected what came before; left nil, and nothing counted above
it, unless all five ran."
  (garbage-collect)
  (let ((runs (delq nil (cl-loop repeat 5 collect (display-stages--collection)))))
    (when (= (length runs) 5)
      (setq display-stages--baseline (nth 2 (sort runs #'<)) display-stages--above 0))))

(defun display-stages--collect-above ()
  "Collect, counting what it ran above the session's baseline."
  (when-let* ((cost (display-stages--collection))
              ((and display-stages--baseline display-stages--above)))
    (setq display-stages--above (+ display-stages--above (- cost display-stages--baseline)))))

(defun display-stages--session ()
  "What the session holds that moves a collection: how many symbols are
interned (counted, no name made), and the files it loaded, by name, so a
run that loaded more says which."
  (let ((symbols 0))
    (mapatoms (lambda (_) (setq symbols (1+ symbols))))
    (list :symbols symbols :files (length load-history)
          :loaded (vconcat (delq nil (mapcar (lambda (entry) (and (stringp (car entry)) (file-name-base (car entry))))
                                             load-history))))))

(defun display-stages--reading ()
  "What Romacs ran for the steps so far (`step-instructions': their work,
their redisplays and the redisplay trigger's checks), collections so far,
and redisplay's counts."
  (let* ((stats (romacs--display-stats)) (shown (alist-get 'instructions stats))
         (checked (alist-get 'trigger-instructions stats 0)))
    `((step-instructions . ,(and shown (romacs-instructions) (+ display-stages--work shown checked)))
      (collections . ,gcs-done) (collected . ,display-stages--collected) ,@stats
      ,@(and display-stages--fontified `((fontified-chars . ,display-stages--fontified)))
      ,@(and display-stages--above `((above-instructions . ,display-stages--above))))))

(defun display-stages--after-baseline (plist then)
  "Call THEN, after measuring PLIST's baseline when it has one: its
:baseline set up and collected, then, a second on, under the steps'
collection policy and once redisplayed, `display-stages--baseline'
measured, in the state the steps run in but for what :setup adds."
  (if-let* ((baseline (plist-get plist :baseline)))
      (progn
        (funcall baseline)
        (garbage-collect)
        (run-with-timer 1.0 nil
                        (lambda ()
                          (setq romacs-gc-idle-delay nil)
                          (display-stages--when-settled
                           (lambda ()
                             (display-stages--measure-baseline)
                             (funcall then))))))
    (funcall then)))

(defun display-stages--when-settled (then)
  "Call THEN once a redisplay ran from now and nothing waits to run
\(`display-stages--settled-p'), as a step is begun."
  (let (poll)
    (setq poll (lambda () (if (display-stages--settled-p) (funcall then) (run-with-timer 0.05 nil poll))))
    ;; Timers counted as the steps' are: one that runs is owed a
    ;; redisplay, this poll alone being the loop's own.
    (setq display-stages--poll poll display-stages--owed nil)
    (advice-add 'timer-event-handler :around #'display-stages--run-timer)
    (romacs--redisplay-since-mark t)
    (run-with-timer 0.05 nil poll)))

(defun display-stages-start (name out steps)
  "Run scenario NAME for STEPS steps in this session, then exit.
Once the session is idle, set the scenario up; then run its steps from a
chain of timers, each once the step before settled.  Take a reading at
the start of each step and once the last one settled;
only then stop the profile `scaling--perf' controls, mark the end on
stderr, and write the readings to OUT as JSON."
  (let* ((plist (or (alist-get name display-stages-scenarios) (error "No scenario %s" name)))
         (body (plist-get plist :body)) (gap 0.05) it readings)
    (setq blink-cursor-mode nil)
    (run-with-idle-timer
     0.5 nil
     (lambda ()
       (scaling--quiet)
       (display-stages--after-baseline
        plist
        (lambda ()
          (setq it (funcall (plist-get plist :setup)))
          (garbage-collect)
          (run-with-timer
           1.0 nil
           (lambda ()
          (let ((step nil) (laid-out nil) (i 0) (started nil))
            (setq laid-out (lambda ()
                             (if (display-stages--settled-p) (funcall step) (run-with-timer gap nil laid-out)))
                  display-stages--poll laid-out)
            (advice-add 'timer-event-handler :around #'display-stages--run-timer)
            ;; Collections where allocating makes them due, not on the
            ;; host's idle pass, which falls in this step or the next.
            (setq romacs-gc-idle-delay nil)
            (setq step (lambda ()
                         ;; The steps' work alone recorded: from the first one.
                         (unless started
                           ;; What timers did while the baseline settled is
                           ;; no step's: the steps' accounting starts here.
                           (setq started t display-stages--waited nil)
                           (scaling--mark (list :stages "start"))
                           (scaling--perf "enable"))
                         (push (display-stages--reading) readings)
                         (if (< i steps)
                             (progn (set-buffer (window-buffer (selected-window)))
                                    (display-stages--work body it i) (setq i (1+ i))
                                    (romacs--redisplay-since-mark t)
                                    (run-with-timer gap nil laid-out))
                           ;; The last reading is taken: nothing below is in any count.
                           (scaling--perf "disable")
                           (scaling--mark (list :stages "end"))
                           (with-temp-file out
                             (insert (json-encode
                                      (list :name (symbol-name name) :steps steps
                                            :chars (with-current-buffer (window-buffer (selected-window)) (buffer-size))
                                            :readings (vconcat (nreverse readings))
                                            :session (display-stages--session)
                                            :waited display-stages--waited))))
                           (kill-emacs 0))))
            ;; A scenario measured against a baseline starts as settled as
            ;; its baseline was measured: through the loop's own poll.
            (if (plist-get plist :baseline)
                (progn (romacs--redisplay-since-mark t) (run-with-timer gap nil laid-out))
              (funcall step)))))))))))

(provide 'display-stages)
;;; display_stages.el ends here
