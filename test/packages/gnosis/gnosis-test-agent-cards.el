;;; gnosis-test-agent-cards.el --- Creating cards for agents -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; Author: Thanos Apollo <public@thanosapollo.org>

;; This program is free software; you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;;; Commentary:

;; `gnosis-agent-content-create': batches of every text type, idempotent
;; retries, dry runs, and per-card errors with nothing written.

;;; Code:

(require 'ert)
(require 'gnosis-agent-content)
(require 'gnosis-test-helpers)
(require 'romacs-agent-gnosis)

(defconst gnosis-test-cards--batch
  (vector
   (list :type "basic" :question "Capital of Greece?" :answer ["Athens"] :tags ["geo"]
         :aliases ["Athina"])
   (list :type "double" :question "Hund" :answer ["dog"] :tags ["de"])
   (list :type "mcq" :question "Largest planet?" :choices ["Mars" "Jupiter" "Venus"]
         :answer ["Jupiter"] :parathema "A gas giant.")
   (list :type "cloze" :question "Water boils at 100 degrees at sea level."
         :answer ["100" "sea level"] :tags ["phys" "basics"])
   (list :type "agent-eval" :question "Why does ice float?"
         :answer ["It is less dense than liquid water."]
         :rubric "Mentions density" :key "ice-float")
   (list :type "mc-cloze" :question "The heart pumps blood."
         :choices ["heart" "liver" "lung"] :answer ["heart"])
   (list :type "cloze" :question "{c1:Penicillin} inhibits {c2:cell wall} synthesis."))
  "One card of each type, an inline cloze among them.")

(defun gnosis-test-cards--count ()
  "Return how many themata the database holds."
  (caar (gnosis-sqlite-select gnosis-db "SELECT COUNT(*) FROM themata")))

(defun gnosis-test-cards--statuses (result)
  "Return each card's status in RESULT."
  (mapcar (lambda (card) (plist-get card :status)) (plist-get result :cards)))

(ert-deftest gnosis-test-cards-create-a-batch-of-every-type ()
  "Create every type in one call, with tags and aliases, and report IDs."
  (gnosis-test-with-db
    (let* ((result (gnosis-agent-content-create gnosis-test-cards--batch))
           (cards (plist-get result :cards)))
      (should (eq t (plist-get result :written)))
      (should (eq :false (plist-get result :dry-run)))
      (should (equal (make-list 7 "created") (gnosis-test-cards--statuses result)))
      ;; A double makes two themata, reversed; an inline cloze one per blank.
      (should (equal '(1 2 1 1 1 1 2)
                     (mapcar (lambda (card) (length (plist-get card :ids))) cards)))
      (should (= 9 (gnosis-test-cards--count)))
      (let ((basic (string-to-number (aref (plist-get (aref cards 0) :ids) 0))))
        (should (equal '("Athina") (gnosis-get 'accepted-aliases 'themata `(= id ,basic)))))
      (let ((mcq (string-to-number (aref (plist-get (aref cards 2) :ids) 0))))
        (should (equal '("mcq" "Largest planet?" ("Mars" "Jupiter" "Venus") ("Jupiter"))
                       (car (gnosis-select '[type keimenon hypothesis answer]
                                           'themata `(= id ,mcq))))))
      (let ((cloze (string-to-number (aref (plist-get (aref cards 3) :ids) 0))))
        (should (equal '("basics" "phys")
                       (sort (gnosis-select 'tag 'thema-tag `(= thema-id ,cloze) t)
                             #'string<))))
      (should (equal "ice-float" (plist-get (aref cards 4) :key)))
      (should-not (plist-get (aref cards 0) :key)))))

(ert-deftest gnosis-test-cards-retry-is-idempotent ()
  "A retried call reports the cards it made and makes nothing new."
  (gnosis-test-with-db
    (let* ((first (gnosis-agent-content-create gnosis-test-cards--batch))
           (count (gnosis-test-cards--count))
           (again (gnosis-agent-content-create gnosis-test-cards--batch)))
      (should (equal (make-list 7 "exists") (gnosis-test-cards--statuses again)))
      (should (eq :false (plist-get again :written)))
      (should (= count (gnosis-test-cards--count)))
      (should (equal (mapcar (lambda (card) (plist-get card :ids)) (plist-get first :cards))
                     (mapcar (lambda (card) (plist-get card :ids)) (plist-get again :cards))))
      ;; Without a key, content the learner sees or is graded on tells
      ;; cards apart; tags alone do not.
      (let ((base (list :type "agent-eval" :question "Why is the sky blue?"
                        :answer ["Rayleigh scattering"] :rubric "Names scattering")))
        (should (equal '("created") (gnosis-test-cards--statuses
                                     (gnosis-agent-content-create (vector base)))))
        (dolist (change '((:rubric "Names scattering and wavelength")
                          (:parathema "Short wavelengths scatter more.")))
          (should (equal '("created")
                         (gnosis-test-cards--statuses
                          (gnosis-agent-content-create
                           (vector (append change (copy-sequence base)))))))))
      ;; Aliases are a basic card's; agent-eval takes none.
      (let ((base (list :type "basic" :question "Gas giant?" :answer ["Jupiter"])))
        (dolist (card (list base (append '(:aliases ["Zeus"]) base)))
          (should (equal '("created")
                         (gnosis-test-cards--statuses
                          (gnosis-agent-content-create (vector card)))))))
      (should (equal '("exists")
                     (gnosis-test-cards--statuses
                      (gnosis-agent-content-create
                       (vector (list :type "basic" :question "Capital of Greece?" :answer ["Athens"]
                                     :tags ["places"] :aliases ["Athina"]))))))
      ;; An explicit key holds even when the content changes.
      (let ((changed (gnosis-agent-content-create
                      (vector (list :type "agent-eval" :question "Why does ice float on water?"
                                    :answer ["Lower density."] :rubric "Density"
                                    :key "ice-float")))))
        (should (equal '("exists") (gnosis-test-cards--statuses changed)))))))

(ert-deftest gnosis-test-cards-dry-run-writes-nothing ()
  "A dry run reports what each card would make and keeps nothing."
  (gnosis-test-with-db
    (let ((result (gnosis-agent-content-create gnosis-test-cards--batch :dry-run t)))
      (should (eq t (plist-get result :dry-run)))
      (should (eq :false (plist-get result :written)))
      (should (equal (make-list 7 "would-create") (gnosis-test-cards--statuses result)))
      (should (equal '(1 2 1 1 1 1 2)
                     (mapcar (lambda (card) (plist-get card :themata))
                             (plist-get result :cards))))
      (should (= 0 (gnosis-test-cards--count)))
      ;; The real call afterwards still creates them.
      (should (equal (make-list 7 "created")
                     (gnosis-test-cards--statuses
                      (gnosis-agent-content-create gnosis-test-cards--batch))))
      ;; Not inside another transaction, which could not roll back alone.
      (should-error (gnosis-sqlite-with-transaction gnosis-db
                      (gnosis-agent-content-create gnosis-test-cards--batch :dry-run t))))))

(ert-deftest gnosis-test-cards-errors-name-each-card-and-write-nothing ()
  "Every invalid card says why; with any invalid, nothing is written."
  (gnosis-test-with-db
    (let* ((result (gnosis-agent-content-create
                    (vector
                     (list :type "basic" :question "Fine?" :answer ["Yes"])
                     (list :type "mcq" :question "Pick" :choices ["a" "b"] :answer ["c"])
                     (list :type "basic" :question "Q" :hints ["h"] :choices ["x"] :answer ["A"])
                     (list :type "flashcard" :question "Q" :answer ["A"])
                     (list :type "basic" :question "Q" :answer ["A"] :deck "Bio")
                     (list :type "cloze" :question "No blank here." :answer ["missing"])
                     (list :type "basic" :question "" :answer ["A"])
                     "not an object"
                     (list :type "basic" :question "Twin" :answer ["A"] :key "k")
                     (list :type "basic" :question "Other" :answer ["B"] :key "k")
                     (list :type "basic" :question "Tagged" :answer ["A"] :tags ["spaced-repetition"])
                     (list :type "basic" :question "Keyed" :answer ["A"] :key 5)
                     (list :type "basic" :question "Fine?" :answer ["Yes"])
                     nil
                     (list :type "image-region" :question "Q" :hints ["r"] :answer ["t"])
                     (list :type "basic" :question "Spaced" :answer ["A"] :key "  ")
                     (list :type "basic" :question "Bad key kept" :answer [] :key "mine"))))
           (cards (plist-get result :cards)))
      (should (eq :false (plist-get result :written)))
      (should (= 0 (gnosis-test-cards--count)))
      (should (equal '("would-create" "invalid" "invalid" "invalid" "invalid" "invalid"
                       "invalid" "invalid" "would-create" "invalid" "invalid" "invalid"
                       "invalid" "invalid" "invalid" "invalid" "invalid")
                     (gnosis-test-cards--statuses result)))
      (should (equal "mine" (plist-get (aref cards 16) :key)))
      (should (equal (number-sequence 0 16)
                     (mapcar (lambda (card) (plist-get card :index)) cards)))
      ;; The type's own message, without the editor's line prefix.
      (should (equal "Answer must be a single item, member of hypothesis."
                     (plist-get (aref cards 1) :error)))
      (dolist (case '((2 . "takes hints, not choices") (3 . "type must be one of")
                      (4 . "Unknown fields: :deck") (5 . "occurrence")
                      (6 . "question must be a nonempty string") (7 . "must be an object")
                      (9 . "key repeats card 8") (10 . "Org cannot preserve tag")
                      (11 . "key must be a nonempty string") (12 . "content repeats card 0")
                      (13 . "Card is empty") (14 . "model cards: gnosis_model_card_preview")
                      (15 . "key must be a nonempty string")))
        (should (string-match-p (cdr case) (plist-get (aref cards (car case)) :error)))))))

(ert-deftest gnosis-test-cards-must-survive-the-editor ()
  "A card is made only if the editor can open it and save it unchanged.
Text the editor's draft would split or misread is that card's error,
and the batch is not written; repeated tags are kept once."
  (gnosis-test-with-db
    (let* ((result (gnosis-agent-content-create
                    (vector (list :type "basic" :question "Two points?"
                                  :answer ["First point\n- Second point"])
                            (list :type "basic" :question "Intro\n** First point\nmore"
                                  :answer ["A"])
                            (list :type "basic" :question "Fine" :answer ["A"]))))
           (cards (plist-get result :cards)))
      (should (eq :false (plist-get result :written)))
      (should (= 0 (gnosis-test-cards--count)))
      (should (equal '("invalid" "invalid" "would-create") (gnosis-test-cards--statuses result)))
      (dotimes (i 2)
        (should (string-prefix-p "Its text cannot be kept: " (plist-get (aref cards i) :error)))))
    (let* ((result (gnosis-agent-content-create
                    (vector (list :type "basic" :question "Tags twice" :answer ["A"]
                                  :tags ["bio" "bio"]))))
           (id (string-to-number (aref (plist-get (aref (plist-get result :cards) 0) :ids) 0))))
      (should (equal '("created") (gnosis-test-cards--statuses result)))
      (should (equal '("bio") (gnosis-select 'tag 'thema-tag `(= thema-id ,id) t)))
      ;; What was made opens in the editor and keeps what was saved.
      (let ((kept (gnosis-agent-content--kept id)))
        (should-not (gnosis-agent-content--editor-losses (list id)))
        (should (equal kept (gnosis-agent-content--kept id)))))
    ;; Whole-draft path: the draft reads back, one thema would not keep.
    (let* ((result (gnosis-agent-content-create
                    (vector (list :type "basic" :question "Fine" :answer ["B"])
                            (list :type "basic" :question "Split" :answer ["a\n- b"])
                            (list :type "basic"
                                  :question "Output?\n#+begin_src python\nprint(1)\n#+end_src"
                                  :answer ["1"]))))
           (cards (plist-get result :cards)))
      (should (equal '("would-create" "invalid" "invalid") (gnosis-test-cards--statuses result)))
      ;; The error names the field and shows what the editor would keep.
      (should (string-match-p "reads its question as Org structure" (plist-get (aref cards 2) :error)))
      (should (string-search "\n  print(1)" (plist-get (aref cards 2) :error))))
    ;; Outer whitespace is not content.
    (let ((spaced (gnosis-agent-content-create
                   (vector (list :type "basic" :question " What is 2+2?\n" :answer ["4 "]
                                 :parathema " note ")))))
      (should (equal '("created") (gnosis-test-cards--statuses spaced)))
      (should (equal '("exists")
                     (gnosis-test-cards--statuses
                      (gnosis-agent-content-create
                       (vector (list :type "basic" :question "What is 2+2?" :answer ["4"]
                                     :parathema "note")))))))
    ;; Plain Org/URL links (e.g. file:///...) must not bypass the Org round-trip.
    (let* ((result (gnosis-agent-content-create
                    (vector (list :type "basic"
                                  :question "See file:///tmp/note.org"
                                  :answer ["A"]))))
           (cards (plist-get result :cards)))
      (should (eq :false (plist-get result :written)))
      (should (equal '("invalid") (gnosis-test-cards--statuses result)))
      (should (string-match-p "reads its question as Org structure"
                              (plist-get (aref cards 0) :error)))
      (should (string-search "See file:/tmp/note.org"
                             (plist-get (aref cards 0) :error))))))

(ert-deftest gnosis-test-cards-mixed-batches ()
  "New cards beside existing ones are written; any invalid card stops all."
  (gnosis-test-with-db
    (gnosis-agent-content-create (vector (list :type "basic" :question "Old" :answer ["A"])))
    (let ((saved nil))
      (let ((gnosis-save-hook (list (lambda (id) (push id saved)))))
        (let ((mixed (gnosis-agent-content-create
                      (vector (list :type "basic" :question "Old" :answer ["A"])
                              (list :type "basic" :question "New" :answer ["B"])))))
          (should (eq t (plist-get mixed :written)))
          (should (equal '("exists" "created") (gnosis-test-cards--statuses mixed)))
          ;; Views hear of the new thema after commit, not of the old.
          (should (equal (list (string-to-number
                                (aref (plist-get (aref (plist-get mixed :cards) 1) :ids) 0)))
                         saved))))
      (let ((stopped (gnosis-agent-content-create
                      (vector (list :type "basic" :question "Old" :answer ["A"])
                              (list :type "basic" :question "Newer" :answer ["C"])
                              (list :type "basic" :question "Bad" :answer [])))))
        (should (eq :false (plist-get stopped :written)))
        (should (equal '("exists" "would-create" "invalid") (gnosis-test-cards--statuses stopped)))
        (should (= 2 (gnosis-test-cards--count)))))))

(ert-deftest gnosis-test-cards-refuse-an-empty-or-oversized-call ()
  "A call takes one to the limit of cards."
  (gnosis-test-with-db
    (should-error (gnosis-agent-content-create []) :type 'user-error)
    (should-error (gnosis-agent-content-create '((:type "basic"))) :type 'user-error)
    (should-error (gnosis-agent-content-create
                   (make-vector (1+ gnosis-agent-content--create-limit)
                                (list :type "basic" :question "Q" :answer ["A"])))
                  :type 'user-error)))

(defun gnosis-test-cards--call (json)
  "Call a tool as an agent's JSON-RPC tools/call PARAMS JSON arrives.
Return the reply's decoded payload and whether it is an error."
  (let* ((params (json-parse-string json :object-type 'hash-table :array-type 'array
                                    :null-object :null :false-object :false))
         ;; The server is inside a request while a tool runs.
         (romacs-mcp--active (list :peer nil :message (romacs-mcp--object "id" 1)))
         (reply (romacs-mcp--call params t))
         (text (gethash "text" (aref (gethash "content" reply) 0))))
    (list (eq t (gethash "isError" reply))
          (condition-case nil
              (json-parse-string text :object-type 'plist :array-type 'array
                                 :null-object nil :false-object :false)
            (error text)))))

(ert-deftest gnosis-test-cards-through-the-mcp-tool ()
  "An agent's tools/call creates cards, retries idempotently, and dry-runs."
  (gnosis-test-with-db
    (let ((request "{\"name\": \"gnosis_cards\", \"arguments\": {\"action\": \"create\", %s\"cards\": [
                     {\"type\": \"basic\", \"question\": \"2 + 2?\", \"answer\": [\"4\"],
                      \"tags\": [\"math\"]},
                     {\"type\": \"mcq\", \"question\": \"Pick the prime\",
                      \"choices\": [\"4\", \"6\", \"7\"], \"answer\": [\"7\"],
                      \"parathema\": null}]}}"))
      (pcase-let ((`(,error ,result) (gnosis-test-cards--call
                                      (format request "\"dry-run\": true, "))))
        (should-not error)
        (should (equal ["would-create" "would-create"]
                       (vconcat (mapcar (lambda (c) (plist-get c :status))
                                        (plist-get result :cards)))))
        (should (= 0 (gnosis-test-cards--count))))
      (pcase-let ((`(,error ,result) (gnosis-test-cards--call (format request ""))))
        (should-not error)
        (should (eq t (plist-get result :written)))
        (should (= 2 (gnosis-test-cards--count)))
        (should (stringp (aref (plist-get (aref (plist-get result :cards) 0) :ids) 0))))
      (pcase-let ((`(,error ,result) (gnosis-test-cards--call (format request ""))))
        (should-not error)
        (should (equal '("exists" "exists") (gnosis-test-cards--statuses result)))
        (should (= 2 (gnosis-test-cards--count))))
      ;; An invalid card is the tool's ordinary result, not an error.
      (pcase-let ((`(,error ,result)
                   (gnosis-test-cards--call
                    "{\"name\": \"gnosis_cards\", \"arguments\": {\"action\": \"create\", \"cards\": [
                      {\"type\": \"basic\", \"question\": \"Q\", \"answer\": []}]}}")))
        (should-not error)
        (should (eq :false (plist-get result :written)))
        (should (equal '("invalid") (gnosis-test-cards--statuses result))))
      ;; Cards that are not an array are the protocol's invalid-params
      ;; error, raised before the tool runs; an empty array is the tool's.
      (should (equal '(romacs-mcp-protocol-error -32602 "Wrong argument type: cards" nil)
                     (condition-case err
                         (gnosis-test-cards--call
                          "{\"name\": \"gnosis_cards\", \"arguments\": {\"action\": \"create\", \"cards\": {}}}")
                       (romacs-mcp-protocol-error err))))
      (pcase-let ((`(,error ,result)
                   (gnosis-test-cards--call
                    "{\"name\": \"gnosis_cards\", \"arguments\": {\"action\": \"create\", \"cards\": []}}")))
        (should error)
        (should (string-match-p "cards must be an array of 1 to 500" result))))))

(ert-deftest gnosis-test-cards-propose-and-inbox-through-mcp ()
  "The `gnosis_cards' propose and inbox actions stage and inspect drafts without opening DB."
  (let* ((dir (make-temp-file "gnosis-mcp-inbox-" t))
         (gnosis-dir (file-name-as-directory dir))
         (gnosis-db nil)
         (pdf (expand-file-name "Slides.pdf" gnosis-dir)))
    (unwind-protect
        (progn
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (pcase-let ((`(,error ,result)
                       (gnosis-test-cards--call
                        (json-serialize
                         (romacs-mcp--object
                          "name" "gnosis_cards"
                          "arguments" (romacs-mcp--object
                                       "action" "propose"
                                       "drafts" (vector
                                                 (romacs-mcp--object
                                                  "type" "basic"
                                                  "question" "Capital of Greece?"
                                                  "answer" ["Athens"]
                                                  "tags" ["geo"]
                                                  "kind" "lecture"
                                                  "source" pdf
                                                  "page" 4
                                                  "agent" "claude/test"
                                                  "reason" "slide 4"))))))))
            (should-not error)
            (should-not gnosis-db)
            (should (equal "added" (plist-get (aref (plist-get result :results) 0) :status))))
          (pcase-let ((`(,error ,result)
                       (gnosis-test-cards--call
                        "{\"name\": \"gnosis_cards\", \"arguments\": {\"action\": \"inbox\", \"state\": \"pending\"}}")))
            (should-not error)
            (should-not gnosis-db)
            (should (= 1 (plist-get (plist-get result :counts) :pending)))
            (should (= 1 (plist-get result :total)))
            (should (equal "Capital of Greece?"
                           (plist-get (aref (plist-get result :items) 0) :question)))))
      (delete-directory dir t))))

(ert-deftest gnosis-test-cards-propose-rejects-dry-run-without-writing ()
  "Passing unsupported `dry-run' to `gnosis_cards' `propose' errors before writing `inbox.org'."
  (let* ((dir (make-temp-file "gnosis-mcp-propose-dry-" t))
         (gnosis-dir (file-name-as-directory dir))
         (gnosis-db nil)
         (pdf (expand-file-name "Slides.pdf" gnosis-dir)))
    (unwind-protect
        (progn
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (pcase-let ((`(,error ,result)
                       (gnosis-test-cards--call
                        (json-serialize
                         (romacs-mcp--object
                          "name" "gnosis_cards"
                          "arguments" (romacs-mcp--object
                                       "action" "propose"
                                       "dry-run" t
                                       "drafts" (vector
                                                 (romacs-mcp--object
                                                  "type" "basic"
                                                  "question" "Must not write?"
                                                  "answer" ["No"]
                                                  "kind" "lecture"
                                                  "source" pdf
                                                  "page" 1
                                                  "agent" "claude/test"
                                                  "reason" "dry-run test"))))))))
            (should error)
            (should (string-match-p "Unsupported argument.*dry-run" result))
            (should-not gnosis-db)
            (should-not (file-exists-p (expand-file-name "inbox.org" gnosis-dir)))))
      (delete-directory dir t))))

(ert-deftest gnosis-test-cards-fast-validator-skips-org-and-matches-editor ()
  "Clean cards skip Org round-trip while suspect cards match the Org editor exactly."
  (gnosis-test-with-db
    (let ((draft-calls 0)
          (orig-draft (symbol-function 'gnosis-agent-content--draft-themata)))
      (cl-letf (((symbol-function 'gnosis-agent-content--draft-themata)
                 (lambda (&rest args)
                   (cl-incf draft-calls)
                   (apply orig-draft args))))
        (let* ((res (gnosis-agent-content-create gnosis-test-cards--batch))
               (ids (mapcan (lambda (c) (mapcar #'string-to-number (plist-get c :ids)))
                            (plist-get res :cards))))
          (should (eq t (plist-get res :written)))
          (should (= 0 draft-calls))
          ;; Direct Org round-trip agrees that every clean card has zero losses.
          (let ((before (mapcar (lambda (id) (cons id (gnosis-agent-content--kept id))) ids)))
            (should-not (gnosis-agent-content--editor-losses-org ids before)))))
      ;; Structural Org triggers still fall back to exact Org validation.
      (setq draft-calls 0)
      (cl-letf (((symbol-function 'gnosis-agent-content--draft-themata)
                 (lambda (&rest args)
                   (cl-incf draft-calls)
                   (apply orig-draft args))))
        (let ((res (gnosis-agent-content-create
                    (vector
                     (list :type "basic" :question "Q" :answer ["a\n- b"])
                     (list :type "basic" :question "Q\n+ item" :answer ["A"])
                     (list :type "basic" :question "Q\n1) item" :answer ["A"])
                     (list :type "basic" :question "Q\n* Heading" :answer ["A"])
                     (list :type "basic" :question "Q\n| a | b |" :answer ["A"])
                     (list :type "basic" :question "Q\n#+begin_src elisp\n(+ 1 2)\n#+end_src"
                           :answer ["3"])))))
          (should (eq :false (plist-get res :written)))
          (should (> draft-calls 0))
          (should (equal "invalid" (plist-get (aref (plist-get res :cards) 0) :status)))
          (should (equal "invalid" (plist-get (aref (plist-get res :cards) 5) :status))))))))

(ert-deftest gnosis-test-cards-bulk-fetch-preserves-order-duplicates-and-revision ()
  "Bulk fetch matches single-record revisions and preserves order, duplicates, and missing."
  (gnosis-test-with-db
    (let* ((created (gnosis-agent-content-create gnosis-test-cards--batch))
           (all-ids (vconcat (mapcan (lambda (c) (append (plist-get c :ids) nil))
                                     (plist-get created :cards))))
           (query (vector (aref all-ids 2) "999999999" (aref all-ids 0) (aref all-ids 2)))
           (fetched (gnosis-agent-content-fetch query))
           (items (plist-get fetched :items)))
      (should (= 4 (length items)))
      (should (equal (aref all-ids 2) (plist-get (aref items 0) :id)))
      (should (equal "missing" (plist-get (aref items 1) :status)))
      (should (equal (aref all-ids 0) (plist-get (aref items 2) :id)))
      (should (equal (aref items 0) (aref items 3)))
      (dolist (idx '(0 2))
        (let* ((item (aref items idx))
               (num (string-to-number (plist-get item :id))))
          (should (equal (gnosis-agent-content--revision num)
                         (plist-get item :revision))))))))

(ert-deftest gnosis-test-cards-propose-rework-closes-leech-request ()
  "Proposing a rework draft via `gnosis_cards' closes pending leech requests."
  (require 'gnosis-leech)
  (gnosis-test-with-db
    (gnosis-add-thema-fields "basic" "Deltoid nerve?" nil '("axillary") "" '("anatomy")
                             0 nil nil 101)
    (gnosis-leech-request 101)
    (should (equal '(101) (mapcar (lambda (r) (plist-get r :target))
                                  (gnosis-leech-requests))))
    (let ((rev (gnosis-inbox--revision 101)))
      (pcase-let ((`(,error ,result)
                   (gnosis-test-cards--call
                    (json-serialize
                     (romacs-mcp--object
                      "name" "gnosis_cards"
                      "arguments"
                      (romacs-mcp--object
                       "action" "propose"
                       "drafts" (vector
                                 (romacs-mcp--object
                                  "type" "basic"
                                  "question" "Which nerve innervates the deltoid muscle?"
                                  "answer" ["axillary"]
                                  "tags" ["anatomy"]
                                  "kind" "rework-replace"
                                  "target" 101
                                  "target-revision" rev
                                  "agent" "claude/rework"
                                  "reason" "clarify prompt"))))))))
        (should-not error)
        (should (equal "added" (plist-get (aref (plist-get result :results) 0) :status)))
        (should-not (gnosis-leech-requests))))))

(ert-deftest gnosis-test-cards-propose-rework-respects-revision-and-retries ()
  "Stale rework drafts never close newer requests; duplicate retries recover closure."
  (require 'gnosis-leech)
  (gnosis-test-with-db
    (gnosis-add-thema-fields "basic" "Deltoid nerve?" nil '("axillary") "" '("anatomy")
                             0 nil nil 101)
    (let ((old-rev (gnosis-inbox--revision 101)))
      (gnosis-update 'themata '(= keimenon "Deltoid and teres minor nerve?") '(= id 101))
      (let ((new-rev (gnosis-inbox--revision 101)))
        (should-not (equal old-rev new-rev))
        (gnosis-leech-request 101)
        (let ((stale-payload
               (json-serialize
                (romacs-mcp--object
                 "name" "gnosis_cards"
                 "arguments"
                 (romacs-mcp--object
                  "action" "propose"
                  "drafts" (vector
                            (romacs-mcp--object
                             "type" "basic"
                             "question" "Stale prompt?"
                             "answer" ["axillary"]
                             "tags" ["anatomy"]
                             "kind" "rework-replace"
                             "target" 101
                             "target-revision" old-rev
                             "agent" "claude/rework"
                             "reason" "stale"))))))
              (fresh-payload
               (json-serialize
                (romacs-mcp--object
                 "name" "gnosis_cards"
                 "arguments"
                 (romacs-mcp--object
                  "action" "propose"
                  "drafts" (vector
                            (romacs-mcp--object
                             "type" "basic"
                             "question" "Fresh deltoid prompt?"
                             "answer" ["axillary"]
                             "tags" ["anatomy"]
                             "kind" "rework-replace"
                             "target" 101
                             "target-revision" new-rev
                             "agent" "claude/rework"
                             "reason" "fresh")))))))
          ;; Stale revision must leave the newer request open.
          (pcase-let ((`(,err ,res) (gnosis-test-cards--call stale-payload)))
            (should-not err)
            (should (equal "added" (plist-get (aref (plist-get res :results) 0) :status)))
            (should (equal (list new-rev)
                           (mapcar (lambda (r) (plist-get r :revision))
                                   (gnosis-leech-requests)))))
          ;; Simulate draft written while request closure failed; duplicate retry closes it.
          (cl-letf (((symbol-function 'gnosis-leech--close-requests) #'ignore))
            (pcase-let ((`(,err ,res) (gnosis-test-cards--call fresh-payload)))
              (should-not err)
              (should (equal "added" (plist-get (aref (plist-get res :results) 0) :status)))
              (should (gnosis-leech-requests))))
          (pcase-let ((`(,err ,res) (gnosis-test-cards--call fresh-payload)))
            (should-not err)
            (should (equal "duplicate" (plist-get (aref (plist-get res :results) 0) :status)))
            (should-not (gnosis-leech-requests)))
          ;; If drafts were rejected before a duplicate retry, a new request stays open.
          (while-let ((text (gnosis-inbox--read (gnosis-inbox-file)))
                      (draft (seq-find (lambda (e)
                                         (and (eq (plist-get e :state) 'pending)
                                              (eql (plist-get e :target) 101)))
                                       (gnosis-inbox-parse text))))
            (gnosis-inbox--replace-entry (gnosis-inbox-file) (gnosis-inbox--hash text) draft
                                         (gnosis-inbox--ledger-text draft 'rejected)))
          (gnosis-leech-request 101)
          (should (gnosis-leech-requests))
          (pcase-let ((`(,err ,res) (gnosis-test-cards--call fresh-payload)))
            (should-not err)
            (should (equal "duplicate" (plist-get (aref (plist-get res :results) 0) :status)))
            (should (gnosis-leech-requests))))))))

(ert-deftest gnosis-test-cards-inbox-write-lock-serializes-rejection-and-closure ()
  "Kernel flock serializes rejection vs closure and recovers immediately after SIGKILL."
  (require 'gnosis-leech)
  (gnosis-test-with-db
    (gnosis-add-thema-fields "basic" "Deltoid nerve?" nil '("axillary") "" '("anatomy")
                             0 nil nil 101)
    (gnosis-leech-request 101)
    (let* ((rev (gnosis-inbox--revision 101))
           (file (gnosis-inbox-file))
           (lock (gnosis-inbox--lock-file file))
           (payload (json-serialize
                     (romacs-mcp--object
                      "name" "gnosis_cards"
                      "arguments"
                      (romacs-mcp--object
                       "action" "propose"
                       "drafts" (vector
                                 (romacs-mcp--object
                                  "type" "basic"
                                  "question" "Which nerve innervates the deltoid?"
                                  "answer" ["axillary"]
                                  "tags" ["anatomy"]
                                  "kind" "rework-replace"
                                  "target" 101
                                  "target-revision" rev
                                  "agent" "claude/rework"
                                  "reason" "clarify")))))))
      ;; Stage draft while leaving the request open.
      (cl-letf (((symbol-function 'gnosis-leech--close-requests) #'ignore))
        (gnosis-test-cards--call payload))
      ;; Interleaving 1: a concurrent rejection commits right before the retry
      ;; enters the locked replace -> hash mismatch aborts without restoring
      ;; the rejected draft or closing the request.
      (let* ((snap (gnosis-inbox--read file))
             (entries (gnosis-inbox-parse snap))
             (draft (seq-find (lambda (e) (eq (plist-get e :state) 'pending)) entries))
             (req (seq-find (lambda (e) (eq (plist-get e :state) 'requested)) entries))
             (injected nil)
             (orig-replace (symbol-function 'romacs-file-replace-if-unchanged)))
        (cl-letf (((symbol-function 'romacs-file-replace-if-unchanged)
                   (lambda (f tmp exp lk)
                     (unless injected
                       (setq injected t)
                       (gnosis-inbox--replace-entry
                        file (gnosis-inbox--hash snap) draft
                        (gnosis-inbox--ledger-text draft 'rejected)))
                     (funcall orig-replace f tmp exp lk))))
          (should-error
           (gnosis-inbox--replace-entry
            file (gnosis-inbox--hash snap) req
            (gnosis-inbox--ledger-text req 'proposed))
           :type 'user-error))
        (let ((after (gnosis-inbox-parse (gnosis-inbox--read file))))
          (should (eq 'rejected
                      (plist-get (seq-find (lambda (e)
                                             (equal (plist-get e :key) (plist-get draft :key)))
                                           after)
                                 :state)))
          (should (eq 'requested
                      (plist-get (seq-find (lambda (e)
                                             (equal (plist-get e :key) (plist-get req :key)))
                                           after)
                                 :state)))))
      ;; Interleaving 2: a separate OS process holds the sibling lockfile
      ;; (flock(2); Windows msvcrt byte-range lock); a concurrent write times
      ;; out cleanly, then succeeds as soon as the lock holder is hard-killed
      ;; with SIGKILL/TerminateProcess (no stale lock).
      (let* ((snap (gnosis-inbox--read file))
             (out "")
             (holder (if (eq system-type 'windows-nt)
                         (concat "import msvcrt, sys, time\n"
                                 "f = open(sys.argv[1], 'a+b')\nf.seek(0)\n"
                                 "msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)\n"
                                 "print('LOCKED', flush=True)\ntime.sleep(60)\n")
                       "import fcntl, sys, time; f=open(sys.argv[1],'a+'); fcntl.flock(f, fcntl.LOCK_EX); print('LOCKED', flush=True); time.sleep(60)"))
             (proc (make-process
                    :name "gnosis-lock-holder"
                    :command (list "python3" "-c" holder lock)
                    :filter (lambda (_p chunk) (setq out (concat out chunk)))
                    :noquery t)))
        (unwind-protect
            (progn
              (let ((deadline (+ (float-time) 5.0)))
                (while (and (not (string-search "LOCKED" out))
                            (< (float-time) deadline))
                  (accept-process-output proc 0.05)))
              (should (string-search "LOCKED" out))
              (let ((gnosis-inbox-lock-timeout 0.05))
                (should-error
                 (gnosis-inbox--write file (gnosis-inbox--hash snap) (concat snap "\n"))
                 :type 'user-error))
              (should (equal snap (gnosis-inbox--read file)))
              ;; Hard-kill lock holder with SIGKILL; kernel releases flock(2).
              (signal-process proc 9)
              (let ((deadline (+ (float-time) 5.0)))
                (while (and (process-live-p proc) (< (float-time) deadline))
                  (accept-process-output proc 0.05)))
              (should-not (process-live-p proc))
              ;; Second writer commits immediately even though the lockfile remains.
              (should (file-exists-p lock))
              (gnosis-inbox--write file (gnosis-inbox--hash snap) (concat snap "\n"))
              (should (equal (concat snap "\n") (gnosis-inbox--read file))))
          (when (process-live-p proc)
            (ignore-errors (signal-process proc 9)))))
      ;; Relative paths resolve against Lisp `default-directory', not process CWD.
      (let* ((sub (make-temp-file "gnosis-rel-" t))
             (default-directory (file-name-as-directory sub))
             (target (expand-file-name "rel.org" sub))
             (tmp (expand-file-name "rel.tmp" sub))
             (rel-lock (expand-file-name ".rel.lock" sub)))
        (unwind-protect
            (progn
              (write-region "v1\n" nil target nil 'silent)
              (write-region "v2\n" nil tmp nil 'silent)
              (should (eq t (romacs-file-replace-if-unchanged
                             "rel.org" "rel.tmp" (gnosis-inbox--hash "v1\n") ".rel.lock")))
              (should (equal "v2\n" (gnosis-inbox--read target)))
              (should (file-exists-p rel-lock)))
          (delete-directory sub t))))))

(provide 'gnosis-test-agent-cards)
;;; gnosis-test-agent-cards.el ends here
