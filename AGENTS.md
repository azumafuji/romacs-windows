# Romacs

Romacs is a Lisp machine emulator written in Rust, with Emacs Lisp as its
runtime, and with first-class support for agents. People and agents should be
able to inspect, program, and reshape the whole machine through Lisp. Editing
is one application of the machine.

Rust emulates the machine: object memory and collection, the evaluator, loading,
processes, and the display and input host. Elisp is its runtime: GNU's Lisp
corpus and Romacs's own Lisp run on it as programs, and Lisp should carry
commands, policy, composition, and customization wherever practical. Broad GNU
Elisp compatibility provides useful programs and semantics; it does not require
copying GNU Emacs's internal architecture.

Romacs is a GPU-rendered GUI program, plus `--batch` for noninteractive runs.
It supports Wayland and X11 equally: a GUI feature works on both, never on one
with the other as a fallback.
It has no TTY frontend: `romacs -nw` and GNU's `emacs -nw` or `--terminal`
display are not supported and are not planned. Don't design, test, or
measure for a text-terminal display. Romacs *contains* a terminal emulator
(`romacs-term`, which keeps Alacritty's behaviour); it is not itself a terminal
program. Pinned GNU may be run `-nw` as an oracle when no GUI comparison is
possible; say so where you do.

## Ownership and sequential semantics

- Elisp's sequential semantics is the machine's guarantee, and its concurrency is
  built on it. Any mechanism that runs Lisp concurrently keeps it: what runs is
  indistinguishable from some sequential order a Lisp programmer could have
  written, and Lisp never observes a data race. Weakening the guarantee is a
  change to this rule, never a trade one design makes on its own, and only for a
  design that wins by a wide margin on everything else.
- Every live editor buffer belongs to the main VM (`crates/romacs-store` holds
  its versioned text, markers, properties and overlays). Concurrency is split
  across four layers rather than splitting live buffers across forked Elisp VMs:
  1. **Main VM — parked turns and per-buffer write claims**
     (`crates/romacs-vm/src/park.rs`, `crates/romacs-core/src/claims.rs`,
     `crates/romacs-vm/src/turn_claims.rs`): commands, ripe timers and
     window-change runs park off the native stack at I/O waits, holding write
     claims on the buffers they mutate; other turns writing the same buffer wait
     in FIFO order, while unrelated buffers stay responsive.
  2. **Display / render thread** (`crates/romacs-display-runtime`,
     `crates/romacs-renderer-wgpu`): uploads glyphs and composites immutable
     frame snapshots off the VM thread after the evaluator lays them out.
  3. **Pooled worker VMs (`isolate-spawn`)** (`crates/romacs-vm/src/isolate.rs`,
     `lisp/vm/isolate.el`): pure-Elisp CPU batch work over immutable buffer
     snapshots (`doc/performance.org`), returning results for the main VM to
     apply at batch boundaries.
  4. **Native Rust engines and out-of-process services** (`CONTRACT.md`):
     always-present local engines live in Rust (mail, documents, spell), while
     stateful protocols, PTY/terminal emulation, crash-prone runtimes and
     foreign ecosystems (browser/CEF, terminal helper, agent host, keeper,
     Elixir/BEAM services) run out of process over private `AF_UNIX` sockets.
- A turn can interleave with other turns at a wait, including a blocking host
  call (`HOST(block)`). GNU threads yield in `accept-process-output`
  (process.c:5567 and 5830), and `call-process` can run redisplay Lisp while it
  waits (callproc.c:902). Guard a shared global when a real interleaving breaks
  it.
- A slow or crashing service or worker never takes the rest of Romacs with it,
  and a stall is a defect: a block of the main VM past a second, a Rust loop
  that quit cannot reach (`native_poll`), a pause whose cost grows with the
  session's history. Measure a stall in instructions and CPU time under load,
  not in wall time alone.

## Where a rule goes

- A rule that holds across the repository goes in this file.
- A rule about one subsystem (its boundary, its contracts, how to test it, its
  traps, its local decisions) goes in that subsystem's own `AGENTS.md`, beside
  its code, and never here. Read the ones over the paths you touch:
  `python3 tools/lib/agents_md.py notes` prints them for a branch, and so does
  the MCP tool `romacs_dev_guide` given a worktree.
- A module's file opens with `# ` and its directory from the root (as
  `# crates/romacs-vm`), then says in a line or two what the module is. Its
  sections, each only when it has something to say: `## Boundary` (what it owns
  and what it may not touch), `## Contracts` (what its callers rely on),
  `## Tests` (the commands that check a change to it), `## Traps` (what has
  bitten), `## Decisions` (what was decided here, and why).
