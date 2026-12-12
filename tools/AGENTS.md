# tools
Checks and runners for branches and builds.

## Boundary
- A check lives here as a command a person, a lane and a build run alike; its
  rules and lists live in `tools/lib/`, each with its tests in `tools/tests/`.
- `tools/lib/impact.py` is the one map from changed paths to what must run: the
  Python suites, Rust packages and test files, the live harnesses, the
  runtime Lisp for the Lisp tier, and the structural rules (`STRUCTURAL`,
  `SLOW_RULES`, `CRATE_RULES`, `HARNESSES`). `tools/gate`, `tools/dev-check` and
  the train's tier 1 ask it; `python3 -B tools/lib/impact.py plan` prints it for
  a shell. A rule about what reaches what goes there, with a case in
  `tools/tests/test_impact.py`; no tool keeps a path list of its own.
- `tools/lib/test_modules.py` folds a package's test files (romacs-vm's,
  romacs-vm-gui's: `PACKAGES`, `FOLDED`) into one executable, `all`, or in
  romacs-vm `gnu` for a file that boots GNU's Lisp; `targets PACKAGE` names
  what a check builds.
- `tools/gate` runs its inner half from a frozen copy of itself outside the
  tree, so that half imports nothing from `tools/lib/`.

## Contracts
- A finding gives where, what and after `; fix:` how, on one line.
  `tools/romacs-lint` ignores line numbers and fixes when comparing findings.
- A stage that could not run leaves its check incomplete, never passed:
  `tools/dev-check` exits 2 for it, 1 for a failure.
- A check holds a branch to its merge-base with the trunk. The epoch stage of `tools/dev-check`
  checks the names of the runtime contract fragments in `etc/romacs-runtime-epoch.d`.
- `tools/test-elisp` refuses, before any host runs, a file with a top-level
  `(ert-deftest`; a file that registers no `romacs-deftest` as it loads fails
  the run by name. A file whose leading comments say
  `;; romacs-test: editor (cause)` needs the editor's startup: `--core`'s
  default set skips it, and naming it to `--core` is an error.
- What `impact.py` cannot place runs everything, and it says which path did.
  Within a crate's sources it selects the whole crate: a module-level guess
  can miss a test. The default also selects dependent crates.

## Tests
- `python3 tools/check-derived` runs the test files under `tools/tests/` that
  no Rust test already runs (`tools/lib/python_tests.py` says which).
- One file: `python3 -m unittest tools/tests/test_dev_check.py`.

## Traps
- Nextest refuses a whole filter over one `binary_id` no package has. Only a
  package with folded test targets (`all`, `gnu`) is asked for them
  (`impact.test_file`).
- Use Git's NUL-delimited output (`-z`) when reusing paths to avoid Git quoting.

## Decisions
- `make quick` uses the same map for focused checks. Only the edit loop
  omits dependent crates and automatic structural checks. A standalone tool
  in `PYTHON_ONLY` reaches its Python suite in the small gate and dev-check.
- `tools/dev-check` runs what `impact.py` selects but `SLOW_RULES` (they run the compiler). For
  everything it runs the structural and non-incremental tests only, then exits 2 naming
  `python3 tools/gate full`: the whole workspace is the gate's, under its memory cap.
- `tools/lib/nonincremental_tests.txt` lists Nextest cases that need non-incremental codegen.
- `tools/lib/nonincremental_harnesses.txt` lists live harnesses with instruction budgets.
  `tools/gate` runs them on a `CARGO_INCREMENTAL=0` editor build.
- `tools/lib/nonincremental_ert.txt` lists ERT cases with instruction or runtime budgets.
  Judge those cases on an editor built with `CARGO_INCREMENTAL=0`.
- Prefer work (instructions, paints) in live harness verdicts because load stretches wall time.
