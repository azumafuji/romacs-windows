;;; change-native-tests.el --- The native change bracket keeps GNU's answers -*- lexical-binding: t; -*-

;; Insertions and deletions run their before- and after-change hooks from
;; native code, and `syntax-ppss-flush-cache' as a before-change member runs
;; as its native twin while syntax.el's definitions are the world's own.
;; These cases hold the pinned GNU oracle's results, on the twin and with
;; the Lisp definition advised.

(require 'ert)
(require 'syntax)
(require 'cl-lib)

(defun change-native-tests--ppss-run ()
  "Edits around a populated `syntax-ppss' cache; the cache after each."
  (with-temp-buffer
    (emacs-lisp-mode)
    (insert "(a (b) \"s\" c)\n(d (e\n  f))\n;; x\n(g \"h\")\n(i)\n")
    (let ((states nil) (syntax-ppss-max-span 6))
      (dolist (edit '((insert 30) (insert 3) (delete 2 4) (insert 1) (delete 20 22) (insert 36)))
        (syntax-ppss 34)
        (syntax-ppss 25)
        (syntax-ppss 12)
        (push (list 'before (copy-tree syntax-ppss-wide) syntax-propertize--done) states)
        (if (eq (car edit) 'insert)
            (progn (goto-char (cadr edit)) (insert "x"))
          (delete-region (cadr edit) (nth 2 edit)))
        (push (list (car edit) (copy-tree syntax-ppss-wide) syntax-propertize--done
                    (local-variable-p 'syntax-propertize--done))
              states))
      (nreverse states))))

(defconst change-native-tests--ppss-gnu
  '((before ((12 1 1 8 nil nil nil 0 nil nil (1) nil) (34 1 32 33 nil nil nil 0 nil nil (32) nil) (25 1 15 18 nil nil nil 1 nil nil (15) nil) (12 1 1 8 nil nil nil 0 nil nil (1) nil)) 44) (insert ((12 1 1 8 nil nil nil 0 nil nil (1) nil) (25 1 15 18 nil nil nil 1 nil nil (15) nil) (12 1 1 8 nil nil nil 0 nil nil (1) nil)) 30 t) (before ((12 1 1 8 nil nil nil 0 nil nil (1) nil) (25 1 15 18 nil nil nil 1 nil nil (15) nil) (12 1 1 8 nil nil nil 0 nil nil (1) nil)) 45) (insert ((nil 1 1 8 nil nil nil 0 nil nil (1) nil)) 3 t) (before ((12 1 1 9 nil nil nil 0 nil nil (1) nil) (34 0 nil 16 nil nil nil 0 nil nil nil nil) (25 2 19 24 nil nil nil 1 nil nil (16 19) nil) (12 1 1 9 nil nil nil 0 nil nil (1) nil)) 46) (delete ((nil 1 1 9 nil nil nil 0 nil nil (1) nil)) 2 t) (before ((12 1 1 11 nil nil nil 0 nil nil (1) nil) (34 1 32 33 nil nil nil 0 nil nil (32) nil) (25 0 nil 14 nil nil nil 0 nil nil nil nil) (12 1 1 11 nil nil nil 0 nil nil (1) nil)) 44) (insert (nil) 1 t) (before ((12 1 2 8 nil nil nil 0 nil nil (2) nil) (34 1 33 nil nil nil nil 0 nil nil (33) nil) (25 1 15 18 nil nil nil 1 nil nil (15) nil) (12 1 2 8 nil nil nil 0 nil nil (2) nil)) 45) (delete ((12 1 2 8 nil nil nil 0 nil nil (2) nil) (12 1 2 8 nil nil nil 0 nil nil (2) nil)) 20 t) (before ((12 1 2 8 nil nil nil 0 nil nil (2) nil) (12 1 2 8 nil nil nil 0 nil nil (2) nil)) 43) (insert ((12 1 2 8 nil nil nil 0 nil nil (2) nil) (12 1 2 8 nil nil nil 0 nil nil (2) nil)) 36 t))
  "GNU's `syntax-ppss' cache around each edit.")

(ert-deftest change-native-ppss-flush-as-gnu ()
  (should (equal (change-native-tests--ppss-run) change-native-tests--ppss-gnu)))

(ert-deftest change-native-ppss-flush-advised-as-gnu ()
  (let ((calls 0))
    (let ((count (lambda (&rest _) (setq calls (1+ calls)))))
      (advice-add 'syntax-ppss-flush-cache :before count)
      (unwind-protect
          (should (equal (change-native-tests--ppss-run) change-native-tests--ppss-gnu))
        (advice-remove 'syntax-ppss-flush-cache count)))
    (should (= calls 12))))

(ert-deftest change-native-ppss-flush-inside-propertize ()
  "Inside `syntax-propertize' the flush leaves `syntax-propertize--done'."
  (with-temp-buffer
    (insert "abc")
    (setq syntax-propertize--done most-positive-fixnum)
    (add-hook 'before-change-functions #'syntax-ppss-flush-cache nil t)
    (goto-char 2)
    (insert "x")
    (should (eq syntax-propertize--done most-positive-fixnum))))

(ert-deftest change-native-hooks-run-with-undo ()
  "A hooked insertion with undo on records what GNU records."
  (with-temp-buffer
    (buffer-enable-undo)
    (insert "abcdef")
    (setq buffer-undo-list nil)
    (let ((log nil))
      (add-hook 'before-change-functions (lambda (b e) (push (list 'before b e) log)) nil t)
      (add-hook 'after-change-functions (lambda (b e l) (push (list 'after b e l) log)) nil t)
      (goto-char 3)
      (insert "x")
      (insert "y")
      (delete-char -1)
      (should (equal (nreverse log)
                     '((before 3 3) (after 3 4 0) (before 4 4) (after 4 5 0)
                       (before 4 5) (after 4 4 1))))
      (should (equal buffer-undo-list '(("y" . -4) (3 . 5)))))))

;; A watcher of `inhibit-modification-hooks' hears its binding around
;; every hook that runs, and an escape from a hook unbinds it.  GNU also
;; binds it in a protocol phase that runs no Lisp, which only a watcher
;; can hear; Romacs binds only around the Lisp it calls.
(ert-deftest change-native-watched-inhibition-binds-around-each-hook ()
  (with-temp-buffer
    (insert "abc")
    (let* ((log nil)
           (watch (lambda (_symbol value operation _where)
                    (push (list operation value) log))))
      (add-hook 'after-change-functions
                (lambda (b e l)
                  (push (list 'after b e l inhibit-modification-hooks) log)
                  (when (= l 1) (throw 'change-native-out 'out)))
                nil t)
      (add-variable-watcher 'inhibit-modification-hooks watch)
      (unwind-protect
          (progn
            (goto-char 2)
            (insert "x")
            (should (eq (catch 'change-native-out (delete-region 1 2)) 'out))
            (should (null inhibit-modification-hooks))
            ;; Each hook call comes between the binding's `let' and its
            ;; end (GNU reports a forwarded variable's unbinding as `set').
            (let ((log (nreverse log)) (calls 0))
              (while log
                (when (eq (car (car log)) 'after)
                  (setq calls (1+ calls))
                  (should (equal (car (cdr log)) '(set nil))))
                (when (eq (car (car (cdr log))) 'after)
                  (should (equal (car log) '(let t))))
                (setq log (cdr log)))
              (should (= calls 2))))
        (remove-variable-watcher 'inhibit-modification-hooks watch)))))

;; An empty insertion changes nothing, and runs no hook and no twin
;; (insert_from_string's early return); a long insertion at the end
;; flushes once, as GNU does.
(ert-deftest change-native-empty-and-long-insertions-flush-as-gnu ()
  (with-temp-buffer
    (emacs-lisp-mode)
    (insert "(a (b) \"s\" c)\n(d (e\n  f))\n;; x\n(g \"h\")\n(i)\n")
    (let ((syntax-ppss-max-span 6) (out nil))
      (syntax-ppss 34) (syntax-ppss 25) (syntax-ppss 12)
      (goto-char 20)
      (funcall (byte-compile (lambda () (insert ""))))
      (push (list (copy-tree syntax-ppss-wide) syntax-propertize--done) out)
      (goto-char (point-max))
      (funcall (byte-compile (lambda () (insert (make-string 200 ?y)))))
      (push (list (copy-tree syntax-ppss-wide) syntax-propertize--done (buffer-size)) out)
      (should (equal (nreverse out)
                     '((((12 1 1 8 nil nil nil 0 nil nil (1) nil)
                         (34 1 32 33 nil nil nil 0 nil nil (32) nil)
                         (25 1 15 18 nil nil nil 1 nil nil (15) nil)
                         (12 1 1 8 nil nil nil 0 nil nil (1) nil))
                        44)
                       (((12 1 1 8 nil nil nil 0 nil nil (1) nil)
                         (34 1 32 33 nil nil nil 0 nil nil (32) nil)
                         (25 1 15 18 nil nil nil 1 nil nil (15) nil)
                         (12 1 1 8 nil nil nil 0 nil nil (1) nil))
                        44 243)))))))

;; Romacs's warm-restart retry: a modified visited buffer whose base has a
;; local `warm-restart-lock-pending' locks its file on its next edit, even
;; with no hook to run, and only that once.
(ert-deftest change-native-warm-restart-edit-locks-its-file ()
  (skip-unless (fboundp 'romacs--insert-printed))
  (with-temp-buffer
    (let ((locked nil)
          (file (expand-file-name "change-native-lock.el" temporary-file-directory)))
      (setq buffer-file-name file
            buffer-file-truename file)
      (insert "abc")
      (set-buffer-modified-p t)
      (setq-local warm-restart-lock-pending t)
      (cl-letf (((symbol-function 'lock-file) (lambda (file) (push file locked))))
        (funcall (byte-compile (lambda () (insert "x") (insert "y")))))
      (should (equal locked (list file)))
      (should-not (local-variable-p 'warm-restart-lock-pending))
      (setq buffer-file-name nil))))

;; Under `combine-after-change-calls' a change in another buffer runs the
;; deferred batch's execution, which, as GNU's, defers it again there.
(ert-deftest change-native-combined-changes-pass-to-the-next-buffer ()
  (let ((log nil) (a (get-buffer-create " *change-native-combine*")))
    (with-current-buffer a
      (erase-buffer)
      (insert "abc")
      (setq-local after-change-functions
                  (list (lambda (b e l) (push (list 'a b e l) log)))))
    (unwind-protect
        (let ((combine-after-change-calls t))
          (with-current-buffer a (goto-char 2) (insert "X"))
          (with-temp-buffer
            (insert "abc")
            (goto-char 2)
            (funcall (byte-compile (lambda () (insert "q"))))
            (push 'in-b log))
          (push 'body-end log))
      (combine-after-change-execute))
    (kill-buffer a)
    (should (equal (nreverse log) '(in-b body-end)))))

;;; change-native-tests.el ends here
