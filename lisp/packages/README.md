# Bundled Lisp packages

Romacs discovers each package directory here through `lisp/bundled.json`.
Keep the upstream license and attribution with each import. Record the
revision and any local changes in the package's `VENDOR` file.

Evil and goto-chg ship together for the Vim and hybrid editing styles.
Keep Romacs's style selection and leader maps in `lisp/romacs/evil/` so that
the packages can be updated directly from upstream.

## Temporary Lisp dependencies

These packages stay here while Romacs replaces them with its own implementations.
They are dependencies, not GNU sources or Romacs-authored code. Their original
license and attribution files remain with them.

| Dependency | Used for | Replacement plan |
| --- | --- | --- |
| *(none currently)* | | |

Replace one dependency at a time. Keep its callers working, test connection and
cleanup behavior where applicable, and remove the bundled package only when the
replacement covers its actual uses. Replacements should be independent
implementations, not copies with the original notices removed.

This is a development plan, not a claim that these replacements already exist.
