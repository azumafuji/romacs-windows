;;; romacs-ui-motion-tests.el --- Reusable GPU motion and the showcase  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; lisp/romacs/ui/romacs-ui-motion.el's marks, sweeps, beacons and flashes: the
;; still text each inserts, the display element it registers with
;; lisp/romacs/ui/romacs-animate.el in a root window and in a child frame, a
;; flash's cleanup, and lisp/romacs/ui/romacs-ui-showcase.el's buffer.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-ui-motion)
(require 'romacs-ui-showcase)

(defmacro romacs-ui-motion-tests--with (buffer &rest body)
  "Run BODY with no animation registered and BUFFER a new current buffer."
  (declare (indent 1))
  `(let ((romacs-animate--animations nil) (romacs-animate--elements nil)
         (romacs-animate--timer nil) (romacs-animate--interval nil) (romacs-animate--retry nil)
         (post-command-hook nil) (window-size-change-functions nil)
         (after-focus-change-function #'ignore) (timer-list nil)
         (origin (window-buffer)) (,buffer (generate-new-buffer " *ui-motion-test*")))
     (unwind-protect
         (with-current-buffer ,buffer ,@body)
       (set-window-buffer (selected-window) origin)
       (mapc (lambda (animation) (romacs-animate-stop (romacs-animate--slot animation :id)))
             (copy-sequence romacs-animate--animations))
       (when (buffer-live-p ,buffer) (kill-buffer ,buffer)))))

(defun romacs-ui-motion-tests--element (id &optional window)
  "The display element animation ID gives WINDOW (default the selected)."
  (let ((animation (romacs-animate--get id)))
    (with-current-buffer (romacs-animate--slot animation :buffer)
      (funcall (romacs-animate--slot animation :element) (or window (selected-window))))))

;;;; Inserted blocks

(ert-deftest romacs-ui-mark-inserts-a-still-r-and-registers-its-kind ()
  (romacs-ui-motion-tests--with buffer
    (insert "ab\n")
    (should (eq (romacs-ui-mark-insert 'mark :style 'spin) 'mark))
    (should (equal (buffer-substring-no-properties 4 (point-max)) "⠀R⠀\n⠀⠀⠀"))
    (should (eq (get-text-property 4 'romacs-ui-motion buffer) 'mark))
    (should (memq 'romacs-ui-mark (ensure-list (get-text-property 5 'face))))
    (should (equal (romacs-ui-motion-tests--element 'mark)
                   '(:start 4 :cols 3 :rows 2 :kind (mark spin 1 romacs-ui-mark romacs-ui-mark-accent))))))

(ert-deftest romacs-ui-mark-compact-starts-on-its-r ()
  (romacs-ui-motion-tests--with buffer
    (insert "  ")
    (romacs-ui-mark-insert 'mark :cols 2 :rows 1 :face 'no-such-face-at-all)
    (should (equal (buffer-string) "  R⠀"))
    (should (equal (plist-get (romacs-ui-motion-tests--element 'mark) :kind)
                   '(mark glitch 1 romacs-ui-mark romacs-ui-mark-accent)))))

(ert-deftest romacs-ui-mark-rows-below-start-at-its-column ()
  (romacs-ui-motion-tests--with buffer
    (insert "    ")
    (romacs-ui-mark-insert 'mark :cols 3 :rows 3)
    (should (equal (buffer-string) "    ⠀⠀⠀\n    ⠀R⠀\n    ⠀⠀⠀"))))

(ert-deftest romacs-ui-motion-draws-nothing-once-its-block-is-gone ()
  (romacs-ui-motion-tests--with buffer
    (romacs-ui-beacon-insert 'dot)
    (should (romacs-ui-motion-tests--element 'dot))
    (erase-buffer)
    (insert "other text")
    (should-not (romacs-ui-motion-tests--element 'dot))
    ;; Inserted again under the same ID, it shows again.
    (goto-char (point-min))
    (romacs-ui-beacon-insert 'dot)
    (should (equal (romacs-ui-motion-tests--element 'dot) '(:start 1 :cols 1 :rows 1 :kind (beacon 1 romacs-ui-beacon))))
    (should (= (length romacs-animate--animations) 1))))

(ert-deftest romacs-ui-rule-sweep-inserts-a-rule-and-replays ()
  (romacs-ui-motion-tests--with buffer
    (romacs-ui-rule-sweep-insert 'sweep :cols 6 :looping 'yes)
    (should (equal (buffer-string) "──────"))
    (should (equal (romacs-ui-motion-tests--element 'sweep)
                   '(:start 1 :cols 6 :rows 1 :kind (rule-sweep 1 romacs-ui-rule romacs-ui-rule-accent t))))
    (romacs-ui-rule-sweep-trigger 'sweep)
    (romacs-ui-rule-sweep-trigger 'sweep)
    (should (= (nth 1 (plist-get (romacs-ui-motion-tests--element 'sweep) :kind)) 3))))

(ert-deftest romacs-ui-motion-stops-with-its-buffer ()
  (romacs-ui-motion-tests--with buffer
    (romacs-ui-beacon-insert 'dot)
    (romacs-ui-mark-insert 'mark)
    (should (= (length romacs-animate--animations) 2))
    (kill-buffer buffer)
    (should-not romacs-animate--animations)))

;;;; Root and child frames

(ert-deftest romacs-ui-motion-places-each-kind-in-a-root-window-and-a-child-frame ()
  (romacs-ui-motion-tests--with buffer
    (cl-letf (((symbol-function 'romacs-animate--display-p) (lambda () t))
              ((symbol-function 'romacs-animate-motion-p) (lambda () t)))
      (romacs-ui-mark-insert 'mark :cols 2 :rows 1)
      (romacs-ui-beacon-insert 'dot)
      (romacs-ui-rule-sweep-insert 'sweep :cols 4)
      (romacs-ui-flash (point-min) (point-max))
      (let ((child (romacs--create-frame `((parent-frame . ,(selected-frame)) (width . 20) (height . 3))))
            (kinds (lambda () (sort (mapcar (lambda (e) (car (nth 8 e))) romacs-animate--elements)
                                    (lambda (a b) (string< a b))))))
        ;; A new frame shows the current buffer: start with it elsewhere.
        (set-window-buffer (frame-root-window child) origin)
        (unwind-protect
            (dolist (window (list (selected-window) (frame-root-window child)))
              (set-window-buffer window buffer)
              (dolist (animation romacs-animate--animations)
                (romacs-animate-refresh (romacs-animate--slot animation :id)))
              (should (equal (funcall kinds) '(beacon flash mark rule-sweep)))
              (should (cl-every (lambda (e) (eq (nth 1 e) window)) romacs-animate--elements))
              (set-window-buffer window origin))
          (delete-frame child))))))

