# Romacs

**An agent-native computing environment built on an Emacs Lisp machine.**

[Install on Linux](#install) · [First steps](#first-steps) · [Build from source](#build-and-run) · [Find the code](ARCHITECTURE.md)

I use Romacs to develop Romacs, manage my email, browse the web and study
medicine.

You choose the agent harness — Codex, Claude Code or `agy`. Romacs provides
the tools. Through the Model Context Protocol (MCP), agents can work
alongside you in the same applications.

## What can your agents do?

- **Study with you.** Open an anatomy atlas, rotate a 3D model, quiz you
  on the structures and turn the ones you missed into flashcards for
  spaced repetition with [Gnosis](doc/gnosis.org).
- **Read documents.** Search a PDF, inspect a figure and leave a note
  on the passage it illustrates.
- **Manage email.** Summarize a mailing list thread, read the attachments
  and draft a reply for you to review.
- **Browse the web.** Navigate pages, fill in forms and use web applications
  in the built-in browser.
- **Develop software.** Review unsaved changes in a buffer, run tests in
  a terminal and work in separate Git worktrees.
- **Work together.** Ask Claude Code to implement a change and delegate
  the review to Codex. Follow both conversations on the agent board.
- **Extend Romacs.** Inspect the running system, redefine a command or
  write a new one in Emacs Lisp.

![YouTube playing Mozart (Hardstyle Remix) beside the Romacs landing screen in a single frame](https://romacs.org/screenshots/romacs-intro.webp)

I see no reason why evaluating Lisp should interrupt Mozart.

`C-x o`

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

Press `C-x C-a a` to open the [agent board](doc/agents.org), then `c` to
start a session with your preferred harness. If you're new to Emacs,
`C-x C-a a` means `Ctrl+x`, `Ctrl+a`, then `a` on its own.

Try this as your first message.

> I'm new to Romacs. Show me around, explain what you can do and help me
> configure Romacs for the way I work.

Your agent can inspect your configuration, demonstrate features and
customize the running system with you. Press `C-x C-a a` to return to the
board and pick up any conversation. You can switch harnesses mid-task
and resume sessions after a supervised restart.

[T3Code](https://github.com/pingdotgg/t3code) inspired the agent workflow.

<details>
<summary>Editing styles (Emacs, Evil and Hybrid)</summary>

Romacs starts with **Enlightened (Emacs)**. On the welcome screen, press
`V` for **Evil (Vim)**, `H` for **Hybrid**, or `E` to return to Emacs. Clicking a
style works too. Each choice takes effect immediately and is saved for next time.
Both Vim styles are experimental. Press Space in Normal state to explore
the leader menu. In an agent chat,
press `i` to write and Escape twice to return to the transcript. Evil ships with
Romacs and works offline. See [editing styles and keymaps](doc/ui.org#vim-editing-with-evil)
for Hybrid, project shortcuts and custom bindings.

If you're coming from GNU Emacs, some packages and parts of your init file
may need changes.

</details>

### A few things to try

- **Change Romacs while it runs.** Evaluate Emacs Lisp in a buffer, redefine
  a command, or call a shared library directly with `libffi`.
- **[Run Doom in a buffer](https://github.com/romacs-org/romacs-doom).**
  One Emacs Lisp file connects the game to Romacs through the
  [external surface protocol](doc/external-surfaces.org).

## Development

[How Romacs works](ARCHITECTURE.md) covers the Rust runtime, live images,
worker VMs, and GPU rendering.
You can also [trace a Lisp form through the VM](crates/romacs-vm/README.md),
[run the tests](doc/testing.md) or [read the benchmarks](doc/benchmarks.md).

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
