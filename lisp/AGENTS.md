# lisp
Put libraries together by job. See `lisp/README.md` for the directory map.
Keep the root free of .el files. Keep library names stable when moving files.
- List each search directory in `lisp/bundled.json`. Input methods under
  `lisp/international/quail/` load by qualified name through their parent.
- The first directory under `lisp/` owns its private helpers. Public functions
  connect domains. Keep data transforms pure and effects in commands.
- Libraries with a romacs- prefix and the manifest's runtime list install
  autoloads after startup loadup. The owned list adds libraries to lint
  whose autoloads stay in loaddefs. Packages and VM helpers load separately.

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
  `lisp/ui/romacs-key-hint.el` for command rows with keymap-popup labels.
  In sentences use `romacs-key-hint` or `substitute-command-keys` with a
  bare `\\[COMMAND]`. Use `\\<MAP>` only for an active transient or property
  map. Declare mode-specific commands with `(interactive nil some-mode)`.
- After changing autoload cookies or autoloaded definitions outside Romacs
  runtime files, run `tools/lisp-loaddefs`.

## Tests
- `python3 tools/romacs-lint FILE` checks touched files against the machine
  and merge-base. No new findings. Check actual behavior with ERT or
  `python3 tools/test-elisp` for romacs-deftest files.
- Run `python3 tools/lib/smells.py report-inherited` to find long functions
  and files in inherited libraries. Check their callers before extracting
  a pure operation. Preserve observable results and side effects in tests.