- It stays short, about 40 lines and at most 60, and repeats nothing of this
  file. A rule that comes to hold for two modules moves here.
- What a file names in backticks must exist: a path from the repository root, a
  make target, a package's test target, a live harness. An upper-case word is a
  placeholder. `python3 tools/lib/agents_md.py check` holds every file to it,
  and `python3 tools/dev-check` runs that.
- No list of the module files is kept: `python3 tools/lib/agents_md.py list`
  prints them.

## Development

- Branches never edit shared counters, ledgers, baselines or bars. Add
  fragments for Rust/Lisp contract changes as in `lisp/vm/AGENTS.md`.
  Generate checks from source or read trunk-owned records.

- Optimize for useful capabilities, easy modification, and a short feedback loop.
- For a build or fix, make focused edits, check and review them, then land
  signed commits on local `beta` unless the user asks to hold the work.
  Questions, explanations, and reviews remain read-only unless changes are
  requested.
- In Lisp the user sees, use faces, not bare strings: mode-line and status text
  in named faces that inherit theme faces.
- Key hints: UI text names commands, never keys. A hint line, header, message,
  empty state or popup label never spells a key; the key is resolved live in
  the buffer that shows it, from its active keymaps, in `help-key-binding`.
  Use `romacs-key-hints` (from `lisp/ui/romacs-key-hint.el`) for a line of
  commands, its labels from the keymap-popup descriptions, and
  `romacs-key-hint` or `substitute-command-keys` with a bare `\\[COMMAND]`
  for a sentence. Name a map (`\\<MAP>`) only when that map, not the
  buffer's, is the one active (a transient or text-property map). A command that only makes sense in a mode
  declares it (`(interactive nil some-mode)`), so `M-x` lists what applies.
- Romacs's own Lisp passes `tools/romacs-lint` with no new finding: Romacs loads
  each touched file and holds what it names to what the machine defines (functions
  and their argument counts, free and unused variables), and the check's Lisp tier
  holds a file to its base. A `declare-function` is for a function the file does
  not load, and must be true: it names the library that defines the function, or
  a primitive's Rust file. What a caller should know of a function is put on the
  function, beside the better path's definition, and the lint tells each caller:
  `(put 'FUNCTION 'romacs-lint-hint "...")`.
- Every public definition and every command in Romacs's own Lisp (as
  `lisp/bundled.json` lays it out) has a docstring that says what its body
  does, read from the body, not guessed from the name; the lint holds new ones
  to it.
