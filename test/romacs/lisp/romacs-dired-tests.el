;;; romacs-dired-tests.el --- Workspace Dired rows -*- lexical-binding: t; -*-

(require 'ert)

(ert-deftest romacs-dired-link-and-target-have-distinct-properties ()
  (let ((dir (make-temp-file "romacs-dired-" t))
        (host (expand-file-name invocation-name invocation-directory))
        (lisp (file-name-directory (locate-library "romacs-dired.el" t))))
    (unwind-protect
        (progn
          (make-directory (expand-file-name "a\nλ" dir))
          (make-symbolic-link "a\nλ" (expand-file-name "b\tlink" dir))
          (make-symbolic-link "absent" (expand-file-name "c" dir))
          (with-temp-buffer
            (prin1 `(progn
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
                                   (get-text-property (point) 'face))))
                   (current-buffer))
            (should (zerop (call-process-region (point-min) (point-max) host
                                                t t nil "--batch" lisp)))
            (goto-char (point-min))
            (should (equal (read (current-buffer))
                           '(t dired-symlink t dired-directory nil dired-broken-symlink)))))
      (delete-directory dir t))))

;;; romacs-dired-tests.el ends here
