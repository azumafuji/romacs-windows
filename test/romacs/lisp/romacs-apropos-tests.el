;;; romacs-apropos-tests.el --- Preloaded documentation  -*- lexical-binding: t -*-
(require 'ert)
(require 'apropos)

(ert-deftest romacs-apropos-distinguishes-input-methods-from-languages ()
  (let ((lisp-directory "/lisp/")
        (load-path '("/lisp/international/" nil "/lisp/international/languages"))
        (preloaded-file-list '("language/greek"))
        (load-history '(("/lisp/international/quail/greek.el" input-method)
                        ("/lisp/international/languages/greek.el" language)))
        found)
    (apropos--map-preloaded-atoms (lambda (symbol) (push symbol found)))
    (should (equal found '(language)))))

(provide 'romacs-apropos-tests)
