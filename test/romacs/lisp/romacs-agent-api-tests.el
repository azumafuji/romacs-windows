;;; romacs-agent-api-tests.el --- Agent sessions as public Lisp reads them -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The public session API over sessions of its own, two loaded and two
;; recorded on disk alone, in a state root of its own: listing and its
;; filters, lookup by record, summary, id, prefix and title, ambiguity,
;; a name that finds none, each field, and the dev guide finding it.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-api)
(require 'romacs-dev-guide)

(defconst romacs-agent-api-tests--alpha "aaaa1111-1111-4111-8111-000000000001")
(defconst romacs-agent-api-tests--beta "aaaa2222-2222-4222-8222-000000000002")
(defconst romacs-agent-api-tests--gamma "bbbb3333-3333-4333-8333-000000000003")
(defconst romacs-agent-api-tests--delta "cccc4444-4444-4444-8444-000000000004")

(defun romacs-agent-api-tests--record (root id title &optional parent native)
  "Record session ID, titled TITLE, under ROOT on disk alone, PARENT's
child, its harness's own conversation NATIVE."
  (let ((dir (expand-file-name id root)) (options (make-hash-table :test #'equal)))
    (make-directory dir t)
    (when parent (puthash "parent" parent options))
    (romacs-agent--write-json
     (expand-file-name "manifest.json" dir)
     (romacs-mcp--object "id" id "harness" "codex" "provider" "codex" "cwd" "/work/recorded"
                         "title" title "created" 1700000000.0 "argv" [] "options" options
                         "harnessSession" (or native :null)))))

(defun romacs-agent-api-tests--load (root id title state &optional native)
  "Register a loaded session ID under ROOT, titled TITLE, in STATE, its
harness's own conversation NATIVE."
  (let ((session (romacs-agent--make :id id :dir (expand-file-name id root) :title title
                                     :harness-session native
                                     :harness 'claude :provider "work" :model "claude-x"
                                     :cwd "/work/loaded" :state state :caught-up t
                                     :options '(:effort "high"))))
    (make-directory (romacs-agent-dir session) t)
    (puthash id session romacs-agent--sessions)
    session))

(defmacro romacs-agent-api-tests--with-sessions (&rest body)
  "BODY over four sessions in a state root of its own: Alpha (loaded,
running), Beta (recorded, Alpha's child), Gamma (loaded, idle, titled
Dup) and Delta (recorded, titled Dup)."
  (declare (indent 0))
  `(let* ((root (file-name-as-directory (make-temp-file "romacs-agent-api-" t)))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent--summaries (make-hash-table :test #'equal))
          (romacs-agent--requests (make-hash-table :test #'equal))
          (romacs-agent-event-functions nil))
     (cl-letf (((symbol-function 'romacs-agent--state-root) (lambda () root)))
       (unwind-protect
           (progn
             (romacs-agent-api-tests--load root romacs-agent-api-tests--alpha "Alpha task" 'running)
             (romacs-agent-api-tests--record root romacs-agent-api-tests--beta "Beta task"
                                             romacs-agent-api-tests--alpha "native-beta")
             (romacs-agent-api-tests--load root romacs-agent-api-tests--gamma "Dup" 'idle "native-gamma")
             (romacs-agent-api-tests--record root romacs-agent-api-tests--delta "Dup")
             ,@body)
         (delete-directory root t)))))

(ert-deftest romacs-agent-api-find-by-each-designator ()
  "A record, a summary, an id, a unique prefix and a title each name it."
  (romacs-agent-api-tests--with-sessions
    (let ((alpha (romacs-agent-loaded romacs-agent-api-tests--alpha)))
      (should (eq (romacs-agent-find alpha) alpha))
      (should (eq (romacs-agent-find (romacs-agent-summary romacs-agent-api-tests--alpha)) alpha))
      (should (eq (romacs-agent-find romacs-agent-api-tests--alpha) alpha))
      (should (eq (romacs-agent-find "aaaa1") alpha))
      (should (eq (romacs-agent-find "Alpha task") alpha)))
    ;; A recorded session is read from its row, neither loaded nor attached.
    (let ((beta (romacs-agent-find "aaaa2")))
      (should (romacs-agent-p beta))
      (should (equal (romacs-agent-title beta) "Beta task"))
      (should (equal (romacs-agent-id (romacs-agent-find "Beta task")) romacs-agent-api-tests--beta))
      (should-not (romacs-agent-loaded romacs-agent-api-tests--beta)))))

(ert-deftest romacs-agent-api-the-harness-conversation-id ()
  "A session's harness's own conversation id is its :conversation, loaded
or recorded, and names it; one with none is its own id."
  (romacs-agent-api-tests--with-sessions
    (should (equal (romacs-agent-info "aaaa2" :conversation) "native-beta"))
    (should (equal (romacs-agent-info "bbbb" :conversation) "native-gamma"))
    (should (equal (romacs-agent-info "Alpha task" :conversation) romacs-agent-api-tests--alpha))
    (should (equal (romacs-agent-id (romacs-agent-find "native-beta")) romacs-agent-api-tests--beta))
    (should (eq (romacs-agent-find "native-gamma") (romacs-agent-loaded romacs-agent-api-tests--gamma)))
    (should-not (romacs-agent-loaded romacs-agent-api-tests--beta))))

(ert-deftest romacs-agent-api-ambiguous-and-missing ()
  "A prefix or title several share is a user-error naming them; a name
that finds none is nil; a non-designator is a wrong type."
  (romacs-agent-api-tests--with-sessions
    (let ((err (should-error (romacs-agent-find "aaaa") :type 'user-error)))
      (should (string-match-p "Ambiguous session id prefix" (cadr err)))
      (should (string-match-p romacs-agent-api-tests--alpha (cadr err)))
      (should (string-match-p romacs-agent-api-tests--beta (cadr err))))
    (let ((err (should-error (romacs-agent-info "Dup") :type 'user-error)))
      (should (string-match-p "Ambiguous session title" (cadr err)))
      (should (string-match-p romacs-agent-api-tests--delta (cadr err))))
    (should-not (romacs-agent-find "ffff9999-9999-4999-8999-000000000009"))
    (should-not (romacs-agent-find "No such title"))
    (should-not (romacs-agent-find ""))
    (should-not (romacs-agent-find nil))
    (should-not (romacs-agent-info "No such title"))
    (should-not (romacs-agent-parent "No such title"))
    (should-error (romacs-agent-find 42) :type 'wrong-type-argument)))

(ert-deftest romacs-agent-api-info-fields ()
  "Each field of a loaded and of a recorded session, and one by KEY."
  (romacs-agent-api-tests--with-sessions
    (let ((info (romacs-agent-info "Alpha task")))
      (should (equal (cl-loop for (key) on info by #'cddr collect key) romacs-agent-info-keys))
      (should (equal (plist-get info :id) romacs-agent-api-tests--alpha))
      (should (equal (plist-get info :title) "Alpha task"))
      (should (eq (plist-get info :state) 'running))
      (should (eq (plist-get info :harness) 'claude))
      (should (equal (plist-get info :provider) "work"))
      (should (equal (plist-get info :model) "claude-x"))
      (should (equal (plist-get info :effort) "high"))
      (should (equal (plist-get info :cwd) "/work/loaded"))
      (should (equal (plist-get info :conversation) romacs-agent-api-tests--alpha))
      (should (eq (plist-get info :loaded) t))
      (should-not (plist-get info :parent)))
    (should (equal (romacs-agent-info "aaaa2" :title) "Beta task"))
    (should (eq (romacs-agent-info "aaaa2" :harness) 'codex))
    (should (equal (romacs-agent-info "aaaa2" :cwd) "/work/recorded"))
    (should-not (romacs-agent-info "aaaa2" :loaded))
    (should (equal (romacs-agent-parent "Beta task") romacs-agent-api-tests--alpha))
    (should-not (romacs-agent-parent "Alpha task"))
    (should-error (romacs-agent-info "aaaa1" :colour) :type 'error)))

(ert-deftest romacs-agent-api-list-and-filters ()
  "Every session, then those in a state, under a parent, loaded, or
the first few."
  (romacs-agent-api-tests--with-sessions
    (let ((ids (lambda (infos) (sort (mapcar (lambda (info) (plist-get info :id)) infos) #'string<))))
      (should (equal (funcall ids (romacs-agent-list))
                     (list romacs-agent-api-tests--alpha romacs-agent-api-tests--beta
                           romacs-agent-api-tests--gamma romacs-agent-api-tests--delta)))
      (should (equal (funcall ids (romacs-agent-list :state 'running)) (list romacs-agent-api-tests--alpha)))
      (should (equal (funcall ids (romacs-agent-list :state '(running idle)))
                     (list romacs-agent-api-tests--alpha romacs-agent-api-tests--gamma)))
      (should (equal (funcall ids (romacs-agent-list :parent "Alpha task")) (list romacs-agent-api-tests--beta)))
      (should (equal (funcall ids (romacs-agent-list :loaded t))
                     (list romacs-agent-api-tests--alpha romacs-agent-api-tests--gamma)))
      (should (= (length (romacs-agent-list :limit 1)) 1))
      (should-error (romacs-agent-list :parent "No such title") :type 'user-error))))

(ert-deftest romacs-agent-api-the-dev-guide-finds-it ()
  "Each public function is described by name, and words an agent asks
with find them."
  (let ((api '(romacs-agent-list romacs-agent-find romacs-agent-info romacs-agent-parent)))
    (dolist (function api)
      (should (string-match-p "lisp/romacs/agents/romacs-agent-api\\.el" (romacs-dev-guide (symbol-name function)))))
    (should (string-match-p "romacs-agent-info" (romacs-dev-guide-search "native id" nil api)))
    (should (string-match-p "romacs-agent-find" (romacs-dev-guide-search "session title prefix" nil api)))))

;;; romacs-agent-api-tests.el ends here