- Ask the machine what it offers before writing Lisp for it: `(romacs-dev-guide
  "QUERY")`, or the MCP tool `romacs_dev_guide`, describes a function (a
  primitive's effect class and Rust file, what callers are told of it) or
  finds the functions whose name or docstring has the query's words.
- Make operations discoverable, queryable, and composable from Lisp. Agent
  interfaces should expose meaningful state, structured results, and clear errors.
- Prefer small functions and existing owners. Reuse GNU Lisp when it supplies the
  behavior; implement missing runtime substrate in its existing Rust module.
- Data Rust makes and Rust uses never becomes Lisp: process bytes, JSON, file
  text, rows and matches stay in Rust until Lisp asks for one, and then it gets
  that one. Lisp chooses, Rust carries out: what runs per key, edit, frame,
  chunk or item is native and reads its options once, while commands, modes,
  hooks and whatever a user changes live stay Lisp. Move a whole piece of work:
  a native loop that calls Lisp for each item costs more than the Lisp loop.
  What packages hold, mutate or compare with `eq` stays a Lisp object.
- A function does one job, in about 30 lines, as the functional-programming
  guide says: pure helpers decide, effects stay at the edge, data is explicit.
  The smells ratchet holds Romacs's own Lisp and the workspace's non-test Rust to it
  (`tools/lib/lisp_functions.py`, `tools/lib/rust_functions.py`).
- Pass narrow data, not `&mut Vm`: new pure logic takes only the values or
  sub-structs it needs and returns explicit values or transitions; only the thin
  primitive or shell touches `&mut Vm`. Model coupled flags as an `enum`, not
  independent booleans.
- A new crate needs a real dependency or ownership boundary (such as
  `crates/romacs-store`), not just a pure helper file: pure helpers live as
  `Vm`-free modules inside an existing crate.
- Reach for a safe API before `unsafe`. A new unsafe site needs a stated
  reason, in its comment or its module's doc, that no crate in `Cargo.lock`
  covers the call safely: rustix for system calls, memmap2 for mappings,
  libloading for libraries, the tree-sitter crate for parse trees. Keep what
  remains in one small safe wrapper per module.
- Every new `unsafe` carries a `// SAFETY:` comment on the line directly above
  the keyword, and declares itself there with `UNSAFE(reason)`: the stated
  reason above. The smells ratchet (below) holds the workspace's undeclared and
  undocumented sites to the merge-base's; `tools/lib/unsafe_census.py` says
  what counts.
- In `crates/romacs-vm/src`, a field, enum or alias that puts a cell or lock
  (`Cell`, `RefCell`, `Mutex`, `OnceLock`, ...) around what it holds carries
  `// CELL(Class)` in the comment lines directly above it: what the collector
  must know of it, `Plain` when it holds no Lisp value. The classes are `Behind`'s
  in `crates/romacs-vm/tests/no_remote_references.rs`, which checks each.
- Every VM field and heap `Object` variant declares its collector class
  directly above it with `// GC_CLASS(Class)`. A table entry type with a
  public field carries `// GC_PUBLIC: reason` above the type. The ownership
  check derives entry types from the tables and their payload enums.
- A call that can collect or reenter Lisp without taking `brand::Gc` has
  `// REENTRY(callee, class): reason` directly above its call line. The
  reason says how any live values stay rooted, as checked by
  `crates/romacs-vm/tests/reentry_sites.rs`.
- A host query or effect (files, environment, clocks, processes) outside
  `crates/romacs-vm/src/host.rs` carries `// HOST(API, CLASS): reason` in the
  comment lines directly above it, with exactly one CLASS; a classless
  `// HOST(API)` only fences the VM's own state or an import. Each function
  host.rs gives the workspace, and each descriptor, standard-stream or process
  operation outside it, carries `// HOST(CLASS): reason`. CLASS is one of
  `block` (may wait on an outside peer), `escape` (seen outside, or any host
  write with no logged inverse), `acquisition` (makes a resource), `take`
  (consumes input without waiting), `logged-inverse` (a host write the VM can
  undo) or `pure` (a query). The `host_boundary_lint` test checks each.
- The render thread takes its time from the frame: a `FrameSample`, an
  `EventTime` or a `FutureDeadline`. A raw clock read there (`Instant::now()`,
  `.elapsed()`) carries `// CLOCK: reason` in the comment lines directly above
  it; the `time_discipline` test checks each.
- No generated file is committed. A file a tool of ours makes from the
  repository's sources is made where it is consumed: a build script writes it
  into `OUT_DIR` for the binary or a test target to include, Lisp computes it
  as it loads (a world build keys what it read), a check computes its ledger.
  Committed copies conflict on every merge of two branches that each change
  their sources. Recordings of pinned GNU and imports from outside
  sources are not made from the repository: they stay committed, beside
  their recorder. `tools/lib/generated_files.py` (run by
  `tools/check-derived`) fails while git tracks a known generator's output.
- No test pins a source line number. Name a declaration by its file and a
  form by its text: a line moves whenever anything above it changes.
- `tools/lib/smells.py` (also run by `tools/check-derived`) counts the
  smells: `allow(dead_code|unused*)`, TODO/FIXME, non-test Rust and Romacs's own Lisp files over 800 lines (none may grow),
  unsafe sites, every rustc and Clippy pedantic warning by lint, tracked files
  that say a tool wrote them, primitives declared outside `crates/romacs-vm/src/prims/` or
  through lib.rs's own enum, Romacs's own Lisp functions over 40 code lines and the
  workspace's non-test Rust functions over 50, none of which may grow, and that
  Rust's `unwrap()`/`expect(` calls and undocumented unsafe sites (`tools/dev-check`
  runs that part). It holds the workspace's totals to the merge-base
  with the trunk (`ROMACS_BASE`, default `beta`), both counted from the trees:
  a total above the merge-base's fails, a drop needs no record, and nothing
  is stored. A deliberate new instance is declared where it occurs, and is
  not counted: `#[expect(lint, reason = "...")]` for a lint or an allow
  (rustc warns once it no longer fires), `TODO(#N)` naming its tracker issue,
  `UNSAFE(reason)` beside a SAFETY comment, and
  `SMELL(long-file|primitive|generated|long-function): reason` for the rest. Every
  top-level entry is named in `ARCHITECTURE.md`'s Top level section, and
  every workspace member lives under `crates/`.
