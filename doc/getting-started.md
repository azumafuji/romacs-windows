# Getting started with Romacs

## Installation on Linux

[Install and start Romacs](../README.md#install).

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

## Desktop integration

To register a source checkout with your desktop and show its icon in the dock,
run `python3 tools/install-desktop` from the repository root. Keep the checkout
in place while using its launcher.

If you already have a launcher at `~/.local/bin/romacs` for an unpacked
build, `python3 tools/install-desktop --runtime DIR` registers its desktop
entry and icon without replacing the launcher. Pass a stable symlink to
the build as `DIR` to keep the icon in sync when switching builds.

## Uninstall

To remove Romacs while keeping your init file and data, run

```sh
curl -fsSL https://romacs.org/install.sh | bash -s -- --uninstall
```

## Windows

[@fatfingererr](https://github.com/fatfingererr) is working
on a [native Windows port of Romacs](https://github.com/fatfingererr/romacs-windows).
It's an independent downstream fork, currently in developer preview. Go check it out!

## Your first agent session

Press `C-x C-a a` to open the [agent board](agents.org), then `c` to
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

## Editing styles

Romacs starts with **Enlightened (Emacs)**. On the welcome screen, press
`V` for **Evil (Vim)**, `H` for **Hybrid**, or `E` to return to Emacs. Clicking a
style works too. Each choice takes effect immediately and is saved for next time.
Both Vim styles are experimental. Press Space in Normal state to explore
the leader menu. In an agent chat,
press `i` to write and Escape twice to return to the transcript. Evil ships with
Romacs and works offline. See [editing styles and keymaps](ui.org#vim-editing-with-evil)
for Hybrid, project shortcuts and custom bindings.

If you're coming from GNU Emacs, some packages and parts of your init file
may need changes.

## A few things to try

- **Change Romacs while it runs.** Evaluate Emacs Lisp in a buffer, redefine
  a command, or call a shared library directly with `libffi`.
- **[Run Doom in a buffer](https://github.com/romacs-org/romacs-doom).**
  One Emacs Lisp file connects the game to Romacs through the
  [external surface protocol](external-surfaces.org).
