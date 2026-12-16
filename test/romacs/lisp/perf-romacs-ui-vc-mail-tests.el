;;; perf-romacs-ui-vc-mail-tests.el --- Parity tests for UI, VC, mail, isolate, markdown perf fixes  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Semantic parity and edge-case tests for algorithmic optimizations in
;; `romacs-org-chrome', `romacs-sections', `vc-change', `vc-status',
;; `romacs-mail-tree', `isolate-worker', and `romacs-markdown-links'.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'romacs-org-chrome)
(require 'romacs-sections)
(require 'vc-change)
(require 'vc-status)
(require 'romacs-mail-tree)
(require 'romacs-markdown-links)

;;;; romacs-org-chrome

(defun perf-ui-tests--heading-ov-at (pos)
  "Return the primary heading marker overlay starting at POS, or nil."
  (cl-find-if (lambda (ov) (and (eq (overlay-get ov 'romacs-org-chrome) 'heading)
                                (= (overlay-start ov) pos)))
              (overlays-at pos)))

(defun perf-ui-tests--fold-badge-at (bol)
  "Return the fold-badge display string on the heading line at BOL, or nil."
  (save-excursion
    (goto-char bol)
    (let ((eol (line-end-position)))
      (cl-some (lambda (ov)
                 (and (eq (overlay-get ov 'romacs-org-chrome) 'heading)
                      (= (overlay-end ov) eol)
                      (= (overlay-get ov 'priority) 15)
                      (overlay-get ov 'display)))
               (overlays-in bol eol)))))

(ert-deftest perf-ui-org-chrome-l1-crossing-is-local ()
  "Crossing between L1 sections replaces only old and new L1 overlays."
  (with-temp-buffer
    (insert "* First\nbody 1\n* Second\nbody 2\n* Third\nbody 3\n")
    (goto-char (point-min))
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let ((p1 (save-excursion (goto-char (point-min)) (point)))
          (p2 (save-excursion (goto-char (point-min)) (search-forward "* Second") (line-beginning-position)))
          (p3 (save-excursion (goto-char (point-min)) (search-forward "* Third") (line-beginning-position))))
      (let ((ov1 (perf-ui-tests--heading-ov-at p1))
            (ov2 (perf-ui-tests--heading-ov-at p2))
            (ov3 (perf-ui-tests--heading-ov-at p3)))
        (should (and ov1 ov2 ov3))
        (goto-char p2)
        (romacs-org-chrome--post-command)
        (should (= (marker-position romacs-org-chrome--active-l1) p2))
        (should-not (overlay-buffer ov1))
        (should-not (overlay-buffer ov2))
        (should (eq (perf-ui-tests--heading-ov-at p3) ov3))
        (should (overlay-buffer ov3))
        (should (string-match-p "◉" (overlay-get (perf-ui-tests--heading-ov-at p2) 'display)))
        (should (string-match-p "●" (overlay-get (perf-ui-tests--heading-ov-at p1) 'display)))))))

(ert-deftest perf-ui-org-chrome-local-fold-and-hidden-line-counts ()
  "Local org-cycle refreshes only the cycled subtree with exact hidden line counts."
  (with-temp-buffer
    (insert "* Alpha\nline a1\n** Alpha sub\nsub 1\nsub 2\n* Beta\nline b1\n* Gamma\nline g1")
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let* ((pa (point-min))
           (psub (save-excursion (goto-char (point-min)) (search-forward "** Alpha sub") (line-beginning-position)))
           (pb (save-excursion (goto-char (point-min)) (search-forward "* Beta") (line-beginning-position)))
           (pg (save-excursion (goto-char (point-min)) (search-forward "* Gamma") (line-beginning-position)))
           (ov-beta (perf-ui-tests--heading-ov-at pb))
           (ov-gamma (perf-ui-tests--heading-ov-at pg)))
      ;; Fold Alpha locally: Beta and Gamma overlays remain untouched.
      (goto-char pa)
      (org-cycle)
      (should (eq (perf-ui-tests--heading-ov-at pb) ov-beta))
      (should (eq (perf-ui-tests--heading-ov-at pg) ov-gamma))
      (should (string-match-p "\\+4 lines" (or (perf-ui-tests--fold-badge-at pa) "")))
      ;; Cycle Alpha to children: Alpha sub gets +2 lines badge; Beta untouched.
      (org-cycle)
      (should (eq (perf-ui-tests--heading-ov-at pb) ov-beta))
      (should-not (perf-ui-tests--fold-badge-at pa))
      (should (string-match-p "\\+2 lines" (or (perf-ui-tests--fold-badge-at psub) "")))
      ;; Global overview computes exact badges including EOF without trailing newline.
      (org-overview)
      (romacs-org-chrome-refresh-headings)
      (should (string-match-p "\\+4 lines" (or (perf-ui-tests--fold-badge-at pa) "")))
      (should (string-match-p "\\+1 lines" (or (perf-ui-tests--fold-badge-at pb) "")))
      (should (string-match-p "\\+1 lines" (or (perf-ui-tests--fold-badge-at pg) ""))))))

(ert-deftest perf-ui-org-chrome-block-rails-and-local-commit ()
  "Org blocks use per-line before-string rails; local block-end commit keeps other blocks."
  (with-temp-buffer
    (insert "* Blocks\n#+begin_src emacs-lisp\n(+ 1 1)\n(+ 2 1)\n#+end_src\n\n#+begin_quote\nhello\n#+end_quote\n")
    (goto-char (point-min))
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let* ((src-beg (save-excursion (goto-char (point-min)) (search-forward "#+begin_src") (line-beginning-position)))
           (src-body (save-excursion (goto-char (point-min)) (search-forward "(+ 1 1)") (line-beginning-position)))
           (q-beg (save-excursion (goto-char (point-min)) (search-forward "#+begin_quote") (line-beginning-position)))
           (q-end (save-excursion (goto-char (point-min)) (search-forward "#+end_quote") (line-beginning-position)))
           (src-line-ov (cl-find-if (lambda (o) (and (eq (overlay-get o 'romacs-org-chrome) 'block)
                                                     (overlay-get o 'before-string)))
                                    (overlays-at src-body)))
           (other-ov (cl-find-if (lambda (o) (and (eq (overlay-get o 'romacs-org-chrome) 'block)
                                                  (overlay-get o 'before-string)))
                                 (overlays-at q-beg))))
      (should src-beg)
      (should src-line-ov)
      (should (overlay-get src-line-ov 'before-string))
      (should (overlay-get src-line-ov 'wrap-prefix))
      (should other-ov)
      ;; Refreshing only the quote block keeps the src block's rail overlays alive.
      (romacs-org-chrome--refresh-block-at q-end)
      (should (overlay-buffer src-line-ov))
      (should-not (overlay-buffer other-ov)))))

(defun perf-ui-tests--block-rails (start finish)
  "Check every line from START through FINISH before idle refresh."
  (save-excursion
    (goto-char start)
    (while (< (point) finish)
      (let* ((eol (1+ (line-end-position)))
             (rails (cl-remove-if-not
                     (lambda (ov) (and (eq (overlay-get ov 'romacs-org-chrome) 'block)
                                       (overlay-get ov 'before-string)))
                     (overlays-in (point) eol))))
        (should (= (length rails) 1))
        (should (= (overlay-start (car rails)) (point)))
        (should (= (overlay-end (car rails)) eol))
        (should (get-char-property (point) 'face))
        (should (equal (overlay-get (car rails) 'before-string)
                       (get-char-property (point) 'wrap-prefix))))
      (forward-line))))

(ert-deftest perf-ui-org-chrome-block-edit ()
  "Keep a single rail left of the text while typing, splitting and joining."
  (dolist (type '("quote" "src" "example" "note"))
    (with-temp-buffer
      (insert "#+begin_" type "\n\nnext\n#+end_" type "\nprose\n")
      (goto-char (point-min))
      (org-mode)
      (romacs-org-chrome-mode 1)
      (forward-line)
      (let ((start (point)) (end (copy-marker (line-beginning-position 3) t)))
        (insert "asdf hello")
        (perf-ui-tests--block-rails start end)
        (goto-char (+ start 4))
        (insert "\n")
        (perf-ui-tests--block-rails start end)
        (delete-char -1)
        (perf-ui-tests--block-rails start end)
        (goto-char start)
        (buffer-enable-undo)
        (insert "one\n\ntwo\n")
        (perf-ui-tests--block-rails start end)
        (primitive-undo 1 buffer-undo-list)
        (perf-ui-tests--block-rails start end)
        (should (equal (buffer-substring-no-properties start end) "asdf hello\nnext\n"))))))

(ert-deftest perf-ui-org-chrome-quote-header ()
  "Reveal a plain quote at point, leaving attributes and user labels visible."
  (require 'org-modern)
  (with-temp-buffer
    (let ((org-modern-block-name t))
      (insert "#+begin_quote\nwords\n#+end_quote\n#+begin_quote :tag x\nmore\n#+end_quote\n")
      (org-mode)
      (romacs-org-chrome-mode 1)
      (goto-char (point-min))
      (should (equal (get-char-property (point) 'display) "“"))
      (romacs-org-chrome--post-command)
      (should-not (get-char-property (point) 'display))
      (insert "intro\n")
      (should-not (get-char-property (point-min) 'before-string))
      (forward-line)
      (romacs-org-chrome--post-command)
      (should (equal (get-char-property (line-beginning-position 0) 'display) "“"))
      (search-forward ":tag")
      (should-not (get-char-property (point) 'display))
      (let ((org-modern-block-name nil))
        (romacs-org-chrome-refresh-blocks)
        (goto-char (point-min))
        (forward-line)
        (should-not (get-char-property (point) 'display))))))

(ert-deftest perf-ui-org-chrome-invalidated-quote ()
  "Do not replace an edited, invalid opening fence with a quotation mark."
  (require 'org-modern)
  (dolist (pos '(1 4 14))
    (with-temp-buffer
      (let ((org-modern-block-name t))
        (insert "#+begin_quote\nwords\n#+end_quote\n")
        (org-mode)
        (romacs-org-chrome-mode 1)
        (goto-char pos)
        (romacs-org-chrome--post-command)
        (should-not romacs-org-chrome--refresh-timer)
        (insert "x")
        (forward-line)
        (romacs-org-chrome--post-command)
        (should-not (get-char-property 6 'display))
        (should (timerp romacs-org-chrome--refresh-timer))))))

(ert-deftest perf-ui-org-chrome-invalidated-end ()
  "Leave an edited closing keyword visible, even after rebuilding the block."
  (dolist (change '((0 . "x") (4 . "x") (7 . "x") (11 . " extra")))
    (with-temp-buffer
      (insert "#+begin_quote\nwords\n#+end_quote\nprose\n")
      (org-mode)
      (romacs-org-chrome-mode 1)
      (goto-char (point-min))
      (forward-line 2)
      (let ((beg (point)))
        (should (equal " " (get-char-property beg 'display)))
        (forward-char (car change))
        (romacs-org-chrome--post-command)
        (insert (cdr change))
        (forward-line)
        (romacs-org-chrome--post-command)
        (should-not (get-char-property (+ beg 4) 'display))
        (should (timerp romacs-org-chrome--refresh-timer))
        (romacs-org-chrome-refresh-blocks)
        (should-not (get-char-property (+ beg 4) 'display))))))

(ert-deftest perf-ui-org-chrome-edit-away-from-point ()
  "An edit from Lisp must reveal the changed text even if point never visited it."
  (require 'org-modern)
  (dolist (edit '(("#+b" "X") ("#+e" "X") ("" "X") ("#+begin_quote" "\nPASTED") ("#+end_quote" "\nPASTED")))
    (with-temp-buffer
      (let ((org-modern-block-name t))
        (insert "#+begin_quote  \nwords\n#+end_quote  \n")
        (org-mode)
        (romacs-org-chrome-mode 1)
        (goto-char 1)
        (forward-line)
        (romacs-org-chrome--post-command)
        (save-excursion
          (goto-char 1)
          (search-forward (car edit))
          (should (get-char-property (point) 'display))
          (insert (cadr edit))
          (should-not (get-char-property (point) 'display)))
        (should (timerp romacs-org-chrome--refresh-timer))))))

(ert-deftest perf-ui-org-chrome-insert-before-active-l1-and-keep-timer ()
  "Inserting a new L1 heading at active-l1's start deactivates the old heading; local commit keeps pending refresh timer."
  (with-temp-buffer
    (insert "* First\nbody\n* Second\n")
    (goto-char (point-min))
    (org-mode)
    (romacs-org-chrome-mode 1)
    ;; Simulate C-o + typing "* Zero RET" at the start of "* First".
    (open-line 1)
    (insert "* Zero\n")
    (romacs-org-chrome--post-command)
    (let ((p0 (point-min))
          (p1 (save-excursion (goto-char (point-min)) (search-forward "* First") (line-beginning-position))))
      (should (= (marker-position romacs-org-chrome--active-l1) p0))
      (should (string-match-p "◉" (overlay-get (perf-ui-tests--heading-ov-at p0) 'display)))
      (should (string-match-p "●" (overlay-get (perf-ui-tests--heading-ov-at p1) 'display))))
    ;; A pending structural refresh timer survives a local newline transition.
    (romacs-org-chrome--refresh-later)
    (let ((timer romacs-org-chrome--refresh-timer))
      (unwind-protect
          (progn
            (should (timerp timer))
            (goto-char (point-max))
            (insert "* Third\n")
            (romacs-org-chrome--post-command)
            (should (eq romacs-org-chrome--refresh-timer timer)))
        (when (timerp romacs-org-chrome--refresh-timer)
          (cancel-timer romacs-org-chrome--refresh-timer)
          (setq romacs-org-chrome--refresh-timer nil))))))

(ert-deftest perf-ui-org-chrome-stray-and-nested-block-end ()
  "Stray #+end_src does not clobber prose; nested inner #+end_src inside #+begin_quote preserves outer block."
  (with-temp-buffer
    (insert "#+begin_src rust\na\n#+end_src\nplain prose\n#+end_src\n")
    (goto-char (point-min))
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let ((prose (save-excursion (goto-char (point-min)) (search-forward "plain prose") (line-beginning-position)))
          (stray (save-excursion (goto-char (point-max)) (search-backward "#+end_src") (line-beginning-position))))
      (romacs-org-chrome--refresh-block-at stray)
      (should-not (cl-some (lambda (o) (eq (overlay-get o 'romacs-org-chrome) 'block)) (overlays-at prose)))))
  (with-temp-buffer
    (insert "#+begin_quote\nouter 1\n#+begin_src rust\ninner\n#+end_src\nouter 2\n#+end_quote\n")
    (goto-char (point-min))
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let ((inner-end (save-excursion (goto-char (point-min)) (search-forward "#+end_src") (line-beginning-position))))
      (romacs-org-chrome--refresh-block-at inner-end)
      ;; Inner #+end_src must not gain a block-end cap inside the outer quote block.
      (should-not (cl-some (lambda (o) (eq (overlay-get o 'romacs-org-chrome) 'block-end))
                           (overlays-in inner-end (save-excursion (goto-char inner-end) (line-end-position)))))
      ;; Outer quote block retains its single block-end cap.
      (should (= 1 (cl-count 'block-end (overlays-in (point-min) (point-max))
                             :key (lambda (o) (overlay-get o 'romacs-org-chrome))))))))

;;;; romacs-sections + vc-change + vc-status

(ert-deftest perf-ui-sections-order-siblings-and-deep-expand ()
  "O(1) append, sibling links, and single-pass deep expand preserve exact tree semantics."
  (with-temp-buffer
    (romacs-sections-mode)
    (let ((roots nil))
      (dotimes (i 5)
        (push (romacs-sections-insert
               (format "R%d" i) :data i :hidden t
               :body (lambda ()
                       (romacs-sections-insert
                        (format "C%d-0" i) :data (cons i 0) :hidden t
                        :body (lambda ()
                                (romacs-sections-insert (format "G%d" i) :data (list i 0 0) :hidden t
                                                        :body (lambda () (insert "leaf\n")))))
                       (romacs-sections-insert (format "C%d-1" i) :data (cons i 1)
                                               :body (lambda () (insert "sib\n")))))
              roots))
      (setq roots (nreverse roots))
      (should (equal (mapcar #'romacs-section-data (romacs-sections-roots)) '(0 1 2 3 4)))
      ;; Exact preorder buffer order of `romacs-sections--all'.
      (should (equal (mapcar #'romacs-section-data (romacs-sections--all (romacs-sections-roots)))
                     '(0 (0 . 0) (0 0 0) (0 . 1)
                       1 (1 . 0) (1 0 0) (1 . 1)
                       2 (2 . 0) (2 0 0) (2 . 1)
                       3 (3 . 0) (3 0 0) (3 . 1)
                       4 (4 . 0) (4 0 0) (4 . 1))))
      ;; Sibling navigation forward and backward in O(1).
      (goto-char (romacs-section-start (nth 0 roots)))
      (romacs-sections-forward-sibling)
      (should (= (point) (romacs-section-start (nth 1 roots))))
      (romacs-sections-forward-sibling)
      (should (= (point) (romacs-section-start (nth 2 roots))))
      (romacs-sections-backward-sibling)
      (should (= (point) (romacs-section-start (nth 1 roots))))
      (romacs-sections-backward-sibling)
      (should-error (romacs-sections-backward-sibling) :type 'user-error)
      ;; Expanding all unfolds every nested level cleanly.
      (romacs-sections-expand-all)
      (should-not (cl-some #'romacs-section-hidden (romacs-sections--all (romacs-sections-roots))))
      (should-not (text-property-any (point-min) (point-max) 'invisible 'romacs-section)))))

