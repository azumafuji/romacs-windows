# Testing Romacs

Run from the repository root in the prepared environment. Keep the configured
GNU source mirror and oracle. The [root instructions](../AGENTS.md) cover
working on a branch and landing it.

## Choose a check

| Change | While editing | Final combined tree |
| --- | --- | --- |
| Rust | A named test, then `make gate-small` | `make gate-full` |
| Lisp | `make quick`, `make check-MODULE` or a named test | `make check` |
| Source rules and Python | The affected test module | `python3 tools/check-derived` |
| Documentation only | Check references and examples | `python3 tools/lib/agents_md.py check` for instructions |

`make quick` selects changed-crate unit targets, affected test files, Python
suites, runtime Lisp lint and focused ERT suites. For a stacked branch pass `BASE=REV` to quick
or gate-small. [The impact map](../tools/lib/impact.py) decides what a path
can reach. An unmapped path can require the full gate. No matches give no
evidence.

## Rust

Use `--lib` for library tests, `--bin NAME` for a binary's unit tests and
`--test FILE` for `crates/PACKAGE/tests/FILE.rs`. These examples run one
layout test, check the heap boundary and list matching cases.

```sh
cargo test --profile gate --locked --offline -p romacs-layout --lib -- \
  differential_tests::a_rejected_header_cannot_erase_the_last_valid_header --exact
cargo test --profile gate --locked --offline -p romacs-vm --test heap_boundary
python3 tools/dev-loop romacs-vm --test all -E 'test(heap_boundary)' --list
```

Cargo matches part of a name by default. From the [architecture map](../ARCHITECTURE.md),
take the crate and the test name. For example, to find the completion test
and then run it by its full name, use

```sh
cargo test --profile gate --locked --offline -p romacs-core --lib -- a_stale_pass_stops --list
cargo test --profile gate --locked --offline -p romacs-core --lib -- fzf::tests::a_stale_pass_stops --exact
```

Check the result says one test passed. A filter that matched nothing can
also exit successfully.

Omit `--test` on dev-loop to select library tests. It uses `dev-fast` by default, keeps
`CARGO_TARGET_DIR` and accepts `--jobs` and `--threads`. Use `--profile gate`
for compute-heavy loading and oracle tests.

In romacs-vm and romacs-vm-gui the gate builds groups of integration files
together. A test from `tests/FILE.rs` becomes `FILE::TEST_NAME` in `all`,
or in the VM's `gnu` target if it boots GNU Lisp. Each package's
`tests/all/standalone.txt` lists exceptions and reasons. A self-invoking VM
test uses [own_test.rs](../crates/romacs-vm/tests/support/own_test.rs).
Run `python3 tools/lib/test_modules.py targets PACKAGE` for the Cargo flags.

`python3 tools/check-derived` rejects any rustc or Clippy warning across the
workspace, including `clippy::pedantic`. This applies to tests, examples and
build scripts too. Run `python3 tools/lib/smells.py report` to see distinct
diagnostics by crate and lint.

Linux pull requests run Clippy twice. The first pass checks the programs
as built for use. The second includes tests, which enable the VM's
`test-hooks` feature and replace some of the first pass's code.
To run both locally, use

```sh
cargo clippy --locked --offline --workspace -- -W clippy::pedantic -D warnings
cargo clippy --locked --offline --workspace --all-targets -- -W clippy::pedantic -D warnings
```

## Lisp

Point `ROMACS_TEST_BINARY` at a prebuilt host or use the gate build in
`CARGO_TARGET_DIR`. Reuse it for Lisp edits. The ERT command uses the current
checkout's Lisp and runtime files even when launched from another installation.
Check new lint findings with
`python3 tools/romacs-lint FILE ...`. Use `--all` for existing findings or
`--binary` to choose a host.

- For the Lisp diff since the merge base with `beta`, use `make quick` or
  `python3 tools/test-ert --changed` for ERT alone. The latter accepts
  `--base REV`. Both include untracked files. To focus on one source, use
  `python3 tools/test-ert --related lisp/agents/chat/romacs-agent-log-attach.el`.
  Repeat `--related` to combine inputs. Add `--plan` to print the files without
  starting a host. The ERT diff covers `lisp/`, `test/packages/` and
  `test/romacs/lisp/`.
- A suite edit runs its tests and suites that load it as a fixture. For just
  one file, use `--file`. For libraries, focused ERT looks for matching
  suite names, literal requires and loads, test helpers and references to
  definition names. Add `--transitive` to follow literal requires and loads
  through other libraries. These are hints. Dynamic calls and removed
  definitions can be missed, and shared names can add matches.
