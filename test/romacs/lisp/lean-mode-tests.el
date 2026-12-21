;;; lean-mode-tests.el --- Lean: its projects, toolchains, mode, input and goal  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; lisp/languages/lean/: where a Lean project is and which toolchain serves it (elan
;; stubbed by its parsed state), what an agent session in one gets, how a
;; Lean buffer reads (comments, colours, indentation, the input method),
;; and the goal window's text.  The last test drives a real Lean server,
;; when one is installed.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'lean-mode)
(require 'lean-input)

(defmacro lean-mode-tests--project (files &rest body)
  "BODY in a fresh directory, `default-directory', holding FILES, each
\(NAME . TEXT), NAME relative and its directories made."
  (declare (indent 1))
  `(let ((default-directory (file-name-as-directory (make-temp-file "lean-mode-tests" t))))
     (unwind-protect
         (progn (pcase-dolist (`(,name . ,text) ,files)
                  (make-directory (file-name-directory (expand-file-name name)) t)
                  (write-region text nil name nil 'silent))
                ,@body)
       (delete-directory default-directory t))))

(defun lean-mode-tests--visit (file)
  "Visit FILE as a session does, where `lean-mode''s autoloads map .lean
files to it (a batch world loads no bundled autoloads)."
  (let ((auto-mode-alist (cons '("\\.lean\\'" . lean-mode) auto-mode-alist)))
    (find-file-noselect file)))

(defconst lean-mode-tests--state
  '((toolchains (installed . [((resolved_name . "leanprover/lean4:v4.36.0") (path . "/e/v4.36.0"))])
                (resolved_active (live (Ok . "leanprover/lean4:v4.36.0"))
                                 (cached . "leanprover/lean4:v4.36.0"))))
  "elan's parsed state where the project's pin is installed.")

(ert-deftest lean-mode-project-root-is-the-marker-or-the-dependent ()
  (lean-mode-tests--project '(("p/lakefile.toml" . "") ("p/Src/A.lean" . "")
                              ("p/.lake/packages/dep/lakefile.lean" . "")
                              ("p/.lake/packages/dep/Dep/B.lean" . "") ("q/C.lean" . ""))
    (let ((p (expand-file-name "p/")))
      (should (equal (lean-project-root "p/Src/A.lean") p))
      (should (equal (lean-project-root "p/Src/") p))
      ;; A dependency's file is served by the project that depends on it.
      (should (equal (lean-project-root "p/.lake/packages/dep/Dep/B.lean") p))
      (should-not (lean-project-root "q/C.lean"))
      (should (lean-lake-project-p p)))))