- Follow the real consumer through its next failing form. Close a related
  dependency path end to end before expanding into unrelated primitives.
- Keep bootstrap regimes and compatibility adaptations explicit. Preserve promised
  representation boundaries and provide intentional introspection APIs.
- Treat GNU Lisp as a source of behavior, not of architecture. Keep the Elisp API
  real packages observe; replace an implementation whose design is platform or era
  baggage (tty/termcap, per-window-system backend dispatch, charset-era MULE, byte
  code in data files, startup rituals) with an API-compatible one in the subsystem's directory of `lisp/`, and
  record it as a file named by its ID in `ledger/divergences/`. Keeping a
  mechanism because GNU has it is museum-keeping; deleting one because GNU has
  it is vandalism. Replace it when a better mechanism exists and real packages
  still work.
- `lisp/` is ours, one tree by subsystem. GNU's files keep GNU's paths and are edited
  like any other; nothing pins them. Take GNU's later changes by reading
  `tools/lisp-upstream digest` and porting what helps (`port`); a port a package can
  observe is a divergence until the oracle binary is rebuilt past it. The pinned GNU
  binary stays the behaviour oracle. After changing autoload cookies or autoloaded
  definitions outside Romacs's runtime files, run `tools/lisp-loaddefs`.
- Lisp from `lisp/`, a user's init file and a package they install are one kind of
  code, as in GNU: every mechanism (loading, the compile store, worlds and images,
  worker VMs, options) serves them the same way. A path only `lisp/` can take is a
  design defect; fix the mechanism rather than add an exception.
- The machine belongs to its user. Never fence, sandbox or refuse what a user, their
  init or their agents do on their own machine "for safety": capture and report a
  failure, never prevent the attempt.
- A compatibility shim exists so old code does not error; it never preserves the
  defect beneath it.
- Keep one mechanism per job. A second mechanism for the same job is debt, even
  when both are new: one scheduler, one quit path, one busy tracker.
- When a mechanism moves to Rust, keep the policy users customize reachable from
  Lisp.
- Back structural and performance claims with measurements on the development
  machine.
- Judge the machine as a whole. Measure runtime and representation work on
  corpus workloads (loading `lisp/`, GNU's Lisp and Romacs's, the GNU ERT suites) and on
  general use (find-file and the minibuffer, project commands, dired, vc,
  search, help, shells, org and text editing), not on one user's configuration
  or one package.
- Keep working behavior and user data intact while improving the machine.
- Derived state is recomputed at batch boundaries, not per item. Mutations
  mark state dirty; expensive derivations (face realisation, display
  mirroring, layout, chrome refresh) run once per command, redisplay, or
  theme switch. Hot primitives index rather than scan growing collections.
  Every new collection-holding subsystem adds a scaling probe, one file under
  `crates/romacs-vm-gui/harness/scaling/probes/`. A probe over its exponent
  budget is fixed, or carries `:known` with a ticket. Raising its budget is
  not a fix. A probe whose claim is that N costs nothing is held by `:slope`
  (instructions per unit of N a step) instead, its budget the measured residue
  with a margin and the reason written beside the probe; turning a failing
  probe into a slope probe is not a fix either.
- Attack cost in this order: complexity (never worse than GNU's; pick the
  textbook structure: interval trees, ropes, indexes, dependency graphs),
  then incremental work (recompute only what a change dirties, in dependency
  order), then laziness (visible region first), then parallelism.
