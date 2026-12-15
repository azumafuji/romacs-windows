;;; romacs-build-tests.el --- Installed build identity  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'romacs-server)
(require 'romacs-live-source)
(require 'romacs-usage-log)
(require 'romacs-agent-tools)

(ert-deftest romacs-build-updates-all-readers-when-a-build-is-replaced ()
  (let* ((root (make-temp-file "romacs-build-" t))
         (program (expand-file-name "romacs" root))
         (record (expand-file-name "build.json" root))
         (process-environment (cons (concat "ROMACS_RUNTIME_ROOT=" root) process-environment)))
    (unwind-protect
        (progn
          (with-temp-file program)
          (with-temp-file record
            (insert "{\"commit\":\"a9bb182aa23ef055\",\"tree\":\"4be087ad\",\"binary_sha256\":\"d7e3\"}"))
          (should (equal (plist-get (romacs-live-build) :tree) "4be087ad"))
          (should (equal (romacs-usage-log--build)
                         '(:commit "a9bb182aa23ef055" :binary_sha256 "d7e3")))
          (should (string-prefix-p "Romacs a9bb182a installed" (romacs-server-build-notice program)))
          (should (equal (romacs-agent-tools--build-text) (format "Romacs restarted into a9bb182a (%s)" root)))
          (dolist (broken '("{" "{\"commit\":\"\"}" "{\"commit\":9}" nil))
            (if broken (with-temp-file record (insert broken)) (delete-file record))
            (should-not (plist-get (romacs-live-build) :commit))
            (should (equal (romacs-usage-log--build) '(:commit :null :binary_sha256 :null)))
            (should (string-prefix-p "A newer Romacs build" (romacs-server-build-notice program)))
            (should (equal (romacs-agent-tools--build-text) (format "Romacs restarted into the build at %s" root)))))
      (delete-directory root t))))

(provide 'romacs-build-tests)
;;; romacs-build-tests.el ends here
