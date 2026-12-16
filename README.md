# Romacs

**An experiment in unconstrained personal computing.**

[Install on Linux](#install) · [First steps](#first-steps) · [Benchmarks](#comparison-with-similar-programs) · [Build from source](#build-and-run) · [Find the code](ARCHITECTURE.md)

![YouTube playing Mozart (Hardstyle Remix) beside the Romacs landing screen in a single frame](https://romacs.org/screenshots/romacs-intro.webp)

We want a computing environment where everything is live, everything is
programmable, and everything is yours to change.

We speak Emacs Lisp and inherited the hacker spirit of Emacs. GNU Emacs
compatibility is welcome, but it does not dictate our direction.

We want Mozart Hardstyle in a buffer. We want Elden Ring with `C-g` as dodge roll.

And we want it **obscenely fast**.

We want to push the limits of modern hardware, question every millisecond of
latency, and see just how much performance we can squeeze out of a fully
programmable environment. There is no such thing as fast enough.

> The pursuit of excellence does not need justification.
>
> — [Mitchell Hashimoto](https://x.com/mitchellh/status/2074225453217505494)

**Romacs is our attempt.**

## Comparison with similar programs

| Task                                | Workload                                             | Romacs (1×) |       GNU Emacs 31.1 |       Neomacs 0.0.22 |
| ----------------------------------- | ---------------------------------------------------- | ----------: | -------------------: | -------------------: |
| Skip a folded section               | 48 jumps, 250,000 highlighted lines per fold         |  **326 µs** | 4.00 s · **12,273×** | 5.24 s · **16,079×** |
| Build a JavaScript outline          | 10 symbols from a server reply, 19 MB minified file  |  **396 µs** |  2.65 s · **6,698×** | 4.43 s · **11,171×** |
| Jump between links                  | 64 jumps, 100,000 highlighted log lines              |  **457 µs** |  2.68 s · **5,861×** |  4.11 s · **8,980×** |
| Find an Org paragraph after editing | 3 edits, 180,000 paragraphs, no headings, warm cache |  **957 µs** |  8.03 s · **8,384×** |  8.06 s · **8,419×** |
| Check the cursor column             | 64 bookmarks, 16 MiB JSON lines, under load          |  **148 µs** |  1.44 s · **9,774×** | 9.59 s · **65,002×** |

[Full benchmarks](doc/benchmarks.md)

## Install

**Windows users** — [@fatfingererr](https://github.com/fatfingererr) is working
on a [native Windows port of Romacs](https://github.com/fatfingererr/romacs-windows).
It's an independent downstream fork, currently in developer preview. Go check it out!

You'll need Linux (x86_64 or aarch64), glibc 2.39 or newer, a Vulkan driver,
and a Wayland or X11 session.

```sh
curl -fsSL https://thanosapollo.org/romacs/install.sh | bash
```

Run `romacs` to start. If your shell can't find it, run `~/.local/bin/romacs`.

<details>
<summary>Installation details and uninstall instructions</summary>

The installer checks the download against `SHA256SUMS`, installs under
`~/.local`, and asks before using `sudo` to add missing system libraries.
On aarch64, startup world images require a 47- or 48-bit VA kernel.
On kernels with fewer address bits, Romacs boots from source.

The installer links `romacs`, `romacs-mcp` (editor tools over stdio) and
`romacs-relay` (remote agent sessions) in `~/.local/bin`. The editor finds
`romacs-attach-tool` beside its binary. Installing starts no services.

To remove Romacs while keeping
your init file and data, run

```sh
curl -fsSL https://thanosapollo.org/romacs/install.sh | bash -s -- --uninstall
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
- **Put agents to work.** Run Claude Code, Codex, or `agy` in separate Git
  worktrees. They can inspect buffers, run Lisp, and keep working across
  supervised restarts. [T3Code](https://github.com/pingdotgg/t3code) inspired
  the workflow.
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
