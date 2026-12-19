;;; romacs-inherited-archive-tests.el --- Tar headers as GNU reads them  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; `tar-header-block-tokenize' (lisp/files/tar-mode.el) over synthetic
;; archives.  The expected headers were recorded from pinned GNU.

(require 'cl-lib)
(require 'ert)
(require 'tar-mode)

(defconst romacs-inherited-archive-tests--offsets
  '((:name . 0) (:mode . 100) (:uid . 108) (:gid . 116) (:size . 124)
    (:mtime . 136) (:type . 156) (:link . 157) (:magic . 257)
    (:uname . 265) (:gname . 297) (:prefix . 345))
  "The offsets of the header fields the tests write.")

(defconst romacs-inherited-archive-tests--posix (concat "ustar" (string 0) "00")
  "The POSIX magic and version.")

(defconst romacs-inherited-archive-tests--gnu "ustar  "
  "The old GNU magic and version, less the final NUL.")

(defun romacs-inherited-archive-tests--header (&rest fields)
  "A 512-byte header block of FIELDS, keywords and ASCII strings.
Mode 644, uid 1000, gid 100, size 5 and mtime 1700000000 unless given."
  (let ((block (make-string 512 0)))
    (cl-loop for (key value) on (append (list :mode "0000644" :uid "0001750"
                                              :gid "0000144" :size "00000000005"
                                              :mtime (format "%011o" 1700000000))
                                        fields)
             by #'cddr
             do (let ((at (alist-get key romacs-inherited-archive-tests--offsets)))
                  (dotimes (i (length value))
                    (aset block (+ at i) (aref value i)))))
    block))

(defun romacs-inherited-archive-tests--archive (parts)
  "A tar file of PARTS: header field plists, or data padded to whole blocks."
  (mapconcat (lambda (part)
               (if (stringp part)
                   (concat part (make-string (mod (- (length part)) 512) 0))
                 (apply #'romacs-inherited-archive-tests--header part)))
             parts ""))

(defun romacs-inherited-archive-tests--size (data)
  "The size field of DATA."
  (format "%011o" (length data)))

(defun romacs-inherited-archive-tests--pax (&rest records)
  "Pax extended data of RECORDS, keys and values.
Each record starts with its own length in bytes, that number included."
  (cl-loop for (key value) on records by #'cddr
           concat (let ((body (format " %s=%s\n" key value)))
                    (cl-loop for n from 1
                             when (= n (+ (length body) (length (number-to-string n))))
                             return (format "%d%s" n body)))))

(defun romacs-inherited-archive-tests--observe (parts &optional disable-slash)
  "Tokenize the first block of PARTS from a sentinel point and match data.
Return the header as a list, markers as positions, then point and the
match data's positions."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert (romacs-inherited-archive-tests--archive parts))
    (goto-char (point-min))
    (set-match-data '(0 1))
    (list (mapcar (lambda (slot)
                    (if (markerp slot)
                        (list :marker (marker-position slot)
                              (marker-insertion-type slot))
                      slot))
                  (tar-header-block-tokenize (point-min) 'utf-8-unix
                                             disable-slash))
          (point)
          (seq-filter #'integerp (match-data t)))))

(defun romacs-inherited-archive-tests--tokenize (parts &optional disable-slash)
  "The header of the first block of PARTS as a list, markers as positions."
  (car (romacs-inherited-archive-tests--observe parts disable-slash)))

(ert-deftest romacs-inherited-archive-posix-header-joins-its-prefix ()
  (let ((posix romacs-inherited-archive-tests--posix))
    (should (equal (romacs-inherited-archive-tests--tokenize
                    `((:name "c.txt" :magic ,posix :prefix "a/b"
                       :uname "me" :gname "us")))
                   `(tar-header (:marker 513 nil) "a/b/c.txt" 420 1000 100 5
                                1700000000 0 nil "" ,(substring posix 0 6)
                                "me" "us" 0 0 nil)))
    (should (equal (romacs-inherited-archive-tests--tokenize
                    `((:name "c.txt" :prefix "a/b"
                       :magic ,romacs-inherited-archive-tests--gnu)))
                   '(tar-header (:marker 513 nil) "c.txt" 420 1000 100 5
                                1700000000 0 nil "" "ustar " "" "" 0 0 nil)))))

(ert-deftest romacs-inherited-archive-trailing-slash-makes-a-directory ()
  (should (equal (romacs-inherited-archive-tests--tokenize '((:name "dir/")))
                 '(tar-header (:marker 513 nil) "dir/" 420 1000 100 5
                              1700000000 0 5 "" nil nil nil 0 0 nil)))
  (should (equal (romacs-inherited-archive-tests--tokenize '((:name "dir/")) t)
                 '(tar-header (:marker 513 nil) "dir/" 420 1000 100 5
                              1700000000 0 nil "" nil nil nil 0 0 nil))))

