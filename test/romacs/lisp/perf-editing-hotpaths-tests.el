;;; perf-editing-hotpaths-tests.el --- Tests for Lane 1D Elisp optimizations -*- lexical-binding: t; -*-

;;; Commentary:
;; Edge-case and semantic-parity ERT tests for:
;; - Eglot semantic-token prefix-sum indexing, UTF-8/UTF-16 linepos fast paths,
;;   and monotonic bulk LSP text-edit resolution.
;; - Imenu forward `syntax-ppss' filtering and hash-table deduplication.
;; - Uniquify `uniquify--by-base' basename index and lifecycle cleanup.
;; - Evil `evil-repeat-record' O(1) tail pointer and external-mutation safety.
;; - `directory-files-recursively' linear reverse-accumulator traversal.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'eglot)
(require 'imenu)
(require 'uniquify)
(require 'evil)

;;; Eglot tests

(defun perf-1d--semtok-decode-stub (tok)
  "Deterministic stub decoder for semantic token TOK."
  (cons (list (car tok))
        (list (if (= (car tok) 0)
                  'font-lock-keyword-face
                'font-lock-variable-name-face))))

(defun perf-1d--semtok-snapshot ()
  "Capture all `eglot--semtok-faces' spans in current buffer as an alist."
  (let ((pos (point-min))
        (pmax (point-max))
        (spans nil))
    (while (< pos pmax)
      (let ((next (or (next-single-property-change pos 'eglot--semtok-faces) pmax))
            (val (get-text-property pos 'eglot--semtok-faces)))
        (when val
          (push (list pos next val (get-text-property pos 'eglot--semtok-names)) spans))
        (setq pos next)))
    (nreverse spans)))

(ert-deftest perf-1d-eglot-semtok-chunked-and-edge-cases ()
  "Chunked, backward, non-BOL, and sparse semtok painting matches full pass."
  (let ((data [2 0 3 0 0   ; line 2 col 0..3
               0 4 5 1 0   ; line 2 col 4..9
               3 2 4 1 0   ; line 5 col 2..6
               2 0 3 0 0]) ; line 7 col 0..3 (past EOF on 6-line buf)
        full-spans chunk-spans)
    (cl-letf (((symbol-function 'eglot--semtok-decode-token)
               #'perf-1d--semtok-decode-stub))
      (with-temp-buffer
        (insert "line0\nline1\nint alpha = 1;\nline3\nline4\n  beta;\n")
        (setq eglot--semtok-state nil)
        (eglot--semtok-font-lock-1 (point-min) (point-max) data)
        (setq full-spans (perf-1d--semtok-snapshot))
        (should (equal full-spans
                       '((13 16 (font-lock-keyword-face) (0))
                         (17 22 (font-lock-variable-name-face) (1))
                         (42 46 (font-lock-variable-name-face) (1)))))
        ;; Empty data produces no spans
        (should (equal (eglot--semtok-font-lock-1 (point-min) (point-max) [])
                       '(0 . normal)))
        ;; Repaint in small chunks including backward jump and non-BOL beg
        (setq eglot--semtok-state nil)
        (remove-text-properties (point-min) (point-max)
                                '(eglot--semtok-faces eglot--semtok-names face))
        (let ((p (point-min)))
          (while (< p (point-max))
            (let ((next (save-excursion (goto-char p) (forward-line 2) (point))))
              (eglot--semtok-font-lock-1 p next data)
              (setq p next))))
        ;; Jump backwards to line 2 chunk and check cursor recovery
        (eglot--semtok-font-lock-1 13 27 data)
        (setq chunk-spans (perf-1d--semtok-snapshot))
        (should (equal chunk-spans full-spans))
        ;; Non-BOL beg in middle of line 2 skips line 2 tokens (matches GNU)
        (remove-text-properties (point-min) (point-max)
                                '(eglot--semtok-faces eglot--semtok-names face))
        (eglot--semtok-font-lock-1 15 (point-max) data)
        (should (equal (perf-1d--semtok-snapshot)
                       '((42 46 (font-lock-variable-name-face) (1)))))))))

(ert-deftest perf-1d-eglot-semtok-invalidation-on-edit-and-data-swap ()
  "Buffer edits invalidate `:line-cursor' and new DATA invalidates `:index'."
  (cl-letf (((symbol-function 'eglot--semtok-decode-token)
             #'perf-1d--semtok-decode-stub))
    (with-temp-buffer
      (insert "aaa\nbbb\nccc\n")
      (let ((d1 [1 0 3 0 0])
            (d2 [2 0 3 1 0]))
        (eglot--semtok-font-lock-1 (point-min) (point-max) d1)
        (should (equal (perf-1d--semtok-snapshot)
                       '((5 8 (font-lock-keyword-face) (0)))))
        ;; Swap to a different data vector
        (eglot--semtok-font-lock-1 (point-min) (point-max) d2)
        (should (equal (perf-1d--semtok-snapshot)
                       '((9 12 (font-lock-variable-name-face) (1)))))
        ;; Insert a newline at top, shifting line 2 down to line 3
        (goto-char (point-min))
        (insert "zzz\n")
        (eglot--semtok-font-lock-1 13 (point-max) [3 0 3 0 0])
        (should (equal (get-text-property 13 'eglot--semtok-faces)
                       '(font-lock-keyword-face)))))))

(ert-deftest perf-1d-eglot-semtok-field-property-chunks ()
  "Chunked `eglot--semtok-font-lock-1' ignores `field' text properties at BOL."
  (cl-letf (((symbol-function 'eglot--semtok-decode-token)
             #'perf-1d--semtok-decode-stub))
    (with-temp-buffer
      (insert "line0\n"
              (propertize "fld " 'field 'prompt) "alpha\n"
              "beta\n"
              "gamma\n")
      (let ((data [1 4 5 1 0   ; line 1 col 4..9 ("alpha")
                   1 0 4 0 0   ; line 2 col 0..4 ("beta")
                   1 0 5 1 0]) ; line 3 col 0..5 ("gamma")
            ;; Chunk boundary starts inside line 1 right after the field property
            (mid-line1 11)
            (bol-line2 17))
        (setq eglot--semtok-state nil)
        (eglot--semtok-font-lock-1 (point-min) mid-line1 data)
        (eglot--semtok-font-lock-1 mid-line1 bol-line2 data)
        (eglot--semtok-font-lock-1 bol-line2 (point-max) data)
        ;; Subsequent chunk at line 2 must NOT be poisoned off-by-1 by field at line 1!
        (should (equal (get-text-property bol-line2 'eglot--semtok-faces)
                       '(font-lock-keyword-face)))
        (should (equal (get-text-property (+ bol-line2 5) 'eglot--semtok-faces)
                       '(font-lock-variable-name-face)))))))

(ert-deftest perf-1d-eglot-linepos-utf16-and-utf8-parity ()
  "UTF-16 and UTF-8 linepos helpers match spec on ASCII, BMP, and emoji."
  (with-temp-buffer
    (insert "hello world\nαβγδε\n😀a😀b\n")
    ;; Line 0: pure ASCII
    (goto-char (point-min))
    (should (= (eglot-move-to-utf-16-linepos -3) 1))
    (should (= (eglot-move-to-utf-16-linepos 5) 6))
    (should (= (eglot-move-to-utf-16-linepos 99) 12))
    (should (= (eglot-move-to-utf-8-linepos -1) 1))
    (should (= (eglot-move-to-utf-8-linepos 5) 6))
    (should (= (eglot-move-to-utf-8-linepos 99) 12))
    ;; Line 1: BMP multibyte (2 bytes/char, 1 UTF-16 unit/char)
    (forward-line 1)
    (let ((bol (point)))
      (should (= (eglot-move-to-utf-16-linepos 3) (+ bol 3)))
      (should (= (eglot-move-to-utf-8-linepos 4) (+ bol 2))))
    ;; Line 2: supplementary emoji (2 UTF-16 units per emoji)
    (forward-line 1)
    (let ((bol (point)))
      (should (= (eglot-move-to-utf-16-linepos 0) bol))
      (should (= (eglot-move-to-utf-16-linepos 2) (+ bol 1)))
      (should (= (eglot-move-to-utf-16-linepos 3) (+ bol 2)))
      (should (= (eglot-move-to-utf-16-linepos 5) (+ bol 3)))
      (should (= (eglot-move-to-utf-16-linepos 6) (+ bol 4)))
      (should (= (eglot-move-to-utf-16-linepos 99) (+ bol 4))))))

(ert-deftest perf-1d-eglot-apply-text-edits-edge-cases ()
  "Monotonic bulk LSP edits handle unsorted, same-line, eobp, emoji, and narrowing."
  (with-temp-buffer
    (insert "alpha\n😀 beta\ngamma") ; no trailing newline!
    ;; Unsorted vector of edits, two edits on last line (one touching eobp),
    ;; emoji UTF-16 col on line 1, and zero-width same-pos inserts
    (let ((edits (vector
                  (list :range '(:start (:line 2 :character 5)
                                 :end (:line 2 :character 5))
                        :newText "!")
                  (list :range '(:start (:line 2 :character 0)
                                 :end (:line 2 :character 2))
                        :newText "GA")
                  (list :range '(:start (:line 0 :character 0)
                                 :end (:line 0 :character 0))
                        :newText "[A]")
                  (list :range '(:start (:line 0 :character 0)
                                 :end (:line 0 :character 0))
                        :newText "[B]")
                  (list :range '(:start (:line 1 :character 3)
                                 :end (:line 1 :character 7))
                        :newText "BETA"))))
      (eglot--apply-text-edits edits nil t)
      (should (equal (buffer-string) "[A][B]alpha\n😀 BETA\nGAmma!")))
    ;; Narrowed buffer: LSP line 1 still resolves against full-buffer coordinates
    (save-restriction
      (narrow-to-region 13 20)
      (eglot--apply-text-edits
       (list (list :range '(:start (:line 1 :character 3)
                            :end (:line 1 :character 7))
                   :newText "beta"))
       nil t))
    (should (equal (buffer-string) "[A][B]alpha\n😀 beta\nGAmma!"))))

;;; Imenu tests

(ert-deftest perf-1d-imenu-generic-skip-dedup-and-order ()
  "Imenu forward `syntax-ppss' and hash dedup preserve exact order and skips."
  (with-temp-buffer
    (emacs-lisp-mode)
    (insert ";; (defun in-comment () nil)\n"
            "(defun real-one ()\n"
            "  \"(defun in-string () nil)\"\n"
            "  1)\n"
            "(defvar my-var 42)\n"
            "(defun real-two () 2)\n")
    (let* ((imenu-generic-skip-comments-and-strings t)
           (imenu-use-markers t)
           ;; Duplicate regex targeting same defuns to exercise deduplication
           (patterns (list
                      (list nil "^(defun \\([^ ()]+\\)" 1)
                      (list nil "^(defun \\([^ ()]+\\)" 1)
                      (list "Vars" "^(defvar \\([^ ()]+\\)" 1)))
           (res (imenu--generic-function patterns)))
      (should (equal (caar res) "Vars"))
      (should (equal (mapcar #'car (cdar res)) '("my-var")))
      (should (equal (mapcar #'car (cdr res)) '("real-one" "real-two")))
      (should (markerp (cdr (nth 1 res))))
      ;; With skipping disabled, comment and string matches appear too
      (let* ((imenu-generic-skip-comments-and-strings nil)
             (imenu-use-markers nil)
             (all-res (imenu--generic-function
                       (list (list nil "(defun \\([^ ()]+\\)" 1)))))
        (should (equal (mapcar #'car all-res)
                       '("in-comment" "real-one" "in-string" "real-two")))))))

;;; Uniquify tests

(ert-deftest perf-1d-uniquify-index-lifecycle-and-ignore ()
  "Uniquify basename index tracks create, collide, rename, ignore, and kill cleanly."
  (let ((uniquify-buffer-name-style 'post-forward-angle-brackets)
        (uniquify-ignore-buffers-re nil)
        (uniquify-after-kill-buffer-flag t)
        (base "perf1d-ufile.el")
        b1 b2 b3)
    (unwind-protect
        (progn
          (setq b1 (create-file-buffer (concat "/tmp/p1d/a/" base)))
          (with-current-buffer b1 (setq buffer-file-name (concat "/tmp/p1d/a/" base)))
          (should (equal (buffer-name b1) base))
          (should (equal (gethash base uniquify--by-base) (list b1)))
          (setq b2 (create-file-buffer (concat "/tmp/p1d/b/" base)))
          (with-current-buffer b2 (setq buffer-file-name (concat "/tmp/p1d/b/" base)))
          (should (equal (buffer-name b1) (concat base "<a>")))
          (should (equal (buffer-name b2) (concat base "<b>")))
          ;; Ignore b1 while adding b3, then re-enable
          (let ((uniquify-ignore-buffers-re (regexp-quote (buffer-name b1))))
            (setq b3 (create-file-buffer (concat "/tmp/p1d/c/" base)))
            (with-current-buffer b3 (setq buffer-file-name (concat "/tmp/p1d/c/" base)))
            (should (equal (buffer-name b3) (concat base "<c>"))))
          ;; Unmanage b3 via non-unique rename
          (with-current-buffer b3
            (rename-buffer "*perf1d-manual*" nil)
            (should-not uniquify-managed)
            (should-not uniquify--indexed-base))
          (should-not (memq b3 (gethash base uniquify--by-base)))
          ;; Kill b1 with kill-buffer-hook disabled to test lazy pruning on next create
          (let ((kill-buffer-hook nil))
            (kill-buffer b1))
          (setq b1 nil)
          (kill-buffer b2)
          (setq b2 nil)
          ;; Bucket must be empty/pruned after opening and killing a fresh buffer
          (setq b1 (create-file-buffer (concat "/tmp/p1d/d/" base)))
          (with-current-buffer b1 (setq buffer-file-name (concat "/tmp/p1d/d/" base)))
          (should (equal (buffer-name b1) base))
          (kill-buffer b1)
          (setq b1 nil)
          (should-not (gethash base uniquify--by-base)))
      (dolist (b (list b1 b2 b3))
        (when (and b (buffer-live-p b))
          (kill-buffer b))))))

;;; Evil repeat tests

(ert-deftest perf-1d-evil-repeat-tail-and-external-mutation ()
  "Tail-pointer `evil-repeat-record' preserves cons sharing and handles mutations."
  (evil-save-repeat-info
    (setq evil-repeat-ring (make-ring 5))
    (evil-repeat-start)
    (should (eq (evil-repeat-record [?i]) evil-repeat-info))
    ;; Simulate `evil-insert-repeat-hook' capturing tail cell before insert keys
    (let ((captured-tail (last evil-repeat-info)))
      (should (eq (evil-repeat-record [?a]) evil-repeat-info))
      (should (eq (evil-repeat-record [?b]) evil-repeat-info))
      (should (equal (cdr captured-tail) '([?a] [?b]))))
    ;; Nested dynamic let-binding of `evil-repeat-info' without tail binding
    (let ((evil-repeat-info nil))
      (evil-repeat-record [?x])
      (should (equal evil-repeat-info '([?x]))))
    ;; Outer append must detect head mismatch and still append to outer list!
    (evil-repeat-record [?c])
    (should (equal evil-repeat-info '([?i] [?a] [?b] [?c])))
    ;; External `nconc' invalidates tail cdr; next record must still append cleanly
    (nconc evil-repeat-info (list [?d]))
    (evil-repeat-record [?e])
    (should (equal evil-repeat-info '([?i] [?a] [?b] [?c] [?d] [?e])))
    ;; External `push' invalidates head; next record must still append cleanly
    (push [?0] evil-repeat-info)
    (evil-repeat-record [?f])
    (should (equal evil-repeat-info '([?0] [?i] [?a] [?b] [?c] [?d] [?e] [?f])))
    (evil-repeat-stop)
    (should (equal (ring-ref evil-repeat-ring 0) '([?0 ?i ?a ?b ?c ?d ?e ?f])))))

;;; `directory-files-recursively' tests

(ert-deftest perf-1d-directory-files-recursively-order-and-options ()
  "Linear `directory-files-recursively' preserves exact order, predicate, and symlinks."
  (let ((root (make-temp-file "perf1d-dfr-" t)))
    (unwind-protect
        (progn
          (make-directory (expand-file-name "a/sub" root) t)
          (make-directory (expand-file-name "b" root) t)
          (make-directory (expand-file-name "target" root) t)
          (write-region "" nil (expand-file-name "a/sub/1.txt" root))
          (write-region "" nil (expand-file-name "a/2.txt" root))
          (write-region "" nil (expand-file-name "b/3.txt" root))
          (write-region "" nil (expand-file-name "target/s.txt" root))
          (write-region "" nil (expand-file-name "root.txt" root))
          (make-symbolic-link (expand-file-name "target" root)
                              (expand-file-name "a/linkdir" root))
          ;; Without follow-symlinks, with include-directories
          (let ((rel (mapcar (lambda (f) (file-relative-name f root))
                             (directory-files-recursively root ".*" t))))
            (should (equal rel
                           '("a/linkdir"
                             "a/sub/1.txt"
                             "a/sub"
                             "a/2.txt"
                             "a"
                             "b/3.txt"
                             "b"
                             "target/s.txt"
                             "target"
                             "root.txt"))))
          ;; With follow-symlinks
          (let ((rel (mapcar (lambda (f) (file-relative-name f root))
                             (directory-files-recursively root "\\.txt\\'" nil nil t))))
            (should (equal rel
                           '("a/linkdir/s.txt"
                             "a/sub/1.txt"
                             "a/2.txt"
                             "b/3.txt"
                             "target/s.txt"
                             "root.txt"))))
          ;; Custom predicate excluding "b" and "target"
          (let ((rel (mapcar (lambda (f) (file-relative-name f root))
                             (directory-files-recursively
                              root "\\.txt\\'" nil
                              (lambda (d)
                                (not (member (file-name-nondirectory d)
                                             '("b" "target"))))))))
            (should (equal rel '("a/sub/1.txt" "a/2.txt" "root.txt")))))
      (delete-directory root t))))

(provide 'perf-editing-hotpaths-tests)

;;; perf-editing-hotpaths-tests.el ends here
