;;; romacs-agent-context-tests.el --- Live context registry, study rows, and Notes profile -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-context)
(defvar gnosis-review--running)
(defvar gnosis-nodes-dir)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent-tools)
  (require 'romacs-agent-rows)
  (require 'romacs-agent-gnosis))

(defun romacs-agent-context-tests--call (name &rest pairs)
  "Invoke MCP tool NAME with PAIRS and return decoded JSON alist."
  (let* ((tool (alist-get name romacs-mcp-tools nil nil #'equal))
         (args (apply #'romacs-mcp--object pairs)))
    (should tool)
    (romacs-mcp--arguments (plist-get tool :schema) args)
    (let ((raw (funcall (plist-get tool :handler) args)))
      (if (stringp raw)
          (json-parse-string raw :object-type 'alist :null-object :null :false-object :false)
        (json-parse-string (json-serialize raw :null-object :null :false-object :false)
                           :object-type 'alist :null-object :null :false-object :false)))))

(ert-deftest romacs-agent-context-empty-and-resilient ()
  "Empty, missing, unloaded, and signalling providers never error `romacs_context'."
  (let ((romacs-agent-context-providers nil))
    (romacs-agent-register-context-provider "empty" #'ignore)
    (romacs-agent-register-context-provider "missing-fn" 'romacs-agent-context-tests--nonexistent-symbol)
    (romacs-agent-register-context-provider "broken" (lambda () (error "Broken provider")))
    (romacs-agent-register-context-provider "bad-shape" (lambda () "not-a-plist"))
    (romacs-agent-register-context-provider
     "sample" (lambda () (list :count 3 :ok t :flag :false :tags ["a" "b"])))
    (let* ((res (romacs-agent-context-tests--call "romacs_context"))
           (domains (alist-get 'domains res))
           (ctx (alist-get 'context res))
           (sample (alist-get 'sample ctx)))
      (should (equal domains ["sample"]))
      (should (= 3 (alist-get 'count sample)))
      (should (eq t (alist-get 'ok sample)))
      (should (eq :false (alist-get 'flag sample)))
      (should (equal ["a" "b"] (alist-get 'tags sample))))
    ;; Domain filter keeps only requested domain.
    (let ((filtered (romacs-agent-context-tests--call "romacs_context" "domain" "missing")))
      (should (equal (alist-get 'domains filtered) [])))
    (let ((matched (romacs-agent-context-tests--call "romacs_context" "domain" "sample")))
      (should (equal (alist-get 'domains matched) ["sample"])))))

(ert-deftest romacs-agent-gnosis-directory-hook-is-zero-gnosis ()
  "Running `romacs-agent-directory-functions' in a code repo never loads Gnosis."
  (should-not (featurep 'gnosis))
  (should-not (featurep 'gnosis-agent-review-data))
  (should-not (featurep 'gnosis-agent-romacs))
  (should (memq #'romacs-agent-gnosis-directory-extras romacs-agent-directory-functions))
  (let* ((code-dir (make-temp-file "romacs-code-repo-" t))
         (notes-dir (make-temp-file "romacs-notes-dir-" t))
         (gnosis-nodes-dir notes-dir))
    (unwind-protect
        (progn
          (should-not (romacs-agent-gnosis-directory-extras code-dir))
          (should-not (featurep 'gnosis))
          (should-not (featurep 'gnosis-agent-review-data))
          (should-not (featurep 'gnosis-agent-romacs))
          (let ((extras (romacs-agent-gnosis-directory-extras notes-dir)))
            (should (stringp (plist-get extras :note)))
            (should-not (featurep 'gnosis))
            (should-not (featurep 'gnosis-agent-review-data))
            (should-not (featurep 'gnosis-agent-romacs))))
      (delete-directory code-dir t)
      (delete-directory notes-dir t))))

(ert-deftest romacs-agent-context-gnosis-provider-is-lazy ()
  "Gnosis context provider never force-loads Gnosis libraries when idle."
  (let ((loaded nil)
        (gnosis-review--running nil))
    (cl-letf (((symbol-function 'require)
               (lambda (feat &rest _) (push feat loaded) nil))
              ((symbol-function 'featurep)
               (lambda (feat &rest _)
                 (not (memq feat '(gnosis-agent-romacs gnosis-org gnosis-review gnosis-model-explore))))))
      (with-temp-buffer
        (save-window-excursion
          (set-window-buffer (selected-window) (current-buffer))
          (should-not (romacs-agent-gnosis--context))
          (should-not loaded))))))

(ert-deftest romacs-agent-context-gnosis-reports-node-encounter-models ()
  "Gnosis context reports Org node, running encounter (no answers), and open viewers."
  (let ((gnosis-review--running "sess-1"))
    (cl-letf (((symbol-function 'featurep)
               (lambda (feat &rest _)
                 (memq feat '(gnosis-agent-romacs gnosis-review gnosis-model-explore))))
              ((symbol-function 'derived-mode-p)
               (lambda (&rest modes) (memq 'org-mode modes)))
              ((symbol-function 'gnosis-agent-romacs--current-node)
               (lambda () '(:id "node-1" :title "Heme" :file "/tmp/heme.org")))
              ((symbol-function 'gnosis-agent-content-encounter)
               (lambda () '(:api-version 1 :busy t
                            :items [(:id "42" :session-id "sess-1" :mode "practice" :phase "answering")])))
              ((symbol-function 'gnosis-model-explore-viewers)
               (lambda () '("model-viewer-1")))
              ((symbol-function 'gnosis-model-explore-observe)
               (lambda (id) (list :viewer id :resource "abc/scene.json" :live t :ready t :picks 2))))
      (with-temp-buffer
        (setq buffer-file-name "/tmp/heme.org")
        (save-window-excursion
          (set-window-buffer (selected-window) (current-buffer))
          (let* ((g (romacs-agent-gnosis--context))
                 (enc (plist-get g :encounter))
                 (models (plist-get g :models)))
            (should (equal (plist-get (plist-get g :node) :id) "node-1"))
            (should (eq t (plist-get enc :busy)))
            (should-not (plist-member (aref (plist-get enc :items) 0) :answer))
            (should (= 1 (length models)))
            (should (equal (plist-get (aref models 0) :viewer) "model-viewer-1"))))))))

(ert-deftest romacs-agent-gnosis-row-renderers-are-text-only ()
  "All five `gnosis_*' tools have crisp text-only row renderers and plain-text bodies."
  (dolist (name '("gnosis_cards" "gnosis_study" "gnosis_tutor" "gnosis_content" "gnosis_model"))
    (should (romacs-agent-rows-get name)))
  (let ((draw (lambda (name key &rest args)
                (let ((v (apply (plist-get (romacs-agent-rows-get name) key) args)))
                  (and v (substring-no-properties v)))))
        (T (lambda (&rest pairs) (apply #'romacs-mcp--object pairs))))
    ;; gnosis_cards propose + check
    (let ((in (funcall T "action" "propose"
                       "drafts" (vector (funcall T "question" "Rate-limiting enzyme?")
                                        (funcall T "question" "Cofactor of ALA synthase?"))))
          (out "{\"results\":[{\"key\":\"k1\",\"status\":\"added\"},{\"key\":\"k2\",\"status\":\"duplicate\"}]}"))
      (should (equal (funcall draw "gnosis_cards" :row in) "gnosis cards · propose · 2 drafts"))
      (should (equal (funcall draw "gnosis_cards" :ended in out) "gnosis cards · propose · 1 added, 1 duplicate"))
      (should (equal (funcall draw "gnosis_cards" :body in out)
                     "[added] Rate-limiting enzyme?\n[duplicate] Cofactor of ALA synthase?")))
    ;; gnosis_study weak + leeches
    (let ((in (funcall T "action" "weak"))
          (out "{\"nodes\":[{\"node\":\"n1\",\"title\":\"Heme\",\"score\":0.75,\"weak\":3}]}"))
      (should (equal (funcall draw "gnosis_study" :ended in out) "gnosis study · weak · 1 nodes"))
      (should (equal (funcall draw "gnosis_study" :body in out) "0.75  Heme (3 weak)")))
    (let ((in (funcall T "action" "leeches"))
          (out "{\"items\":[{\"id\":42,\"lapses\":5,\"keimenon\":\"Confusing card\"}]}"))
      (should (equal (funcall draw "gnosis_study" :ended in out) "gnosis study · leeches · 1 items"))
      (should (equal (funcall draw "gnosis_study" :body in out) "#42  5 lapses  Confusing card")))
    (let ((in (funcall T "action" "schedule"))
          (out "{\"due\":4,\"overdue\":1,\"retention\":0.9,\"exams\":[{}],\"weak-total\":7,\"weak\":[]}"))
      (should (equal (funcall draw "gnosis_study" :ended in out) "gnosis study · schedule"))
      (should (equal (funcall draw "gnosis_study" :body in out)
                     "Due 4 (overdue 1) · retention 0.9 · 1 exams · 7 weak nodes")))
    ;; gnosis_tutor, gnosis_content, gnosis_model
    (let ((in (funcall T "action" "start" "goal" "Heme" "questions" (vector (funcall T "question" "Q1?")))))
      (should (equal (funcall draw "gnosis_tutor" :row in) "gnosis tutor · start · Heme"))
      (should (equal (funcall draw "gnosis_tutor" :body in "{}") "Q1?")))
    (should (equal (funcall draw "gnosis_content" :ended (funcall T "action" "search" "text" "heme")
                            "{\"items\":[{\"question\":\"Heme question?\"}]}")
                   "gnosis content · search · 1 items"))
    (should (equal (funcall draw "gnosis_content" :body (funcall T "action" "search")
                            "{\"items\":[{\"question\":\"Heme question?\"}]}")
                   "Heme question?"))
    (should (equal (funcall draw "gnosis_model" :ended (funcall T "action" "scenes")
                            "{\"scenes\":[{\"label\":\"Heart\"}]}")
                   "gnosis model · scenes · 1 scenes"))
    (should (equal (funcall draw "gnosis_model" :body (funcall T "action" "scenes")
                            "{\"scenes\":[{\"label\":\"Heart\"}]}")
                   "Heart"))))

(ert-deftest romacs-agent-gnosis-notes-profile-and-document-cwd ()
  "Study directory profile injects static note in `gnosis-nodes-dir' and fixes document CWD."
  (require 'gnosis-agent-romacs)
  (let* ((notes (make-temp-file "gnosis-notes-dir-" t))
         (sub (expand-file-name "cardio" notes))
         (lib (make-temp-file "gnosis-library-dir-" t))
         (pdf (expand-file-name "atlas.pdf" lib))
         (gnosis-nodes-dir notes)
         (gnosis-agent-romacs-provider "claude")
         (gnosis-agent-romacs-model nil)
         (gnosis-agent-romacs-effort nil)
         started)
    (unwind-protect
        (progn
          (make-directory sub t)
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          ;; Inside gnosis-nodes-dir or subdir -> static :note (eq across calls!).
          (let ((e1 (romacs-agent-gnosis-directory-extras notes))
                (e2 (romacs-agent-gnosis-directory-extras sub)))
            (should (stringp (plist-get e1 :note)))
            (should (eq (plist-get e1 :note) (plist-get e2 :note)))
            (should (string-match-p "propose" (plist-get e1 :note)))
            (should (string-match-p "AGENTS\\.md" (plist-get e1 :note))))
          ;; Outside gnosis-nodes-dir -> nil.
          (should-not (romacs-agent-gnosis-directory-extras lib))
          ;; Document drafting launches in gnosis-nodes-dir with absolute PDF path.
          (cl-letf (((symbol-function 'derived-mode-p)
                     (lambda (&rest modes) (memq 'documents-mode modes)))
                    ((symbol-function 'documents-current-page) (lambda () 9))
                    ((symbol-function 'romacs-agent-start)
                     (lambda (cwd prompt title &rest _)
                       (setq started (list :cwd cwd :prompt prompt :title title))
                       'sess))
                    ((symbol-function 'romacs-agent-show) #'ignore))
            (with-temp-buffer
              (setq buffer-file-name pdf)
              (gnosis-agent-draft-from-document)
              (should (file-equal-p (plist-get started :cwd) notes))
              (should (string-match-p (regexp-quote (expand-file-name pdf))
                                      (plist-get started :prompt))))))
      (delete-directory notes t)
      (delete-directory lib t))))

(provide 'romacs-agent-context-tests)
;;; romacs-agent-context-tests.el ends here
