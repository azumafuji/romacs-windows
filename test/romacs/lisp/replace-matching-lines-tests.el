;;; replace-matching-lines-tests.el --- Tests for bulk matching-line copy/kill -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)
(require 'replace)

(ert-deftest replace-kill-matching-lines-modification-hooks ()
  "A hook attached to a later span must not transform earlier kills."
  (dolist (kind '(overlay property))
    (with-temp-buffer
      (insert "hit1\nhit2\n")
      (goto-char (point-min))
      (let ((kill-ring (list "old"))
            (kill-ring-yank-pointer nil)
            (last-command 'other)
            (interprogram-cut-function nil)
            (kill-transform-function nil)
            (hooks (list (lambda (&rest _)
                           (setq kill-transform-function #'ignore)))))
        (if (eq kind 'overlay)
            (overlay-put (make-overlay 6 11) 'modification-hooks hooks)
          (put-text-property 6 11 'modification-hooks hooks))
        (should (= 2 (kill-matching-lines "^hit")))
        (should (eq kill-transform-function #'ignore))
        (should (equal kill-ring '("hit1\n" "old")))))))

(ert-deftest replace-kill-matching-lines-native-group ()
  "The ordinary plan groups later spans for undo when no hooks can intervene."
  (with-temp-buffer
    (insert "hit1\nkeep\nhit2\nkeep\nhit3\n")
    (goto-char (point-min))
    (let ((buffer-undo-list nil)
          (kill-ring nil)
          (kill-ring-yank-pointer nil)
          (last-command 'other)
          (interprogram-cut-function nil))
      (should (= 3 (kill-matching-lines "^hit")))
      (should (equal (car kill-ring) "hit1\nhit2\nhit3\n"))
      (when (fboundp 'romacs--line-events)
        (should (cl-find-if
                 (lambda (entry)
                   (and (eq (car-safe entry) 'apply)
                        (eq (nth 3 entry) 'undo--wrap-and-run-primitive-undo)))
                 buffer-undo-list))))))

(ert-deftest replace-kill-matching-lines-late-transform ()
  "A later transform must leave already committed kills intact."
  (with-temp-buffer
    (insert "hit1\nhit2\n")
    (goto-char (point-min))
    (let* ((kill-ring (list "old"))
           (kill-ring-yank-pointer nil)
           (last-command 'other)
           (interprogram-cut-function nil)
           (kill-transform-function nil)
           (calls 0)
           (after-change-functions
            (list (lambda (&rest _)
                    (when (= (cl-incf calls) 2)
                      (setq kill-transform-function #'ignore))))))
      (should (= 2 (kill-matching-lines "^hit")))
      (should (= calls 2))
      (should (equal kill-ring '("hit1\n" "old"))))))

(ert-deftest replace-copy-matching-lines-basic-and-properties ()
  "Ordinary `copy-matching-lines' preserves text, properties, region edges and state."
  (with-temp-buffer
    (insert (propertize "hit α\n" 'face 'bold)
            "miss\n"
            (propertize "hit β\n" 'face 'italic 'custom-prop 42)
            "tail\n")
    (goto-char (point-min))
    (let ((kill-ring (list "older"))
          (kill-ring-yank-pointer nil)
          (last-command 'other)
          (this-command 'my-cmd)
          (deactivate-mark nil)
          (interprogram-cut-function nil)
          (interprogram-paste-function nil))
      (should (= 2 (copy-matching-lines "^hit")))
      (should (equal-including-properties
               (car kill-ring)
               (concat (propertize "hit α\n" 'face 'bold)
                       (propertize "hit β\n" 'face 'italic 'custom-prop 42))))
      (should (equal (cdr kill-ring) '("older")))
      (should (eq kill-ring-yank-pointer kill-ring))
      (should (eq last-command 'kill-region))
      (should (eq this-command 'my-cmd))
      (should (eq deactivate-mark t))
      (should (= (point) (point-min)))))
  ;; Single match leaves `last-command' untouched; zero matches leaves everything untouched.
  (with-temp-buffer
    (insert "hit1\nmiss\n")
    (goto-char (point-min))
    (let ((kill-ring (list "older"))
          (last-command 'other)
          (this-command 'my-cmd)
          (deactivate-mark nil)
          (interprogram-cut-function nil))
      (should (= 0 (copy-matching-lines "^nope")))
      (should (equal kill-ring '("older")))
      (should (eq last-command 'other))
      (should (eq this-command 'my-cmd))
      (should-not deactivate-mark)
      (should (= 1 (copy-matching-lines "^hit")))
      (should (equal kill-ring '("hit1\n" "older")))
      (should (eq last-command 'other))
      (should (eq this-command 'my-cmd))
      (should (eq deactivate-mark t))))
  ;; Reversed rstart/rend and partial-line region bounds.
  (with-temp-buffer
    (insert "pre hit1\nmid hit2\npost hit3\n")
    (let ((kill-ring nil)
          (last-command nil)
          (interprogram-cut-function nil))
      (should (= 1 (copy-matching-lines "hit2" 18 10)))
      (should (equal kill-ring '("mid hit2\n"))))))

(ert-deftest replace-kill-matching-lines-basic-undo-and-properties ()
  "Ordinary `kill-matching-lines' batches changes and preserves undo and properties."
  (with-temp-buffer
    (buffer-enable-undo)
    (let ((original (concat "hold\n"
                            (propertize "hit1\n" 'face 'bold)
                            "keep\n"
                            (propertize "hit2\n" 'face 'italic)
                            "stay\n"
                            (propertize "hit3\n" 'face 'underline)))
          (changes 0))
      (insert original)
      (setq buffer-undo-list nil)
      (goto-char 3)
      (let ((kill-ring (list "older"))
            (last-command 'other)
            (this-command 'my-cmd)
            (deactivate-mark nil)
            (interprogram-cut-function nil)
            (interprogram-paste-function nil)
            (after-change-functions
             (list (lambda (&rest _) (setq changes (1+ changes))))))
        (should (= 3 (kill-matching-lines "^hit")))
        (should (equal (buffer-string) "hold\nkeep\nstay\n"))
        (should (equal-including-properties
                 (car kill-ring)
                 (concat (propertize "hit1\n" 'face 'bold)
                         (propertize "hit2\n" 'face 'italic)
                         (propertize "hit3\n" 'face 'underline))))
        (should (equal (cdr kill-ring) '("older")))
        (should (eq last-command 'kill-region))
        (should (eq this-command 'kill-region))
        (should (eq deactivate-mark t))
        (should (= (point) 3))
        (should (= changes 3))
        ;; Undo entries carry positive positions like `buffer-substring--filter',
        ;; including entries grouped by `combine-change-calls'.
        (let ((del-entries nil))
          (cl-labels ((walk (entries)
                        (dolist (e entries)
                          (cond
                           ((and (consp e) (stringp (car e)))
                            (push e del-entries))
                           ((and (consp e)
                                 (eq (car e) 'apply)
                                 (eq (nth 3 e) 'undo--wrap-and-run-primitive-undo))
                            (walk (nth 6 e)))))))
            (walk buffer-undo-list))
          (should (= 3 (length del-entries)))
          (should (cl-every (lambda (e) (> (cdr e) 0)) del-entries)))
        (undo-boundary)
        (undo)
        (should (equal-including-properties (buffer-string) original))))))

(ert-deftest replace-matching-lines-append-and-duplicates ()
  "Appending to a prior kill and `kill-do-not-save-duplicates' match GNU."
  (dolist (fn '(copy-matching-lines kill-matching-lines))
    (with-temp-buffer
      (insert "hit1\nmiss\nhit2\n")
      (goto-char (point-min))
      (let ((kill-ring (list "prev\n" "older"))
            (last-command 'kill-region)
            (interprogram-cut-function nil))
        (should (= 2 (funcall fn "^hit")))
        (should (equal kill-ring '("prev\nhit1\nhit2\n" "older")))))
    ;; Duplicate-suppression cases verified against GNU Emacs.
    (dolist (row '((("hit\n" "old") . ("hit\nhit\n" "old"))
                   (("hit\nhit\n" "old") . ("hit\nhit\n" "hit\nhit\n" "old"))
                   (("other" "old") . ("hit\nhit\n" "other" "old"))))
      (with-temp-buffer
        (insert "hit\nhit\n")
        (goto-char (point-min))
        (let ((kill-ring (copy-sequence (car row)))
              (last-command nil)
              (kill-do-not-save-duplicates t)
              (interprogram-cut-function nil))
          (should (= 2 (funcall fn "^hit")))
          (should (equal kill-ring (cdr row))))))))

(ert-deftest replace-matching-lines-yank-handler ()
  "`yank-handler' on the leading kill character keeps GNU's per-append ring entries."
  (when (fboundp 'replace--batch-kill-p)
    (let ((interprogram-cut-function nil))
      (should (replace--batch-kill-p t))
      (should (replace--batch-kill-p nil))))
  (dolist (fn '(copy-matching-lines kill-matching-lines))
    (with-temp-buffer
      (insert (propertize "hit1\n" 'yank-handler '(insert)) "hit2\nhit3\n")
      (goto-char (point-min))
      (let ((kill-ring nil)
            (last-command nil)
            (interprogram-cut-function nil))
        (should (= 3 (funcall fn "^hit")))
        (should (= 3 (length kill-ring)))
        (should (equal-including-properties
                 (nth 0 kill-ring)
                 (concat (propertize "hit1\n" 'yank-handler '(insert)) "hit2\nhit3\n")))
        (should (equal-including-properties
                 (nth 1 kill-ring)
                 (concat (propertize "hit1\n" 'yank-handler '(insert)) "hit2\n")))
        (should (equal-including-properties
                 (nth 2 kill-ring)
                 (propertize "hit1\n" 'yank-handler '(insert))))))))

(ert-deftest replace-matching-lines-user-clipboard-hook-preserved ()
  "User `interprogram-cut-function' and variable watchers observe GNU's exact calls."
  (dolist (fn '(copy-matching-lines kill-matching-lines))
    (with-temp-buffer
      (dotimes (_ 32) (insert "hit\nmiss\n"))
      (goto-char (point-min))
      (let* ((calls 0)
             (chars 0)
             (kill-ring nil)
             (last-command nil)
             (interprogram-paste-function nil)
             (interprogram-cut-function
              (lambda (s &rest _)
                (setq calls (1+ calls)
                      chars (+ chars (length s))))))
        (should (= 32 (funcall fn "^hit")))
        (should (= calls 32))
        (should (= chars 2112))
        (should (= (length (car kill-ring)) 128)))))
  ;; Shipped Romacs interactive clipboard path (`romacs-clipboard-select-text')
  ;; is eligible when unwritten, while `save-interprogram-paste-before-kill' or
  ;; a non-nil `window-system' with `gui-select-text' falls back conservatively.
  (when (fboundp 'replace--batch-kill-p)
    (let ((interprogram-cut-function 'romacs-clipboard-select-text))
      (when (and (not (romacs--written-p 'romacs-clipboard-select-text))
                 (not (romacs--written-p 'romacs--clipboard-set)))
        (should (replace--batch-kill-p t))
        (should (replace--batch-kill-p nil))))
    (let ((interprogram-cut-function nil)
          (save-interprogram-paste-before-kill t))
      (should-not (replace--batch-kill-p t))
      (should-not (replace--batch-kill-p nil)))
    (let ((window-system 'pgtk)
          (interprogram-cut-function #'gui-select-text))
      (should-not (replace--batch-kill-p t))
      (should-not (replace--batch-kill-p nil))))
  ;; Watching `saved-region-selection' under `gui-select-text' observes every match.
  (when (fboundp 'add-variable-watcher)
    (let* ((watched 0)
           (watcher (lambda (&rest _) (setq watched (1+ watched)))))
      (add-variable-watcher 'saved-region-selection watcher)
      (unwind-protect
          (with-temp-buffer
            (insert "hit1\nhit2\n")
            (goto-char (point-min))
            (let ((kill-ring nil)
                  (last-command nil)
                  (select-enable-clipboard t)
                  (interprogram-cut-function #'gui-select-text)
                  (interprogram-paste-function nil))
              (should (= 2 (copy-matching-lines "^hit")))
              (should (= watched 2))))
        (remove-variable-watcher 'saved-region-selection watcher)))))

(ert-deftest replace-matching-lines-filters-and-kill-hooks ()
  "Custom substring filters, dynamic filter installs, transforms, and merge-undo hold."
  ;; Custom `filter-buffer-substring-function' observes updated `(car kill-ring)' on match 2.
  (dolist (fn '(copy-matching-lines kill-matching-lines))
    (with-temp-buffer
      (insert "hit1\nhit2\n")
      (goto-char (point-min))
      (let* ((heads nil)
             (kill-ring (list "old"))
             (last-command nil)
             (interprogram-cut-function nil)
             (filter-buffer-substring-function
              (lambda (beg end &optional delete)
                (push (car kill-ring) heads)
                (buffer-substring--filter beg end delete))))
        (should (= 2 (funcall fn "^hit")))
        (should (equal (nreverse heads) '("old" "hit1\n")))
        (should (equal kill-ring '("hit1\nhit2\n" "old"))))))
  ;; A `before-change-functions' hook installing a filter on the second match
  ;; sees the updated kill ring and does not duplicate callbacks or filter match 2.
  (with-temp-buffer
    (insert "hit1\nkeep\nhit2\n")
    (goto-char (point-min))
    (let* ((seen nil)
           (kill-ring (list "old"))
           (last-command nil)
           (interprogram-cut-function nil)
           (before-change-functions
            (list (lambda (beg _end)
                    (push (cons beg (car kill-ring)) seen)
                    (when (= beg 6)
                      (setq-local filter-buffer-substring-function
                                  (lambda (b e &optional d)
                                    (upcase (buffer-substring--filter b e d)))))))))
      (should (= 2 (kill-matching-lines "^hit")))
      (should (equal (buffer-string) "keep\n"))
      (should (equal (car kill-ring) "hit1\nhit2\n"))
      (should (equal (nreverse seen) '((1 . "old") (6 . "hit1\n"))))))
  ;; Installing a custom uppercase filter from the first deletion's `after-change-functions'
  ;; takes effect on subsequent matches (both native line-plan and multiline paths).
  (dolist (spec '(("hit1\nhit2\nhit3\n" "^hit" 3 "hit1\nHIT2\nHIT3\n")
                  ("hit\ncont1\nhit\ncont2\n" "hit\ncont" 2 "hit\ncont1\nHIT\nCONT2\n")))
    (with-temp-buffer
      (insert (nth 0 spec))
      (goto-char (point-min))
      (let* ((installed nil)
             (kill-ring (list "old"))
             (last-command nil)
             (interprogram-cut-function nil)
             (after-change-functions
              (list (lambda (&rest _)
                      (unless installed
                        (setq installed t)
                        (setq-local filter-buffer-substring-function
                                    (lambda (beg end &optional delete)
                                      (upcase (buffer-substring--filter beg end delete)))))))))
        (should (= (nth 2 spec) (kill-matching-lines (nth 1 spec))))
        (should (equal (buffer-string) ""))
        (should (equal (car kill-ring) (nth 3 spec))))))
  ;; Custom `filter-buffer-substring-function' returning nil on match 0 then string on match 1.
  (with-temp-buffer
    (insert "hit0\nhit1\n")
    (goto-char (point-min))
    (let* ((calls 0)
           (kill-ring (list "prev\n"))
           (last-command 'other)
           (this-command 'my-cmd)
           (interprogram-cut-function nil)
           (filter-buffer-substring-function
            (lambda (beg end &optional delete)
              (setq calls (1+ calls))
              (let ((s (if delete (delete-and-extract-region beg end)
                         (buffer-substring beg end))))
                (if (= calls 1) nil (upcase s))))))
      (should (= 2 (kill-matching-lines "^hit")))
      (should (= calls 2))
      (should (equal (buffer-string) ""))
      (should (equal kill-ring '("prev\nHIT1\n")))
      (should (eq this-command 'kill-region))))
  ;; `kill-transform-function' observes each growing prefix.
  (with-temp-buffer
    (insert "hit1\nhit2\nhit3\n")
    (goto-char (point-min))
    (let* ((seen nil)
           (kill-ring nil)
           (last-command nil)
           (interprogram-cut-function nil)
           (kill-transform-function (lambda (s) (push s seen) s)))
      (should (= 3 (copy-matching-lines "^hit")))
      (should (equal (nreverse seen) '("hit1\n" "hit1\nhit2\n" "hit1\nhit2\nhit3\n")))))
  ;; `kill-append-merge-undo' merges prior undo boundaries on each append.
  (with-temp-buffer
    (buffer-enable-undo)
    (insert "hit1\n")
    (undo-boundary)
    (insert "hit2\n")
    (undo-boundary)
    (insert "hit3\n")
    (goto-char (point-min))
    (let ((kill-ring nil)
          (last-command nil)
          (kill-append-merge-undo t)
          (interprogram-cut-function nil))
      (should (= 3 (copy-matching-lines "^hit")))
      (should (= 0 (cl-count nil buffer-undo-list))))))

(ert-deftest replace-matching-lines-read-only-eof-and-hooks ()
  "Read-only lines, zero-length EOF matches, multiline regexps and mutating hooks match GNU."
  ;; Read-only second line with `kill-read-only-ok' nil and t.
  (dolist (ro-ok '(nil t))
    (with-temp-buffer
      (let ((inhibit-read-only t))
        (insert "hit1\n" (propertize "hit2\n" 'read-only t) "hit3\n"))
      (goto-char (point-min))
      (let ((kill-ring nil)
            (last-command nil)
            (this-command nil)
            (kill-read-only-ok ro-ok)
            (interprogram-cut-function nil)
            (inhibit-message t))
        (if ro-ok
            (progn
              (should (= 3 (kill-matching-lines "^hit")))
              (should (equal (buffer-string) "hit2\n"))
              (should (equal-including-properties
                       (car kill-ring)
                       (concat "hit1\n" (propertize "hit2\n" 'read-only t) "hit3\n"))))
          (should-error (kill-matching-lines "^hit") :type 'text-read-only)
          (should (equal (buffer-string) "hit2\nhit3\n"))
          (should (equal-including-properties
                   (car kill-ring)
                   (concat "hit1\n" (propertize "hit2\n" 'read-only t))))
          (should (eq this-command 'kill-region))
          (should (eq last-command 'kill-region))))))
  ;; Zero-length EOF match after newline.
  (dolist (fn '(copy-matching-lines kill-matching-lines))
    (with-temp-buffer
      (insert "x\n")
      (goto-char (point-min))
      (let ((kill-ring (list "prev"))
            (last-command nil)
            (this-command nil)
            (deactivate-mark nil)
            (interprogram-cut-function nil))
        (should (= 1 (funcall fn "\\'")))
        (should (equal kill-ring '("" "prev")))
        (should (eq deactivate-mark t))
        (should (eq this-command (if (eq fn 'kill-matching-lines) 'kill-region nil))))))
  ;; Multiline regexp exercises shared accumulation loop (declined by native line plan).
  (with-temp-buffer
    (insert "hit\ncont1\nkeep\nhit\ncont2\n")
    (goto-char (point-min))
    (let ((kill-ring nil) (last-command nil) (interprogram-cut-function nil))
      (should (= 2 (kill-matching-lines "hit\ncont")))
      (should (equal (buffer-string) "keep\n"))
      (should (equal kill-ring '("hit\ncont1\nhit\ncont2\n")))))
  ;; Mutating `after-change-functions' on first deletion resumes cleanly.
  (with-temp-buffer
    (insert "zap\nzap\n")
    (goto-char (point-min))
    (let* ((fired nil)
           (kill-ring nil)
           (last-command nil)
           (interprogram-cut-function nil)
           (after-change-functions
            (list (lambda (&rest _)
                    (unless fired
                      (setq fired t)
                      (save-excursion
                        (goto-char (point-min))
                        (when (looking-at "zap")
                          (replace-match "keep"))))))))
      (should (= 1 (kill-matching-lines "zap")))
      (should (equal (buffer-string) "keep\n"))
      (should (equal kill-ring '("zap\n")))))
  ;; A change hook moving point to `point-max' on first deletion still kills all matches.
  (with-temp-buffer
    (insert "hit1\nhit2\nhit3\n")
    (goto-char (point-min))
    (let ((kill-ring nil)
          (last-command nil)
          (interprogram-cut-function nil)
          (after-change-functions
           (list (lambda (&rest _) (goto-char (point-max))))))
      (should (= 3 (kill-matching-lines "^hit")))
      (should (equal (buffer-string) ""))
      (should (equal kill-ring '("hit1\nhit2\nhit3\n"))))))

(ert-deftest replace-matching-lines-z-advice-fallback ()
  "Advising kill/copy/selection functions disables batching and observes every call.
Named last alphabetically because advising marks symbols written for the session."
  ;; 1. Overriding `gui-backend-set-selection' disables only the cut-function guard.
  (let ((seen 0))
    (cl-letf (((symbol-function 'gui-backend-set-selection)
               (lambda (&rest _) (setq seen (1+ seen)) nil)))
      (with-temp-buffer
        (insert "hit1\nhit2\nhit3\n")
        (goto-char (point-min))
        (let ((kill-ring nil)
              (last-command nil)
              (interprogram-cut-function #'gui-select-text)
              (interprogram-paste-function nil))
          (when (fboundp 'replace--unwritten-p)
            (should-not (replace--ordinary-cut-function-p))
            (should (replace--unwritten-p 'copy-region-as-kill))
            (should (replace--unwritten-p 'kill-new)))
          (should (= 3 (copy-matching-lines "^hit")))
          (should (= seen 3))))))
  ;; 2. Advised `copy-region-as-kill' runs when `kill-matching-lines' hits a read-only line.
  (let ((copied 0))
    (let ((spy (lambda (&rest _) (setq copied (1+ copied)))))
      (advice-add 'copy-region-as-kill :before spy)
      (unwind-protect
          (with-temp-buffer
            (let ((inhibit-read-only t))
              (insert "hit1\n" (propertize "hit2\n" 'read-only t) "hit3\n"))
            (goto-char (point-min))
            (let ((kill-ring nil)
                  (last-command nil)
                  (kill-read-only-ok t)
                  (interprogram-cut-function nil)
                  (inhibit-message t))
              (when (fboundp 'replace--unwritten-p)
                (should-not (replace--unwritten-p 'copy-region-as-kill))
                (should-not (replace--batch-kill-p nil))
                (should (replace--unwritten-p 'kill-new)))
              (should (= 3 (kill-matching-lines "^hit")))
              (should (= copied 1))))
        (advice-remove 'copy-region-as-kill spy))))
  ;; 3. Advising `kill-new' marks `kill-new' written and observes every match.
  (let ((seen 0))
    (let ((spy (lambda (&rest _) (setq seen (1+ seen)))))
      (advice-add 'kill-new :before spy)
      (unwind-protect
          (with-temp-buffer
            (insert "hit1\nhit2\nhit3\n")
            (goto-char (point-min))
            (let ((kill-ring nil) (last-command nil) (interprogram-cut-function nil))
              (when (fboundp 'replace--unwritten-p)
                (should-not (replace--unwritten-p 'kill-new))
                (should-not (replace--batch-kill-p t)))
              (should (= 3 (copy-matching-lines "^hit")))
              (should (= seen 3))))
        (advice-remove 'kill-new spy)))))

(provide 'replace-matching-lines-tests)
;;; replace-matching-lines-tests.el ends here