(ert-deftest perf-ui-vc-change-fetch-patches-hash-lookup ()
  "Batch patch dispatch uses hash lookup with first-span-wins, error, and fallback semantics."
  (with-temp-buffer
    (romacs-sections-mode)
    (let* ((change (vc-change--make :root "/tmp" :backend 'Git :base "A" :target "B"))
           (s1 (romacs-sections-insert "f1" :data (list :file "a.el" :change change)))
           (s2 (romacs-sections-insert "f2" :data (list :file "b.el" :change change)))
           (s3 (romacs-sections-insert "f3" :data (list :file "c.el" :change change)))
           (inserted nil) (fetched nil))
      (cl-letf (((symbol-function 'vc-change-call)
                 (lambda (_c _op _args cb)
                   (funcall cb (current-buffer)
                            '(("a.el" 10 . 20) ("a.el" 99 . 100) ("b.el" 30 . 40)) nil)))
                ((symbol-function 'vc-change--insert-patch)
                 (lambda (s _out beg end) (push (list (plist-get (romacs-section-data s) :file) beg end) inserted)))
                ((symbol-function 'vc-change--fetch-patch)
                 (lambda (s) (push (plist-get (romacs-section-data s) :file) fetched))))
        (vc-change--fetch-patches (list s1 s2 s3)))
      (should (equal (nreverse inserted) '(("a.el" 10 20) ("b.el" 30 40))))
      (should (equal fetched '("c.el"))))))

(ert-deftest perf-ui-vc-status-restore-open-hash-set ()
  "Restoring many open sections in vc-status expands exactly the saved keys in order."
  (with-temp-buffer
    (romacs-sections-mode)
    (let* ((expanded nil)
           (top (romacs-sections-insert
                 "Unstaged" :data '(:kind unstaged)
                 :body (lambda ()
                         (dolist (f '("f1" "f2" "f3" "f4"))
                           (romacs-sections-insert f :data (list :file f) :hidden t))))))
      (cl-letf (((symbol-function 'romacs-sections-expand-all)
                 (lambda (secs) (setq expanded (mapcar (lambda (s) (plist-get (romacs-section-data s) :file)) secs)))))
        (vc-status--restore (list nil '((unstaged . "f2") (unstaged . "f4")) '(unstaged . "f3") 2 nil)))
      (should (equal expanded '("f2" "f4")))
      (should (equal (plist-get (romacs-section-data (romacs-sections-at)) :file) "f3"))
      (should top))))

;;;; romacs-mail-tree

(defun perf-ui-tests--mail-row (id depth)
  "Create a minimal mail-tree row hash table with ID and DEPTH."
  (let ((h (make-hash-table :test #'equal)))
    (puthash "id" id h)
    (puthash "depth" depth h)
    (puthash "from" "a@example.com" h)
    (puthash "subject" "Subj" h)
    (puthash "tags" [] h)
    h))

(ert-deftest perf-ui-mail-tree-descendant-counts-and-refresh-in-place ()
  "Monotonic-stack descendant counts match naive scan and indexed refresh updates only requested IDs."
  (let* ((spec '((10 0) (11 1) (12 2) (13 2) (14 1) (15 0) (16 1) (17 0)))
         (rows (vconcat (mapcar (lambda (p) (perf-ui-tests--mail-row (car p) (cadr p))) spec))))
    (with-temp-buffer
      (setq-local romacs-mail-tree--rows rows)
      (setq-local romacs-mail-tree--descendant-counts (romacs-mail-tree--descendant-counts rows))
      (dotimes (i (length rows))
        (let ((id (gethash "id" (aref rows i))))
          (should (= (romacs-mail-tree--fold-count rows id)
                     (romacs-mail-tree--descendants rows i)))))
      ;; Missing id returns 0; non-buffer rows vector falls back cleanly.
      (should (= (romacs-mail-tree--fold-count rows 999) 0))
      (let ((other (vconcat (list (perf-ui-tests--mail-row 1 0) (perf-ui-tests--mail-row 2 1)))))
        (should (= (romacs-mail-tree--fold-count other 1) 1)))
      ;; Indexed refresh-in-place formats only the requested visible IDs.
      (let ((by-id (make-hash-table :test #'eql))
            (index (make-hash-table :test #'eql))
            (formatted (make-vector (length rows) 'cached))
            (reformatted nil))
        (dotimes (i (length rows))
          (let ((id (gethash "id" (aref rows i))))
            (puthash id (aref rows i) by-id)
            (puthash id i index)))
        (setq-local romacs-mail-tree--visible (copy-sequence rows))
        (setq-local romacs-mail-tree--by-id by-id)
        (setq-local romacs-mail-tree--index index)
        (setq-local romacs-mail-tree--formatted formatted)
        (setq-local romacs-mail-tree--source nil)
        (setq-local romacs-mail-tree--format (lambda (i) (push i reformatted) (list 'fresh i)))
        (cl-letf (((symbol-function 'romacs-rows-changed) #'ignore))
          (romacs-mail-tree--refresh-in-place '(12 999 16)))
        (should (equal (nreverse reformatted) '(2 6)))
        (should (equal (aref formatted 2) '(fresh 2)))
        (should (equal (aref formatted 6) '(fresh 6)))
        (should (eq (aref formatted 0) 'cached))))))

;;;; isolate-worker

(ert-deftest perf-ui-isolate-note-control-frames-order ()
  "Draining control frames preserves exact FIFO order across existing and new queues."
  (let ((frames (list '(job 2 payload2)
                      '(frame-error 3 (job bad))
                      '(fork 10)
                      '(message 0 msg2)
                      '(text 0 "hi")
                      '(frame-error 4 (text bad))
                      '(interrupt 7)
                      '(fork 11)
                      '(bye)))
        (romacs--isolate-deferred (list '(job 1 payload1)))
        (romacs--isolate-forks (list 9))
        (romacs--isolate-inbox (list 'msg1))
        (romacs--isolate-cancelled nil)
        (romacs--isolate-serving t))
    (cl-letf (((symbol-function 'romacs--isolate-take) (lambda (_timeout) (pop frames))))
      (romacs--isolate-note-control-frames))
    (should (equal romacs--isolate-deferred
                   '((job 1 payload1) (job 2 payload2) (frame-error 3 (job bad)))))
    (should (equal romacs--isolate-forks '(9 10 11)))
    (should (equal romacs--isolate-inbox
                   '(msg1 msg2 (text 0 "hi") (frame-error 4 (text bad)))))
    (should (equal romacs--isolate-cancelled '(7)))
    (should-not romacs--isolate-serving)))

(ert-deftest perf-ui-isolate-note-control-frames-interrupt-safe ()
  "A quit mid-drain never drops frames already popped from the native queue."
  (let ((frames (list '(job 2 payload2) '(fork 10) '(message 0 msg2) 'trigger-quit '(job 3 payload3)))
        (romacs--isolate-deferred (list '(job 1 payload1)))
        (romacs--isolate-forks (list 9))
        (romacs--isolate-inbox (list 'msg1))
        (romacs--isolate-cancelled nil)
        (romacs--isolate-serving t))
    (cl-letf (((symbol-function 'romacs--isolate-take)
               (lambda (_timeout)
                 (let ((f (pop frames)))
                   (when (eq f 'trigger-quit) (signal 'quit nil))
                   f))))
      (should (eq 'caught
                  (condition-case nil
                      (progn (romacs--isolate-note-control-frames) nil)
                    (quit 'caught)))))
    (should (equal romacs--isolate-deferred '((job 1 payload1) (job 2 payload2))))
    (should (equal romacs--isolate-forks '(9 10)))
    (should (equal romacs--isolate-inbox '(msg1 msg2)))))

(ert-deftest perf-ui-org-chrome-multiline-paste-schedules-refresh ()
  "Pasting multiple Org headings schedules deferred refresh instead of leaving middle headings unstyled."
  (with-temp-buffer
    (org-mode)
    (let ((romacs-org-chrome-motion nil))
      (romacs-org-chrome-mode 1)
      (unwind-protect
          (progn
            (insert "* One\n** Child\n* Two\n")
            (should (timerp romacs-org-chrome--refresh-timer))
            (romacs-org-chrome-refresh)
            (let ((starts (sort (delq nil (mapcar (lambda (ov)
                                                    (and (eq (overlay-get ov 'romacs-org-chrome) 'heading)
                                                         (overlay-start ov)))
                                                  (overlays-in (point-min) (point-max))))
                                #'<)))
              (should (equal starts '(1 7 16)))))
        (romacs-org-chrome-mode -1)))))

;;;; romacs-markdown-links

(ert-deftest perf-ui-markdown-source-link-cells-two-pointer ()
  "Two-pointer cell grouping handles multi-row tables, multi-link cells, escaped pipes, and unsorted links."
  (let* ((source (concat "| [h0](u0) | [h1](u1) |\n"
                         "| --- | --- |\n"
                         "| [a](u2) and [b](u3) | x\\|y [c](u4) |\n"
                         "| [d](u5) | [e](u6) |"))
         (links (romacs-markdown-links-in-string source))
         (cells (romacs-markdown--source-link-cells source links))
         (unsorted (romacs-markdown--source-link-cells source (reverse links))))
    (should (equal (mapcar #'caddr (gethash '(0 . 0) cells)) '("h0")))
    (should (equal (mapcar #'caddr (gethash '(0 . 1) cells)) '("h1")))
    (should (equal (mapcar #'caddr (gethash '(1 . 0) cells)) '("a" "b")))
    (should (equal (mapcar #'caddr (gethash '(1 . 1) cells)) '("c")))
    (should (equal (mapcar #'caddr (gethash '(2 . 0) cells)) '("d")))
    (should (equal (mapcar #'caddr (gethash '(2 . 1) cells)) '("e")))
    ;; Defensive unsorted input maps every link to the same cell.
    (should (= (hash-table-count unsorted) (hash-table-count cells)))
    (should (equal (mapcar #'caddr (gethash '(1 . 0) unsorted)) '("b" "a")))))

(provide 'perf-romacs-ui-vc-mail-tests)
;;; perf-romacs-ui-vc-mail-tests.el ends here
