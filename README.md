# Romacs

An agent-native computing environment built on an Emacs Lisp machine written in Rust.

[About Romacs](https://romacs.org/about) shows how agents work together,
how I use Romacs to study medicine and how you can extend it while it runs.

## Install

You'll need Linux (x86_64 or aarch64), glibc 2.39 or newer, a Vulkan driver
and a Wayland or X11 session.

```sh
curl -fsSL https://romacs.org/install.sh | bash
```

Run `romacs` to start. If your shell can't find it, run `~/.local/bin/romacs`.

[Installation details, desktop setup and more](doc/getting-started.md)

## Romacs 101

On the welcome screen, press `a` to start an agent session or `f` to open a file.
Choose your [editing style](doc/getting-started.md#editing-styles) with
`E` for Emacs (the default), `V` for Vim or `H` for Hybrid.

With the default bindings, `C-x C-a a` means Ctrl+x, Ctrl+a, then a on its own.

- Open a file with `C-x C-f` and save it with `C-x C-s`.
- Open the [agent board](doc/agents.org) with `C-x C-a a`, then press `c`
  to start a session. Choose a harness and ask your agent to show you around.
- Press `C-h k` followed by a key or key sequence to find out what it does.

## Development

On Linux, install the Rust toolchain specified in
[`rust-toolchain.toml`](rust-toolchain.toml) and the native dependencies
listed in [`nix/dependencies.nix`](nix/dependencies.nix).

Run `tools/romacs` from the repository root to build and start Romacs.
Use `tools/build-release` to build without launching it.

Branch from `master` and open pull requests against it. I test changes
locally on `beta` before they reach `master`.

[Architecture](ARCHITECTURE.md) · [Testing](doc/testing.md) · [Benchmarks](doc/benchmarks.md) ·
[Issues](https://github.com/romacs-org/romacs/issues) · [GNU Emacs and Romacs](NOTICE)
