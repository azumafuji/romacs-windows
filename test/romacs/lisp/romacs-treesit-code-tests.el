;;; romacs-treesit-code-tests.el --- Tests for shared tree-sitter code fontification -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'cl-lib)
(require 'ert)
(require 'treesit)
(require 'romacs-treesit-code)

(defun romacs-treesit-code-tests--scratch (language text base)
  "Return TEXT coloured from scratch as LANGUAGE over BASE face."
  (with-current-buffer (generate-new-buffer " *ts-code-scratch*")
    (unwind-protect
        (progn
          (insert text)
          (when base (put-text-property (point-min) (point-max) 'face base))
          (romacs-treesit-fontify-code language (point-min) (point-max))
          (buffer-string))
      (kill-buffer (current-buffer)))))

(defun romacs-treesit-code-tests--face-diff (actual expected)
  "Return first text or face difference between ACTUAL and EXPECTED, or nil."
  (if (not (string= actual expected))
      (list :text actual expected)
    (let ((at 0) (end (length actual)))
      (catch 'diff
        (while (< at end)
          (let ((a (get-text-property at 'face actual))
                (b (get-text-property at 'face expected)))
            (unless (equal a b)
              (throw 'diff (list :pos at :actual a :expected b))))
          (setq at (min (next-single-property-change at 'face actual end)
                        (next-single-property-change at 'face expected end))))
        nil))))

(defun romacs-treesit-code-tests--stream-check (language text step base)
  "Stream TEXT in STEP-char chunks using `romacs-treesit-fontify-grown'
and verify exact face equivalence with scratch after every chunk."
  (with-current-buffer (generate-new-buffer (format " *ts-code-%s*" language))
    (unwind-protect
        (let ((i 0) (len (length text)) (first t))
          (while (< i len)
            (let* ((end (min len (+ i step)))
                   (chunk (substring text i end))
                   (grown (point-max)))
              (goto-char grown)
              (insert chunk)
              (when base (put-text-property grown (point-max) 'face base))
              (if first
                  (progn
                    (romacs-treesit-fontify-code language (point-min) (point-max))
                    (setq first nil))
                (romacs-treesit-fontify-grown language (point-min) (point-max) grown base))
              (let ((diff (romacs-treesit-code-tests--face-diff
                           (buffer-string)
                           (romacs-treesit-code-tests--scratch language (substring text 0 end) base))))
                (should-not (and diff (list :language language :end end :diff diff)))))
            (setq i (+ i step))))
      (kill-buffer (current-buffer)))))

(defun romacs-treesit-code-tests--counting-skips (thunk)
  "Run THUNK and return how many times `romacs-treesit--unchanged-prefix' ran."
  (let ((calls 0)
        (orig (symbol-function 'romacs-treesit--unchanged-prefix)))
    (cl-letf (((symbol-function 'romacs-treesit--unchanged-prefix)
               (lambda (before after)
                 (cl-incf calls)
                 (funcall orig before after))))
      (funcall thunk))
    calls))

(ert-deftest romacs-treesit-code-grown-matches-scratch-across-languages ()
  "Growing blocks match scratch across languages, root flips, and UTF-8."
  (let ((specs
         `((rust . ,(concat "/// λ café\n"
                            (apply #'concat (make-list 14 "fn add(i: usize) -> usize { i + 1 }\n"))
                            "fn tail() { /* α\n β */ let s = \"café\"; }\n"))
           (python . ,(concat "\"\"\"Module λ doc.\"\"\"\n"
                              (apply #'concat (make-list 12 "def add(i: int) -> int:\n    return i + 1\n"))
                              "s = \"\"\"open\nmore\nclose\"\"\"\nx = 1\n"))
           (javascript . ,(concat (apply #'concat (make-list 12 "export function f(x) { return `${x} λ`; }\n"))
                                  "const g =\n  (y) => y + 1;\n"))
           (c . ,(apply #'concat (make-list 12 "int add(int i) { /* λ */ return i + 1; }\n")))
           (bash . ,(apply #'concat (make-list 12 "add() { echo \"$1 λ\"; }\n"))))))
    (skip-unless (cl-some (lambda (spec) (romacs-treesit-code-language-p (car spec))) specs))
    (let ((skips (romacs-treesit-code-tests--counting-skips
                  (lambda ()
                    (dolist (spec specs)
                      (when (romacs-treesit-code-language-p (car spec))
                        (romacs-treesit-code-tests--stream-check (car spec) (cdr spec) 80 'shadow)))))))
      (when (romacs-treesit-code-language-p 'rust)
        (should (> skips 0))))))

(ert-deftest romacs-treesit-code-grown-bases-and-error-recovery ()
  "Growing blocks preserve arbitrary base shapes and recover after errors."
  (skip-unless (romacs-treesit-code-language-p 'rust))
  (let ((text (apply #'concat (make-list 4 "fn add(i: usize) -> usize { i + 1 }\n"))))
    (dolist (base '(shadow (shadow italic) (:weight bold)))
      (romacs-treesit-code-tests--stream-check 'rust text 50 base)))
  ;; Changed prefix replay across >256 chars: both early diff (Python triple
  ;; string opened near start) and late diff (Rust block comment opened after
  ;; a long unchanged prefix) replay exact faces matching scratch.
  (when (romacs-treesit-code-language-p 'python)
    (let ((text (concat "s = \"\"\"start\n"
                        (apply #'concat (make-list 12 "x = 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8\n"))
                        "end\"\"\"\ny = 2\n")))
      (romacs-treesit-code-tests--stream-check 'python text 100 'shadow)))
  (let ((text (concat (apply #'concat (make-list 10 "fn add(i: usize) -> usize { i + 1 }\n"))
                      "/* open\n"
                      (apply #'concat (make-list 10 "fn mid(i: usize) -> usize { i + 1 }\n"))
                      "close */\nfn done() -> usize { 0 }\n")))
    (romacs-treesit-code-tests--stream-check 'rust text 120 'shadow))
  ;; Partial `fontify-code' clears held block so a subsequent `fontify-grown'
  ;; refontifies whole instead of skipping unfontified prefix.
  (with-current-buffer (generate-new-buffer " *ts-partial-recover*")
    (unwind-protect
        (let ((head (apply #'concat (make-list 6 "fn add(i: usize) -> usize { i + 1 }\n")))
              (tail "fn last() -> usize { 1 }\n"))
          (insert head)
          (put-text-property (point-min) (point-max) 'face 'shadow)
          (romacs-treesit-fontify-code 'rust (point-min) (point-max) 100 (point-max))
          (let ((grown (point-max)))
            (goto-char grown) (insert tail)
            (put-text-property grown (point-max) 'face 'shadow)
            (romacs-treesit-fontify-grown 'rust (point-min) (point-max) grown 'shadow))
          (should-not (romacs-treesit-code-tests--face-diff
                       (buffer-string)
                       (romacs-treesit-code-tests--scratch 'rust (concat head tail) 'shadow))))
      (kill-buffer (current-buffer))))
  ;; Errors mid-fontify or mid-replay both clear the held marker so the next
  ;; call falls back to a full fontify and recovers exact faces.
  (dolist (fail-sym '(treesit-font-lock-fontify-region add-face-text-property))
    (with-current-buffer (generate-new-buffer " *ts-err-recover*")
      (unwind-protect
          (let ((head (apply #'concat (make-list 10 "fn add(i: usize) -> usize { i + 1 }\n")))
                (broken "fn bad(i: usize) -> usize { i ")
                (fixed "+ 1 }\n"))
            (insert head)
            (put-text-property (point-min) (point-max) 'face 'shadow)
            (romacs-treesit-fontify-code 'rust (point-min) (point-max))
            (let ((g1 (point-max)))
              (goto-char g1) (insert broken)
              (put-text-property g1 (point-max) 'face 'shadow)
              (let ((orig (symbol-function fail-sym)) (n 0))
                (cl-letf (((symbol-function fail-sym)
                           (lambda (&rest args)
                             (cl-incf n)
                             (when (= n 1) (error "boom"))
                             (apply orig args))))
                  (should-error (romacs-treesit-fontify-grown 'rust (point-min) (point-max) g1 'shadow))))
              (let ((code (cdr (assq 'rust romacs-treesit--code-buffers))))
                (should-not (buffer-local-value 'romacs-treesit--code-block code)))
              (let ((g2 (point-max)))
                (goto-char g2) (insert fixed)
                (put-text-property g2 (point-max) 'face 'shadow)
                (romacs-treesit-fontify-grown 'rust (point-min) (point-max) g2 'shadow)))
            (should-not (romacs-treesit-code-tests--face-diff
                         (buffer-string)
                         (romacs-treesit-code-tests--scratch 'rust (concat head broken fixed) 'shadow))))
        (kill-buffer (current-buffer))))))

(ert-deftest romacs-treesit-code-grown-observes-level-4-error-faces ()
  "Level-4 ERROR fontification is observed on root-ERROR transitions."
  (skip-unless (romacs-treesit-code-language-p 'rust))
  (let* ((treesit-font-lock-level 4)
         (text (apply #'concat (make-list 20 "fn add(i: usize) -> usize { i + 1 }\n")))
         (skips (romacs-treesit-code-tests--counting-skips
                 (lambda () (romacs-treesit-code-tests--stream-check 'rust text 80 'shadow)))))
    (should (> skips 0))))

(defun romacs-treesit-code-tests--root-error-cb (node _override _start _end &rest _)
  "Fontify NODE with `error' when the parser root is an ERROR node."
  (when (equal (treesit-node-type (treesit-parser-root-node treesit-primary-parser))
               "ERROR")
    (put-text-property (treesit-node-start node) (treesit-node-end node) 'face 'error)))

(ert-deftest romacs-treesit-code-grown-observes-custom-root-callback ()
  "A custom font-lock callback observing the root node is still replayed."
  (skip-unless (romacs-treesit-code-language-p 'rust))
  (with-current-buffer (generate-new-buffer " *ts-custom-cb*")
    (unwind-protect
        (let* ((head (apply #'concat (make-list 10 "fn add(i: usize) -> usize { i + 1 }\n")))
               (broken "fn bad(i: usize) -> usize { i ")
               (fixed "+ 1 }\n"))
          (insert head)
          (put-text-property (point-min) (point-max) 'face 'shadow)
          (romacs-treesit-fontify-code 'rust (point-min) (point-max))
          (let ((code (cdr (assq 'rust romacs-treesit--code-buffers))))
            (with-current-buffer code
              (setq-local treesit-font-lock-settings
                          (append treesit-font-lock-settings
                                  (treesit-font-lock-rules
                                   :language 'rust :feature 'custom-root :override t
                                   '((function_item name: (identifier) @romacs-treesit-code-tests--root-error-cb)))))
              (treesit-font-lock-recompute-features '(custom-root))))
          (let ((skips
                 (romacs-treesit-code-tests--counting-skips
                  (lambda ()
                    (let ((g1 (point-max)))
                      (goto-char g1) (insert broken)
                      (put-text-property g1 (point-max) 'face 'shadow)
                      (romacs-treesit-fontify-grown 'rust (point-min) (point-max) g1 'shadow)
                      (should (equal (get-text-property 4 'face) '(error shadow))))
                    (let ((g2 (point-max)))
                      (goto-char g2) (insert fixed)
                      (put-text-property g2 (point-max) 'face 'shadow)
                      (romacs-treesit-fontify-grown 'rust (point-min) (point-max) g2 'shadow)
                      (should-not (equal (get-text-property 4 'face) '(error shadow))))))))
            (should (= skips 2))))
      (kill-buffer (current-buffer)))))

(ert-deftest romacs-treesit-code-grown-skips-unchanged-prefix-writes ()
  "Root-ERROR flips with unchanged prefix faces do not rewrite early prefix."
  (skip-unless (romacs-treesit-code-language-p 'rust))
  (with-current-buffer (generate-new-buffer " *ts-no-rewrite*")
    (unwind-protect
        (let* ((head (apply #'concat (make-list 10 "fn add(i: usize) -> usize { i + 1 }\n")))
               (broken "fn bad(i: usize) -> usize { i ")
               (fixed "+ 1 }\n")
               (target (current-buffer))
               (early-writes 0)
               (orig-put (symbol-function 'put-text-property))
               (orig-add (symbol-function 'add-face-text-property)))
          (insert head)
          (put-text-property (point-min) (point-max) 'face 'shadow)
          (romacs-treesit-fontify-code 'rust (point-min) (point-max))
          (let ((cut 200))
            (cl-letf (((symbol-function 'put-text-property)
                       (lambda (beg end key val &optional obj)
                         (when (and (eq (or obj (current-buffer)) target) (eq key 'face) (< beg cut))
                           (cl-incf early-writes))
                         (funcall orig-put beg end key val obj)))
                      ((symbol-function 'add-face-text-property)
                       (lambda (beg end face &optional append obj)
                         (when (and (eq (or obj (current-buffer)) target) (< beg cut))
                           (cl-incf early-writes))
                         (funcall orig-add beg end face append obj))))
              (dolist (piece (list broken fixed))
                (let ((grown (point-max)))
                  (goto-char grown)
                  (insert piece)
                  (put-text-property grown (point-max) 'face 'shadow)
                  (romacs-treesit-fontify-grown 'rust (point-min) (point-max) grown 'shadow)))))
          (should (zerop early-writes))
          (should-not (romacs-treesit-code-tests--face-diff
                       (buffer-string)
                       (romacs-treesit-code-tests--scratch 'rust (concat head broken fixed) 'shadow))))
      (kill-buffer (current-buffer)))))

(ert-deftest romacs-treesit-code-fontify-code-modes-hooks-and-isolation ()
  "Verify replace, mixed faces, cross-block isolation, and mode-hook lifecycle."
  (skip-unless (romacs-treesit-code-language-p 'c))
  (let ((hook-runs 0))
    (let ((bump (lambda () (cl-incf hook-runs))))
      (add-hook 'change-major-mode-hook bump)
      (add-hook 'after-change-major-mode-hook bump)
      (unwind-protect
          (with-current-buffer (generate-new-buffer " *ts-iso*")
            (unwind-protect
                (progn
                  (insert "int a = {{\nint b = 1;\n")
                  (put-text-property 1 12 'face 'shadow)
                  (put-text-property 12 15 'face 'italic)
                  (put-text-property 15 (point-max) 'face 'underline)
                  (setq hook-runs 0)
                  (romacs-treesit-fontify-code 'c 1 12)
                  (should (zerop hook-runs))
                  (romacs-treesit-fontify-code 'c 12 (point-max))
                  (should (equal (get-text-property 12 'face) '(font-lock-type-face italic)))
                  (should (equal (get-text-property 15 'face) 'underline))
                  (romacs-treesit-fontify-code 'c 12 (point-max) 12 15 t)
                  (should (eq (get-text-property 12 'face) 'font-lock-type-face))
                  (should (equal (get-text-property 15 'face) 'underline))
                  ;; Major mode change kills the hidden buffer.
                  (let ((hidden (cdr (assq 'c romacs-treesit--code-buffers))))
                    (should (buffer-live-p hidden))
                    (fundamental-mode)
                    (should-not (buffer-live-p hidden))))
              (kill-buffer (current-buffer))))
        (remove-hook 'change-major-mode-hook bump)
        (remove-hook 'after-change-major-mode-hook bump)))))

(ert-deftest romacs-treesit-code-fontify-string-edge-cases ()
  "Verify `romacs-treesit-fontify-string' with mixed faces, props, growth, and immutability."
  (skip-unless (romacs-treesit-code-language-p 'rust))
  (let* ((orig (concat (propertize "fn " 'face 'shadow 'help-echo "h")
                       (propertize "f()" 'face 'italic)))
         (snapshot (copy-sequence orig))
         (out (romacs-treesit-fontify-string 'rust orig)))
    (should (equal-including-properties orig snapshot))
    (should (equal (get-text-property 0 'face out) '(font-lock-keyword-face shadow)))
    (should (equal (get-text-property 0 'help-echo out) "h"))
    (should (equal (get-text-property 3 'face out) '(font-lock-function-name-face italic))))
  (when (romacs-treesit-code-language-p 'python)
    (let ((chunks '("s = \"\"\"old\n" "more\n" "end\"\"\"\nx = 1\n"))
          (acc ""))
      (dolist (c chunks)
        (setq acc (concat acc c))
        (let ((streamed (romacs-treesit-fontify-string 'python (propertize acc 'face 'shadow)))
              (fresh (romacs-treesit-code-tests--scratch 'python acc 'shadow)))
          (should-not (romacs-treesit-code-tests--face-diff streamed fresh))))))
  (should (equal (romacs-treesit-fontify-string 'rust "") ""))
  (should (equal (romacs-treesit-fontify-string 'no-such-language "abc") "abc")))

(provide 'romacs-treesit-code-tests)
;;; romacs-treesit-code-tests.el ends here
