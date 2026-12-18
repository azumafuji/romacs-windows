;;; romacs-lint-tests.el --- The lint holds Lisp to the machine  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Each test lints a file written for it and reads the findings: what the
;; lint must say, and what it must leave alone.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-lint)

(defun romacs-lint-tests--lint (&rest lines)
  "Lint a file of LINES; return its findings as \"LEVEL: TEXT\" strings."
  (let ((file (make-temp-file "romacs-lint-tests-" nil ".el" (concat (string-join lines "\n") "\n"))))
    (unwind-protect
        (mapcar (lambda (finding) (format "%s: %s" (nth 1 finding) (nth 2 finding)))
                (cdar (romacs-lint-files (list file))))
      (delete-file file))))

(defun romacs-lint-tests--some (regexp findings)
  "Non-nil when one of FINDINGS matches REGEXP."
  (cl-some (lambda (finding) (string-match-p regexp finding)) findings))

(defconst romacs-lint-tests--cookie ";;; x.el --- x  -*- lexical-binding: t -*-")

(ert-deftest romacs-lint-tests-unknown-function ()
  "A call nothing defines is an error that names the nearest function."
  (let ((findings (romacs-lint-tests--lint
                   romacs-lint-tests--cookie
                   "(defun romacs-lint-tests--a (x) (strng-trim x))")))
    (should (romacs-lint-tests--some "^error: in romacs-lint-tests--a: `strng-trim' is not defined.*did you mean `string-trim'" findings))
    (should (= (length findings) 1))))

(ert-deftest romacs-lint-tests-known-functions ()
  "The file's own functions, guarded calls and quiet bodies are not findings."
  (should-not (romacs-lint-tests--lint
               romacs-lint-tests--cookie
               "(defun romacs-lint-tests--b (x) (romacs-lint-tests--c x))"
               "(defun romacs-lint-tests--c (x)"
               "  (when (fboundp 'romacs-lint-tests--nowhere) (romacs-lint-tests--nowhere x))"
               "  (with-no-warnings (romacs-lint-tests--nowhere-else x)))")))

(ert-deftest romacs-lint-tests-guards ()
  "A guard holds where its condition decides the branch: the else of a
negation, a loop's body, the rest of an `or'.  It names a function or a
variable, not both, and excuses only that the function is not defined."
  (should-not (romacs-lint-tests--lint
               romacs-lint-tests--cookie
               "(defun romacs-lint-tests--n (x)"
               "  (if (not (fboundp 'romacs-lint-tests--nowhere)) nil (romacs-lint-tests--nowhere x))"
               "  (while (fboundp 'romacs-lint-tests--nowhere) (romacs-lint-tests--nowhere x))"
               "  (or (not (fboundp 'romacs-lint-tests--nowhere)) (romacs-lint-tests--nowhere x))"
               "  (cond ((not (boundp 'romacs-lint-tests--unset)) nil) (t romacs-lint-tests--unset)))"))
  (let ((findings (romacs-lint-tests--lint
                   romacs-lint-tests--cookie
                   "(defun romacs-lint-tests--o (x)"
                   "  (when (boundp 'romacs-lint-tests--nowhere) (romacs-lint-tests--nowhere x))"
                   "  (when (fboundp 'romacs-lint-tests--unset) romacs-lint-tests--unset)"
                   "  (when (fboundp 'car) (car x x)))")))
    (should (romacs-lint-tests--some "`romacs-lint-tests--nowhere' is not defined" findings))
    (should (romacs-lint-tests--some "`romacs-lint-tests--unset' is a free variable" findings))
    (should (romacs-lint-tests--some "`car' called with 2 arguments" findings))
    (should (= (length findings) 3)))
  ;; A guard is around one call, not every call of the function.
  (should (equal (length (romacs-lint-tests--lint
                          romacs-lint-tests--cookie
                          "(defun romacs-lint-tests--s (x)"
                          "  (when (fboundp 'romacs-lint-tests--nowhere) (romacs-lint-tests--nowhere x))"
                          "  (romacs-lint-tests--nowhere x))"))
                 1)))

