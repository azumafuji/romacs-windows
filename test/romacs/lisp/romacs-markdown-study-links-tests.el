;;; romacs-markdown-study-links-tests.el --- Study link schemes and #page=N anchors -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-markdown-links)
(require 'documents)
(require 'org-id)
(require 'gnosis-nodes)
(require 'gnosis-lecture)
(require 'gnosis-library-cite)
(require 'gnosis-model-explore)

(ert-deftest romacs-markdown-study-links-page-fragment-uses-documents-open-link ()
  "`file.pdf#page=N' and `file:///...#page=N' open via `documents-open-link' at page N."
  (let* ((dir (make-temp-file "romacs-md-doc-" t))
         (pdf (expand-file-name "atlas.pdf" dir))
         opened browsed)
    (unwind-protect
        (progn
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (cl-letf (((symbol-function 'documents-open-link)
                     (lambda (path &rest _) (push path opened)))
                    ((symbol-function 'browse-url)
                     (lambda (url &rest _) (push url browsed))))
            (romacs-markdown-open-link "atlas.pdf#page=13" dir)
            (romacs-markdown-open-link (format "file://%s%s#page=42" (if (eq system-type 'windows-nt) "/" "") pdf) dir)
            (should-not browsed)
            (should (equal (nreverse opened)
                           (list (format "%s::13" pdf) (format "%s::42" pdf))))))
      (delete-directory dir t))))

(ert-deftest romacs-markdown-study-links-scheme-handlers ()
  "`id:', `gnosis-lecture:', `gnosis-model:', and custom handlers dispatch without `browse-url'."
  (let (calls browsed)
    (cl-letf (((symbol-function 'browse-url)
               (lambda (url &rest _) (push url browsed)))
              ((symbol-function 'gnosis-nodes-select)
               (lambda (_val table _restr &rest _) (and (eq table 'nodes) '("heme.org"))))
              ((symbol-function 'gnosis-nodes-goto-id)
               (lambda (id) (push (list 'id id) calls)))
              ((symbol-function 'gnosis-library-cite-open)
               (lambda (rest &rest _) (push (list 'cite rest) calls)))
              ((symbol-function 'gnosis-lecture-open)
               (lambda (rest &rest _) (push (list 'lecture rest) calls)))
              ((symbol-function 'gnosis-model-explore-open)
               (lambda (resource &rest plist) (push (list 'model resource plist) calls))))
      (romacs-markdown-open-link "id:node-heme-1")
      (romacs-markdown-open-link "gnosis-cite:book::15")
      (romacs-markdown-open-link "gnosis-lecture:13:%2Ftmp%2Fslides.pdf")
      (romacs-markdown-open-link "gnosis-model:abc123/scene.json#left-ventricle")
      (should-not browsed)
      (should (equal (nreverse calls)
                     '((id "node-heme-1")
                       (cite "book::15")
                       (lecture "13:%2Ftmp%2Fslides.pdf")
                       (model "abc123/scene.json" (:highlight ("left-ventricle"))))))))
  ;; Custom scheme registered via `romacs-markdown-register-link-handler'.
  (let ((romacs-markdown-link-handlers (copy-alist romacs-markdown-link-handlers))
        seen)
    (romacs-markdown-register-link-handler "study-custom" (lambda (rest other) (setq seen (list rest other))))
    (romacs-markdown-open-link "study-custom:payload" nil t)
    (should (equal seen '("payload" t)))))

(ert-deftest romacs-markdown-study-links-id-falls-back-to-org-id ()
  "`id:' links fall back to `org-id-open' when not indexed in Gnosis."
  (let (opened)
    (cl-letf (((symbol-function 'gnosis-nodes-select) (lambda (&rest _) nil))
              ((symbol-function 'org-id-open) (lambda (id _) (setq opened id))))
      (romacs-markdown-open-link "id:plain-org-id")
      (should (equal opened "plain-org-id")))))

(ert-deftest romacs-markdown-study-links-other-window-preserves-chat-window ()
  "Opening `file.pdf#page=N' with OTHER-WINDOW in a 2-window layout keeps chat in window 1."
  (require 'org)
  (let* ((dir (make-temp-file "romacs-md-2win-" t))
         (pdf (expand-file-name "atlas.pdf" dir))
         (chat-buf (generate-new-buffer " *test-chat*"))
         (other-buf (generate-new-buffer " *test-other*"))
         (org-link-frame-setup '((file . find-file-other-window)))
         (org-file-apps '((t . emacs)))
         (auto-mode-alist '(("\\.pdf\\'" . documents-mode)))
         jumped)
    (unwind-protect
        (progn
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (cl-letf (((symbol-function 'documents-mode)
                     (lambda () (setq major-mode 'documents-mode)))
                    ((symbol-function 'documents-goto-page)
                     (lambda (p &optional _y) (setq jumped p))))
            (save-window-excursion
              (delete-other-windows)
              (let* ((win1 (selected-window))
                     (win2 (split-window-right)))
                (set-window-buffer win1 chat-buf)
                (set-window-buffer win2 other-buf)
                (select-window win1)
                (romacs-markdown-open-link (format "%s#page=13" pdf) dir t)
                (should (eq (window-buffer win1) chat-buf))
                (should (equal (file-truename (buffer-file-name (window-buffer win2)))
                               (file-truename pdf)))
                (should (= jumped 13))
                (kill-buffer (window-buffer win2))))))
      (when (buffer-live-p chat-buf) (kill-buffer chat-buf))
      (when (buffer-live-p other-buf) (kill-buffer other-buf))
      (delete-directory dir t))))

(provide 'romacs-markdown-study-links-tests)
;;; romacs-markdown-study-links-tests.el ends here
