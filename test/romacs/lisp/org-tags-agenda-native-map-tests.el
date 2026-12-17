;;; org-tags-agenda-native-map-tests.el --- ERT tests for native Org tags & agenda cache-map -*- lexical-binding: t; -*-

;;; Commentary:
;; Verifies GNU compatibility, explicit expected results, zero-cache
;; preservation, headline parser edge cases, and unsafe-case fallbacks for
;; `org-get-buffer-tags', `org-agenda-get-deadlines', and
;; `org-agenda-get-scheduled' under native read-only cache-map.

;;; Code:

(require 'ert)
(require 'org)
(require 'org-agenda)
(require 'org-habit)

(defvar date)
(defvar org-romacs-native-engine)

(defun org-tags-agenda-test--tags-run (text native &optional setup)
  "Collect `org-get-buffer-tags' on TEXT with NATIVE toggle and SETUP."
  (let ((org-romacs-native-engine native))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (when setup (funcall setup))
      (list (org-get-buffer-tags)
            (org-with-base-buffer nil org-element--cache-size)
            (and (fboundp 'org-romacs-engine--skip-cache-hooks-p)
                 (org-with-base-buffer nil
                   (org-romacs-engine--skip-cache-hooks-p)))))))

(defun org-tags-agenda-test--sorted-tags (tags)
  "Return sorted list of tag name strings from TAGS table."
  (sort (mapcar #'car tags) #'string<))

(defun org-tags-agenda-test--check-tags (text expected &optional expect-zero setup)
  "Assert `org-get-buffer-tags' on TEXT matches EXPECTED and Elisp oracle."
  (let ((oracle (org-tags-agenda-test--tags-run text nil setup))
        (native (org-tags-agenda-test--tags-run text t setup)))
    (should (equal (car native) (car oracle)))
    (should (equal (org-tags-agenda-test--sorted-tags (car native)) expected))
    (when (and expect-zero (fboundp 'romacs-org--headlines))
      (should (zerop (nth 1 native)))
      (should (nth 2 native)))
    native))

(defun org-tags-agenda-test--item-sig (item)
  "Return comparable signature tuple for agenda string ITEM."
  (let ((mk (get-text-property 0 'org-marker item))
        (hd (get-text-property 0 'org-hd-marker item)))
    (list (substring-no-properties item)
          (and (markerp mk) (marker-position mk))
          (and (markerp hd) (marker-position hd))
          (get-text-property 0 'type item)
          (get-text-property 0 'todo-state item)
          (get-text-property 0 'ts-date item)
          (get-text-property 0 'priority item)
          (get-text-property 0 'urgency item)
          (get-text-property 0 'effort item)
          (get-text-property 0 'effort-minutes item)
          (get-text-property 0 'warntime item)
          (get-text-property 0 'face item)
          (get-text-property 0 'org-category item))))

(defun org-tags-agenda-test--agenda-run (file target-date fn native &optional setup)
  "Run agenda FN on FILE for TARGET-DATE with NATIVE toggle and SETUP."
  (let ((org-romacs-native-engine native)
        (buf (find-file-noselect file)))
    (unwind-protect
        (with-current-buffer buf
          (org-mode)
          (when setup (funcall setup))
          (let ((org-agenda-buffer-name "*Org Agenda*")
                (org-prefix-format-compiled '(nil ""))
                (case-fold-search nil)
                (date target-date))
            (list (mapcar #'org-tags-agenda-test--item-sig (funcall fn))
                  (org-with-base-buffer nil org-element--cache-size)
                  (and (fboundp 'org-romacs-engine--skip-cache-hooks-p)
                       (org-with-base-buffer nil
                         (org-romacs-engine--skip-cache-hooks-p))))))
      (kill-buffer buf))))

(defun org-tags-agenda-test--check-agenda (text target-date fn expected-count &optional expect-zero setup)
  "Assert native agenda FN matches Elisp oracle and EXPECTED-COUNT."
  (let ((tmp (make-temp-file "romacs-ag-compat-" nil ".org")))
    (unwind-protect
        (progn
          (with-temp-file tmp (insert text))
          (let ((oracle (org-tags-agenda-test--agenda-run tmp target-date fn nil setup))
                (native (org-tags-agenda-test--agenda-run tmp target-date fn t setup)))
            (should (equal (car native) (car oracle)))
            (should (= (length (car native)) expected-count))
            (when (and expect-zero (fboundp 'romacs-org--headlines))
              (should (zerop (nth 1 native)))
              (should (nth 2 native)))
            native))
      (delete-file tmp))))

(defun org-tags-agenda-test--headline-props (text native)
  "Return key headline properties of first headline in TEXT under NATIVE."
  (let ((org-romacs-native-engine native)
        (case-fold-search nil))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (let ((el (org-element-at-point (point-min))))
        (list :todo (org-element-property :todo-keyword el)
              :type (org-element-property :todo-type el)
              :prio (org-element-property :priority el)
              :cmt (org-element-property :commentedp el)
              :raw (org-element-property :raw-value el)
              :tags (org-element-property :tags el))))))

(defun org-tags-agenda-test--check-headline (text expected)
  "Assert first headline in TEXT matches EXPECTED and Elisp oracle."
  (let ((oracle (org-tags-agenda-test--headline-props text nil))
        (native (org-tags-agenda-test--headline-props text t)))
    (should (equal native expected))
    (should (equal native oracle))))

(ert-deftest org-tags-native-map-parity-and-empty-cache ()
  "Verify `org-get-buffer-tags' explicit results and zero cache population."
  (dolist (case '(("" nil)
                  ("* Empty\n** Child\n" nil)
                  ("#+filetags: :root:abc:\n" ("abc" "root"))
                  ("#+filetags: :root:abc:\n* B :bar:abc:\n** C :baz:\n" ("abc" "bar" "baz" "root"))
                  ("* :onlytag:\n** :two:tags:\n" ("onlytag" "tags" "two"))
                  ("* TODO :todotag:\n* DONE :donetag:\n* COMMENT :cmttag:\n* [#A] :priotag:\n"
                   ("cmttag" "donetag" "priotag" "todotag"))
                  ("* Title\t:tabsep:\n* Trail :trail:   \n" ("tabsep" "trail"))
                  ("* Special :a_b:@home:#1:100%:\n" ("#1" "100%" "@home" "a_b"))
                  ("* Α :α:β:\n** Β :日本語:café:\n" ("café" "α" "β" "日本語"))
                  ("* A :no:end\n** B :valid:tag:here:\n" ("here" "tag" "valid"))
                  ("* Real :real:\n#+begin_src org\n* Fake :fake:\n#+end_src\n" ("fake" "real"))
                  ("* Real :real:\n#+begin_quote\n* Quote :qtag:\n#+end_quote\n" ("qtag" "real"))))
    (org-tags-agenda-test--check-tags (car case) (cadr case) t)))

(ert-deftest org-tags-native-map-consecutive-colons ()
  "Verify `:work::home:', `:::', `::', and `::empty::' match GNU Org tags."
  (org-tags-agenda-test--check-headline
   "* Task :work::home:\n"
   '(:todo nil :type nil :prio nil :cmt nil :raw "Task" :tags ("work" "" "home")))
  (org-tags-agenda-test--check-tags "* Task :work::home:\n" '("" "home" "work") t)
  (org-tags-agenda-test--check-tags "* :work::home:\n" '("" "home" "work") t)
  (org-tags-agenda-test--check-tags "* Task :::\n" '("") t)
  (org-tags-agenda-test--check-tags "* Task ::\n" nil t)
  (org-tags-agenda-test--check-tags "* Task ::empty::\n" '("" "empty") t))

(ert-deftest org-tags-native-map-narrowing-and-indirect-buffer ()
  "Verify `org-get-buffer-tags' on narrowed and narrowed indirect buffers."
  (org-tags-agenda-test--check-tags
   "* A :a:\n* B :b:\n* C :c:\n" '("a" "b") t
   (lambda ()
     (goto-char (point-min))
     (search-forward "* B")
     (narrow-to-region (line-beginning-position) (line-end-position))))
  (with-temp-buffer
    (insert "* A :a:\n* B :b:\n* C :c:\n")
    (org-mode)
    (let ((base (current-buffer))
          (ind (make-indirect-buffer (current-buffer)
                                     (generate-new-buffer-name "*org-ind-tags*")
                                     t)))
      (unwind-protect
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "* B")
            (narrow-to-region (line-beginning-position) (line-end-position))
            (let ((org-romacs-native-engine t))
              (should (equal (org-tags-agenda-test--sorted-tags (org-get-buffer-tags))
                             '("a" "b")))
              (when (fboundp 'romacs-org--headlines)
                (should (zerop (with-current-buffer base org-element--cache-size)))
                (should (with-current-buffer base
                          (org-romacs-engine--skip-cache-hooks-p))))))
        (kill-buffer ind)))))

(ert-deftest org-tags-native-map-safe-fallbacks ()
  "Verify `org-get-buffer-tags' falls back cleanly on unsupported syntax/modes."
  (org-tags-agenda-test--check-tags
   ":PROPERTIES:\n:ID: top\n:END:\n* A :one:\n* B :one:two:\n" '("one" "two"))
  (org-tags-agenda-test--check-tags
   "* A :a:\n*** B :b:\n" '("a" "b")
   nil (lambda () (setq-local org-odd-levels-only t)))
  (org-tags-agenda-test--check-tags
   "* A :a:\n* B :b:\n" '("a" "b")
   nil (lambda () (setq-local org-element--cache-map-statistics t)))
  (org-tags-agenda-test--check-tags
   "* A :a:\n* B :b:\n" '("a" "b")
   nil (lambda () (set-buffer-multibyte nil)))
  (org-tags-agenda-test--check-tags
   "* A :a:\n* B :b:\n" '("a" "b")
   t (lambda () (setq-local org-element-use-cache nil)))
  (org-tags-agenda-test--check-tags
   "* SKIP :s:\n* COMMENT :c:\n" '("c" "s")
   nil (lambda () (setq-local org-comment-string "SKIP")))
  (org-tags-agenda-test--check-tags
   "* A :a:\n*** B :b:\n" '("a" "b")
   nil (lambda () (setq-local org-outline-regexp-bol "^\\*\\{1,2\\} "))))

(ert-deftest org-agenda-native-map-numeric-priority-and-tabs ()
  "Verify numeric `[#1]' COMMENT priorities and tab-before-DONE parsing."
  (dolist (case '(("* [#1] COMMENT Task\n"
                   (:todo nil :type nil :prio 1 :cmt t :raw "Task" :tags nil))
                  ("* [#0] COMMENT Zero\n"
                   (:todo nil :type nil :prio 0 :cmt t :raw "Zero" :tags nil))
                  ("* [#64] COMMENT Max\n"
                   (:todo nil :type nil :prio 64 :cmt t :raw "Max" :tags nil))
                  ("* [#65] COMMENT Over\n"
                   (:todo nil :type nil :prio nil :cmt nil :raw "[#65] COMMENT Over" :tags nil))
                  ("* [#1]  COMMENT TwoSpaces\n"
                   (:todo nil :type nil :prio 1 :cmt nil :raw "COMMENT TwoSpaces" :tags nil))
                  ("* [#1]\tCOMMENT Tab\n"
                   (:todo nil :type nil :prio 1 :cmt nil :raw "COMMENT Tab" :tags nil))
                  ("* [#1]COMMENT Tight\n"
                   (:todo nil :type nil :prio 1 :cmt t :raw "Tight" :tags nil))
                  ("* [#1]:tag:\n"
                   (:todo nil :type nil :prio 1 :cmt nil :raw ":tag:" :tags nil))
                  ("* [#1] :tag:\n"
                   (:todo nil :type nil :prio 1 :cmt nil :raw "" :tags ("tag")))
                  ("* \tDONE TabDone\n"
                   (:todo "DONE" :type done :prio nil :cmt nil :raw "TabDone" :tags nil))
                  ("* DONE\tNotDone\n"
                   (:todo nil :type nil :prio nil :cmt nil :raw "DONE\tNotDone" :tags nil))
                  ("* DONE \t[#1] COMMENT Chain\n"
                   (:todo "DONE" :type done :prio 1 :cmt t :raw "Chain" :tags nil))
                  ("* COMMENT\tNotCmt\n"
                   (:todo nil :type nil :prio nil :cmt nil :raw "COMMENT\tNotCmt" :tags nil))
                  ("* COMMENT \tIsCmt\n"
                   (:todo nil :type nil :prio nil :cmt t :raw "IsCmt" :tags nil))))
    (org-tags-agenda-test--check-headline (car case) (cadr case))))

(ert-deftest org-agenda-native-map-priority-tab-and-indent-agenda ()
  "Verify numeric priority COMMENT skip, tab-DONE skip, and 256+ space planning."
  (let ((today '(12 17 2026)))
    (org-tags-agenda-test--check-agenda
     "* [#1] COMMENT Hidden\nDEADLINE: <2026-12-17 Thu>\n* Visible\nDEADLINE: <2026-12-17 Thu>\n"
     today #'org-agenda-get-deadlines 1 t)
    (org-tags-agenda-test--check-agenda
     "* \tDONE TabDone\nDEADLINE: <2026-12-17 Thu>\n* DONE\tPlain\nDEADLINE: <2026-12-17 Thu>\n"
     today (lambda ()
             (let ((org-agenda-skip-deadline-if-done t))
               (org-agenda-get-deadlines)))
     1 t)
    (let* ((res (org-tags-agenda-test--check-agenda
                 (concat "* Ind256\n" (make-string 256 ?\s) "DEADLINE: <2026-12-17 Thu>\n"
                         "* Ind250\n" (make-string 250 ?\s) "DEADLINE: <2026-12-17 Thu>\n")
                 today #'org-agenda-get-deadlines 2 t))
           (texts (mapcar #'car (car res))))
      (should (equal texts '("Ind256" "Ind250"))))
    (let* ((res (org-tags-agenda-test--check-agenda
                 (concat "* Ind300\n" (make-string 300 ?\s) "SCHEDULED: <2026-12-17 Thu>\n"
                         (make-string 300 ?\s) ":PROPERTIES:\n:Effort: 0:45\n:END:\n")
                 today #'org-agenda-get-scheduled 1 t))
           (sig (caar res)))
      (should (equal (car sig) "Ind300"))
      (should (equal (nth 8 sig) "0:45")))))

(ert-deftest org-agenda-native-map-deadlines-and-scheduled-parity ()
  "Verify deadline and scheduled planning parity and zero Elisp cache growth."
  (cl-letf* ((today '(12 17 2026))
             ((symbol-function 'org-today)
              (lambda () (calendar-absolute-from-gregorian today))))
    (org-tags-agenda-test--check-agenda
     (concat "#+TODO: NEXT(n) WAIT(w) | DONE(d)\n"
             "* NEXT A :work:\nDEADLINE: <2026-12-17 Thu>\n"
             "* WAIT B\nDEADLINE: <2026-12-19 Sat 10:30>\n"
             "* DONE C\nDEADLINE: <2026-12-17 Thu>\n"
             "* Inactive\nDEADLINE: [2026-12-17 Thu]\n"
             "* Range\nDEADLINE: <2026-12-17 Thu>--<2026-12-19 Sat>\n"
             "* Εργασία :ετικέτα:\n\tDEADLINE: <2026-12-17 Thu>")
     today #'org-agenda-get-deadlines 5 t)
    (org-tags-agenda-test--check-agenda
     "* TODO A\nDEADLINE: <2026-12-17 Thu>\n* TODO B\nDEADLINE: <2026-12-17 Thu 14:00>\n"
     today (lambda () (org-agenda-get-deadlines t)) 1 t)
    (org-tags-agenda-test--check-agenda
     (concat "* TODO A :home:\nSCHEDULED: <2026-12-17 Thu>\n"
             "* TODO B\nSCHEDULED: <2026-12-15 Tue 09:00>\n"
             "* TODO C\nSCHEDULED: <2026-12-20 Sun>\n"
             "* TODO Both1\nSCHEDULED: <2026-12-17 Thu> DEADLINE: <2026-12-18 Fri>\n"
             "* DONE Both2\nCLOSED: [2026-12-16 Wed] DEADLINE: <2026-12-17 Thu>\n")
     today (lambda () (append (org-agenda-get-deadlines) (org-agenda-get-scheduled))) 5 t)
    (org-tags-agenda-test--check-agenda
     "* TODO A\nSCHEDULED: <2026-12-17 Thu>\n* TODO B\nSCHEDULED: <2026-12-17 Thu 09:00>\n"
     today (lambda () (org-agenda-get-scheduled nil t)) 1 t)
    (org-tags-agenda-test--check-agenda
     "* TODO A\nDEADLINE: <2026-12-17 Thu>\n* TODO B\nSCHEDULED: <2026-12-17 Thu>\n"
     today (lambda ()
             (org-agenda-get-day-entries buffer-file-name date :deadline :scheduled))
     2 t)))

(defun org-tags-agenda-test--agenda-list-run (file native)
  "Run 7-day `org-agenda-list' on FILE under NATIVE toggle."
  (let ((org-romacs-native-engine native)
        (org-agenda-files (list file))
        (org-prefix-format-compiled org-prefix-format-compiled)
        (inhibit-message t)
        (buf (find-file-noselect file)))
    (unwind-protect
        (progn
          (save-window-excursion (org-agenda-list nil "2026-12-17" 7))
          (list (with-current-buffer "*Org Agenda*"
                  (buffer-substring-no-properties (point-min) (point-max)))
                (with-current-buffer buf org-element--cache-size)
                (and (fboundp 'org-romacs-engine--skip-cache-hooks-p)
                     (with-current-buffer buf
                       (org-romacs-engine--skip-cache-hooks-p)))))
      (when (get-buffer "*Org Agenda*") (kill-buffer "*Org Agenda*"))
      (kill-buffer buf))))

(ert-deftest org-agenda-native-map-agenda-list-parity-and-empty-cache ()
  "Verify full 7-day `org-agenda-list' parity and zero Elisp cache growth."
  (let ((tmp (make-temp-file "romacs-aglist-compat-" nil ".org")))
    (unwind-protect
        (progn
          (with-temp-file tmp
            (insert "* TODO Task1 :work:\nDEADLINE: <2026-12-17 Thu>\n"
                    "* TODO Task2 :home:\nSCHEDULED: <2026-12-17 Thu>\n"
                    "* Event\n<2026-12-17 Thu 10:00>\n"))
          (let ((oracle (org-tags-agenda-test--agenda-list-run tmp nil))
                (native (org-tags-agenda-test--agenda-list-run tmp t)))
            (should (equal (car native) (car oracle)))
            (should (string-match-p "Task1" (car native)))
            (should (string-match-p "Task2" (car native)))
            (when (fboundp 'romacs-org--headlines)
              (should (zerop (nth 1 native)))
              (should (nth 2 native)))))
      (delete-file tmp))))

(ert-deftest org-agenda-native-map-fake-planning-archive-comment-and-narrowing ()
  "Verify fake planning text, archive/comment trees, and narrowing parity."
  (let ((today '(12 17 2026)))
    (org-tags-agenda-test--check-agenda
     (concat "DEADLINE: <2026-12-17 Thu>\n* DEADLINE: <2026-12-17 Thu>\n"
             "* Body\nProse DEADLINE: <2026-12-17 Thu>\n"
             "#+begin_src org\n* Fake\nDEADLINE: <2026-12-17 Thu>\n#+end_src\n"
             "* Blank\n   \nDEADLINE: <2026-12-17 Thu>\n"
             "* Prop\n:PROPERTIES:\n:DEADLINE: <2026-12-17 Thu>\n:END:\n"
             "* Real\n  DEADLINE: <2026-12-17 Thu>\n")
     today #'org-agenda-get-deadlines 2 t)
    (org-tags-agenda-test--check-agenda
     (concat "* Archived :ARCHIVE:\nDEADLINE: <2026-12-17 Thu>\n** Child\nDEADLINE: <2026-12-17 Thu>\n"
             "* COMMENT Ignored\nDEADLINE: <2026-12-17 Thu>\n** Sub\nDEADLINE: <2026-12-17 Thu>\n"
             "* Parent :ARCHIVE:\n** ChildOnly\nDEADLINE: <2026-12-17 Thu>\n"
             "* Visible\nDEADLINE: <2026-12-17 Thu>\n")
     today #'org-agenda-get-deadlines 1 t)
    (org-tags-agenda-test--check-agenda
     "* H1\nDEADLINE: <2026-12-17 Thu>\n* H2\nDEADLINE: <2026-12-17 Thu>\n* H3\nDEADLINE: <2026-12-17 Thu>\n"
     today #'org-agenda-get-deadlines 1 t
     (lambda ()
       (goto-char (point-min))
       (forward-line 1)
       (narrow-to-region (point)
                         (save-excursion (search-forward "* H3") (line-beginning-position)))))
    (org-tags-agenda-test--check-agenda
     "* Parent :ARCHIVE:\n** Sub\nDEADLINE: <2026-12-17 Thu>\n* Next\nDEADLINE: <2026-12-17 Thu>\n"
     today #'org-agenda-get-deadlines 0 t
     (lambda ()
       (goto-char (point-min))
       (search-forward "** Sub")
       (narrow-to-region (line-beginning-position)
                         (save-excursion (search-forward "* Next") (line-beginning-position)))))))

(ert-deftest org-agenda-native-map-diary-habits-inheritance-and-options ()
  "Verify diary sexps, habits, inherited properties/tags, and agenda skip options."
  (cl-letf* ((today '(12 17 2026))
             ((symbol-function 'org-today)
              (lambda () (calendar-absolute-from-gregorian today))))
    (org-tags-agenda-test--check-agenda
     "* Diary\nDEADLINE: <%%(diary-date 12 17 2026)>\n* Normal\nDEADLINE: <2026-12-17 Thu>\n"
     today #'org-agenda-get-deadlines 2 t)
    (org-tags-agenda-test--check-agenda
     (concat "* TODO Exercise\nSCHEDULED: <2026-12-17 Thu .+1d>\n"
             ":PROPERTIES:\n:STYLE: habit\n:END:\n"
             ":LOGBOOK:\n- State \"DONE\" from \"TODO\" [2026-12-16 Wed 08:00]\n:END:\n")
     today #'org-agenda-get-scheduled 1 t)
    (let* ((res (org-tags-agenda-test--check-agenda
                 (concat "#+category: filecat\n#+filetags: :ftag:\n"
                         "* Parent :ptag:\n:PROPERTIES:\n:CATEGORY: pcat\n:APPT_WARNTIME: 20\n:END:\n"
                         "** TODO Child :ctag:\nDEADLINE: <2026-12-17 Thu 10:00>\n"
                         ":PROPERTIES:\n:Effort: 1:00\n:END:\n")
                 today (lambda ()
                         (let ((org-use-property-inheritance t))
                           (org-agenda-get-deadlines)))
                 1 t))
           (sig (caar res)))
      (should (equal (nth 8 sig) "1:00"))
      (should (equal (nth 10 sig) "20"))
      (should (equal (nth 12 sig) "pcat")))
    (org-tags-agenda-test--check-agenda
     "* TODO Same\nSCHEDULED: <2026-12-17 Thu> DEADLINE: <2026-12-17 Thu>\n"
     today (lambda ()
             (let ((org-agenda-skip-scheduled-if-deadline-is-shown t)
                   (dls (org-agenda-get-deadlines)))
               (org-agenda-get-scheduled dls)))
     0 t)
    (org-tags-agenda-test--check-agenda
     "* TODO Rep\nSCHEDULED: <2026-12-10 Thu +1d> DEADLINE: <2026-12-15 Tue>\n"
     today (lambda ()
             (let ((org-agenda-skip-scheduled-repeats-after-deadline t))
               (org-agenda-get-scheduled)))
     0 t)))

(ert-deftest org-agenda-planning-windows-retain-org-date-semantics ()
  "Compare reordered dates, warning and delay cookies, and repeaters with Org."
  (let* ((today '(6 5 2035))
         (absolute (calendar-absolute-from-gregorian today))
         (org-deadline-past-days 5)
         (org-deadline-warning-days 3)
         (org-scheduled-past-days 5)
         (org-agenda-show-future-repeats t))
    (cl-letf (((symbol-function 'org-today) (lambda () absolute)))
      (org-tags-agenda-test--check-agenda
       (concat "* Far\nDEADLINE: <2045-06-08 Thu>\n"
               "* Cookie\nDEADLINE: <2035-07-01 Sun -4w>\n"
               "* Boundary\nDEADLINE: <2035-06-08 Fri>\n"
               "* Late\nDEADLINE: <2035-05-31 Thu>\n"
               "* Old\nDEADLINE: <2001-06-01 Fri>\n")
       today #'org-agenda-get-deadlines 3 t)
      (org-tags-agenda-test--check-agenda
       (concat "* Past\nSCHEDULED: <2035-05-31 Thu>\n"
               "* Delayed\nSCHEDULED: <2035-06-03 Sun --4d>\n"
               "* Future\nSCHEDULED: <2045-06-08 Thu>\n")
       today #'org-agenda-get-scheduled 1 t)
      (org-tags-agenda-test--check-agenda
       (concat "* Repeat\nSCHEDULED: <2035-06-04 Mon +1d>\n"
               "* Same\nDEADLINE: <2045-06-08 Thu> SCHEDULED: <2035-06-08 Fri>\n"
               "* Diary\nSCHEDULED: <%%(diary-date 6 8 2035)>\n")
       '(6 8 2035) #'org-agenda-get-scheduled 3 t))))

(ert-deftest org-agenda-planning-index-respects-search-end ()
  (with-temp-buffer
    (insert "* First\n* Later\nDEADLINE: <2035-06-05 Tue>\n")
    (org-mode)
    (let ((window [nil 1 1000000]))
      (should (org-romacs-engine--next-planning-heading 1 (point-max) "DEADLINE:" window))
      (should-not (org-romacs-engine--next-planning-heading 1 5 "DEADLINE:" window)))))

(ert-deftest org-agenda-planning-index-follows-edits ()
  "Repair edited planning dates, shifted headings, and the final line."
  (skip-unless (fboundp 'romacs-org--next-planning))
  (with-temp-buffer
    (insert "* Ω\nDEADLINE: <2000-06-05 Mon>\n* Last\nDEADLINE: <2035-06-05 Tue>")
    (org-mode)
    (setq-local buffer-file-name (expand-file-name "planning.org" temporary-file-directory))
    (let ((date '(6 5 2035))
          (org-prefix-format-compiled '(nil ""))
          (case-fold-search nil))
      (cl-flet ((titles () (mapcar #'substring-no-properties (org-agenda-get-deadlines))))
        (should (equal (titles) '("Last")))
        (goto-char (point-min))
        (search-forward "2000")
        (replace-match "2035")
        (goto-char (point-min))
        (insert "* Before\n")
        (should (equal (titles) '("Ω" "Last")))
        (goto-char (point-max))
        (delete-region (line-beginning-position) (point-max))
        (should (equal (titles) '("Ω")))
        (should (zerop org-element--cache-size))))))

(ert-deftest org-agenda-native-map-avoids-unsafe-cases ()
  "Verify agenda planning avoids native cache-map for custom skip functions and keywords."
  (let ((today '(12 17 2026))
        (doc "* H1\nDEADLINE: <2026-12-17 Thu>\n* H2\nDEADLINE: <2026-12-17 Thu>\n")
        (sdoc "* H1\nSCHEDULED: <2026-12-17 Thu>\n* H2\nSCHEDULED: <2026-12-17 Thu>\n")
        (cached-skip (lambda ()
                       (when (org-element-at-point nil 'cached-only)
                         (org-entry-end-position)))))
    (should (org-agenda--read-only-cache-map-p))
    (dolist (pair '((org-agenda-skip-function . ignore)
                    (org-agenda-skip-function-global . ignore)
                    (org-deadline-string . "DUE:")
                    (org-scheduled-string . "SCHED:")
                    (org-closed-string . "DONE_AT:")
                    (org-comment-string . "SKIP")
                    (org-element-comment-string . "SKIP")
                    (org-element--headline-comment-re . "SKIP\\(?: \\|$\\)")
                    (org-outline-regexp-bol . "^\\*\\{1,2\\} ")))
      (cl-progv (list (car pair)) (list (cdr pair))
        (should-not (org-agenda--read-only-cache-map-p))))
    (org-tags-agenda-test--check-agenda
     doc today (lambda () (let ((org-agenda-skip-function cached-skip))
                            (org-agenda-get-deadlines)))
     0)
    (org-tags-agenda-test--check-agenda
     sdoc today (lambda () (let ((org-agenda-skip-function-global cached-skip))
                             (org-agenda-get-scheduled)))
     0)
    (org-tags-agenda-test--check-agenda
     ":PROPERTIES:\n:ID: top\n:END:\n* H1\nDEADLINE: <2026-12-17 Thu>\n"
     today #'org-agenda-get-deadlines 1)
    (org-tags-agenda-test--check-agenda
     doc today #'org-agenda-get-deadlines 2
     nil (lambda () (setq-local org-odd-levels-only t)))))

(ert-deftest org-agenda-native-map-custom-comment-and-outline-re ()
  "Verify custom `SKIP' comment string and custom `org-outline-regexp-bol'."
  (let* ((today '(12 17 2026))
         (res (org-tags-agenda-test--check-agenda
               "* SKIP Skipped\nDEADLINE: <2026-12-17 Thu>\n* COMMENT Kept\nDEADLINE: <2026-12-17 Thu>\n"
               today (lambda ()
                       (let ((org-comment-string "SKIP")
                             (org-element-comment-string "SKIP")
                             (org-element--headline-comment-re "SKIP\\(?: \\|$\\)"))
                         (org-agenda-get-deadlines)))
               1))
         (texts (mapcar #'car (car res))))
    (should (equal texts '("COMMENT Kept")))
    (let* ((res2 (org-tags-agenda-test--check-agenda
                  "* Top\nDEADLINE: <2026-12-17 Thu>\n** Sub\nDEADLINE: <2026-12-17 Thu>\n"
                  today (lambda ()
                          (let ((org-outline-regexp-bol "^\\*\\{1,2\\} "))
                            (org-agenda-get-deadlines)))
                  2))
           (texts2 (mapcar #'car (car res2))))
      (should (equal texts2 '("Top" "Sub"))))))

(ert-deftest org-tags-and-agenda-native-map-keeps-edit-fast-after-read ()
  "Verify reading tags and agenda leaves zero cache entries for later edits."
  (skip-unless (fboundp 'romacs-org--headlines))
  (let ((tmp (make-temp-file "romacs-ag-postedit-" nil ".org"))
        (org-romacs-native-engine t)
        (today '(12 17 2026)))
    (unwind-protect
        (progn
          (with-temp-file tmp
            (dotimes (i 128)
              (insert (format "* TODO Heading %d :tag%d:\n" i (mod i 8)))
              (when (zerop (mod i 32))
                (insert "DEADLINE: <2026-12-17 Thu> SCHEDULED: <2026-12-17 Thu>\n"))))
          (let ((buf (find-file-noselect tmp)))
            (unwind-protect
                (with-current-buffer buf
                  (org-mode)
                  (should (= (length (org-get-buffer-tags)) 8))
                  (let ((org-agenda-buffer-name "*Org Agenda*")
                        (case-fold-search nil)
                        (date today))
                    (should (= (length (org-agenda-get-deadlines)) 4))
                    (should (= (length (org-agenda-get-scheduled)) 4)))
                  (should (zerop org-element--cache-size))
                  (should (org-romacs-engine--skip-cache-hooks-p))
                  (goto-char (point-min))
                  (insert " ")
                  (delete-char -1)
                  (should (eq (org-element-type (org-element-at-point (point-max))) 'headline))
                  (should (zerop org-element--cache-size))
                  (should (org-romacs-engine--skip-cache-hooks-p)))
              (kill-buffer buf))))
      (delete-file tmp))))

(defun org-tags-agenda-test--mapped-bounds (text native)
  "Return mapped headline bounds tuples for TEXT under NATIVE toggle."
  (let ((org-romacs-native-engine native))
    (with-temp-buffer
      (insert text)
      (org-mode)
      (let ((org-romacs-engine--read-only-cache-map t))
        (org-element-cache-map
         (lambda (el)
           (list (org-element-property :raw-value el)
                 (org-element-begin el)
                 (org-element-end el)
                 (org-element-contents-begin el)
                 (org-element-contents-end el)
                 (org-element-property :pre-blank el)
                 (org-element-property :post-blank el))))))))

(ert-deftest org-tags-native-map-empty-section-child-bounds ()
  "Verify empty and blank-separated parent sections keep child bounds."
  (let ((cases
         (list (list "* Parent\n** Child\n"
                     '(("Parent" 1 19 10 19 0 0) ("Child" 10 19 nil nil 0 0)))
               (list "* Parent\n\n\n** Child\n"
                     '(("Parent" 1 21 12 21 2 0) ("Child" 12 21 nil nil 0 0)))
               (list (concat "* Parent\n" (make-string 300 ?\n) "** Child\n")
                     '(("Parent" 1 319 310 319 300 0) ("Child" 310 319 nil nil 0 0)))
               (list (concat "* Parent\n" (make-string 300 ?\s) "\n** Child\n")
                     '(("Parent" 1 320 311 320 1 0) ("Child" 311 320 nil nil 0 0)))
               (list "* Leaf\n\n\n"
                     '(("Leaf" 1 10 nil nil 0 2))))))
    (dolist (c cases)
      (let ((native (org-tags-agenda-test--mapped-bounds (car c) t))
            (oracle (org-tags-agenda-test--mapped-bounds (car c) nil)))
        (should (equal native (cadr c)))
        (should (equal native oracle))))))

(provide 'org-tags-agenda-native-map-tests)
;;; org-tags-agenda-native-map-tests.el ends here
