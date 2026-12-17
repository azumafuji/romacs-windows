;;; romacs-fontify-incremental-tests.el --- Incremental worker fontification tests  -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)
(require 'romacs-fontify)

(defun romacs-fontify-inc-tests--stop-workers ()
  (isolate-kill-all)
  (let ((deadline (+ (float-time) 10)))
    (while (and (isolate-list) (< (float-time) deadline))
      (romacs--isolate-pump 0.1))
    (should-not (isolate-list))))

(defun romacs-fontify-inc-tests--runs (buffer)
  "Merged (BEG END ALIST) text property runs in BUFFER, excluding `fontified'."
  (with-current-buffer buffer
    (let ((pos (point-min)) runs)
      (while (< pos (point-max))
        (let ((next (next-property-change pos nil (point-max)))
              (props (text-properties-at pos))
              kept)
          (while props
            (unless (memq (car props) '(fontified c-in-sws c-is-sws))
              (push (cons (car props) (nth 1 props)) kept))
            (setq props (nthcdr 2 props)))
          (setq kept (sort kept (lambda (a b) (string< (car a) (car b)))))
          (if (and kept runs (= (nth 1 (car runs)) pos) (equal (nth 2 (car runs)) kept))
              (setcar runs (list (nth 0 (car runs)) next kept))
            (when kept (push (list pos next kept) runs)))
          (setq pos next)))
      (nreverse runs))))

(defun romacs-fontify-inc-tests--reference-runs (text mode)
  "Fontify TEXT in MODE synchronously via `jit-lock-function' and return its runs."
  (let ((buf (generate-new-buffer "rf-inc-ref")))
    (unwind-protect
        (with-current-buffer buf
          (insert text)
          (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
            (funcall mode))
          (let ((noninteractive nil)) (font-lock-mode 1))
          (should jit-lock-mode)
          (let ((pos (point-min)))
            (while (setq pos (text-property-not-all pos (point-max) 'fontified t))
              (jit-lock-function pos)))
          (romacs-fontify-inc-tests--runs buf))
      (kill-buffer buf))))

(defun romacs-fontify-inc-tests--make-elisp (target-size)
  "Generate Emacs Lisp source of at least TARGET-SIZE characters."
  (with-temp-buffer
    (let ((i 0))
      (while (< (buffer-size) target-size)
        (insert (format "(defun rf-inc-fn-%d (x y)\n  \"Doc %d for `x'.\"\n  (let ((z (+ x y %d)))\n    (list :k z \"s-%d\")))\n\n"
                        i i i i))
        (setq i (1+ i))))
    (buffer-string)))

(defun romacs-fontify-inc-tests--run-job (buf)
  "Start and await one worker fontification job on BUF."
  (with-current-buffer buf
    (when (timerp romacs-fontify--timer) (cancel-timer romacs-fontify--timer))
    (setq romacs-fontify--timer nil)
    (romacs-fontify--start buf)
    (should romacs-fontify--state)
    (let ((fut (aref romacs-fontify--state 2)))
      (should fut)
      (isolate-await fut 60)
      (let ((deadline (+ (float-time) 5)))
        (while (and romacs-fontify--state (not (aref romacs-fontify--state 5))
                    (< (float-time) deadline))
          (romacs--isolate-pump 0.05)))
      (should (aref romacs-fontify--state 5)))))

(defmacro romacs-fontify-inc-tests--with-worker-env (&rest body)
  (declare (indent 0))
  `(let ((isolate-boot 'source)
         (isolate-zygotes nil)
         (romacs-fontify-isolate t)
         (romacs-fontify-isolate-size 1)
         (romacs-fontify-isolate-delay 60))
     (cl-letf (((symbol-function 'romacs-fontify--wanted-p)
                (lambda () (not (and romacs-fontify--state (aref romacs-fontify--state 0))))))
       (unwind-protect
           (progn ,@body)
         (romacs-fontify-inc-tests--stop-workers)))))

(defun romacs-fontify-inc-tests--setup-elisp-buf (text)
  (let ((buf (generate-new-buffer "rf-inc-test")))
    (with-current-buffer buf
      (insert text)
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults))
    buf))

(ert-deftest romacs-fontify-inc-tail-edit-retains-prefix-and-matches-reference ()
  (romacs-fontify-inc-tests--with-worker-env
    (let* ((buf (romacs-fontify-inc-tests--setup-elisp-buf (romacs-fontify-inc-tests--make-elisp 26000)))
           (emitted nil)
           (track (lambda (_state msg) (push (nth 3 msg) emitted))))
      (advice-add 'romacs-fontify--keep :after track)
      (unwind-protect
          (with-current-buffer buf
            (romacs-fontify-inc-tests--run-job buf)
            (let ((total (length (aref romacs-fontify--state 4))))
              (should (= total 4))
              (should (= (aref romacs-fontify--state 7) 4))
              (setq emitted nil)
              (goto-char (- (point-max) 200))
              (insert " (+ 1 2)")
              (should romacs-fontify--state)
              (should-not (aref romacs-fontify--state 0))
              (should (= (aref romacs-fontify--state 7) 3))
              (should (romacs-fontify--covering 1 24576))
              (should-not (romacs-fontify--covering 24577 (point-max)))
              (romacs-fontify-inc-tests--run-job buf)
              (should (= (aref romacs-fontify--state 9) 3))
              (should (equal emitted (list (1+ (* 3 romacs-fontify--block)))))
              (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
                (should (= (length blocks) 4))
                (romacs-fontify--apply (point-min) (point-max) blocks)
                (should (equal (romacs-fontify-inc-tests--runs buf)
                               (romacs-fontify-inc-tests--reference-runs
                                (buffer-substring-no-properties (point-min) (point-max))
                                #'emacs-lisp-mode))))))
        (advice-remove 'romacs-fontify--keep track)
        (with-current-buffer buf (romacs-fontify--drop))
        (kill-buffer buf)))))

(ert-deftest romacs-fontify-inc-multiline-string-across-boundary-backs-up ()
  (romacs-fontify-inc-tests--with-worker-env
    (let* ((head (romacs-fontify-inc-tests--make-elisp 16000))
           (mid "(defun rf-doc ()\n  \"start of long docstring\n")
           (filler (make-string 1200 ?a))
           (tail (concat "\nend of docstring\"\n  (list 1 2 3))\n"
                         (romacs-fontify-inc-tests--make-elisp 9000)))
           (buf (romacs-fontify-inc-tests--setup-elisp-buf (concat head mid filler tail))))
      (unwind-protect
          (with-current-buffer buf
            (romacs-fontify-inc-tests--run-job buf)
            (let ((str-start (save-excursion
                               (goto-char (point-min))
                               (search-forward "start of long docstring")
                               (match-beginning 0)))
                  (str-end (save-excursion
                             (goto-char (point-min))
                             (search-forward "end of docstring\"")
                             (point))))
              (should (< (/ (1- str-start) romacs-fontify--block)
                         (/ (1- str-end) romacs-fontify--block)))
              (goto-char (1- str-end))
              (delete-char 1)
              (should romacs-fontify--state)
              (should (<= (aref romacs-fontify--state 7)
                          (/ (1- str-start) romacs-fontify--block)))
              (romacs-fontify-inc-tests--run-job buf)
              (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
                (should blocks)
                (romacs-fontify--apply (point-min) (point-max) blocks)
                (should (equal (romacs-fontify-inc-tests--runs buf)
                               (romacs-fontify-inc-tests--reference-runs
                                (buffer-substring-no-properties (point-min) (point-max))
                                #'emacs-lisp-mode))))))
        (with-current-buffer buf (romacs-fontify--drop))
        (kill-buffer buf)))))

(ert-deftest romacs-fontify-inc-boundary-line-and-escape-back-up ()
  (with-temp-buffer
    (let* ((romacs-fontify-isolate-size 1)
           (block romacs-fontify--block)
           (line-prefix (concat (make-string (- block 10) ?\n) "(defun abcd"))
           (line-suffix "efgh () t)\n(defun z () 1)\n"))
      (insert line-prefix line-suffix)
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (let* ((snap (buffer-snapshot))
             (state (romacs-fontify--new-state 1 snap nil))
             (blocks (aref state 4)))
        (dotimes (i (length blocks))
          (aset blocks i (list [] [] nil '(face))))
        (aset state 5 t)
        (aset state 7 (length blocks))
        (setq romacs-fontify--state state)
        (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
        (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
        (unwind-protect
            (progn
              (goto-char (+ block 3))
              (insert "x")
              (should-not romacs-fontify--state))
          (romacs-fontify--drop))))))

(ert-deftest romacs-fontify-inc-multiline-prop-in-worker-block-backs-up ()
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 1)
          (block romacs-fontify--block))
      (insert (make-string (* 3 block) ?\n))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (let* ((snap (buffer-snapshot))
             (state (romacs-fontify--new-state 1 snap nil))
             (blocks (aref state 4))
             (ml-plist '(font-lock-multiline t)))
        (aset blocks 0 (list [] [] nil '(face font-lock-multiline)))
        (aset blocks 1 (list (vector ml-plist) (vector (- (* 2 block) 20) (1+ (* 2 block)) 0)
                             nil '(face font-lock-multiline)))
        (aset blocks 2 (list (vector ml-plist) (vector (1+ (* 2 block)) (+ (* 2 block) 40) 0)
                             nil '(face font-lock-multiline)))
        (aset state 5 t)
        (aset state 7 3)
        (setq romacs-fontify--state state)
        (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
        (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
        (unwind-protect
            (progn
              (goto-char (+ (* 2 block) 10))
              (insert "a")
              (should romacs-fontify--state)
              (should (= (aref romacs-fontify--state 7) 1))
              (should (romacs-fontify--covering 1 block))
              (should-not (romacs-fontify--covering (1+ block) (* 2 block)))
              (should-not (romacs-fontify--covering (1+ (* 2 block)) (* 3 block))))
          (romacs-fontify--drop))))))

(ert-deftest romacs-fontify-inc-incomplete-and-stale-responses-guarded ()
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 1)
          (block romacs-fontify--block))
      (insert (make-string (* 3 block) ?\n))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (unwind-protect
          (progn
            ;; Incomplete initial job (VALID = 0): edit drops everything.
            (let* ((snap (buffer-snapshot))
                   (state (romacs-fontify--new-state 41 snap nil)))
              (aset (aref state 4) 0 (list [] [] nil '(face)))
              (setq romacs-fontify--state state)
              (puthash 41 (current-buffer) romacs-fontify--jobs)
              (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
              (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
              (goto-char (* 2 block))
              (insert "a")
              (should-not romacs-fontify--state)
              (should-not (gethash 41 romacs-fontify--jobs))
              ;; Stale response for token 41 is ignored.
              (romacs-fontify--receive nil (list 'romacs-fontify 41 (aref state 3) 1 (1+ block) [] [] nil))
              (should-not romacs-fontify--state))
            ;; In-flight incremental refill: edit cancels refill, drops tail >= VALID, ignores stale token.
            (let* ((snap (buffer-snapshot))
                   (blocks (vector (list [] [] nil '(face))
                                   (list [] [] nil '(face))
                                   (list (vector '(face bold)) (vector (1+ (* 2 block)) (+ (* 2 block) 5) 0) nil '(face))))
                   (state (romacs-fontify--new-state 42 snap nil blocks 2 2)))
              (setq romacs-fontify--state state)
              (puthash 42 (current-buffer) romacs-fontify--jobs)
              (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
              (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
              ;; Stale block index < FROM-BLOCK is rejected.
              (romacs-fontify--receive nil (list 'romacs-fontify 42 (aref state 3) 1 (1+ block)
                                                 (vector '(face error)) (vector 1 5 0) nil))
              (should (equal (nth 0 (aref blocks 0)) []))
              (goto-char (+ (* 2 block) 20))
              (insert "b")
              (should romacs-fontify--state)
              (should-not (aref romacs-fontify--state 0))
              (should (= (aref romacs-fontify--state 7) 2))
              (should-not (romacs-fontify--covering (1+ (* 2 block)) (point-max)))
              (should-not (gethash 42 romacs-fontify--jobs))
              ;; Late message from cancelled token 42 is ignored.
              (romacs-fontify--receive nil (list 'romacs-fontify 42 (aref state 3)
                                                 (1+ (* 2 block)) (point-max) [] [] nil))
              (should-not (romacs-fontify--covering (1+ (* 2 block)) (point-max)))))
        (romacs-fontify--drop)))))

(ert-deftest romacs-fontify-inc-setup-silent-edit-and-c-mode-guards ()
  ;; Setup change, syntax change, snapshot-invalidate, silent edit, and semantic mode.
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 1)
          (block romacs-fontify--block))
      (insert (make-string (* 3 block) ?\n))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (cl-flet ((make-dirty ()
                  (setq romacs-fontify--refused nil)
                  (let* ((snap (buffer-snapshot))
                         (state (romacs-fontify--new-state 50 snap nil)))
                    (dotimes (i (length (aref state 4)))
                      (aset (aref state 4) i (list [] [] nil '(face))))
                    (aset state 5 t)
                    (aset state 7 (length (aref state 4)))
                    (setq romacs-fontify--state state)
                    (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
                    (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
                    (goto-char (- (point-max) 10))
                    (insert "z")
                    (should (and romacs-fontify--state (null (aref romacs-fontify--state 0)))))))
        (unwind-protect
            (progn
              ;; Silent edit under inhibit-modification-hooks invalidates retained prefix.
              (make-dirty)
              (let ((inhibit-modification-hooks t))
                (goto-char 1)
                (insert " "))
              (should-not (romacs-fontify--covering 1 100))
              (should-not romacs-fontify--state)
              ;; Hidden edit near start followed immediately by normal tail edit (no --covering between).
              (make-dirty)
              (let ((inhibit-modification-hooks t))
                (goto-char 1)
                (insert ";"))
              (goto-char (- (point-max) 5))
              (insert "y")
              (should-not romacs-fontify--state)
              ;; Enabling elisp-fontify-semantically while refill is pending invalidates retained prefix.
              (make-dirty)
              (let ((elisp-fontify-semantically t))
                (should-not (romacs-fontify--covering 1 100))
                (should romacs-fontify--refused))
              ;; buffer-snapshot-invalidate drops retained prefix.
              (make-dirty)
              (buffer-snapshot-invalidate)
              (should-not (romacs-fontify--covering 1 100))
              (should-not romacs-fontify--state)
              ;; font-lock-add-keywords refuses retained prefix.
              (make-dirty)
              (font-lock-add-keywords nil '(("z" 0 'font-lock-warning-face t)))
              (should-not (romacs-fontify--covering 1 100))
              (should romacs-fontify--refused)
              ;; Custom extend-region function falls back to full drop.
              (let ((font-lock-extend-region-functions
                     (cons (lambda () nil) font-lock-extend-region-functions)))
                (setq romacs-fontify--refused nil)
                (let* ((snap (buffer-snapshot))
                       (state (romacs-fontify--new-state 51 snap nil)))
                  (dotimes (i (length (aref state 4)))
                    (aset (aref state 4) i (list [] [] nil '(face))))
                  (aset state 5 t)
                  (aset state 7 (length (aref state 4)))
                  (setq romacs-fontify--state state)
                  (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
                  (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
                  (goto-char (- (point-max) 10))
                  (insert "q")
                  (should-not romacs-fontify--state))))
          (romacs-fontify--drop)))))
  ;; Classic C mode always falls back to full invalidation.
  (require 'cc-mode)
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 1)
          (block romacs-fontify--block))
      (insert (make-string (* 3 block) ?\n))
      (c-mode)
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (let* ((snap (buffer-snapshot))
             (state (romacs-fontify--new-state 60 snap nil)))
        (dotimes (i (length (aref state 4)))
          (aset (aref state 4) i (list [] [] nil '(face))))
        (aset state 5 t)
        (aset state 7 (length (aref state 4)))
        (setq romacs-fontify--state state)
        (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
        (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
        (unwind-protect
            (progn
              (goto-char (- (point-max) 10))
              (insert "int x;")
              (should-not romacs-fontify--state)
              (should (timerp romacs-fontify--timer)))
          (romacs-fontify--drop))))))

(ert-deftest romacs-fontify-inc-bounded-backward-scan-falls-back ()
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 1)
          (block romacs-fontify--block))
      (insert (make-string (* 5 block) ?a))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (with-silent-modifications
        (put-text-property block (* 5 block) 'font-lock-multiline t))
      (let* ((snap (buffer-snapshot))
             (state (romacs-fontify--new-state 70 snap nil)))
        (dotimes (i (length (aref state 4)))
          (aset (aref state 4) i (list [] [] nil '(face font-lock-multiline))))
        (aset state 5 t)
        (aset state 7 (length (aref state 4)))
        (setq romacs-fontify--state state)
        (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
        (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
        (unwind-protect
            (progn
              ;; Span exceeds `romacs-fontify--backward-limit' -> full drop.
              (goto-char (- (* 5 block) 10))
              (insert "x")
              (should-not romacs-fontify--state))
          (romacs-fontify--drop))))))

