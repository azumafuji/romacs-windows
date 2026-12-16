<!-- perfbench-lead-begin -->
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

You folded 250,000 lines. Why should `C-n` care which ones are bold?

We ask where `invisible` changes and skip the whole fold in one go.

| What we timed | Romacs | GNU Emacs 31.1 | Neomacs 0.0.22 |
| --- | ---: | ---: | ---: |
| `next-line` 48 times across highlighted folds of 250,000 lines each | **326 µs** | 4.00 s · **12,273×** | 5.24 s · **16,079×** |
| Eglot’s Imenu callback on a prepared reply with 10 declarations from minified Shiki JS | **396 µs** | 2.65 s · **6,698×** | 4.43 s · **11,171×** |
| Jump between build log buttons 64 times across 100,000 `face` overlays | **457 µs** | 2.68 s · **5,861×** | 4.11 s · **8,980×** |
| Edit the summary and query a distant paragraph 3 times in Org (180,000 entries, no headings, warm) | **957 µs** | 8.03 s · **8,384×** | 8.06 s · **8,419×** |
| Jump to 64 known positions and read the column in a JSON log (4 ASCII lines, ≈16 MiB each, under load) | **148 µs** | 1.44 s · **9,774×** | 9.59 s · **65,002×** |

December 16, 2026. One pass per editor in prepared buffers, excluding
setup and display. Times cover the whole row. Multipliers divide each
editor’s unrounded time by ours.

And on screen? One `next-line` over a highlighted fold that size took
**7.82 ms** in Romacs, 112.83 ms in GNU and 16.47 ms in Neomacs
([median of five](doc/benchmarks.md#the-fold-on-screen), from key dispatch
to the first Wayland capture showing the cursor move).

[How we measured, and where we lost](doc/benchmarks.md#editing-at-scale)

<details>
<summary>Earlier run against pinned GNU Emacs 32.0.50</summary>

| | Romacs | GNU Emacs | |
| --- | ---: | ---: | ---: |
| Syntax parse a 40K-line C file (10 edits) | **594 µs** | 108 ms | **181×** |
| Open a 15 MB C header, UI freeze | **12.8 ms** | 1.84 s | **144×** |
| Fuzzy file-find across 5,000 files (`C-x C-f`) | **2.51 ms** | 88.2 ms | **35×** |
| Type a key in a 40K-line C file | **1.04 ms** | 15.4 ms | **15×** |
| Fontify a 40K-line C file | **303 ms** | 831 ms | **2.7×** |
| Open a 15 MB C header | **12.9 ms** | 1.9 s | **147×** |
| Open a 40K-line C file | **23 ms** | 423 ms | **18×** |

Full results, losses included: [doc/benchmarks.md](doc/benchmarks.md).

</details>
<!-- perfbench-lead-end -->

<details>
<summary>Remote editing vs. GNU TRAMP</summary>

Romacs uses `romacs-remote` over Tailscale, SSH, or containers, with a
Python 3 fallback. We measured against GNU TRAMP on a 1 ms LAN connection
over Tailscale and a 121 ms WAN connection over SSH.

| | Romacs | GNU TRAMP | |
| --- | ---: | ---: | ---: |
| Cold connect (LAN direct Tailscale) | **5.2 ms** | 1.11 s | **213×** |
| Cold connect (121 ms WAN, SSH) | **497 ms** | 6.44 s | **13×** |
| List `/etc` with attrs, LAN (uncached / cached) | **1.3 ms** / **170 µs** | 167 ms | **126×** / **982×** |
| Open 562 KB file, LAN (uncached / cached) | **13.2 ms** / **379 µs** | 318 ms | **24×** / **839×** |
| Open file or list `/etc`, 121 ms WAN (1 RTT / cached) | **122 ms** / **62 µs** | 1.28 s | **10×** / **20,600×** |
| 20× `file-attributes` (LAN / 121 ms WAN) | **140 µs** / **190 µs** | 33 ms / 151 ms | **235×** / **795×** |

</details>

<details>
<summary>Browser tasks vs. ChatGPT desktop, Playwright MCP, and Chrome DevTools MCP</summary>

<!-- agentbench-chatgpt-begin -->
### ChatGPT desktop

With the same model on both sides (GPT-6.2 Sol, high reasoning), an agent
using Romacs's browser finishes everyday web tasks such as shopping,
comparing prices and looking up opening hours, flights and trains about
**15% faster** than the ChatGPT desktop app's built-in browser, and reads
about half as much page text to do it.

| | ChatGPT desktop | Romacs |
| --- | ---: | ---: |
| Everyday tasks solved | 7/7 | 7/7 |
| Total time | 176 s | **147 s** |
| Time spent in browser tools | 70 s | **41 s** |
<!-- agentbench-chatgpt-end -->

<!-- agentbench-wins-begin -->
### Playwright MCP and Chrome DevTools MCP

Against the common browser tools for agents (Claude Opus 5.5), Romacs
solves the same tasks with about **30% fewer tool calls** and slightly
faster, while offering half as many tools.

Romacs also browses with no visible window and doesn't get blocked: libcef
renders its pages off-screen, so sites see an ordinary Chrome.  Run headless
to stay out of the way, Playwright and Chrome DevTools get turned away by
shops that block headless Chrome.

| | Romacs | Playwright MCP | Chrome DevTools MCP |
| --- | ---: | ---: | ---: |
| Tasks solved | 45/45 | 45/45 | 45/45 |
| Total time | **204 s** | 229 s | 231 s |
| Tool calls | **77** | 108 | 114 |

Method, per-task results and losses: [crates/romacs-vm-gui/harness/README.md](crates/romacs-vm-gui/harness/README.md).
<!-- agentbench-wins-end -->

</details>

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