(ert-deftest lean-mode-toolchain-from-elans-state ()
  (should (equal (lean-toolchain--from-state lean-mode-tests--state)
                 (list :status 'ready :name "leanprover/lean4:v4.36.0"
                       :bin (expand-file-name "/e/v4.36.0/bin"))))
  ;; A pin elan resolves but has not installed is missing, by its name.
  (let ((old '((toolchains (installed . [((resolved_name . "leanprover/lean4:v4.36.0") (path . "/e/v4.36.0"))])
                           (resolved_active (live (Ok . "leanprover/lean4:v4.9.0")))))))
    (should (equal (lean-toolchain--from-state old) '(:status missing :name "leanprover/lean4:v4.9.0")))
    (should (string-match-p "elan toolchain install leanprover/lean4:v4.9.0"
                            (lean-toolchain-problem (lean-toolchain--from-state old)))))
  (should (equal (lean-toolchain--from-state '((toolchains (installed . [])))) '(:status missing :name nil))))

(ert-deftest lean-mode-with-elan-never-runs-its-proxies ()
  ;; elan's proxies on PATH download a toolchain they lack: with elan, a
  ;; toolchain not ready gives no program, and an elan that cannot say
  ;; which toolchain serves is unresolved, not served from PATH.
  (cl-letf (((symbol-function 'lean-toolchain--elan) (lambda () "/e/bin/elan"))
            ((symbol-function 'executable-find) (lambda (name &rest _) (concat "/e/bin/" name))))
    (cl-letf (((symbol-function 'lean-toolchain--elan-state) (lambda (_elan _dir) nil)))
      (let ((toolchain (lean-toolchain "/p/")))
        (should (equal toolchain '(:status unresolved)))
        (should-not (lean-toolchain-program toolchain "lake"))
        (should (string-match-p "elan dump-state" (lean-toolchain-problem toolchain)))))
    (should-not (lean-toolchain-program '(:status missing :name "leanprover/lean4:v4.9.0") "lake")))
  ;; With no elan, Lake on PATH serves.
  (cl-letf (((symbol-function 'lean-toolchain--elan) #'ignore)
            ((symbol-function 'executable-find) (lambda (name &rest _) (concat "/usr/bin/" name))))
    (should (equal (lean-toolchain-program (lean-toolchain "/p/") "lake") "/usr/bin/lake"))))

(ert-deftest lean-mode-no-toolchain-names-elan-once ()
  (lean-mode-tests--project '(("A.lean" . "def x := 1\n") ("B.lean" . "def y := 2\n"))
    (let ((lean--told nil) (started 0) (messages nil))
      (cl-letf (((symbol-function 'lean-toolchain) (lambda (_dir) '(:status none)))
                ((symbol-function 'eglot-ensure) (lambda () (cl-incf started)))
                ((symbol-function 'message)
                 (lambda (format &rest args)
                   (let ((text (and format (apply #'format-message format args))))
                     (when (and text (string-prefix-p "Lean:" text)) (push text messages))))))
        (dolist (file '("A.lean" "B.lean"))
          (with-current-buffer (lean-mode-tests--visit file)
            (unwind-protect (should (eq major-mode 'lean-mode))
              (kill-buffer)))))
      (should (= started 0))
      (should (equal (length messages) 1))
      (should (string-match-p "Install elan" (car messages))))
    ;; A file in a directory not made yet starts no server, and says nothing.
    (let ((started 0))
      (cl-letf (((symbol-function 'eglot-ensure) (lambda () (cl-incf started))))
        (with-current-buffer (lean-mode-tests--visit "new/C.lean")
          (unwind-protect (should (eq major-mode 'lean-mode))
            (kill-buffer))))
      (should (= started 0)))))

(ert-deftest lean-mode-agent-gets-the-pinned-toolchains-beam-or-a-note ()
  (lean-mode-tests--project '(("lakefile.toml" . "")
                              ("bin/lean-beam-mcp" . "") ("bin/lean-beam-mcp.exe" . ""))
    ;; Windows ACLs cannot add execute rights; a .exe is executable there.
    (unless (eq system-type 'windows-nt) (set-file-modes "bin/lean-beam-mcp" #o755))
    (let ((ready (list :status 'ready :name "leanprover/lean4:v4.36.0" :bin (expand-file-name "bin")))
          (root (directory-file-name default-directory)))
      (cl-letf (((symbol-function 'lean-toolchain) (lambda (_dir) ready)))
        (let ((extras (lean-agent-session-extras default-directory)))
          (should (equal (plist-get extras :mcp-servers)
                         (list (list "lean-beam" :command
                                     (expand-file-name
                                      (if (eq system-type 'windows-nt)
                                          "bin/lean-beam-mcp.exe"
                                        "bin/lean-beam-mcp"))))))
          ;; The agent is told the root its calls name.
          (should (string-match-p (regexp-quote (format "{\"root\":%S}" root)) (plist-get extras :note)))))
      ;; An older toolchain, with no beam: the agent is told to use Lake.
      (delete-file (if (eq system-type 'windows-nt)
                       "bin/lean-beam-mcp.exe"
                     "bin/lean-beam-mcp"))
      (cl-letf (((symbol-function 'lean-toolchain) (lambda (_dir) ready)))
        (let ((note (plist-get (lean-agent-session-extras default-directory) :note)))
          (should (string-match-p (regexp-quote root) note))
          (should (string-match-p "lake build" note))))
      (cl-letf (((symbol-function 'lean-toolchain) (lambda (_dir) '(:status missing :name "leanprover/lean4:v4.9.0"))))
        (should (string-match-p "elan toolchain install leanprover/lean4:v4.9.0"
                                (plist-get (lean-agent-session-extras default-directory) :note))))
      (cl-letf (((symbol-function 'lean-toolchain) (lambda (_dir) '(:status missing :name nil))))
        (should (string-match-p "elan default stable"
                                (plist-get (lean-agent-session-extras default-directory) :note))))))
  ;; Outside a Lean project, nothing.
  (lean-mode-tests--project '(("README" . ""))
    (should-not (lean-agent-session-extras default-directory))))

(defun lean-mode-tests--buffer (text)
  "A buffer in `lean-mode', no server started, holding TEXT, fontified."
  (let ((buffer (generate-new-buffer " *lean*")))
    (with-current-buffer buffer
      (insert text)
      (let ((lean-start-server nil)) (lean-mode))
      (font-lock-ensure))
    buffer))

(ert-deftest lean-mode-comments-nest-and-keywords-colour ()
  (with-current-buffer (lean-mode-tests--buffer
                        (concat "/- a /- nested -/ still -/ def x := 1 -- note\ntheorem foo : True := by\n  sorry\n"
                                "example : True := trivial\ninstance : Inhabited Nat := ⟨0⟩\nmacro_rules | `(x) => `(y)\n"))
    (unwind-protect
        (cl-flet ((at (text) (goto-char (point-min)) (search-forward text) (- (point) (length text))))
          (should (nth 4 (syntax-ppss (at "still"))))
          (should-not (nth 4 (syntax-ppss (at "def"))))
          (should (nth 4 (syntax-ppss (at "note"))))
          (should (eq (get-text-property (at "foo") 'face) 'font-lock-function-name-face))
          (should (eq (get-text-property (at "x :=") 'face) 'font-lock-function-name-face))
          (should (eq (get-text-property (at "sorry") 'face) 'font-lock-warning-face))
          (should (eq (get-text-property (at "example") 'face) 'font-lock-keyword-face))
          (should (eq (get-text-property (at "instance") 'face) 'font-lock-keyword-face))
          (should (eq (get-text-property (at "macro_rules") 'face) 'font-lock-keyword-face))
          (should-not (get-text-property (at "| `(x)") 'face))
          (should (equal current-input-method "Lean")))
      (kill-buffer))))

(ert-deftest lean-mode-indents-under-a-block-opener ()
  (with-current-buffer (lean-mode-tests--buffer "theorem t : True := by\nexact trivial\n\ndef f : Nat := 1\nx\n")
    (unwind-protect
        (progn
          (goto-char (point-min)) (forward-line 1) (lean-indent-line)
          (should (= (current-indentation) 2))
          (forward-line 3) (lean-indent-line)
          (should (= (current-indentation) 0))
          ;; TAB in the middle of a line keeps point in its text.
          (goto-char (point-min)) (forward-line 1) (search-forward "triv")
          (let ((column (current-column)))
            (save-excursion (beginning-of-line) (insert "    "))
            (lean-indent-line)
            (should (= (current-indentation) 2))
            (should (looking-at "ial"))
            (should (= (current-column) column))))
      (kill-buffer))))

(ert-deftest lean-mode-return-keeps-the-line-it-ends ()
  ;; The outer proof's last step stays out of the inner `by' block.
  (with-current-buffer (lean-mode-tests--buffer
                        "theorem t : True := by\n  have h : True := by\n    trivial\n  exact h")
    (unwind-protect
        (let ((electric-indent-mode t) (last-command-event ?\n))
          (add-hook 'post-self-insert-hook #'electric-indent-post-self-insert-function nil t)
          (goto-char (point-max))
          (newline nil t)
          (forward-line -1)
          (should (= (current-indentation) 2)))
      (kill-buffer))))

(ert-deftest lean-mode-input-method-types-leans-symbols ()
  (with-temp-buffer
    (activate-input-method "Lean")
    (cl-flet ((symbol (keys)
                ;; A character, or one candidate of a list (INDEX . VECTOR).
                (let ((definition (car (quail-lookup-key keys))))
                  (cond ((integerp definition) (string definition))
                        ((and (consp definition) (= (length (cdr definition)) 1)) (aref (cdr definition) 0))
                        (t definition)))))
      (should (equal (symbol "\\to") "→"))
      (should (equal (symbol "\\N") "ℕ"))
      (should (equal (symbol "\\and") "∧"))
      (should (equal (symbol "\\forall") "∀"))
      (should (equal (symbol "\\<") "⟨"))
      ;; One translation of several characters, not a choice among them.
      (should (equal (symbol "\\inv") "⁻¹"))
      ;; Abbreviations that place the point are left out.
      (should-not (car (quail-lookup-key "\\<>"))))))

(ert-deftest lean-mode-goal-text ()
  (should (equal (lean-goal--text '(:goals ["a : Nat\n⊢ a = a"]) nil) "a : Nat\n⊢ a = a"))
  (should (string-match-p "\\`Goal 1 of 2\np\n\nGoal 2 of 2\nq\\'" (lean-goal--text '(:goals ["p" "q"]) nil)))
  ;; A tactic block whose goals are all closed says so.
  (should (equal (lean-goal--text '(:goals [] :rendered "no goals") nil) "No goals"))
  ;; Outside one, the expected type.
  (should (string-match-p "\\`Expected type\nNat\\'" (lean-goal--text nil "Nat")))
  (should (equal (lean-goal--text nil nil) "No goal here")))

(ert-deftest lean-mode-goal-without-a-server-says-so ()
  ;; A Lean buffer without a file, as Org's source editing gives.
  (with-temp-buffer
    (lean-mode)
    (let ((source (current-buffer)))
      (cl-letf (((symbol-function 'get-buffer-window) (lambda (&rest _) t)))
        (lean-goal--buffer)
        (unwind-protect
            (progn (lean-goal--ask source)
                   (should (equal (with-current-buffer lean-goal-buffer-name
                                    (buffer-substring-no-properties (point-min) (point-max)))
                                  "No Lean server serves this buffer")))
          (kill-buffer lean-goal-buffer-name))))))

;; Eglot runs `eglot-managed-mode-hook' in every buffer a connecting
;; server manages: a background Lean buffer must not take the goal window
;; from the one being edited.
(ert-deftest lean-mode-goal-follows-only-the-buffer-being-edited ()
  (let ((edited (generate-new-buffer "B.lean"))
        (background (generate-new-buffer "A.lean"))
        (lean-goal--timer nil))
    (unwind-protect
        (cl-letf (((symbol-function 'get-buffer-window) (lambda (&rest _) t)))
          (with-current-buffer edited (lean-mode))
          (with-current-buffer background (lean-mode))
          (set-window-buffer (selected-window) edited)
          (with-current-buffer edited (lean-goal--follow))
          (with-current-buffer background (lean-goal--follow))
          (should (timerp lean-goal--timer))
          (should (equal (timer--args lean-goal--timer) (list edited))))
      (when (timerp lean-goal--timer) (cancel-timer lean-goal--timer))
      (kill-buffer edited)
      (kill-buffer background))))

(ert-deftest lean-mode-real-server-gives-diagnostics-and-the-goal ()
  :tags '(:expensive-test)
  (skip-unless (eq (plist-get (lean-toolchain default-directory) :status) 'ready))
  (lean-mode-tests--project
      '(("lakefile.toml" . "name = \"t\"\n[[lean_lib]]\nname = \"T\"\n")
        ("T.lean" . "theorem t (a b : Nat) : a + b = b + a := by\n  sorry\n"))
    (let ((buffer (lean-mode-tests--visit "T.lean")))
      (unwind-protect
          (with-current-buffer buffer
            (apply #'eglot--connect (eglot--guess-contact))
            ;; The connection answers in its own time, then the diagnostics,
            ;; which Flymake, with no command loop to wait for, is asked for.
            (let ((deadline (+ (float-time) 60)))
              (while (and (< (float-time) deadline)
                          (not (and (eglot-current-server) (flymake-diagnostics))))
                (when (bound-and-true-p flymake-mode) (flymake-start))
                (accept-process-output nil 0.2)))
            (should (eglot-current-server))
            (should (string-match-p "sorry" (flymake-diagnostic-text (car (flymake-diagnostics)))))
            (goto-char (point-min)) (search-forward "sorry") (backward-char 5)
            (let ((goal (jsonrpc-request (eglot-current-server) :$/lean/plainGoal
                                         (eglot--TextDocumentPositionParams))))
              (should (equal (append (plist-get goal :goals) nil) '("a b : Nat\n⊢ a + b = b + a")))))
        (with-current-buffer buffer
          (when (eglot-current-server) (eglot-shutdown (eglot-current-server))))
        (kill-buffer buffer)))))

(provide 'lean-mode-tests)
;;; lean-mode-tests.el ends here