(ert-deftest romacs-fontify-inc-condition-case-across-block-boundary ()
  (romacs-fontify-inc-tests--with-worker-env
    (dolist (prefix '("" "))\n"))
      (let* ((head (concat prefix (romacs-fontify-inc-tests--make-elisp 16000)))
             (open "(condition-case err\n  (progn\n")
             (body (make-string 1200 ?\n))
             (buf (romacs-fontify-inc-tests--setup-elisp-buf (concat head open body "    (foo)\n"))))
        (unwind-protect
            (with-current-buffer buf
              (romacs-fontify-inc-tests--run-job buf)
              ;; Close the unfinished `(progn ...)' in the next block.
              (goto-char (point-max))
              (insert "  )\n  (error err))\n")
              (romacs-fontify-inc-tests--run-job buf)
              (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
                (should blocks)
                (romacs-fontify--apply (point-min) (point-max) blocks)
                (should (equal (romacs-fontify-inc-tests--runs buf)
                               (romacs-fontify-inc-tests--reference-runs
                                (buffer-substring-no-properties (point-min) (point-max))
                                #'emacs-lisp-mode)))))
          (with-current-buffer buf (romacs-fontify--drop))
          (kill-buffer buf))))))

(ert-deftest romacs-fontify-inc-indirect-buffer-edit-before-tail-edit ()
  (romacs-fontify-inc-tests--with-worker-env
    (let* ((buf (romacs-fontify-inc-tests--setup-elisp-buf (romacs-fontify-inc-tests--make-elisp 26000)))
           (clone (make-indirect-buffer buf "rf-inc-clone" t)))
      (unwind-protect
          (progn
            (romacs-fontify-inc-tests--run-job buf)
            ;; Edit start through the indirect buffer, then edit tail in base buffer without --covering.
            (with-current-buffer clone
              (goto-char (point-min))
              (insert ";; "))
            (with-current-buffer buf
              (goto-char (- (point-max) 20))
              (insert " ")
              (should-not romacs-fontify--state)
              (romacs-fontify-inc-tests--run-job buf)
              (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
                (should blocks)
                (romacs-fontify--apply (point-min) (point-max) blocks)
                (should (equal (romacs-fontify-inc-tests--runs buf)
                               (romacs-fontify-inc-tests--reference-runs
                                (buffer-substring-no-properties (point-min) (point-max))
                                #'emacs-lisp-mode))))))
        (when (buffer-live-p clone) (kill-buffer clone))
        (with-current-buffer buf (romacs-fontify--drop))
        (kill-buffer buf)))))

(ert-deftest romacs-fontify-inc-after-change-inhibited-edit-drops-prefix ()
  (romacs-fontify-inc-tests--hidden-edit nil)
  (romacs-fontify-inc-tests--hidden-edit t))

(defun romacs-fontify-inc-tests--hidden-edit (combined)
  "Check hidden edits during a tail edit grouped when COMBINED."
  (romacs-fontify-inc-tests--with-worker-env
    (let ((buf (romacs-fontify-inc-tests--setup-elisp-buf (romacs-fontify-inc-tests--make-elisp 26000)))
          (sneak (lambda (&rest _)
                   (let ((inhibit-modification-hooks t))
                     (save-excursion (goto-char (point-min)) (insert ";"))))))
      (unwind-protect
          (with-current-buffer buf
            (romacs-fontify-inc-tests--run-job buf)
            ;; Earlier depth-0 after-change hook edits pos 1 while hooks inhibited during tail edit.
            (add-hook 'after-change-functions sneak nil t)
            (goto-char (- (point-max) 20))
            (if combined
                (combine-change-calls (point) (1+ (point)) (insert " "))
              (insert " "))
            (remove-hook 'after-change-functions sneak t)
            (should-not romacs-fontify--state)
            (romacs-fontify-inc-tests--run-job buf)
            (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
              (should blocks)
              (romacs-fontify--apply (point-min) (point-max) blocks)
              (should (equal (romacs-fontify-inc-tests--runs buf)
                             (romacs-fontify-inc-tests--reference-runs
                              (buffer-substring-no-properties (point-min) (point-max))
                              #'emacs-lisp-mode)))))
        (with-current-buffer buf (romacs-fontify--drop))
        (kill-buffer buf)))))

(ert-deftest romacs-fontify-inc-releases-snapshot-on-shrink ()
  (romacs-fontify-inc-tests--shrink (* 24 1024))
  (romacs-fontify-inc-tests--shrink (* 80 1024)))

(defun romacs-fontify-inc-tests--shrink (size)
  "Check that a hidden buffer shrunk to SIZE releases its cache."
  (with-temp-buffer
    (let ((romacs-fontify-isolate-size 65536)
          (block romacs-fontify--block))
      ;; 2 MiB buffer above threshold.
      (insert (make-string (* 2 1024 1024) ?\n))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults)
      (let* ((snap (buffer-snapshot))
             (state (romacs-fontify--new-state 80 snap nil))
             (blocks (aref state 4)))
        (dotimes (i (length blocks))
          (aset blocks i (list [] [] nil '(face))))
        (aset state 5 t)
        (aset state 7 (length blocks))
        (setq romacs-fontify--state state)
        (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
        (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
        (unwind-protect
            (progn
              ;; Tail edit above threshold retains prefix and releases obsolete frozen snapshot.
              (should (buffer-snapshot-p (aref romacs-fontify--state 1)))
              (goto-char (- (point-max) 100))
              (insert "x")
              (should romacs-fontify--state)
              (should-not (buffer-snapshot-p (aref romacs-fontify--state 1)))
              (should (romacs-fontify--covering 1 block))
              (should-not (get-buffer-window (current-buffer) t))
              (delete-region (1+ size) (point-max))
              (should (= (buffer-size) size))
              (should-not romacs-fontify--state))
          (romacs-fontify--drop))))))

(provide 'romacs-fontify-incremental-tests)
;;; romacs-fontify-incremental-tests.el ends here