;;;; Flash

(ert-deftest romacs-ui-flash-covers-its-text-and-settles-without-leaking ()
  (romacs-ui-motion-tests--with buffer
    (insert "first line\nsecond, longer line\nend")
    (let* ((id (romacs-ui-flash 1 (+ 1 (length "first line\nsecond"))))
           (first (romacs-ui-motion-epoch id)))
      (should (equal (romacs-ui-motion-tests--element id)
                     `(:start 1 :cols 10 :rows 2 :kind (flash ,first romacs-ui-flash 240))))
      ;; A second flash replaces the first: one registration, a new epoch.
      (should (equal (romacs-ui-flash 12 18 :duration-ms 100) id))
      (should (= (length romacs-animate--animations) 1))
      (let ((second (romacs-ui-motion-epoch id)))
        (should (> second first))
        (should (equal (romacs-ui-motion-tests--element id)
                       `(:start 12 :cols 6 :rows 1 :kind (flash ,second romacs-ui-flash 100))))
        ;; The first flash's settling leaves the second alone; its own ends it.
        (romacs-ui-motion--settle id buffer first)
        (should (romacs-animate-buffer id))
        (romacs-ui-motion--settle id buffer second)
        (should-not (romacs-animate-buffer id))
        (should-not romacs-animate--animations)
        (should-not romacs-ui-motion--epochs)
        (should (equal (buffer-string) "first line\nsecond, longer line\nend"))))))

