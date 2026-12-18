# Architecture

Romacs runs Emacs Lisp. Start with [Lisp](lisp/) for commands, modes and
user options. Rust implements the machine they run on. To follow an
expression from source to a result, [walk through the VM](crates/romacs-vm/README.md).

[Input and display](#input-and-display) · [Lisp machine](#lisp-machine) · [Editing](#editing) · [Sessions and processes](#sessions-and-processes) · [Agents and services](#agents-and-services) · [Tests and tools](#tests-and-tools)

## Bird's eye view

A key starts a [turn](crates/romacs-vm/src/park.rs) on the main VM. A
command, timer or window hook claims the buffers it writes. When it waits
for I/O, its turn parks off the native stack. Other turns can still edit
unrelated buffers. [Write claims](crates/romacs-core/src/claims.rs) keep
writers to the same buffer in order.

At the end of a turn the VM publishes an immutable frame. The host lays it
out and hands the scene to the render thread. The editor runs in a GPU
window on Wayland or X11. Use `--batch` for noninteractive work.

[Worker VMs](crates/romacs-vm/src/isolate.rs) run pure Lisp over frozen
snapshots. Local engines such as spelling and document rendering run in
Rust. Stateful services and foreign runtimes run in their own processes
over private Unix sockets. See [the service contract](CONTRACT.md).

## Where things are

Follow a row from left to right. Links to tests open the examples.
[Run one test](doc/testing.md) from the repository root.

### Input and display

| Change | Start here |
| --- | --- |
| Window events | [`romacs-vm-gui`](crates/romacs-vm-gui/src/main.rs) → [native events](crates/romacs-vm-gui/src/native.rs) → [keymaps](crates/romacs-vm/src/keymap.rs) and [commands](crates/romacs-vm/src/command.rs) |
| Key sequences | [Translation order](crates/romacs-vm/src/command_loop/keyremap.rs) → [replay and prefix help](crates/romacs-vm/src/command_loop/keyseq.rs) → [keyboard hooks](lisp/vm/keyboard.el) and [popup cards](lisp/romacs/ui/romacs-popup.el) · [`key_hint_cards`](crates/romacs-vm-gui/tests/menus.rs) |
| Windows and bars | [Window tree](crates/romacs-vm/src/window.rs), [frames](crates/romacs-vm/src/frame.rs), [mode line](crates/romacs-vm/src/display/mode_line.rs) |
| One frame | [`romacs-display-protocol`](crates/romacs-display-protocol/src/lib.rs) → [`romacs-layout-input`](crates/romacs-layout-input/src/lib.rs) → [`romacs-layout`](crates/romacs-layout/src/lib.rs) |
| Redraw | [Frame reuse](crates/romacs-layout/src/frame.rs) and [bar layout](crates/romacs-layout/src/bars.rs) · [rejected header and fresh layout tests](crates/romacs-layout/src/differential_tests.rs) |
| Drawing | [`romacs-scene`](crates/romacs-scene/src/lib.rs) → [render thread](crates/romacs-display-runtime/src/render_thread/) in [`romacs-display-runtime`](crates/romacs-display-runtime/src/lib.rs) → [`romacs-renderer-wgpu`](crates/romacs-renderer-wgpu/src/lib.rs) |
| Faces, themes and fonts | [`romacs-face`](crates/romacs-face/src/lib.rs), [`romacs-font`](crates/romacs-font/src/lib.rs), [`romacs-icon-font`](crates/romacs-icon-font/src/lib.rs) |
| Images and the logo | [`romacs-imaging`](crates/romacs-imaging/src/lib.rs), [`romacs-logo`](crates/romacs-logo/src/lib.rs), [assets](assets/) |
| 3D models | [`romacs-model`](crates/romacs-model/src/lib.rs) parses OBJ and fits the camera. [GPU rendering](crates/romacs-renderer-wgpu/src/model/) draws it. |
| [Surfaces from other processes](doc/external-surfaces.org) | [Frame records](crates/romacs-record/src/surface.rs) → [stream uploads](crates/romacs-display-runtime/src/external_frames.rs) and [`romacs-dmabuf`](crates/romacs-dmabuf/src/lib.rs) |

### Lisp machine

| Change | Start here |
| --- | --- |
| Machine state | [`romacs-vm`](crates/romacs-vm/src/lib.rs) owns the heap and editor state. [Construction](crates/romacs-vm/src/vm_init.rs) sets the defaults. |
| Evaluation | [Reader](crates/romacs-vm/src/reader/mod.rs) → [compiler](crates/romacs-vm/src/compile.rs) → [dispatch loop](crates/romacs-vm/src/threaded.rs) and [instructions](crates/romacs-vm/src/threaded/) |
| Lisp primitives | Search the Lisp name in [declarations by subject](crates/romacs-vm/src/prims/) or the [legacy registry](crates/romacs-vm/src/legacy_prim/registry.rs). |
| Calling Lisp from a primitive | [`Step::Call`](crates/romacs-vm/src/prim.rs) saves live values in [continuation registers](crates/romacs-vm/src/threaded/continuation.rs). See [sorting with a predicate](crates/romacs-vm/src/prims/leaf_sequences.rs) and [the moving GC test](crates/romacs-vm/src/threaded/register_tests.rs) named `a_continuation_keeps_its_layout_across_a_moving_collection`. |
| Native roots | [`romacs-brand`](crates/romacs-brand/src/lib.rs), [root frames](crates/romacs-vm/src/gc/roots.rs) and [rooting checks](crates/romacs-vm/tests/rooting_brand_rules.rs) |
| Memory | [`romacs-allocator`](crates/romacs-allocator/src/lib.rs), [heap tables](crates/romacs-vm/src/table.rs), [collector](crates/romacs-vm/src/gc.rs) and [tracing workers](crates/romacs-vm/src/gc_mark.rs) |
| Worker VMs | [`isolate-spawn`](lisp/vm/isolate.el), [snapshot handoff](crates/romacs-vm/src/isolate.rs), [worker](crates/romacs-vm-gui/src/isolate_worker.rs) |

### Editing

| Change | Start here |
| --- | --- |
| Buffer edits | [Buffer identity](crates/romacs-vm/src/buffer.rs), [text operations](crates/romacs-vm/src/text.rs), [insertion and deletion](crates/romacs-vm/src/insdel.rs) |
| Versioned text, markers, properties, overlays and undo | [`romacs-store`](crates/romacs-store/src/lib.rs) owns each buffer's contents. |
| Editor algorithms without Lisp | [`romacs-core`](crates/romacs-core/src/lib.rs) owns turn and wait types, claims and pure algorithms such as [sorting](crates/romacs-core/src/timsort.rs). |
| Lists and parentheses | [Scanning](crates/romacs-vm/src/syntax_scan.rs), [index](crates/romacs-vm/src/syntax_index.rs) and [edit tests](crates/romacs-vm/src/syntax_index/list_tests.rs) |
| Word motion | [Forward and backward scans](crates/romacs-vm/src/prim/leaf/word_motion.rs) → [cached gaps in syntax properties](crates/romacs-vm/src/store_val.rs) → [edit generation](crates/romacs-vm/src/text/edit.rs). See `word_motion_rechecks_cached_gaps_after_syntax_property_edits`. |
| Completion | [Typing interrupts completion](lisp/romacs/completion/romacs-complete.el). The [fzf style](lisp/romacs/completion/romacs-fzf.el) calls [native filtering](crates/romacs-vm/src/prims/fzf.rs) → [ranking](crates/romacs-core/src/fzf.rs) · [`a_stale_pass_stops`](crates/romacs-core/src/fzf/tests.rs) |
| Regular expressions and spelling | [`romacs-regex`](crates/romacs-regex/src/lib.rs), [dictionaries and the spell worker](crates/romacs-vm/src/spell/mod.rs) |
| Tree-sitter | [VM interface](crates/romacs-vm/src/treesit/mod.rs) and [`romacs-grammars`](crates/romacs-grammars/src/lib.rs) |
| HTML, XML and JSON | [Markup parsers](crates/romacs-core/src/markup/) → [Lisp conversion](crates/romacs-vm/src/prims/xml.rs), [`romacs-json`](crates/romacs-json/src/lib.rs) |
| PDF | [`romacs-documents`](crates/romacs-documents/src/lib.rs) |

### Sessions and processes

| Change | Start here |
| --- | --- |
| Startup | [Host](crates/romacs-vm-gui/src/startup.rs) → [loadup](crates/romacs-vm-gui/src/loadup.rs) → [Lisp load order](lisp/romacs/session/romacs-loadup-bootstrap.el) |
| World images | [Building a world](crates/romacs-vm-gui/src/world.rs), [`romacs-snapshot`](crates/romacs-snapshot/src/lib.rs) and [`romacs-snapshot-derive`](crates/romacs-snapshot-derive/src/lib.rs) |
| Restarting with open files | [Warm restart](lisp/romacs/session/restart/warm-restart.el) → [choosing text to carry](lisp/romacs/session/restart/warm-restart-capture.el) → [visiting and restoring files](lisp/romacs/session/restart/warm-restart-buffer.el) · [modified file and lock test](test/romacs/lisp/warm-restart-tests.el) |
| Crash recovery | [Writing checkpoints](lisp/romacs/session/restart/romacs-checkpoint-write.el) and [recovering one](lisp/romacs/session/restart/romacs-checkpoint.el) |
| Child processes and timers | [Process state](crates/romacs-vm/src/subprocess.rs), [timers](crates/romacs-vm-gui/src/timers.rs), [`romacs-keeper`](crates/romacs-keeper/src/lib.rs) for children and descriptors that survive restart |
| Process output | [Channel state](crates/romacs-vm/src/subprocess/channel.rs) → [reads and EOF](crates/romacs-vm/src/prim/leaf/process/io.rs) → [UTF-16 decoding and split surrogate tests](crates/romacs-vm/src/prim/leaf/coding_safe.rs) → [filters and sentinels](lisp/vm/subprocess.el) · [`process-read-carries-an-unfinished-character`](test/romacs/lisp/process-read-tests.el) |
| Process boundaries | [`romacs-record`](crates/romacs-record/src/lib.rs) for binary records. External services use the [registry](lisp/romacs/services/romacs-service-core.el), [client](lisp/romacs/services/romacs-service.el), [socket](lisp/romacs/services/romacs-service-socket.el), [keeper adapter](lisp/romacs/services/romacs-service-keeper.el) and [service UI](lisp/romacs/services/romacs-services-ui.el). |

### Agents and services

| Change | Start here |
| --- | --- |
| Find an agent session | [Session API](lisp/romacs/agents/romacs-agent-api.el) → [lookup](lisp/romacs/agents/session/romacs-agent-state.el) → [request IDs on disk](crates/romacs-vm/src/agent_log/rows.rs) · [reopen by request](test/romacs/lisp/romacs-agent-index-tests.el) · [API tests](test/romacs/lisp/romacs-agent-api-tests.el) · [directory map](lisp/romacs/agents/AGENTS.md) |
| Agent board | [Startup](lisp/romacs/agents/board/romacs-agent-board.el) → [commands](lisp/romacs/agents/board/romacs-agent-board-mode.el) → [rows and filters](lisp/romacs/agents/board/romacs-agent-board-view.el) · [board tests](test/romacs/lisp/romacs-agent-board-tests.el) |
| Send a prompt | [Draft](lisp/romacs/agents/chat/romacs-agent-log-draft.el) → [submit](lisp/romacs/agents/session/romacs-agent-submit.el) → [delivery](lisp/romacs/agents/session/romacs-agent-delivery.el) · [admission tests](test/romacs/lisp/romacs-agent-submit-admission-tests.el) |
| Display a reply | [Driver](lisp/romacs/agents/drivers/romacs-agent-drivers.el) → [session state](lisp/romacs/agents/session/romacs-agent-state.el) → [chat rendering](lisp/romacs/agents/chat/romacs-agent-log-render.el) · [transcript tests](test/romacs/lisp/romacs-agent-log-golden-tests.el) |
| Reconnect after a restart | [Supervisor](crates/romacs-mcp/src/host.rs) → [attach](lisp/romacs/agents/session/romacs-agent-attach.el) → [replay](lisp/romacs/agents/storage/romacs-agent-fold.el) · [transcript readers](crates/romacs-vm/src/agent_log/mod.rs) · [ring tests](test/romacs/lisp/romacs-agent-ring-tests.el) |
| Retry a tool call | [Relay](crates/romacs-mcp/src/reconnect/outcome.rs) → [saved results](lisp/romacs/agents/tools/romacs-agent-calls.el) · [outcome tests](test/romacs/lisp/romacs-agent-tools-outcome-tests.el) |
| Delegated work | [Task completion and wake rules](lisp/romacs/agents/tasks/romacs-agent-wake.el) → [queue order](lisp/romacs/agents/session/romacs-agent-queue.el) → [delivery rules](lisp/romacs/agents/session/romacs-agent-delivery.el) · [busy parent test](test/romacs/lisp/romacs-agent-delegate-tests.el) |
| Chat attachments | The [draft](lisp/romacs/agents/chat/romacs-agent-log-attach.el) inserts Markdown links. [Files in replies](lisp/romacs/agents/chat/romacs-agent-attachments.el) travel the other way. |
| File copies | The [attachment tray](lisp/romacs/agents/romacs-attach.el) owns temporary inputs. [Cancelling preparation](lisp/romacs/agents/romacs-attach-storage.el) stops helpers. [`romacs-attach`](crates/romacs-attach/src/store.rs) keeps published copies by content hash · [failed spawn test](test/romacs/lisp/romacs-attach-tests.el) |
| [Agent protocol](doc/agent-protocol.org) | [`romacs-mcp`](crates/romacs-mcp/src/main.rs) and [`romacs-relay`](crates/romacs-relay/src/main.rs) over a tailnet |
| Mail | [`romacs-mail`](crates/romacs-mail/src/lib.rs) indexes, searches, syncs and sends. [Lisp](lisp/mail/) owns the UI. |
| Remote files | [`romacs-remote-proto`](crates/romacs-remote-proto/src/lib.rs) for names and framing, [`romacs-remote`](crates/romacs-remote/src/lib.rs) for transport and caching, [Lisp](lisp/romacs/remote/) for commands |
| Browser | [`romacs-browser`](crates/romacs-browser/src/bin/romacs-browser/main.rs) alone loads libcef. [`romacs-browser-proto`](crates/romacs-browser-proto/src/lib.rs) owns records and runtime staging. |

### Tests and tools

- [Test commands](doc/testing.md) cover [Romacs ERT](test/romacs/lisp/),
  [primitive tests](test/romacs/src/), [Romacs tests](test/romacs/romacs-test/)
  and [bundled packages](test/packages/). The [GNU suite](test/gnu/) uses
  [`romacs-gnu-tests`](crates/romacs-gnu-tests/src/main.rs).
- [`romacs-infra`](crates/romacs-infra/src/lib.rs) isolates display tests.
  [`romacs-gui-oracle`](crates/romacs-gui-oracle/src/lib.rs) checks captures
  with [`romacs-test-fonts`](crates/romacs-test-fonts/src/lib.rs) fixtures.
  [`romacs-vm-test-build`](crates/romacs-vm-test-build/src/lib.rs) and
  [`romacs-vm-gui-test-build`](crates/romacs-vm-gui-test-build/src/lib.rs)
  collect integration tests at build time.
- [Bundled Lisp](lisp/bundled.json) lists runtime and package directories.
  [Upstream changes](tools/lisp-upstream), [pins](ledger/) and
  [deliberate differences](ledger/divergences/) track GNU compatibility.
- [Commands](tools/), [shared checks](tools/lib/) and [their tests](tools/tests/)
  live together. See [benchmark inputs](test/bench/), [runtime data](etc/),
  [packaging](nix/), [release tooling](tools/package-release) and [docs](doc/).

## Top level

Each top-level entry, and what it holds:

- `crates/`: the Rust packages, with upstream ones we carry patched under
  `crates/vendor/` (outside the workspace and our censuses); `lisp/`:
  Romacs's and GNU's Lisp; `etc/`: runtime data; `assets/`: fonts, icons,
  branding; `test/`: the test suites; `tools/`: commands and their modules;
  `ledger/`: decisions checks enforce; `doc/`: documentation; `nix/`:
  packaging; `lean/`: the Lake project for the Lean specs, whose sources sit
  beside their crate in `crates/romacs-store/lean/` and
  `crates/romacs-display-runtime/lean/`.
- `Cargo.toml` and `Cargo.lock`: the workspace; `.cargo/`: Cargo and
  cargo-deny configuration; `.config/`: nextest; `rust-toolchain.toml`.
- `flake.nix` and `flake.lock`: the toolchain and packages.
- `Makefile`: the gates and Lisp checks; `.github/`: CI.
- `.dir-locals.el`: the repository's Emacs directory-local settings.
- `.gitattributes`, `.gitignore`, `README.md`, `AGENTS.md`,
  `ARCHITECTURE.md`, `CONTRACT.md` (the service boundary contract),
  `COPYING`, `NOTICE`.

A new top-level entry is named here; `tools/lib/smells.py` fails while one is
not.

## Invariants

- `romacs-vm` reaches the display only through `romacs-display-protocol`,
  the snapshot types of `romacs-layout-input` and the host traits; it depends
  on no renderer, layout engine, font, video or webview crate.
- `romacs-display-protocol`, `romacs-layout-input`, `romacs-layout`,
  `romacs-face`, `romacs-font`, `romacs-model` and `romacs-regex` hold no
  evaluator and are tested without a VM.
- `test/gnu/test/` is byte-identical to GNU's test suite at the pin, less
  its declared exclusions; `tools/check-derived` verifies it.
- A deliberate difference from GNU is one file in `ledger/divergences/`.

## Cross-cutting concerns

- **Checks:** `tools/check-derived` (derived files, pins, the smell and unsafe
  ratchets, the Python tests), `make gate-small` and `make gate-full` (Rust),
  `make check` (Lisp). [Test commands](doc/testing.md) and [contributor rules](AGENTS.md).
- **Unsafe:** a `// SAFETY:` comment on every site; a new site declares
  itself with `UNSAFE(reason)`.
- [Source checks](tools/lib/smells.py) require [every Rust target](doc/testing.md#rust)
  to build without compiler or Clippy warnings, including pedantic lints.
- **GNU:** a source of behaviour, not of architecture.
- **Other languages:** the machine stays Rust and Emacs Lisp, one build with
  no foreign runtime. Another ecosystem (Pandoc, Python, the BEAM) comes in
  as an optional external service over a unix socket, or as a short C call
  through libffi (`crates/romacs-vm/src/foreign/`); Lisp stays the glue.
  `CONTRACT.md` is the contract such a service meets; the browser helper,
  the agent host, the keeper and `romacs-jabber` (Elixir/BEAM) are its working
  precedents.
