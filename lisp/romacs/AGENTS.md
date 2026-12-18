# lisp/romacs

Standalone Romacs Emacs Lisp subsystems, listed in `lisp/bundled.json`.
GNU files and GNU-specific extensions stay beside upstream under `lisp/`;
`lisp/vm/` holds VM helpers and `lisp/packages/` holds bundled third-party
packages.

## Boundary

- `lisp/bundled.json` is the single layout owner for load paths, autoload
  scans, lint ownership and census tools. Every directory holding `.el` files
  under `lisp/romacs/` appears in `directories`; never place loose `.el` files
  directly under `lisp/` or `lisp/romacs/`.
- Domains:
  - `lisp/romacs/agents/`: agent sessions, chat, board, drivers, MCP, tools.
  - `lisp/romacs/browser/`: CEF browser views and bridges.
  - `lisp/romacs/compat/`: GNU primitive and loadup adaptations (`romacs-follow`,
    `romacs-absent`, `romacs-frame`, `romacs-keymap`, etc.).
  - `lisp/romacs/completion/`: completion UI, fzf, orderless, commands.
  - `lisp/romacs/documents/`: document viewer and outline/notes.
  - `lisp/romacs/editing/`: workspace editing, Dired, find-file, fontify, save;
    `lisp/romacs/editing/treesit/` for tree-sitter helpers.
  - `lisp/romacs/evil/`: Evil defaults, leader, views, editing-style.
  - `lisp/romacs/graphics/`: GPU/WGSL/3D model modes and helpers.
  - `lisp/romacs/lean/`: Lean 4 mode, toolchain, goal view and input method.
  - `lisp/romacs/pass/`: password-store and auth-source integration.
  - `lisp/romacs/remote/`: remote file transport commands and UI.
  - `lisp/romacs/search/`: ripgrep/search sessions and floater.
  - `lisp/romacs/services/`: external service client, socket, keeper and UI.
  - `lisp/romacs/session/`: startup, loadup bootstrap, autoload scan, defaults;
    `lisp/romacs/session/live/` for live updates; `lisp/romacs/session/restart/`
    for warm restart and crash checkpoints.
  - `lisp/romacs/terminal/`: embedded terminal emulator UI.
  - `lisp/romacs/ui/`: chrome, layers, floaters, popups, lists, in-buffer kit;
    `lisp/romacs/ui/icons/`, `lisp/romacs/ui/menus/`, `lisp/romacs/ui/themes/`.

## Contracts

- Subsystem boundary is the first domain under `lisp/romacs/` (e.g. `ui`,
  `agents`, `session`): sibling subdirectories share one subsystem, while
  `--` internals stay private across domains (`tools/romacs-lint`).
- Adding or moving a directory under `lisp/romacs/` requires updating
  `lisp/bundled.json` and checking `tools/tests/test_lisp_layout.py`.
