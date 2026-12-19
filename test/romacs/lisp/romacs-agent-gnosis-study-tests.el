;;; romacs-agent-gnosis-study-tests.el --- Study cockpit MCP actions, occlusion, and inbox batching -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-gnosis)
(require 'gnosis-inbox)
(require 'gnosis-agent-content)
(require 'gnosis-weak)
(require 'gnosis-leech)
(require 'gnosis-image)
(require 'gnosis-review)
(require 'gnosis-exam)

(defconst romacs-agent-gnosis-study-tests--png
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAGCAIAAABxZ0isAAAAEUlEQVR4nGP4UKGBFTEMpAQAIGBLAbAg65EAAAAASUVORK5CYII="
  "Valid 8x6 RGB PNG encoded in base64.")

(defun romacs-agent-gnosis-study-tests--call (name &rest pairs)
  "Invoke Gnosis MCP tool NAME with PAIRS and return decoded JSON plist."
  (let* ((tool (alist-get name romacs-mcp-tools nil nil #'equal))
         (args (apply #'romacs-mcp--object pairs)))
    (should tool)
    (romacs-mcp--arguments (plist-get tool :schema) args)
    (json-parse-string (funcall (plist-get tool :handler) args)
                       :object-type 'plist :false-object :false :null-object nil)))

(defmacro romacs-agent-gnosis-study-tests--with-db (&rest body)
  "Run BODY with a fresh temporary `gnosis-dir' and SQLite database."
  (declare (indent 0))
  `(let* ((dir (make-temp-file "gnosis-study-cockpit-" t))
          (gnosis-dir (file-name-as-directory dir))
          (gnosis-nodes-dir (expand-file-name "nodes" gnosis-dir))
          (gnosis-db nil)
          (gnosis--id-cache nil)
          (gnosis-save-hook nil))
     (make-directory gnosis-nodes-dir t)
     (unwind-protect
         (progn
           (setq gnosis-db (gnosis-db--open gnosis-dir))
           ,@body)
       (when gnosis-db (gnosis-sqlite-close gnosis-db))
       (delete-directory dir t))))

(defun romacs-agent-gnosis-study-tests--write-png (dir name)
  "Write a valid PNG file named NAME in DIR and return its path."
  (let ((file (expand-file-name name dir))
        (coding-system-for-write 'no-conversion))
    (with-temp-file file
      (set-buffer-multibyte nil)
      (insert (base64-decode-string romacs-agent-gnosis-study-tests--png)))
    file))

(ert-deftest romacs-agent-gnosis-study-weak-and-leeches ()
  "`gnosis_study' exposes `weak' and `leeches' with tag/topic/limit filters."
  (romacs-agent-gnosis-study-tests--with-db
    ;; Seed two nodes and two themata with distinct tags and scheduler states.
    (sqlite-execute gnosis-db "INSERT INTO nodes (id, file, title, level, hash) VALUES ('n-heme', 'heme.org', 'Heme', 0, 'h1')")
    (sqlite-execute gnosis-db "INSERT INTO nodes (id, file, title, level, hash) VALUES ('n-renal', 'renal.org', 'Renal', 0, 'h2')")
    (let* ((id1 (gnosis-add-thema-fields "basic" "Rate-limiting enzyme of heme?" '("") '("ALA synthase")
                                         "[[id:n-heme][Heme]]" '("biochem") 0 '("n-heme")))
           (id2 (gnosis-add-thema-fields "basic" "Site of loop diuretic action?" '("") '("TAL")
                                         "[[id:n-renal][Renal]]" '("renal") 0 '("n-renal")))
           (past 20260101))
      (sqlite-execute gnosis-db
                      "UPDATE scheduler_state SET stability = 0.8, difficulty = 9.0, lapses = 5, reps = 8, last_review_day = ?, due_day = ? WHERE thema_id = ?"
                      (list past past id1))
      (sqlite-execute gnosis-db
                      "UPDATE scheduler_state SET stability = 1.0, difficulty = 8.5, lapses = 4, reps = 6, last_review_day = ?, due_day = ? WHERE thema_id = ?"
                      (list past past id2))
      ;; weak: unfiltered, filtered by tag, filtered by topic, and limit=1.
      (let ((all-weak (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "weak"))
            (tag-weak (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "weak" "tag" "renal"))
            (top-weak (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "weak" "topic" "n-heme"))
            (lim-weak (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "weak" "limit" 1)))
        (should (= 2 (plist-get all-weak :total)))
        (should (= 1 (length (plist-get tag-weak :nodes))))
        (should (equal "n-renal" (plist-get (aref (plist-get tag-weak :nodes) 0) :node)))
        (should (= 1 (length (plist-get top-weak :nodes))))
        (should (equal "n-heme" (plist-get (aref (plist-get top-weak :nodes) 0) :node)))
        (should (= 1 (length (plist-get lim-weak :nodes)))))
      ;; leeches: unfiltered, filtered by tag, filtered by topic, and limit=1.
      (let ((all-l (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "leeches"))
            (tag-l (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "leeches" "tag" "biochem"))
            (top-l (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "leeches" "topic" "n-renal"))
            (lim-l (romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "leeches" "limit" 1)))
        (should (= 2 (plist-get all-l :total)))
        (should (= 1 (length (plist-get tag-l :items))))
        (should (= id1 (plist-get (aref (plist-get tag-l :items) 0) :id)))
        (should (= 1 (length (plist-get top-l :items))))
        (should (= id2 (plist-get (aref (plist-get top-l :items) 0) :id)))
        (should (= 1 (length (plist-get lim-l :items))))))))

(defun romacs-agent-gnosis-study-tests--schedule (&rest pairs)
  "Call `gnosis_study' action `schedule' with extra argument PAIRS."
  (apply #'romacs-agent-gnosis-study-tests--call "gnosis_study" "action" "schedule" pairs))

(ert-deftest romacs-agent-gnosis-study-schedule-empty ()
  "`schedule' on an empty collection: zero counts, empty arrays, no fit."
  (romacs-agent-gnosis-study-tests--with-db
    (let ((empty (romacs-agent-gnosis-study-tests--schedule)))
      (should (= (gnosis--today-int) (plist-get empty :today)))
      (should (eql 0 (plist-get empty :due)))
      (should (eql 0 (plist-get empty :overdue)))
      (should (= (gnosis-scheduler-active-retention) (plist-get empty :retention)))
      (should (equal [] (plist-get empty :exams)))
      (should (equal [] (plist-get empty :weak)))
      (should (eql 0 (plist-get empty :weak-total)))
      (should (plist-member empty :fit))
      (should-not (plist-get empty :fit))
      (should-error (romacs-agent-gnosis-study-tests--schedule "tag" "x") :type 'user-error))))

(defun romacs-agent-gnosis-study-tests--bytes (file)
  "Return FILE's bytes as a unibyte string."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert-file-contents-literally file)
    (buffer-string)))

(ert-deftest romacs-agent-gnosis-study-schedule-never-creates-or-writes ()
  "With no open connection, `schedule' checks `limit' first, refuses a missing
collection without creating it, and reads an existing one without writing."
  (let* ((dir (make-temp-file "gnosis-schedule-" t))
         (gnosis-dir (file-name-as-directory (expand-file-name "collection" dir)))
         (file (expand-file-name "gnosis.db" gnosis-dir))
         (gnosis-db nil)
         (gnosis--id-cache nil)
         (gnosis-save-hook nil))
    (unwind-protect
        (progn
          (should-error (romacs-agent-gnosis-study-tests--schedule "limit" 0) :type 'user-error)
          (should-not gnosis-db)
          (should-not (file-exists-p gnosis-dir))
          (should-error (romacs-agent-gnosis-study-tests--schedule) :type 'user-error)
          (should-not gnosis-db)
          (should-not (file-exists-p gnosis-dir))
          ;; An existing, current collection opens without a single write.
          (gnosis-sqlite-close (gnosis-db--open gnosis-dir))
          (let ((mtime (file-attribute-modification-time (file-attributes file)))
                (bytes (romacs-agent-gnosis-study-tests--bytes file)))
            (should (eql 0 (plist-get (romacs-agent-gnosis-study-tests--schedule) :due)))
            (should gnosis-db)
            (should (eql 0 (caar (sqlite-select gnosis-db "SELECT total_changes()"))))
            (should (equal mtime (file-attribute-modification-time (file-attributes file))))
            (should (equal bytes (romacs-agent-gnosis-study-tests--bytes file)))))
      (when gnosis-db (gnosis-sqlite-close gnosis-db))
      (delete-directory dir t))))

(ert-deftest romacs-agent-gnosis-study-schedule-matches-gnosis ()
  "`schedule' reports exactly what Gnosis's own functions return, and writes nothing."
  (romacs-agent-gnosis-study-tests--with-db
    (sqlite-execute gnosis-db "INSERT INTO nodes (id, file, title, level, hash) VALUES ('n-heme', 'heme.org', 'Heme', 0, 'h1')")
    (sqlite-execute gnosis-db "INSERT INTO nodes (id, file, title, level, hash) VALUES ('n-renal', 'renal.org', 'Renal', 0, 'h2')")
    (dolist (spec '(("Heme enzyme?" "ALA synthase" "biochem" "n-heme")
                    ("Loop diuretic site?" "TAL" "renal" "n-renal")))
      (let ((id (gnosis-add-thema-fields "basic" (nth 0 spec) '("") (list (nth 1 spec)) ""
                                         (list (nth 2 spec)) 0 (list (nth 3 spec)))))
        (sqlite-execute gnosis-db "UPDATE scheduler_state SET stability = 0.8, difficulty = 9.0,
                                   lapses = 5, reps = 8, last_review_day = 20260101,
                                   due_day = 20260101 WHERE thema_id = ?" (list id))))
    (gnosis-scheduler-set-retention 0.85)
    (gnosis-exam-save "Final" (string-to-number
                               (format-time-string "%Y%m%d" (time-add nil (days-to-time 30))))
                      '(("biochem")))
    (let* ((changes (lambda () (caar (sqlite-select gnosis-db "SELECT total_changes()"))))
           (before (funcall changes))
           (got (romacs-agent-gnosis-study-tests--schedule "limit" 1 "fit" t))
           (exam (car (gnosis-exam-status)))
           (fit (gnosis-scheduler-fit-parameters)))
      (should (= before (funcall changes)))
      (should (= 2 (plist-get got :due) (gnosis-review-count-due)))
      (should (= (gnosis-review-count-overdue) (plist-get got :overdue)))
      (should (= 0.85 (plist-get got :retention) (gnosis-scheduler-active-retention)))
      (should (= 1 (length (plist-get got :exams))))
      (cl-loop for (key value) on exam by #'cddr
               do (should (equal value (plist-get (aref (plist-get got :exams) 0) key))))
      (should (= 2 (plist-get got :weak-total) (length (gnosis-weak-nodes))))
      (should (= 1 (length (plist-get got :weak))))
      (should (equal (plist-get (car (gnosis-weak-nodes)) :node)
                     (plist-get (aref (plist-get got :weak) 0) :node)))
      (should (equal (symbol-name (plist-get fit :fitted)) (plist-get (plist-get got :fit) :fitted)))
      (should (equal (plist-get fit :items) (plist-get (plist-get got :fit) :items)))
      (should (= (length (plist-get fit :parameters))
                 (length (plist-get (plist-get got :fit) :parameters)))))))

(ert-deftest romacs-agent-gnosis-cards-check-statuses ()
  "`gnosis_cards' action `check' reports valid, invalid, in-inbox, exact-duplicate, and similar read-only."
  (romacs-agent-gnosis-study-tests--with-db
    (let ((pdf (expand-file-name "lecture.pdf" gnosis-dir)))
      (write-region "%PDF-1.4\n" nil pdf nil 'silent)
      ;; Seed one DB card and one pending inbox draft.
      (gnosis-add-thema-fields "basic" "Capital of France?" '("") '("Paris") "Europe" '("geo") 0 nil)
      (gnosis-inbox-add
       (list (list :type "basic" :keimenon "Already staged?" :answer '("Yes")
                   :parathema "" :tags '("geo") :kind "lecture" :source pdf :page 2
                   :span "staged" :agent "test" :reason "r")))
      (let* ((before-inbox (gnosis-inbox--read (gnosis-inbox-file)))
             (res (romacs-agent-gnosis-study-tests--call
                   "gnosis_cards" "action" "check"
                   "drafts"
                   (vector
                    ;; 0: valid brand-new card
                    (romacs-mcp--object "type" "basic" "question" "Capital of Greece?"
                                        "answer" ["Athens"] "tags" ["geo"] "kind" "contrast"
                                        "source" "notes" "agent" "test" "reason" "new")
                    ;; 1: invalid (basic with 2 answers)
                    (romacs-mcp--object "type" "basic" "question" "Bad card?"
                                        "answer" ["A" "B"] "kind" "contrast"
                                        "source" "notes" "agent" "test" "reason" "bad")
                    ;; 2: in-inbox (same source/page/span as staged)
                    (romacs-mcp--object "type" "basic" "question" "Already staged?"
                                        "answer" ["Yes"] "tags" ["geo"] "kind" "lecture"
                                        "source" pdf "page" 2 "span" "staged" "agent" "test" "reason" "r")
                    ;; 3: exact-duplicate in DB
                    (romacs-mcp--object "type" "basic" "question" "Capital of France?"
                                        "answer" ["Paris"] "parathema" "Europe" "tags" ["geo"]
                                        "kind" "contrast" "source" "notes" "span" "dup"
                                        "agent" "test" "reason" "dup")
                    ;; 4: similar in DB (same Q+A, different parathema)
                    (romacs-mcp--object "type" "basic" "question" "Capital of France?"
                                        "answer" ["Paris"] "parathema" "Different note" "tags" ["geo"]
                                        "kind" "contrast" "source" "notes" "span" "sim"
                                        "agent" "test" "reason" "sim"))))
             (statuses (mapcar (lambda (r) (plist-get r :status)) (append (plist-get res :results) nil))))
        (should (eq t (plist-get res :db-checked)))
        (should (equal statuses '("valid" "invalid" "in-inbox" "exact-duplicate" "similar")))
        ;; Check is strictly read-only: inbox file unchanged.
        (should (equal before-inbox (gnosis-inbox--read (gnosis-inbox-file))))))))

(ert-deftest romacs-agent-gnosis-cards-check-never-opens-db ()
  "`gnosis_cards' action `check' never opens or creates `gnosis.db' when DB is closed."
  (let* ((dir (make-temp-file "gnosis-check-closed-" t))
         (gnosis-dir (file-name-as-directory dir))
         (gnosis-nodes-dir (expand-file-name "nodes" gnosis-dir))
         (gnosis-db nil)
         (orig-open (symbol-function 'gnosis-db--open))
         (orig-ensure (symbol-function 'gnosis--ensure-db)))
    (unwind-protect
        (cl-letf (((symbol-function 'gnosis-db--open)
                   (lambda (target-dir &rest args)
                     (when (file-equal-p target-dir dir)
                       (error "gnosis-inbox-check must not open learner DB"))
                     (apply orig-open target-dir args)))
                  ((symbol-function 'gnosis--ensure-db)
                   (lambda ()
                     (unless gnosis-db
                       (error "gnosis-inbox-check must not initialize nil gnosis-db"))
                     (funcall orig-ensure))))
          (let* ((res (romacs-agent-gnosis-study-tests--call
                       "gnosis_cards" "action" "check"
                       "drafts" (vector (romacs-mcp--object
                                         "type" "basic" "question" "Unopened DB test?"
                                         "answer" ["Yes"] "kind" "contrast"
                                         "source" "notes" "agent" "test" "reason" "closed-db"))))
                 (r0 (aref (plist-get res :results) 0)))
            (should (eq :false (plist-get res :db-checked)))
            (should (equal "valid" (plist-get r0 :status)))
            (should-not gnosis-db)
            (should-not (file-exists-p (expand-file-name "gnosis.db" gnosis-dir)))))
      (delete-directory dir t))))

(ert-deftest romacs-agent-gnosis-cards-image-occlusion-propose-and-create ()
  "`gnosis_cards' supports `image-occlusion' in check, propose, and create with provenance."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((pdf (expand-file-name "atlas.pdf" gnosis-dir))
           (png (romacs-agent-gnosis-study-tests--write-png gnosis-dir "plate.png"))
           (regions (vector (romacs-mcp--object "id" "aorta" "label" "Aorta" "rect" [0.1 0.1 0.3 0.2]))))
      (write-region "%PDF-1.4\n" nil pdf nil 'silent)
      ;; Read-only check validates image + regions without writing assets or inbox.
      (let* ((chk (romacs-agent-gnosis-study-tests--call
                   "gnosis_cards" "action" "check"
                   "drafts" (vector (romacs-mcp--object
                                     "type" "image-occlusion" "question" "Name the occluded vessel"
                                     "answer" ["Aorta"] "image" png "regions" regions
                                     "region" "aorta" "policy" "hide-target"
                                     "kind" "lecture" "source" pdf "page" 42 "span" "fig-aorta"
                                     "agent" "claude/study" "reason" "Atlas plate 42")))))
        (should (equal "valid" (plist-get (aref (plist-get chk :results) 0) :status)))
        (should-not (file-exists-p (gnosis-inbox-file))))
      ;; Propose imports asset, stages into inbox, and preserves provenance.
      (let* ((prop (romacs-agent-gnosis-study-tests--call
                    "gnosis_cards" "action" "propose"
                    "drafts" (vector (romacs-mcp--object
                                      "type" "image-occlusion" "question" "Name the occluded vessel"
                                      "answer" ["Aorta"] "image" png "regions" regions
                                      "region" "aorta" "policy" "hide-all"
                                      "kind" "lecture" "source" pdf "page" 42 "span" "fig-aorta"
                                      "agent" "claude/study" "reason" "Atlas plate 42"))))
             (r0 (aref (plist-get prop :results) 0))
             (entries (gnosis-inbox-parse (gnosis-inbox--read (gnosis-inbox-file))))
             (entry (car entries)))
        (should (equal "added" (plist-get r0 :status)))
        (should (= 42 (plist-get entry :page)))
        (should (equal "fig-aorta" (plist-get entry :span)))
        (should (equal "image-occlusion" (downcase (nth 1 (plist-get entry :thema)))))
        ;; Accepting via gnosis-inbox-apply saves the image-occlusion thema cleanly.
        (let ((ids (gnosis-inbox-apply entry)))
          (should (= 1 (length ids)))
          (should (equal "image-occlusion" (gnosis-get 'type 'themata `(= id ,(car ids)))))))
      ;; Direct create also supports image-occlusion cleanly.
      (let* ((created (romacs-agent-gnosis-study-tests--call
                       "gnosis_cards" "action" "create"
                       "cards" (vector (romacs-mcp--object
                                        "type" "image-occlusion" "question" "Identify vessel"
                                        "answer" ["Aorta"] "image" png "regions" regions
                                        "region" "aorta" "tags" ["anatomy"] "key" "occ-1")))))
        (should (eq t (plist-get created :written)))
        (should (equal "created" (plist-get (aref (plist-get created :cards) 0) :status)))))))

(defun romacs-agent-gnosis-study-tests--asset-files ()
  "Return all regular files under `gnosis-dir'/assets."
  (let ((root (expand-file-name "assets" gnosis-dir)))
    (when (file-directory-p root)
      (directory-files-recursively root ".*"))))

(ert-deftest romacs-agent-gnosis-cards-image-occlusion-invalid-writes-no-assets ()
  "Invalid `image-occlusion' drafts (e.g. forbidden rubric) fail both check and propose with zero assets written."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((pdf (expand-file-name "atlas.pdf" gnosis-dir))
           (png (romacs-agent-gnosis-study-tests--write-png gnosis-dir "plate.png"))
           (regions (vector (romacs-mcp--object "id" "aorta" "label" "Aorta" "rect" [0.1 0.1 0.3 0.2])))
           (bad-draft (romacs-mcp--object
                       "type" "image-occlusion" "question" "Name vessel"
                       "answer" ["Aorta"] "image" png "regions" regions
                       "region" "aorta" "rubric" "Forbidden rubric on occlusion"
                       "kind" "lecture" "source" pdf "page" 7 "span" "bad-occ"
                       "agent" "claude/study" "reason" "bad")))
      (write-region "%PDF-1.4\n" nil pdf nil 'silent)
      (let* ((chk (romacs-agent-gnosis-study-tests--call
                   "gnosis_cards" "action" "check" "drafts" (vector bad-draft)))
             (prop (romacs-agent-gnosis-study-tests--call
                    "gnosis_cards" "action" "propose" "drafts" (vector bad-draft))))
        (should (equal "invalid" (plist-get (aref (plist-get chk :results) 0) :status)))
        (should (equal "invalid" (plist-get (aref (plist-get prop :results) 0) :status)))
        (should-not (file-exists-p (gnosis-inbox-file)))
        (should-not (romacs-agent-gnosis-study-tests--asset-files))))))

(ert-deftest romacs-agent-gnosis-cards-create-dry-run-and-failed-batch-write-no-assets ()
  "`gnosis_cards' create writes zero files to `assets/' on dry-run or failed batch."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((png (romacs-agent-gnosis-study-tests--write-png gnosis-dir "plate.png"))
           (regions (vector (romacs-mcp--object "id" "aorta" "label" "Aorta" "rect" [0.1 0.1 0.3 0.2])))
           (occ-card (romacs-mcp--object
                      "type" "image-occlusion" "question" "Identify vessel"
                      "answer" ["Aorta"] "image" png "regions" regions
                      "region" "aorta" "tags" ["anatomy"] "key" "occ-dry"))
           (bad-card (romacs-mcp--object
                      "type" "basic" "question" "Invalid basic"
                      "answer" ["One" "Two"] "key" "bad-basic")))
      ;; Dry-run writes nothing to assets/ or DB.
      (let ((dry (romacs-agent-gnosis-study-tests--call
                  "gnosis_cards" "action" "create" "dry-run" t "cards" (vector occ-card))))
        (should (eq :false (plist-get dry :written)))
        (should (equal "would-create" (plist-get (aref (plist-get dry :cards) 0) :status)))
        (should-not (romacs-agent-gnosis-study-tests--asset-files)))
      ;; Failed batch (valid occlusion + invalid basic) rolls back and writes zero assets.
      (let ((fail (romacs-agent-gnosis-study-tests--call
                   "gnosis_cards" "action" "create" "cards" (vector occ-card bad-card))))
        (should (eq :false (plist-get fail :written)))
        (should (equal "invalid" (plist-get (aref (plist-get fail :cards) 1) :status)))
        (should-not (romacs-agent-gnosis-study-tests--asset-files))))))

(ert-deftest romacs-agent-gnosis-cards-create-mixed-media-batch-reads-existing-assets ()
  "`gnosis_cards' create validates mixed batch: new `image-occlusion' plus `basic' linking existing `gnosis-image:'."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((png1 (romacs-agent-gnosis-study-tests--write-png gnosis-dir "existing.png"))
           (png2 (romacs-agent-gnosis-study-tests--write-png gnosis-dir "new-plate.png"))
           (existing-ref (gnosis-image-import png1 nil "prior-source" ""))
           (regions (vector (romacs-mcp--object "id" "aorta" "label" "Aorta" "rect" [0.1 0.1 0.3 0.2])))
           (occ-card (romacs-mcp--object
                      "type" "image-occlusion" "question" "Identify vessel"
                      "answer" ["Aorta"] "image" png2 "regions" regions
                      "region" "aorta" "tags" ["anatomy"] "key" "mixed-occ"))
           (linked-card (romacs-mcp--object
                         "type" "basic" "question" "Which figure shows the vessel?"
                         "answer" ["Plate 1"]
                         "parathema" (format "See [[gnosis-image:%s][Plate]]" existing-ref)
                         "tags" ["anatomy"] "key" "mixed-basic"))
           (before-assets (sort (romacs-agent-gnosis-study-tests--asset-files) #'string<)))
      ;; Dry-run succeeds for both cards without writing the new occlusion asset.
      (let ((dry (romacs-agent-gnosis-study-tests--call
                  "gnosis_cards" "action" "create" "dry-run" t
                  "cards" (vector occ-card linked-card))))
        (should (eq :false (plist-get dry :written)))
        (should (equal "would-create" (plist-get (aref (plist-get dry :cards) 0) :status)))
        (should (equal "would-create" (plist-get (aref (plist-get dry :cards) 1) :status)))
        (should (equal before-assets (sort (romacs-agent-gnosis-study-tests--asset-files) #'string<))))
      ;; Real commit creates both cards and publishes the new occlusion asset.
      (let ((res (romacs-agent-gnosis-study-tests--call
                  "gnosis_cards" "action" "create"
                  "cards" (vector occ-card linked-card))))
        (should (eq t (plist-get res :written)))
        (should (equal "created" (plist-get (aref (plist-get res :cards) 0) :status)))
        (should (equal "created" (plist-get (aref (plist-get res :cards) 1) :status)))))))

(ert-deftest romacs-agent-gnosis-cards-create-commit-failure-cleans-published-assets ()
  "`gnosis_cards' create deletes newly published assets if SQLite `COMMIT' signals an error."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((learner-db gnosis-db)
           (png (romacs-agent-gnosis-study-tests--write-png gnosis-dir "commit-fail.png"))
           (regions (vector (romacs-mcp--object "id" "aorta" "label" "Aorta" "rect" [0.1 0.1 0.3 0.2])))
           (occ-card (romacs-mcp--object
                      "type" "image-occlusion" "question" "Identify vessel"
                      "answer" ["Aorta"] "image" png "regions" regions
                      "region" "aorta" "tags" ["anatomy"] "key" "occ-commit-fail"))
           (orig-exec (symbol-function 'sqlite-execute))
           (published-before-commit nil)
           (commit-failed nil))
      (cl-letf (((symbol-function 'sqlite-execute)
                 (lambda (db sql &rest rest)
                   (when (and (eq db learner-db) (equal sql "COMMIT"))
                     (setq published-before-commit (romacs-agent-gnosis-study-tests--asset-files)
                           commit-failed t)
                     (error "database is locked"))
                   (apply orig-exec db sql rest))))
        (should-error
         (romacs-agent-gnosis-study-tests--call
          "gnosis_cards" "action" "create" "cards" (vector occ-card))))
      (should commit-failed)
      (should published-before-commit)
      (should-not (romacs-agent-gnosis-study-tests--asset-files)))))

(ert-deftest romacs-agent-gnosis-inbox-page-buckets-and-open-batch ()
  "Inbox partitions per-source cap by page bucket and `gnosis-inbox-open-batch' filters by keys."
  (romacs-agent-gnosis-study-tests--with-db
    (let* ((pdf (expand-file-name "textbook.pdf" gnosis-dir))
           (gnosis-inbox-max-per-source 2)
           (gnosis-inbox-page-bucket-size 25)
           (mk (lambda (page span q)
                 (list :type "basic" :keimenon q :answer '("A") :parathema ""
                       :kind "lecture" :source pdf :page page :span span
                       :agent "claude/study" :reason "chapter"))))
      (write-region "%PDF-1.4\n" nil pdf nil 'silent)
      ;; Pages 1-25 share bucket 0 (cap 2); page 30 is in bucket 1 and succeeds!
      (let* ((res (gnosis-inbox-add
                   (list (funcall mk 5 "s1" "Ch1 Q1?")
                         (funcall mk 10 "s2" "Ch1 Q2?")
                         (funcall mk 12 "s3" "Ch1 Q3 capped?")
                         (funcall mk 30 "s4" "Ch2 Q1?"))))
             (statuses (mapcar (lambda (r) (plist-get r :status)) res))
             (ch2-key (plist-get (nth 3 res) :key)))
        (should (equal statuses '(added added capped added)))
        ;; Opening a batch restricted to ch2-key shows only that 1 draft.
        (save-window-excursion
          (let ((buf (gnosis-inbox-open-batch (list ch2-key) "Ch 2")))
            (unwind-protect
                (with-current-buffer buf
                  (should (= 1 (length (gnosis-inbox--pending))))
                  (should (string-match-p "Ch2 Q1\\?" (buffer-string)))
                  (should (string-match-p "Inbox · Ch 2" (format "%s" header-line-format)))
                  (should (string-match-p "1/1" (format "%s" header-line-format))))
              (kill-buffer buf))))))))

(provide 'romacs-agent-gnosis-study-tests)
;;; romacs-agent-gnosis-study-tests.el ends here
