;;; romacs-inherited-time-tests.el --- Tests for time-date formatting  -*- lexical-binding: t; -*-

;; Expected values are GNU's: the pinned oracle running the unchanged
;; time-date.el, quirks included, so a rewrite keeps every caller's output.

(require 'ert)
(require 'time-date)

(defmacro romacs-inherited-time-tests--error (form)
  "Return the error data FORM signals, with grave quotes in messages."
  `(let ((text-quoting-style 'grave))
     (condition-case err (progn ,form nil) (error err))))

(ert-deftest romacs-inherited-time-format-seconds-units ()
  (should (equal (format-seconds "%Y, %D, %H, %M, %z%S" 90061)
                 "1 day, 1 hour, 1 minute, 1 second"))
  (should (equal (format-seconds "%Y, %D, %H, %M, %z%S" 0) "0 seconds"))
  (should (equal (format-seconds "%h:%02m:%02s" 3725) "1:02:05"))
  (should (equal (format-seconds "%h:%.2m" 3725) "1:02"))
  (should (equal (format-seconds "%.3Y" 31536000) "001 year"))
  (should (equal (format-seconds "%s %m" 61) "1 1"))
  (should (equal (format-seconds "%Hh %x%M" 7200) "2 hoursh")))

(ert-deftest romacs-inherited-time-format-seconds-fractions ()
  (should (equal (format-seconds "%dd %hh %mm %z%,1ss" 61.25) "1m 1.2s"))
  (should (equal (format-seconds "%mm %,1ss" '(664 . 10)) "1m 6.4s"))
  (should (equal (format-seconds "%mm %.5,1ss" 66.4) "1m 006.4s"))
  (should (equal (format-seconds "%S" 1.5) "1 second"))
  (should (equal (format-seconds "%mm %,1ss" -66.4) "-1m 6.4s"))
  (should (equal (format-seconds "%S" -0.0) "0 seconds")))

(ert-deftest romacs-inherited-time-format-seconds-zero-controls ()
  (should (equal (format-seconds "%y %z%d %h %m %s %%" 9999999)
                 "115 17 46 39 %"))
  (should (equal (format-seconds "%hh %z%x%mm %ss" 120) "2m"))
  (should (equal (format-seconds "%hh %z%mm %ss" 120) "2m 0s"))
  (should (equal (format-seconds "%hh %x%mm %ss" 120) "0h 2m"))
  (should (equal (format-seconds "%hh %x%mm %ss" 0) "0h 0m 0s")))

(ert-deftest romacs-inherited-time-format-seconds-gnu-quirks ()
  "GNU fills each unit in the text already filled, past `%%' escapes."
  (should (equal (format-seconds "%%y" 0) "%0"))
  (should (equal (format-seconds "%%y %y" 5) "%0 %y"))
  (should (equal (format-seconds "%.y %d" 31536001) "%.y 365"))
  (should (equal (format-seconds "%5z%y" 0) "z0"))
  (should (equal (romacs-inherited-time-tests--error
                  (format-seconds "%hh %z%x%mm %ss" 0))
                 '(args-out-of-range "" 5 nil))))

(ert-deftest romacs-inherited-time-format-seconds-errors ()
  (should (equal (romacs-inherited-time-tests--error (format-seconds "%q" 0))
                 '(error "Bad format specifier: `q'")))
  (should (equal (romacs-inherited-time-tests--error (format-seconds "%,12s" 1))
                 '(error "Bad format specifier: `2'")))
  (should (equal (romacs-inherited-time-tests--error (format-seconds "%y %Y" 1))
                 '(error "Multiple instances of specifier: `Y'")))
  (should (equal (romacs-inherited-time-tests--error
                  (format-seconds "%s %z %m" 1))
                 '(error "Units are not in decreasing order of size")))
  (should (equal (romacs-inherited-time-tests--error (format-seconds "%q" "abc"))
                 '(error "Bad format specifier: `q'")))
  (should (equal (romacs-inherited-time-tests--error (format-seconds "%y" "abc"))
                 '(error "Invalid time specification"))))

(ert-deftest romacs-inherited-time-seconds-to-string-compact ()
  (should (equal (seconds-to-string 0) "0s"))
  (should (equal (seconds-to-string 0.5) "500.00ms"))
  (should (equal (seconds-to-string 999) "16.65m"))
  (should (equal (seconds-to-string 99999999) "3.17y"))
  (should (equal (seconds-to-string -90) "-90.00s"))
  (let ((seconds-to-string '((10 "u" 1) (nil "k" 1000))))
    (should (equal (seconds-to-string 5) "5.00u"))
    (should (equal (seconds-to-string 50) "0.00k"))))

(ert-deftest romacs-inherited-time-seconds-to-string-readable ()
  (should (equal (seconds-to-string 3600 t) "1 hour"))
  (should (equal (seconds-to-string 5400 t) "2 hours"))
  (should (equal (seconds-to-string 61 t nil 1) "1 minute"))
  (should (equal (seconds-to-string 90 t nil 0.5) "1.5 minutes"))
  (should (equal (seconds-to-string 0.004 t nil 2) "0 seconds"))
  (should (equal (seconds-to-string 0.004 t t) "0s")))

(ert-deftest romacs-inherited-time-seconds-to-string-expanded ()
  (should (equal (seconds-to-string 5400 'expanded) "1 hour 30 minutes"))
  (should (equal (seconds-to-string 5400 'expanded t) "1h 30m"))
  (should (equal (seconds-to-string 7170 'expanded) "1 hour 60 minutes"))
  (should (equal (seconds-to-string 7199 'expanded nil 2)
                 "1 hour 59.98 minutes"))
  (should (equal (seconds-to-string -5400 'expanded) "-1 hour 30 minutes"))
  (let ((seconds-to-string-readable '(("h" "hour" "hours" 3600)
                                      ("s" "second" "seconds" 1))))
    (should (equal (seconds-to-string 5400 'expanded) "1 hour 1800 seconds"))))

(ert-deftest romacs-inherited-time-seconds-to-string-gnu-quirks ()
  "A negative DELAY passes PRECISION in ABBREV's place, as in GNU."
  (should (equal (seconds-to-string -3600 t nil 2) "-1h"))
  (should (equal (romacs-inherited-time-tests--error
                  (seconds-to-string 5 t nil -0.1))
                 '(overflow-error)))
  (should (equal (romacs-inherited-time-tests--error (seconds-to-string 'foo))
                 '(wrong-type-argument number-or-marker-p foo))))

(ert-deftest romacs-inherited-time-seconds-to-string-keeps-match-data ()
  (string-match "\\(b\\)" "abc")
  (seconds-to-string 5400 'expanded nil 2)
  (seconds-to-string 999)
  (should (equal (match-data t) '(1 2 1 2))))

;;; romacs-inherited-time-tests.el ends here
