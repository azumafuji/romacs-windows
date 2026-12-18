;;; romacs-dired-tests.el --- Workspace Dired rows -*- lexical-binding: t; -*-

(require 'ert)

(defun romacs-dired-tests--workspace (form)
  "Return the result of FORM in a fresh workspace."
  (let* ((host (expand-file-name invocation-name invocation-directory))
         (dired (locate-library "romacs-dired.el" t))
         (lisp (or (locate-dominating-file (file-name-directory dired) "bundled.json")
                   (error "No bundled.json above %s" dired))))
    (with-temp-buffer
      (prin1 form (current-buffer))
      (should (zerop (call-process-region (point-min) (point-max) host
                                          t t nil "--batch" lisp)))
      (goto-char (point-min))
      (read (current-buffer)))))

(ert-deftest romacs-dired-link-and-target-have-distinct-properties ()
  (let ((dir (make-temp-file "romacs-dired-" t)))
    (unwind-protect
        (progn
          (make-directory (expand-file-name "a\nλ" dir))
          (make-symbolic-link "a\nλ" (expand-file-name "b\tlink" dir))
          (make-symbolic-link "absent" (expand-file-name "c" dir))
          (should
           (equal (romacs-dired-tests--workspace
                   `(progn
                      (dired ,dir)
                      (dired-goto-file "b\tlink")
                      (dired-revert)
                      (list (equal (dired-get-filename t) "b\tlink")
                            (get-text-property (point) 'face)
                            (get-text-property (point) 'dired-filename)
                            (progn (search-forward " -> ")
                                   (get-text-property (point) 'face))
                            (get-text-property (point) 'dired-filename)
                            (progn (dired-goto-file "c")
                                   (get-text-property (point) 'face)))))
                  '(t dired-symlink t dired-directory nil dired-broken-symlink))))
      (delete-directory dir t))))

(ert-deftest romacs-dired-literal-tilde-entries ()
  (let ((dir (make-temp-file "romacs-dired-" t)))
    (unwind-protect
        (progn
          (write-region "bare" nil (file-name-concat dir "~") nil 'silent)
          (write-region "login" nil (file-name-concat dir "~root") nil 'silent)
          (make-symbolic-link "~" (file-name-concat dir "link"))
          (should
           (equal (romacs-dired-tests--workspace
                   `(let ((listing (dired-noselect ,dir)) results)
                      (dolist (name '("~" "~root" "link"))
                        (romacs-select-buffer listing)
                        (push (and (dired-goto-file name)
                                   (equal (dired-get-filename) (file-name-concat ,dir name))
                                   (progn (dired-find-file) (buffer-string)))
                              results))
                      (nreverse results)))
                  '("bare" "login" "bare"))))
      (delete-directory dir t))))

(ert-deftest romacs-dired-rechecks-link-target-before-visiting ()
  (let* ((dir (make-temp-file "romacs-dired-" t))
         (target (file-name-concat dir "~")))
    (unwind-protect
        (progn
          (write-region "gone" nil target nil 'silent)
          (make-symbolic-link "~" (file-name-concat dir "link"))
          (should
           (eq (romacs-dired-tests--workspace
                `(progn
                   (dired ,dir)
                   (when (dired-goto-file "link")
                     (delete-file ,target)
                     (condition-case nil (progn (dired-find-file) 'opened)
                       (file-missing 'missing)))))
               'missing)))
      (delete-directory dir t))))

(ert-deftest romacs-dired-owner-and-group-strings-belong-to-each-entry ()
  (let ((dir (make-temp-file "romacs-dired-" t)))
    (unwind-protect
        (progn
          (dolist (name '("a" "b" "c"))
            (write-region "x" nil (file-name-concat dir name) nil 'silent))
          (should
           (equal (romacs-dired-tests--workspace
                   `(let ((lookup (symbol-function 'file-attributes)) seen)
                      (unwind-protect
                          (progn
                            (fset 'file-attributes
                                  (lambda (path format)
                                    (let ((attrs (funcall lookup path format))
                                          (fresh (funcall lookup (copy-sequence path) format)))
                                      (push (equal attrs fresh) seen)
                                      (dolist (name (list (nth 2 attrs) (nth 3 attrs)))
                                        (when (stringp name)
                                          (aset name 0 (if (= (aref name 0) ?X) ?Y ?X))))
                                      attrs)))
                            (romacs-dired--records ,dir '("a" "b" "c"))
                            seen)
                        (fset 'file-attributes lookup))))
                  '(t t t))))
      (delete-directory dir t))))

;;; romacs-dired-tests.el ends here