- Parallelize work that is independent and larger than its dispatch and
  merge cost. Pure Rust work over independent data runs data-parallel inside
  its primitive, touching no Lisp state. Lisp work that can leave the main VM
  runs in worker VMs over buffer snapshots, its results applied at a batch
  boundary; the main VM stays interruptible.
- A parallel path proves itself twice: a scaling probe on large inputs, and
  perkey on ordinary ones (no per-key regression from dispatch).
- `doc/performance.org` collects the practices behind these rules: measuring
  slow keys, what runs on the main VM and in worker VMs, handing results
  over, and bounding the main VM's own work.
- When Elisp behaves differently from what GNU would do, or a GNU idiom breaks
  (for example a synchronous process wait), file a tracker issue labelled
  `agent-friction`: what you expected, what Romacs did, and the form.

## Testing loop

1. Define the observable behavior and reproduce the failure at the boundary that
   owns it. Use a focused Rust test for a runtime defect, actual Lisp execution for
   a language behavior, and an isolated native journey for a UI change.
2. During edits, run the smallest relevant target or test selector. Build only the
   required host, then reuse its binary for Lisp-only edits. Do not rebuild the workspace
   or run the full GNU corpus after every small change.
3. Test cohesive paths together. For ERT, an assertion must reach its handler,
   backtrace, printer, summary, and process status. A primitive test alone does not
   prove its caller works. Run affected existing callers before the expensive gate.
4. Broaden checks when the change crosses an ownership boundary, affects shared
   runtime behavior, or reveals another failure. GC, evaluation, loading, protocol,
   and lifecycle changes need evidence for the relevant interactions.
5. Before final verification, inspect the diff, update affected ledgers,
   pass focused checks, and obtain fresh read-only review for nontrivial
   changes. Freeze the candidate before running the required full project gate.
6. Reserve the full gate for the final combined candidate. Rerun affected checks
   after a correction; do not repeatedly gate unchanged inputs or rerun failures
   until a lucky pass appears. Documentation-only changes need reference and
   consistency checks, not a runtime rebuild.

## Existing commands

Run commands directly from the repository root in the prepared project
environment. Keep your HOME and Cargo environment. Never enter `nix develop`
for a toolchain. If `cargo` is not on PATH, ask the maintainer for the
prepared environment. The acceptance gate owns its isolated test homes and
runs one gate per lane group. Use worktrees when parallel writers need
isolation; ordinary development does not need a lane registry.

Use the configured pinned GNU oracle and mirror. Retain an explicit
`ROMACS_GNU_SOURCE` when tests isolate HOME, and never substitute PATH's Emacs for
the pinned oracle.

The gates, small and whole for each side:

- During edits, `make quick` selects Python suites, lints runtime Lisp and
  runs unit targets of changed Rust crates and directly affected test files.
  Use `BASE=REV` to narrow the diff. For Lisp, point `ROMACS_TEST_BINARY`
  at a prebuilt host. This gives focused feedback only.
  An empty or unmapped selection is incomplete. Use a named test or the
  small gate for those changes.
- Rust, small: `make gate-small`. The Rust tests the change since beta, or since
  `BASE=REV`, can reach (and the structural rules when any Rust test is reached):
  one map from paths to tests and harnesses, `tools/lib/impact.py` (tools/AGENTS.md).
  A change it cannot map runs everything, so give a branch of a branch its real base.
- Rust, whole: `make gate-full`, for the final combined candidate.
- Lisp, one module: `make check-MODULE`.
- Lisp, whole: `make check`.

The other commands:

- Focused runtime checks: `cargo test --profile gate --locked --offline -p romacs-vm --test TARGET`, optionally followed by `-- TEST_NAME --exact`.
- romacs-vm's and romacs-vm-gui's whole suites: each `tests/FILE.rs` is also the module `FILE` of one
  test target, `all` (`crates/PACKAGE/tests/all/`; romacs-vm's files that boot GNU's Lisp are in `gnu`), so a
  check builds one executable, not one a file. The gates build and run what
  `python3 tools/lib/test_modules.py targets PACKAGE` prints, and a test is `FILE::TEST_NAME` there. `all`
  lists the directory's files when it builds; a file that cannot be a module is named, with its reason, in
  `crates/PACKAGE/tests/all/standalone.txt`. A test that runs itself again in a child names itself with
  `crates/romacs-vm/tests/support/own_test.rs`.
