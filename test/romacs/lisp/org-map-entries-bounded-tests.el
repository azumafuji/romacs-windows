;;; org-map-entries-bounded-tests.el --- Bounded org-map-entries parity tests -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-element)
(require 'org-romacs-engine)

(defvar org-romacs-native-engine)

(defun org-map-entries-bounded--with-engine (engine-on text fn)
  "Run FN in a fresh Org buffer populated with TEXT and ENGINE-ON.
Return `(RESULT . BUFFER-STRING)' after widening."
  (let ((org-romacs-native-engine engine-on)
        (inhibit-message t))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (goto-char (point-min))
      (let ((res (funcall fn)))
        (widen)
        (cons res (buffer-string))))))

(defun org-map-entries-bounded--instrument-headlines (fn)
  "Run FN while counting `romacs-org--headlines' calls, total nodes, and max batch."
  (let ((calls 0) (nodes 0) (max-batch 0)
        (orig (symbol-function 'romacs-org--headlines)))
    (cl-letf (((symbol-function 'romacs-org--headlines)
               (lambda (&rest args)
                 (let ((res (apply orig args)))
                   (cl-incf calls)
                   (when (listp res)
                     (let ((len (length res)))
                       (cl-incf nodes len)
                       (setq max-batch (max max-batch len))))
                   res))))
      (let ((val (funcall fn)))
        (list :value val :calls calls :nodes nodes :max-batch max-batch)))))

(defun org-map-entries-bounded--sample-items (count)
  "Build an Org document with COUNT headings alternating levels 1 and 2."
  (with-temp-buffer
    (dotimes (i count)
      (insert (format "%s Item %d :t%d:\n"
                      (if (zerop (mod i 3)) "*" "**") i (mod i 5))))
    (buffer-string)))

(ert-deftest org-map-entries-bounded-mutating-linear-materialization ()
  "Mutating every heading materializes O(N) nodes and matches GNU."
  (dolist (n '(16 64 256))
    (let* ((text (with-temp-buffer
                   (dotimes (i n) (insert (format "* Left %d :tag:\n" i)))
                   (buffer-string)))
           (action (lambda ()
                     (org-map-entries
                      (lambda ()
                        (end-of-line)
                        (insert " x")
                        (org-get-heading t t t t)))))
           (native-stats nil)
           (native (org-map-entries-bounded--with-engine
                    t text
                    (lambda ()
                      (setq native-stats (org-map-entries-bounded--instrument-headlines action))
                      (plist-get native-stats :value))))
           (gnu (org-map-entries-bounded--with-engine nil text action)))
      (should (equal native gnu))
      (should (= (length (car native)) n))
      (should (= (plist-get native-stats :nodes) n))
      (should (= (plist-get native-stats :calls) n))
      (should (= (plist-get native-stats :max-batch) 1)))))

(ert-deftest org-map-entries-bounded-sparse-levels-and-tag-inheritance ()
  "Sparse levels preserve ancestry and updated inherited tags after parent edits."
  (let* ((text (concat "* Root :r:\n"
                       "*** Deep A :a:\n"
                       "***** Leaf A1\n"
                       "** Mid B :b:\n"
                       "**** Leaf B1\n"
                       "* Sibling :s:\n"))
         (action (lambda ()
                   (org-map-entries
                    (lambda ()
                      (let ((title (org-get-heading t t t t)))
                        (when (member title '("Root" "Mid B"))
                          (org-set-tags (append (org-get-tags nil t) '("added"))))
                        (list title (org-outline-level) (org-get-tags))))))))
    (should (equal (org-map-entries-bounded--with-engine t text action)
                   (org-map-entries-bounded--with-engine nil text action)))))

(ert-deftest org-map-entries-bounded-prefix-shifts-and-inserts ()
  "Prefix deletes, prefix inserts, and inserted body headings match GNU."
  (let* ((del-text "# lead 1\n# lead 2\n* One\nBody 1.\n* Two\nBody 2.\n* Three\n")
         (del-action (lambda ()
                       (let ((done nil))
                         (org-map-entries
                          (lambda ()
                            (let ((title (org-get-heading t t t t)))
                              (when (and (equal title "One") (not done))
                                (setq done t)
                                (save-excursion
                                  (goto-char (point-min))
                                  (delete-region (point-min) (line-beginning-position 3))))
                              title))))))
         (ins-text "* One\nBody 1.\n* Two\nBody 2.\n* Three\n")
         (ins-action (lambda ()
                       (let ((done-pre nil) (done-body nil))
                         (org-map-entries
                          (lambda ()
                            (let ((title (org-get-heading t t t t)))
                              (cond
                               ((and (equal title "One") (not done-pre))
                                (setq done-pre t)
                                (save-excursion (goto-char (point-min)) (insert "# header\n"))
                                (setq org-map-continue-from
                                      (save-excursion
                                        (goto-char (point-min))
                                        (search-forward "* Two")
                                        (line-beginning-position))))
                               ((and (equal title "Two") (not done-body))
                                (setq done-body t)
                                (save-excursion (forward-line 1) (insert "* Two-child\n"))))
                              title)))))))
    (let ((nat-del (org-map-entries-bounded--with-engine t del-text del-action))
          (nat-ins (org-map-entries-bounded--with-engine t ins-text ins-action)))
      (should (equal (car nat-del) '("One" "Two" "Three")))
      (should (equal nat-del (org-map-entries-bounded--with-engine nil del-text del-action)))
      (should (equal (car nat-ins) '("One" "Two" "Two-child" "Three")))
      (should (equal nat-ins (org-map-entries-bounded--with-engine nil ins-text ins-action))))))

(ert-deftest org-map-entries-bounded-deletes ()
  "Deleting headings with or without `org-map-continue-from' matches GNU."
  (let* ((keep-text "* Keep 1\n* Drop\nBody drop.\n* Keep 2\n* Keep 3\n")
         (keep-action (lambda ()
                        (org-map-entries
                         (lambda ()
                           (let ((title (org-get-heading t t t t)))
                             (when (equal title "Drop")
                               (let ((beg (point)))
                                 (org-end-of-subtree t t)
                                 (delete-region beg (point))
                                 (setq org-map-continue-from beg)))
                             title)))))
         (drop-text "* A\n* B\n* C\n* D\n")
         (drop-action (lambda ()
                        (org-map-entries
                         (lambda ()
                           (let ((title (org-get-heading t t t t)))
                             (when (equal title "B")
                               (delete-region (line-beginning-position)
                                              (min (point-max) (1+ (line-end-position)))))
                             title)))))
         (nat-keep (org-map-entries-bounded--with-engine t keep-text keep-action)))
    (should (equal (car nat-keep) '("Keep 1" "Drop" "Keep 2" "Keep 3")))
    (should (equal nat-keep (org-map-entries-bounded--with-engine nil keep-text keep-action)))
    (should (equal (org-map-entries-bounded--with-engine t drop-text drop-action)
                   (org-map-entries-bounded--with-engine nil drop-text drop-action)))))

(ert-deftest org-map-entries-bounded-to-pos-marker ()
  "Mutating before a `to-pos' marker stops at the shifted marker like GNU."
  (let* ((text "* A\n* B\n* C\n* D\n")
         (action (lambda ()
                   (search-forward "* C")
                   (let ((to-mk (copy-marker (line-beginning-position)))
                         (org-romacs-engine--read-only-cache-map t))
                     (unwind-protect
                         (org-element-cache-map
                          (lambda (el)
                            (let ((val (org-element-property :raw-value el)))
                              (save-excursion
                                (goto-char (org-element-begin el))
                                (end-of-line)
                                (insert " edited"))
                              val))
                          :granularity 'headline :to-pos to-mk :narrow t)
                       (set-marker to-mk nil)))))
         (nat (org-map-entries-bounded--with-engine t text action)))
    (should (equal (car nat) '("A" "B")))
    (should (equal nat (org-map-entries-bounded--with-engine nil text action)))))

(ert-deftest org-map-entries-bounded-narrowing-and-hidden-headings ()
  "Narrowed buffers and folded subtrees keep inherited tags and match GNU."
  (let* ((text (concat "* Outer :outer:\n"
                       "** Mid A :mid:\n"
                       "*** Inner 1\nBody 1.\n"
                       "*** Inner 2\nBody 2.\n"
                       "** Mid B\n"
                       "* Tail\n"))
         (narrow-action
          (lambda ()
            (search-forward "** Mid A")
            (let ((beg (line-beginning-position)))
              (org-end-of-subtree t t)
              (narrow-to-region beg (point)))
            (goto-char (point-min))
            (org-map-entries
             (lambda ()
               (end-of-line)
               (insert " ok")
               (list (org-get-heading t t t t) (org-get-tags))))))
         (hidden-action
          (lambda ()
            (org-fold-hide-sublevels 1)
            (goto-char (point-min))
            (org-map-entries
             (lambda ()
               (end-of-line)
               (insert " h")
               (org-get-heading t t t t))))))
    (should (equal (org-map-entries-bounded--with-engine t text narrow-action)
                   (org-map-entries-bounded--with-engine nil text narrow-action)))
    (should (equal (org-map-entries-bounded--with-engine t text hidden-action)
                   (org-map-entries-bounded--with-engine nil text hidden-action)))))

(ert-deftest org-map-entries-bounded-sublevel-skip-and-agenda-skip ()
  "Sublevel skipping and skip functions stay bounded and match GNU."
  (let* ((text (with-temp-buffer
                 (dotimes (i 20)
                   (insert (format "* Top %d :top:\n" i))
                   (dotimes (j 10) (insert (format "** Sub %d-%d\n" i j))))
                 (buffer-string)))
         (skip-sub-action
          (lambda ()
            (let ((org-tags-match-list-sublevels nil))
              (org-scan-tags (lambda () (org-get-heading t t t t))
                             (cdr (org-make-tags-matcher "+top"))
                             nil))))
         (skip-fn-action
          (lambda ()
            (org-map-entries
             (lambda ()
               (end-of-line)
               (insert " kept")
               (org-get-heading t t t t))
             t nil
             (lambda ()
               (when (looking-at-p "^\\* Top 1[0-9]")
                 (save-excursion (org-end-of-subtree t t) (point)))))))
         (stats nil)
         (nat-sub (org-map-entries-bounded--with-engine
                   t text
                   (lambda ()
                     (setq stats (org-map-entries-bounded--instrument-headlines skip-sub-action))
                     (plist-get stats :value))))
         (gnu-sub (org-map-entries-bounded--with-engine nil text skip-sub-action)))
    (should (equal nat-sub gnu-sub))
    (should (= (length (car nat-sub)) 20))
    (should (<= (plist-get stats :nodes) 25))
    (should (equal (org-map-entries-bounded--with-engine t text skip-fn-action)
                   (org-map-entries-bounded--with-engine nil text skip-fn-action)))))

(ert-deftest org-map-entries-bounded-partial-map-and-readonly-whole-file ()
  "Partial `:limit-count' and whole-file read-only maps stay bounded and match GNU."
  (let* ((text (org-map-entries-bounded--sample-items 180))
         (partial-action
          (lambda ()
            (let ((org-romacs-engine--read-only-cache-map t))
              (org-element-cache-map
               (lambda (el)
                 (when (string-search "Item 10" (org-element-property :raw-value el))
                   (org-element-property :raw-value el)))
               :granularity 'headline :limit-count 3))))
         (readonly-action (lambda () (org-map-entries (lambda () (org-get-heading t t t t)))))
         (partial-stats nil)
         (readonly-stats nil)
         (nat-partial (org-map-entries-bounded--with-engine
                       t text
                       (lambda ()
                         (setq partial-stats (org-map-entries-bounded--instrument-headlines partial-action))
                         (plist-get partial-stats :value))))
         (nat-ro (org-map-entries-bounded--with-engine
                  t text
                  (lambda ()
                    (setq readonly-stats (org-map-entries-bounded--instrument-headlines readonly-action))
                    (plist-get readonly-stats :value)))))
    (should (equal nat-partial (org-map-entries-bounded--with-engine nil text partial-action)))
    (should (= (length (car nat-partial)) 3))
    (should (< (plist-get partial-stats :nodes) 180))
    (should (equal nat-ro (org-map-entries-bounded--with-engine nil text readonly-action)))
    (should (= (plist-get readonly-stats :nodes) 180))
    (should (<= (plist-get readonly-stats :max-batch) org-romacs-engine--map-max-batch))))

(ert-deftest org-map-entries-bounded-region-start-level ()
  "Mutating `region-start-level' maps honor level filter regexp and match GNU."
  (let* ((text (org-map-entries-bounded--sample-items 30))
         (action
          (lambda ()
            (goto-char (point-min))
            (search-forward "** Item 1")
            (let ((beg (line-beginning-position)))
              (search-forward "** Item 19")
              (set-mark (line-end-position))
              (goto-char beg)
              (let ((transient-mark-mode t))
                (activate-mark)
                (org-map-entries
                 (lambda ()
                   (end-of-line)
                   (insert " lvl2")
                   (org-get-heading t t t t))
                 t 'region-start-level))))))
    (should (equal (org-map-entries-bounded--with-engine t text action)
                   (org-map-entries-bounded--with-engine nil text action)))))

(ert-deftest org-map-entries-bounded-mid-map-fallback ()
  "Mid-map zeroth-drawer insertion falls back cleanly and matches GNU."
  (let* ((text "* First\n* Second\n* Third\n")
         (drawer-action
          (lambda ()
            (let ((done nil))
              (org-map-entries
               (lambda ()
                 (let ((title (org-get-heading t t t t)))
                   (when (and (equal title "First") (not done))
                     (setq done t)
                     (save-excursion
                       (goto-char (point-min))
                       (insert ":PROPERTIES:\n:ID: root\n:END:\n"))
                     (setq org-map-continue-from
                           (save-excursion
                             (goto-char (point-min))
                             (search-forward "* Second")
                             (line-beginning-position))))
                   title))))))
         (nat (org-map-entries-bounded--with-engine t text drawer-action)))
    (should (equal (car nat) '("First" "Second" "Third")))
    (should (equal nat (org-map-entries-bounded--with-engine nil text drawer-action)))))

(ert-deftest org-map-entries-bounded-custom-syntax-fallback ()
  "Custom Org syntax and `org-inlinetask' disable native mapping and match GNU."
  (let* ((odd-text "* Top\n*** Sub\n* Next\n")
         (odd-action (lambda ()
                       (org-map-entries
                        (lambda ()
                          (end-of-line)
                          (insert " ok")
                          (list (org-get-heading t t t t) (org-outline-level)))))))
    (let ((org-odd-levels-only t))
      (should (equal (org-map-entries-bounded--with-engine t odd-text odd-action)
                     (org-map-entries-bounded--with-engine nil odd-text odd-action))))
    (let ((org-list-allow-alphabetical t))
      (should (equal (org-map-entries-bounded--with-engine t odd-text odd-action)
                     (org-map-entries-bounded--with-engine nil odd-text odd-action))))
    (with-temp-buffer
      (insert odd-text)
      (org-mode)
      (should (org-romacs-engine--active-p))
      (let ((features (cons 'org-inlinetask features)))
        (should-not (org-romacs-engine--active-p))))))

(provide 'org-map-entries-bounded-tests)
;;; org-map-entries-bounded-tests.el ends here