(ert-deftest romacs-inherited-archive-empty-block-ends-short-block-signals ()
  (should-not (romacs-inherited-archive-tests--tokenize (list (make-string 1024 0))))
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert (make-string 300 ?a))
    (should (equal (should-error (tar-header-block-tokenize (point-min) 'utf-8-unix))
                   '(error "Malformed Tar header")))))

(ert-deftest romacs-inherited-archive-gnu-long-names-rename-the-next-entry ()
  (let* ((gnu romacs-inherited-archive-tests--gnu)
         (link (concat (make-string 120 ?k) "/target" (string 0)))
         (name (concat (make-string 130 ?n) "/dir/" (string 0))))
    (should (equal (romacs-inherited-archive-tests--tokenize
                    `((:name "././@LongLink" :magic ,gnu :type "K"
                       :size ,(romacs-inherited-archive-tests--size link))
                      ,link
                      (:name "././@LongLink" :magic ,gnu :type "L"
                       :size ,(romacs-inherited-archive-tests--size name))
                      ,name
                      (:name "truncated/" :magic ,gnu)))
                   `(tar-header (:marker 2561 nil) ,(substring name 0 -1)
                                420 1000 100 5 1700000000 0 5
                                ,(substring link 0 -1) "ustar " "" "" 0 0
                                (:marker 1 t))))
    (should-error (romacs-inherited-archive-tests--tokenize
                   `((:name "././@LongLink" :magic ,gnu :type "L"
                      :size ,(romacs-inherited-archive-tests--size name))
                     ,name ,(make-string 1024 0)))
                  :type 'wrong-type-argument)))

(ert-deftest romacs-inherited-archive-pax-records-override-the-next-entry ()
  (let ((posix romacs-inherited-archive-tests--posix)
        (records (romacs-inherited-archive-tests--pax
                  "path" "pax/long/name" "mtime" "99" "linkpath" "lp"
                  "gname" "grp")))
    (should (equal (romacs-inherited-archive-tests--tokenize
                    `((:name "PaxHeader/x" :magic ,posix :type "x"
                       :size ,(romacs-inherited-archive-tests--size records))
                      ,records
                      (:name "short" :magic ,posix :type "2" :uname "u")))
                   `(tar-header (:marker 1537 nil) "pax/long/name" 420 1000 100
                                5 99 0 2 "lp" ,(substring posix 0 6) "u" "grp"
                                0 0 nil)))))

(ert-deftest romacs-inherited-archive-leaves-point-and-match-data-as-gnu ()
  (let* ((posix romacs-inherited-archive-tests--posix)
         (magic (substring posix 0 6))
         (outer (romacs-inherited-archive-tests--pax "path" "outer" "uid" "1"))
         (inner (romacs-inherited-archive-tests--pax "path" "inner" "gid" "2")))
    (should (equal (romacs-inherited-archive-tests--observe '((:name "dir/")))
                   '((tar-header (:marker 513 nil) "dir/" 420 1000 100 5
                                 1700000000 0 5 "" nil nil nil 0 0 nil)
                     1 (3 4))))
    (should (equal (romacs-inherited-archive-tests--observe
                    `((:name "ln" :magic ,posix :prefix "a/b" :type "2"
                       :link ,(encode-coding-string "café/x" 'utf-8))))
                   `((tar-header (:marker 513 nil) "a/b/ln" 420 1000 100 5
                                 1700000000 0 2 "café/x" ,magic "" "" 0 0 nil)
                     1 (345 349))))
    ;; The outer pax header's records apply last; its uname takes the uid.
    (should (equal (romacs-inherited-archive-tests--observe
                    `((:name "PaxHeader/o" :magic ,posix :type "x"
                       :size ,(romacs-inherited-archive-tests--size outer))
                      ,outer
                      (:name "PaxHeader/i" :magic ,posix :type "x"
                       :size ,(romacs-inherited-archive-tests--size inner))
                      ,inner
                      (:name "short" :magic ,posix)))
                   `((tar-header (:marker 2561 nil) "outer" 420 "1" "2" 5
                                 1700000000 0 nil "" ,magic "1" "" 0 0 nil)
                     2049 (345 346))))))

(ert-deftest romacs-inherited-archive-tar-mode-lists-every-kind-of-entry ()
  (let* ((posix romacs-inherited-archive-tests--posix)
         (gnu romacs-inherited-archive-tests--gnu)
         (empty "00000000000")
         (long (concat (make-string 110 ?l) "/file" (string 0)))
         (records (romacs-inherited-archive-tests--pax "path" "pax/name"))
         (archive (romacs-inherited-archive-tests--archive
                   `((:name "a.txt" :magic ,posix) "hello"
                     (:name "d/" :magic ,posix :size ,empty)
                     (:name "ln" :magic ,posix :type "2" :link "a.txt")
                     (:name "././@LongLink" :magic ,gnu :type "L"
                      :size ,(romacs-inherited-archive-tests--size long))
                     ,long
                     (:name "cut" :magic ,gnu :size ,empty)
                     (:name "PaxHeader/p" :magic ,posix :type "x"
                      :size ,(romacs-inherited-archive-tests--size records))
                     ,records
                     (:name "p" :magic ,posix :size ,empty)
                     ,(make-string 1024 0))))
         (buffer (generate-new-buffer "archive.tar")))
    (unwind-protect
        (with-current-buffer buffer
          (set-buffer-multibyte nil)
          (insert archive)
          (tar-mode)
          (should (equal (mapcar (lambda (header)
                                   (list (tar-header-name header)
                                         (tar-header-link-type header)
                                         (tar-header-size header)))
                                 tar-parse-info)
                         `(("a.txt" nil 5) ("d/" 5 0) ("ln" 2 5)
                           (,(substring long 0 -1) nil 0) ("pax/name" nil 0))))
          (should (= (count-lines (point-min) (point-max)) 5)))
      (kill-buffer buffer))))

;;; romacs-inherited-archive-tests.el ends here