(defun romacs-ui-motion-tests--settle-timers ()
  "The pending flash cleanups."
  (cl-remove-if-not (lambda (timer) (eq (timer--function timer) #'romacs-ui-motion--settle)) timer-list))

(defun romacs-ui-motion-tests--fire (timer)
  "Run TIMER as the timer loop does: taken off the list, then called."
  (cancel-timer timer)
  (apply (timer--function timer) (timer--args timer)))

(ert-deftest romacs-ui-flash-schedules-its-own-cleanup ()
  (romacs-ui-motion-tests--with buffer
    (insert "text")
    (romacs-ui-flash 1 5 :duration-ms 100)
    (should (= (length (romacs-ui-motion-tests--settle-timers)) 1))))

(ert-deftest romacs-ui-flash-long-short-long-keeps-the-last-flash ()
  "A short flash settling between two long ones never ends the newest."
  (romacs-ui-motion-tests--with buffer
    (insert "some text here")
    (let* ((id (romacs-ui-flash 1 5 :duration-ms 1000))
           (long (romacs-ui-motion-epoch id)))
      (romacs-ui-flash 1 5 :duration-ms 50)
      (let ((short (romacs-ui-motion-epoch id)))
        ;; One cleanup: the long flash's went with it.
        (should (= (length (romacs-ui-motion-tests--settle-timers)) 1))
        (romacs-ui-motion-tests--fire (car (romacs-ui-motion-tests--settle-timers)))
        (should-not (romacs-animate-buffer id))
        (romacs-ui-flash 1 5 :duration-ms 1000)
        (let ((last (romacs-ui-motion-epoch id)))
          (should (> last short long))
          ;; The first long flash's cleanup, had it fired, matches nothing.
          (romacs-ui-motion--settle id buffer long)
          (should (romacs-animate-buffer id))
          (should (= (length (romacs-ui-motion-tests--settle-timers)) 1))
          (romacs-ui-motion--settle id buffer last)
          (should-not (romacs-animate-buffer id)))))))

(ert-deftest romacs-ui-flash-goes-with-a-major-mode-change ()
  "A new major mode clears the flash's locals: its cleanup and its
registration go with them, never left running unowned."
  (romacs-ui-motion-tests--with buffer
    (insert "text")
    (let ((id (romacs-ui-flash 1 5 :duration-ms 1000)))
      (should (romacs-animate-buffer id))
      (should (= (length (romacs-ui-motion-tests--settle-timers)) 1))
      (fundamental-mode)
      (should-not (romacs-animate-buffer id))
      (should-not (romacs-ui-motion-tests--settle-timers))
      (should-not romacs-ui-motion--flash-timer))))

(ert-deftest romacs-ui-beacon-still-is-the-same-dot-at-rest ()
  (romacs-ui-motion-tests--with buffer
    (romacs-ui-beacon-insert 'live)
    (romacs-ui-beacon-insert 'idle :face 'romacs-ui-muted :still t)
    (should (equal (buffer-string) "●●"))
    (should-not (romacs-animate-paused-p 'live))
    (should (romacs-animate-paused-p 'idle))
    (should (equal (plist-get (romacs-ui-motion-tests--element 'idle) :kind) '(beacon 1 romacs-ui-muted)))))

;;;; Badge and showcase

(ert-deftest romacs-ui-floating-badge-fills-its-buffer-in-batch ()
  (let ((romacs-animate--animations nil) (romacs-animate--elements nil))
    (unwind-protect
        (with-current-buffer (romacs-ui-floating-badge "Synced" :body "3 new" :style 'fade :width 10)
          (should (equal (buffer-substring-no-properties (point-min) (point-max))
                         (concat "R⠀ Synced\n" (make-string 10 ?─) "\n3 new")))
          (should (equal (plist-get (romacs-ui-motion-tests--element 'romacs-ui-badge) :kind)
                         '(mark fade 1 romacs-ui-mark romacs-ui-mark-accent)))
          (should-not (romacs-ui-floating-badge-visible-p)))
      (kill-buffer romacs-ui-badge-buffer))))

(ert-deftest romacs-ui-showcase-shows-every-component ()
  (let ((romacs-animate--animations nil) (romacs-animate--elements nil))
    (unwind-protect
        (with-current-buffer (save-window-excursion (romacs-ui-showcase))
          (let ((text (buffer-string)))
            (dolist (part '("Romacs UI Kit" "Motion" "Rules" "Pills and chips" "Key-value" "Callouts"
                            "── Hairline" "━━ Accent" "══ Double" "╌╌ Dashed" "── Inset" "▌ Warning" "+4 " "● Running"
                            "● hue 7"))
              (should (string-search part text))))
          (should (>= (length romacs-animate--animations) 10))
          (should (cl-loop for pos from (point-min) below (point-max)
                           thereis (equal (get-text-property pos 'display) '(space :width text :rule accent))))
          ;; Five labelled rules, no stray plain one; the settled beacons rest.
          (should-not (cl-loop for pos from (point-min) below (point-max)
                               thereis (equal (get-text-property pos 'display) '(space :width text :rule hairline))))
          (should (romacs-animate-paused-p '(romacs-ui-showcase-beacon "Idle")))
          (should-not (romacs-animate-paused-p '(romacs-ui-showcase-beacon "Running")))
          ;; Folding turns the section's chevron.
          (goto-char (point-min))
          (search-forward "Rules  5 styles")
          (romacs-sections-toggle)
          (should (string-prefix-p "▸" (buffer-substring (line-beginning-position) (line-end-position))))
          (romacs-sections-toggle)
          (should (string-prefix-p "▾" (buffer-substring (line-beginning-position) (line-end-position)))))
      (kill-buffer romacs-ui-showcase-buffer))))

(ert-deftest romacs-ui-showcase-hints-name-no-literal-key ()
  (with-temp-buffer
    (romacs-ui-showcase-mode)
    (let ((hints (romacs-ui-showcase--hints)))
      (should (string-search "flash line" hints))
      (should (string-search "fold" hints))
      (should (eq (get-text-property 0 'face hints) 'help-key-binding)))))

(provide 'romacs-ui-motion-tests)
;;; romacs-ui-motion-tests.el ends here