(ert-deftest romacs-lint-tests-a-variable-is-no-function ()
  "A variable the file defines does not define a function of its name."
  (should (equal (romacs-lint-tests--lint
                  romacs-lint-tests--cookie
                  "(defvar romacs-lint-tests--only-a-variable nil)"
                  "(defun romacs-lint-tests--p () (romacs-lint-tests--only-a-variable))")
                 '("error: in romacs-lint-tests--p: `romacs-lint-tests--only-a-variable' is not defined: not by this machine, this file, or what it requires; fix: require its library, or correct the name"))))

(ert-deftest romacs-lint-tests-interactive-arguments ()
  "The code that reads a command's arguments is held as any other."
  (should (equal (romacs-lint-tests--lint
                  romacs-lint-tests--cookie
                  "(defun romacs-lint-tests--q (x) (interactive (list (romacs-lint-tests--no-reader))) x)"
                  "(defun romacs-lint-tests--r (x) (interactive \"p\") x)")
                 '("error: in romacs-lint-tests--q: `romacs-lint-tests--no-reader' is not defined: not by this machine, this file, or what it requires; fix: require its library, or correct the name"))))

(ert-deftest romacs-lint-tests-required-as-it-starts ()
  "A function that requires its library in its body may call into it."
  (should-not (romacs-lint-tests--lint
               romacs-lint-tests--cookie
               "(defun romacs-lint-tests--d (x) (require 'ring) (ring-length x))")))

(ert-deftest romacs-lint-tests-argument-count ()
  "A call with a count the function does not take is an error."
  (let ((findings (romacs-lint-tests--lint
                   romacs-lint-tests--cookie
                   "(defun romacs-lint-tests--e (x) (car x x))"
                   "(defun romacs-lint-tests--f (x) (romacs-lint-tests--e))")))
    (should (romacs-lint-tests--some "^error: in romacs-lint-tests--e: `car' called with 2 arguments, takes (1 \\. 1)" findings))
    (should (romacs-lint-tests--some "^error: in romacs-lint-tests--f: `romacs-lint-tests--e' called with 0 arguments" findings))
    (should (= (length findings) 2))))

(ert-deftest romacs-lint-tests-declare-function ()
  "A declaration must be true: the file, and the argument list."
  (let ((findings (romacs-lint-tests--lint
                   romacs-lint-tests--cookie
                   "(declare-function ring-length \"ring\" (ring))"
                   "(declare-function car \"ring\" (list))"
                   "(declare-function ring-size \"ring\" (ring extra))"
                   "(declare-function romacs-lint-tests--absent \"ring\")"
                   "(declare-function romacs-lint-tests--lost \"romacs-lint-tests-no-library\")"
                   "(declare-function ring-empty-p \"romacs-lint-tests-no-library\" (ring))"
                   "(declare-function ring-insert \"subr-x\" (ring item))"
                   "(declare-function romacs-lint-tests--outside \"ext:somewhere\")")))
    (should (romacs-lint-tests--some "^error: declare-function `car' names \"ring\", but it is a primitive" findings))
    (should (romacs-lint-tests--some "^error: declare-function `ring-size' gives arguments (ring extra), but it takes (1 \\. 1)" findings))
    (should (romacs-lint-tests--some "^error: declare-function `romacs-lint-tests--absent': loading \"ring\" does not define it" findings))
    (should (romacs-lint-tests--some "^error: declare-function `romacs-lint-tests--lost' names \"romacs-lint-tests-no-library\", which is not on the load path" findings))
    (should (romacs-lint-tests--some "^error: declare-function `ring-empty-p' names \"romacs-lint-tests-no-library\", but ring defines it" findings))
    (should (romacs-lint-tests--some "^error: declare-function `ring-insert' names \"subr-x\", but ring defines it" findings))
    (should (= (length findings) 6))))

(ert-deftest romacs-lint-tests-variables ()
  "A free variable and an unused lexical one are warnings; a declared
variable and an underscored one are not."
  (let ((findings (romacs-lint-tests--lint
                   romacs-lint-tests--cookie
                   "(defvar romacs-lint-tests--dynamic)"
                   "(defun romacs-lint-tests--g (x)"
                   "  (let ((unused 1) (_ignored 2) (romacs-lint-tests--dynamic 3))"
                   "    (list x romacs-lint-tests--free)))")))
    (should (romacs-lint-tests--some "^warning: in romacs-lint-tests--g: `romacs-lint-tests--free' is a free variable" findings))
    (should (romacs-lint-tests--some "^warning: in romacs-lint-tests--g: lexical variable `unused' is never used.*(defvar unused)" findings))
    (should (= (length findings) 2))))

(ert-deftest romacs-lint-tests-cookie ()
  "A file that does not say how it binds is a warning: the machines differ."
  (should (romacs-lint-tests--some "^warning: no lexical-binding cookie" (romacs-lint-tests--lint ";;; x.el --- x" "(defvar romacs-lint-tests--h nil)")))
  (should (romacs-lint-tests--some "^warning: lexical-binding: nil" (romacs-lint-tests--lint ";;; x.el --- x  -*- lexical-binding: nil -*-"))))

(ert-deftest romacs-lint-tests-docstring-width ()
  "A docstring line that could be wrapped and is over 80 columns is a
warning; one long word, and the argument line, are not."
  (let ((wide (make-string 41 ?a)))
    (should (equal (romacs-lint-tests--lint
                    romacs-lint-tests--cookie
                    (format "(defvar romacs-lint-tests--k nil \"Short.\n%s %s\")" wide wide)
                    (format "(defvar romacs-lint-tests--l nil \"Short.\n%s%s\")" wide wide)
                    (format "(defun romacs-lint-tests--m (x) \"Short.\n\n(fn %s %s)\" x)" wide wide))
                   '("warning: in romacs-lint-tests--k: docstring has a line wider than 80 columns; fix: wrap it")))))

(defun romacs-lint-tests--tree-lint (files)
  "Lint FILES, ((PATH . LINES)...), written into a tree of their own with
a lisp/bundled.json; return ((PATH . FINDINGS)...), each finding
\"LINE LEVEL: TEXT\"."
  (let ((root (make-temp-file "romacs-lint-tree-" t)))
    (unwind-protect
        (let ((romacs-lint-root nil))
          (with-temp-file (expand-file-name "Cargo.lock" root))
          (make-directory (expand-file-name "lisp" root))
          (with-temp-file (expand-file-name "lisp/bundled.json" root)
            (insert "{\"directories\": [\"agents\"], \"packages\": \"packages\", \"off_path\": [\"vm\"],"
                    " \"owned\": [\"lisp/org/org-ours.el\"],"
                    " \"files\": [\"lisp/textmodes/romacs-borrowed.el\"]}"))
          (pcase-dolist (`(,path . ,lines) files)
            (let ((file (expand-file-name path root)))
              (make-directory (file-name-directory file) t)
              (with-temp-file file (insert (string-join lines "\n") "\n"))))
          (mapcar (lambda (result)
                    (cons (file-relative-name (car result) root)
                          (mapcar (lambda (finding) (format "%d %s: %s" (nth 0 finding) (nth 1 finding) (nth 2 finding)))
                                  (cdr result))))
                  (romacs-lint-files (mapcar (lambda (entry) (expand-file-name (car entry) root)) files))))
      (delete-directory root t))))

(ert-deftest romacs-lint-tests-own-docstrings ()
  "Romacs's own Lisp documents each public definition and each command;
a private helper, a declaration, a documented definition and a value
for a variable GNU documents pass."
  (let* ((own (list romacs-lint-tests--cookie
                    "(defun romacs-lint-tests-bare (x) x)"
                    "(defun romacs-lint-tests-told (x) \"Return X.\" x)"
                    "(defun romacs-lint-tests--helper (x) x)"
                    "(defun romacs-lint-tests--command () (interactive) nil)"
                    "(defun romacs-lint-tests--told-command () \"Do nothing.\" (interactive) nil)"
                    "(defvar romacs-lint-tests-declared)"
                    "(defvar romacs-lint-tests-valued nil)"
                    "(defvar kill-ring nil)"
                    "(defface romacs-lint-tests-face '((t)) \"A face.\")"
                    "(defvar-keymap romacs-lint-tests-map :doc \"Keys.\" \"a\" #'ignore)"
                    "(define-minor-mode romacs-lint-tests-mode nil)"
                    "(defvar-local romacs-lint-tests-local 1)"
                    "(defgroup romacs-lint-tests-group nil nil)"
                    "(defvar-keymap romacs-lint-tests-bare-map \"b\" #'ignore)"
                    "(cl-defstruct romacs-lint-tests-struct a)"
                    "(cl-defstruct (romacs-lint-tests-told-struct (:copier nil)) \"A record.\" a)"
                    "(progn"
                    "  (defvar romacs-lint-tests-wrapped 1))"
                    "(defun romacs-lint-tests-lone () \"value\")"
                    "(cl-defgeneric romacs-lint-tests-generic (x) (:documentation \"Told.\"))"))
         (results (romacs-lint-tests--tree-lint
                   `(("lisp/agents/romacs-lint-tests-a.el" ,@own)
                     ("lisp/romacs-lint-tests-b.el" ,@own)
                     ("lisp/vm/lint-tests-c.el" ,@own)
                     ("lisp/org/org-ours.el" ,@own)
                     ("lisp/lint-tests-gnu.el" ,@own)
                     ("lisp/packages/p/romacs-lint-tests-d.el" ,@own)
                     ("lisp/textmodes/romacs-borrowed.el" ,@own))))
         (expected '("2 warning: in romacs-lint-tests-bare: public definition has no docstring; fix: say what it does, as its body does it"
                     "5 warning: in romacs-lint-tests--command: public definition has no docstring; fix: say what it does, as its body does it"
                     "8 warning: in romacs-lint-tests-valued: public definition has no docstring; fix: say what it does, as its body does it"
                     "12 warning: in romacs-lint-tests-mode: public definition has no docstring; fix: say what it does, as its body does it"
                     "13 warning: in romacs-lint-tests-local: public definition has no docstring; fix: say what it does, as its body does it"
                     "14 warning: in romacs-lint-tests-group: public definition has no docstring; fix: say what it does, as its body does it"
                     "15 warning: in romacs-lint-tests-bare-map: public definition has no docstring; fix: say what it does, as its body does it"
                     "16 warning: in romacs-lint-tests-struct: public definition has no docstring; fix: say what it does, as its body does it"
                     "19 warning: in romacs-lint-tests-wrapped: public definition has no docstring; fix: say what it does, as its body does it"
                     "20 warning: in romacs-lint-tests-lone: public definition has no docstring; fix: say what it does, as its body does it")))
    (dolist (path '("lisp/agents/romacs-lint-tests-a.el" "lisp/romacs-lint-tests-b.el" "lisp/vm/lint-tests-c.el"
                    "lisp/org/org-ours.el"))
      (should (equal (cons path (cdr (assoc path results))) (cons path expected))))
    (dolist (path '("lisp/lint-tests-gnu.el" "lisp/packages/p/romacs-lint-tests-d.el" "lisp/textmodes/romacs-borrowed.el"))
      (should (equal (assoc path results) (list path))))))

(ert-deftest romacs-lint-tests-unreadable ()
  "A file that stops reading says where."
  (should (equal (romacs-lint-tests--lint romacs-lint-tests--cookie "(defvar romacs-lint-tests--i nil)" "(defun romacs-lint-tests--i (x)")
                 '("error: does not read: the form at line 3: the file ends inside it; fix: balance the form"))))

(ert-deftest romacs-lint-tests-finding-order ()
  "An unread form wins over a load error.  Earlier forms still get checked.
Dynamic binding disables the lexical walk but leaves the file checks intact."
  (let* ((body "(defun romacs-lint-tests-order () (let (unused) (car lint-free nil)))")
         (results (romacs-lint-tests--tree-lint
                   `(("lisp/agents/romacs-order.el" ,body "(")
                     ("lisp/agents/romacs-dynamic.el" ";;; -*- lexical-binding: nil -*-" ,body)))))
    (should (equal (cl-loop for (file . lines) in results
                            collect (cons file (mapcar (lambda (line) (car (split-string line "; fix: "))) lines)))
                   '(("lisp/agents/romacs-order.el"
                      "1 error: does not read: the form at line 2: the file ends inside it"
                      "1 warning: no lexical-binding cookie: this machine loads the file lexically, GNU Emacs dynamically"
                      "1 warning: in romacs-lint-tests-order: public definition has no docstring"
                      "1 warning: in romacs-lint-tests-order: `lint-free' is a free variable"
                      "1 warning: in romacs-lint-tests-order: lexical variable `unused' is never used"
                      "1 error: in romacs-lint-tests-order: `car' called with 2 arguments, takes (1 . 1)")
                     ("lisp/agents/romacs-dynamic.el"
                      "1 warning: lexical-binding: nil asks for dynamic binding, which nothing else here uses"
                      "2 warning: in romacs-lint-tests-order: public definition has no docstring"))))))

(ert-deftest romacs-lint-tests-declared-hint ()
  "A hint its owner put on a function reaches each caller in another file."
  (defalias 'romacs-lint-tests--slow #'identity)
  (put 'romacs-lint-tests--slow 'romacs-lint-hint "the machine serves this another way")
  (unwind-protect
      (should (equal (romacs-lint-tests--lint
                      romacs-lint-tests--cookie
                      "(defun romacs-lint-tests--j (x) (romacs-lint-tests--slow x))")
                     '("hint: in romacs-lint-tests--j: `romacs-lint-tests--slow': the machine serves this another way")))
    (put 'romacs-lint-tests--slow 'romacs-lint-hint nil)
    (fmakunbound 'romacs-lint-tests--slow)))

(ert-deftest romacs-lint-tests-stateless ()
  "Work that reaches only pure primitives is stateless; a read of the
machine's state under it is not."
  (skip-unless (fboundp 'romacs--subr-effect))
  (should (eq (romacs--subr-effect (symbol-function 'subr-arity)) 'pure))
  (should (eq (romacs--subr-effect (symbol-function 'romacs--rust-definition)) 'reads))
  (should (romacs-lint--stateless-p 'outer '((outer inner subr-arity) (inner subr-name outer))))
  (should-not (romacs-lint--stateless-p 'outer '((outer inner) (inner romacs--rust-definition))))
  (should-not (romacs-lint--stateless-p 'outer '((outer inner subr-arity) (inner romacs-lint--state)))))

(ert-deftest romacs-lint-tests-worker-hints ()
  "A worker hint depends on the bodies of later definitions in the file."
  (let* ((definition "(defun romacs-lint-tests--%s (x)
  (or (stringp x) (symbolp x) (floatp x) (integerp x)
      (and (consp x) (eq (car x) (romacs-lint-tests--%s x)))))")
         (findings (romacs-lint-tests--lint
                    romacs-lint-tests--cookie
                    (format definition "one" "pure")
                    (format definition "two" "state")
                    "(defun romacs-lint-tests--pure (x) (cdr x))"
                    "(defun romacs-lint-tests--state (x) (or (cdr x) fill-column))")))
    (should (= (length findings) 1))
    (should (string-prefix-p "hint: in romacs-lint-tests--one: reaches no machine state" (car findings)))))

(defun romacs-lint-tests--events (form &rest specials)
  "Return the events of expanded FORM in a file declaring SPECIALS."
  (let ((special (make-hash-table :test #'eq)) events)
    (dolist (name specials) (puthash name t special))
    (romacs-lint--walk form nil nil special (lambda (event) (push event events)))
    (nreverse events)))

(ert-deftest romacs-lint-tests-binding-order ()
  "Only `let*' sees earlier bindings in initializers.  A write counts as a
use of the innermost binding, after the value has been walked."
  (should (equal (romacs-lint-tests--events
                  '(let ((lint-x (source)) (lint-y lint-x) lint-z _quiet lint-w)
                     (let* ((lint-x lint-y) (lint-next lint-x))
                       (setq lint-next (first-value) lint-free (second-value)))))
                 '((call source 0 nil) (state) (free lint-x)
                   (call first-value 0 nil) (call second-value 0 nil) (state) (free lint-free)
                   (unused lint-w) (unused lint-z) (unused lint-x)))))

(ert-deftest romacs-lint-tests-lambda-and-handler-scope ()
  "An inline lambda evaluates arguments outside its bindings and stays
inside the enclosing function.  The error variable belongs to handlers."
  (should (equal (romacs-lint-tests--events
                  '(function
                    (lambda (x &optional lint-fluid &rest xs)
                      ((lambda (lint-arg)
                         (condition-case lint-err
                             (use lint-err lint-arg x)
                           (error (recover lint-err xs lint-fluid))))
                       (prepare lint-arg))))
                  'lint-fluid)
                 '((enter) (state) (call prepare 1 nil) (state) (free lint-arg)
                   (call use 3 nil) (state) (free lint-err)
                   (call recover 3 nil) (state) (leave)))))

(ert-deftest romacs-lint-tests-guard-scope ()
  "A later clause inherits only the failure of earlier tests.
Short-circuit forms add their own guards in evaluation order."
  (let ((events (romacs-lint-tests--events
                 '(cond ((not (fboundp 'a)))
                        ((boundp 'b) (and (fboundp 'c) #'c))
                        (t (or (not (fboundp 'd)) #'d))))))
    (should (equal (assq 'function events)
                   '(function c ((function . c) (variable . b) (function . a)))))
    (should (equal (car (last events)) '(function d ((function . d) (function . a)))))))

(ert-deftest romacs-lint-tests-state-in-a-body ()
  "A body that reads, writes or binds a variable not its own, or saves the
buffer's state, reaches the machine's state; one that keeps to its own
variables does not."
  (cl-flet ((callees (source)
              (romacs-lint--inner-callees
               (romacs-lint-tests--events (romacs-lint--expand (read source))))))
    (should (equal (callees "(defun f (x) (let ((y (car x))) (setq y (cdr y)) y))") '(car cdr)))
    (should (memq 'romacs-lint--state (callees "(defun f (x) (car (list x fill-column)))")))
    (should (memq 'romacs-lint--state (callees "(defun f (x) (setq fill-column x))")))
    (should (memq 'romacs-lint--state (callees "(defun f (x) (let ((fill-column x)) (car x)))")))
    (should (memq 'romacs-lint--state (callees "(defun f (x) (save-excursion (car x)))")))
    (should (memq 'romacs-lint--state (callees "(defun f (fill-column) (car fill-column))")))))

(ert-deftest romacs-lint-tests-struct-layout ()
  "A struct laid out other than its base is a hint; the same layout is not."
  (let ((base (car (romacs-lint-modules-read "(cl-defstruct (thing (:copier nil)) \"A thing.\" a (b 1) c)")))
        (same (car (romacs-lint-modules-read "(cl-defstruct thing a (b 2 :read-only t) c)")))
        (moved (car (romacs-lint-modules-read "(cl-defstruct thing a new b c)"))))
    (should-not (romacs-lint--layout-changes base same))
    (should (string-match-p "cl-defstruct `thing' changes layout (was (a b c), now (a new b c))"
                            (nth 2 (car (romacs-lint--layout-changes base moved)))))))

(ert-deftest romacs-lint-tests-line-pins ()
  "A string naming a line of a file of the tree is a warning; of any other
file, or a line of nothing, is not."
  (let ((root (file-name-as-directory (make-temp-file "romacs-lint-tests-root-" t))))
    (unwind-protect
        (progn
          (make-directory (expand-file-name "crates/a/src" root) t)
          (write-region "" nil (expand-file-name "crates/a/src/lib.rs" root) nil 'silent)
          (let ((pins (romacs-lint--line-pins "x\n(\"crates/a/src/lib.rs:12\" \"src/lib.rs:3\" \"crates/a/src/gone.rs:4\")\n" root)))
            (should (equal (mapcar #'car pins) '(2)))
            (should (string-match-p "pins a line of crates/a/src/lib.rs" (nth 2 (car pins))))))
      (delete-directory root t))))

(defconst romacs-lint-tests--root
  (locate-dominating-file (or load-file-name buffer-file-name) "Cargo.lock")
  "The repository this file is in, found as it loads: its tests run after
`load-file-name' is gone, in a directory of their own.")

(ert-deftest romacs-lint-tests-key-hints ()
  "A string of UI Lisp spelling keys as a hint line does is a warning;
counts, a command's \\=\\[...] and a bundled package's strings are not."
  (let* ((root (expand-file-name romacs-lint-tests--root))
         (text (concat romacs-lint-tests--cookie "\n"
                       "(message \"s search · j saved · q quit\")\n"
                       "(message \"3 files · 2 dirs\")\n"
                       "(message \"\\\\[romacs-mail-search] search · \\\\[quit-window] quit\")\n"
                       ";; C-c compose · q quit\n")))
    (dolist (path '("lisp/mail/romacs-lint-tests-ui.el" "lisp/romacs/ui/romacs-lint-tests-ui.el"
                    "lisp/romacs/search/romacs-lint-tests-ui.el"))
      (should (equal (mapcar #'car (romacs-lint--key-hints text (expand-file-name path root) root))
                     '(2))))
    (should-not (romacs-lint--key-hints
                 text (expand-file-name "lisp/packages/p/romacs-lint-tests-ui.el" root) root))))

(ert-deftest romacs-lint-tests-the-loadup-bootstrap ()
  "The lint gives its findings on the file that boots the machine, which
it loads into a machine already booted.  It runs in a machine of its own:
loading that file leaves the one that loads it changed."
  (let* ((root romacs-lint-tests--root)
         (host (expand-file-name invocation-name invocation-directory))
         (file (expand-file-name "lisp/romacs/session/romacs-loadup-bootstrap.el" root))
         (status nil))
    (skip-unless (and root (file-exists-p file)))
    (with-temp-buffer
      (setq status (call-process host nil t nil "-Q" "--batch" "-L" (expand-file-name "lisp/emacs-lisp" root)
                                 "-l" "romacs-lint" "-f" "romacs-lint-batch" file))
      (should (memq status '(0 1)))
      (goto-char (point-min))
      (should (re-search-forward "^romacs-lint: 1 file, " nil t)))))

(ert-deftest romacs-lint-tests-each-file-alone ()
  "tools/romacs-lint judges each file in a machine of its own, working in a
private home: a file that empties `load-path' leaves the next file's
judgement alone, and a file that writes where it runs writes nothing into
the tree."
  (let* ((root romacs-lint-tests--root)
         (host (expand-file-name invocation-name invocation-directory))
         (dir (file-name-as-directory (make-temp-file "romacs-lint-tests-alone-" t)))
         (poison (expand-file-name "a-poison.el" dir))
         (plain (expand-file-name "b-plain.el" dir))
         (status nil))
    (skip-unless (and root (executable-find "python3")))
    (unwind-protect
        (progn
          (with-temp-file poison
            (insert romacs-lint-tests--cookie "\n(setq load-path nil)\n(write-region \"\" nil \"romacs-lint-tests-written\")\n"))
          (with-temp-file plain
            (insert romacs-lint-tests--cookie "\n(require 'ring)\n(defun romacs-lint-tests--n (x) (ring-length x))\n"))
          (with-temp-buffer
            (let ((default-directory root))
              (setq status (call-process "python3" nil t nil "-B" "tools/romacs-lint" "--binary" host "--all" poison plain)))
            (should (eql status 0))
            (should (string-match-p "^romacs-lint: 2 files, 0 errors" (buffer-string))))
          (should-not (file-exists-p (expand-file-name "romacs-lint-tests-written" root))))
      (delete-directory dir t))))

(ert-deftest romacs-lint-tests-arglist-arity ()
  "An argument list's arity, as `func-arity' would give its function's."
  (should (equal (romacs-lint--arglist-arity '(a b)) '(2 . 2)))
  (should (equal (romacs-lint--arglist-arity '(a &optional b c)) '(1 . 3)))
  (should (equal (romacs-lint--arglist-arity '(&rest all)) '(0 . many)))
  (should (equal (romacs-lint--arglist-arity '(a &key b)) '(1 . many))))

;;;; Module boundaries

(defconst romacs-lint-tests--core
  '("lisp/agents/romacs-agent-core.el"
    ";;; romacs-agent-core.el --- x  -*- lexical-binding: t -*-"
    "(defun romacs-agent--secret () \"Secret.\" 1)"
    "(defvar romacs-agent--state nil \"State.\")"
    "(defun romacs-agent-open () \"Open.\" (romacs-agent--secret))"
    "(provide 'romacs-agent-core)")
  "An agents file with internals, `--' names, and a public entry point.")

(defconst romacs-lint-tests--panel
  '("lisp/ui/romacs-panel.el"
    ";;; romacs-panel.el --- x  -*- lexical-binding: t -*-"
    "(require 'romacs-agent-core)"
    "(defun romacs-panel-show () \"Show.\" (romacs-agent--secret) (romacs-agent-open))"
    "(defun romacs-panel-state () \"State.\" romacs-agent--state)"
    "(provide 'romacs-panel)")
  "A ui file that reaches into the agents' internals twice.")

(defun romacs-lint-tests--write-tree (root files)
  "Write FILES, ((PATH . LINES)...), under ROOT, with a lisp/bundled.json
whose subsystem directories are agents and ui."
  (with-temp-file (expand-file-name "Cargo.lock" root))
  (make-directory (expand-file-name "lisp" root))
  (with-temp-file (expand-file-name "lisp/bundled.json" root)
    (insert "{\"directories\": [\"agents\", \"ui\"], \"packages\": \"packages\", \"off_path\": [\"vm\"],"
            " \"owned\": [\"lisp/org/org-ours.el\"], \"files\": []}"))
  (pcase-dolist (`(,path . ,lines) files)
    (let ((file (expand-file-name path root)))
      (make-directory (file-name-directory file) t)
      (with-temp-file file (insert (string-join lines "\n") "\n")))))

(defun romacs-lint-tests--what (finding)
  "FINDING, (LINE LEVEL TEXT), as \"LINE LEVEL: WHAT\", its fix dropped.
A finding with no fix fails the test."
  (let ((parts (split-string (nth 2 finding) "; fix: ")))
    (should (and (cadr parts) (not (string-empty-p (cadr parts)))))
    (format "%d %s: %s" (nth 0 finding) (nth 1 finding) (car parts))))

(defun romacs-lint-tests--modules (files &rest paths)
  "The module findings of each of PATHS in a tree of FILES, ((PATH . LINES)...),
as ((PATH \"LINE LEVEL: WHAT\"...)...)."
  (let ((root (file-name-as-directory (make-temp-file "romacs-lint-modules-" t))))
    (unwind-protect
        (progn
          (romacs-lint-tests--write-tree root files)
          (mapcar (lambda (path)
                    (let ((file (expand-file-name path root)))
                      (cons path (mapcar #'romacs-lint-tests--what
                                         (romacs-lint-modules-findings
                                          file (car (romacs-lint-modules-read (romacs-lint--file-text file))) root)))))
                  paths))
      (delete-directory root t))))

(ert-deftest romacs-lint-tests-modules-explicit-owner ()
  "An owned file in a shared directory owns its private namespace."
  (let ((result (romacs-lint-tests--modules
                 '(("lisp/org/org-ours.el" "(defun org-ours--private () nil)")
                   ("lisp/ui/romacs-panel.el" "(defun romacs-panel () (org-ours--private))"))
                 "lisp/ui/romacs-panel.el")))
    (should (equal (cdar result)
                   '("1 warning: in romacs-panel: reaches `org-ours--private', internal to lisp/org/org-ours.el of subsystem org")))))

(ert-deftest romacs-lint-tests-modules-foreign-internals ()
  "A `--' function or variable another subsystem owns is reached across
its boundary; a public entry point is not, nor a sibling's internals
reached down the require DAG of one subsystem."
  (let ((results (romacs-lint-tests--modules
                  (list romacs-lint-tests--core romacs-lint-tests--panel
                        '("lisp/agents/romacs-agent-view.el"
                          ";;; romacs-agent-view.el --- x  -*- lexical-binding: t -*-"
                          "(require 'romacs-agent-core)"
                          "(defun romacs-agent-view () \"View.\" (list (romacs-agent--secret) romacs-agent--state))"
                          "(provide 'romacs-agent-view)"))
                  "lisp/ui/romacs-panel.el" "lisp/agents/romacs-agent-view.el" "lisp/agents/romacs-agent-core.el")))
    (should (equal (cdr (assoc "lisp/ui/romacs-panel.el" results))
                   '("3 warning: in romacs-panel-show: reaches `romacs-agent--secret', internal to lisp/agents/romacs-agent-core.el of subsystem agents"
                     "4 warning: in romacs-panel-state: reaches `romacs-agent--state', internal to lisp/agents/romacs-agent-core.el of subsystem agents")))
    (should-not (cdr (assoc "lisp/agents/romacs-agent-view.el" results)))
    (should-not (cdr (assoc "lisp/agents/romacs-agent-core.el" results)))))

(ert-deftest romacs-lint-tests-modules-cycles ()
  "A `require' that closes a cycle is an error in each file of it, naming
the cycle from that file; a compile-time require is an edge, a require
in a function is not."
  (let ((file (lambda (path &rest lines)
                `(,path ,(format ";;; %s --- x  -*- lexical-binding: t -*-" (file-name-nondirectory path))
                        ,@lines ,(format "(provide '%s)" (file-name-base path))))))
    (should (equal (romacs-lint-tests--modules
                    (list (funcall file "lisp/agents/romacs-agent-a.el" "(require 'romacs-agent-b)")
                          (funcall file "lisp/agents/romacs-agent-b.el" "(require 'romacs-agent-a)")
                          (funcall file "lisp/ui/romacs-c.el" "(require 'romacs-d)"
                                   "(defun romacs-c-late () \"Late.\" (require 'romacs-f))")
                          (funcall file "lisp/ui/romacs-d.el" "(eval-when-compile (require 'romacs-e))")
                          (funcall file "lisp/ui/romacs-e.el" "(require 'romacs-c)")
                          (funcall file "lisp/ui/romacs-f.el" "(require 'romacs-c)"))
                    "lisp/agents/romacs-agent-a.el" "lisp/agents/romacs-agent-b.el"
                    "lisp/ui/romacs-c.el" "lisp/ui/romacs-d.el" "lisp/ui/romacs-e.el" "lisp/ui/romacs-f.el")
                   '(("lisp/agents/romacs-agent-a.el" "2 error: requires lisp/agents/romacs-agent-b.el, which closes a require cycle: lisp/agents/romacs-agent-a.el -> lisp/agents/romacs-agent-b.el -> lisp/agents/romacs-agent-a.el")
                     ("lisp/agents/romacs-agent-b.el" "2 error: requires lisp/agents/romacs-agent-a.el, which closes a require cycle: lisp/agents/romacs-agent-b.el -> lisp/agents/romacs-agent-a.el -> lisp/agents/romacs-agent-b.el")
                     ("lisp/ui/romacs-c.el" "2 error: requires lisp/ui/romacs-d.el, which closes a require cycle: lisp/ui/romacs-c.el -> lisp/ui/romacs-d.el -> lisp/ui/romacs-e.el -> lisp/ui/romacs-c.el")
                     ("lisp/ui/romacs-d.el" "2 error: requires lisp/ui/romacs-e.el, which closes a require cycle: lisp/ui/romacs-d.el -> lisp/ui/romacs-e.el -> lisp/ui/romacs-c.el -> lisp/ui/romacs-d.el")
                     ("lisp/ui/romacs-e.el" "2 error: requires lisp/ui/romacs-c.el, which closes a require cycle: lisp/ui/romacs-e.el -> lisp/ui/romacs-c.el -> lisp/ui/romacs-d.el -> lisp/ui/romacs-e.el")
                     ("lisp/ui/romacs-f.el"))))))

(ert-deftest romacs-lint-tests-modules-self-require ()
  "A file that requires the feature it provides is a cycle of one, and
naming its own definitions is no reach upward."
  (should (equal (romacs-lint-tests--modules
                  '(("lisp/ui/romacs-self.el"
                     ";;; romacs-self.el --- x  -*- lexical-binding: t -*-"
                     "(require 'romacs-self)"
                     "(defun romacs-self-run () \"Run.\" (romacs-self--step))"
                     "(defun romacs-self--step () \"Step.\" 1)"
                     "(provide 'romacs-self)"))
                  "lisp/ui/romacs-self.el")
                 '(("lisp/ui/romacs-self.el" "2 error: requires lisp/ui/romacs-self.el, which closes a require cycle: lisp/ui/romacs-self.el -> lisp/ui/romacs-self.el")))))

(ert-deftest romacs-lint-tests-modules-upward ()
  "A lower file that names a function, a variable, a keymap or a mode a
higher one defines, the higher requiring it through a middle one, reaches
upward: a `declare-function' and a valueless `defvar' too.  The lower file
is told, and the higher one at the `require' the way down starts with."
  (let* ((top "lisp/agents/romacs-agent-top.el")
         (results
          (romacs-lint-tests--modules
           `(("lisp/agents/romacs-agent-base.el"
              ";;; romacs-agent-base.el --- x  -*- lexical-binding: t -*-"
              "(declare-function romacs-agent-top-run \"romacs-agent-top\" ())"
              "(defvar romacs-agent-top-map)"
              "(defun romacs-agent-base-go () \"Go.\" (romacs-agent-top-run) (keymapp romacs-agent-top-map))"
              "(defun romacs-agent-base-mode-p () \"Mode.\" (derived-mode-p 'romacs-agent-top-mode) romacs-agent-top-mode-map)"
              "(provide 'romacs-agent-base)")
             ("lisp/agents/romacs-agent-mid.el"
              ";;; romacs-agent-mid.el --- x  -*- lexical-binding: t -*-"
              "(require 'romacs-agent-base)"
              "(defun romacs-agent-mid-go () \"Go.\" (romacs-agent-base-go))"
              "(provide 'romacs-agent-mid)")
             (,top
              ";;; romacs-agent-top.el --- x  -*- lexical-binding: t -*-"
              "(require 'romacs-agent-mid)"
              "(defun romacs-agent-top-run () \"Run.\" (romacs-agent-mid-go))"
              "(defvar-keymap romacs-agent-top-map :doc \"Keys.\" \"r\" #'romacs-agent-top-run)"
              "(define-derived-mode romacs-agent-top-mode special-mode \"Top\" \"Top.\")"
              "(provide 'romacs-agent-top)"))
           "lisp/agents/romacs-agent-base.el" "lisp/agents/romacs-agent-mid.el" top))
         (of (concat " of " top ", a higher layer that requires this file"))
         (below "2 warning: lisp/agents/romacs-agent-base.el, which this file requires, names its "))
    (should (equal (cdr (assoc "lisp/agents/romacs-agent-base.el" results))
                   (list (concat "2 warning: names `romacs-agent-top-run'" of)
                         (concat "3 warning: in romacs-agent-top-map: names `romacs-agent-top-map'" of)
                         (concat "4 warning: in romacs-agent-base-go: names `romacs-agent-top-run'" of)
                         (concat "4 warning: in romacs-agent-base-go: names `romacs-agent-top-map'" of)
                         (concat "5 warning: in romacs-agent-base-mode-p: names `romacs-agent-top-mode'" of)
                         (concat "5 warning: in romacs-agent-base-mode-p: names `romacs-agent-top-mode-map'" of))))
    (should-not (cdr (assoc "lisp/agents/romacs-agent-mid.el" results)))
    (should (equal (cdr (assoc top results))
                   (list (concat below "`romacs-agent-top-run'")
                         (concat below "`romacs-agent-top-map' (in romacs-agent-top-map)")
                         (concat below "`romacs-agent-top-run' (in romacs-agent-base-go)")
                         (concat below "`romacs-agent-top-map' (in romacs-agent-base-go)")
                         (concat below "`romacs-agent-top-mode' (in romacs-agent-base-mode-p)")
                         (concat below "`romacs-agent-top-mode-map' (in romacs-agent-base-mode-p)"))))))

(ert-deftest romacs-lint-tests-modules-tests-exempt ()
  "A test file is no subsystem: it may reach any internal.  Through the
lint, a ui file's reach into the agents' internals is reported."
  (let* ((test-file '("test/romacs/lisp/romacs-agent-core-tests.el"
                      ";;; romacs-agent-core-tests.el --- x  -*- lexical-binding: t -*-"
                      "(require 'romacs-agent-core)"
                      "(defun romacs-agent-core-tests--x () (romacs-agent--secret) romacs-agent--state)"))
         (results (romacs-lint-tests--modules (list romacs-lint-tests--core romacs-lint-tests--panel test-file)
                                              (car test-file))))
    (should (equal results (list (list (car test-file)))))
    (let ((linted (romacs-lint-tests--tree-lint (list romacs-lint-tests--core romacs-lint-tests--panel test-file))))
      (should (romacs-lint-tests--some "^3 warning: in romacs-panel-show: reaches `romacs-agent--secret'"
                                       (cdr (assoc "lisp/ui/romacs-panel.el" linted))))
      (should-not (romacs-lint-tests--some "reaches `" (cdr (assoc (car test-file) linted)))))))

(ert-deftest romacs-lint-tests-modules-ratchet ()
  "A module finding the base also gives is the same finding, wherever its
line moved: the base's copy, linted outside the tree with
`romacs-lint-root' as tools/romacs-lint lints it, gives the old reach with
the same text, so only the new one counts."
  (let ((root (file-name-as-directory (make-temp-file "romacs-lint-modules-" t)))
        (copy (file-name-as-directory (make-temp-file "romacs-lint-base-" t)))
        (key (lambda (finding) (car (split-string (nth 2 finding) "; fix: ")))))
    (unwind-protect
        (let* ((path "lisp/ui/romacs-panel.el")
               (base `(,path ,(nth 1 romacs-lint-tests--panel) ";; Older." ,@(nthcdr 2 (butlast romacs-lint-tests--panel 2))
                             "(provide 'romacs-panel)"))
               (head (progn (romacs-lint-tests--write-tree root (list romacs-lint-tests--core romacs-lint-tests--panel))
                            (make-directory (expand-file-name "lisp/ui" copy) t)
                            (with-temp-file (expand-file-name path copy) (insert (string-join (cdr base) "\n") "\n"))
                            (cl-remove-if-not (lambda (f) (string-search "reaches `" (nth 2 f)))
                                              (romacs-lint-file (expand-file-name path root)))))
               (old (let ((romacs-lint-root root))
                      (cl-remove-if-not (lambda (f) (string-search "reaches `" (nth 2 f)))
                                        (romacs-lint-file (expand-file-name path copy))))))
          (should (equal (mapcar #'car old) '(4)))
          (should (equal (mapcar #'car head) '(3 4)))
          (should (equal (cl-set-difference (mapcar key head) (mapcar key old) :test #'equal)
                         '("in romacs-panel-state: reaches `romacs-agent--state', internal to lisp/agents/romacs-agent-core.el of subsystem agents"))))
      (delete-directory root t)
      (delete-directory copy t))))

(ert-deftest romacs-lint-tests-modules-nested-romacs ()
  "Under `lisp/romacs/<domain>/', sibling subdirectories share a subsystem,
foreign domains and non-`romacs-' namespaces are still caught, and unlisted
or missing directories are not treated as owned."
  (let ((root (file-name-as-directory (make-temp-file "romacs-lint-nested-" t))))
    (unwind-protect
        (let ((files
               '(("lisp/romacs/agents/chat/romacs-agent-core.el"
                  ";;; romacs-agent-core.el --- x  -*- lexical-binding: t -*-"
                  "(defun romacs-agent--secret () \"Secret.\" 1)"
                  "(provide 'romacs-agent-core)")
                 ("lisp/romacs/lean/lean-mode.el"
                  ";;; lean-mode.el --- x  -*- lexical-binding: t -*-"
                  "(defun lean--internal () \"Internal.\" 1)"
                  "(provide 'lean-mode)")
                 ("lisp/romacs/ui/themes/romacs-theme.el"
                  ";;; romacs-theme.el --- x  -*- lexical-binding: t -*-"
                  "(defun romacs-theme--stock () \"Stock.\" 1)"
                  "(provide 'romacs-theme)")
                 ("lisp/romacs/ui/romacs-panel.el"
                  ";;; romacs-panel.el --- x  -*- lexical-binding: t -*-"
                  "(require 'romacs-theme)"
                  "(defun romacs-panel-show () \"Show.\" (romacs-theme--stock) (romacs-agent--secret) (lean--internal))"
                  "(provide 'romacs-panel)")
                 ("lisp/romacs/unlisted/stray.el"
                  ";;; stray.el --- x  -*- lexical-binding: t -*-"
                  "(defun stray--secret () \"Secret.\" 1)"))))
          (with-temp-file (expand-file-name "Cargo.lock" root))
          (make-directory (expand-file-name "lisp" root))
          (with-temp-file (expand-file-name "lisp/bundled.json" root)
            (insert "{\"directories\": [\"romacs/agents\", \"romacs/agents/chat\", \"romacs/ui\","
                    " \"romacs/ui/themes\", \"romacs/lean\", \"romacs/missing\"],"
                    " \"packages\": \"packages\", \"off_path\": [\"vm\"], \"owned\": [], \"files\": []}"))
          (pcase-dolist (`(,path . ,lines) files)
            (let ((file (expand-file-name path root)))
              (make-directory (file-name-directory file) t)
              (with-temp-file file (insert (string-join lines "\n") "\n"))))
          (let* ((layout (romacs-lint-modules--layout root))
                 (panel (expand-file-name "lisp/romacs/ui/romacs-panel.el" root))
                 (findings (mapcar #'romacs-lint-tests--what
                                   (romacs-lint-modules-findings
                                    panel (car (romacs-lint-modules-read (romacs-lint--file-text panel))) root))))
            (should (romacs-lint-modules--own-p "lisp/romacs/ui/themes/romacs-theme.el" layout))
            (should-not (romacs-lint-modules--own-p "lisp/romacs/unlisted/stray.el" layout))
            (should-not (romacs-lint-modules--own-p "lisp/romacs/ui/deep/unlisted.el" layout))
            (should (equal findings
                           '("3 warning: in romacs-panel-show: reaches `romacs-agent--secret', internal to lisp/romacs/agents/chat/romacs-agent-core.el of subsystem agents"
                             "3 warning: in romacs-panel-show: reaches `lean--internal', internal to lisp/romacs/lean/lean-mode.el of subsystem lean")))))
      (delete-directory root t))))

(provide 'romacs-lint-tests)
;;; romacs-lint-tests.el ends here
