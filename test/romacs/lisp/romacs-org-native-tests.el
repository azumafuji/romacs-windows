;;; romacs-org-native-tests.el --- Org on Romacs's own modes and viewers -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Org's source blocks edit and fontify in the tree-sitter modes of the
;; grammars Romacs ships (lisp/org/org-src.el); its file links open
;; documents and web pages in Romacs's viewers (lisp/org/org-romacs.el),
;; which `romacs-defaults-mode' (lisp/session/romacs-defaults.el) sets up
;; with its other Org defaults, without loading Org.
(require 'ert)
(require 'cl-lib)
(require 'romacs-defaults)
(require 'org-romacs)

(defvar org-file-apps)
(defvar org-link-frame-setup)
(defvar org-return-follows-link)
(defvar org-support-shift-select)
(defvar org-M-RET-may-split-line)
(defvar org-imenu-depth)
(defvar org-src-preserve-indentation)
(defvar org-src-window-setup)

(defconst romacs-org-native-tests--org-options
  '(org-file-apps org-return-follows-link org-support-shift-select
    org-M-RET-may-split-line org-imenu-depth org-src-preserve-indentation)
  "The Org options `romacs-defaults-mode' sets, besides `org-startup-truncated'.")

(defun romacs-org-native-tests--values ()
  "The current values of `romacs-org-native-tests--org-options'."
  (mapcar #'default-value romacs-org-native-tests--org-options))

(defmacro romacs-org-native-tests--on (&rest body)
  "Run BODY with `romacs-defaults-mode' on, then as it was."
  (declare (indent 0))
  `(let ((was romacs-defaults-mode))
     (mapc #'custom-reevaluate-setting romacs-defaults--session-options)
     (unwind-protect
         (progn (romacs-defaults-mode 1) ,@body)
       (unless was (romacs-defaults-mode -1)))))

;; Before any test loads Org: what the switch does to a session that has
;; not loaded it, as (ORG-BEFORE ORG-WHILE-ON VALUES-ON VALUES-OFF).
(defconst romacs-org-native-tests--before-org
  (let ((before (featurep 'org)) during on)
    (romacs-org-native-tests--on
      (setq during (featurep 'org) on (romacs-org-native-tests--values)))
    (list before during on (romacs-org-native-tests--values))))

(defun romacs-org-native-tests--standards ()
  "Each option's (STANDARD-VALUE GNU-STANDARD-VALUE), as the switch keeps them."
  (mapcar (lambda (option) (list (get option 'standard-value) (get option 'romacs-defaults-gnu)))
          romacs-org-native-tests--org-options))

;; Org loading while the switch is on, as in a session, as (VALUES-ON
;; STANDARDS-ON VALUES-OFF STANDARDS-OFF).
(defconst romacs-org-native-tests--org-loads-on
  (let (on standards)
    (romacs-org-native-tests--on
      (require 'org)
      (setq on (romacs-org-native-tests--values) standards (romacs-org-native-tests--standards)))
    (list on standards (romacs-org-native-tests--values) (romacs-org-native-tests--standards))))

(require 'org)
(require 'org-src)
(require 'ol)
(require 'treesit)
;; The session's remapping of regex modes to tree-sitter ones, which
;; --batch leaves out.
(require 'romacs-ts-modes)

(defconst romacs-org-native-tests--romacs-values
  (list org-romacs-file-apps t t '((default . nil)) 4 t)
  "What `romacs-defaults-mode' sets the options to, in their order.")

;;;; Defaults

(ert-deftest romacs-org-native-defaults-leave-org-unloaded ()
  "The switch sets Org's options in a session that has not loaded Org, without loading it."
  (pcase-let ((`(,before ,during ,on ,off) romacs-org-native-tests--before-org))
    (skip-unless (not before))
    (should-not during)
    (should (equal on romacs-org-native-tests--romacs-values))
    (should (equal off '(((auto-mode . emacs) (directory . emacs) ("\\.mm\\'" . default)
                          ("\\.x?html?\\'" . default) ("\\.pdf\\'" . default))
                         nil nil ((default . t)) 2 nil)))))

(ert-deftest romacs-org-native-org-loading-keeps-the-defaults ()
  "Org loading while the switch is on keeps its values and standard; off gives Org's back."
  (pcase-let ((`(,on ,standards ,off ,standards-off) romacs-org-native-tests--org-loads-on))
    (skip-unless (not (car romacs-org-native-tests--before-org)))
    (should (equal on romacs-org-native-tests--romacs-values))
    (should (equal (mapcar #'car standards)
                   (mapcar (lambda (option) (list (cadr (assq option romacs-defaults-settings))))
                           romacs-org-native-tests--org-options)))
    ;; The GNU standard kept is Org's own `defcustom''s.
    (should (equal (mapcar (lambda (standard) (eval (car (car (cadr standard))) t)) standards)
                   (nth 3 romacs-org-native-tests--before-org)))
    (should (equal off (nth 3 romacs-org-native-tests--before-org)))
    (should (equal (mapcar #'cadr standards-off) (make-list (length standards-off) nil)))))

(ert-deftest romacs-org-native-declared-values-are-org-s ()
  "Each Org option declared before Org loads has the value Org's `defcustom' gives it."
  (should-not romacs-defaults-mode)
  (dolist (entry romacs-defaults--outside-options)
    (when (featurep (car entry))
      (should (equal (list (nth 1 entry) (eval (car (get (nth 1 entry) 'standard-value)) t))
                     (list (nth 1 entry) (nth 2 entry)))))))

(ert-deftest romacs-org-native-defaults-set-and-restore ()
  "With Org loaded, the switch sets the options as standard, and off gives Org's back."
  (let ((gnu (romacs-org-native-tests--values)))
    (romacs-org-native-tests--on
      (should (equal (romacs-org-native-tests--values) romacs-org-native-tests--romacs-values))
      (should (eq (car (get 'org-file-apps 'standard-value)) 'org-romacs-file-apps)))
    (unless romacs-defaults-mode
      (should (equal (romacs-org-native-tests--values) gnu)))))

(ert-deftest romacs-org-native-file-apps-alist-is-the-setting ()
  "`org-romacs-file-apps' is the alist the switch gives `org-file-apps'."
  (should (equal (cadr (assq 'org-file-apps romacs-defaults-settings)) 'org-romacs-file-apps))
  (should (equal (assq 'auto-mode org-romacs-file-apps) '(auto-mode . emacs)))
  (should (equal (assq 'directory org-romacs-file-apps) '(directory . emacs))))

;;;; Source blocks

(defun romacs-org-native-tests--face-at (code text)
  "The faces of TEXT's first character in CODE's Org buffer, fontified."
  (with-temp-buffer
    (insert code)
    (let ((org-src-fontify-natively t))
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward text)
      (ensure-list (get-text-property (match-beginning 0) 'face)))))

(ert-deftest romacs-org-native-src-languages-use-ts-modes ()
  "Each shipped grammar's language edits in its tree-sitter mode, whose grammar loads."
  (pcase-dolist (`(,lang ,mode ,grammar)
                 '(("rust" rust-ts-mode rust) ("python" python-ts-mode python)
                   ("json" json-ts-mode json) ("typescript" typescript-ts-mode typescript)
                   ("ts" typescript-ts-mode typescript) ("tsx" tsx-ts-mode tsx)
                   ("c" c-ts-mode c) ("C" c-ts-mode c) ("cpp" c++-ts-mode cpp)
                   ("C++" c++-ts-mode cpp) ("bash" bash-ts-mode bash) ("sh" bash-ts-mode bash)
                   ("shell" bash-ts-mode bash) ("js" js-ts-mode javascript)
                   ("javascript" js-ts-mode javascript) ("go" go-ts-mode go)
                   ("yaml" yaml-ts-mode yaml) ("yml" yaml-ts-mode yaml)
                   ("css" css-ts-mode css) ("html" mhtml-ts-mode html)
                   ("toml" toml-ts-mode toml) ("java" java-ts-mode java)
                   ("kotlin" kotlin-ts-mode kotlin)))
    (should (equal (list lang (org-src-get-lang-mode lang)) (list lang mode)))
    (should (treesit-ready-p grammar t))
    (with-temp-buffer
      (funcall mode)
      (should (equal (list lang major-mode (and (treesit-parser-list) t)) (list lang mode t))))
    ;; The block fontifies natively without an error.
    (romacs-org-native-tests--face-at (format "#+begin_src %s\nx\n#+end_src\n" lang) "x")))

(ert-deftest romacs-org-native-src-languages-follow-user-remap ()
  "A user's `major-mode-remap-alist' still chooses a block's mode."
  (let ((major-mode-remap-alist '((python-mode . python-mode))))
    (should (eq (org-src-get-lang-mode "python") 'python-mode))))

(ert-deftest romacs-org-native-src-defaults ()
  "Editing a block keeps the frame's other windows."
  (should (eq (eval (car (get 'org-src-window-setup 'standard-value)) t) 'split-window-below)))

(defun romacs-org-native-tests--edit-round-trip (arrange)
  "Edit a block in its own buffer and exit; return what the Org buffer then holds.
ARRANGE is called with `edit' in the Org window before the block is
edited, and with `exit' in the edit buffer before leaving it.  Return
\(TEXT ORG-SHOWN WINDOWS-BEFORE WINDOWS-AFTER)."
  (let ((config (current-window-configuration))
        (org (generate-new-buffer "*romacs-org-native-edit*"))
        (org-src-window-setup 'split-window-below)
        (org-src-preserve-indentation t)
        (org-src-ask-before-returning-to-edit-buffer nil)
        windows)
    (unwind-protect
        (progn
          (switch-to-buffer org)
          (delete-other-windows)
          (insert "#+begin_src python\nx = 1\n#+end_src\n")
          (org-mode)
          (goto-char (point-min))
          (forward-line 1)
          (funcall arrange 'edit)
          (setq windows (count-windows))
          (org-edit-special)
          (goto-char (point-max))
          (insert "y = 2\n")
          (funcall arrange 'exit)
          (org-edit-src-exit)
          (list (with-current-buffer org (buffer-string))
                (eq (window-buffer) org) windows (count-windows)))
      (set-window-configuration config)
      (kill-buffer org))))

(ert-deftest romacs-org-native-src-edit-from-a-short-window ()
  "A window too small to split edits its block in place without deleting it."
  (let (org-win)
    (pcase-let ((`(,text ,shown ,before ,after)
                 (romacs-org-native-tests--edit-round-trip
                  (lambda (step)
                    (when (eq step 'edit)
                      (split-window nil 4)
                      (setq org-win (selected-window))
                      ;; The path under test: this window cannot be split.
                      (should-error (split-window nil nil 'below)))))))
      (should (equal text "#+begin_src python\nx = 1\ny = 2\n#+end_src\n"))
      (should shown)
      (should (window-live-p org-win))
      (should (eq org-win (selected-window)))
      (should (= before after)))))

(ert-deftest romacs-org-native-src-exit-from-a-lone-edit-window ()
  "Leaving an edit buffer the user made the frame's only window writes it back."
  (pcase-let ((`(,text ,shown ,before ,after)
               (romacs-org-native-tests--edit-round-trip
                (lambda (step)
                  (when (eq step 'exit)
                    (delete-other-windows)
                    (should (one-window-p)))))))
    (should (equal text "#+begin_src python\nx = 1\ny = 2\n#+end_src\n"))
    (should shown)
    (should (= before after))))

(ert-deftest romacs-org-native-src-blocks-fontify-natively ()
  "Rust and Python blocks show their language's faces."
  (should (memq 'font-lock-keyword-face
                (romacs-org-native-tests--face-at
                 "#+begin_src rust\nfn main() {}\n#+end_src\n" "fn")))
  (should (memq 'font-lock-keyword-face
                (romacs-org-native-tests--face-at
                 "#+begin_src python\ndef f():\n    return 1\n#+end_src\n" "def"))))

;;;; Links

(ert-deftest romacs-org-native-parse-page ()
  "A link's `::N' or `::pN' search names a page; anything else names none."
  (should (eql (org-romacs-parse-page "book.pdf::42") 42))
  (should (eql (org-romacs-parse-page "book.pdf::p12") 12))
  (should (eql (org-romacs-parse-page "/a b/book.epub::7") 7))
  (should-not (org-romacs-parse-page "book.pdf"))
  (should-not (org-romacs-parse-page "book.pdf::heading"))
  (should-not (org-romacs-parse-page "book.pdf::42 x"))
  (should-not (org-romacs-parse-page nil)))

(defmacro romacs-org-native-tests--viewing (mode &rest body)
  "Run BODY where visiting a file makes a buffer in MODE.
BODY sees `visited', the files visited, and `pages', the pages gone to."
  (declare (indent 1))
  `(let ((visited nil) (pages nil) (buffer (generate-new-buffer " *romacs-org-native*")))
     (unwind-protect
         (let ((org-link-frame-setup
                (list (cons 'file (lambda (file)
                                    (push file visited)
                                    (set-buffer buffer)
                                    (setq major-mode ,mode))))))
           (cl-letf (((symbol-function 'documents-goto-page) (lambda (page) (push page pages))))
             (save-current-buffer ,@body)))
       (kill-buffer buffer))))

(ert-deftest romacs-org-native-open-document ()
  "A document opens in the viewer, at the page its link names."
  (romacs-org-native-tests--viewing 'documents-mode
    (org-romacs-open-document "/tmp/a.pdf" "/tmp/a.pdf::42")
    (org-romacs-open-document "/tmp/a.pdf" "/tmp/a.pdf")
    (org-romacs-open-document "/tmp/a.epub" "/tmp/a.epub::p3")
    (should (equal visited '("/tmp/a.epub" "/tmp/a.pdf" "/tmp/a.pdf")))
    (should (equal pages '(3 42))))
  (romacs-org-native-tests--viewing 'fundamental-mode
    (org-romacs-open-document "/tmp/a.pdf" "/tmp/a.pdf::42")
    (should (equal visited '("/tmp/a.pdf")))
    (should-not pages)))

(ert-deftest romacs-org-native-open-html ()
  "A web page opens in the browser, or is visited where there is none."
  (let (urls)
    (cl-letf (((symbol-function 'romacs-browser-browse-url) (lambda (url &rest _) (push url urls))))
      (org-romacs-open-html "/tmp/a page.html" "/tmp/a page.html"))
    (should (equal urls (list (browse-url-file-url (expand-file-name "/tmp/a page.html"))))))
  (romacs-org-native-tests--viewing 'html-mode
    (cl-letf (((symbol-function 'romacs-browser-browse-url) nil))
      (org-romacs-open-html "/tmp/a.html" "/tmp/a.html"))
    (should (equal visited '("/tmp/a.html")))))

(ert-deftest romacs-org-native-org-open-file-routes ()
  "Org's own `org-open-file' reaches the viewers, a link's search included."
  (let* ((directory (make-temp-file "romacs-org-native" t))
         (pdf (expand-file-name "a.pdf" directory))
         (html (expand-file-name "a.html" directory))
         (org-file-apps org-romacs-file-apps)
         urls)
    (unwind-protect
        (progn
          (write-region "" nil pdf)
          (write-region "" nil html)
          (romacs-org-native-tests--viewing 'documents-mode
            (org-open-file pdf nil 42)
            (org-open-file pdf nil nil "p12")
            (org-open-file pdf)
            (should (equal visited (list pdf pdf pdf)))
            (should (equal pages '(12 42))))
          (cl-letf (((symbol-function 'romacs-browser-browse-url)
                     (lambda (url &rest _) (push url urls))))
            (org-open-file html))
          (should (equal urls (list (browse-url-file-url html)))))
      (delete-directory directory t))))

;;; romacs-org-native-tests.el ends here
