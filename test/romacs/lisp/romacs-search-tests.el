;;; romacs-search-tests.el --- Isearch with its matches at hand  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-search)
(require 'romacs-search-floater)
(require 'romacs-agent-log)

(defmacro romacs-search-tests--with (text &rest body)
  "BODY in a shown buffer of TEXT, point at its start, the mode on."
  (declare (indent 1))
  `(let ((buffer (generate-new-buffer "search")) (was romacs-search-mode)
         (search-ring nil) (regexp-search-ring nil) (inhibit-message t) (search-slow-speed -1))
     (unwind-protect
         (save-window-excursion
           (switch-to-buffer buffer)
           (insert ,text)
           (goto-char (point-min))
           (romacs-search-mode 1)
           ,@body)
       (with-current-buffer buffer (when isearch-mode (isearch-done)))
       (unless was (romacs-search-mode -1))
       (kill-buffer buffer))))

(defun romacs-search-tests--keys (keys)
  "Type KEYS; a `quit' they end in is nil."
  (condition-case nil (execute-kbd-macro (kbd keys)) (quit 'quit)))

(defun romacs-search-tests--set (string &optional anchor)
  "Every match of STRING in the current buffer, read from ANCHOR, as a set."
  (let ((isearch-string string) (isearch-case-fold-search t))
    (let ((set (romacs-search-set-make (romacs-search-query nil) (or anchor (point-min)))))
      (romacs-search-set-scan set)
      set)))

(defun romacs-search-tests--list (set)
  "SET's matches in order of position."
  (cl-loop for i from (romacs-search-set-first set) to (romacs-search-set-last set)
           collect (romacs-search-set-ref set i)))

(defun romacs-search-tests--loop (string)
  "The matches of STRING a `re-search-forward' loop finds."
  (save-excursion
    (goto-char (point-min))
    (let ((case-fold-search t) (search-spaces-regexp search-whitespace-regexp) found)
      (while (re-search-forward (regexp-quote string) nil t)
        (push (cons (match-beginning 0) (match-end 0)) found))
      (nreverse found))))

(defmacro romacs-search-tests--session (string &rest body)
  "BODY with `session' a search for STRING, all its matches found."
  (declare (indent 1))
  `(progn (isearch-forward nil t)
          (isearch-yank-string ,string)
          (let ((session romacs-search--session))
            (romacs-search-set-scan (romacs-search--shown session))
            (unwind-protect (progn ,@body) (isearch-done)))))

;;; The set

(ert-deftest romacs-search-set-is-the-search-loop-s ()
  "A set read from any anchor holds what a search loop over the text finds."
  (let ((random-state (random "romacs-search")))
    (ignore random-state)
    (dotimes (_ 60)
      (with-temp-buffer
        (dotimes (_ (random 400))
          (insert (aref ["ab" "é" "xyz " "\n" "AB" "\200" "b  c" "日本" "\t"] (random 9))))
        (when (= 0 (random 3)) (narrow-to-region (1+ (random (buffer-size))) (point-max)))
        (let ((loop (romacs-search-tests--loop "ab")))
          (dolist (anchor (cons (point-min) (mapcar #'car loop)))
            (let ((set (romacs-search-tests--set "ab" anchor)))
              (should (equal (romacs-search-tests--list set) loop))
              (should (romacs-search-set-done-p set))
              (cl-loop for match in loop for place from 1
                       do (let ((index (romacs-search-set-index set (car match))))
                            (should (equal match (romacs-search-set-ref set index)))
                            (should (= place (romacs-search-set-place set index))))))))))))

(ert-deftest romacs-search-set-counts-0-1-30-10000-a-million ()
  (with-temp-buffer
    (dotimes (i 1000000)
      (insert "m" (cond ((= i 7) " one") (t "")) (if (< i 30) " thirty" "") (if (< i 10000) " tenk" "") "\n"))
    (dolist (want '(("none" . 0) ("one" . 1) ("thirty" . 30) ("tenk" . 10000)))
      (should (= (cdr want) (romacs-search-set-count (romacs-search-tests--set (car want))))))
    (let ((set (romacs-search-tests--set "m" 500001)))
      (should (= 1000000 (romacs-search-set-count set)))
      (should (= 1 (romacs-search-set-place set (romacs-search-set-first set)))))))

(ert-deftest romacs-search-set-is-found-in-slices-that-input-ends ()
  (with-temp-buffer
    (dotimes (_ 5000) (insert "ab\n"))
    (let* ((isearch-string "ab")
           (set (romacs-search-set-make (romacs-search-query nil) (point-min))))
      (let ((unread-command-events (list ?x)))
        (should-not (romacs-search-set-scan set 10))
        (should (= 0 (romacs-search-set-count set))))
      (should-not (romacs-search-set-scan set 10 (lambda () (>= (romacs-search-set-count set) 100))))
      (should (<= 100 (romacs-search-set-count set) 200))
      (should (romacs-search-set-scan set))
      (should (= 5000 (romacs-search-set-count set)))
      (should (equal (romacs-search-tests--list set) (romacs-search-tests--loop "ab"))))))

(ert-deftest romacs-search-set-takes-isearch-s-filter ()
  "Text hidden for good is not matched, text that opens is; `inhibit-isearch' hides."
  (with-temp-buffer
    (insert "ab\nab\nab\nab\n")
    (put-text-property 1 3 'invisible t)
    (put-text-property 4 6 'inhibit-isearch t)
    (let ((fold (make-overlay 7 9)))
      (overlay-put fold 'invisible t)
      (let ((isearch-invisible 'open))
        (should (equal '(10) (mapcar #'car (romacs-search-tests--list (romacs-search-tests--set "ab")))))
        (overlay-put fold 'isearch-open-invisible #'delete-overlay)
        (should (equal '(7 10) (mapcar #'car (romacs-search-tests--list (romacs-search-tests--set "ab"))))))
      (let ((isearch-invisible t))
        (should (equal '(1 7 10) (mapcar #'car (romacs-search-tests--list (romacs-search-tests--set "ab"))))))
      (let ((isearch-filter-predicate (lambda (start _) (> start 7))) (isearch-invisible t))
        (should (equal '(10) (mapcar #'car (romacs-search-tests--list (romacs-search-tests--set "ab")))))))))

(ert-deftest romacs-search-set-narrows-by-terms-on-the-line ()
  (with-temp-buffer
    (insert "foo one\nfoo two\nbar two\nfoo Two three\n")
    (let ((set (romacs-search-tests--set "foo")))
      (cl-flet ((lines (terms) (let ((narrowed (romacs-search-set-narrow set terms)))
                                 (romacs-search-set-scan narrowed)
                                 (mapcar (lambda (m) (line-number-at-pos (car m)))
                                         (romacs-search-tests--list narrowed)))))
        (should (equal '(2 4) (lines "two")))
        (should (equal '(4) (lines "Two")))
        (should (equal '(4) (lines "two thr")))
        (should (equal '(1) (lines "!two")))
        (should (equal '(1 2 4) (lines "")))))))

(ert-deftest romacs-search-set-knows-a-changed-text ()
  (with-temp-buffer
    (insert "ab ab")
    (let ((set (romacs-search-tests--set "ab")))
      (should (romacs-search-set-current-p set))
      (save-restriction (narrow-to-region 2 4) (should-not (romacs-search-set-current-p set)))
      (insert "ab")
      (should-not (romacs-search-set-current-p set)))))

;;; Keys

(defconst romacs-search-tests--text
  (mapconcat (lambda (i) (format "line %d foo%s\n" i (if (= 0 (% i 10)) " ten" ""))) (number-sequence 1 30) ""))

(defun romacs-search-tests--line () (line-number-at-pos))

(ert-deftest romacs-search-plain-keys-are-isearch-s ()
  "Where typing, repeating and leaving end is the same with the mode off."
  (dolist (keys '("C-s f o o RET" "C-s f o o C-s C-s RET" "C-s f o o C-s C-r RET" "C-r f o o RET"
                  "C-s f o o C-s C-a" "C-s f o o DEL DEL l RET" "C-s o o C-w RET" "C-M-s f . o C-s RET"
                  "C-s f o o RET C-s C-s RET" "C-s n o p e C-g C-g" "C-s f o o C-n" "C-s 1 TAB DEL RET"
                  "C-s f o o M-c C-s RET" "M-s w f o o RET C-s C-s C-s RET"))
    (cl-flet ((run () (list (romacs-search-tests--keys keys) (point) (mark t) search-ring regexp-search-ring
                            isearch-string isearch-success isearch-other-end isearch-forward)))
      (let ((on (romacs-search-tests--with romacs-search-tests--text (run)))
            (off (romacs-search-tests--with romacs-search-tests--text
                   (romacs-search-mode -1) (prog1 (run) (romacs-search-mode 1)))))
        (unless (string-match-p "C-g\\|TAB" keys) (should (equal (cons keys on) (cons keys off))))))))

(ert-deftest romacs-search-down-opens-then-moves ()
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o <down> RET")
    (should (= 1 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o <down> <down> C-n <down> C-p RET")
    (should (= 3 (romacs-search-tests--line)))
    (should (equal (mark t) (point-min))))
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o <down> <up> RET")
    (should (= 30 (romacs-search-tests--line)))))

(ert-deftest romacs-search-a-pick-is-a-step-of-isearch ()
  "After moving by match Isearch's state is as after repeating, and DEL goes back."
  (cl-flet ((state (keys) (romacs-search-tests--with romacs-search-tests--text
                            (let (seen)
                              (add-hook 'isearch-mode-end-hook
                                        (lambda () (push (list (point) isearch-other-end isearch-success isearch-forward
                                                               (seq-map #'+ (seq-filter #'number-or-marker-p isearch-match-data)))
                                                         seen))
                                        nil t)
                              (execute-kbd-macro (kbd keys))
                              (should seen)
                              seen))))
    (should (equal (state "C-s f o o C-s C-s") (state "C-s f o o <down> C-n C-n")))
    (should (equal (state "C-s f o o C-s") (state "C-s f o o <down> C-n C-n DEL")))
    (should (equal (state "C-s f o o C-s C-s C-s") (state "C-s f o o <down> C-n C-n C-s"))))
  (romacs-search-tests--with romacs-search-tests--text
    (goto-char (point-max))
    (romacs-search-tests--keys "C-r f o o <down> C-p C-r RET")
    (should (= 28 (romacs-search-tests--line)))
    (should (looking-at "foo"))))

(ert-deftest romacs-search-narrows-and-back ()
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o TAB t e n RET")
    (should (= 10 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o TAB t e n C-n C-s RET")
    (should (= 30 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o TAB t e n C-n C-n C-n RET")
    (should (= 10 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    ;; Past its first character DEL leaves the terms, and typing is the pattern's again.
    (romacs-search-tests--keys "C-s f o o TAB t DEL DEL SPC t e n RET")
    (should (equal isearch-string "foo ten"))
    (should (= 10 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o TAB ! t e n C-r RET")
    (should (= 29 (romacs-search-tests--line))))
  (romacs-search-tests--with "a\tb\n"
    (romacs-search-tests--keys "C-s a C-q TAB RET")
    (should (= 3 (point)))))

(ert-deftest romacs-search-quit-goes-all-the-way-back ()
  (dolist (keys '("C-s f o o C-g" "C-s f o o C-s C-s C-g" "C-s f o o <down> C-n C-n C-g" "C-s f o o n o p e C-g"
                  "C-s f o o TAB t e n C-g" "C-M-s f \\ ( C-g" "C-s 2 9 ESC ESC ESC"))
    (romacs-search-tests--with romacs-search-tests--text
      (goto-char (point-min)) (forward-line 4)
      (let ((point (point)) (start (progn (forward-line -2) (point))))
        (push-mark (point-max) t t)
        (goto-char point)
        (set-window-start nil start)
        (set-window-hscroll nil 3)
        (should (eq 'quit (romacs-search-tests--keys keys)))
        (should-not isearch-mode)
        (should (= point (point)))
        (should (= start (window-start)))
        (should (= 3 (window-hscroll)))
        (should (= (point-max) (mark t)))
        (should mark-active)
        (should-not romacs-search--session)))))

(ert-deftest romacs-search-quit-closes-what-opened ()
  (require 'outline)
  (romacs-search-tests--with "* a\nbody one\n* b\nbody two\n"
    (outline-mode)
    (outline-hide-sublevels 1)
    (goto-char (point-min))
    (romacs-search-tests--keys "C-s t w o C-g")
    (should (= 1 (point)))
    (goto-char (point-max))
    (search-backward "two")
    (should (invisible-p (point)))))

(ert-deftest romacs-search-quit-follows-the-text ()
  "A text that changed meanwhile: the place is the same text's."
  (romacs-search-tests--with "one two three"
    (goto-char 5)
    (isearch-forward nil t)
    (isearch-yank-string "th")
    (save-excursion (goto-char 1) (insert "zero "))
    (condition-case nil (romacs-search-abort) (quit nil))
    (should (= 10 (point)))))

(ert-deftest romacs-search-a-macro-replays ()
  "A macro made with the floater's keys does the same without it."
  (romacs-search-tests--with romacs-search-tests--text
    (let ((macro (kbd "C-s f o o <down> C-n TAB t e n RET C-a X")))
      (execute-kbd-macro macro 3)
      (should (equal '(10 20 30)
                     (progn (goto-char (point-min))
                            (cl-loop while (re-search-forward "^X" nil t) collect (line-number-at-pos))))))))

(ert-deftest romacs-search-edits-the-string-and-still-goes-back ()
  (romacs-search-tests--with romacs-search-tests--text
    (goto-char 9)
    (romacs-search-tests--keys "C-s f o M-e o RET C-s C-g")
    (should (= 9 (point)))))

;;; What reviews found

(ert-deftest romacs-search-quit-keeps-the-mark-a-text-change-moved ()
  (romacs-search-tests--with "one two three"
    (goto-char 5)
    (setq mark-ring nil)
    (isearch-forward nil t)
    (isearch-yank-string "th")
    (save-excursion (goto-char 1) (insert "zero "))
    (condition-case nil (romacs-search-abort) (quit nil))
    (should (= 10 (point)))
    (should-not (mark t))
    (should-not mark-ring)))

(ert-deftest romacs-search-a-search-inside-a-suspended-one-is-its-own ()
  (romacs-search-tests--with "a foo foo"
    (goto-char 2)
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (with-isearch-suspended
     (with-temp-buffer
       (insert "bar bar")
       (save-window-excursion
         (switch-to-buffer (current-buffer))
         (goto-char 1)
         (isearch-forward nil t)
         (isearch-yank-string "bar")
         (should romacs-search--session)
         (isearch-done)
         (setq isearch-new-string "foo" isearch-new-message "foo"))))
    (should isearch-mode)
    (condition-case nil (romacs-search-abort) (quit nil))
    (should (= 2 (point)))
    (should-not romacs-search--suspended)))

(ert-deftest romacs-search-ends-with-its-buffer-and-with-the-mode ()
  (romacs-search-tests--with "foo foo"
    (let ((other (generate-new-buffer "other")) (noninteractive nil) (isearch-lazy-highlight nil) timers)
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (switch-to-buffer other)
        (insert "foo foo")
        (goto-char 1)
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (setq timers (list (romacs-search-session-timer romacs-search--session)))
        (let ((session romacs-search--session))
          (kill-buffer other)
          (should-not romacs-search--session)
          (dolist (timer timers) (should-not (memq timer timer-list)))
          (romacs-search--work session)
          (romacs-search--faces session)
          (romacs-search--pause session))))
    (isearch-done)
    (switch-to-buffer buffer)
    (isearch-forward nil t)
    (romacs-search-mode -1)
    (should-not (memq #'romacs-search--before-redisplay pre-redisplay-functions))
    (should-not (memq #'romacs-search--before-command pre-command-hook))
    (should-not (memq #'romacs-search--close kill-buffer-hook))
    (isearch-done)
    (romacs-search-mode 1)))

(ert-deftest romacs-search-leaves-a-window-that-went-away-alone ()
  (romacs-search-tests--with "foo a\nfoo b\n"
    (let ((window (split-window)) (noninteractive nil) (isearch-lazy-highlight nil))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (select-window window)
        (goto-char 1)
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (let ((session romacs-search--session) (unread-command-events (list ?x)))
          (romacs-search-narrow)
          (romacs-search-narrow-char ?b)
          (delete-window window)
          (setq unread-command-events nil)
          (let ((point (point))) (romacs-search--work session) (should (= point (point)))))))))

(ert-deftest romacs-search-moves-over-empty-matches ()
  (romacs-search-tests--with "a\nb\nc"
    (romacs-search-tests--keys "C-M-s ^ <down> C-n C-n RET")
    (should (= 3 (romacs-search-tests--line))))
  (with-temp-buffer
    (insert "aaa")
    (should (equal '((1 . 3) (2 . 4)) (romacs-search-tests--list (romacs-search-tests--set "aa" 2))))))

(ert-deftest romacs-search-a-word-search-lands-on-its-rows ()
  (romacs-search-tests--with "foobar\nfoobaz\nfoo\n"
    (romacs-search-tests--keys "M-s w f o o <down> C-n RET")
    (should (= 2 (romacs-search-tests--line)))))

(ert-deftest romacs-search-moves-in-a-text-its-base-buffer-changed ()
  (romacs-search-tests--with "foo a\nfoo b\nfoo c\n"
    (let ((indirect (make-indirect-buffer buffer "indirect")))
      (unwind-protect
          (progn
            (switch-to-buffer indirect)
            (goto-char 1)
            (isearch-forward nil t)
            (isearch-yank-string "foo")
            (romacs-search-set-scan (romacs-search-session-set romacs-search--session))
            (with-current-buffer buffer (save-excursion (goto-char 1) (insert "a long prefix\n")))
            (romacs-search-open)
            (romacs-search-next)
            (should (looking-at " b"))
            (isearch-done))
        (kill-buffer indirect)))))

(ert-deftest romacs-search-always-shows-as-matches-come-but-not-in-a-macro ()
  (romacs-search-tests--with romacs-search-tests--text
    (let ((noninteractive nil) (isearch-lazy-highlight nil) (romacs-search-floater 'always))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (let ((defining-kbd-macro t))
          (isearch-forward nil t)
          (isearch-yank-string "foo")
          (romacs-search-set-scan (romacs-search-session-set romacs-search--session))
          (romacs-search--refresh romacs-search--session)
          (should-not (romacs-search-session-active romacs-search--session))
          (isearch-done))
        (goto-char (point-min))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (let ((session romacs-search--session))
          (cl-loop repeat 100 until (romacs-search-set-done-p (romacs-search-session-set session))
                   do (romacs-search--work session))
          (should (romacs-search-session-active session)))))))

;;; Found in the second review

(ert-deftest romacs-search-c-g-while-it-waits-gives-the-search-up ()
  (romacs-search-tests--with (concat "foo x\n" (mapconcat (lambda (_) "foo\n") (number-sequence 1 200) ""))
    (goto-char 3)
    (let ((noninteractive nil) (isearch-lazy-highlight nil))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-narrow)
        (let ((unread-command-events (list ?x))) (romacs-search-narrow-char ?z))
        (cl-letf (((symbol-function 'romacs-search-row-p) (lambda (&rest _) (signal 'quit nil))))
          (should (eq 'quit (condition-case nil (romacs-search-exit) (quit 'quit)))))
        (should-not isearch-mode)
        (should (= 3 (point)))))))

(ert-deftest romacs-search-ret-lands-in-a-text-that-changed ()
  (romacs-search-tests--with "foo a\nfoo b\nfoo c\n"
    (let ((noninteractive nil) (isearch-lazy-highlight nil))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-narrow)
        (let ((unread-command-events (list ?x))) (romacs-search-narrow-char ?b))
        (save-excursion (goto-char 1) (insert "a longer prefix\n"))
        (romacs-search-exit)
        (should (looking-at " b"))))))

(ert-deftest romacs-search-narrowed-movement-waits ()
  (romacs-search-tests--with (concat "foo\n" (mapconcat (lambda (_) "foo\n") (number-sequence 1 500) "")
                                     "foo b 1\nfoo b 2\n")
    (let ((noninteractive nil) (isearch-lazy-highlight nil))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-narrow)
        (let ((unread-command-events (list ?x)))
          (romacs-search-narrow-char ?b)
          (romacs-search-next)
          (romacs-search-exit))
        (should (looking-at " b 2"))))))

(ert-deftest romacs-search-quitting-the-edit-prompt-goes-back ()
  (romacs-search-tests--with "foo bar\nfoo\n"
    (goto-char 2)
    (push-mark 6 t)
    (condition-case nil
        (progn (isearch-forward nil t)
               (isearch-yank-string "foo")
               (with-isearch-suspended (signal 'quit nil)))
      (quit nil))
    (should-not isearch-mode)
    (should (= 2 (point)))
    (should (= 6 (mark t)))))

(ert-deftest romacs-search-a-short-window-shows-the-current-row ()
  (romacs-search-tests--with romacs-search-tests--text
    (cl-letf (((symbol-function 'window-body-height) (lambda (&rest _) 8)))
      (romacs-search-tests--session "foo"
        (dotimes (_ 12) (isearch-repeat-forward))
        (romacs-search-floater--scroll session)
        (let ((rows (romacs-search-floater-rows session 40)))
          (should (= 4 (length rows)))
          (should (cl-some #'romacs-search-floater-row-current rows)))))))

(ert-deftest romacs-search-a-hidden-row-keeps-its-match ()
  (romacs-search-tests--with "abcdefghijklmnopqrstuvwxyz z1\n"
    (let ((fold (make-overlay 1 (point-max))))
      (overlay-put fold 'invisible t)
      (overlay-put fold 'isearch-open-invisible #'delete-overlay)
      (overlay-put fold 'isearch-open-invisible-temporary #'ignore)
      (romacs-search-tests--session "z1"
        (overlay-put fold 'invisible t)
        (let ((row (car (romacs-search-floater-rows session 24))))
          (should (string-search "z1" (romacs-search-floater--line row 1 24))))))))

(ert-deftest romacs-search-leaves-translated-input-to-isearch ()
  (romacs-search-tests--with "foo"
    (with-no-warnings
      (setq-local translation-table-for-input (make-char-table 'translation-table)))
    (isearch-forward nil t)
    (should-not romacs-search--session)
    (isearch-done)))

;;; Found in the third review

(ert-deftest romacs-search-moves-though-keys-wait ()
  (romacs-search-tests--with romacs-search-tests--text
    (let ((noninteractive nil) (isearch-lazy-highlight nil) (unread-command-events (list ?x)))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-open)
        (romacs-search-next)
        (romacs-search-exit)
        (should (= 2 (romacs-search-tests--line)))))))

(ert-deftest romacs-search-narrows-in-a-text-trimmed-meanwhile ()
  (romacs-search-tests--with "old one\nold two\nfoo a\nfoo green\nfoo b\n"
    (let ((noninteractive nil) (isearch-lazy-highlight nil))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-narrow)
        (let ((inhibit-read-only t)) (delete-region 1 17))
        (romacs-search-narrow-char ?g)
        (romacs-search-narrow-char ?r)
        (romacs-search-exit)
        (should (looking-at " green"))))))

;;; Found by the lead

(defmacro romacs-search-tests--live (text &rest body)
  "BODY in a shown buffer of TEXT, a search's slices run only when asked."
  (declare (indent 1))
  `(romacs-search-tests--with ,text
     (let ((noninteractive nil) (isearch-lazy-highlight nil) (romacs-search-floater 'key))
       (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
         ,@body))))

(defmacro romacs-search-tests--busy (&rest body)
  "BODY with keys waiting, so that no slice finds anything."
  `(let ((unread-command-events (list ?x))) ,@body))

(defun romacs-search-tests--command (command)
  "Run COMMAND as the key it is bound to would, `pre-command-hook' first."
  (let ((this-command command))
    (when (fboundp 'romacs-search--before-command) (romacs-search--before-command))
    (when (commandp this-command) (call-interactively this-command))))

(defun romacs-search-tests--key (key)
  "Run the command KEY has in the search."
  (let ((command (lookup-key isearch-mode-map key)))
    (romacs-search-tests--command (or (command-remapping command nil isearch-mode-map) command))))

(defun romacs-search-tests--slices (session)
  "Run SESSION's slices until none is due."
  (cl-loop repeat 200 while (timerp (romacs-search-session-timer session))
           do (romacs-search-tests--slice session)))

(defun romacs-search-tests--slice (session)
  "Run SESSION's next slice as its timer does."
  (romacs-search-tests--fire (romacs-search-session-timer session)))

(defun romacs-search-tests--fire (timer)
  "Do what TIMER does."
  (apply (timer--function timer) (timer--args timer)))

(ert-deftest romacs-search-abort-releases-a-resumed-narrowing ()
  (romacs-search-tests--live "猫 α\n猫 β\n猫 α\n"
    (push-mark (point-max) t t)
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "猫")
     (romacs-search-narrow)
     (romacs-search-narrow-char ?α)
     (romacs-search-previous)
     (let* ((session romacs-search--session)
            (origin (romacs-search-session-origin session))
            (markers (list (plist-get origin :point) (plist-get origin :start) (plist-get origin :mark)
                           (romacs-search-session-here session) (romacs-search-session-base session))))
       (with-isearch-suspended
        (should (eq session romacs-search--suspended))
        (should (cl-every #'marker-buffer markers)))
       (should (eq session romacs-search--session))
       (should (romacs-search--pending-p session))
       (should (eq 'quit (condition-case nil (romacs-search-abort) (quit 'quit))))
       (should-not (cl-some #'marker-buffer markers))
       (should-not (romacs-search-session-timer session))
       (isearch-forward nil t)
       (isearch-yank-string "β")
       (let ((position (point)))
         (romacs-search--work session)
         (should (= position (point)))
         (should (equal "β" isearch-string)))))))

(ert-deftest romacs-search-counts-from-a-lost-first-or-last-match ()
  (pcase-dolist (`(,line ,move ,expected) '((1 1 2) (1 -1 3) (3 1 1) (3 -1 2) (1 4 3) (3 -4 1)))
    (romacs-search-tests--live "猫 α\n猫 β\n猫 γ\n"
      (forward-line (1- line))
      (isearch-forward nil t)
      (isearch-yank-string "猫")
      (romacs-search-open)
      (romacs-search-tests--slices romacs-search--session)
      (save-excursion (delete-char -1) (insert "犬"))
      (romacs-search-tests--busy (romacs-search-next move))
      (romacs-search-tests--slices romacs-search--session)
      (should (= expected (line-number-at-pos)))
      (should (eq (char-before) ?猫)))))

(ert-deftest romacs-search-a-letter-reads-no-property-run ()
  "A letter asks of no text but the match's whether it is hidden."
  (romacs-search-tests--live "foo one\nfoo two\n"
    (put-text-property 10 12 'invisible t)
    (isearch-forward nil t)
    (cl-letf* ((plain (symbol-function 'next-single-char-property-change)) (far 0)
               ((symbol-function 'next-single-char-property-change)
                (lambda (from property &optional object limit)
                  (unless limit (setq far (1+ far)))
                  (funcall plain from property object limit))))
      (romacs-search-tests--busy (isearch-yank-string "f"))
      (should (= 0 far)))
    (should (eq #'isearch-filter-visible
                (plist-get (romacs-search-set-query (romacs-search-session-set romacs-search--session)) :predicate)))))

(ert-deftest romacs-search-a-slice-leaves-isearch-s-own-state ()
  "What is hidden in a slice says nothing of what Isearch found."
  (romacs-search-tests--live "foo\nfoo\n"
    (put-text-property 5 8 'invisible t)
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo"))
    (setq isearch-hidden nil)
    (romacs-search-tests--slices romacs-search--session)
    (should (= 1 (romacs-search-set-count (romacs-search-session-set romacs-search--session))))
    (should-not isearch-hidden)))

(ert-deftest romacs-search-moves-the-same-before-and-after-it-fills ()
  "Where moves end is the same whether the set is found or not, and any
command after them sets out from there."
  (dolist (backward '(nil t))
    (dolist (moves '((romacs-search-previous) (romacs-search-next) (romacs-search-next romacs-search-next romacs-search-next)
                     (romacs-search-previous romacs-search-previous) (romacs-search-next romacs-search-previous)
                     (romacs-search-previous romacs-search-next)))
      (dolist (last '(isearch-exit isearch-repeat-forward isearch-repeat-backward romacs-search-narrow
                      isearch-toggle-case-fold isearch-delete-char))
        (cl-flet ((ends (filled)
                    (romacs-search-tests--live "foo\nfoo a\nfoo\n"
                      (when backward (goto-char (point-max)))
                      (isearch-mode (not backward))
                      (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open))
                      (let ((session romacs-search--session))
                        (when filled (romacs-search-tests--slices session))
                        (romacs-search-tests--busy
                         (dolist (move moves) (romacs-search-tests--command move)))
                        (if filled (romacs-search-tests--slices session))
                        (romacs-search-tests--busy
                         (romacs-search-tests--command
                          (or (command-remapping last nil isearch-mode-map) last)))
                        (list (point) isearch-mode isearch-success isearch-forward isearch-string
                              isearch-other-end)))))
          (should (equal (list moves last (ends t)) (list moves last (ends nil)))))))))

(ert-deftest romacs-search-ret-wraps-before-the-set-fills ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "foo")
     (romacs-search-tests--key [down])
     (romacs-search-tests--key [up])
     (should isearch-mode)
     (romacs-search-tests--key "\r"))
    (should-not isearch-mode)
    (should (= 12 (point)))))

(ert-deftest romacs-search-a-pending-move-lands-in-a-slice ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
    (should (= 4 (point)))
    (romacs-search-tests--slices romacs-search--session)
    (should (= 12 (point)))
    (should isearch-mode)))

(ert-deftest romacs-search-c-g-while-a-command-waits-gives-the-search-up ()
  (romacs-search-tests--live "a foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous)
      (cl-letf (((symbol-function 'romacs-search-set--read) (lambda (&rest _) (signal 'quit nil))))
        (should (eq 'quit (condition-case nil (romacs-search-tests--command 'isearch-repeat-forward) (quit 'quit))))))
    (should-not isearch-mode)
    (should (= 1 (point)))))

(ert-deftest romacs-search-ret-on-no-row-stays ()
  (romacs-search-tests--with "one foo\ntwo foo\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-narrow)
    (romacs-search-narrow-char ?z)
    (should-error (romacs-search-tests--key "\r") :type 'user-error)
    (should isearch-mode)
    (should romacs-search--session)
    (should (equal "0/0" (romacs-search-floater--count romacs-search--session)))
    (romacs-search-narrow-delete)
    (dolist (char (append "two" nil)) (romacs-search-narrow-char char))
    (romacs-search-tests--key "\r")
    (should-not isearch-mode)
    (should (= 2 (romacs-search-tests--line))))
  (romacs-search-tests--live "one foo\ntwo foo\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-tests--busy
     (romacs-search-narrow)
     (romacs-search-narrow-char ?z)
     (should-error (romacs-search-tests--key "\r") :type 'user-error))
    (should isearch-mode)))

(ert-deftest romacs-search-sees-a-silent-write ()
  "A chat's writes run no change hook: a set is asked whether it still holds."
  (dolist (next (list #'romacs-search-open
                      (lambda () (romacs-search-tests--command 'romacs-search-previous))
                      (lambda () (romacs-search--before-redisplay (selected-window))
                        (romacs-search-tests--slices romacs-search--session))))
    (romacs-search-tests--live "foo\nfoo\n"
      (romacs-agent-log-mode)
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (let ((session romacs-search--session))
        (romacs-search-tests--slices session)
        (setf (romacs-search-session-active session) (not (eq next #'romacs-search-open)))
        (romacs-agent-log--writing
          (save-excursion (goto-char 1) (insert "new\n") (goto-char (point-max)) (insert "foo three\n")))
        (should-not (romacs-search-set-current-p (romacs-search-session-set session)))
        (funcall next)
        (should (romacs-search-set-current-p (romacs-search-session-set session)))
        (romacs-search-tests--slices session)
        (should (equal '(5 9 13) (mapcar #'car (romacs-search-tests--list (romacs-search--shown session)))))))))

(ert-deftest romacs-search-ret-after-a-silent-write-lands-on-a-match ()
  (romacs-search-tests--live "foo\nfoo\n"
    (romacs-agent-log-mode)
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-tests--slices romacs-search--session)
    (romacs-search-open)
    (romacs-search-tests--busy
     (romacs-search-previous)
     (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "foo three\n")))
     (romacs-search-next)
     (romacs-search-tests--key "\r"))
    (should (= 12 (point)))))

(ert-deftest romacs-search-a-strict-repeat-has-a-strict-set ()
  (dolist (start '(isearch-forward-word isearch-forward-symbol))
    (romacs-search-tests--live "foobar\nfoobaz\nfoo\nfoo\n"
      (call-interactively start)
      (let ((this-command 'isearch-printing-char)) (isearch-process-search-string "foo" "foo"))
      (let ((session romacs-search--session))
        (cl-flet ((starts () (romacs-search-tests--slices session)
                    (mapcar #'car (romacs-search-tests--list (romacs-search--shown session)))))
          (should (equal '(1 8 15 19) (starts)))
          ;; What searches nothing keeps what the last search found.
          (let ((this-command 'recenter)) (isearch-update))
          (should (equal '(1 8 15 19) (starts)))
          (let ((this-command 'isearch-repeat-forward)) (isearch-repeat-forward))
          (should (equal '(15 19) (starts)))
          (romacs-search-open)
          (romacs-search-tests--command 'romacs-search-next)
          (should (equal '(15 19) (starts)))
          (should (= 22 (point)))
          ;; Back to what the lax search found.
          (let ((this-command 'isearch-delete-char)) (isearch-delete-char) (isearch-delete-char))
          (should (= 4 (point)))
          (should (equal '(1 8 15 19) (starts))))))))

(ert-deftest romacs-search-quitting-the-prompt-of-a-failing-search-goes-back ()
  (dolist (keys '("C-s f o o z M-e C-g" "C-s f o o M-e C-g" "C-M-s f o \\ ( M-e C-g"))
    (romacs-search-tests--with "prefix foo\nfoo\n"
      (goto-char 3)
      (push-mark 5 t)
      (setq mark-ring nil)
      (romacs-search-tests--keys keys)
      (should-not isearch-mode)
      (should-not romacs-search--session)
      (should-not romacs-search--suspended)
      (should (equal (list keys 3 5 nil) (list keys (point) (mark t) mark-ring))))))

(defconst romacs-search-tests--overflow (concat "xac\nx" (make-string 400000 ?a) "\n")
  "Text whose second line overflows the stack of \"x\\\\(?:a\\\\|b\\\\)*c\".")

(defmacro romacs-search-tests--broken (&rest body)
  "BODY in a search with one match, whose next read signals an error."
  `(romacs-search-tests--live "foo a\nfoo a\n"
     (let ((broken nil) (hidden 0))
       (setq-local isearch-filter-predicate (lambda (start _) (if (and broken (> start 1)) (error "Broken") t)))
       (isearch-forward nil t)
       (romacs-search-tests--busy (isearch-yank-string "foo"))
       (setq broken t)
       (let ((session romacs-search--session))
         (cl-letf (((symbol-function 'romacs-search--hide) (lambda (_) (setq hidden (1+ hidden)))))
           ,@body
           (should isearch-mode)
           (should (eq session romacs-search--session))
           (should-not (romacs-search-session-set session))
           (should-not (romacs-search-session-active session))
           (should-not (romacs-search-session-timer session))
           (should (> hidden 0))
           ;; What is typed is Isearch's, and C-g goes back.
           (should-not (romacs-search--narrowing-p))
           (should (= 4 (point))))
         (condition-case nil (romacs-search-abort) (quit nil))
         (should (= 1 (point)))))))

(ert-deftest romacs-search-an-error-in-a-slice-retires-the-set ()
  (romacs-search-tests--broken (romacs-search-tests--slice session))
  (romacs-search-tests--broken (romacs-search-open))
  (romacs-search-tests--broken (romacs-search-tests--busy (romacs-search-open))
                               (romacs-search-tests--command 'romacs-search-next))
  (romacs-search-tests--broken (romacs-search-tests--busy (romacs-search-open) (romacs-search-previous))
                               (let ((this-command 'isearch-repeat-forward))
                                 (romacs-search--before-command)))
  (romacs-search-tests--broken (romacs-search-tests--busy (romacs-search-narrow))
                               (romacs-search-narrow-char ?a))
  (romacs-search-tests--broken (romacs-search-tests--busy (romacs-search-narrow) (romacs-search-narrow-char ?a))
                               (should-error (romacs-search-tests--key "\r") :type 'user-error))
  (romacs-search-tests--live romacs-search-tests--overflow
    (let ((regexp "x\\(?:a\\|b\\)*c"))
      (call-interactively #'isearch-forward-regexp)
      (romacs-search-tests--busy (isearch-process-search-string regexp regexp))
      (should isearch-success)
      (romacs-search-tests--slice romacs-search--session)
      (should isearch-mode)
      (should (= 4 (point)))
      (should-not (romacs-search-session-set romacs-search--session)))))

(ert-deftest romacs-search-timers-leave-match-data ()
  (romacs-search-tests--live "foo\nfoo b\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-narrow)
    (romacs-search-tests--busy (romacs-search-narrow-char ?b))
    (string-match "\\(y\\)" "xy")
    (let ((data (match-data)) (session romacs-search--session))
      (romacs-search-tests--slice session)
      (should (= 8 (point)))
      (should (equal data (match-data)))
      (cl-letf (((symbol-function 'romacs-search-floater-fontify) (lambda (_) (string-match "b" "ab"))))
        (romacs-search-tests--fire (romacs-search-session-faces session))
        (should (equal data (match-data)))))
    (isearch-done)
    (goto-char 1)
    (let ((romacs-search-floater 'pause))
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (string-match "\\(y\\)" "xy")
      (let ((data (match-data)))
        (cl-letf (((symbol-function 'romacs-search--beyond-p) (lambda (_) (string-match "b" "ab"))))
          (romacs-search-tests--fire (romacs-search-session-pause romacs-search--session))
          (should (romacs-search-session-active romacs-search--session))
          (should (equal data (match-data))))))))

;;; Found in the review of those

(ert-deftest romacs-search-c-g-ends-a-wait-the-command-loop-holds-quits-in ()
  "`pre-command-hook' runs with `inhibit-quit' set."
  (romacs-search-tests--live "a foo\nfoo\nfoo\n"
    (push-mark 4 t t)
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
    (let ((inhibit-quit t) (this-command 'isearch-repeat-forward) held)
      (cl-letf (((symbol-function 'romacs-search-set--read)
                 (lambda (&rest _) (setq held inhibit-quit) (signal 'quit nil))))
        (romacs-search--before-command))
      (should-not held)
      (should (eq 'quit (condition-case nil (call-interactively this-command) (quit 'quit)))))
    (should-not isearch-mode)
    (should (= 1 (point)))
    (should mark-active)))

(ert-deftest romacs-search-help-waits-for-nothing ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
    (let ((isearch-allow-scroll t))
      (dolist (command '(isearch-describe-bindings help-quit isearch-toggle-input-method menu-bar-open universal-argument scroll-up-command))
        (let ((this-command command)) (romacs-search--before-command))
        (should (= 4 (point)))))
    (romacs-search-tests--slices romacs-search--session)
    (should (= 12 (point)))))

(ert-deftest romacs-search-a-set-started-again-is-always-read ()
  "Whatever notices the changed text, a slice is due."
  (dolist (notice (list #'romacs-search--faces #'romacs-search--pause #'romacs-search--refresh #'romacs-search--renew))
    (romacs-search-tests--live "foo\nfoo\n"
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (let ((session romacs-search--session))
        (romacs-search-tests--slices session)
        (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "foo\n")))
        (funcall notice session)
        (romacs-search-tests--slices session)
        (should (= 3 (romacs-search-set-count (romacs-search-session-set session))))))))

(ert-deftest romacs-search-ret-leaves-a-row-the-terms-lost ()
  (dolist (slices '(t nil))
    (romacs-search-tests--live "foo good\nfoo good\n"
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (romacs-search-narrow)
      (dolist (char (append "good" nil)) (romacs-search-narrow-char char))
      (let ((session romacs-search--session))
        (romacs-search-tests--slices session)
        (should (= 4 (point)))
        (romacs-agent-log--writing
          (save-excursion (goto-char 5) (delete-char 4) (insert "gone")))
        (romacs-search--before-redisplay (selected-window))
        (when slices (romacs-search-tests--slices session))
        (romacs-search-tests--key "\r")
        (should-not isearch-mode)
        (should (= 2 (romacs-search-tests--line)))))))

(ert-deftest romacs-search-keeps-its-narrowed-row-as-text-arrives ()
  (romacs-search-tests--live "foo good 1\nfoo good 2\nfoo good 3\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-narrow)
    (dolist (char (append "good" nil)) (romacs-search-narrow-char char))
    (let ((session romacs-search--session))
      (romacs-search-next)
      (should (= 2 (romacs-search-tests--line)))
      (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "foo good 4\n")))
      (romacs-search--before-redisplay (selected-window))
      (romacs-search-tests--slices session)
      (should (= 2 (romacs-search-tests--line)))
      (should-not (romacs-search--pending-p session)))))

(ert-deftest romacs-search-an-edited-word-search-has-a-strict-set ()
  (dolist (word '("M-s w" "M-s _"))
    (romacs-search-tests--with "foo\nfoobar\nfoo\n"
      (romacs-search-tests--keys (concat word " f o o M-e RET <down> C-n RET"))
      (should (= 3 (romacs-search-tests--line))))))

(ert-deftest romacs-search-a-pending-move-outlives-a-suspension ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "foo")
     (romacs-search-open)
     (romacs-search-previous)
     (with-isearch-suspended nil))
    (romacs-search-tests--slices romacs-search--session)
    (should (= 12 (point)))))

(ert-deftest romacs-search-resumes-in-the-window-it-is-in ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (let ((first (selected-window)) (second (split-window)))
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (with-isearch-suspended (select-window second))
      (should (eq second (selected-window)))
      (romacs-search-open)
      (romacs-search-next)
      (should (eq second (selected-window)))
      (should (= 8 (window-point second)))
      (should (= 4 (window-point first)))
      (condition-case nil (romacs-search-abort) (quit nil))
      (should (= 1 (window-point first)))
      (delete-window second))))

(ert-deftest romacs-search-an-update-hook-s-error-is-its-own ()
  "Only reading the matches may fail quietly."
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
    (let ((isearch-update-post-hook (cons (lambda () (error "Mine")) isearch-update-post-hook)))
      (should-error (romacs-search-tests--slice romacs-search--session)))))

;;; Found in the second review of those

(ert-deftest romacs-search-del-leaves-empty-terms-as-it-fills ()
  (romacs-search-tests--live (concat "foo\n" (mapconcat #'identity (make-list 3000 "foo\n") ""))
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (let* ((session romacs-search--session) (set (romacs-search-session-set session)))
      (romacs-search-set-scan set nil (lambda () (> (romacs-search-set-count set) 5)))
      (romacs-search-narrow)
      (romacs-search-narrow-delete)
      (should (eq set (romacs-search-session-set session)))
      (should-not (romacs-search-session-terms session))
      (should (romacs-search-session-active session)))))

(ert-deftest romacs-search-a-pending-move-outlives-a-write-in-a-suspension ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "foo")
     (romacs-search-open)
     (romacs-search-previous)
     (with-isearch-suspended (save-excursion (goto-char (point-max)) (insert "foo\n"))))
    (romacs-search-tests--slices romacs-search--session)
    (should (= 16 (point)))))

(ert-deftest romacs-search-ret-ends-on-a-row-that-grew ()
  (romacs-search-tests--live "foo good\nfoo good\n"
    (isearch-forward-regexp nil t)
    (isearch-process-search-string "foo.*" "foo.*")
    (romacs-search-narrow)
    (dolist (char (append "good" nil)) (romacs-search-narrow-char char))
    (romacs-search-tests--slices romacs-search--session)
    (romacs-agent-log--writing (save-excursion (goto-char 9) (insert " extra")))
    (romacs-search-tests--key "\r")
    (should (= 15 (point)))))

(ert-deftest romacs-search-turned-off-in-a-suspension-keeps-nothing ()
  (romacs-search-tests--with "foo\nfoo\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (let ((here (romacs-search-session-here romacs-search--session)))
      (with-isearch-suspended (romacs-search-mode -1))
      (should-not (marker-buffer here)))
    (isearch-done)
    (should-not romacs-search--suspended)
    (romacs-search-mode 1)))

(ert-deftest romacs-search-quitting-a-recursive-search-closes-what-opened ()
  (romacs-search-tests--with "a\nbody foo\n"
    (let ((fold (make-overlay 3 11)) (closed nil))
      (overlay-put fold 'invisible t)
      (overlay-put fold 'isearch-open-invisible #'ignore)
      (overlay-put fold 'isearch-open-invisible-temporary
                   (lambda (_ hide) (setq closed hide) (overlay-put fold 'invisible hide)))
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (should-not closed)
      (cl-letf* ((done (symbol-function 'isearch-done))
                 ((symbol-function 'isearch-done) (lambda (&rest args) (apply done args) (throw 'exit nil))))
        (catch 'exit (romacs-search-abort)))
      (should closed)
      (should (invisible-p 8)))))

;;; Found in the third review of those

(ert-deftest romacs-search-del-past-the-terms-keeps-what-is-pending ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "foo")
     (romacs-search-narrow)
     (romacs-search-previous)
     (romacs-search-narrow-delete)
     (romacs-search-tests--key "\r"))
    (should (= 12 (point))))
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy
     (isearch-yank-string "foo")
     (romacs-search-narrow)
     (romacs-search-narrow-char ?\s)
     (romacs-search-previous)
     (romacs-search-narrow-delete)
     (romacs-search-narrow-delete)
     (should-not (romacs-search-session-terms romacs-search--session))
     (romacs-search-tests--key "\r"))
    (should (= 12 (point)))))

(ert-deftest romacs-search-moves-on-from-a-row-that-went-away ()
  (romacs-search-tests--live "foo good 1\nfoo good 2\nfoo good 3\nfoo good 4\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-narrow)
    (dolist (char (append "good" nil)) (romacs-search-narrow-char char))
    (let ((session romacs-search--session))
      (romacs-search-tests--slices session)
      (romacs-search-next)
      (should (= 2 (romacs-search-tests--line)))
      (romacs-agent-log--writing (save-excursion (goto-char 12) (delete-char 3) (insert "bar")))
      (romacs-search-tests--busy (romacs-search-next))
      (romacs-search-tests--slices session)
      (should (= 3 (romacs-search-tests--line))))))

(ert-deftest romacs-search-moves-on-from-a-match-that-went-away ()
  (dolist (case '((romacs-search-next 3) (romacs-search-previous 1)))
    (romacs-search-tests--live "foo 1\nfoo 2\nfoo 3\n"
      (isearch-forward nil t)
      (isearch-yank-string "foo")
      (let ((session romacs-search--session))
        (romacs-search-tests--slices session)
        (romacs-search-open)
        (romacs-search-next)
        (should (= 2 (romacs-search-tests--line)))
        (romacs-agent-log--writing (save-excursion (goto-char 7) (delete-char 3) (insert "bar")))
        (romacs-search-tests--busy (funcall (car case)))
        (romacs-search-tests--slices session)
        (should (= (cadr case) (romacs-search-tests--line)))))))

(ert-deftest romacs-search-c-g-while-it-lands-gives-the-search-up ()
  (romacs-search-tests--live "a foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
    (let* ((this-command 'isearch-repeat-forward) (quits 1)
           (isearch-update-post-hook (cons (lambda () (when (= 0 (cl-decf quits)) (signal 'quit nil)))
                                           isearch-update-post-hook)))
      (romacs-search--before-command)
      (should (eq 'quit (condition-case nil (call-interactively this-command) (quit 'quit)))))
    (should-not isearch-mode)
    (should (= 1 (point)))))

(ert-deftest romacs-search-a-prefix-that-leaves-lands-first ()
  (dolist (isearch-allow-prefix '(t nil))
    (romacs-search-tests--live "foo\nfoo\nfoo\n"
      (isearch-forward nil t)
      (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-previous))
      (let ((this-command 'universal-argument)) (romacs-search--before-command))
      (should (= (if isearch-allow-prefix 4 12) (point))))))

(ert-deftest romacs-search-pauses-though-the-text-just-changed ()
  (romacs-search-tests--live (concat "foo\n" (make-string 200 ?\n) "foo\n")
    (let ((romacs-search-floater 'pause))
      (cl-letf (((symbol-function 'window-end) (lambda (&rest _) 100)))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (let ((session romacs-search--session))
          (romacs-search-tests--slices session)
          (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "x")))
          (let ((first (romacs-search-session-pause session)))
            (romacs-search-tests--busy (romacs-search-tests--fire first))
            (should-not (romacs-search-session-active session))
            (romacs-search-tests--slices session)
            (should-not (eq first (romacs-search-session-pause session))))
          (romacs-search-tests--fire (romacs-search-session-pause session))
          (should (romacs-search-session-active session)))))))

;;; Found in the fifth review of those

(ert-deftest romacs-search-a-queued-move-goes-on-from-a-row-that-went-away ()
  (romacs-search-tests--live "foo good 1\nfoo good 2\nfoo good 3\nfoo good 4\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-tests--busy
     (romacs-search-narrow)
     (dolist (char (append "good" nil)) (romacs-search-narrow-char char)))
    (let ((session romacs-search--session))
      ;; Landed on the first; the second is not found yet.
      (romacs-search-set-scan (romacs-search-session-set session))
      (cl-letf (((symbol-function 'romacs-search-set--read) #'ignore))
        (let ((romacs-search-set--batch 1)) (romacs-search-set--filter (romacs-search-session-narrowed session)))
        (romacs-search--settle session))
      (romacs-search-tests--busy (romacs-search-next))
      (should (equal '(1) (romacs-search-session-moves session)))
      (romacs-agent-log--writing (save-excursion (goto-char 1) (delete-char 3) (insert "bar")))
      (romacs-search-tests--slices session)
      (should (= 2 (romacs-search-tests--line))))))

(ert-deftest romacs-search-a-redrawn-search-keeps-the-match-a-write-moved ()
  (romacs-search-tests--live "foo good\nfoo good\nfoo good\n"
    (isearch-forward nil t)
    (isearch-yank-string "foo")
    (romacs-search-narrow)
    (dolist (char (append "good" nil)) (romacs-search-narrow-char char))
    (let ((session romacs-search--session))
      (romacs-search-tests--slices session)
      (romacs-search-next)
      (romacs-search-next)
      (should (= 3 (romacs-search-tests--line)))
      (romacs-agent-log--writing (save-excursion (goto-char 1) (insert "some more\n")))
      (let ((this-command 'isearch-describe-mode)) (isearch-update))
      (romacs-search-tests--key "\r")
      (should (= 4 (romacs-search-tests--line))))))

;;; Found in the sixth review of those

(ert-deftest romacs-search-a-queued-move-lands-in-a-text-that-keeps-changing ()
  (romacs-search-tests--live "foo\nfoo\nfoo\n"
    (isearch-forward nil t)
    (romacs-search-tests--busy (isearch-yank-string "foo") (romacs-search-open) (romacs-search-next))
    (should (= 4 (point)))
    (let ((session romacs-search--session))
      (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "x\n")))
      (romacs-search-tests--slice session)
      (should (= 8 (point))))))

;;; Found in the seventh review of those

(ert-deftest romacs-search-a-move-back-lands-in-a-log-that-keeps-growing ()
  "Each write starts the set again; what it takes is one slice's."
  (romacs-search-tests--live (apply #'concat (make-list 3000 "a warning\n"))
    (goto-char (point-max))
    (isearch-backward nil t)
    (romacs-search-tests--busy (isearch-yank-string "warning") (romacs-search-open) (romacs-search-previous))
    (let ((session romacs-search--session) (romacs-search--slice 0.0005) (writes 0))
      (while (and (romacs-search--pending-p session) (< (cl-incf writes) 14))
        (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "more\n")))
        (romacs-search-tests--slice session))
      (should (= 2999 (romacs-search-tests--line)))
      (romacs-agent-log--writing (save-excursion (goto-char (point-max)) (insert "more\n")))
      (romacs-search--before-redisplay (selected-window))
      (romacs-search-tests--slice session)
      (should-not (romacs-search-session-slice session)))))

;;; Where it stays out

(ert-deftest romacs-search-leaves-other-searches-to-isearch ()
  (cl-flet ((session-p () (prog1 (and (progn (isearch-forward nil t) romacs-search--session) t) (isearch-done))))
    (romacs-search-tests--with "foo" (should (session-p)))
    (romacs-search-tests--with "foo"
      (setq-local isearch-search-fun-function (lambda () #'search-forward))
      (should-not (session-p)))
    (romacs-search-tests--with "foo" (romacs-list-mode) (should-not (session-p)))
    (romacs-search-tests--with "foo"
      (add-hook 'isearch-mode-hook (lambda () (setq-local isearch-push-state-function #'ignore)) nil t)
      (should-not (session-p)))
    (require 'misearch)
    (romacs-search-tests--with "foo"
      (let ((multi-isearch-next-buffer-function (lambda (_ _) (current-buffer))))
        (should (memq 'multi-isearch-setup isearch-mode-hook))
        (should-not (session-p))))
    (romacs-search-tests--with "foo" (should (session-p)))))

(defvar romacs-search-tests--history nil)
(defvar romacs-search-tests--read nil)

(defun romacs-search-tests--read ()
  (interactive)
  (setq romacs-search-tests--read
        (list (read-from-minibuffer "x: " nil nil nil 'romacs-search-tests--history))))

(ert-deftest romacs-search-minibuffer-history-is-isearch-s ()
  (romacs-search-tests--with "text"
    (let* ((sessions nil) (romacs-search-tests--history (list "alpha" "beta gamma"))
           (isearch-update-post-hook (cons (lambda () (push romacs-search--session sessions)) isearch-update-post-hook)))
      (local-set-key [f9] #'romacs-search-tests--read)
      (execute-kbd-macro (kbd "<f9> C-r g a m RET RET"))
      (should (equal '("beta gamma") romacs-search-tests--read))
      (should (equal '(nil) (delete-dups sessions))))))

(ert-deftest romacs-search-mode-off-is-as-before ()
  "The mode's keys are gone when it is off, and a key bound meanwhile stays."
  (let ((was romacs-search-mode))
    (romacs-search-mode -1)
    (let ((before (copy-tree (cdr isearch-mode-map))))
      (romacs-search-mode 1)
      (romacs-search-mode -1)
      (cl-flet ((shown () (mapcar (lambda (key) (lookup-key isearch-mode-map key))
                                  (list "\C-g" "\t" "\C-n" "\C-p" [down] [up] "a" [remap isearch-abort]))))
        (let ((now (shown)))
          (setcdr isearch-mode-map before)
          (should (equal now (shown)))))
      (romacs-search-mode 1)
      (define-key isearch-mode-map "\C-n" #'ignore)
      (romacs-search-mode -1)
      (should (eq #'ignore (lookup-key isearch-mode-map "\C-n")))
      (define-key isearch-mode-map "\C-n" nil t))
    (when was (romacs-search-mode 1))))

(ert-deftest romacs-search-keys-do-as-before-without-the-floater ()
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--keys "C-s f o o C-n")
    (should-not isearch-mode)
    (should (= 2 (romacs-search-tests--line))))
  (romacs-search-tests--with romacs-search-tests--text
    (let ((isearch-allow-scroll t))
      (romacs-search-tests--keys "C-s n o p e <down>")
      (should-not isearch-mode))))

;;; Rows

(ert-deftest romacs-search-rows-show-the-current-match-among-its-neighbours ()
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--session "foo"
      (romacs-search-floater--scroll session)
      (let ((rows (romacs-search-floater-rows session 40)))
        (should (= romacs-search-rows (length rows)))
        (should (equal '(1) (cl-loop for r in rows when (romacs-search-floater-row-current r)
                                     collect (romacs-search-floater-row-number r))))
        (should (equal "line 1 foo" (romacs-search-floater-row-text (car rows))))
        (should (equal "1/30" (romacs-search-floater--count session))))
      (dotimes (_ 14) (isearch-repeat-forward))
      (romacs-search-floater--scroll session)
      (let* ((rows (romacs-search-floater-rows session 40))
             (at (cl-position-if #'romacs-search-floater-row-current rows)))
        (should (<= 2 at (- romacs-search-rows 3)))
        (should (= 15 (romacs-search-floater-row-number (nth at rows))))
        (should (equal "15/30" (romacs-search-floater--count session)))))))

(ert-deftest romacs-search-rows-keep-only-faces-and-mark-repeated-lines ()
  (romacs-search-tests--with "猫\t猫\n猫\n"
    (add-text-properties 1 4 '(face bold help-echo "unrelated"))
    (romacs-search-tests--session "猫"
      (let* ((rows (romacs-search-floater-rows session 40))
             (text (romacs-search-floater-row-text (car rows))))
        (should (equal '(nil t nil) (mapcar #'romacs-search-floater-row-repeat rows)))
        (should (equal "猫 猫" text))
        (should (equal 'bold (get-text-property 1 'face text)))
        (should-not (get-text-property 1 'help-echo text)))
      (romacs-search-next)
      (let ((row (cadr (romacs-search-floater-rows session 40))))
        (should (romacs-search-floater-row-current row))
        (should-not (romacs-search-floater-row-repeat row))
        (should (= 2 (romacs-search-floater-row-from row)))))))

(ert-deftest romacs-search-rows-cut-a-long-line-around-its-match ()
  (romacs-search-tests--with (concat (make-string 500 ?x) "needle" (make-string 500 ?y) "\n")
    (romacs-search-tests--session "needle"
      (let ((row (car (romacs-search-floater-rows session 60))))
        (should (<= (length (romacs-search-floater-row-text row)) 64))
        (should (equal "needle" (substring-no-properties (romacs-search-floater-row-text row)
                                                         (romacs-search-floater-row-from row)
                                                         (romacs-search-floater-row-to row))))
        (let ((line (romacs-search-floater--line row 1 60)))
          (should (string-search "needle" line))
          (should (<= (string-width line) 61)))))))

(ert-deftest romacs-search-rows-cut-a-wide-line-around-its-match ()
  (romacs-search-tests--with (concat (make-string 30 ?猫) "needle" (make-string 30 ?猫) "\n")
    (romacs-search-tests--session "needle"
      (let* ((row (car (romacs-search-floater-rows session 60))) (line (romacs-search-floater--line row 1 60)))
        (should (string-search "needle" line))
        (should (<= (string-width line) 61))))))

(ert-deftest romacs-search-rows-say-what-a-match-is-in ()
  (romacs-search-tests--with "(defun alpha ()\n  (foo))\n\n(cl-defun beta ()\n  (foo))\n"
    (emacs-lisp-mode)
    (romacs-search-tests--session "foo"
      (should (equal '("alpha" "beta") (mapcar #'romacs-search-floater-row-context
                                               (romacs-search-floater-rows session 80))))
      (should (equal '(nil nil) (mapcar #'romacs-search-floater-row-context
                                        (romacs-search-floater-rows session 40))))))
  (romacs-search-tests--with "foo\n"
    (romacs-search-tests--session "foo"
      (should-not (romacs-search-floater-row-context (car (romacs-search-floater-rows session 80)))))))

(ert-deftest romacs-search-head-is-as-wide-as-asked ()
  (romacs-search-tests--with romacs-search-tests--text
    (romacs-search-tests--session "foo"
      (should (equal (concat "foo" (make-string 23 ?\s) "1/30") (substring-no-properties (romacs-search-floater--head session 30))))
      (should (= 8 (string-width (romacs-search-floater--head session 8)))))))

;;; Slices

(ert-deftest romacs-search-finds-in-slices-and-says-the-count ()
  (romacs-search-tests--with romacs-search-tests--text
    (let ((noninteractive nil) (isearch-lazy-count nil) (isearch-lazy-highlight nil) (said 0))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore)
                (lazy-count-update-hook (list (lambda () (setq said (1+ said))))))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (let ((session romacs-search--session))
          (should (timerp (romacs-search-session-timer session)))
          (should (timerp (romacs-search-session-pause session)))
          (cl-loop repeat 100 until (romacs-search-set-done-p (romacs-search-session-set session))
                   do (romacs-search--work session))
          (should (= 30 isearch-lazy-count-total))
          (should (= 1 isearch-lazy-count-current))
          (should (> said 0))
          ;; The text changes under it: the set starts over.
          (should-not (romacs-search-session-timer session))
          (save-excursion (goto-char (point-max)) (insert "foo"))
          (romacs-search--before-redisplay (selected-window))
          (should (timerp (romacs-search-session-timer session)))
          (romacs-search--work session)
          (cl-loop repeat 100 until (romacs-search-set-done-p (romacs-search-session-set session))
                   do (romacs-search--work session))
          (should (= 31 isearch-lazy-count-total))
          (let ((timers (list (romacs-search-session-timer session) (romacs-search-session-pause session))))
            (isearch-done)
            (dolist (timer timers)
              (should-not (or (memq timer timer-list) (memq timer timer-idle-list))))))))))

(ert-deftest romacs-search-an-unfinished-regexp-has-no-matches ()
  (romacs-search-tests--with romacs-search-tests--text
    (let ((noninteractive nil) (isearch-lazy-highlight nil))
      (isearch-forward-regexp nil t)
      (isearch-yank-string "foo")
      (should (romacs-search-session-set romacs-search--session))
      (isearch-process-search-string "\\(" "\\(")
      (should isearch-error)
      (should-not (romacs-search-session-set romacs-search--session))
      (should-not isearch-lazy-count-total)
      (isearch-process-search-string "o\\)" "o\\)"))))

(ert-deftest romacs-search-narrows-in-slices ()
  "A term's match is landed on when a slice finds it; leaving waits for it."
  (romacs-search-tests--with (concat (mapconcat (lambda (_) "foo\n") (number-sequence 1 5000) "") "foo last\n")
    (let ((noninteractive nil) (isearch-lazy-highlight nil) (romacs-search--slice 0)
          (found 0))
      (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore))
        (isearch-forward nil t)
        (isearch-yank-string "foo")
        (romacs-search-narrow)
        (let ((session romacs-search--session) (unread-command-events (list ?x)))
          (dolist (char (append "last" nil)) (romacs-search-narrow-char char))
          (should (romacs-search-session-seeking session))
          (should (= 1 (line-number-at-pos)))
          (setq found (romacs-search-set-count (romacs-search-session-narrowed session)))
          (should (= 0 found))
          (romacs-search-exit))
        (should-not isearch-mode)
        (should (= 5001 (line-number-at-pos)))))))

(ert-deftest romacs-search-pause-shows-only-what-is-out-of-sight ()
  (romacs-search-tests--with (concat "foo\nfoo\n" (make-string 200 ?\n))
    (cl-letf (((symbol-function 'romacs-search-floater-show) #'ignore)
              ((symbol-function 'window-end) (lambda (&rest _) 100)))
      (romacs-search-tests--session "foo"
        (romacs-search--pause session)
        (should-not (romacs-search-session-active session)))
      (save-excursion (goto-char (point-max)) (insert "foo"))
      (romacs-search-tests--session "foo"
        (romacs-search--pause session)
        (should (romacs-search-session-active session))))))

(provide 'romacs-search-tests)
;;; romacs-search-tests.el ends here
