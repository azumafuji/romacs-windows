;;; romacs-commands-tests.el --- M-x over the kept command set -*- lexical-binding: t; -*-
(require 'ert)
(require 'bytecomp)
(require 'oclosure)
(require 'romacs-commands)
(require 'romacs-fzf)
(require 'romacs-orderless)

(oclosure-define romacs-commands-tests--bad-command
  "A function whose interactive form signals an error.")

(cl-defmethod oclosure-interactive-form ((_ romacs-commands-tests--bad-command))
  (error "Broken interactive form"))

(defun romacs-commands-tests--keys (strings)
  "M-x's candidates for each of STRINGS, as its table lists them on
successive keys, and as simple.el's table over the obarray lists them."
  (let* ((buffer (current-buffer))
         (pred (romacs-commands--predicate buffer))
         (table (romacs-commands--table pred buffer)))
    (mapcar (lambda (string)
              (list (all-completions string table pred)
                    ;; Any other predicate gets simple.el's table.
                    (all-completions string table (lambda (sym) (funcall pred sym)))))
            strings)))

(defun romacs-commands-tests--offered-p (name)
  "Whether M-x offers command NAME now, kept answers and all."
  (let* ((buffer (current-buffer))
         (pred (romacs-commands--predicate buffer)))
    (and (member name (all-completions "mx-test-" (romacs-commands--table pred buffer) pred))
         t)))

(defmacro romacs-commands-tests--with (&rest body)
  "Run BODY with M-x's default predicate and its definitions undone."
  `(let ((read-extended-command-predicate #'command-completion-default-include-p)
         (romacs-commands--kept nil))
     (unwind-protect (progn ,@body)
       (mapatoms (lambda (sym)
                   (when (string-prefix-p "mx-test-" (symbol-name sym))
                     (fmakunbound sym)
                     (setplist sym nil)))))))

(ert-deftest romacs-commands-lists-what-the-obarray-lists ()
  (romacs-commands-tests--with
   (with-temp-buffer
     (emacs-lisp-mode)
     (dolist (both (romacs-commands-tests--keys '("" "f" "fi" "find-f" "emacs-lisp-" "zzz")))
       (should (equal (car both) (cadr both)))))))

(ert-deftest romacs-commands-follow-each-definition-between-keys ()
  (romacs-commands-tests--with
   (should-not (romacs-commands-tests--offered-p "mx-test-a"))
   (defun mx-test-a () (interactive))
   (should (romacs-commands-tests--offered-p "mx-test-a"))
   (defalias 'mx-test-b 'mx-test-a)
   (should (romacs-commands-tests--offered-p "mx-test-b"))
   (fset 'mx-test-a (lambda () 1))
   (should-not (romacs-commands-tests--offered-p "mx-test-a"))
   (should-not (romacs-commands-tests--offered-p "mx-test-b"))
   (autoload 'mx-test-c "mx-test-none" nil t)
   (should (romacs-commands-tests--offered-p "mx-test-c"))
   (fmakunbound 'mx-test-c)
   (should-not (romacs-commands-tests--offered-p "mx-test-c"))
   (defun mx-test-d () 1)
   (advice-add 'mx-test-d :around
               (lambda (f &rest args) (interactive) (apply f args))
               '((name . mx-test-advice)))
   (should (romacs-commands-tests--offered-p "mx-test-d"))
   (defun mx-test-e () (interactive))
   (should (romacs-commands-tests--offered-p "mx-test-e"))
   (unintern "mx-test-e" obarray)
   (should-not (romacs-commands-tests--offered-p "mx-test-e"))))

(ert-deftest romacs-commands-follow-properties-and-modes ()
  (romacs-commands-tests--with
   (defun mx-test-a () (interactive))
   (should (romacs-commands-tests--offered-p "mx-test-a"))
   (put 'mx-test-a 'completion-predicate #'ignore)
   (should-not (romacs-commands-tests--offered-p "mx-test-a"))
   (defun mx-test-org () (interactive nil org-mode))
   (with-temp-buffer
     (should-not (romacs-commands-tests--offered-p "mx-test-org"))
     (setq major-mode 'org-mode)
     (should (romacs-commands-tests--offered-p "mx-test-org")))))

(define-minor-mode romacs-commands-tests--minor-mode "A local minor mode for M-x's tests.")

(ert-deftest romacs-commands-follow-a-minor-mode-turned-off ()
  (romacs-commands-tests--with
   (defun mx-test-in-minor () (interactive nil romacs-commands-tests--minor-mode))
   (with-temp-buffer
     (romacs-commands-tests--minor-mode 1)
     (push 'romacs-commands-tests--other-mode local-minor-modes)
     (should (romacs-commands-tests--offered-p "mx-test-in-minor"))
     ;; Not the list's head: turning it off edits the list in place.
     (romacs-commands-tests--minor-mode -1)
     (should-not (romacs-commands-tests--offered-p "mx-test-in-minor")))))

(ert-deftest romacs-commands-ask-a-command-s-own-predicate-on-each-key ()
  (romacs-commands-tests--with
   (let ((offered t))
     (defun mx-test-a () (interactive))
     (put 'mx-test-a 'completion-predicate (lambda (_ _) offered))
     (should (romacs-commands-tests--offered-p "mx-test-a"))
     (setq offered nil)
     (should-not (romacs-commands-tests--offered-p "mx-test-a")))))

(ert-deftest romacs-commands-ask-any-other-predicate-on-each-key ()
  (romacs-commands-tests--with
   (let* ((offered t)
          (read-extended-command-predicate (lambda (_ _) offered)))
     (defun mx-test-a () (interactive))
     (should (romacs-commands-tests--offered-p "mx-test-a"))
     (setq offered nil)
     (should-not (romacs-commands-tests--offered-p "mx-test-a")))))

(ert-deftest romacs-commands-skip-a-command-that-signals ()
  (romacs-commands-tests--with
   (defun mx-test-good () (interactive))
   (fset 'mx-test-bad (oclosure-lambda (romacs-commands-tests--bad-command) () nil))
   (should-error (commandp 'mx-test-bad) :type 'error)
   (let ((debug-on-error t)
         (read-extended-command-predicate (lambda (_ _) t))
         (romacs-commands--reported-command-errors (make-hash-table :test #'eq))
         (messages nil))
     (cl-letf (((symbol-function 'message)
                (lambda (format &rest args)
                  (let ((text (apply #'format format args)))
                    (when (string-match-p "mx-test-bad" text)
                      (push text messages))))))
       (let* ((buffer (current-buffer))
              (pred (romacs-commands--predicate buffer))
              (table (romacs-commands--table pred buffer)))
         (should (equal (all-completions "mx-test-" table pred) '("mx-test-good")))
         (should (equal (all-completions "mx-test-g" table pred) '("mx-test-good")))
         (should-not (test-completion "mx-test-bad" table pred))))
     (should (= (length messages) 1))
     (should (string-match-p "Broken interactive form" (car messages))))))

(ert-deftest romacs-commands-offer-an-obsolete-command-typed-in-full ()
  (romacs-commands-tests--with
   (defun mx-test-old () (interactive))
   (put 'mx-test-old 'byte-obsolete-info (list nil nil "1.1"))
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer)))
     (should-not (all-completions "mx-test-ol" table pred))
     (should (equal (all-completions "mx-test-old" table pred)
                    '("mx-test-old"))))))

(defun romacs-commands-tests--strings (result)
  "Extract plain candidate strings from completion RESULT."
  (let (out)
    (while (consp result)
      (push (substring-no-properties (car result)) out)
      (setq result (cdr result)))
    (nreverse out)))

(defun romacs-commands-tests--complete (style query table pred)
  "Run `completion-all-completions' with STYLE for QUERY over TABLE and PRED."
  (let ((completion-styles (list style))
        (completion-category-defaults nil)
        (completion-category-overrides nil))
    (completion-all-completions query table pred (length query))))

(ert-deftest romacs-commands-snapshot-reuses-backing-list-and-keeps-metadata ()
  (romacs-commands-tests--with
   (defun mx-test-snap-alpha () (interactive))
   (defun mx-test-snap-zygote () (interactive))
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer))
          (names (car (romacs-completion-list "" table pred))))
     (should (eq names (nth 3 romacs-commands--kept)))
     (should (eq (car (romacs-completion-list "" table pred)) names))
     (should (eq (romacs-completion-candidates "" table pred) t))
     (let ((suggest-key-bindings t))
       (should (equal (completion-metadata "" table pred)
                      '(metadata
                        (affixation-function . read-extended-command--affixation)
                        (category . command)))))
     (let ((suggest-key-bindings nil))
       (should (equal (completion-metadata "" table pred) '(metadata))))
     (should (equal (romacs-commands-tests--strings
                     (romacs-commands-tests--complete 'fzf "mx-test-snap-zy" table pred))
                    '("mx-test-snap-zygote")))
     (should (equal (romacs-commands-tests--strings
                     (romacs-commands-tests--complete 'orderless "mx-test-snap al" table pred))
                    '("mx-test-snap-alpha")))
     (should (equal (try-completion "mx-test-snap-z" table pred) "mx-test-snap-zygote"))
     (should (test-completion "mx-test-snap-alpha" table pred))
     (should (equal (completion-boundaries "mx-test-" table pred "") '(0 . 0))))))

(ert-deftest romacs-commands-snapshot-returns-fresh-spines-and-unmutated-strings ()
  (romacs-commands-tests--with
   (defun mx-test-spine-one () (interactive))
   (defun mx-test-spine-two () (interactive))
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer))
          (backing (car (romacs-completion-list "" table pred)))
          (orig (copy-sequence backing))
          (all-direct (all-completions "" table pred))
          (fzf-blank (let ((completion-lazy-hilit t) (completion-lazy-hilit-fn nil))
                       (romacs-commands-tests--complete 'fzf "" table pred)))
          (fzf-spaces (let ((completion-lazy-hilit t) (completion-lazy-hilit-fn nil))
                        (romacs-commands-tests--complete 'fzf "   " table pred)))
          (fzf-eager (let ((completion-lazy-hilit nil))
                       (romacs-commands-tests--complete 'fzf "mx-test-spine" table pred)))
          (fzf-lazy (let ((completion-lazy-hilit t) (completion-lazy-hilit-fn nil))
                      (romacs-commands-tests--complete 'fzf "mx-test-spine" table pred))))
     (should (member "mx-test-spine-one" (romacs-commands-tests--strings fzf-blank)))
     (should (member "mx-test-spine-two" (romacs-commands-tests--strings fzf-spaces)))
     (dolist (res (list all-direct fzf-blank fzf-spaces fzf-eager fzf-lazy))
       (should-not (eq res backing))
       (setcar res "mutated")
       (setcdr res nil))
     (should (equal backing orig))
     (dolist (name '("mx-test-spine-one" "mx-test-spine-two"))
       (let ((entry (car (member name backing))))
         (should entry)
         (should-not (text-properties-at 0 entry)))))))

(ert-deftest romacs-commands-snapshot-respects-predicates-prefix-and-regexps ()
  (romacs-commands-tests--with
   (defun mx-test-pred-only () (interactive))
   (defvar mx-test-pred-var 1)
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer))
          (wrapped (lambda (sym) (funcall pred sym)))
          (backing (car (romacs-completion-list "" table pred))))
     (should (eq backing (nth 3 romacs-commands--kept)))
     ;; Different predicates and nil must bypass the command snapshot.
     (should-not (eq (car (romacs-completion-list "" table nil)) backing))
     (should-not (eq (car (romacs-completion-list "" table wrapped)) backing))
     (should (member "mx-test-pred-var"
                     (romacs-commands-tests--strings
                      (romacs-commands-tests--complete 'fzf "mx-test-pred-var" table nil))))
     (should-not (member "mx-test-pred-var"
                         (romacs-commands-tests--strings
                          (romacs-commands-tests--complete 'fzf "mx-test-pred-var" table pred))))
     (should (equal (romacs-commands-tests--strings
                     (romacs-commands-tests--complete 'fzf "mx-test-pred-on" table wrapped))
                    '("mx-test-pred-only")))
     ;; Non-empty prefix and non-nil `completion-regexp-list' must fall back.
     (should-not (eq (car (romacs-completion-list "mx-test-" table pred)) backing))
     (let ((completion-regexp-list '("\\`mx-test-")))
       (should-not (eq (car (romacs-completion-list "" table pred)) backing))))))

(ert-deftest romacs-commands-snapshot-tracks-epochs-modes-and-dynamic-predicates ()
  (romacs-commands-tests--with
   (with-temp-buffer
     (let* ((buffer (current-buffer))
            (pred (romacs-commands--predicate buffer))
            (table (romacs-commands--table pred buffer))
            (first (car (romacs-completion-list "" table pred))))
       (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table pred))
       (defun mx-test-dyn-a () (interactive))
       (let ((after-def (car (romacs-completion-list "" table pred))))
         (should-not (eq after-def first))
         (should (equal (romacs-commands-tests--strings
                         (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table pred))
                        '("mx-test-dyn-a"))))
       (put 'mx-test-dyn-a 'completion-predicate #'ignore)
       (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table pred))
       (let ((offered t))
         (put 'mx-test-dyn-a 'completion-predicate (lambda (_ _) offered))
         (should (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table pred))
         (setq offered nil)
         (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table pred)))
       (put 'mx-test-dyn-a 'completion-predicate nil)
       (defun mx-test-dyn-minor () (interactive nil romacs-commands-tests--minor-mode))
       (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-minor" table pred))
       (romacs-commands-tests--minor-mode 1)
       (should (romacs-commands-tests--complete 'fzf "mx-test-dyn-minor" table pred))
       (romacs-commands-tests--minor-mode -1)
       (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-minor" table pred))
       ;; Toggling `read-extended-command-predicate' (as M-X does) rebuilds.
       (let ((read-extended-command-predicate nil))
         (should (romacs-commands-tests--complete 'fzf "mx-test-dyn-minor" table pred)))
       ;; Reject-all non-modal predicate asks once per key and returns nil cleanly.
       (let* ((calls 0)
              (read-extended-command-predicate
               (lambda (_ _) (setq calls (1+ calls)) nil))
              (pred2 (romacs-commands--predicate buffer))
              (table2 (romacs-commands--table pred2 buffer)))
         (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn-a" table2 pred2))
         (let ((once calls))
           (should (> once 0))
           (should-not (romacs-commands-tests--complete 'fzf "mx-test-dyn" table2 pred2))
           (should (= (- calls once) once))))))))

(ert-deftest romacs-commands-snapshot-empty-obsolete ()
  (romacs-commands-tests--with
   (defun mx-test-mut-a () (interactive))
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer)))
     ;; Obsolete empty-name symbol (including becoming obsolete during predicate
     ;; evaluation) prepends "" directly without evaluating predicates twice.
     (let* ((existed (intern-soft ""))
            (empty (or existed (intern "")))
            (had-fn (and existed (fboundp empty)))
            (old-fn (and had-fn (symbol-function empty)))
            (old-plist (and existed (copy-sequence (symbol-plist empty))))
            (empty-calls 0))
       (unwind-protect
           (progn
             (defalias empty (lambda () (interactive)))
             (put empty 'byte-obsolete-info (list nil nil "1.1"))
             (put empty 'completion-predicate
                  (lambda (_ _)
                    (setq empty-calls (1+ empty-calls))
                    (= empty-calls 1)))
             (should (member "" (romacs-commands-tests--strings
                                 (romacs-commands-tests--complete 'fzf "" table pred))))
             (should (= empty-calls 1))
             ;; Non-obsolete ## that marks itself obsolete during predicate evaluation.
             (setq empty-calls 0
                   romacs-commands--kept nil)
             (put empty 'byte-obsolete-info nil)
             (put empty 'completion-predicate
                  (lambda (_ _)
                    (setq empty-calls (1+ empty-calls))
                    (put empty 'byte-obsolete-info (list nil nil "1.1"))
                    (= empty-calls 1)))
             (should (member "" (romacs-commands-tests--strings
                                 (romacs-commands-tests--complete 'fzf "" table pred))))
             (should (= empty-calls 1)))
         (if existed
             (progn
               (if had-fn (fset empty old-fn) (fmakunbound empty))
               (setplist empty old-plist))
           (fmakunbound empty)
           (setplist empty nil)
           (unintern "" obarray))
         (setq romacs-commands--kept nil))))))

(ert-deftest romacs-commands-snapshot-mutation-and-errors ()
  (romacs-commands-tests--with
   (defun mx-test-mut-a () (interactive))
   (let* ((buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer)))
     ;; In-place mutation of the backing list falls back safely.
     (let ((backing (car (romacs-completion-list "" table pred))))
       (should (eq backing (nth 3 romacs-commands--kept)))
       (let ((orig-cell (cadr backing)))
         (setcar (cdr backing) '("mx-test-mut-alist" . 1))
         (should (equal (romacs-commands-tests--strings
                         (romacs-commands-tests--complete 'fzf "mx-test-mut-alist" table pred))
                        '("mx-test-mut-alist")))
         (setcar (cdr backing) orig-cell)))
     ;; Static list mutated to a lambda form must not be called as a resolver.
     (let* ((called nil)
            (files (list "alpha.rs" "beta.rs"))
            (static-table (romacs-completion-register-snapshot
                           (lambda (s p a) (complete-with-action a files s p))
                           files)))
       (setcar files 'lambda)
       (setcdr files `((_) (setq called t) (list '("wrong"))))
       (should-not (romacs-completion--snapshot-candidates "" static-table nil))
       (should-not called))
     ;; Real `wrong-type-argument' errors still propagate.
     (let ((romacs-fzf-parallel-threshold 'not-an-integer))
       (should-error (romacs-commands-tests--complete 'fzf "mx-test-mut-a" table pred)
                     :type 'wrong-type-argument)))))

(ert-deftest romacs-commands-snapshot-provenance-with-stateful-predicates ()
  (romacs-commands-tests--with
   (defun mx-test-prov-a () (interactive))
   (defun mx-test-prov-stateful () (interactive))
   (let* ((flip-calls 0)
          (buffer (current-buffer))
          (pred (romacs-commands--predicate buffer))
          (table (romacs-commands--table pred buffer)))
     (put 'mx-test-prov-stateful 'completion-predicate
          (lambda (_ _) (setq flip-calls (1+ flip-calls)) (<= flip-calls 2)))
     ;; Call 1 populates `kept'; call 2 returns mutated `backing' to native fzf;
     ;; recovery must normalize `backing' directly without re-entering `table'
     ;; or flipping the stateful predicate on a 3rd call.
     (let* ((backing (car (romacs-completion-list "" table pred)))
            (orig-second (cadr backing)))
       (should (= flip-calls 1))
       (setcar (cdr backing) '("mx-test-prov-flip" . 1))
       (should (romacs-completion-snapshot-p "" table pred backing))
       (should (= flip-calls 1))
       (should (equal (romacs-commands-tests--strings
                       (romacs-commands-tests--complete 'fzf "mx-test-prov-flip" table pred))
                      '("mx-test-prov-flip")))
       (should (= flip-calls 2))
       (setcar (cdr backing) orig-second))
     ;; Mutated head element normalizes directly without invoking predicate twice.
     (let* ((backing (car (romacs-completion-list "" table pred)))
            (orig-head (car backing))
            (before flip-calls))
       (setcar backing '("mx-test-prov-head" . 1))
       (should (equal (romacs-commands-tests--strings
                       (romacs-commands-tests--complete 'fzf "mx-test-prov-head" table pred))
                      '("mx-test-prov-head")))
       (should (= (- flip-calls before) 1))
       (setcar backing orig-head))
     ;; Real `wrong-type-argument' errors propagate without re-running `pred'.
     (let ((before flip-calls)
           (romacs-fzf-parallel-threshold 'not-an-integer))
       (should-error (romacs-commands-tests--complete 'fzf "mx-test-prov-a" table pred)
                     :type 'wrong-type-argument)
       (should (= (- flip-calls before) 1))))))

(ert-deftest romacs-commands-snapshot-compiled-and-reclaimed ()
  (romacs-commands-tests--with
   (defun mx-test-comp-a () (interactive))
   (let* ((buffer (current-buffer))
          (form '(lambda (b)
                   (let ((p (romacs-commands--predicate b)))
                     (cons (romacs-commands--table p b) p))))
          (src (eval form t))
          (comp (byte-compile form)))
     (dolist (pair (list (funcall src buffer) (funcall comp buffer)))
       (should (eq (car (romacs-completion-list "" (car pair) (cdr pair)))
                   (nth 3 romacs-commands--kept)))
       (should (equal (romacs-commands-tests--strings
                       (romacs-commands-tests--complete 'fzf "mx-test-comp-a" (car pair) (cdr pair)))
                      '("mx-test-comp-a")))))
   (let ((before (hash-table-count romacs-completion--snapshots))
         (buffer (current-buffer)))
     (dotimes (_ 32)
       (let ((pred (romacs-commands--predicate buffer)))
         (romacs-commands--table pred buffer)))
     (garbage-collect)
     (should (< (hash-table-count romacs-completion--snapshots) (+ before 16))))))

;;; romacs-commands-tests.el ends here