- Fast development checks: `python3 tools/dev-loop PACKAGE --test TARGET`,
  optionally with `-E 'test(NAME)'`. Without `--test`, it selects library tests.
  `--list` shows selection without building; `--jobs` and `--threads` bound work.
  It preserves `CARGO_TARGET_DIR` and defaults to `dev-fast`. Use `--profile gate`
  for compute-heavy GNU loading and oracle tests, with the same focused selectors.
- Lisp lint on a prebuilt or installed host: `python3 tools/romacs-lint FILE ...`,
  what the change adds since its merge-base with beta. `--all` shows older findings
  too, `--binary` names the host; an installed host answers in about a second.
- Romacs's own `romacs-test` files (`romacs-deftest`, in `test/romacs/romacs-test/`)
  on a prebuilt host: `python3 tools/test-elisp`. Its `--test`, `--match`, file
  arguments, and `--core` (the bare VM) support smaller checks. ERT files run with
  `tools/test-ert`.
- Bundled packages' real ERT suites on a prebuilt host, as GNU's `make check`:
  `make check`, `make check-expensive`, `make check-all`, `make check-MODULE`
  (`make check-list` names the modules: a package like `gnosis`, or one library),
  with `SELECTOR=`, `TEST_FILES=`, `EMACS_TEST_TIMEOUT=` (seconds per file) and `JOBS=`.
  Each file runs in a fresh process with a private HOME. Set `ROMACS_TEST_BINARY`
  or use `CARGO_TARGET_DIR`'s gate build. `--logs DIR` on `tools/test-ert` keeps
  each file's output. Lisp edits take effect without a rebuild. `make check-runner`
  checks the runner itself against pinned GNU.
- ERT report/parser checks: `python3 -m unittest discover -s test/gnu/tests -p test_ert_report.py`.
- Real GNU ERT execution: `python3 test/gnu/run.py run --harness real --bootstrap ert --ert-adapter romacs-batch --bin BINARY --out OUTPUT FILE ...`.
- Scaling probes: `python3 crates/romacs-vm-gui/harness/scaling_live.py --binary BINARY --output OUTPUT`,
  optionally `--mode batch|gui`, `--only NAME ...`, and `--record`. `--record`
  writes call graphs for probes over budget; give it a frame-pointer build. The
  gate runs the batch probes (`romacs-vm-gui` test `scaling`).
- Untracked generated files, source validation, the smells ratchet and the Python unit tests: `python3 tools/check-derived`.
  It runs every tracked `test_*.py`/`*_test.py` that no Rust test owns (`tools/lib/python_tests.py`).
- Combined verification: `python3 tools/gate focused 'EXPR'`, then
  `python3 tools/gate full` for final acceptance. Inspect `--help` and select
  resource bounds for the current machine. Defaults scale up to eight VM and
  four display workers, capped at 34G (`--mem`). Use `--display-threads 1` for
  serial graphics. Full runs with four or more VM workers lend two to batch
  tests in the display suite. Supply the pinned GNU executable
  with `--oracle` when the gate's isolated environment needs it. One gate of a
  lane group runs at a time.
  Add `--staged` to verify the index snapshot while preserving unrelated
  unstaged and untracked work. The gate binds evidence to its frozen Git tree;
  a temporary commit or a clean checkout is not needed.

`PACKAGE`, `TARGET`, `TEST_NAME`, `NAME`, `BINARY`, `OUTPUT`, `FILE`, and `EXPR` are placeholders.
Inspect the current commands and relevant tests rather than inventing another
runner.

## Test cost and evidence

- Budget the complete process fan-out: outer test concurrency multiplied by each
  test's internal workers, alongside display and compiler work. More workers can
  make cold startup slower and trigger timeouts.
- Keep display tests serial unless another configuration has been qualified.
- Before launching a broad check, know its selection and approximate cost. The GNU
  suite run creates fresh VMs and repeats source bootstrap for each file;
  the full corpus is an acceptance check, not an edit loop.
- Investigate unexpectedly slow checks by separating build, bootstrap, and body
  execution. Measure before increasing deadlines or adding caching or worker
  machinery. Preserve isolation of mutable Lisp state.
