# Romacs

Romacs is a Lisp machine. Rust implements memory, collection, evaluation,
loading, processes and the display and input host. Emacs Lisp runs the
machine. People and agents can inspect and change it through Lisp. Editing
is one application.

Start with [the code map](ARCHITECTURE.md). Read the `AGENTS.md` files above
the paths you touch. `python3 tools/lib/agents_md.py notes` finds them for
your branch, as does `romacs_dev_guide` given a worktree.

## Before editing

- Questions, explanations and reviews are read-only unless changes are
  requested. For a build or fix, make focused edits, check and review them,
  then land signed commits on local `beta` unless asked to hold.
- Clear `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` before Git operations.
  Inspect identity, status and relevant diffs. Preserve other work, live
  sessions and personal data. Keep plans, logs and experiments outside the tree.
- The maintainer's main checkout stays detached at `beta`. Never edit it.
  Start a branch in its own worktree from `beta`. One writer per checkout.
  Contributors branch from `master`, the public development branch.
- Push, publication, activation, service restarts and real mail need explicit
  authorization. Before changing the live session, verify
  `git merge-base --is-ancestor REV beta` and use the landed files or build.
  Keep all earlier tests isolated.

## What must keep working

- Elisp observes a sequential execution, even with concurrency. No Lisp data
  races. Only an explicit change to this rule with a compelling overall win
  could weaken that guarantee.
- The main VM owns every live buffer. Turns hold FIFO write claims across
  waits. A blocking host call, process wait or redisplay can admit another
  turn. Guard shared globals where a real interleaving breaks them.
- The render thread draws immutable snapshots. Worker VMs run pure Lisp over
  snapshots and return results to the main VM at batch boundaries. Keep
  stateful protocols, PTYs, foreign runtimes and crash-prone services out of
  process. See `CONTRACT.md`. A stalled or crashed peer cannot take down Romacs.
- Support Wayland and X11 equally, and `--batch` for noninteractive work.
  There is no TTY frontend to design, test or measure. The terminal emulator
  follows Alacritty. Only pinned GNU may run `-nw` as an oracle when a GUI
  comparison is impossible. Report that use.
- The user owns the machine. Let users, their init and their agents attempt
  operations. Report failures. Preserve working behavior and user data.

## Where code belongs

- Keep one mechanism per job. Follow the actual caller through its next
  failure. Reuse an existing owner, remove the superseded path and check
  dynamic callers before deleting code. Make agent operations discoverable
  and composable from Lisp with structured results and clear errors.
- Lisp owns commands, policy, hooks and customization. Use GNU Lisp where
  it supplies the behavior. Keep the API packages observe. Replace obsolete
  internals when a better implementation exists and real packages still work.
  A shim keeps old callers working without preserving the defect.
- Bundled Lisp, installed packages and user init files use the same loading,
  compilation, image, worker and option mechanisms. Keep bootstrap differences
  explicit. Preserve object identity for data Lisp holds, mutates or compares
  with `eq`.
- Rust owns native loops over keys, edits, frames, chunks and items. Read
  options once. Keep process bytes, JSON, files, rows and matches native
  until Lisp asks for one. Avoid per-item calls back into Lisp.
- One job per function, about 30 lines. Pure helpers take narrow inputs and
  return values or transitions. Keep effects and `&mut Vm` at the edges.
  Use an enum for coupled flags. Put pure helpers inside an existing crate.
  A new crate needs a real dependency or ownership boundary.
- Prefer safe APIs in `Cargo.lock` such as rustix, memmap2, libloading and
  tree-sitter. Confine unavoidable unsafe code to one small safe wrapper per
  module. Immediately above each new site put `// SAFETY:` with the proof and
  `UNSAFE(reason)` explaining why no safe dependency covers it.
- Branches never edit shared counters, ledgers, baselines or bars. Compute
  checks from source or read trunk records. Record observable differences
  from pinned GNU by ID in `ledger/divergences/`. For a Rust/Lisp contract
  change add a fragment as in `lisp/vm/AGENTS.md`.
- Keep generated output out of Git. Build into `OUT_DIR`, compute in Lisp at
  load time with keyed inputs, or derive at check time. Imported sources and
  pinned GNU recordings stay beside their recorders. Put workspace members
  under `crates/` and name every top-level entry in `ARCHITECTURE.md`.
- Keep all Rust targets free of compiler and Clippy warnings, including
  `clippy::pedantic`. Run `python3 tools/check-derived` to check the workspace.
- `tools/lib/smells.py` compares source against the merge-base with
  `ROMACS_BASE` (default `beta`). No new or growing files over 800 lines or
  functions over 40 Lisp or 50 Rust code lines. Respect the unsafe, unused,
  primitive, generated, unwrap and unfinished-work checks. Explain deliberate
  exceptions where they occur (`#[expect(lint, reason = "...")]`, `TODO(#N)`
  or `SMELL(kind): reason`).

## Cost

- A main VM block over a second, a native loop quit cannot reach
  (`native_poll`) or pauses growing with session history are defects. Measure
  instructions and CPU time under load alongside wall time.
- Improve complexity first (at least as good as GNU), then incremental work,
  visible work first, then parallelism. Index growing collections. Mark
  changes dirty and recompute derived state once per batch in dependency order.
