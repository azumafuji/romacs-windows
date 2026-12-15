# Romacs for Windows

A native Windows port of [Romacs](https://github.com/romacs-org/romacs), the
Lisp machine in Rust with Emacs Lisp as its runtime.  The same evaluator,
collector, GPU display and agent orchestration as on Linux, built with MSVC
and running on Windows itself, with no WSL, MSYS2 or Cygwin at run time.  This
is a downstream fork: Romacs is developed upstream, on Linux.  It is a
developer preview, so nothing is released yet, and whatever Linux Romacs has
that Windows does not have yet is marked **TBD**.

- **Native Windows editor.**  `romacs-vm-gui.exe` opens a `winit` window and
  draws through `wgpu` on Vulkan from its own render thread, finds fonts in
  the Windows font folders with CJK fallback, and takes the Microsoft IME's
  composition, the clipboard and the mouse.  Files are saved under Windows's
  own rules, with their ACLs, locks and backups kept.
- **Emacs Lisp runtime.**  The evaluator, collector, reader and compiler are
  Linux's, the reader and compiler made to grow Windows's smaller native
  stack as they nest.  GNU's loadup reaches all 132 of its load sites, and the
  core Lisp suite agrees with Linux Romacs on 2,532 of 2,536 cases.
- **Composable syntax engine.**  The tree-sitter grammars are linked into the
  executable and parse natively, as on Linux: `c-ts-mode` and its kin need no
  DLL.
- **Processes and agents.**  Lisp's asynchronous processes run natively
  through Romacs's own select, channels and sentinels.  Romacs's own agent
  sessions run Claude Code and Codex, with `romacs-agent-host` as the
  editor's child over stdio.
- **Live image.**  TBD.  World snapshots and session images need mappings at
  fixed addresses that the port does not make yet, so every start loads GNU's
  Lisp from source: 1.5 s for `-Q --batch` and 2.0 s to an idle window,
  against GNU's 0.19 s and 0.41 s.
- **Isolated worker VMs.**  TBD.  On Linux worker VMs start from a shared
  file heap; Windows has neither yet, so parses, searches and loads run on the
  main VM.
- **Direct C FFI.**  Built on `libffi`, and libraries load without searching
  `PATH` or the current directory; Lisp's foreign-call tests have not been run
  on Windows yet.

For Romacs's design and repository layout, see
[ARCHITECTURE.md](ARCHITECTURE.md).

## Comparison with similar programs on Windows

### GNU Emacs and Neomacs

The official GNU Emacs 31.1 for Windows (natively compiled) and Neomacs
0.0.22's Windows build, on the same pinned inputs and through the same Lisp as
upstream's Linux figures.  Romacs on Windows still loads its Lisp from source:
no compiled store and no world image yet.

| | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Syntax parse a 40K-line C file (10 edits) | **610 µs** | 258 ms | 53.5 ms | **423×** | **88×** |
| Open a 15 MB C header, UI freeze | **36.7 ms** | 820 ms | 911 ms | **22×** | **25×** |
| Fuzzy file-find across 5,000 files (`C-x C-f`) | **4.09 ms** | 282 ms | 284 ms | **69×** | **70×** |
| Type a key in a 40K-line C file | **1.77 ms** | 28.9 ms | 29.2 ms | **16×** | **16×** |
| Fontify a 40K-line C file | **367 ms** | 695 ms | 782 ms | **1.9×** | **2.1×** |
| Open a 15 MB C header | **37.1 ms** | 898 ms | 963 ms | **24×** | **26×** |
| Open a 40K-line C file | **47.9 ms** | 528 ms | 532 ms | **11×** | **11×** |

File-find compares Romacs's own completion with `fido-vertical-mode`, as
upstream's table does.  Measured on a 12th Gen Intel Core i7-12700H laptop,
median of 3 runs, wall time only (Windows has no `perf`), each engine with its
own `gc-cons-threshold` as upstream measures; with every engine's at Romacs's
128 MiB, the table's batch rows stay within noise.  Romacs still loses
where its missing world image shows: 1.5 s to run `-Q --batch` against GNU's
0.19 s, and 2.0 s to an idle window against GNU's 0.41 s.  The run also found
long loops of Lisp loaded from source that overflow the stack of Romacs's
evaluator thread on Windows; those rows have no Romacs figure.

Full results, losses and TBDs included:
[doc/benchmarks-windows.md](doc/benchmarks-windows.md).  Upstream's Linux
figures: [doc/benchmarks.md](doc/benchmarks.md).

#### TRAMP

TBD.  `romacs-remote`, upstream's multiplexed replacement for GNU TRAMP's
shell scraping, refuses to connect on Windows for now.  Its manager, cache and
requests are the same code as on Linux, but its transports (SSH, containers,
direct Tailscale) are not ported yet.

### T3Code

Romacs's built-in agent orchestration is heavily inspired by
[T3Code](https://github.com/pingdotgg/t3code).  Like T3Code, Romacs works as
an ADE by wrapping existing agent harnesses (Claude Code, Codex, `agy`) rather
than replacing them with a custom agent loop.

On Windows:

- **Works.**  `romacs-agent-start`, the chat, approvals, interrupt, stop,
  resume and fork, the journal and its replay, and the agent board, with real
  Claude Code and Codex sessions.  `romacs-agent-host` runs as the editor's
  child and speaks the same attach, write and note lines over its stdin and
  stdout (`CONTRACT.md`'s child supervision), so a session ends with the
  editor.
- **TBD.**  Sessions that outlive the editor (`romacs-keeper`), the MCP relay
  that gives harnesses Romacs's own tools (`romacs-mcp`), and delegation
  across worktrees: each needs the local sockets Windows does not have in
  Romacs yet.

### ChatGPT desktop, Playwright MCP and Chrome DevTools MCP

TBD.  The browser, `romacs-browser` and its `libcef`, is not built on Windows
yet, so the agent benchmarks upstream runs against these have no Windows
figures.

## Install

TBD.  No Windows package is released yet.  The installer and the portable zip
will be published on the [download page](https://fatfingererr.github.io/romacs-windows/),
with their checksums and signature.  For Linux, see upstream's README.

## Build and run

The port lives on the `windows/gui-bringup` branch; `windows/master` follows
upstream.  You need Windows 10 or 11 on x64 with a Vulkan driver, and:

- Visual Studio 2022 Build Tools with the C++ workload and the Windows SDK;
- `rustup`, which installs the toolchain `rust-toolchain.toml` pins;
- MSYS2 in `C:\msys64` with `mingw-w64-ucrt-x86_64-make` and `pkg-config`,
  for jemalloc's `configure`, a shell script (MSVC compiles the library
  itself);
- FreeType built with MSVC, found through a `freetype2.pc`.  A script for this
  step is TBD.

Clone with LF line endings, which the build checks:

```powershell
git clone -c core.autocrlf=false --branch windows/gui-bringup https://github.com/fatfingererr/romacs-windows
```

Then, from PowerShell rather than Git Bash, whose `link` hides MSVC's, with
MSYS2 at the end of `PATH`:

```powershell
$env:Path = "$env:Path;C:\msys64\ucrt64\bin;C:\msys64\usr\bin"
$env:PKG_CONFIG_LIBDIR = 'C:\path\to\freetype\lib\pkgconfig'
cargo build --release --locked -p romacs-vm-gui --target x86_64-pc-windows-msvc
target\x86_64-pc-windows-msvc\release\romacs-vm-gui.exe --loadup
```

The executable finds its Lisp in the checkout it was built from.  Without
`--loadup` it opens Romacs's own workspace instead of GNU's loadup.

See [NOTICE](NOTICE) for Romacs's relation to GNU Emacs.