- Reuse evidence only for the same relevant source, binary, environment, and check
  inputs. Record exact identities and the boundary actually exercised.
- Distinguish setup refusals, assertion failures, timeouts, and abnormal exits.
  A SIGKILL alone does not establish OOM or host disturbance.
- Keep selected, started, and terminal results separate. Zero selection,
  interruption, missing completion, and unexpected failure must not become success.
- Keep real GNU ERT, the reduced mini harness, and Romacs Lisp tests distinct.
  A reduced scoreboard is not proof that GNU ERT executed the bodies.
- GNU's tests served to reach parity; they now serve the project. Change or retire
  a test, a reference answer or a floor when the behavior it measures is deliberately
  replaced or a better test covers it, and record the reason. Fix missing dependencies
  and runtime behavior first: never use stubs, skipped load forms, swallowed errors,
  new exclusions, or weaker assertions to hide a failure. Document intentional
  adaptations and remaining compatibility limits.

## Working safely

- Inspect Git identity, status, and relevant diffs before editing. Clear ambient
  `GIT_DIR`, `GIT_WORK_TREE`, and `GIT_INDEX_FILE` overrides before Git operations.
- Keep one writer per checkout. Give independent writers isolated worktrees and
  reviewers an exact candidate with read-only authority.
- Preserve unrelated edits, live sessions, and personal data. Use isolated test
  environments; restore your environment before signing commits.
- Keep plans, logs, receipts, and temporary experiments outside the source tree.
- Finish verified, reviewed work with focused signed local commits. Stage only
  owned paths. Push, publication, activation, service restarts, and real mail
  require explicit authorization.
- Before loading Romacs changes into the user's session or switching their
  live build, verify the revision with `git merge-base --is-ancestor REV beta`.
  Use the landed files or a build of that revision. Keep worktree edits and
  pre-landing tests in isolated sessions.
- Report what changed, what actually ran, its result, and any remaining limit.

## Landing work

- `master` is public development and the base for external pull requests.
  `beta` is the maintainer's integration and daily-driver branch. Keep personal
  patches elsewhere. In a new maintainer clone, create `beta` from `master`
  before running `tools/git-setup`. Contributors branch from `master`.
- Never commit directly to either branch. Both move forward only. Integrate
  external PR heads locally on a branch from `beta`, preserving their commits.
  Review and run the affected checks before landing on `beta`.
- Promotion and release are separate, each requiring explicit authorization.
  For promotion, run `python3 tools/gate full` on the exact frozen `beta` tree,
  check the receipt, then fast-forward `master` with
  ROMACS_LAND=1 git update-ref refs/heads/master CHECKED_REV OLD_MASTER.
  Push only `master` to GitHub. If either branch moved, recheck the candidate.
  The reference-transaction hook in `tools/hooks/` enforces the local moves.
- To release, verify the workspace version on the checked `master` commit,
  sign a matching version tag and push that tag explicitly. A push of a
  tag matching v* triggers the release workflow.
- The main checkout is parked at `beta`'s commit (detached) and never edited;
  the hook moves it along with `beta`. Work on your own branch in its own
  worktree, started from `beta`, and merge `beta` in as it moves. When your
  work has landed, `tools/worktree-prune --apply DIR` removes your worktrees
  under DIR and their branches.
- Before landing, run `python3 tools/dev-check` (the MCP tool `romacs_dev_check`
  in a Romacs session): the merge forecast with `beta`, tracked generated files,
  the lint of the Lisp the branch touches, and the Rust tests the change can reach
  (`tools/lib/impact.py`), each finding with its fix.
- To land, with signed commits: merge `beta` into the branch, run the dev-check,
  fix what fails, then move `beta` forward to the branch with `git update-ref`
  (giving `beta`'s old commit, so a moved `beta` refuses).
- Work is tracked as issues in the tracker's `romacs` repository. A commit
  that finishes issue N, or the merge that lands it, carries a line holding
  only `Closes romacs#N` (`Fixes` and `Resolves` also work, and one line may
  name several issues); the push of `beta` closes the issue and records that
  commit. A slice that leaves the issue open names it in prose, "part of
  romacs#N", which closes nothing. Close by hand only what no commit finishes:
  not planned, a duplicate, or no longer reproducible, with the reason.