- Parallelize independent work when it pays for dispatch and merging.
  Native workers touch no Lisp state. Keep the main VM interruptible.
  Verify large-input scaling and ordinary `perkey` costs.
- New collection owners need a probe in
  `crates/romacs-vm-gui/harness/scaling/probes/`. Fix an overrun or record
  `:known` with a ticket. Never raise a budget or switch a failing probe to
  `:slope`. For constant work use the measured residual slope plus a justified
  margin. See `doc/performance.org`.
- Measure structural and performance claims on the development machine.
  Exercise shared runtime changes across the Lisp corpus and everyday editing,
  file visits, minibuffer, project, Dired, VC, search, help, shells and Org.

## Checks

From the repository root use the prepared environment, keeping HOME and
Cargo settings. Never enter `nix develop`. If Cargo is unavailable, ask the
maintainer for the prepared environment. Use the pinned GNU oracle and mirror.
Keep `ROMACS_GNU_SOURCE` explicit in isolated homes. Never substitute PATH's
Emacs. See [test commands and evidence](doc/testing.md) for selectors and costs.

1. Reproduce the observable failure at its owner. Run a focused Rust test,
   actual Lisp or an isolated native UI journey. Check existing callers too.
   For ERT follow an assertion through its handler, backtrace, printed
   summary and exit status. Broaden for GC, evaluation, loading, protocol,
   lifecycle and other shared behavior. Name forms by file and text in
   tests. Never pin a source line number.
2. During edits use a named test or `make quick`. Set `BASE=REV` for stacked
   branches. Build only the host needed and reuse it for Lisp edits via
   `ROMACS_TEST_BINARY`. Use `make gate-small` for affected Rust checks,
   `make check-MODULE` for one Lisp module and `python3 tools/check-derived`
   for source, ratchet and Python checks.
3. Inspect the diff and affected records. Give a fresh read-only reviewer
   the exact nontrivial candidate. Freeze the combined tree for final
   acceptance, `make gate-full` for Rust and `make check` for Lisp.
   Documentation alone needs reference and consistency checks.
4. Keep display tests serial unless qualified otherwise. Budget nested workers
   and run one gate per group. Zero matches, interruptions and missing results
   are incomplete. Investigate failures, correct them and rerun affected checks.
   Never hide a failure with a skip, stub, exclusion, weaker test or lucky retry.

## Landing

- Sign focused commits with only owned paths staged and the original
  environment restored. Neither `beta` nor `master` takes direct commits
  or moves backward. Merge current `beta` into your branch. Preserve external
  PR commits when integrating on a local branch.
- For a landing or promotion that changes only the root `README.md`, review
  the diff and check references. Skip builds, tests, dev-check and the full
  gate. Check the entire diff from the destination tip (`beta` for landing,
  `master` for promotion). Keep the usual signing, authorization and ref checks.
- For other landings run `python3 tools/dev-check` or `romacs_dev_check`. Fix
  findings and complete skipped stages. Verify the frozen tree and receipts.
  If the tip moved, merge and recheck. Advance with the expected old tip,
  then verify ancestry and the main checkout.

  ```sh
  git update-ref refs/heads/beta CHECKED_REV OLD_BETA
  ```

- Report what changed, what ran, results and limits. After landing, inspect
  `tools/worktree-prune DIR` before `tools/worktree-prune --apply DIR` for
  your finished worktrees. It ignores build outputs and other ignored files.
- Track public work in romacs-org/romacs GitHub Issues. For completed work
  put `Closes romacs-org/romacs#N` on its own line. For partial work say
  "part of romacs-org/romacs#N". Only completed Tracker issues take
  `Closes romacs#N`. Keep the namespaces separate. For GNU idioms that fail
  here, file `agent-friction` with the form, expected and actual behavior.
- In a new maintainer clone create `beta` from `master` before `tools/git-setup`.
  Promotion and release each require explicit authorization. Unless the
  promotion is README-only as defined above, run `python3 tools/gate full`
  on frozen `beta` and verify the receipt. Always verify both tips, then
  fast-forward master with the expected old tip.

  ```sh
  ROMACS_LAND=1 git update-ref refs/heads/master CHECKED_REV OLD_MASTER
  ```

  Push only `master` to the canonical remote and verify the GitHub mirror.
  To release, verify the workspace version on checked `master`, sign the
  matching version tag and push that tag explicitly to GitHub. A v* tag
  triggers release.

## Local instructions

Keep repository rules here and subsystem rules in the nearest `AGENTS.md`.
Start a module file with a heading giving its root-relative directory and
a short description. Use Boundary, Contracts, Tests, Traps and Decisions
only as needed. Aim for 40 lines, maximum 60. Move shared rules up and avoid
repetition. Name real root-relative paths, targets and harnesses in backticks.
Upper-case words like `FILE`, `PACKAGE`, `TARGET`, `MODULE`, `EXPR`, `BINARY`,
`NAME` and `OUTPUT` are placeholders. `python3 tools/lib/agents_md.py list`
finds all files and `python3 tools/lib/agents_md.py check` checks them.

- No tracked path has a name Windows cannot hold: one fails Git for Windows's
  whole checkout. `tools/tests/test_windows_paths.py` guards against the
  common ones; it does not prove a checkout works.
