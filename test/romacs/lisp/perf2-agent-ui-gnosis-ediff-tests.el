;;; perf2-agent-ui-gnosis-ediff-tests.el --- Parity tests for Lane 2D perf overhauls -*- lexical-binding: t; -*-

;;; Commentary:
;; Unit and parity tests covering algorithmic optimizations in:
;; - lisp/vc/ediff-mult.el (`ediff-intersect-directories')
;; - lisp/romacs/agents/chat/romacs-agent-log-blocks.el (`romacs-agent-log--live')
;; - lisp/romacs/agents/chat/romacs-agent-log-links.el (`--buf-to-clean', `--clean-to-buf', `--collect-span')
;; - lisp/org/org-table-display.el (`--prettify-arrows', `--display-width', `--column-stats',
;;   `--distribute-open', `--break-token', `romacs-org-table-render-row')
;; - lisp/packages/gnosis/gnosis-{study,review,dashboard-tags,anki}.el

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'ediff-mult)

(defun perf2-test--touch (dir rel)
  "Create empty file REL inside DIR, making parent directories as needed."
  (let ((path (expand-file-name rel dir)))
    (make-directory (file-name-directory path) t)
    (with-temp-file path (insert rel))))

(ert-deftest perf2-ediff-intersect-2way-and-subdirectories ()
  "Verify 2-way `ediff-intersect-directories' common, diff codes, subdirs, and regexp."
  (let* ((root (make-temp-file "perf2-ediff2-" t))
         (d1 (expand-file-name "d1" root))
         (d2 (expand-file-name "d2" root)))
    (unwind-protect
        (progn
          (make-directory d1 t)
          (make-directory d2 t)
          (dolist (f '("a.txt" "c.txt" "only1.txt" "z.log")) (perf2-test--touch d1 f))
          (dolist (f '("a.txt" "c.txt" "only2.txt" "z.log")) (perf2-test--touch d2 f))
          (make-directory (expand-file-name "subcommon" d1) t)
          (make-directory (expand-file-name "subcommon" d2) t)
          (make-directory (expand-file-name "sub1" d1) t)
          (let* ((res (ediff-intersect-directories 'ediff-directories nil d1 d2))
                 (common (cdr (car res)))
                 (diff (cdr (cdr res))))
            (should (equal (mapcar (lambda (e) (file-name-nondirectory (directory-file-name (car (nth 2 e))))) common)
                           '("a.txt" "c.txt" "subcommon" "z.log")))
            (should (equal (mapcar (lambda (e) (string-suffix-p "/" (car (nth 2 e)))) common)
                           '(nil nil t nil)))
            (should (equal diff '(("only1.txt" . 2) ("only2.txt" . 3) ("sub1/" . 2)))))
          (let* ((res (ediff-intersect-directories 'ediff-directories "\\.txt\\'" d1 d2))
                 (common (cdr (car res)))
                 (diff (cdr (cdr res))))
            (should (equal (mapcar (lambda (e) (file-name-nondirectory (car (nth 2 e)))) common)
                           '("a.txt" "c.txt")))
            (should (equal diff '(("only1.txt" . 2) ("only2.txt" . 3))))))
      (delete-directory root t))))

(ert-deftest perf2-ediff-intersect-3way-and-ancestor ()
  "Verify 3-way comparison vs merge-with-ancestor and empty dir3 parity."
  (let* ((root (make-temp-file "perf2-ediff3-" t))
         (d1 (expand-file-name "d1" root))
         (d2 (expand-file-name "d2" root))
         (d3 (expand-file-name "d3" root))
         (d-empty (expand-file-name "empty" root)))
    (unwind-protect
        (progn
          (dolist (d (list d1 d2 d3 d-empty)) (make-directory d t))
          (dolist (f '("all" "d12" "d13" "o1")) (perf2-test--touch d1 f))
          (dolist (f '("all" "d12" "d23" "o2")) (perf2-test--touch d2 f))
          (dolist (f '("all" "d13" "d23" "o3")) (perf2-test--touch d3 f))
          (let* ((res (ediff-intersect-directories 'ediff-directories3 nil d1 d2 d3))
                 (common (cdr (car res)))
                 (diff (cdr (cdr res))))
            (should (equal (mapcar (lambda (e) (file-name-nondirectory (car (nth 2 e)))) common)
                           '("all")))
            (should (equal diff '(("d12" . 6) ("d13" . 10) ("d23" . 15)
                                  ("o1" . 2) ("o2" . 3) ("o3" . 5)))))
          (let* ((res (ediff-intersect-directories
                       'ediff-merge-directories-with-ancestor nil d1 d2 d3))
                 (common (cdr (car res)))
                 (diff (cdr (cdr res))))
            (should (equal (mapcar (lambda (e) (file-name-nondirectory (car (nth 2 e)))) common)
                           '("all" "d12")))
            (should (equal diff '(("d13" . 10) ("d23" . 15)
                                  ("o1" . 2) ("o2" . 3) ("o3" . 5)))))
          ;; Empty dir3: lis3 is nil, so 3-way falls back to 2-way common (d1 & d2).
          (let* ((res (ediff-intersect-directories 'ediff-directories3 nil d1 d2 d-empty))
                 (common (cdr (car res)))
                 (diff (cdr (cdr res))))
            (should (equal (mapcar (lambda (e) (file-name-nondirectory (car (nth 2 e)))) common)
                           '("all" "d12")))
            (should (equal diff '(("d13" . 2) ("d23" . 3) ("o1" . 2) ("o2" . 3))))))
      (delete-directory root t))))

(when (locate-library "romacs-agent-log-blocks")
  (require 'romacs-agent-log-core)
  (require 'romacs-agent-log-blocks)
  (require 'romacs-agent-log-links)
  (require 'org-table-display)
  (require 'gnosis)
  (require 'gnosis-study)
  (require 'gnosis-review)
  (require 'gnosis-dashboard-tags)
  (require 'gnosis-anki))

(defun perf2-test--live-oracle (chunks limit)
  "Reference implementation of `romacs-agent-log--live' tail state over CHUNKS."
  (let ((streamed "") (count 0) (out nil))
    (dolist (text chunks (nreverse out))
      (setq streamed (concat streamed text)
            streamed (substring streamed (max 0 (- (length streamed) 65536)))
            count (+ count (cl-count ?\n text)))
      (let* ((total (+ count (if (string-suffix-p "\n" streamed) 0 1)))
             (lines (split-string streamed "\n"))
             (shown (last (if (string-suffix-p "\n" streamed) (butlast lines) lines) limit)))
        (push (list total count shown) out)))))

(ert-deftest perf2-agent-log-live-streaming-parity ()
  "Verify rolling-tail live output matches reference semantics across all edge cases."
  (skip-unless (locate-library "romacs-agent-log-blocks"))
  (dolist (limit '(0 1 2 5))
    (let* ((chunks '("" "\n" "" "alpha" "\nbeta\r\ngamma" "" "\n" "delta\neps\nzeta\neta\ntheta\niota\n" "tail"))
           (expected (perf2-test--live-oracle chunks limit))
           (block (romacs-agent-log-call--make :id "c1"))
           (romacs-agent-log-output-lines limit)
           (count 0))
      (cl-loop for text in chunks
               for exp in expected
               do (let* ((st (romacs-agent-log--live-state block limit))
                         (n (romacs-agent-log--live-push st text)))
                    (setq count (+ count n))
                    (let ((total (+ count (if (aref st 4) 0 1)))
                          (shown (romacs-agent-log--live-shown st limit)))
                      (should (equal (list total count shown) exp)))))))
  ;; Mid-stream increase of output-lines retains earlier lines (min cap 64) + >64K clip.
  (let* ((block (romacs-agent-log-call--make :id "c2"))
         (st (romacs-agent-log--live-state block 2)))
    (romacs-agent-log--live-push st "l1\nl2\nl3\n")
    (should (equal (romacs-agent-log--live-shown st 2) '("l2" "l3")))
    (setq st (romacs-agent-log--live-state block 5))
    (romacs-agent-log--live-push st "l4\nl5\n")
    (should (equal (romacs-agent-log--live-shown st 5) '("l1" "l2" "l3" "l4" "l5")))
    (romacs-agent-log--live-push st (make-string 70000 ?x))
    (should (= (length (aref st 3)) 65536))
    (should-not (aref st 4)))
  ;; Total 64K cap across multiple huge lines (5 x 60,000-char lines <= 65,536 chars).
  (let* ((chunks (cl-loop for k below 5 collect (concat (make-string 60000 (+ ?a k)) "\n")))
         (expected (car (last (perf2-test--live-oracle chunks 5))))
         (block (romacs-agent-log-call--make :id "c3"))
         (st (romacs-agent-log--live-state block 5))
         (count 0))
    (dolist (c chunks) (setq count (+ count (romacs-agent-log--live-push st c))))
    (let* ((shown (romacs-agent-log--live-shown st 5))
           (total-chars (apply #'+ (mapcar #'length shown))))
      (should (<= total-chars 65536))
      (should (equal (list (+ count (if (aref st 4) 0 1)) count shown) expected)))))

(ert-deftest perf2-agent-log-links-binary-search-and-span ()
  "Verify O(log P) piece lookup and O(E+L) span collection order and dedup."
  (skip-unless (locate-library "romacs-agent-log-links"))
  (let ((pieces (vector '(0 5 10 15) '(5 5 15 17) '(5 10 17 22) '(15 20 30 35))))
    (should (eql (romacs-agent-log-links--buf-to-clean 10 pieces) 0))
    (should (eql (romacs-agent-log-links--buf-to-clean 14 pieces) 4))
    (should (eql (romacs-agent-log-links--buf-to-clean 25 pieces) nil))
    (should (eql (romacs-agent-log-links--buf-to-clean 17 pieces) 5))
    (should (eql (romacs-agent-log-links--buf-to-clean 34 pieces) 19))
    (should (eql (romacs-agent-log-links--buf-to-clean 35 pieces) nil))
    (should (eql (romacs-agent-log-links--clean-to-buf 0 pieces nil) 10))
    (should (eql (romacs-agent-log-links--clean-to-buf 5 pieces nil) 17))
    (should (eql (romacs-agent-log-links--clean-to-buf 5 pieces t) 15))
    (should (eql (romacs-agent-log-links--clean-to-buf 10 pieces t) 22))
    ;; Gap offset falls back to final piece's buf-end.
    (should (eql (romacs-agent-log-links--clean-to-buf 12 pieces nil) 35))
    (should (eql (romacs-agent-log-links--clean-to-buf 20 pieces t) 35)))
  ;; Empty piece at offset 0 (alone and followed by a non-empty piece).
  (let ((empty-only (vector '(0 0 10 12)))
        (empty-first (vector '(0 0 10 12) '(0 5 12 17))))
    (should (eql (romacs-agent-log-links--clean-to-buf 0 empty-only nil) 12))
    (should (eql (romacs-agent-log-links--clean-to-buf 0 empty-only t) 12))
    (should (eql (romacs-agent-log-links--clean-to-buf 0 empty-first nil) 12))
    (should (eql (romacs-agent-log-links--clean-to-buf 0 empty-first t) 17)))
  (with-temp-buffer
    (dotimes (i 25)
      (let ((beg (point)))
        (insert (format "See [link-%d](https://example.test/%d) and [dup](https://example.test/dup)\n" i i))
        (put-text-property beg (1+ beg) 'romacs-agent-log-entry 'text)))
    (let ((links (romacs-agent-log-links--collect-span (point-min) (point-max))))
      (should (= (length links) 26))
      (should (equal (car links) '("link-0" . "https://example.test/0")))
      (should (equal (cadr links) '("dup" . "https://example.test/dup")))
      (should (equal (car (last links)) '("link-24" . "https://example.test/24"))))))

(defun perf2-test--distribute-open-oracle (natural typical open rem)
  "Original step-by-step reference implementation of `--distribute-open'."
  (let* ((widths (make-vector (length natural) 0))
         (weights (mapcar (lambda (i) (max 1 (/ (+ (* 2 (nth i natural)) (nth i typical)) 3))) open))
         (total-w (apply #'+ weights))
         (used 0))
    (cl-mapc (lambda (i w)
               (let* ((minw (min (nth i natural) romacs-org-table-min-column-width))
                      (alloc (min (nth i natural) (max minw (/ (* rem w) total-w)))))
                 (aset widths i alloc)
                 (setq used (+ used alloc))))
             open weights)
    (let ((extra (- rem used)))
      (while (> extra 0)
        (let ((target (cl-find-if
                       (lambda (i) (< (aref widths i) (nth i natural)))
                       (sort (copy-sequence open)
                             (lambda (a b) (> (- (nth a natural) (aref widths a))
                                              (- (nth b natural) (aref widths b))))))))
          (if (not target)
              (setq extra 0)
            (aset widths target (1+ (aref widths target)))
            (setq extra (1- extra))))))
    widths))

(ert-deftest perf2-org-table-distribute-open-parity ()
  "Verify water-filling `--distribute-open' matches reference on all tie patterns."
  (skip-unless (locate-library "org-table-display"))
  (dolist (case '(((20 22 20) (10 10 10) (0 1 2) 40)
                  ((30 15 30 12 25) (10 10 20 8 15) (0 1 2 3 4) 70)
                  ((12 12 12) (12 12 12) (0 1 2) 50)
                  ((50 40 30 20 10) (10 10 10 10 10) (0 2 4) 60)))
    (pcase-let ((`(,nat ,typ ,open ,base-rem) case))
      (dotimes (delta 18)
        (let ((rem (+ base-rem delta))
              (got (make-vector (length nat) 0)))
          (romacs-org-table--distribute-open got nat typ open rem)
          (should (equal got (perf2-test--distribute-open-oracle nat typ open rem))))))))

(defun perf2-test--break-token-oracle (token width)
  "Reference O(L^2) implementation of `--break-token'."
  (if (<= (romacs-org-table--display-width token) width)
      (list token)
    (let ((chunks nil) (i 0) (len (length token)))
      (while (< i len)
        (let ((end (1+ i)))
          (while (and (< end len)
                      (<= (romacs-org-table--display-width (substring token i (1+ end))) width))
            (setq end (1+ end)))
          (push (substring token i end) chunks)
          (setq i end)))
      (nreverse chunks))))

(ert-deftest perf2-org-table-break-token-and-layout-parity ()
  "Verify `--break-token', `--column-stats', arrows, and `render-row' parity."
  (skip-unless (locate-library "org-table-display"))
  (let ((cases (list
                "https://example.org/a/very/long/path/with/segments?x=1&y=2"
                "alpha→beta←gamma↔delta⇒epsilon"
                "漢字テストabc漢字"
                "e\u0301x\u0301y\u0301z\u0301"
                "❤️❤️❤️❤️"
                "👍🏽👍🏽👍🏽"
                "ab👨‍👩‍👧cd"
                (propertize "abcdefghijkl" 'face 'bold)
                (concat "ab" (propertize "XY" 'display "123456") "cd")
                (concat "ab" (propertize "hidden" 'invisible t) "cd")
                "a\tb\tc")))
    (dolist (tok cases)
      (dolist (w '(1 2 3 4 8 12))
        (should (equal (romacs-org-table--break-token tok w)
                       (perf2-test--break-token-oracle tok w))))))
  (should (equal (substring-no-properties (romacs-org-table--prettify-arrows "a -> b <-> c => d <- e"))
                 "a → b ↔ c ⇒ d ← e"))
  (should (equal (romacs-org-table--prettify-arrows "plain text") "plain text"))
  (let* ((rows '(("a" "bb" "ccc") hline ("dddd" "e")))
         (stats (romacs-org-table--column-stats rows 3)))
    (should (equal stats '((4 2 3) . (4 2 3)))))
  (let ((rendered (romacs-org-table-render-row
                   '("one two three four" "short" "a b c") '(5 5 5) 'header-ruled "  " t)))
    (should (= (length (split-string rendered "\n")) 4))))

(ert-deftest perf2-gnosis-study-review-tags-and-anki-parity ()
  "Verify batched Gnosis study refresh, review summaries, tag delete, and Anki chunk."
  (skip-unless (locate-library "gnosis-study"))
  (let* ((tmp (make-temp-file "perf2-gnosis-" t))
         (gnosis-dir tmp)
         (gnosis-db nil)
         (today (gnosis--today-int)))
    (unwind-protect
        (let ((db (gnosis--ensure-db)))
          ;; Seed topic node and 4 themata covering due, new, not-due, suspended + flags + evidence.
          (gnosis--insert-into 'nodes '(["topic-1" "t.org" "Topic One" "1" nil nil nil]))
          (let ((items '((:type "basic" :keimenon "Q1" :hypothesis ("") :answer ("A1") :parathema "" :guid "g1" :tags ("needs_work" "flag_blue" "flag_red"))
                         (:type "basic" :keimenon "Q2" :hypothesis ("") :answer ("A2") :parathema "" :guid "g2" :tags ("flag_green"))
                         (:type "basic" :keimenon "Q3" :hypothesis ("") :answer ("A3") :parathema "" :guid "g3" :tags ("t1" "t2"))
                         (:type "basic" :keimenon "Q4" :hypothesis ("") :answer ("A4") :parathema "" :guid "g4" :tags ("t2")))))
            (gnosis-anki--bulk-insert-chunk db items '(101 102 103 104) today "imported" nil))
          (dolist (id '(101 102 103 104))
            (gnosis-sqlite-execute db "INSERT INTO thema_links VALUES (?, ?)" (list id "topic-1")))
          ;; 101: due (reps=2, due=today), 102: new (reps=0), 103: not-due (reps=1, due=today+5), 104: suspended
          (gnosis-sqlite-execute db "UPDATE scheduler_state SET reps = 2, due_day = ? WHERE thema_id = 101" (list today))
          (gnosis-sqlite-execute db "UPDATE scheduler_state SET reps = 1, due_day = ? WHERE thema_id = 103" (list (+ today 5)))
          (gnosis-sqlite-execute db "UPDATE scheduler_state SET suspended = 1 WHERE thema_id = 104")
          (gnosis-sqlite-execute db "INSERT INTO review_events VALUES ('e1', 101, 1, 1000, ?, 1, 2, NULL, NULL, 1.0, 5.0, 1.0, 1, ?, 0, 1, 0, 1, 1)" (list today today))
          (gnosis-sqlite-execute db "INSERT INTO review_events VALUES ('e2', 101, 1, 2000, ?, 3, 3, NULL, NULL, 2.0, 5.0, 2.0, 2, ?, 1, 2, 1, 1, 0)" (list today today))
          ;; 1. gnosis-study-refresh parity (including flag precedence red > blue)
          (with-temp-buffer
            (gnosis-study-mode)
            (setq gnosis-study--topic "topic-1")
            (gnosis-study-refresh)
            (should (= (length tabulated-list-entries) 4))
            (let ((e101 (cadr (assq 101 tabulated-list-entries)))
                  (e102 (cadr (assq 102 tabulated-list-entries)))
                  (e103 (cadr (assq 103 tabulated-list-entries)))
                  (e104 (cadr (assq 104 tabulated-list-entries))))
              (should (equal (aref e101 0) "Q1"))
              (should (equal (substring-no-properties (aref e101 1)) "needs_work Red"))
              (should (equal (aref e101 2) "Due"))
              (should (equal (aref e101 3) "1 / 2"))
              (should (equal (substring-no-properties (aref e102 1)) "Green"))
              (should (equal (aref e102 2) "New"))
              (should (equal (aref e103 2) "Not due"))
              (should (equal (aref e104 2) "Suspended"))))
          ;; 2. gnosis-review-summary, policy-summary, and scheduled-selection
          (let* ((st (gnosis-review-state-create
                      :mode 'practice :initial 4 :selected '(101 102 103 999)
                      :skipped '(103 103)
                      :policy '(:successes-required 1 :successes-after-failure 1
                                :max-attempts-per-thema 2 :consecutive t)
                      :outcomes '((101 . t) (102 . nil) (102 . nil) (101 . nil))))
                 (sum (gnosis-review-summary st))
                 (pol (gnosis-review-policy-summary st)))
            (should (equal sum '(:selected 4 :unique 2 :attempts 4
                                 :first-success 0 :first-failure 2
                                 :retry-success 1 :retry-failure 1
                                 :needs-work 1 :excluded 1 :unattempted 2)))
            (should (equal pol '(:target-reached 1 :attempt-limit 1 :unfinished 0 :excluded 2))))
          ;; Also test missing scheduler_state row -> 'ineligible
          (gnosis-sqlite-execute db "DELETE FROM scheduler_state WHERE thema_id = 102")
          (should (equal (gnosis-review--scheduled-selection '(101 102 103 104 999))
                         '((101 . due) (102 . ineligible) (103 . not-due)
                           (104 . suspended) (999 . deleted))))
          ;; 3. gnosis-dashboard-delete-tag bulk deletion
          (save-window-excursion
            (gnosis-dashboard-output-tags)
            (with-current-buffer (gnosis-dashboard--buffer)
              (setq gnosis-dashboard--selected-ids '("t1" "t2"))
              (cl-letf (((symbol-function 'y-or-n-p) (lambda (&rest _) t)))
                (gnosis-dashboard-delete-tag))
              (should-not (member "t1" gnosis-dashboard-tags-current))
              (should-not (member "t2" gnosis-dashboard-tags-current))
              (should (member "imported" gnosis-dashboard-tags-current))
              (should-not (assoc "t1" tabulated-list-entries))
              (should-not (assoc "t2" tabulated-list-entries))
              (should (= (length (gnosis-sqlite-select db "SELECT tag FROM thema_tag WHERE tag IN ('t1', 't2')")) 0)))))
      (when gnosis-db (ignore-errors (sqlite-close gnosis-db)))
      (delete-directory tmp t))))

(provide 'perf2-agent-ui-gnosis-ediff-tests)
;;; perf2-agent-ui-gnosis-ediff-tests.el ends here