- Focused plans reuse parsed test files across worktrees. The cache under
  `$XDG_CACHE_HOME/romacs/ert-index` (default `~/.cache/romacs/ert-index`)
  checks source contents on every run. Set `ROMACS_ERT_INDEX_CACHE=off` to
  bypass it or set the variable to a private cache directory.
- Focused runs require a non-skipped test in each edited suite and at least
  one in the related suites for each edited library or helper. Missing,
  unmatched and entirely skipped or filtered inputs make the run incomplete
  (runner exit 2). Other suites still run and failures take precedence (exit 1).
  Keep `make check` for acceptance.
- For `romacs-deftest` files in [the Romacs suite](../test/romacs/romacs-test/)
  use `python3 tools/test-elisp` with file arguments, `--test` or `--match`.
  Use `--core` for the bare VM.
- For a single ERT case, pass the file and test name to the runner, for example
  `python3 tools/test-ert --file test/romacs/lisp/process-read-tests.el --selector '(member process-read-carries-an-unfinished-character)'`.
- For a suite run `make check-list` to find modules. Run one with
  `make check-MODULE`. The selectors are `SELECTOR=` and `TEST_FILES=`.
  Set `JOBS=` and `EMACS_TEST_TIMEOUT=` (seconds per file) to bound work.
  Each file starts a fresh process with a private HOME. Pass `--logs DIR`
  to `tools/test-ert` to keep individual logs. The broader targets are
  `make check`, `make check-expensive` and `make check-all`.
- Check the runner with `make check-runner` and the GNU report parser with
  `python3 -m unittest discover -s test/gnu/tests -p test_ert_report.py`.
- To exercise GNU's own ERT files through Romacs use
  `python3 test/gnu/run.py run --harness real --bootstrap ert --ert-adapter romacs-batch --bin BINARY --out OUTPUT FILE ...`.
  The mini harness, real ERT and Romacs tests have different coverage.

## Resources and evidence

Use `python3 tools/gate --help` to select resource bounds. Use
`python3 tools/gate focused 'EXPR'` for a Nextest filter and
`python3 tools/gate full` for acceptance. The gate freezes the submitted tree
and binds receipts to it. Use `--staged` to check just the index. Supply the
pinned executable with `--oracle` if needed.

Keep graphics serial with `--display-threads 1`. A full run with at least four
VM workers lends two to batch work in the display suite. Count compiler
jobs and each test's internal workers as well as outer concurrency. Check
selection and cost before a broad run. Separate build time, bootstrap and
body execution before raising limits or adding workers or caches.

In `tools/dev-check`, `--threads` controls VM and support tests (default 8).
Display packages run one test at a time, including in `--quick`. Use
`--threads 1` to serialize every package. The batch scaling test still has
its own internal workers.

For a clean, committed candidate needing full acceptance, run the full gate
first and pass its printed run directory to the development check.

```sh
python3 tools/gate --display-threads 1 full
python3 tools/dev-check --gate-run DIR
```

Keep the same checkout and environment. If the gate used `--group NAME`
or `--oracle PATH`, pass `--gate-group NAME` or `--oracle PATH` respectively.
For example, `make gate-full` normally forwards a set `ROMACS_GNU_ORACLE`
as an explicit override and exports `EMACS_TEST_TIMEOUT` even when empty.
Preserve those settings. For lint use `--binary HOST` to avoid changing
`ROMACS_TEST_BINARY` between commands.

Reuse covers the Rust stage only. The full workspace build unifies dependency
features across packages, which can differ from building one package alone.
Use ordinary `dev-check` to exercise individual package builds. A missing,
incompatible or insufficient receipt leaves the stage incomplete (exit 2)
without starting a fallback build. Source checks and selected Python tests
still run. Check ERT and required live harnesses separately.

For scaling run
`python3 crates/romacs-vm-gui/harness/scaling_live.py --binary BINARY --output OUTPUT`.
Choose `--mode batch` or `--mode gui` and `--only NAME ...`. With a frame-pointer
build, `--record` captures call graphs for overruns. The gate's `scaling`
test runs the batch probes.

Report selected, started and terminal results separately, including setup
refusals, assertion failures, timeouts and abnormal exits. SIGKILL alone
does not establish OOM. Reuse evidence only with identical relevant source,
binary, environment and check inputs. Record their identities and the
boundary exercised. A deliberate behavior change or better test can replace
an old test or reference answer. Record the reason and any remaining
compatibility limit. Fix missing dependencies and runtime failures first.
Never pin a source line number in a test. Identify declarations and forms
by their file and text.
