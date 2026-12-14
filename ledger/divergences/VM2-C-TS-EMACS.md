## Observable by a package

| # | mechanism | GNU | romacs | why |
|---|---|---|---|---|
| VM2-C-TS-EMACS | Emacs source support in C Tree-sitter mode | `c-ts-mode-emacs-sources-support` defaults to t | Defaults to nil. Set it to t before entering the mode to enable the extra C parser for `FOR_EACH_*` and recognition of `DEFUN`. | Ordinary C files need no Emacs macro range updates. `test/romacs/lisp/romacs-c-ts-range-tests.el` | <!-- symbols: c-ts-mode-emacs-sources-support -->
