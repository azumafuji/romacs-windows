;;; romacs-mcp-responsive-tests.el --- Admission and read regressions -*- lexical-binding: t; -*-

;; Source definitions only until the scheduling hold is explicitly released.
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-mcp-editor)

(defun romacs-mcp-test--request (peer id &optional generation)
  "Return a production-enqueued request for PEER, ID and GENERATION."
  (let ((romacs-mcp--queue nil)
        (romacs-mcp--generation (or generation romacs-mcp--generation)))
    ;; Use the real constructor: cancellation mutates its existing plist slot.
    ;; A hand-built plist without that slot loses updates through shared aliases.
    (cl-letf (((symbol-function 'romacs-mcp--schedule) #'ignore))
      (romacs-mcp--enqueue
       peer (romacs-mcp--object "id" id "method" "fixture")))
    (car romacs-mcp--queue)))

;; The drain charges wall time: tests read a clock of their own.
(defvar romacs-mcp-test--now 0.0
  "The time `float-time' says inside `romacs-mcp-test--clocked'.")

(defun romacs-mcp-test--clocked (thunk)
  "Call THUNK with a full drain bucket of the default options, the time
`romacs-mcp-test--now', which only `romacs-mcp-test--spend' moves."
  (let ((romacs-mcp--credit nil) (romacs-mcp--refilled nil) (romacs-mcp-test--now 1000.0)
        (romacs-mcp-drain-budget 0.002) (romacs-mcp-drain-window 0.010)
        (romacs-mcp-drain-min-delay 0.001) (romacs-mcp-drain-max-debt 0.050))
    (cl-letf (((symbol-function 'float-time) (lambda (&optional _) romacs-mcp-test--now)))
      (funcall thunk))))

(defun romacs-mcp-test--spend (seconds)
  "Let SECONDS pass on the clock of `romacs-mcp-test--clocked'."
  (cl-incf romacs-mcp-test--now seconds))

(ert-deftest romacs-mcp-responsive-input-defers-and-recovers ()
  ;; On the test clock: a scheduling pause cannot spend the budget.
  (romacs-mcp-test--clocked #'romacs-mcp-test--input-defers-and-recovers))

(defun romacs-mcp-test--input-defers-and-recovers ()
  "Pending input admits nothing; once it is gone, both run in one pass."
  (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil)
         (romacs-mcp--queue (list (romacs-mcp-test--request 'a 1)
                                   (romacs-mcp-test--request 'b 2)))
         (pending t) (calls nil) (scheduled 0))
    (cl-letf (((symbol-function 'input-pending-p)
               (lambda (&rest args)
                 (should (equal args '(nil)))
                 ;; Exercise the guard with injected reentry at the polling boundary.
                 (romacs-mcp--drain)
                 pending))
              ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
              ((symbol-function 'romacs-mcp--dispatch)
               (lambda (peer _) (push peer calls) (romacs-mcp--object)))
              ((symbol-function 'romacs-mcp--send) #'ignore)
              ((symbol-function 'romacs-mcp--schedule) (lambda () (cl-incf scheduled))))
      (romacs-mcp--drain)
      (should-not calls)
      (should (= 2 (length romacs-mcp--queue)))
      (should-not romacs-mcp--active)
      (setq pending nil)
      ;; No input pending: both in one pass.
      (romacs-mcp--drain)
      (should (equal calls '(b a)))
      (should-not romacs-mcp--queue)
      (should (= scheduled 2)))))

(ert-deftest romacs-mcp-responsive-bounded-retirement ()
  (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil)
         (romacs-mcp--queue
          (append (cl-loop repeat (1+ romacs-mcp--scan-limit)
                           collect (list :peer 'a :cancelled t))
                  (list (romacs-mcp-test--request 'b 1))))
         (calls 0))
    (cl-letf (((symbol-function 'input-pending-p) (lambda (&optional _) nil))
              ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
              ((symbol-function 'romacs-mcp--schedule) #'ignore)
              ((symbol-function 'romacs-mcp--send) #'ignore)
              ((symbol-function 'romacs-mcp--dispatch)
               (lambda (&rest _) (cl-incf calls) (romacs-mcp--object))))
      (romacs-mcp--drain)
      (should (= calls 0))
      (should (= 2 (length romacs-mcp--queue)))
      (romacs-mcp--drain)
      (should (= calls 1))
      (should-not romacs-mcp--queue))))

(ert-deftest romacs-mcp-responsive-control-cancel-and-generation ()
  (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil)
         (romacs-mcp--generation 7) (romacs-mcp--peers '(a b))
         (romacs-mcp--queue (list (romacs-mcp-test--request 'a 1)
                                   (romacs-mcp-test--request 'a 2 6)
                                   (romacs-mcp-test--request 'dead 3)
                                   (romacs-mcp-test--request 'b 1)))
         (calls nil))
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'input-pending-p)
               (lambda (&optional _)
                 (romacs-mcp--frame 'a "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}")
                 nil))
              ((symbol-function 'romacs-mcp--schedule) #'ignore)
              ((symbol-function 'romacs-mcp--send) #'ignore)
              ((symbol-function 'romacs-mcp--dispatch)
               (lambda (peer _) (push peer calls) (romacs-mcp--object))))
      (romacs-mcp--drain)
      (should (equal calls '(b)))
      (should-not romacs-mcp--queue))))

(ert-deftest romacs-mcp-responsive-unwind-and-abandoned-send ()
  (romacs-mcp-test--clocked #'romacs-mcp-test--unwind-and-abandoned-send))

(defun romacs-mcp-test--unwind-and-abandoned-send ()
  "Each way out of a request spending the whole budget leaves the next queued."
  (dolist (exit '(error quit throw cancel))
    (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil) (romacs-mcp--credit nil)
           (request (romacs-mcp-test--request 'a 1))
           (romacs-mcp--queue (list request (romacs-mcp-test--request 'b 2)))
           (sent 0) (scheduled 0))
      (cl-letf (((symbol-function 'input-pending-p) (lambda (&optional _) nil))
                ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
                ((symbol-function 'romacs-mcp--schedule) (lambda () (cl-incf scheduled)))
                ((symbol-function 'process-send-string) (lambda (&rest _) (cl-incf sent)))
                ((symbol-function 'run-at-time) (lambda (&rest _) 'timer))
                ((symbol-function 'cancel-timer) #'ignore)
                ((symbol-function 'process-put) #'ignore)
                ((symbol-function 'process-get) (lambda (&rest _) nil))
                ((symbol-function 'romacs-mcp--dispatch)
                 (lambda (&rest _)
                   (romacs-mcp-test--spend (* 2 romacs-mcp-drain-budget))
                   (pcase exit
                     ('error (error "Fixture"))
                     ('quit (signal 'quit nil))
                     ('throw (throw 'fixture t))
                     ('cancel (romacs-mcp--cancel 'a 1) (romacs-mcp--object))))))
        (catch 'fixture (romacs-mcp--drain))
        (should-not romacs-mcp--active)
        (should (= scheduled 1))
        (should (= 1 (length romacs-mcp--queue)))
        (should (= sent (if (memq exit '(throw cancel)) 0 1)))))))

(defun romacs-mcp-test--editor-args (&rest pairs)
  "Return editor arguments containing the current instance and PAIRS."
  (apply #'romacs-mcp--object
         "instance" (gethash "instance" (romacs-mcp-identity)) pairs))

(ert-deftest romacs-mcp-editor-optional-registration ()
  (let ((romacs-mcp-tools (copy-tree romacs-mcp-tools))
        (romacs-mcp--listener nil) (before (buffer-list)))
    (romacs-mcp-enable-editor-tools)
    (romacs-mcp-enable-editor-tools)
    (should (= 1 (cl-count "romacs_buffer_read" romacs-mcp-tools :key #'car :test #'equal)))
    (should (assoc "romacs_eval" romacs-mcp-tools))
    (should (equal before (buffer-list)))
    (should-not romacs-mcp--listener)))

(ert-deftest romacs-mcp-editor-literal-range-and-protected-state ()
  (let* ((study (current-buffer)) (window (selected-window))
         (window-buffer (window-buffer window)) (window-point (window-point window))
         (window-start (window-start window))
         (buffer (generate-new-buffer "mcp-read-fixture")))
    (unwind-protect
        (with-current-buffer buffer
          (insert (propertize "α\n\"\\β終🙂text" 'face 'bold))
          (buffer-enable-undo)
          (goto-char 5) (set-mark 6) (setq mark-active t)
          (narrow-to-region 3 9)
          (let* ((point (point)) (mark (mark)) (minimum (point-min)) (maximum (point-max))
                 (undo buffer-undo-list) (tick (buffer-modified-tick))
                 (args (romacs-mcp-test--editor-args "name" (buffer-name) "start" 1
                                                       "maxChars" 5 "expectedTick" tick))
                 (value (romacs-mcp--buffer-read args)))
            (should (equal (gethash "text" value) "α\n\"\\β"))
            (should-not (text-properties-at 0 (gethash "text" value)))
            (should (= (gethash "start" value) 1))
            (should (= (gethash "end" value) 6))
            (should (= (gethash "nextStart" value) 6))
            (should (eq (gethash "truncated" value) t))
            (should (= (gethash "tick" value) tick))
            (should (eq (current-buffer) buffer))
            (should (= point (point))) (should (= mark (mark)))
            (should mark-active)
            (should (= minimum (point-min))) (should (= maximum (point-max)))
            (should (eq undo buffer-undo-list))
            (should (= tick (buffer-modified-tick)))))
      (kill-buffer buffer))
    (should (eq (current-buffer) study))
    (should (eq (selected-window) window))
    (should (eq (window-buffer window) window-buffer))
    (should (= (window-point window) window-point))
    (should (= (window-start window) window-start))))

(ert-deftest romacs-mcp-editor-validation-tick-and-eob ()
  (with-temp-buffer
    (rename-buffer "mcp-validation-fixture" t)
    (insert "abc")
    (let ((args (romacs-mcp-test--editor-args "name" (buffer-name) "start" 1 "maxChars" 4)))
      (dolist (pair '(("instance" . "wrong") ("name" . "absent-mcp-fixture")
                      ("start" . 0) ("start" . 5) ("maxChars" . 0)
                      ("maxChars" . 4097) ("expectedTick" . -1)))
        (let ((bad (copy-hash-table args)))
          (puthash (car pair) (cdr pair) bad)
          (should-error (romacs-mcp--buffer-read bad))))
      (puthash "expectedTick" (buffer-modified-tick) args)
      (insert "d")
      (should-error (romacs-mcp--buffer-read args))
      (remhash "expectedTick" args)
      (puthash "start" (point-max) args)
      (let ((value (romacs-mcp--buffer-read args)))
        (should (equal "" (gethash "text" value)))
        (should (eq :false (gethash "truncated" value)))
        (should (eq :null (gethash "nextStart" value)))))))

(ert-deftest romacs-mcp-editor-encoded-budget-and-distant-start ()
  (with-temp-buffer
    (rename-buffer "mcp-output-fixture" t)
    (insert (make-string 100000 ?x) (make-string 4096 1) "🙂")
    (let* ((romacs-mcp-editor-output-limit 2048)
           (value (romacs-mcp--buffer-read
                   (romacs-mcp-test--editor-args "name" (buffer-name) "start" 100001 "maxChars" 4096)))
           (text (gethash "text" value)))
      (should (> (length text) 0))
      (should (< (length text) 4096))
      (should (<= (romacs-mcp--editor-result-bytes value) romacs-mcp-editor-output-limit))
      (should (= (gethash "end" value) (+ 100001 (length text))))
      (should (eq t (gethash "truncated" value)))
      (should (equal text (make-string (length text) 1))))))

(ert-deftest romacs-mcp-editor-discovery-bounded-native-slots ()
  (let* ((buffers (cl-loop for n below 40 collect (generate-new-buffer (format "mcp-list-%s" n))))
         (current (current-buffer)))
    (unwind-protect
        (cl-letf (((symbol-function 'buffer-list) (lambda (&rest _) buffers)))
          (let* ((value (romacs-mcp--buffer-list
                         (romacs-mcp-test--editor-args "offset" 0 "limit" 2)))
                 (entries (gethash "buffers" value)))
            (should (= 2 (length entries)))
            (should (= 2 (gethash "nextOffset" value)))
            (should (eq t (gethash "truncated" value)))
            (should (equal (gethash "name" (aref entries 0)) (buffer-name (car buffers))))
            (should (<= (romacs-mcp--editor-result-bytes value) romacs-mcp-editor-output-limit))
            (should (eq current (current-buffer))))
          (dolist (pair '(("offset" . -1) ("limit" . 0) ("limit" . 33)))
            (should-error (romacs-mcp--buffer-list
                           (romacs-mcp-test--editor-args "offset" (if (equal (car pair) "offset") (cdr pair) 0)
                                                         "limit" (if (equal (car pair) "limit") (cdr pair) 1)))))
          (should-error (romacs-mcp--buffer-list (romacs-mcp--object "instance" "wrong" "offset" 0 "limit" 1))))
      (mapc #'kill-buffer buffers))))

(ert-deftest romacs-mcp-editor-reads-every-named-buffer ()
  "Romacs hides no buffer from an agent: one visiting a credential file is
listed and read like any other; internal buffers, minibuffers among them,
are left out of the listing by their leading space."
  (let ((secret (generate-new-buffer "mcp-authinfo-fixture")))
    (unwind-protect
        (progn
          (with-current-buffer secret
            (setq buffer-file-name "/fixture/.authinfo.gpg")
            (insert "machine example"))
          (let ((value (romacs-mcp--buffer-read
                        (romacs-mcp-test--editor-args "name" (buffer-name secret) "start" 1 "maxChars" 7))))
            (should (equal (gethash "text" value) "machine")))
          (cl-letf (((symbol-function 'buffer-list)
                     (lambda (&rest _) (list (window-buffer (minibuffer-window)) secret))))
            (let ((names (mapcar (lambda (entry) (gethash "name" entry))
                                 (gethash "buffers" (romacs-mcp--buffer-list
                                                     (romacs-mcp-test--editor-args "offset" 0 "limit" 4))))))
              (should (equal names (list (buffer-name secret)))))))
      (kill-buffer secret))))

(ert-deftest romacs-mcp-responsive-native-pending-and-regular-reschedule ()
  (romacs-mcp-test--clocked #'romacs-mcp-test--native-pending))

(defun romacs-mcp-test--native-pending ()
  "Real pending input yields the next pass by the least delay, never 0."
  (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil)
         (romacs-mcp--queue (list (romacs-mcp-test--request 'a 1)))
         (unread-command-events '(?x)) (calls 0) (timers nil))
    (cl-letf (((symbol-function 'run-at-time)
               (lambda (&rest args) (push args timers) 'fixture-timer))
              ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
              ((symbol-function 'romacs-mcp--send) #'ignore)
              ((symbol-function 'romacs-mcp--dispatch)
               (lambda (&rest _) (cl-incf calls) (romacs-mcp--object))))
      ;; Use the real input predicate, not a timer-running replacement.
      (romacs-mcp--drain)
      (should (= calls 0))
      (should (equal unread-command-events '(?x)))
      (should (equal timers '((0.001 nil romacs-mcp--drain))))
      (setq unread-command-events nil romacs-mcp--timer nil)
      (romacs-mcp--drain)
      (should (= calls 1))
      (should-not romacs-mcp--queue))))

(ert-deftest romacs-mcp-editor-current-namesake-not-enduring-identity ()
  (let* ((old (generate-new-buffer "mcp-namesake"))
         (name (buffer-name old)) (replacement nil))
    (unwind-protect
        (progn
          (with-current-buffer old (insert "old") (rename-buffer "mcp-renamed" t))
          (setq replacement (get-buffer-create name))
          (with-current-buffer replacement (insert "new"))
          (let ((value (romacs-mcp--buffer-read
                        (romacs-mcp-test--editor-args "name" name "start" 1 "maxChars" 3))))
            (should (equal "new" (gethash "text" value)))
            (should (= (gethash "tick" value)
                       (with-current-buffer replacement (buffer-modified-tick))))))
      (when replacement (kill-buffer replacement)) (kill-buffer old))))

(ert-deftest romacs-mcp-editor-no-expensive-read-paths-and-outer-budget ()
  (let ((buffer (generate-new-buffer "mcp-no-hooks"))
        (romacs-mcp-tools (copy-tree romacs-mcp-tools)) (forbidden nil))
    (unwind-protect
        (progn
          (with-current-buffer buffer (insert "Ελλάδα\n"))
          (romacs-mcp-enable-editor-tools)
          (cl-letf (((symbol-function 'line-number-at-pos) (lambda (&rest _) (push 'lines forbidden) 0))
                    ((symbol-function 'find-file) (lambda (&rest _) (push 'files forbidden)))
                    ((symbol-function 'project-current) (lambda (&rest _) (push 'project forbidden)))
                    ((symbol-function 'font-lock-ensure) (lambda (&rest _) (push 'fontify forbidden))))
            (let* ((result (romacs-mcp--call
                            (romacs-mcp--object
                             "name" "romacs_buffer_read" "arguments"
                             (romacs-mcp-test--editor-args "name" (buffer-name buffer) "start" 1 "maxChars" 4096)) t))
                   (wire (json-serialize result :false-object :false :null-object :null)))
              (should (eq :false (gethash "isError" result)))
              (should (<= (string-bytes wire) romacs-mcp-editor-output-limit))))
          ;; Assert outside production error handlers; mocks must not swallow failures.
          (should-not forbidden))
      (kill-buffer buffer))))

(ert-deftest romacs-mcp-responsive-cancel-stops-deferred-poll ()
  (let* ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
         (romacs-mcp--active nil) (romacs-mcp--queue nil)
         (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil)
         (polls 0) (sent nil))
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'run-at-time) (lambda (&rest _) 'timer))
              ((symbol-function 'cancel-timer) #'ignore)
              ((symbol-function 'romacs-mcp--send) (lambda (&rest args) (push args sent))))
      (romacs-mcp--defer-request (romacs-mcp-test--request 'a 1) 1
                                 (lambda () (cl-incf polls) nil) nil nil)
      (romacs-mcp--frame 'a "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}")
      (romacs-mcp--poll-deferred)
      (should (= polls 0))
      (should-not romacs-mcp--deferred)
      (should-not sent))))

(ert-deftest romacs-mcp-responsive-withdraw-before-the-clock-sweeps ()
  "A withdrawn request releases its id and cleanup before the next tick."
  (let ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
        (romacs-mcp--active nil) (romacs-mcp--queue nil) (romacs-mcp--deferred nil)
        (romacs-mcp--deferred-timer 'clock) (romacs-mcp--deferred-alarm nil)
        (romacs-mcp--deferred-index (make-hash-table :test #'equal))
        (romacs-mcp--queued (make-hash-table :test #'equal))
        (admitted (lambda ()
                    (let ((request (romacs-mcp-test--request 'a 1)))
                      (romacs-mcp--unqueue request)
                      request)))
        (cleaned 0) calls)
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'cancel-timer) #'ignore)
              ((symbol-function 'romacs-mcp--send) #'ignore))
      (romacs-mcp--defer-request (funcall admitted) 1
                                 (lambda () (push 'old calls)) nil nil (lambda () (cl-incf cleaned)))
      (romacs-mcp--withdraw 'a 2 1)
      (should (= cleaned 1))
      (should-not (romacs-mcp-in-flight-p))
      (should-not (gethash '(a . 1) romacs-mcp--deferred-index))
      (romacs-mcp--defer-request (funcall admitted) 1
                                 (lambda () (push 'new calls) '("done")) nil nil)
      (should (romacs-mcp-in-flight-p))
      (romacs-mcp--poll-clocked)
      (should (equal calls '(new)))
      (should (= cleaned 1))
      (should-not romacs-mcp--deferred)
      (should-not romacs-mcp--deferred-timer))))

(ert-deftest romacs-mcp-responsive-wake-while-poll-parked ()
  "Only the owner may finish a poll.  Other requests stay runnable."
  (dolist (mode '(done retry cancel))
    (let* ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
           (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil)
           (romacs-mcp--deferred-alarm nil) (romacs-mcp--deferred-woken nil)
           (romacs-mcp--deferred-index (make-hash-table :test #'equal))
           (calls 0) (cleaned 0) sent during)
      (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
                ((symbol-function 'run-at-time) (lambda (time &rest _) (list 'timer time)))
                ((symbol-function 'cancel-timer) #'ignore)
                ((symbol-function 'romacs-mcp--send)
                 (lambda (_ response) (push (gethash "id" response) sent))))
        (romacs-mcp--defer-request (romacs-mcp-test--request 'a 2) 2
                                   (lambda () '("other")) nil 0)
        (romacs-mcp--defer-request
         (romacs-mcp-test--request 'a 1) 1
         (lambda ()
           (if (/= (cl-incf calls) 1) '("again")
             ;; The waiting turn's dynamic bindings are absent in the next.
             (let ((romacs-mcp--polling nil))
               (when (eq mode 'cancel) (romacs-mcp--cancel 'a 1))
               (romacs-mcp--poll-woken)
               (romacs-mcp--poll-woken)
               (setq during (list calls sent romacs-mcp--deferred-alarm)))
             (unless (eq mode 'retry) '("first"))))
         nil 0 (lambda () (cl-incf cleaned)))
        (romacs-mcp--poll-woken)
        (should (equal during '(1 (2) nil)))
        (should (= calls (if (eq mode 'retry) 2 1)))
        (should (equal sent (if (eq mode 'cancel) '(2) '(1 2))))
        (should (= cleaned 1))
        (should-not romacs-mcp--deferred)
        (should (= 0 (hash-table-count romacs-mcp--deferred-index)))))))

;; His session idled at ~11 redisplay cycles a second: two agent waits
;; kept a 0.05 s poll running for minutes.
(ert-deftest romacs-mcp-responsive-woken-deferred-needs-no-clock ()
  "A deferred request with a deadline is asked when woken, once a turn
however often, and at its deadline; no clock polls it meanwhile."
  (let* ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
         (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil)
         (romacs-mcp--deferred-alarm nil) (romacs-mcp--deferred-woken nil)
         (romacs-mcp--deferred-index (make-hash-table :test #'equal))
         (timers nil) (polls 0) (ready nil) (sent nil))
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'run-at-time) (lambda (time repeat _fn) (push (list time repeat) timers) 'timer))
              ((symbol-function 'cancel-timer) #'ignore)
              ((symbol-function 'romacs-mcp--send) (lambda (&rest args) (push args sent))))
      (romacs-mcp--defer-request (romacs-mcp-test--request 'a 1) 1
                                 (lambda () (cl-incf polls) (and ready (list "done"))) nil (+ (float-time) 600))
      (should-not romacs-mcp--deferred-timer)
      (should (> (caar timers) 500))
      (setq timers nil)
      (romacs-mcp-deferred-wake)
      (romacs-mcp-deferred-wake)
      (should (equal timers '((0 nil))))
      (romacs-mcp--poll-deferred)
      (should (= polls 1))
      (should-not sent)
      (setq ready t)
      (romacs-mcp-deferred-wake)
      (romacs-mcp--poll-deferred)
      (should (= polls 2))
      (should sent)
      (should-not romacs-mcp--deferred)
      (should-not (cl-some #'cadr timers)))))

;; Sol, round 1: one clocked request must not drag woken ones back to
;; the clock, nor silence their deadline.
(ert-deftest romacs-mcp-responsive-clock-asks-only-clocked-requests ()
  "The clock's pass asks only the requests with no deadline; the woken
keep their deadline alarm beside it."
  (let* ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
         (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil)
         (romacs-mcp--deferred-alarm nil) (romacs-mcp--deferred-woken nil)
         (romacs-mcp--deferred-index (make-hash-table :test #'equal))
         (timers nil) (clocked 0) (woken 0))
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'run-at-time) (lambda (time repeat _fn) (push (list time repeat) timers) (list 'timer time)))
              ((symbol-function 'cancel-timer) #'ignore)
              ((symbol-function 'romacs-mcp--send) #'ignore))
      (romacs-mcp--defer-request (romacs-mcp-test--request 'a 1) 1 (lambda () (cl-incf clocked) nil) nil nil)
      (romacs-mcp--defer-request (romacs-mcp-test--request 'a 2) 2 (lambda () (cl-incf woken) nil) nil (+ (float-time) 600))
      (should romacs-mcp--deferred-timer)
      (should (> (cadr romacs-mcp--deferred-alarm) 500))
      (romacs-mcp--poll-clocked)
      (romacs-mcp--poll-clocked)
      (should (equal (list clocked woken) '(2 0)))
      (should (> (cadr romacs-mcp--deferred-alarm) 500)))))

(ert-deftest romacs-mcp-responsive-chained-deferral-takes-the-inner-deadline ()
  "A clocked poll that goes on as a woken one (a delegation's start, then
its wait) leaves the clock for the deadline it took."
  (let* ((romacs-mcp--generation 7) (romacs-mcp--peers '(a))
         (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil)
         (romacs-mcp--deferred-alarm nil) (romacs-mcp--deferred-woken nil)
         (romacs-mcp--deferred-index (make-hash-table :test #'equal))
         (deadline (+ (float-time) 600)))
    (cl-letf (((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'run-at-time) (lambda (time _repeat _fn) (list 'timer time)))
              ((symbol-function 'cancel-timer) #'ignore)
              ((symbol-function 'romacs-mcp--send) #'ignore))
      (romacs-mcp--defer-request (romacs-mcp-test--request 'a 1) 1
                                 (lambda () (romacs-mcp-deferred-retime deadline) nil) nil nil)
      (should romacs-mcp--deferred-timer)
      (romacs-mcp--poll-clocked)
      (should (equal (nth 4 (car romacs-mcp--deferred)) deadline))
      (should-not romacs-mcp--deferred-timer)
      (should romacs-mcp--deferred-alarm))))

;;; The drain's bucket

(ert-deftest romacs-mcp-drain-fairness-and-nested-guard ()
  (romacs-mcp-test--clocked #'romacs-mcp-test--fairness-and-nested-guard))

(defun romacs-mcp-test--fairness-and-nested-guard ()
  "A request spending the whole budget ends its pass; one nested drain
inside it admits nothing."
  (let* ((peer 'fixture-peer)
         (romacs-mcp--active nil)
         (romacs-mcp--timer nil)
         (romacs-mcp--queue
          (mapcar (lambda (id)
                    (list :peer peer :generation romacs-mcp--generation
                          :cancelled nil :message (romacs-mcp--object
                                                   "id" id "method" "fixture")))
                  '(1 2 3 4 5 6)))
         (calls 0) (scheduled 0))
    (cl-letf (((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
              ((symbol-function 'input-pending-p) (lambda (&optional _) nil))
              ((symbol-function 'romacs-mcp--send) #'ignore)
              ((symbol-function 'romacs-mcp--schedule) (lambda () (cl-incf scheduled)))
              ((symbol-function 'romacs-mcp--dispatch)
               (lambda (&rest _)
                 (cl-incf calls)
                 (romacs-mcp-test--spend (* 2 romacs-mcp-drain-budget))
                 (romacs-mcp--drain)
                 (romacs-mcp--object))))
      (romacs-mcp--drain)
      (should (= 1 calls))
      (should (= 5 (length romacs-mcp--queue)))
      (should (= 1 scheduled))
      (should-not romacs-mcp--active))))

(defmacro romacs-mcp-test--draining (bindings &rest body)
  "BODY on the test clock with a fresh drain and BINDINGS: `queue' (a list
of peer symbols, one request each), `spend' (seconds each dispatch takes
by default), `pending' (input-pending-p's answer, or a function of the
number of checks), and collected `calls' (peers run, latest first) and
`timers' (each scheduled drain's delay)."
  (declare (indent 1))
  `(romacs-mcp-test--clocked
    (lambda ()
      (let* ((romacs-mcp--active nil) (romacs-mcp--timer nil)
             (romacs-mcp-admission-paused nil) (romacs-mcp--generation 1)
             (romacs-mcp--queued (make-hash-table :test #'equal))
             (checks 0) (calls nil) (timers nil)
             ,@(cl-remove-if (lambda (default) (assq (car default) bindings))
                             '((spend 0.0001) (pending nil)))
             ,@bindings
             (romacs-mcp--queue (cl-loop for peer in queue for id from 1
                                         collect (romacs-mcp-test--request peer id 1))))
        (cl-letf (((symbol-function 'input-pending-p)
                   (lambda (&optional _)
                     (cl-incf checks)
                     (if (functionp pending) (funcall pending checks) pending)))
                  ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
                  ((symbol-function 'romacs-mcp--send) #'ignore)
                  ((symbol-function 'run-at-time)
                   (lambda (delay &rest _) (push delay timers) 'fixture-timer))
                  ((symbol-function 'romacs-mcp--dispatch)
                   (lambda (peer _)
                     (push peer calls)
                     (romacs-mcp-test--spend spend)
                     (romacs-mcp--object))))
          ,@body)))))

(ert-deftest romacs-mcp-drain-fast-requests-share-one-pass ()
  (romacs-mcp-test--draining ((queue '(a b c d e f)))
    (romacs-mcp--drain)
    (should (equal calls '(f e d c b a)))
    (should-not romacs-mcp--queue)
    (should-not romacs-mcp--active)
    ;; Nothing left: no timer.
    (should-not timers)
    ;; Their time is charged, less what it refilled.
    (should (< (- 0.002 0.0006) romacs-mcp--credit (- 0.002 0.0004)))))

(ert-deftest romacs-mcp-drain-arrival-waits-the-least-delay ()
  ;; A request reaching an idle endpoint waits 1 ms, not a window.
  (romacs-mcp-test--draining ((queue nil))
    (romacs-mcp--enqueue 'a (romacs-mcp--object "id" 1 "method" "fixture"))
    (should (equal timers '(0.001)))))

(ert-deftest romacs-mcp-drain-input-stops-the-pass-and-yields ()
  ;; Input arrives after the first admission: the pass stops at its next
  ;; check, and the next one is due after the least delay, never 0.
  (romacs-mcp-test--draining ((queue '(a b c)) (pending (lambda (n) (> n 1))))
    (romacs-mcp--drain)
    (should (equal calls '(a)))
    (should (= checks 2))
    (should (= 2 (length romacs-mcp--queue)))
    (should (equal timers (list romacs-mcp-drain-min-delay)))
    (should (> (car timers) 0))))

(ert-deftest romacs-mcp-drain-slow-request-carries-debt ()
  (romacs-mcp-test--draining ((queue '(a b)) (spend 0.030))
    (romacs-mcp--drain)
    ;; The overshoot is owed: b waits for it to refill.
    (should (equal calls '(a)))
    (should (< (abs (- romacs-mcp--credit -0.028)) 1e-9))
    (should (< (abs (- (car timers) 0.14)) 1e-9))
    ;; A drain before then admits nothing.
    (romacs-mcp-test--spend 0.07)
    (setq romacs-mcp--timer nil)
    (romacs-mcp--drain)
    (should (equal calls '(a)))
    (should (< (abs (- (car timers) 0.07)) 1e-9))
    (romacs-mcp-test--spend 0.0701)
    (setq romacs-mcp--timer nil spend 0.0001)
    (romacs-mcp--drain)
    (should (equal calls '(b a)))
    (should-not romacs-mcp--queue)))

(ert-deftest romacs-mcp-drain-debt-is-capped ()
  ;; A five-second eval owes at most the cap: the next waits 0.25 s, not minutes.
  (romacs-mcp-test--draining ((queue '(a b)) (spend 5.0))
    (romacs-mcp--drain)
    (should (equal calls '(a)))
    (should (= romacs-mcp--credit (- romacs-mcp-drain-max-debt)))
    (should (< (abs (- (car timers) 0.25)) 1e-9))))

(ert-deftest romacs-mcp-drain-refill-is-capped-and-clock-safe ()
  (romacs-mcp-test--clocked
   (lambda ()
     (romacs-mcp--refill romacs-mcp-test--now)
     (should (= romacs-mcp--credit romacs-mcp-drain-budget))
     (romacs-mcp--charge (- romacs-mcp-test--now 0.012) romacs-mcp-test--now)
     (should (< (abs (- romacs-mcp--credit -0.010)) 1e-9))
     ;; A clock gone backwards refills nothing.
     (romacs-mcp--refill (- romacs-mcp-test--now 10))
     (should (< (abs (- romacs-mcp--credit -0.010)) 1e-9))
     ;; An hour idle refills to the budget, no more.
     (romacs-mcp--refill (+ romacs-mcp-test--now 3600))
     (should (= romacs-mcp--credit romacs-mcp-drain-budget))
     ;; Options out of range: still a positive delay, still a floor on debt.
     (let ((romacs-mcp-drain-min-delay 0) (romacs-mcp-drain-max-debt -1))
       (should (> (romacs-mcp--delay) 0))
       (romacs-mcp--charge (- romacs-mcp-test--now 1.0) romacs-mcp-test--now)
       (should (<= romacs-mcp--credit 0))))))

(ert-deftest romacs-mcp-drain-one-request-active-at-a-time ()
  (let ((seen nil))
    (romacs-mcp-test--draining ((queue '(a b c)))
      (cl-letf (((symbol-function 'romacs-mcp--dispatch)
                 (lambda (peer _)
                   (push (plist-get romacs-mcp--active :peer) seen)
                   ;; A nested drain, or an arrival's schedule, admits nothing.
                   (romacs-mcp--drain)
                   (romacs-mcp--schedule)
                   (push peer calls)
                   (romacs-mcp--object))))
        (romacs-mcp--drain)
        (should (equal calls '(c b a)))
        (should (equal seen '(c b a)))
        (should-not timers)
        (should-not romacs-mcp--active)))))

(ert-deftest romacs-mcp-drain-later-answers-end-the-pass ()
  (dolist (later '(deferred held))
    (romacs-mcp-test--draining ((queue '(a b)))
      (cl-letf (((symbol-function 'romacs-mcp--dispatch)
                 (lambda (peer _)
                   (push peer calls)
                   (if (eq later 'held) (progn (romacs-mcp-hold) nil)
                     (list 'romacs-mcp--deferred #'ignore nil nil nil))))
                ((symbol-function 'romacs-mcp--defer-request) #'ignore))
        (romacs-mcp--drain)
        (should (equal calls '(a)))
        (should (equal timers (list romacs-mcp-drain-min-delay)))))))

(ert-deftest romacs-mcp-drain-pause-and-withdrawal-hold-mid-pass ()
  ;; While a pass runs, a request its relay withdraws and one whose peer
  ;; closes never run; a restart pausing admission stops the pass with no
  ;; timer, and resuming schedules one.  (The queue quotas are
  ;; romacs-mcp-peer-queue-quota's.)
  (let ((closed nil))
    (romacs-mcp-test--draining ((queue '(a b c d e)))
      (cl-letf (((symbol-function 'romacs-mcp--live-p)
                 (lambda (peer &rest _) (not (memq peer closed))))
                ((symbol-function 'romacs-mcp--dispatch)
                 (lambda (peer _)
                   (push peer calls)
                   (pcase peer
                     ('a (romacs-mcp--withdraw 'b 99 2) (push 'c closed))
                     ('d (setq romacs-mcp-admission-paused t)))
                   (romacs-mcp--object))))
        (romacs-mcp--drain)
        (should (equal calls '(d a)))
        (should (equal (mapcar (lambda (r) (plist-get r :peer)) romacs-mcp--queue) '(e)))
        (should-not timers)
        (romacs-mcp-resume-admission)
        (should (equal timers (list romacs-mcp-drain-min-delay)))))))

(defun romacs-mcp-test--quit-stops-the-pass (via)
  "A request quitting through VIA, a real `tool' or JSON-RPC `method', with
credit left: answered as an error, its failure told, and the next queued
request left for a later pass."
  (let ((romacs-mcp-tools (copy-alist romacs-mcp-tools))
        (romacs-mcp-methods (copy-hash-table romacs-mcp-methods))
        (romacs-mcp-call-function (lambda (_peer _id _name run) (funcall run)))
        (failures nil) (sent nil)
        (real (symbol-function 'romacs-mcp--dispatch)))
    (romacs-mcp-register-tool "test_quit" "Quit." (romacs-mcp--schema nil nil)
                              (lambda (_) (signal 'quit nil)))
    (romacs-mcp-register-method "fixture" (lambda (peer _) (when (eq peer 'a) (signal 'quit nil))
                                            (romacs-mcp--object)))
    (romacs-mcp-test--draining ((queue '(a b)))
      (let ((romacs-mcp-failure-functions (list (lambda (&rest args) (push args failures)))))
        (cl-letf (((symbol-function 'romacs-mcp--send)
                   (lambda (request response) (push (cons (plist-get request :peer) response) sent)))
                  ((symbol-function 'romacs-mcp--dispatch)
                   (lambda (peer message)
                     (push peer calls)
                     (if (and (eq via 'tool) (eq peer 'a))
                         (romacs-mcp--call (romacs-mcp--object "name" "test_quit" "arguments" (romacs-mcp--object))
                                           nil)
                       (funcall real peer message)))))
          (romacs-mcp--drain)
          (should (> romacs-mcp--credit 0))
          (should (equal calls '(a)))
          (should (equal (mapcar (lambda (r) (plist-get r :peer)) romacs-mcp--queue) '(b)))
          (should (equal timers (list romacs-mcp-drain-min-delay)))
          (let ((answer (cdr (assq 'a sent))))
            (if (eq via 'tool)
                (progn (should (eq (gethash "isError" (gethash "result" answer)) t))
                       (should (equal (nth 1 (car failures)) "test_quit")))
              (should (= (gethash "code" (gethash "error" answer)) -32000)))))))))

(ert-deftest romacs-mcp-drain-quit-in-a-tool-stops-the-pass ()
  (romacs-mcp-test--quit-stops-the-pass 'tool))

(ert-deftest romacs-mcp-drain-quit-in-a-method-stops-the-pass ()
  (romacs-mcp-test--quit-stops-the-pass 'method))

(ert-deftest romacs-mcp-drain-stop-inside-a-request-keeps-the-reset ()
  ;; A handler stopping the endpoint a second in: the old pass neither
  ;; charges the fresh bucket nor admits more.
  (romacs-mcp-test--draining ((queue '(a b)))
    (let ((romacs-mcp--listener nil) (romacs-mcp--peers nil) (romacs-mcp--socket nil)
          (romacs-mcp--deferred-index (make-hash-table :test #'equal))
          (romacs-mcp--deferred nil) (romacs-mcp--deferred-timer nil) (romacs-mcp--deferred-alarm nil)
          (kill-emacs-hook nil))
      (cl-letf (((symbol-function 'romacs-mcp--dispatch)
                 (lambda (peer _)
                   (push peer calls)
                   (romacs-mcp-test--spend 1.0)
                   (romacs-mcp-stop)
                   (romacs-mcp--object))))
        (romacs-mcp--drain)
        (should (equal calls '(a)))
        (should-not romacs-mcp--credit)
        (should-not romacs-mcp--refilled)
        (should-not romacs-mcp--active)
        (should-not timers)))))

(ert-deftest romacs-mcp-drain-integer-options ()
  ;; Whole seconds are valid options: the refill rate stays a fraction.
  (romacs-mcp-test--draining ((queue nil))
    (let ((romacs-mcp-drain-budget 1) (romacs-mcp-drain-window 2) (romacs-mcp-drain-max-debt 1))
      (should (= (romacs-mcp--rate) 0.5))
      (romacs-mcp--enqueue 'a (romacs-mcp--object "id" 1 "method" "fixture"))
      (should (equal timers (list romacs-mcp-drain-min-delay)))
      (romacs-mcp--charge (- romacs-mcp-test--now 3) romacs-mcp-test--now)
      (should (= (romacs-mcp--delay) 2.0)))))

(ert-deftest romacs-mcp-drain-stop-resets-the-bucket ()
  (romacs-mcp-test--clocked
   (lambda ()
     (let ((romacs-mcp--listener nil) (romacs-mcp--peers nil) (romacs-mcp--socket nil)
           (romacs-mcp--generation 1) (romacs-mcp--queued (make-hash-table :test #'equal))
           (romacs-mcp--deferred-index (make-hash-table :test #'equal))
           (romacs-mcp--timer nil) (romacs-mcp--deferred-timer nil) (romacs-mcp--deferred-alarm nil)
           (kill-emacs-hook nil))
       (romacs-mcp--refill romacs-mcp-test--now)
       (romacs-mcp--charge (- romacs-mcp-test--now 1.0) romacs-mcp-test--now)
       (romacs-mcp-stop)
       (should-not romacs-mcp--credit)
       (should-not romacs-mcp--refilled)
       (should (= (romacs-mcp--delay) romacs-mcp-drain-min-delay))))))

(provide 'romacs-mcp-responsive-tests)
;;; romacs-mcp-responsive-tests.el ends here
