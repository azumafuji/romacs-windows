;;; elec-pair-forward-tests.el --- What encloses point, for Electric Pair -*- lexical-binding: t; -*-

;; `electric-pair--balance-info' asks, backward, which lists enclose point.
;; In code the parse state at point answers; elsewhere a scan to the
;; beginning of the buffer does.

(require 'ert)
(require 'cl-lib)
(require 'elec-pair)
(require 'cc-mode)

(defmacro elec-pair-forward-tests--scanning (&rest body)
  "Run BODY with every backward question answered by scanning."
  (declare (indent 0) (debug t))
  `(cl-letf (((symbol-function 'electric-pair--open-lists) (lambda () t)))
     ,@body))

(defun elec-pair-forward-tests--info ()
  "The backward answer at point, which must be in code."
  (save-excursion (electric-pair--balance-info -1 nil)))

(defun elec-pair-forward-tests--spared-p ()
  "Non-nil if the answer at point needs no scan to the beginning of the buffer."
  (let ((spared nil) (outermost-p (symbol-function 'electric-pair--outermost-p)))
    (cl-letf (((symbol-function 'electric-pair--outermost-p)
               (lambda () (setq spared (funcall outermost-p)))))
      (elec-pair-forward-tests--info))
    spared))

(defmacro elec-pair-forward-tests--with (mode text &rest body)
  "Run BODY in a MODE buffer of TEXT, point where TEXT has a `|'."
  (declare (indent 2) (debug t))
  `(with-temp-buffer
     (insert ,text)
     (funcall ,mode)
     (goto-char (point-min))
     (search-forward "|")
     (delete-char -1)
     (syntax-propertize (point-max))
     ,@body))

(defun elec-pair-forward-tests--decisions (char)
  "What is decided of CHAR, typed at point."
  (let ((point (point)))
    (insert char)
    (unwind-protect
        (mapcar (lambda (decide)
                  (electric-pair--save-literal-point-excursion
                    (and (funcall decide char) t)))
                (list #'electric-pair-skip-if-helps-balance
                      #'electric-pair-inhibit-if-helps-balance))
      (goto-char point)
      (delete-char 1))))

(defun elec-pair-forward-tests--agree ()
  "Check the two answers at point, and what is decided from them.
But in `js-ts-mode', whose decisions to inhibit differ between two calls
of one kind: removing a character propertizes random text anew."
  (should (equal (elec-pair-forward-tests--info)
                 (elec-pair-forward-tests--scanning
                   (elec-pair-forward-tests--info))))
  (unless (derived-mode-p 'js-ts-mode)
    (dolist (char '(?\( ?\) ?\[ ?\] ?\{ ?\}))
      (should (equal (elec-pair-forward-tests--decisions char)
                     (elec-pair-forward-tests--scanning
                       (elec-pair-forward-tests--decisions char)))))))

(defconst elec-pair-forward-tests--pieces
  ["(" "(" ")" ")" "[" "]" "{" "}" "foo " "\"a (b\"" "\"" "'" "?\\( " "; c (d\n"
   "/* (e */" "// f ]\n" "\\a" "\n" " " "#s(" ",@" "（" "）" "é"]
  "What the random texts are made of.
Not an escaped comment opener in code, which no language writes: a scan
backward from the comment's end takes it for one.")

(defun elec-pair-forward-tests--text (pieces)
  (mapconcat (lambda (_) (aref elec-pair-forward-tests--pieces
                               (random (length elec-pair-forward-tests--pieces))))
             (make-list pieces nil) ""))

(defun elec-pair-forward-tests--modes ()
  (append (list #'emacs-lisp-mode #'lisp-interaction-mode)
          (cl-loop for (language . mode) in '((c . c-ts-mode) (cpp . c++-ts-mode)
                                              (javascript . js-ts-mode)
                                              (python . python-ts-mode)
                                              (rust . rust-ts-mode))
                   when (treesit-language-available-p language) collect mode)))

(ert-deftest elec-pair-forward-agrees-with-the-scan ()
  "In code the parse state and the scan name the same enclosing lists.
Random text, unbalanced as often as not, in each mode."
  (random "elec-pair-forward")
  (let ((asked 0) (forward 0))
    (dolist (mode (elec-pair-forward-tests--modes))
      (dotimes (_ 60)
        (with-temp-buffer
          (insert (elec-pair-forward-tests--text (+ 2 (random 40))))
          (funcall mode)
          (dotimes (_ 4)
            (goto-char (+ (point-min) (random (1+ (buffer-size)))))
            (unless (nth 8 (save-excursion (syntax-ppss)))
              (cl-incf asked)
              (when (elec-pair-forward-tests--spared-p) (cl-incf forward))
              (elec-pair-forward-tests--agree))))))
    (should (> asked 400))
    (should (> forward (/ asked 4)))))

(ert-deftest elec-pair-forward-agrees-in-the-runtime-tree ()
  "The same, at positions of real files."
  (random "elec-pair-forward-files")
  (dolist (library '("elec-pair" "paren" "simple"))
    (with-temp-buffer
      (insert-file-contents (locate-library (concat library ".el") t))
      (emacs-lisp-mode)
      (dotimes (_ 10)
        (goto-char (+ (point-min) (random (buffer-size))))
        (unless (nth 8 (save-excursion (syntax-ppss)))
          (elec-pair-forward-tests--agree))))))

(ert-deftest elec-pair-forward-spares-the-last-scan-in-code ()
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a) (b [c| d] \"(\" ; )\n)"
    (should (equal (electric-pair--open-lists) '(8 5)))
    (should (elec-pair-forward-tests--spared-p))
    (elec-pair-forward-tests--agree)
    (should (equal (elec-pair-forward-tests--info) '((t . ?\[) t)))))

(ert-deftest elec-pair-forward-scans-inside-strings-and-comments ()
  "A caller in a string or comment is answered by scanning its text."
  (dolist (text '("(a \"b (c| d)\")" "(a ; b (c| d)\n)" "\"b c|\"" "; b c|"))
    (elec-pair-forward-tests--with #'emacs-lisp-mode text
      (should-not (elec-pair-forward-tests--spared-p))
      (let ((start (nth 8 (save-excursion (syntax-ppss)))) (asked 0))
        (cl-letf (((symbol-function 'electric-pair--open-lists)
                   (lambda () (cl-incf asked) t)))
          (save-excursion (electric-pair--balance-info -1 start)))
        (should (= asked 0))))))

(defmacro elec-pair-forward-tests--scans (lists &rest body)
  "Run BODY as if the state named LISTS; return where it scanned back from."
  (declare (indent 1) (debug t))
  `(let ((from nil) (scan (symbol-function 'scan-sexps)))
     (cl-letf (((symbol-function 'electric-pair--open-lists) (lambda () ,lists))
               ((symbol-function 'scan-sexps)
                (lambda (position count)
                  (when (< count -1) (push position from))
                  (funcall scan position count))))
       ,@body)
     (nreverse from)))

(ert-deftest elec-pair-forward-scans-back-only-to-the-outermost-list ()
  "Each list the state names is found by scanning; none before the last."
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a) (b [c| d])"
    (should (equal (elec-pair-forward-tests--scans '(8 5)
                     (should (equal (elec-pair-forward-tests--info)
                                    '((t . ?\[) t))))
                   (list (point) 8)))))

(ert-deftest elec-pair-forward-believes-the-scan ()
  "Where a scan finds another opener than the state named, scans tell the rest."
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a) ((b [c| d])"
    (should (equal (elec-pair-forward-tests--scans '(5)
                     (should (equal (elec-pair-forward-tests--info)
                                    '((t . ?\[) nil . ?\())))
                   (list (point) 9 6)))))

(ert-deftest elec-pair-forward-agrees-after-a-lone-quote ()
  "A string left open reads the rest inside out, one way or the other."
  (dolist (mode (elec-pair-forward-tests--modes))
    (dolist (text '("f(a, '[',\" (b);\ng(\"c)\", [d|]);\n"
                    "f('''x (y\n''', '(')\n' [a\ng(b, {c|})\n"
                    "x = ' (y\n(z '[' |)\n"))
      (elec-pair-forward-tests--with mode text
        (unless (nth 8 (save-excursion (syntax-ppss)))
          (elec-pair-forward-tests--agree))))))

(ert-deftest elec-pair-forward-scans-after-a-quoting-character ()
  (elec-pair-forward-tests--with #'emacs-lisp-mode "a ?\\| b"
    (should-not (elec-pair-forward-tests--spared-p))
    (elec-pair-forward-tests--agree)))

(ert-deftest elec-pair-forward-scans-past-the-parse-depth ()
  "A parse remembers about a hundred open lists; past them the scan answers.
Coming back up, the ones it dropped are missing too."
  (dolist (depth '(90 98 99 100 101 102 130))
    (dolist (closed (list 0 5 40))
      (with-temp-buffer
        (insert (make-string depth ?\() (make-string closed ?\)) " x")
        (save-excursion (insert (make-string (- depth closed) ?\))))
        (emacs-lisp-mode)
        (syntax-propertize (point-max))
        (should (eq (elec-pair-forward-tests--spared-p) (< depth 100)))
        (elec-pair-forward-tests--agree)))))

(ert-deftest elec-pair-forward-counts-lists-a-parse-dropped ()
  "A list dropped at the parse's limit is open still, whatever else was closed.
A stray closer before it hides it from the depth alone."
  (dolist (depth '(98 99 100 101 130))
    (with-temp-buffer
      (insert ")\n(progn\n" (make-string depth ?\() "\"value\"" (make-string depth ?\))
              "\n  (list x ")
      (save-excursion (insert ")"))
      (emacs-lisp-mode)
      (syntax-propertize (point-max))
      (should (equal (elec-pair-forward-tests--info) '((t . ?\() nil . ?\()))
      (elec-pair-forward-tests--agree))))

(ert-deftest elec-pair-forward-scans-a-narrowed-buffer ()
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a (b| c))"
    (narrow-to-region 2 (point-max))
    (should-not (elec-pair-forward-tests--spared-p))
    (elec-pair-forward-tests--agree)
    (widen)
    (should (elec-pair-forward-tests--spared-p))))

(ert-deftest elec-pair-forward-scans-in-cc-mode ()
  ;; `c-mode' and `c++-mode' are the tree-sitter modes now; ObjC is CC Mode's.
  (dolist (mode (list #'objc-mode))
    (elec-pair-forward-tests--with mode "int f (void) { g (1| ); }"
      (should-not (elec-pair-forward-tests--spared-p))
      (elec-pair-forward-tests--agree))))

(ert-deftest elec-pair-forward-scans-under-another-table ()
  "What scans and parses read alike must be what they do here."
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a {b (c| d))"
    (should (elec-pair-forward-tests--spared-p))
    (let ((syntax-ppss-table text-mode-syntax-table))
      (syntax-ppss-flush-cache (point-min))
      (syntax-propertize (point-max))
      (should (elec-pair-forward-tests--spared-p))
      (elec-pair-forward-tests--agree))
    (syntax-ppss-flush-cache (point-min))
    (syntax-propertize (point-max))
    (let ((parse-sexp-ignore-comments nil))
      (should-not (elec-pair-forward-tests--spared-p)))
    (should (elec-pair-forward-tests--spared-p))))

(ert-deftest elec-pair-forward-reads-multibyte-parens-as-the-scan-does ()
  "Lisp modes scan a multibyte paren as a symbol; a parse counts it as a list."
  (dolist (text '("(a ?）(b| c))" "(a ?（ (b| c))" "（ (a (b| c))" "） [a (b| c)]"
                  "(é (b| c))"))
    (elec-pair-forward-tests--with #'emacs-lisp-mode text
      (should multibyte-syntax-as-symbol)
      (should (= 0 (nth 6 (electric-pair--scan-state))))
      (should (= 2 (nth 0 (electric-pair--scan-state))))
      (elec-pair-forward-tests--agree)
      (let ((multibyte-syntax-as-symbol nil))
        (elec-pair-forward-tests--agree))))
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(é (b| c))"
    (should (elec-pair-forward-tests--spared-p))))

(ert-deftest elec-pair-forward-asks-an-advised-scan ()
  (let* ((calls 0)
         (count (lambda (&rest _) (cl-incf calls))))
    (unwind-protect
        (progn
          (advice-add 'scan-sexps :before count)
          (elec-pair-forward-tests--with #'emacs-lisp-mode "(a (b| c))"
            (should-not (elec-pair-forward-tests--spared-p))
            (elec-pair-forward-tests--info)
            (should (> calls 2))))
      (advice-remove 'scan-sexps count))))

(ert-deftest elec-pair-forward-reads-properties-as-they-are ()
  "A backward scan propertizes nothing, so the parse must not either.
In `c++-ts-mode' removing a character just typed leaves a `<' before it
propertized as the text with that character had it."
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a {b| c)"
    (cl-flet ((stale ()
                (syntax-propertize (point-max))
                (with-silent-modifications
                  (put-text-property 4 5 'syntax-table '(4 . ?})))
                (setq syntax-propertize--done (point))))
      (stale)
      (should (equal (nth 9 (electric-pair--scan-state)) '(1 4)))
      (should (= syntax-propertize--done (point)))
      (should (get-text-property 4 'syntax-table))
      (should (equal (progn (stale) (elec-pair-forward-tests--info))
                     (elec-pair-forward-tests--scanning
                       (stale)
                       (elec-pair-forward-tests--info)))))))

(ert-deftest elec-pair-forward-propertizes-nothing ()
  "Asking what encloses point sets no properties, a key just typed and removed."
  (dolist (mode (elec-pair-forward-tests--modes))
    (elec-pair-forward-tests--with mode "foo|)\nconst y = /a/;\n"
      (let* ((propertize syntax-propertize-function) (calls nil))
        (when propertize
          (setq-local syntax-propertize-function
                      (lambda (start end)
                        (push (cons start end) calls)
                        (funcall propertize start end)))
          (insert ")")
          (syntax-ppss)
          (delete-char -1)
          (syntax-ppss)
          (setq calls nil)
          (electric-pair--open-lists)
          (electric-pair--outermost-p)
          (should-not calls))))))

(ert-deftest elec-pair-forward-decides-in-c++-as-scans-do ()
  "A `<' that was a template's while the key was there still opens a list.
Each decision is made in a buffer of its own, as a key's is."
  (skip-unless (treesit-language-available-p 'cpp))
  (dolist (text '("void f () {\n  if (i < w|ord->m.length ()) {\n    g (1);\n  }\n}\n"
                  "  if (i < w|ord->m.length ()) {\n"
                  "  for (i = 0; i < w|ord->n (); i++) h (a[i]);\n"
                  "  if i < w|ord->m.length ()) {\n    g (1);\n  }\n"))
    (dolist (char '(?\) ?\] ?\}))
      (cl-flet ((decide ()
                  (elec-pair-forward-tests--with #'c++-ts-mode text
                    (elec-pair-forward-tests--decisions char))))
        (should (equal (decide)
                       (elec-pair-forward-tests--scanning (decide))))))))

(ert-deftest elec-pair-forward-asks-nothing-of-text-not-propertized ()
  (elec-pair-forward-tests--with #'emacs-lisp-mode "(a (b| c))"
    (setq syntax-propertize--done (1- (point)))
    (should (eq (electric-pair--open-lists) t))
    (should (= syntax-propertize--done (1- (point))))
    (setq syntax-propertize--done (point))
    (should (equal (electric-pair--open-lists) '(4 1)))))

(ert-deftest elec-pair-forward-reads-by-the-table-in-use ()
  (elec-pair-forward-tests--with #'emacs-lisp-mode "é (a {b| c} d)"
    (should (equal (nth 9 (electric-pair--scan-state)) '(3)))
    (with-syntax-table (copy-syntax-table)
      (modify-syntax-entry ?{ "(}")
      (modify-syntax-entry ?} "){")
      (should (equal (nth 9 (electric-pair--scan-state)) '(3 6)))
      (elec-pair-forward-tests--agree))
    (should (equal (nth 9 (electric-pair--scan-state)) '(3)))))

(defun elec-pair-forward-tests--cost (size start end)
  "The fewest instructions of the answer after an edit near the end of a buffer.
It has SIZE characters of Lisp after START and before END, point where
END has a `|'."
  (with-temp-buffer
    (insert start)
    (while (< (buffer-size) size)
      (insert "(defun f (a b)\n  \"Doc.\"\n  (list a [b \"c\"])) ; (d\n"))
    (insert end)
    (emacs-lisp-mode)
    (search-backward "|")
    (delete-char 1)
    (elec-pair-forward-tests--info)
    (cl-loop repeat 5
             minimize (progn
                        (insert ")")
                        (syntax-ppss)
                        (delete-char -1)
                        (let ((before (romacs-instructions)))
                          (elec-pair-forward-tests--info)
                          (- (romacs-instructions) before))))))

(ert-deftest elec-pair-forward-cost ()
  "The answer after an edit near point doesn't grow with the buffer.
Scanning, it reads the buffer: over twenty times as much at 100 KB."
  (skip-unless (and (fboundp 'romacs-instructions) (romacs-instructions)))
  (dolist (start '("" "; é\n"))
    (dolist (end '("(defun g (a|))\n" "foo |)\n"))
      (elec-pair-forward-tests--cost 1000 start end)
      (let ((small (elec-pair-forward-tests--cost 100000 start end))
            (large (elec-pair-forward-tests--cost 1000000 start end)))
        (message "elec-pair-forward-cost %S %S: %d at 100 KB, %d at 1 MB"
                 start end small large)
        (should (< small 1500000))
        (should (< large (* 2 small)))
        (should (> (let ((romacs-inhibit-syntax-summaries t))
                     (elec-pair-forward-tests--scanning
                       (elec-pair-forward-tests--cost 100000 start end)))
                   (* 20 small)))))))

(defun elec-pair-forward-tests--mismatch-cost ()
  "The instructions of the first answer beside an opener of another kind.
It is in a buffer of multibyte Lisp that has only been parsed as a whole."
  (with-temp-buffer
    (insert "; é\n")
    (dotimes (_ 8000)
      (insert "(defun f (a b)\n  \"Doc.\"\n  (list a [b \"c\"])) ; (d\n"))
    (insert "[foo)\n")
    (emacs-lisp-mode)
    (goto-char (- (point-max) 2))
    (syntax-ppss)
    (let ((before (romacs-instructions)))
      (should (equal (elec-pair-forward-tests--info) '((nil . ?\[) nil . ?\[)))
      (- (romacs-instructions) before))))

(ert-deftest elec-pair-forward-mismatch-cost ()
  "What a scan finds close by costs what it did: no parse of the buffer."
  (skip-unless (and (fboundp 'romacs-instructions) (romacs-instructions)))
  (elec-pair-forward-tests--mismatch-cost)
  (let ((new (elec-pair-forward-tests--mismatch-cost))
        (old (elec-pair-forward-tests--scanning
               (elec-pair-forward-tests--mismatch-cost))))
    (message "elec-pair-forward-mismatch-cost: %d, by scans %d" new old)
    (should (< new (+ old 300000)))))

;;; elec-pair-forward-tests.el ends here
