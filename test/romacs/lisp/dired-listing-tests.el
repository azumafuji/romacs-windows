;;; dired-listing-tests.el --- Tests for captured Dired listings  -*- lexical-binding: t; -*-

(require 'cl-lib)
(require 'dired)
(require 'ert)

(defun dired-listing-tests--sh ()
  "A POSIX shell accepting `-c', or nil when the host has none."
  (if (eq system-type 'windows-nt)
      (or (executable-find "sh") (executable-find "bash"))
    "/bin/sh"))

(defun dired-listing-tests--snapshot (dir switches &optional inherited)
  (let ((dired-free-space nil)
        (dired-make-directory-clickable nil)
        (dired-use-ls-dired t)
        (file-name-coding-system 'utf-8-unix)
        (decode (symbol-function 'romacs--decode-dired-listing))
        (capture (symbol-function 'files--capture-dired-listing-p))
        (attempts 0)
        (decoded 0)
        buffer)
    (cl-letf (((symbol-function 'romacs--decode-dired-listing)
               (lambda (&rest args)
                 (cl-incf attempts)
                 (let ((text (apply decode args)))
                   (when text (cl-incf decoded))
                   text)))
              ((symbol-function 'files--capture-dired-listing-p)
               (if inherited #'ignore capture)))
      (unwind-protect
          (progn
            (setq buffer (dired-noselect dir switches))
            (with-current-buffer buffer
              (list attempts decoded (buffer-string) (point))))
        (when (buffer-live-p buffer)
          (kill-buffer buffer))))))

(defun dired-listing-tests--compare (dir switches &optional declined)
  (pcase-let ((`(,attempts ,decoded ,text ,point)
               (dired-listing-tests--snapshot dir switches))
              (`(0 0 ,old-text ,old-point)
               (dired-listing-tests--snapshot dir switches t)))
    (should (= attempts 1))
    (should (= decoded (if declined 0 1)))
    (should (equal-including-properties text old-text))
    (should (= point old-point))))

(ert-deftest dired-listing-native-filename-offsets ()
  (let* ((dir (make-temp-file "dired-offsets-" t))
         (windows (eq system-type 'windows-nt)))
    (unwind-protect
        (progn
          ;; Windows names cannot hold CR or LF, ACLs do not model #o755, and
          ;; an unprivileged user cannot make a link; still check multibyte
          ;; and space offsets there.
          (dolist (name (if windows
                            '("a-é.txt" "b space.txt" "z-later")
                          '("a-é.txt" "b-\rname" "c-\nname" "z-later")))
            (write-region "x" nil (expand-file-name name dir) nil 'silent))
          (unless windows
            (set-file-modes (expand-file-name "z-later" dir) #o755)
            (make-symbolic-link "a-é.txt" (expand-file-name "l-link" dir)))
          (dired-listing-tests--compare dir "-alF"))
      (delete-directory dir t))))

(ert-deftest dired-listing-native-empty-and-recursive ()
  (let ((dir (make-temp-file "dired-footers-" t)))
    (unwind-protect
        (progn
          (dired-listing-tests--compare dir "-l")
          (let ((sub (expand-file-name "é" dir)))
            (make-directory sub)
            (write-region "x" nil (expand-file-name "inner" sub) nil 'silent))
          (dired-listing-tests--compare dir "-alR"))
      (delete-directory dir t))))

(ert-deftest dired-listing-native-declines-invalid-utf8 ()
  ;; Windows file names are Unicode (UTF-16/WTF-8); invalid UTF-8 bytes
  ;; cannot name a file there.
  (skip-unless (not (eq system-type 'windows-nt)))
  (let ((dir (make-temp-file "dired-byte-name-" t)))
    (unwind-protect
        (let ((name (expand-file-name (concat "bad-" (unibyte-string 255)) dir)))
          (write-region "x" nil name nil 'silent)
          (dired-listing-tests--compare dir "-al" t))
      (delete-directory dir t))))

(ert-deftest dired-listing-native-declines-malformed-footer ()
  (dolist (offsets '("2" "+2 6" "2 6 3 6" "6 2" "2 999" "2 5" "3 6" "2 6 18446744073709551616 0"))
    (let ((raw (encode-coding-string
                (concat "  ébc\n//DIRED// " offsets "\n//DIRED-OPTIONS// --quoting-style=literal\n")
                'utf-8-unix)))
      (should-not (romacs--decode-dired-listing raw 'utf-8-unix))))
  (should-not (romacs--decode-dired-listing
               "  total 0\n//DIRED-OPTIONS// --quoting-style=literal\n" 'utf-8-dos)))

(ert-deftest dired-listing-capture-keeps-stderr-fallback ()
  (let ((sh (dired-listing-tests--sh)))
    (skip-unless sh)
    (let ((error-file (make-temp-file "dired-stderr-"))
          (raw "  total 0\n//DIRED-OPTIONS// --quoting-style=literal\n")
          (insert-directory-program sh)
          (coding-system-for-read 'no-conversion))
      (unwind-protect
          (progn
            (with-temp-buffer
              (should-not
               (files--insert-dired-output
                (list "-c" "printf '%s' \"$1\"; printf warning >&2" "dired-test" raw)
                error-file 'utf-8-unix))
              (should (equal (buffer-string) raw))
              (should (= (point) (point-max))))
            (with-temp-buffer
              (insert-file-contents error-file)
              (should (equal (buffer-string) "warning"))))
        (delete-file error-file)))))

(ert-deftest dired-listing-observers-use-inherited-path ()
  (let ((dir (make-temp-file "dired-observer-" t))
        (decode (symbol-function 'romacs--decode-dired-listing))
        (calls 0))
    (unwind-protect
        (progn
          (write-region "x" nil (expand-file-name "first" dir) nil 'silent)
          ;; Windows names cannot hold CR.
          (write-region "x" nil (expand-file-name
                                 (if (eq system-type 'windows-nt)
                                     "zz-blob-é-tail.txt"
                                   "zz-blob-é\r-tail.txt")
                                 dir)
                        nil 'silent)
          (cl-letf (((symbol-function 'romacs--decode-dired-listing)
                     (lambda (&rest args)
                       (cl-incf calls)
                       (apply decode args))))
            (with-temp-buffer
              (let (observed (changes 0))
                (add-hook 'after-change-functions
                          (lambda (beg end _old)
                            (cl-incf changes)
                            (unless observed
                              (save-excursion
                                (goto-char beg)
                                (when (search-forward "zz-blob-" end t)
                                  (setq observed (copy-marker (point)))))))
                          nil t)
                (insert-directory dir "--dired -N -al" nil t)
                (should (zerop calls))
                (should (> changes 2))
                (goto-char (point-min))
                (search-forward "zz-blob-")
                (should (= (marker-position observed) (match-beginning 0)))
                (should (get-text-property (marker-position observed) 'dired-filename))))))
      (delete-directory dir t))))

(ert-deftest dired-listing-partial-output-on-quit ()
  (let ((sh (dired-listing-tests--sh)))
    (skip-unless sh)
    (let ((error-file (make-temp-file "dired-stderr-"))
          (partial (string-to-multibyte (concat "partial-" (unibyte-string 255))))
          (insert-directory-program sh)
          (coding-system-for-read 'no-conversion)
          (run (symbol-function 'call-process))
          capture)
      (unwind-protect
          (cl-letf (((symbol-function 'call-process)
                     (lambda (&rest args)
                       (setq capture (car (nth 2 args)))
                       (should (eql (apply run args) 0))
                       (signal 'quit nil))))
            (with-temp-buffer
              (insert "prefix")
              (should (eq 'quit (condition-case nil
                                    (files--insert-dired-output
                                     '("-c" "printf 'partial-\\377'")
                                     error-file 'utf-8-unix)
                                  (quit 'quit))))
              (should (equal (buffer-string) (concat "prefix" partial)))
              (should (= (point) (point-max)))
              (should-not (buffer-live-p capture))))
        (delete-file error-file)))))

;;; dired-listing-tests.el ends here
