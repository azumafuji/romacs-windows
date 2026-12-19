;;; romacs-loaddefs-tests.el --- Library cookie scanning  -*- lexical-binding: t -*-
(require 'ert)
(require 'loaddefs-gen)

(ert-deftest romacs-loaddefs-cookies-preserve-order-and-target ()
  (let* ((dir (make-temp-file "cookie" t))
         (file (expand-file-name "sample.el" dir))
         (output (expand-file-name "loaddefs.el" dir))
         (other (expand-file-name "other.el" dir))
         (autoload-compute-prefixes nil))
    (unwind-protect
        (progn
          (with-temp-file file
            (insert "(defvar sample-doc \"\n;;;###autoload\n(defun fake () nil)\n\")\n"
                    ";;;###autoload\n(progn (first) (progn (second) (third)))\n"
                    ";;;###autoload\n(defun sample-command () nil)\n"
                    ";; Local Variables:\n;; generated-autoload-file: \"other.el\"\n"
                    ";; generated-autoload-load-name: \"alternate\"\n;; End:\n"))
          (let ((defs (reverse (loaddefs-generate--parse-file file output))))
            (should (equal (mapcar #'car defs) (make-list 4 other)))
            (should (equal (mapcar (lambda (def) (car (nth 2 def))) defs)
                           '(first second third autoload)))
            (should (equal (nth 2 (nth 2 (car (last defs)))) "alternate"))))
      (delete-directory dir t))))

(defvar romacs-loaddefs-tests--loaded nil)

(ert-deftest romacs-loaddefs-unknown-macro-fallback-is-explicit ()
  (let ((file (make-temp-file "unknown" nil ".el"))
        (romacs-loaddefs-tests--loaded nil)
        (loaddefs--load-error-files nil)
        (load-history load-history))
    (unwind-protect
        (progn
          (with-temp-file file
            (insert ";;; -*- lexical-binding: t -*-\n(setq romacs-loaddefs-tests--loaded t)\n"
                    "(when nil\n;;;###autoload\n(romacs-loaddefs-unknown-macro input))\n"))
          (let ((loaddefs-generate-load-unknown-macros nil))
            (loaddefs-generate--parse-file file file))
          (should-not romacs-loaddefs-tests--loaded)
          (should-not loaddefs--load-error-files)
          (let ((loaddefs-generate-load-unknown-macros t))
            (loaddefs-generate--parse-file file file))
          (should romacs-loaddefs-tests--loaded))
      (delete-file file))))

;;; romacs-loaddefs-tests.el ends here
