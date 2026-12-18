# Romacs

**An agent-native workspace built on an Emacs Lisp machine.**

[Install on Linux](#install) · [First steps](#first-steps) · [Benchmarks](#benchmarks) · [Build from source](#build-and-run) · [Find the code](ARCHITECTURE.md)

Ask Codex to review the changes you haven't saved yet. Keep editing while
the review streams into the next window. The chat is a buffer too. You and
the agent can inspect and change either buffer with Emacs Lisp.

Start a chat with `C-x C-a n`. Run Codex, Claude Code or `agy` in separate
Git worktrees and switch between them on the [agent board](doc/agents.org)
with `C-x C-a a`. Sessions survive a supervised editor restart.
[T3Code](https://github.com/pingdotgg/t3code) inspired the workflow.

![YouTube playing Mozart (Hardstyle Remix) beside the Romacs landing screen in a single frame](https://romacs.org/screenshots/romacs-intro.webp)

I see no reason why evaluating Lisp should interrupt Mozart.

`C-x o`

## Benchmarks

### Romacs vs other Emacsen

| Task | Romacs | GNU Emacs 32.0.50 |
| --- | ---: | ---: |
| `C-x C-f` in a directory of 5,000 files, per key | **34.5 ms** | 88.2 ms |
| Open `xdisp.c` (40,000 lines) | **23.0 ms** | 423 ms |
| Type a character in `xdisp.c` | **1.04 ms** | 15.4 ms |
| Scroll one screen in `xdisp.c` with `C-v` | **1.19 ms** | 1.95 ms |

Medians of three [GUI runs](doc/benchmarks.md#earlier-run-against-pinned-gnu-emacs)
with Romacs `f97cd95b4503`. Both editors used `fido-vertical` for file
completion and `c-ts-mode` for C.

In the 9,688 lines of [ORG-NEWS](doc/benchmarks.md#reviewing-agenda-changes-in-org-news), we
inserted a comment near the top of the file, jumped to an entry and moved
up to its Agenda heading. We repeated this for two more entries.

| Task | Romacs | GNU Emacs 31.1 | Neomacs 0.0.22 |
| --- | ---: | ---: | ---: |
| Three edits and three heading visits | **2.22 ms** | 3.16 ms | 3.43 ms |
| Revisit the headings without editing | 186 µs | **33 µs** | 98 µs |

One batch pass per row with Romacs `a2bcccb6d1b8`, excluding input and redisplay.

[How we measured, including the five large-input comparisons](doc/benchmarks.md)

### Typing while agents stream

Our [streaming benchmark](crates/romacs-vm-gui/harness/perfbench/headline.py)
opens two 1 MB chats side by side and types into one while both receive
replies in 100-byte chunks. The replies are synthetic so we can measure
the editor independently of the model.

## Install

You'll need Linux (x86_64 or aarch64), glibc 2.39 or newer, a Vulkan driver,
and a Wayland or X11 session.

```sh
curl -fsSL https://romacs.org/install.sh | bash
```

Run `romacs` to start. If your shell can't find it, run `~/.local/bin/romacs`.

**Windows users** — [@fatfingererr](https://github.com/fatfingererr) is working
on a [native Windows port of Romacs](https://github.com/fatfingererr/romacs-windows).
It's an independent downstream fork, currently in developer preview. Go check it out!

<details>
<summary>Installation details and uninstall instructions</summary>

The installer checks `SHA256SUMS` and installs under `~/.local`.
By default it asks before using `sudo` for missing tools, libraries
or Arch's optional `cef` package. The built-in browser needs CEF.
Use `--no-cef` to skip it or `--with-cef` to request it. If needed,
the installer downloads and verifies a user-local copy.

On aarch64, startup world images require a 47- or 48-bit VA kernel.
On kernels with fewer address bits, Romacs boots from source.

The installer links `romacs`, `romacs-mcp` (editor tools over stdio) and
`romacs-relay` (remote agent sessions) in `~/.local/bin`. The editor finds
`romacs-attach-tool` beside its binary. Installing starts no services.

To remove Romacs while keeping
your init file and data, run

```sh
curl -fsSL https://romacs.org/install.sh | bash -s -- --uninstall
```

</details>

## First steps

Open a project, start an agent, or pick an editing style on the welcome
screen. Tree-sitter, fuzzy completion, a terminal, and a PDF reader come
built in. If you're coming from GNU Emacs, some packages and parts of your
init file may need changes.

### Editing style

Romacs starts with **Enlightened (Emacs)**. On the welcome screen, press
`V` for **Evil (Vim)**, `H` for **Hybrid**, or `E` to return to Emacs. Clicking a
style works too. Each choice takes effect immediately and is saved for next time.
Both Vim styles are experimental. Press Space in Normal state to explore
the leader menu. In an agent chat,
press `i` to write and Escape twice to return to the transcript. Evil ships with
Romacs and works offline. See [editing styles and keymaps](doc/ui.org#vim-editing-with-evil)
for Hybrid, project shortcuts and custom bindings.

### A few things to try

- **Change Romacs while it runs.** Evaluate Emacs Lisp in a buffer, redefine
  a command, or call a shared library directly with `libffi`.
- **[Run Doom in a buffer](https://github.com/romacs-org/romacs-doom).**
  One Emacs Lisp file connects the game to Romacs through the
  [external surface protocol](doc/external-surfaces.org).

## Development

[How Romacs works](ARCHITECTURE.md) covers the Rust runtime, live images,
worker VMs, and GPU rendering.
You can also [trace a Lisp form through the VM](crates/romacs-vm/README.md)
or [run the tests](doc/testing.md).

`master` is the public development branch. For a stable build, use a
[tagged release](https://github.com/romacs-org/romacs/releases/latest).

Report bugs and propose changes in [GitHub Issues](https://github.com/romacs-org/romacs/issues).
Branch from `master` and open pull requests against it. I integrate changes
locally on `beta` and run that build myself before advancing `master`.
Your commits may be on `beta` for a while before they show up here.

## Build and run

On Linux with a Wayland or X11 session, install the Rust toolchain specified in
`rust-toolchain.toml` and the native dependencies in `nix/dependencies.nix`.

From the repository root:

```sh
tools/romacs
```

The launcher builds the editor and its companion programs. To build without
starting the editor, run `tools/build-release`.

To register this checkout with your desktop and show its icon in the dock,
run `python3 tools/install-desktop`. Keep the checkout in place while using
its launcher.

If you already have a launcher at `~/.local/bin/romacs` for an unpacked
build, `python3 tools/install-desktop --runtime DIR` registers its desktop
entry and icon without replacing the launcher. Pass a stable symlink to
the build as `DIR` to keep the icon in sync when switching builds.

See [NOTICE](NOTICE) for Romacs's relation to GNU Emacs.
