;;; org-display-engine-tests.el --- Org display on both fontifiers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'org)

(defun org-display-engine-tests--sample (native)
  "Return display labels and native call count for a mixed document."
  (let ((org-romacs-native-engine native)
        (org-presentation t)
        (calls 0)
        (fontify (symbol-function 'romacs-org--fontify-region)))
    (with-temp-buffer
      (insert "#+title: Λ\n#+author: A\n* Heading\n#+begin_quote\nWords\n#+end_quote\n\n"
              "#+begin_src emacs-lisp :results raw\n(+ 1 2)\n#+end_src\n\n"
              "#+begin_note\nText\n#+end_note\n\n- [X] Done\n")
      (cl-letf (((symbol-function 'romacs-org--fontify-region)
                 (lambda (&rest args)
                   (cl-incf calls)
                   (apply fontify args))))
        (org-mode)
        (font-lock-ensure)
        (goto-char 1)
        (cons calls
              (mapcar (lambda (needle)
                        (search-forward needle)
                        (get-text-property (match-beginning 0) 'display))
                      '("#+title:" "#+author:" "#+begin_quote" "#+end_quote"
                        "#+begin_src" "#+end_src" "#+begin_note" "#+end_note" "[X]")))))))

(ert-deftest org-display-engine-both-paths-present-the-same-document ()
  (let ((native (org-display-engine-tests--sample t))
        (fallback (org-display-engine-tests--sample nil)))
    (should (> (car native) 0))
    (should (zerop (car fallback)))
    (should (equal (cdr native) '("" "Author " "Quote" " " "emacs-lisp" " " "Note" " " "☑")))
    (should (equal (cdr native) (cdr fallback)))))

(ert-deftest org-display-engine-keeps-custom-keywords ()
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "#+begin_quote\nWords\n#+end_quote\n\nCUSTOM\n")
      (org-mode)
      (font-lock-add-keywords nil '(("CUSTOM" 0 'warning)) 'append)
      (cl-letf (((symbol-function 'romacs-org--fontify-region)
                 (lambda (&rest _) (ert-fail "Unexpected native fontification"))))
        (font-lock-ensure)
        (should (equal (get-text-property 1 'display) "Quote"))
        (goto-char 1)
        (search-forward "CUSTOM")
        (should (eq (get-text-property (1- (point)) 'face) 'warning))))))

(ert-deftest org-display-engine-enables-after-starting-on-lisp-path ()
  (let ((org-romacs-native-engine nil)
        (org-presentation nil))
    (with-temp-buffer
      (insert "- [X] Done\n")
      (org-mode)
      (setq-local org-presentation t)
      (org-display-refresh)
      (font-lock-ensure)
      (should (equal (get-text-property 3 'display) "☑")))))

(ert-deftest org-display-engine-keeps-source-body-properties ()
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "#+begin_src emacs-lisp\n(message \"hi\")\n#+end_src\n"
              "#+begin_example\nexample body\n#+end_example\n"
              "#+begin_export html\nexport body\n#+end_export\n")
      (org-mode)
      (font-lock-set-defaults)
      (should (org-romacs-engine--fontify-eligible-p))
      (dolist (org-src-fontify-natively '(t nil))
        (font-lock-ensure)
        (goto-char 1)
        (dolist (body '("message" "example body" "export body"))
          (search-forward body)
          (should (eq (get-text-property (1- (point)) 'src-block)
                      org-src-fontify-natively)))))))

(ert-deftest org-display-engine-releasing-clone-keeps-base-faces ()
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "* Heading\n| x | y |\n")
      (org-mode)
      (let ((faces (copy-tree face-remapping-alist))
            (clone (clone-indirect-buffer nil nil)))
        (should (assq 'org-table faces))
        (unwind-protect
            (with-current-buffer clone
              (should org-display--active)
              (setq-local org-presentation nil)
              (org-display-refresh))
          (kill-buffer clone))
        (should (equal faces face-remapping-alist))))))

(ert-deftest org-display-engine-releases-source-syntax ()
  (dolist (org-romacs-native-engine '(t nil))
    (let ((org-presentation t))
      (with-temp-buffer
        (insert "#+begin_src emacs-lisp\n(message \"hi\")\n#+end_src\n")
        (org-mode)
        (font-lock-ensure)
        (goto-char 1)
        (forward-line)
        (should (get-text-property (point) 'syntax-table))
        (delete-region 1 (point))
        (save-excursion
          (forward-line)
          (delete-region (point) (point-max)))
        (font-lock-ensure)
        (should-not (get-text-property (point) 'src-block))
        (should-not (get-text-property (point) 'syntax-table))))))

(provide 'org-display-engine-tests)
;;; org-display-engine-tests.el ends here
