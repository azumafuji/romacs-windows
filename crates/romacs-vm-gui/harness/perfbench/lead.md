# Romacs

![YouTube playing Mozart (Hardstyle Remix) beside the Romacs landing screen in a single frame](https://romacs.org/screenshots/romacs-intro.webp)

A Lisp machine in Rust with a Smalltalk-style live image: isolated worker VMs,
decoupled GPU rendering, direct C FFI, and native agent orchestration.  Ready
out of the box — tree-sitter, fuzzy completion, embedded terminal, PDF reader,
themes, and agents work on first launch.

- **Live image.**  World snapshots, atomic session images, and live Lisp
  updates carry buffers, windows, histories, and running sessions across
  supervised restarts — closer to a Pharo image than a cold-boot text editor.
- **Isolated worker VMs.**  Message-passing isolates run parses, searches,
  syncs, and background loads over frozen snapshots off the main VM.
- **Composable syntax engine.**  Monoidal rope syntax summaries skip untouched
  text on edits; tree-sitter queries compile and match natively in Rust.
- **Direct C FFI.**  Call any shared library straight from Lisp via `libffi`,
  with no C glue required.
- **Decoupled GPU display & agents.**  Immutable frame snapshots hand off to a
  dedicated `wgpu` render thread; Claude, Codex, and multi-agent sessions live
  inside the machine with every buffer, window, and process open to Lisp and
  MCP.
- **Emacs Lisp runtime.**  Programmable top to bottom in Emacs Lisp and held to
  the GNU test suite — existing packages and init files carry over if you have
  them.

Yes, [Doom runs in a Romacs buffer](https://github.com/romacs-org/romacs-doom).
The game runs in a separate C process, with one Emacs Lisp file connecting
it to Romacs through the [external surface protocol](doc/external-surfaces.org).

For a full overview of Romacs's design and repository layout, see
[ARCHITECTURE.md](ARCHITECTURE.md).

## Comparison with similar programs

### GNU Emacs

The OG Emacs.  Romacs brings ~15× faster key input, 100×+ faster syntax
parsing, GPU rendering, isolated worker VMs, and a complete out-of-the-box
setup.  It also gives you real freedom to modify the machine as you wish:
direct `libffi` binds any shared library or external program straight from
Lisp, with no module gatekeeping deciding what software you are allowed to run.

| | Romacs | GNU Emacs | |
| --- | ---: | ---: | ---: |
| Syntax parse a 40K-line C file (10 edits) | **{{syntax-xdisp-ts-romacs}}** | {{syntax-xdisp-ts-gnu}} | **{{syntax-xdisp-ts-speedup}}** |
| Open a {{open-big-size}} C header, UI freeze | **{{open-big-block-romacs}}** | {{open-big-block-gnu}} | **{{open-big-block-speedup}}** |
| Fuzzy file-find across 5,000 files (`C-x C-f`) | **{{findfile-5000-romacs}}** | {{findfile-5000-gnu}} | **{{findfile-5000-speedup}}** |
| Type a key in a 40K-line C file | **{{key-xdisp-ts-romacs}}** | {{key-xdisp-ts-gnu}} | **{{key-xdisp-ts-speedup}}** |
| Fontify a 40K-line C file | **{{fontify-xdisp-ts-romacs}}** | {{fontify-xdisp-ts-gnu}} | **{{fontify-xdisp-ts-speedup}}** |
| Open a {{open-big-size}} C header | **{{open-big-romacs}}** | {{open-big-gnu}} | **{{open-big-speedup}}** |
| Open a 40K-line C file | **{{open-xdisp-romacs}}** | {{open-xdisp-gnu}} | **{{open-xdisp-speedup}}** |

Full results, losses included: [doc/benchmarks.md](doc/benchmarks.md).
