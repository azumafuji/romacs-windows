;;; org-display-headings-tests.el --- Org heading display  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-display)
(require 'org-display-headings)

(defvar org-presentation)
(defvar org-display--active)
(defvar org-display-table)
(defvar org-romacs-native-engine)
(defvar romacs-spell-exclude-faces)
(defvar romacs-org-motion--beacon-timer)

(defmacro org-display-headings-tests--with (text &rest body)
  "Run BODY in a presented Org buffer holding TEXT."
  (declare (indent 1))
  `(with-temp-buffer
     (save-window-excursion
       (switch-to-buffer (current-buffer))
       (insert ,text)
       (let ((org-presentation t)) (org-mode))
       (should org-display--active)
       (goto-char (point-min))
       ,@body)))

(defun org-display-headings-tests--present (on)
  "Turn presentation ON or off in the current buffer as the option does."
  (let ((org-presentation on)) (org-display-refresh))
  (should (eq (and org-display--active t) on)))

(defun org-display-headings-tests--badges ()
  "Folded line-count pills shown in the current buffer, in order."
  (let (out)
    (dolist (ov (overlays-in (point-min) (point-max)))
      (let ((disp (overlay-get ov 'display)))
        (when (and (stringp disp) (string-match "+\\([0-9]+\\) lines" disp))
          (push (cons (overlay-start ov) (string-to-number (match-string 1 disp))) out))))
    (mapcar #'cdr (sort out (lambda (a b) (< (car a) (car b)))))))

(defun org-display-headings-tests--chrome-p ()
  "Non-nil when the current buffer has heading overlays."
  (cl-some (lambda (ov) (overlay-get ov 'romacs-org-chrome))
           (overlays-in (point-min) (point-max))))

(defconst org-display-headings-tests--outline
  (concat "* Ωmega first\nprose αβγ\n** Child :tag:\n*bold* at line start\n* \n"
          "#+begin_src emacs-lisp\n(list 1)\n#+end_src\n*** Deep\nend\n* Last\n"))

(ert-deftest org-display-headings-native-and-regexp-agree ()
  "The native index and the regexp scan list the same headings."
  (org-display-headings-tests--with org-display-headings-tests--outline
    (let ((org-romacs-native-engine t))
      (should (listp (romacs-org-chrome--native-headings (point-min) (point-max))))
      (should (equal (romacs-org-chrome--native-headings (point-min) (point-max))
                     (romacs-org-chrome--scan-headings (point-min) (point-max))))
      (goto-char (point-max))
      (insert "** Added\ntext\n")
      (goto-char (point-min))
      (insert "λ\n")
      (should (equal (romacs-org-chrome--native-headings (point-min) (point-max))
                     (romacs-org-chrome--scan-headings (point-min) (point-max))))
      (search-forward "** Child")
      (narrow-to-region (line-beginning-position) (point-max))
      (should (equal (romacs-org-chrome--native-headings (point-min) (point-max))
                     (romacs-org-chrome--scan-headings (point-min) (point-max)))))
    (let ((org-romacs-native-engine nil))
      (should (eq (romacs-org-chrome--native-headings (point-min) (point-max)) 'fallback)))))

(ert-deftest org-display-headings-fold-counts-on-both-paths ()
  "Folded headings show their hidden line counts, natively or not."
  (dolist (native '(t nil))
    (org-display-headings-tests--with "* One\na\nb\n** Two\nc\n* Three\nd\n"
      (let ((org-romacs-native-engine native))
        (org-cycle-overview)
        (romacs-org-chrome-refresh-headings)
        ;; The hidden child keeps its own count for when it is shown.
        (should (equal (org-display-headings-tests--badges) '(4 1 1)))
        (org-display-headings-tests--present nil)
        (should-not (org-display-headings-tests--badges))))))

(ert-deftest org-display-headings-setup-twice-then-teardown-restores ()
  "Repeated setup leaks nothing that teardown leaves behind."
  (let ((romacs-spell-exclude-faces '(keep)))
    (cl-letf (((symbol-function 'display-graphic-p) #'always))
      (org-display-headings-tests--with "#+title: T\n* One\ntext\n"
        (org-display-headings--setup)
        (should (equal (display-table-slot buffer-display-table 4) []))
        (should (memq 'org-tag romacs-spell-exclude-faces))
        (should (org-display-headings-tests--chrome-p))
        (org-display-headings-tests--present nil)
        (org-display-headings--teardown)
        (should-not buffer-display-table)
        (should-not (local-variable-p 'romacs-spell-exclude-faces))
        (should (equal romacs-spell-exclude-faces '(keep)))
        (should-not (assq 'org-document-info-keyword face-remapping-alist))
        (should-not (memq #'romacs-org-chrome--post-command post-command-hook))
        (should-not (memq #'romacs-org-chrome--schedule-refresh after-change-functions))
        (should-not (org-display-headings-tests--chrome-p))))))

(ert-deftest org-display-headings-hides-ellipsis-in-a-private-table ()
  "The display table Org shares among buffers keeps its ellipsis."
  (let ((org-ellipsis "…") (org-display-table nil))
    (cl-letf (((symbol-function 'display-graphic-p) #'always))
      (org-display-headings-tests--with "* One\ntext\n"
        (should org-display-table)
        (should (equal (display-table-slot buffer-display-table 4) []))
        (should-not (equal (display-table-slot org-display-table 4) []))
        (org-display-headings-tests--present nil)
        (should (eq buffer-display-table org-display-table))))))

(defun org-display-headings-tests--styled-p (buffer)
  "Whether BUFFER keeps the keyword remap and the tag spell exclusion."
  (with-current-buffer buffer
    (list (and (assq 'org-document-info-keyword face-remapping-alist) t)
          (and (memq 'org-tag romacs-spell-exclude-faces) t))))

(ert-deftest org-display-headings-clone-teardown-keeps-base ()
  "Presentation set up and torn down in an indirect clone leaves the base alone."
  (let ((romacs-spell-exclude-faces nil))
    (org-display-headings-tests--with "* One\ntext\n* Two\nmore\n"
      (let* ((base (current-buffer))
             (timer (run-at-time 1000 nil #'ignore))
             (clone (progn (setq romacs-org-motion--beacon-timer timer)
                           (clone-indirect-buffer nil nil))))
        (unwind-protect
            (progn
              (with-current-buffer clone
                (run-hook-with-args 'org-cycle-hook 'all)
                (org-display-headings-tests--present nil)
                (org-display-headings-tests--present t)
                (org-display-headings-tests--present nil))
              (should (memq timer timer-list))
              (should (eq (buffer-local-value 'romacs-org-motion--beacon-timer base) timer))
              (should (eq (buffer-local-value 'romacs-org-chrome--installed base) base))
              (should (marker-buffer (buffer-local-value 'romacs-org-chrome--active-l1 base)))
              (should (org-display-headings-tests--chrome-p))
              (should (memq #'romacs-org-chrome--post-command post-command-hook))
              (should (equal (org-display-headings-tests--styled-p base) '(t t)))
              (should (equal (org-display-headings-tests--styled-p clone) '(nil nil))))
          (setq romacs-org-motion--beacon-timer nil)
          (cancel-timer timer)
          (kill-buffer clone))))))

(defconst org-display-headings-tests--prose
  (concat "a -> b\n- [X] done item\n=c -> d=\n| e -> f |\n"
          "#+begin_src emacs-lisp\n(g -> h)\n#+end_src\nsome *bold* word\n"))

(defun org-display-headings-tests--arrow-p (text)
  "Non-nil when TEXT's arrow shows as a glyph."
  (save-excursion
    (goto-char (point-min))
    (search-forward text)
    (stringp (get-text-property (- (point) 2) 'display))))

(defun org-display-headings-tests--face-count (pos face)
  "How many times FACE appears at POS."
  (cl-count face (ensure-list (get-text-property pos 'face))))

(ert-deftest org-display-headings-fontify-polishes-once-on-both-paths ()
  "Polish touches prose only, once, without edits or undo entries."
  (dolist (native '(t nil))
    (org-display-headings-tests--with org-display-headings-tests--prose
      (let ((org-romacs-native-engine native))
        (font-lock-ensure)
        (buffer-enable-undo)
        (set-buffer-modified-p nil)
        (let ((undo buffer-undo-list))
          (org-display-headings--fontify (point-min) (point-max))
          (org-display-headings--fontify (point-min) (point-max))
          (should (org-display-headings-tests--arrow-p "a ->"))
          (should-not (org-display-headings-tests--arrow-p "c ->"))
          (should-not (org-display-headings-tests--arrow-p "e ->"))
          (should-not (org-display-headings-tests--arrow-p "g ->"))
          (goto-char (point-min))
          (search-forward "done")
          (should (= 1 (org-display-headings-tests--face-count
                        (match-beginning 0) 'romacs-org-chrome-done-item)))
          (search-forward "*bold")
          (should (= 1 (org-display-headings-tests--face-count
                        (- (point) 5) 'romacs-org-chrome-emphasis-marker)))
          (org-display-headings--clear (point-min) (point-max))
          (should-not (org-display-headings-tests--arrow-p "a ->"))
          (should-not (buffer-modified-p))
          (should (eq buffer-undo-list undo)))))))

(ert-deftest org-display-headings-fontify-dims-markers-across-a-split ()
  "A region starting on a span's closing marker still dims it."
  (org-display-headings-tests--with "some *bold* word\n"
    (let ((romacs-org-chrome-study-polish nil)) (font-lock-ensure))
    (let ((close (1- (search-forward "* "))))
      (should (get-text-property (1- close) 'org-emphasis))
      (should (= 0 (org-display-headings-tests--face-count
                    (1- close) 'romacs-org-chrome-emphasis-marker)))
      (org-display-headings--fontify (point-min) (1- close))
      (org-display-headings--fontify (1- close) (point-max))
      (should (= 1 (org-display-headings-tests--face-count
                    (1- close) 'romacs-org-chrome-emphasis-marker)))
      (should (= 1 (org-display-headings-tests--face-count
                    (- close 6) 'romacs-org-chrome-emphasis-marker)))
      (should (= 0 (org-display-headings-tests--face-count
                    (- close 3) 'romacs-org-chrome-emphasis-marker))))))

(ert-deftest org-display-headings-fontify-needs-presentation ()
  "Without presentation the polish leaves text alone."
  (with-temp-buffer
    (insert org-display-headings-tests--prose)
    (let ((org-presentation nil)) (org-mode))
    (should-not org-display--active)
    (font-lock-ensure)
    (org-display-headings--fontify (point-min) (point-max))
    (should-not (org-display-headings-tests--arrow-p "a ->"))))

(ert-deftest org-display-headings-cycle-report-follows-presentation ()
  "Cycling a presented heading leaves its state to the fold count."
  (org-display-headings-tests--with "* One\ntext\n"
    (let (said)
      (cl-letf (((symbol-function 'org-unlogged-message)
                 (lambda (&rest args) (push args said))))
        (org-cycle--report "FOLDED")
        (should-not said)
        (org-display-headings-tests--present nil)
        (org-cycle--report "FOLDED")
        (should said)))))

(provide 'org-display-headings-tests)
;;; org-display-headings-tests.el ends here
