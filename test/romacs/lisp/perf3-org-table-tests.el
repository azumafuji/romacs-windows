;;; perf3-org-table-tests.el --- Parity tests for org-string-width and org-table -*- lexical-binding: t; -*-

;;; Commentary:
;; Comprehensive behavioral parity tests for Campaign #perf-3 Lane 3D:
;;   - `org-string-width' (ASCII, Unicode, control/tab/newline/unibyte,
;;     invisible, display, char-property-alias-alist, standard-display-table,
;;     default-text-properties, pixels, custom faces, scratch buffer recovery)
;;   - `org-table-align' (plain, ragged, cookies, numeric/custom regexp, hlines,
;;     indentation, links, emphasis, entities, macros, custom font-lock hooks,
;;     stale properties, Unicode, narrowing, indirect buffers, markers)
;;   - `org-table-shrink' / `org-table--shrink-columns' / `org-table-expand'
;;   - `org-table-recalculate' (column & range formulas, duplicate target error)
;;   - `org-table-sort-lines' (numeric & alphabetic, with shrunk columns)

;;; Code:

(require 'ert)
(require 'org)
(require 'org-table)

;;; 1. org-string-width parity

(ert-deftest perf3-org-string-width-basic-and-non-mutation ()
  "Verify `org-string-width' on empty, ASCII, control, tab, newline, unibyte."
  (with-temp-buffer
    (org-mode)
    (should (= 0 (org-string-width "")))
    (should (= 0 (org-string-width "" t)))
    (should (= 6 (org-string-width "row-42" nil 'org-table)))
    (should (= 11 (org-string-width "hello world" nil 'org-table)))
    ;; Non-mutation of caller's string properties.
    (let ((s (propertize "row-42" 'face 'bold 'wrap-prefix ">>>" 'line-prefix "<<<")))
      (should (= 6 (org-string-width s nil 'org-table)))
      (should (eq 'bold (get-text-property 0 'face s)))
      (should (equal ">>>" (get-text-property 0 'wrap-prefix s)))
      (should (equal "<<<" (get-text-property 0 'line-prefix s))))
    ;; Non-printable ASCII must fall back to buffer measurement.
    (should (= 9 (org-string-width "a\tb" nil 'org-table)))
    (should (= 1 (org-string-width "a\nb" nil 'org-table)))
    (should (= 2 (org-string-width "\x01" nil 'org-table)))
    (should (= 2 (org-string-width "\x7f" nil 'org-table)))
    (should (= 6 (org-string-width (unibyte-string 65 200 66) nil 'org-table)))
    ;; Unicode CJK, accented, combining, emoji.
    (should (= 6 (org-string-width "日本語" nil 'org-table)))
    (should (= 4 (org-string-width "café" nil 'org-table)))
    (should (= 1 (org-string-width "e\u0301" nil 'org-table)))
    (should (= 2 (org-string-width "😀" nil 'org-table)))))

(ert-deftest perf3-org-string-width-invisible-and-display ()
  "Verify `org-string-width' with `invisible', `display', and specs."
  (with-temp-buffer
    (org-mode)
    (let ((link (concat (propertize "[[https://x.y][" 'invisible 'org-link 'face 'org-link)
                        (propertize "desc" 'face 'org-link)
                        (propertize "]]" 'invisible 'org-link 'face 'org-link)))
          (emph (concat (propertize "*" 'invisible t 'org-emphasis t)
                        (propertize "bold" 'face 'bold)
                        (propertize "*" 'invisible t 'org-emphasis t)))
          (list-inv (concat (propertize "hide" 'invisible '(org-link other)) "show"))
          (int-inv (propertize "abc" 'invisible 5))
          (disp-str (propertize "x" 'display "12345"))
          (disp-spc (propertize "x" 'display '(space :width 5))))
      (should (= 4 (org-string-width link nil 'org-table)))
      (should (= 4 (org-string-width emph nil 'org-table)))
      (should (= 4 (org-string-width list-inv nil 'org-table)))
      ;; Explicit invisibility-spec overrides buffer-invisibility-spec.
      (should (= 4 (org-string-width link nil 'org-table t)))
      (should (= 0 (org-string-width (propertize "abcd" 'invisible 'anything) nil 'org-table t)))
      (let ((buffer-invisibility-spec nil))
        (should (= (length link) (org-string-width link nil 'org-table)))
        (should (= (length emph) (org-string-width emph nil 'org-table))))
      ;; Ellipsis spec falls back to layout engine.
      (should (> (org-string-width
                  (concat (propertize "secret" 'invisible 'ell) "ok")
                  nil 'org-table '((ell . t)))
                 2))
      ;; Integer `invisible' property must not error in `invisible-p'.
      (should (integerp (org-string-width int-inv nil 'org-table '((org-link)))))
      ;; `display' text properties.
      (should (= 5 (org-string-width disp-str nil 'org-table)))
      (should (= 5 (org-string-width disp-spc nil 'org-table)))
      ;; Pixels mode.
      (should (> (org-string-width "row-42" t 'org-table) 0))
      (should (= (org-string-width disp-str t 'org-table)
                 (* 5 (org-string-width "a" t 'org-table)))))))

(ert-deftest perf3-org-string-width-aliases-display-table-and-recovery ()
  "Verify `char-property-alias-alist', `standard-display-table', and recovery."
  (with-temp-buffer
    (org-mode)
    ;; Custom invisible alias (like `org-fold-core-style' = text-properties).
    (let ((char-property-alias-alist '((invisible my-fold)))
          (buffer-invisibility-spec '((my-fold))))
      (should (= 2 (org-string-width
                    (concat (propertize "hidden" 'my-fold 'my-fold) "ok")
                    nil 'org-table))))
    ;; Adversarial alias mapping `face' onto `invisible' (pixels=t preserves face).
    (let ((char-property-alias-alist '((invisible face)))
          (buffer-invisibility-spec '((my-sym))))
      (should (= 0 (org-string-width
                    (propertize "abcd" 'face 'my-sym)
                    t 'org-table)))
      ;; With pixels=nil and default-face='my-sym, even "a" becomes invisible -> arith-error (GNU parity).
      (should-error (org-string-width (propertize "abcd" 'face 'my-sym) nil 'my-sym)
                    :type 'arith-error))
    ;; Custom `standard-display-table' mapping ?b to "BBB" -> "ab" has width 4, not 2!
    (let ((dt (make-display-table)))
      (aset dt ?b [?B ?B ?B])
      (let ((standard-display-table dt))
        (should (= 4 (org-string-width "ab" nil 'org-table)))))
    ;; Non-nil `default-text-properties' hiding all text.
    (let ((default-text-properties '(invisible t)))
      (should (= 0 (org-string-width "abcd" t 'org-table t))))
    ;; Anonymous face plist.
    (should (= 4 (org-string-width "abcd" nil '(:weight bold))))
    ;; Recovery when internal scratch buffer is killed externally.
    (when-let* ((b (get-buffer " *Org string width*")))
      (kill-buffer b))
    (should (= 6 (org-string-width "日本語" nil 'org-table)))
    (should (= 4 (org-string-width "abcd" nil 'org-table)))))

;;; 2. org-table-align parity

(ert-deftest perf3-org-table-align-plain-cookies-numbers-and-hlines ()
  "Verify `org-table-align' on plain, ragged, cookies, special numbers, hlines."
  ;; Hline-only table.
  (with-temp-buffer
    (org-mode)
    (insert "|---+---|\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal (buffer-substring-no-properties (point-min) (point-max))
                   "|---+---|\n"))
    (should (equal org-table-last-column-widths '(1 1)))
    (should (equal org-table-last-alignment '("l" "l"))))
  ;; Indented table with special numeric tokens (nan, inf, uinf, hex, base).
  (with-temp-buffer
    (org-mode)
    (insert "  | name | num | fixed |\n"
            "  |-\n"
            "  | alpha | 0xff | <c> |\n"
            "  | beta | 16#ff | x |\n"
            "  | gamma | nan | yyy |\n"
            "  | delta | uinf |\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal org-table-last-alignment '("l" "r" "c")))
    (should (equal org-table-last-column-widths '(5 5 5)))
    (let ((aligned (buffer-substring-no-properties (point-min) (point-max))))
      (should (equal aligned
                     (concat "  | name  |   num | fixed |\n"
                             "  |-------+-------+-------|\n"
                             "  | alpha |  0xff |  <c>  |\n"
                             "  | beta  | 16#ff |   x   |\n"
                             "  | gamma |   nan |  yyy  |\n"
                             "  | delta |  uinf |       |\n")))
      ;; Re-aligning must be idempotent.
      (org-table-align)
      (should (equal (buffer-substring-no-properties (point-min) (point-max))
                     aligned))))
  ;; Custom `org-table-number-regexp' must be respected.
  (with-temp-buffer
    (org-mode)
    (let ((org-table-number-regexp "^z[0-9]+$"))
      (insert "| h |\n| z1 |\n| z22 |\n")
      (goto-char (point-min))
      (org-table-align)
      (should (equal org-table-last-alignment '("r")))
      (should (equal (buffer-substring-no-properties (point-min) (point-max))
                     "|   h |\n|  z1 |\n| z22 |\n")))))

(ert-deftest perf3-org-table-align-links-emphasis-entities-and-toggles ()
  "Verify `org-table-align' with links, emphasis markers, entities, and toggles."
  (with-temp-buffer
    (org-mode)
    (insert "| Link | Emph | CJK |\n"
            "|-\n"
            "| [[https://example.com/long-url][ab]] | *hi* | 日本 |\n"
            "| plain | text | ok |\n")
    (let ((org-hide-emphasis-markers t)
          (org-link-descriptive t))
      (goto-char (point-min))
      (org-table-align)
      ;; Link displays as "ab" (width 2), max in col 1 is "plain" (width 5).
      ;; *hi* displays as "hi" (width 2), max in col 2 is "Emph"/"text" (width 4).
      ;; 日本 displays as width 4, max in col 3 is 4.
      (should (equal org-table-last-column-widths '(5 4 4)))
      (let ((first-pass (buffer-substring-no-properties (point-min) (point-max))))
        (should (equal first-pass
                       (concat "| Link  | Emph | CJK  |\n"
                               "|-------+------+------|\n"
                               "| [[https://example.com/long-url][ab]]    | *hi*   | 日本 |\n"
                               "| plain | text | ok   |\n")))
        ;; Second pass with same settings must produce identical output.
        (org-table-align)
        (should (equal (buffer-substring-no-properties (point-min) (point-max))
                       first-pass))))
    ;; Toggling `org-hide-emphasis-markers' to nil must invalidate cache!
    (let ((org-hide-emphasis-markers nil)
          (org-link-descriptive t))
      (goto-char (point-min))
      (org-table-align)
      ;; Now *hi* has width 4 (same as Emph/text), wait check longer emphasis:
      (should (equal org-table-last-column-widths '(5 4 4))))
    ;; Toggling `org-hide-emphasis-markers' on wider emphasis changes column width!
    (with-temp-buffer
      (org-mode)
      (insert "| Col |\n| *abcd* |\n")
      (let ((org-hide-emphasis-markers t))
        (goto-char (point-min))
        (org-table-align)
        (should (equal org-table-last-column-widths '(4))))
      (let ((org-hide-emphasis-markers nil))
        (goto-char (point-min))
        (org-table-align)
        (should (equal org-table-last-column-widths '(6)))))
    ;; Breaking a link's syntax (removing `]]') must re-fontify and clear stale invisible.
    (goto-char (point-min))
    (search-forward "]]")
    (replace-match "")
    (goto-char (point-min))
    (org-table-align)
    (should (> (car org-table-last-column-widths) 20))))

(ert-deftest perf3-org-table-align-custom-font-lock-hook-and-narrowing ()
  "Verify custom `org-font-lock-hook', narrowing, and indirect buffers."
  ;; Custom `org-font-lock-hook' adding invisible property on plain ASCII.
  (with-temp-buffer
    (org-mode)
    (let ((org-font-lock-hook
           (list (lambda (limit)
                   (when (re-search-forward "HIDE" limit t)
                     (put-text-property (match-beginning 0) (match-end 0)
                                        'invisible t)
                     t)))))
      (insert "| col |\n| HIDEok |\n| ab |\n")
      (goto-char (point-min))
      (org-table-align)
      ;; "HIDEok" has visible width 2, so col width is 3 ("col").
      (should (equal org-table-last-column-widths '(3)))))
  ;; Narrowing + indirect buffer.
  (let ((base (generate-new-buffer " *perf3-table-base*"))
        ind)
    (unwind-protect
        (progn
          (with-current-buffer base
            (org-mode)
            (insert "* Heading\n\n| a | bbb |\n| ccc | d |\n\n* Tail\n")
            (setq ind (make-indirect-buffer base " *perf3-table-ind*" t)))
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "| a")
            (let ((b (line-beginning-position)))
              (search-forward "| d |")
              (narrow-to-region b (line-end-position))
              (goto-char (point-min))
              (org-table-align)
              (should (equal (buffer-substring-no-properties (point-min) (point-max))
                             "| a   | bbb |\n| ccc | d   |\n")))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

;;; 3. Shrunk columns parity

(ert-deftest perf3-org-table-shrink-expand-and-align-while-shrunk ()
  "Verify `org-table-shrink', `org-table-expand', and aligning shrunk tables."
  (with-temp-buffer
    (org-mode)
    (insert "| ID | <5> | <r4> | <c4> |\n"
            "|-\n"
            "| 1 | abcdefghij | xy | z |\n"
            "| 2 | 12345 | 123456 | |\n"
            "| 3 | 日本語テスト | ok | abcd |\n")
    (goto-char (point-min))
    (org-table-align)
    (org-table-shrink)
    (should (equal (org-table--list-shrunk-columns) '(2 3 4)))
    ;; Inspect shrunk overlay on "abcdefghij" (width 5 -> visible "abcde").
    (goto-char (point-min))
    (search-forward "abcdefghij")
    (let* ((cell-start (match-beginning 0))
           (cell-end (match-end 0))
           (ovs (cl-remove-if-not
                 (lambda (o) (eq (overlay-get o 'org-overlay-type) 'table-column-hide))
                 (overlays-in (1- cell-start) (1+ cell-end)))))
      (should (= (length ovs) 2))
      (let ((post (car (cl-remove-if (lambda (o) (= (overlay-start o) (1- cell-start))) ovs))))
        (should (= (overlay-start post) (+ cell-start 5)))))
    ;; Aligning while shrunk must preserve shrunk state and text.
    (goto-char (point-min))
    (org-table-align)
    (should (equal (org-table--list-shrunk-columns) '(2 3 4)))
    ;; Expanding removes all shrinking overlays.
    (org-table-expand)
    (should (null (org-table--list-shrunk-columns)))
    ;; `org-table--shrink-columns' with nil is a clean no-op.
    (org-table--shrink-columns nil (org-table-begin) (org-table-end))
    (should (null (org-table--list-shrunk-columns)))))

;;; 4. org-table-recalculate & org-table-sort-lines parity

(ert-deftest perf3-org-table-recalculate-and-sort-parity ()
  "Verify `org-table-recalculate' (column & range) and `org-table-sort-lines'."
  ;; Column formulas + duplicate range target error.
  (with-temp-buffer
    (org-mode)
    (insert "| A | B | Sum |\n"
            "|-\n"
            "| 10 | 20 | |\n"
            "| 30 | 40 | |\n"
            "| 5 | 7 | |\n"
            "#+TBLFM: $3='(+ $1 $2);N\n")
    (goto-char (point-min))
    (org-table-recalculate 'all)
    (should (equal (buffer-substring-no-properties (point-min) (point-max))
                   (concat "|  A |  B | Sum |\n"
                           "|----+----+-----|\n"
                           "| 10 | 20 |  30 |\n"
                           "| 30 | 40 |  70 |\n"
                           "|  5 |  7 |  12 |\n"
                           "#+TBLFM: $3='(+ $1 $2);N\n")))
    ;; Sort numerically on column 1.
    (goto-char (point-min))
    (forward-line 2)
    (org-table-goto-column 1)
    (org-table-sort-lines nil ?n)
    (should (equal (buffer-substring-no-properties (point-min) (point-max))
                   (concat "|  A |  B | Sum |\n"
                           "|----+----+-----|\n"
                           "|  5 |  7 |  12 |\n"
                           "| 10 | 20 |  30 |\n"
                           "| 30 | 40 |  70 |\n"
                           "#+TBLFM: $3='(+ $1 $2);N\n"))))
  ;; Duplicate field/range formula must signal `user-error'.
  (with-temp-buffer
    (org-mode)
    (insert "| A | B |\n|-\n| 1 | |\n| 2 | |\n"
            "#+TBLFM: @2$2..@3$2='(+ $1 1);N::@2$2='(+ $1 2);N\n")
    (goto-char (point-min))
    (should-error (org-table-recalculate 'all) :type 'user-error)))

(ert-deftest perf3-org-table-align-macros-custom-keywords-and-separators ()
  "Verify `org-hide-macro-markers', `font-lock-add-keywords', custom separators."
  ;; `org-hide-macro-markers' hides {{{ and }}}.
  (with-temp-buffer
    (org-mode)
    (insert "| Col |\n| {{{ab}}} |\n")
    (let ((org-hide-macro-markers t))
      (goto-char (point-min))
      (org-table-align)
      (should (equal org-table-last-column-widths '(3))))
    (let ((org-hide-macro-markers nil))
      (goto-char (point-min))
      (org-table-align)
      (should (equal org-table-last-column-widths '(8)))))
  ;; `font-lock-add-keywords' adding `display' property must not be elided.
  (with-temp-buffer
    (org-mode)
    (font-lock-set-defaults)
    (font-lock-add-keywords nil '(("WIDE" 0 '(face nil display "12345678"))))
    (insert "| Col |\n| WIDE |\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal org-table-last-column-widths '(8))))
  ;; Custom separator spaces.
  (with-temp-buffer
    (org-mode)
    (let ((org-table--separator-space-pre "  ")
          (org-table--separator-space-post ""))
      (insert "| a | bb |\n| ccc | d |\n")
      (goto-char (point-min))
      (org-table-align)
      (should (equal (buffer-substring-no-properties (point-min) (point-max))
                     "|  a  |  bb|\n|  ccc|  d |\n")))))

(ert-deftest perf3-org-table-shrink-links-and-tight-fields ()
  "Verify `org-table-shrink' on links, lead=0 fields, and short/exact fields."
  (with-temp-buffer
    (org-mode)
    (insert "| <4> |\n|-\n| [[https://example.com][abcdefgh]] |\n| abcd |\n| xy |\n| |\n")
    (goto-char (point-min))
    (org-table-align)
    (org-table-shrink)
    (should (equal (org-table--list-shrunk-columns) '(1)))
    ;; Link row: visible text "abcdefgh" cut at 4 chars -> post overlay starts after "abcd".
    (goto-char (point-min))
    (search-forward "][abcd")
    (let* ((cut-pos (point))
           (ovs (cl-remove-if-not
                 (lambda (o) (eq (overlay-get o 'org-overlay-type) 'table-column-hide))
                 (overlays-in (line-beginning-position) (line-end-position)))))
      (should (cl-some (lambda (o) (= (overlay-start o) cut-pos)) ovs)))
    ;; Tight lead=0 field directly via `org-table--shrink-field'.
    (org-table-expand)
    (goto-char (point-min))
    (erase-buffer)
    (insert "|abcdef|\n")
    (let ((ovs (org-table--shrink-field 3 "l" 2 8 "abcdef")))
      (should (= (length ovs) 1))
      (should (= (overlay-start (car ovs)) 6))
      (should (= (overlay-end (car ovs)) 8)))))

(ert-deftest perf3-org-table-align-uppercase-cookies-and-mode-keywords ()
  "Verify GNU parity on uppercase cookies <L>/<R>/<C> and per-mode keywords."
  ;; Uppercase <L>, <R>, <C> must all left-align (matching GNU `org-table--align-field').
  (with-temp-buffer
    (org-mode)
    (insert "| <L> | <R> | <C> |\n| a | b | c |\n| 12345 | 12345 | 12345 |\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal org-table-last-alignment '("L" "R" "C")))
    (should (equal (buffer-substring-no-properties (point-min) (point-max))
                   (concat "| <L>   | <R>   | <C>   |\n"
                           "| a     | b     | c     |\n"
                           "| 12345 | 12345 | 12345 |\n"))))
  ;; Per-mode `(font-lock-add-keywords 'org-mode ...)' before `font-lock-set-defaults'.
  (let ((kw '(("WIDE" 0 '(face nil display "12345678")))))
    (font-lock-add-keywords 'org-mode kw)
    (unwind-protect
        (with-temp-buffer
          (org-mode)
          (insert "| Col |\n| WIDE |\n")
          (goto-char (point-min))
          (org-table-align)
          (should (equal org-table-last-column-widths '(8)))
          (should (equal (buffer-substring-no-properties (point-min) (point-max))
                         "| Col      |\n| WIDE |\n")))
      (font-lock-remove-keywords 'org-mode kw)))
  ;; Cache invalidation when `org-font-lock-hook' changes on an unmodified table,
  ;; and interactive `char-property-alias-alist' = ((face font-lock-face)).
  (with-temp-buffer
    (org-mode)
    (setq-local char-property-alias-alist '((face font-lock-face)))
    (insert "| Col |\n| HIDEok |\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal org-table-last-column-widths '(6)))
    (let ((org-font-lock-hook
           (list (lambda (limit)
                   (when (re-search-forward "HIDE" limit t)
                     (put-text-property (match-beginning 0) (match-end 0)
                                        'invisible t)
                     t)))))
      (goto-char (point-min))
      (org-table-align)
      (should (equal org-table-last-column-widths '(3))))))

(ert-deftest perf3-org-table-align-jit-lock-registered-fontifier ()
  "Verify extra `jit-lock-register' fontifiers run in interactive Org buffers."
  (let ((buf (generate-new-buffer "p3-jit.org")))
    (unwind-protect
        (with-current-buffer buf
          (let ((noninteractive nil))
            (org-mode)
            (font-lock-mode 1)
            (jit-lock-register
             (lambda (beg end)
               (save-excursion
                 (goto-char beg)
                 (while (search-forward "WIDE" end t)
                   (put-text-property (match-beginning 0) (match-end 0)
                                      'display "12345678")))))
            (insert "| Col |\n| WIDE |\n")
            (goto-char (point-min))
            (org-table-align)
            (should (equal org-table-last-column-widths '(8)))
            (should (equal (buffer-substring-no-properties (point-min) (point-max))
                           "| Col      |\n| WIDE |\n"))))
      (when (buffer-live-p buf)
        (kill-buffer buf)))))

(ert-deftest perf3-org-table-align-custom-font-lock-ensure-not-cached ()
  "Custom `font-lock-ensure-function' is never suppressed by table font-lock cache."
  (with-temp-buffer
    (insert "| WIDE |\n")
    (org-mode)
    (let* ((wide nil)
           (font-lock-ensure-function
            (lambda (_beg _end)
              (when wide
                (put-text-property 3 7 'display "12345678")))))
      (goto-char (point-min))
      (org-table-align)
      (should (equal org-table-last-column-widths '(4)))
      (setq wide t)
      (org-table-align)
      (should (equal org-table-last-column-widths '(8))))))

(ert-deftest perf3-org-table-align-preconfigured-global-font-lock-ensure ()
  "Global `setq-default' `font-lock-ensure-function' is never mistaken for stock default."
  (let ((saved (default-value 'font-lock-ensure-function))
        (wide nil))
    (unwind-protect
        (cl-letf (((symbol-function 'perf3-test--global-ensure)
                   (lambda (_beg _end)
                     (when wide
                       (put-text-property 3 7 'display "12345678")))))
          (setq-default font-lock-ensure-function 'perf3-test--global-ensure)
          (with-temp-buffer
            (insert "| WIDE |\n")
            (org-mode)
            (goto-char (point-min))
            (org-table-align)
            (should (equal org-table-last-column-widths '(4)))
            (setq wide t)
            (org-table-align)
            (should (equal org-table-last-column-widths '(8)))))
      (setq-default font-lock-ensure-function saved))))

(provide 'perf3-org-table-tests)

;;; perf3-org-table-tests.el ends here
