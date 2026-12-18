# lisp
GNU and Romacs Lisp share one runtime tree. GNU files keep their upstream
paths. Standalone Romacs subsystems live under `lisp/romacs/` (see
`lisp/romacs/AGENTS.md`); `lisp/bundled.json` describes Romacs's directories
and packages.

## Boundary
- Ask `romacs_dev_guide` or evaluate `(romacs-dev-guide "QUERY")` before
  writing Lisp. Look up names, docstrings, primitive effects and owners.
- Read `tools/lisp-upstream digest` and port useful changes with
  `tools/lisp-upstream port`. The pinned GNU binary remains the oracle.
  A package-visible port is a divergence until the oracle includes it.

## Contracts
- Give public definitions and commands in Romacs Lisp accurate docstrings.
  Declare a function only when its library is not loaded. Name the defining
  library or primitive's Rust file. Put caller guidance beside the better
  definition with `(put 'FUNCTION 'romacs-lint-hint "...")`.
- Use named faces inheriting theme faces for status and mode-line text.
  Name commands in hints, messages and popups. Resolve keys live from the
  showing buffer's maps in `help-key-binding`. Use `romacs-key-hints` from
  `lisp/romacs/ui/romacs-key-hint.el` for command rows with keymap-popup labels.
  In sentences use `romacs-key-hint` or `substitute-command-keys` with a
  bare `\\[COMMAND]`. Use `\\<MAP>` only for an active transient or property
  map. Declare mode-specific commands with `(interactive nil some-mode)`.
- After changing autoload cookies or autoloaded definitions outside Romacs
  runtime files, run `tools/lisp-loaddefs`.

## Tests
- `python3 tools/romacs-lint FILE` checks touched files against the machine
  and merge-base. No new findings. Check actual behavior with ERT or
  `python3 tools/test-elisp` for romacs-deftest files.
