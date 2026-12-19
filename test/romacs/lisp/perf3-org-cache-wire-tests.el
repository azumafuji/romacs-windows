;;; perf3-org-cache-wire-tests.el --- ERT tests for Campaign #perf-3 Wave 2 cache wiring  -*- lexical-binding: t; -*-

;;; Commentary:
;; Verifies native `romacs--org-tree-*' wiring in `org-element.el' and
;; `org-element-cache-fast.el' against fresh uncached parses, AVL invariants,
;; Phase 2 interruption/resume, `org-element-cache-map', narrowing, and
;; indirect buffers.  Runs cleanly on both Romacs and pinned GNU Emacs.

;;; Code:

(require 'ert)
(require 'avl-tree)
(require 'org)
(require 'org-element)

(defun perf3-wire--avl-height-and-check (node)
  "Check AVL balance factor invariant on NODE and return subtree height."
  (if (null node)
      0
    (let* ((lh (perf3-wire--avl-height-and-check (avl-tree--node-left node)))
           (rh (perf3-wire--avl-height-and-check (avl-tree--node-right node)))
           (bal (avl-tree--node-balance node)))
      (should (= bal (- rh lh)))
      (should (<= -1 bal 1))
      (1+ (max lh rh)))))

(defun perf3-wire--assert-tree-valid (tree expected-size)
  "Assert AVL TREE has valid balances, strict key order, and EXPECTED-SIZE."
  (let* ((root (avl-tree--node-left (avl-tree--dummyroot tree)))
         (items (avl-tree-flatten tree)))
    (perf3-wire--avl-height-and-check root)
    (should (= (length items) expected-size))
    (let ((prev nil))
      (dolist (el items)
        (when prev
          (should (org-element--cache-key-less-p
                   (org-element--cache-key prev)
                   (org-element--cache-key el))))
        (setq prev el)))))

(defun perf3-wire--element-sig (el)
  "Return comparable signature tuple for Org element EL."
  (when el
    (list (org-element-type el)
          (org-element-begin el)
          (org-element-end el)
          (org-element-contents-begin el)
          (org-element-contents-end el)
          (org-element-property :structure el))))

(defun perf3-wire--assert-all-lines-match-uncached ()
  "Verify cached `org-element-at-point' matches uncached parse at every line."
  (save-excursion
    (org-with-wide-buffer
     (goto-char (point-min))
     (while (not (eobp))
       (let* ((pos (point))
              (cached (perf3-wire--element-sig (org-element-at-point pos)))
              (fresh (perf3-wire--element-sig
                      (org-element-with-disabled-cache
                        (org-element-at-point pos)))))
         (should (equal cached fresh)))
       (forward-line 1)))))

(defconst perf3-wire--sample-doc
  "#+TITLE: Fuzz Test
# Leading comment 1
# Leading comment 2

Intro paragraph before first heading.

* Heading One
:PROPERTIES:
:ID: h1
:END:
Paragraph under heading one.

- item alpha
- item beta
  - subitem beta-1

  Paragraph after list.

** Heading One-A
| col1 | col2 |
|------+------|
| v1   | v2   |

#+begin_src org
,* Escaped headline inside src block
Not a real headline.
#+end_src

* Heading Two
:DRAWER:
Inside drawer text.
:END:

#+begin_quote
Quoted paragraph text.
#+end_quote

** Heading Two-A
Final paragraph line 1.
Final paragraph line 2.
"
  "Org sample with headings, lists, tables, drawers, src and quote blocks.")

(defun perf3-wire--lcg-next (state)
  "Advance deterministic LCG STATE and return new integer."
  (logand (+ (* state 1103515245) 12345) #x3fffffff))

(defun perf3-wire--apply-fuzz-edit (step state)
  "Apply deterministic edit STEP using RNG STATE in current Org buffer."
  (let* ((lines (max 1 (count-lines (point-min) (point-max))))
         (line (1+ (mod state lines)))
         (op (mod step 7)))
    (goto-char (point-min))
    (forward-line (1- line))
    (pcase op
      (0 (end-of-line) (insert (format " w%d" step)))
      (1 (when (> (- (line-end-position) (line-beginning-position)) 4)
           (forward-char 2) (delete-char 2)))
      (2 (end-of-line) (insert (format "\n** Fuzz Heading %d\nBody %d.\n" step step)))
      (3 (end-of-line) (insert (format "\n- list item %d\n  - sub %d\n" step step)))
      (4 (end-of-line) (insert "\n| a | b |\n| c | d |\n"))
      (5 (end-of-line) (insert "\n"))
      (6 (when (and (looking-at-p "^[ \t]*$") (not (eobp)))
           (delete-region (line-beginning-position)
                          (min (point-max) (1+ (line-end-position)))))))))

(ert-deftest perf3-wire-100-edit-fuzz-and-avl-invariants ()
  "100 deterministic mixed edits preserve exact uncached parity and AVL invariants."
  (with-temp-buffer
    (insert perf3-wire--sample-doc)
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    (let ((state 424242))
      (dotimes (step 100)
        (setq state (perf3-wire--lcg-next state))
        (perf3-wire--apply-fuzz-edit step state)
        (when (zerop (mod step 10))
          (org-element-at-point (point-max))
          (perf3-wire--assert-tree-valid org-element--cache org-element--cache-size)
          (perf3-wire--assert-tree-valid org-element--headline-cache
                                         org-element--headline-cache-size))))
    (org-element-at-point (point-max))
    (perf3-wire--assert-tree-valid org-element--cache org-element--cache-size)
    (perf3-wire--assert-tree-valid org-element--headline-cache
                                   org-element--headline-cache-size)
    (perf3-wire--assert-all-lines-match-uncached)))

(ert-deftest perf3-wire-phase1-reparent-and-phase2-obsolete ()
  "Blank-line removal reparents list paragraph and quote block removes obsolete nodes."
  (with-temp-buffer
    (insert "- item\n\n\n  Para1\n\n  Para2\n\n#+ begin_quote\nInside quote\n#+end_quote\n\nTail.\n")
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    ;; Remove one blank line between item and Para1 -> triggers Phase 1 reparenting.
    (goto-char (point-min))
    (search-forward "- item\n\n")
    (delete-char 1)
    (org-element-at-point (point-max))
    (perf3-wire--assert-all-lines-match-uncached)
    ;; Remove space in `#+ begin_quote' -> triggers Phase 2 obsolete element removal.
    (goto-char (point-min))
    (search-forward "#+ ")
    (delete-char -1)
    (org-element-at-point (point-max))
    (perf3-wire--assert-tree-valid org-element--cache org-element--cache-size)
    (perf3-wire--assert-all-lines-match-uncached)))

(ert-deftest perf3-wire-phase2-rejects-org-data-parent-for-paragraph ()
  "Warn and rebuild when a sync would attach a paragraph to the root."
  (with-temp-buffer
    (insert "First.\n\nSecond.\n")
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    (goto-char (point-min))
    (forward-line 2)
    (let* ((paragraph (org-element-at-point))
           (root (org-element-lineage paragraph '(org-data)))
           (key (org-element--cache-key paragraph))
           (org--warnings nil))
      (org-element-put-property paragraph :parent nil)
      (setq org-element--cache-sync-requests
            (list (vector key (point-max) (point-max) 0 root 2)))
      (org-element--cache-sync (current-buffer) (point-max))
      (should (string-match-p "Added org-data parent to non-headline element"
                              (car org--warnings)))
      (should (zerop org-element--cache-size))
      (should-not org-element--cache-sync-requests)
      (should (org-element-type-p (org-element-parent (org-element-at-point))
                                  'section)))))

(ert-deftest perf3-wire-phase2-threshold-and-budget-resume ()
  "Threshold and budget interruptions resume without skipping or double-shifting."
  (with-temp-buffer
    (dotimes (i 40)
      (insert (format "* Heading %02d\nParagraph %02d body text.\n\n" i i)))
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    ;; Edit near top so all 40 headings need shifting.
    (goto-char (point-min))
    (search-forward "Paragraph 00")
    (insert " INSERTED-TEXT")
    ;; Sync incrementally in 4 threshold steps, verifying partial sync + resume.
    (let ((quarter (/ (point-max) 4)))
      (org-element--cache-sync (current-buffer) quarter)
      (should org-element--cache-sync-requests)
      (org-element--cache-sync (current-buffer) (* 2 quarter))
      (should org-element--cache-sync-requests)
      (org-element--cache-sync (current-buffer) (* 3 quarter))
      (org-element--cache-sync (current-buffer) (point-max))
      (should-not org-element--cache-sync-requests))
    (perf3-wire--assert-all-lines-match-uncached)
    ;; Test budget interruption with tiny batch size & pre-expired duration.
    (goto-char (point-min))
    (search-forward "Paragraph 00")
    (insert " MORE")
    (let ((org-element-cache-sync-duration -1))
      (org-element--cache-sync (current-buffer))
      (should org-element--cache-sync-requests))
    (let ((org-element--cache-shift-batch-size 5)
          (org-element-cache-sync-duration 10.0))
      (org-element--cache-sync (current-buffer))
      (should-not org-element--cache-sync-requests))
    (perf3-wire--assert-all-lines-match-uncached)))

(ert-deftest perf3-wire-shift-range-rejects-nonpositive-max-nodes ()
  "Native `romacs--org-tree-shift-range' rejects MAX-NODES <= 0 cleanly."
  (when (fboundp 'romacs--org-tree-shift-range)
    (with-temp-buffer
      (insert "* H1\nBody.\n")
      (org-mode)
      (org-element-at-point (point-max))
      (should-error
       (romacs--org-tree-shift-range
        org-element--cache 1 nil nil 1 nil 0 nil org-element-greater-elements 0)
       :type 'args-out-of-range)
      (should-error
       (romacs--org-tree-shift-range
        org-element--cache 1 nil nil 1 nil 0 nil org-element-greater-elements -5)
       :type 'args-out-of-range))))

(defun perf3-wire--map-titles (&rest args)
  "Map `org-element-cache-map' collecting (type begin raw-value) with ARGS."
  (apply #'org-element-cache-map
         (lambda (el)
           (list (org-element-type el)
                 (org-element-begin el)
                 (org-element-property :raw-value el)))
         args))

(ert-deftest perf3-wire-cache-map-options-and-warm-parity ()
  "Verify `org-element-cache-map' options match across cold, warm, and post-edit."
  (with-temp-buffer
    (insert perf3-wire--sample-doc)
    (org-mode)
    ;; Cold headline map (must ignore fake `*` inside src block).
    (let* ((cold-hl (perf3-wire--map-titles :granularity 'headline))
           (warm-hl (perf3-wire--map-titles :granularity 'headline))
           (titles (mapcar #'caddr cold-hl)))
      (should (equal cold-hl warm-hl))
      (should (equal titles '("Heading One" "Heading One-A" "Heading Two" "Heading Two-A"))))
    ;; Test :from-pos, :to-pos, :after-element, :limit-count, :next-re, :fail-re.
    (let* ((all-hl (org-element-cache-map #'identity :granularity 'headline))
           (h1 (nth 0 all-hl))
           (h2 (nth 1 all-hl))
           (h3 (nth 2 all-hl)))
      (should (equal (perf3-wire--map-titles :granularity 'headline :limit-count 2)
                     (list (list 'headline (org-element-begin h1) "Heading One")
                           (list 'headline (org-element-begin h2) "Heading One-A"))))
      (let* ((sec (car (org-element-cache-map #'identity :granularity 'element
                                              :restrict-elements '(section)
                                              :from-pos (org-element-contents-begin h1)
                                              :limit-count 1)))
             (after-sec (org-element-cache-map #'org-element-type
                                               :granularity 'element
                                               :from-pos (org-element-begin sec)
                                               :after-element sec
                                               :limit-count 1)))
        (should (eq (org-element-type sec) 'section))
        (should (equal after-sec '(property-drawer))))
      (should (equal (mapcar #'caddr
                             (perf3-wire--map-titles :granularity 'headline
                                                     :from-pos (+ (org-element-begin h2) 5)
                                                     :to-pos (org-element-begin h3)))
                     '("Heading One-A")))
      (should (equal (mapcar #'caddr
                             (perf3-wire--map-titles :granularity 'headline
                                                     :next-re "Two" :fail-re "Two"))
                     '("Heading Two" "Heading Two-A"))))
    ;; Element granularity cold -> warm -> after edit -> after refresh.
    (let ((cold-el (perf3-wire--map-titles :granularity 'element))
          (warm-el (perf3-wire--map-titles :granularity 'element)))
      (should (equal cold-el warm-el))
      (goto-char (point-min))
      (search-forward "Heading One-A")
      (insert " Edited")
      (let ((post-edit (perf3-wire--map-titles :granularity 'headline)))
        (should (equal (mapcar #'caddr post-edit)
                       '("Heading One" "Heading One-A Edited" "Heading Two" "Heading Two-A"))))
      (org-element-cache-refresh (point-min))
      (should (equal (mapcar #'caddr (perf3-wire--map-titles :granularity 'headline))
                     '("Heading One" "Heading One-A Edited" "Heading Two" "Heading Two-A"))))))

(ert-deftest perf3-wire-cache-map-skip-and-modify-bailout ()
  "Verify `org-element-cache-map' handles point skipping and in-callback buffer edits."
  (with-temp-buffer
    (insert "* A\nBody A.\n** A1\nBody A1.\n* B\nBody B.\n* C\nBody C.\n")
    (org-mode)
    ;; Warm cache first so we specifically exercise fast-run skip and bailout paths.
    (org-element-cache-map #'identity :granularity 'headline)
    ;; Point jump inside callback skips subtree A1.
    (let ((seen (org-element-cache-map
                 (lambda (el)
                   (when (equal (org-element-property :raw-value el) "A")
                     (goto-char (org-element-end el)))
                   (org-element-property :raw-value el))
                 :granularity 'headline)))
      (should (equal seen '("A" "B" "C"))))
    ;; Re-warm and test buffer modification inside callback (bailout to general path).
    (org-element-cache-map #'identity :granularity 'headline)
    (let ((seen (org-element-cache-map
                 (lambda (el)
                   (when (equal (org-element-property :raw-value el) "B")
                     (save-excursion
                       (goto-char (org-element-end el))
                       (insert "* B-inserted\nBody.\n")))
                   (org-element-property :raw-value el))
                 :granularity 'headline)))
      (should (equal seen '("A" "A1" "B" "B-inserted" "C"))))
    (perf3-wire--assert-all-lines-match-uncached)))

(ert-deftest perf3-wire-narrowing-indirect-and-fragile-keys ()
  "Verify narrowing, indirect buffers, and fragile/robust cache keys."
  (let ((base (generate-new-buffer " *perf3-base*"))
        ind)
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert perf3-wire--sample-doc)
            (org-mode)
            (org-element-cache-map #'identity :granularity 'element)
            ;; Test fragile vs robust cache keys on robust parent edit.
            (goto-char (point-min))
            (search-forward "* Heading One")
            (let ((h1-pos (line-beginning-position)))
              (org-element-cache-store-key h1-pos 'frag 'v-frag nil)
              (org-element-cache-store-key h1-pos 'rob 'v-rob t)
              (should (eq (org-element-cache-get-key h1-pos 'frag) 'v-frag))
              (should (eq (org-element-cache-get-key h1-pos 'rob) 'v-rob))
              (search-forward "Paragraph under heading one.")
              (insert " extra")
              (should (eq (org-element-cache-get-key h1-pos 'frag 'missing) 'missing))
              (should (eq (org-element-cache-get-key h1-pos 'rob) 'v-rob)))
            ;; Test narrowed element cache-map starting mid-paragraph (matches GNU: (section))
            ;; and starting at headline boundary (includes headline, section, paragraph).
            (goto-char (point-min))
            (search-forward "Final paragraph line 1.")
            (let ((p-mid (- (point) 5))
                  (p-end (point-max)))
              (save-restriction
                (narrow-to-region p-mid p-end)
                (should (equal (org-element-cache-map #'org-element-type
                                                      :granularity 'element :narrow t)
                               '(section)))))
            (goto-char (point-min))
            (search-forward "** Heading Two-A")
            (let ((h2a-beg (line-beginning-position)))
              (save-restriction
                (narrow-to-region h2a-beg (point-max))
                (should (equal (org-element-cache-map #'org-element-type
                                                      :granularity 'element :narrow t)
                               '(headline section paragraph)))))
            (setq ind (clone-indirect-buffer " *perf3-ind*" nil)))
          ;; Edit in indirect buffer, verify base & indirect both stay consistent.
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "* Heading Two")
            (let ((h2-beg (line-beginning-position)))
              (save-restriction
                (narrow-to-region h2-beg (point-max))
                (should (equal (mapcar #'caddr
                                       (perf3-wire--map-titles :granularity 'headline :narrow t))
                               '("Heading Two" "Heading Two-A")))
                (goto-char (point-min))
                (end-of-line)
                (insert " IndirectEdit")
                (should (equal (mapcar #'caddr
                                       (perf3-wire--map-titles :granularity 'headline :narrow t))
                               '("Heading Two IndirectEdit" "Heading Two-A"))))))
          (with-current-buffer base
            (perf3-wire--assert-all-lines-match-uncached)))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(ert-deftest perf3-wire-cache-map-reset-refresh-in-callback ()
  "Reset or refresh inside a map callback must not leave a false gapless mark."
  (when (fboundp 'romacs--org-tree-enter)
    (should org-element--native-tree-p))
  (dolist (action '(reset refresh))
    (with-temp-buffer
      (insert "* H1\nPara 1.\n* H2\nPara 2.\n* H3\nPara 3.\n")
      (org-mode)
      (let* ((expected-el (org-element-cache-map #'org-element-type :granularity 'element))
             (expected-hl (org-map-entries (lambda () (org-get-heading t t t t))))
             (fired nil))
        (org-element-cache-reset)
        (org-element-cache-map
         (lambda (el)
           (when (and (not fired)
                      (eq (org-element-type el) 'headline)
                      (equal (org-element-property :raw-value el) "H3"))
             (setq fired t)
             (if (eq action 'reset)
                 (org-element-cache-reset)
               (org-element-cache-refresh (point-min))))
           (org-element-type el))
         :granularity 'element)
        (should (equal (org-element-cache-map #'org-element-type :granularity 'element)
                       expected-el))
        (should (equal (org-map-entries (lambda () (org-get-heading t t t t)))
                       expected-hl))
        ;; Also verify reset/refresh inside a warm headline fast-run callback.
        (let ((fired-hl nil)
              (seen-hl nil))
          (setq seen-hl
                (org-element-cache-map
                 (lambda (el)
                   (when (and (not fired-hl)
                              (equal (org-element-property :raw-value el) "H1"))
                     (setq fired-hl t)
                     (if (eq action 'reset)
                         (org-element-cache-reset)
                       (org-element-cache-refresh (org-element-begin el))))
                   (org-element-property :raw-value el))
                 :granularity 'headline))
          (should (equal seen-hl expected-hl))
          (should (equal (org-map-entries (lambda () (org-get-heading t t t t)))
                         expected-hl)))))))

(ert-deftest perf3-wire-cache-map-from-pos-inside-body ()
  "`:from-pos' inside a body skips the enclosing element unless restricted."
  (with-temp-buffer
    (insert "* H1\n** H1.1\n| a | b |\n| c | d |\n*** H1.1.1\nBody.\n* H2\n- item 1\n  para in item\n- item 2\n")
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    (let (table-pos para-pos)
      (goto-char (point-min))
      (search-forward "| c |")
      (setq table-pos (point))
      (search-forward "para in item")
      (setq para-pos (line-beginning-position))
      (should (equal (mapcar #'caddr (perf3-wire--map-titles :from-pos table-pos))
                     '("H1.1.1" "H2")))
      (should (equal (mapcar #'caddr
                             (perf3-wire--map-titles :granularity 'headline :from-pos table-pos))
                     '("H1.1.1" "H2")))
      (should (equal (mapcar #'caddr
                             (perf3-wire--map-titles :granularity 'headline
                                                     :restrict-elements '(headline)
                                                     :from-pos table-pos))
                     '("H1.1" "H1.1.1" "H2")))
      (let ((ge-types (org-element-cache-map #'org-element-type
                                             :granularity 'greater-element
                                             :from-pos para-pos)))
        (should (equal ge-types '(item)))))))

(ert-deftest perf3-wire-cache-map-edit-and-move-mid-element ()
  "Callback that edits buffer and moves mid-element skips that element like GNU."
  (dolist (target-case '(("Body 1.2 line" . ("H1" "H2.1" "H3"))
                         ("Body 1.1 line" . ("H1" "H1.2" "H2.1" "H3"))))
    (with-temp-buffer
      (insert "* H1\nBody 1.\n** H1.1\nBody 1.1 line.\n** H1.2\nBody 1.2 line.\n* H2.1\nBody 2.1.\n* H3\nBody 3.\n")
      (org-mode)
      (org-element-cache-map #'identity :granularity 'headline)
      (let ((seen (org-element-cache-map
                   (lambda (el)
                     (when (equal (org-element-property :raw-value el) "H1")
                       (save-excursion
                         (goto-char (org-element-begin el))
                         (end-of-line)
                         (insert " edited"))
                       (goto-char (point-min))
                       (search-forward (car target-case)))
                     (org-element-property :raw-value el))
                   :granularity 'headline)))
        (should (equal seen (cdr target-case)))))))

(ert-deftest perf3-wire-restricted-map-no-false-gapless ()
  "Restricted `org-element-cache-map' must not mark full granularity gapless."
  (with-temp-buffer
    (insert "#+begin_quote\nInside.\n#+end_quote\n\nOutside.\n")
    (org-mode)
    (should (null (org-element-cache-map #'org-element-type
                                         :granularity 'element
                                         :restrict-elements '(headline))))
    (should (equal (org-element-cache-map #'org-element-type :granularity 'element)
                   '(org-data section quote-block paragraph paragraph)))))

(ert-deftest perf3-wire-phase2-consecutive-obsolete-respects-deadline ()
  "Consecutive Phase 2 obsolete removals honor expired `time-limit' and resume."
  (with-temp-buffer
    (insert "P1\n\nP2\n\nP3\n\nP4\n\nP5\n")
    (org-mode)
    (org-element-cache-map #'identity :granularity 'element)
    (let* ((before-size org-element--cache-size)
           (bad-parent (org-element-create
                        'example-block
                        (list :begin 1 :post-affiliated 1 :end (1+ (point-max)))))
           (req (vector 1 (point-max) (point-max) 0 bad-parent 2))
           (org-element--cache-sync-requests (list req))
           (orig-tlp (symbol-function 'time-less-p)))
      (cl-letf (((symbol-function 'time-less-p)
                 (lambda (t1 t2)
                   (if (and (null t2) (< org-element--cache-size before-size))
                       t
                     (funcall orig-tlp t1 t2)))))
        (let ((completed nil))
          (catch 'org-element--cache-interrupt
            (catch 'org-element--cache-quit
              (if (fboundp 'org-element--cache-process-phase-2)
                  (org-element--cache-process-phase-2
                   req nil nil (time-add (current-time) 10))
                (org-element--cache-process-request
                 req nil nil (time-add (current-time) 10) nil nil)))
            (setq completed t))
          (should-not completed)
          (should (= org-element--cache-size (1- before-size)))))
      ;; Resume without expired deadline: drains the remaining 4 obsolete paragraphs.
      (catch 'org-element--cache-quit
        (if (fboundp 'org-element--cache-process-phase-2)
            (org-element--cache-process-phase-2 req nil nil nil)
          (org-element--cache-process-request req nil nil nil nil nil)))
      (should (= org-element--cache-size (- before-size 5))))))

(provide 'perf3-org-cache-wire-tests)
;;; perf3-org-cache-wire-tests.el ends here
