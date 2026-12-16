;;; lisp-hidden-arg-tests.el --- Hidden arguments in split lines  -*- lexical-binding: t; -*-

(require 'ert)
(require 'seq)
(require 'font-lock)
(require 'lisp-mode)
(require 'elisp-mode)

(defun lisp-hidden-arg-tests--original (limit)
  "Match as the original whole-line keyword did, up to LIMIT."
  (forward-line 0)
  (catch 'found
    (while (< (point) limit)
      (let ((state (parse-partial-sexp (point) (line-end-position) -1)))
        (skip-syntax-forward " )")
        (unless (or (>= (car state) 0) (eolp) (looking-at ";")
                    (nth 8 (syntax-ppss)))
          (looking-at ".*")
          (forward-line 1)
          (throw 'found (point))))
      (forward-line 1))))

(defun lisp-hidden-arg-tests--properties ()
  (mapcar (lambda (pos)
            (cons (get-text-property pos 'face)
                  (get-text-property pos 'help-echo)))
          (number-sequence (point-min) (1- (point-max)))))

(defun lisp-hidden-arg-tests--check (warning)
  "Compare each split in both orders with the original WARNING or its absence."
  (font-lock-set-defaults)
  (let* ((beg (point-min)) (end (point-max))
         (rules (if (eq major-mode 'lisp-mode)
                    lisp-cl-font-lock-keywords-2
                  lisp-el-font-lock-keywords-2))
         (rule (assq 'lisp--match-hidden-arg rules))
         (font-lock-keywords (list (cons #'lisp-hidden-arg-tests--original
                                         (cdr rule)))))
    (with-silent-modifications
      (font-lock-fontify-keywords-region beg end)
      (let ((expected (lisp-hidden-arg-tests--properties))
            (font-lock-keywords (list rule)))
        (should (eq (and (seq-some #'cdr expected) t) warning))
        (dolist (split (number-sequence beg (1- end)))
          (pcase-dolist (`(,a ,b ,c ,d)
                         (list (list beg split split end) (list split end beg split)))
            (ert-info ((format "paint %d..%d then %d..%d" a b c d))
              (remove-text-properties beg end '(face nil help-echo nil))
              (font-lock-fontify-keywords-region a b)
              (should-not (text-property-not-all c d 'face nil))
              (should-not (text-property-not-all c d 'help-echo nil))
              (font-lock-fontify-keywords-region c d)
              (should (equal (lisp-hidden-arg-tests--properties) expected)))))))))

(ert-deftest lisp-hidden-arg-split-lines ()
  (pcase-dolist (`(,mode ,text ,warning)
                 '((emacs-lisp-mode "x)hidden" t)
                   (emacs-lisp-mode "(f\nx)) \t hidden (g\nz) other\n" t)
                   (emacs-lisp-mode ";; ) false" nil)
                   (emacs-lisp-mode "x) ; comment" nil)
                   (emacs-lisp-mode "(f \"x) false\")" nil)
                   (emacs-lisp-mode "\"open\nx) false\n\"" nil)
                   (emacs-lisp-mode "\\) false" nil)
                   (lisp-mode "#| x) false |# ) hidden" t)))
    (ert-info ((format "%S %S" mode text))
      (with-temp-buffer
        (insert text)
        (funcall mode)
        (lisp-hidden-arg-tests--check warning)))))

(ert-deftest lisp-hidden-arg-comment-end-syntax ()
  (with-temp-buffer
    (insert ";; ) false ! % hidden")
    (emacs-lisp-mode)
    (set-syntax-table (copy-syntax-table (syntax-table)))
    (modify-syntax-entry ?! ">")
    (modify-syntax-entry ?% ")(")
    (lisp-hidden-arg-tests--check t))
  (with-temp-buffer
    (insert ";; ) false ! ) hidden")
    (emacs-lisp-mode)
    (setq-local syntax-propertize-function nil parse-sexp-lookup-properties t)
    (goto-char (point-min))
    (search-forward "!")
    (put-text-property (1- (point)) (point) 'syntax-table (string-to-syntax ">"))
    (lisp-hidden-arg-tests--check t)))

(ert-deftest lisp-hidden-arg-narrowed ()
  (with-temp-buffer
    (insert ";; x) hidden tail")
    (emacs-lisp-mode)
    (narrow-to-region 4 (- (point-max) 5))
    (lisp-hidden-arg-tests--check t)))

(ert-deftest lisp-hidden-arg-end-of-line ()
  (with-temp-buffer
    (insert "x) hidden\nx) next")
    (emacs-lisp-mode)
    (goto-char (point-min))
    (end-of-line)
    (should (lisp--match-hidden-arg (point-max)))
    (should (equal (match-string-no-properties 0) "next"))))

(ert-deftest lisp-hidden-arg-split-stays-within-limit ()
  (with-temp-buffer
    (insert "x) hidden tail\n")
    (emacs-lisp-mode)
    (font-lock-set-defaults)
    (let ((font-lock-multiline t)
          (font-lock-keywords
           (list (assq 'lisp--match-hidden-arg lisp-el-font-lock-keywords-2))))
      (goto-char (point-min))
      (let ((limit (search-forward "hidden")))
        (font-lock-fontify-keywords-region (point-min) limit)
        (should (get-text-property (1- limit) 'help-echo))
        (should-not (text-property-not-all limit (point-max) 'font-lock-multiline nil))))))

(ert-deftest lisp-hidden-arg-leaves-distant-syntax-alone ()
  (with-temp-buffer
    (insert ";; " (make-string (* 5 syntax-wholeline-max) ?x) " ) false")
    (emacs-lisp-mode)
    (syntax-propertize syntax-wholeline-max)
    (let ((frontier syntax-propertize--done))
      (should (< frontier (point-max)))
      (goto-char (point-min))
      (should-not (lisp--match-hidden-arg frontier))
      (should (= syntax-propertize--done frontier)))))

(ert-deftest lisp-hidden-arg-empty-request-keeps-point ()
  (with-temp-buffer
    (insert "x) hidden here")
    (emacs-lisp-mode)
    (goto-char 7)
    (should-not (lisp--match-hidden-arg (point)))
    (should (= (point) 7))))

(ert-deftest lisp-hidden-arg-closing-at-limit ()
  ;; The final character can be a close but cannot start the text after it.
  (with-temp-buffer
    (insert "x)visible")
    (emacs-lisp-mode)
    (goto-char 1)
    (should-not (lisp--match-hidden-arg 3))
    (should (= (point) 3))
    (should (lisp--match-hidden-arg 4))
    (should (equal (match-string-no-properties 0) "v"))))

(ert-deftest lisp-hidden-arg-stays-at-the-prepared-edge-after-a-close ()
  (with-temp-buffer
    (insert "x)" (make-string (+ 25000 syntax-wholeline-max) ?x))
    (emacs-lisp-mode)
    (syntax-propertize syntax-wholeline-max)
    (let ((frontier syntax-propertize--done))
      (should (< frontier (point-max)))
      (goto-char (1- frontier))
      (should (lisp--match-hidden-arg frontier))
      (should (equal (match-string-no-properties 0) "x"))
      (should (= syntax-propertize--done frontier)))))

(ert-deftest lisp-hidden-arg-whitespace-does-not-prepare-the-next-chunk ()
  (with-temp-buffer
    (insert "x)" (make-string (+ 25000 syntax-wholeline-max) ?\s) "argument")
    (emacs-lisp-mode)
    (syntax-propertize syntax-wholeline-max)
    (let ((frontier syntax-propertize--done))
      (should (< frontier (point-max)))
      (goto-char 1)
      (should-not (lisp--match-hidden-arg frontier))
      (should (= (point) frontier))
      (should (= syntax-propertize--done frontier)))))

(provide 'lisp-hidden-arg-tests)
;;; lisp-hidden-arg-tests.el ends here
