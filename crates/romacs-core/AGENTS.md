# crates/romacs-core

The editor core: the turn, wait and claim types `romacs-vm`'s command loop parks and resumes turns with, and pure editor modules split out of `romacs-vm`.

## Boundary

- Give each subsystem its own small state and pure transitions. Pass only
  the data it needs. Compose subsystems where the command loop runs.
- Safe Rust: `#![forbid(unsafe_code)]`, and every leaf moved in from `romacs-vm` stays under it. No micro-crates: leaves are modules here.
- Never depends on `romacs-vm` (`cargo tree -p romacs-core`). Editor objects appear as ids (`BufferId`, `TurnId`); the VM keeps its Lisp values.

## Contracts

- A turn runs until it ends (`Step::Done`) or parks at a `Wait`, holding its claims; a `Woke` resumes it.
- `Claims::claim` is the write path: one writer turn per buffer, held until the turn ends; other writers queue in order and get `Busy`. An indirect buffer is claimed through its base.

## Tests

- `cargo test --offline -p romacs-core` runs the `claims`, `bidi` and `window_geometry` unit tests; `cargo test --offline -p romacs-vm --test parked_turns` drives parked turns through the VM.
- `cargo test --offline -p romacs-vm --test bidi_paragraph` checks `current-bidi-paragraph-direction` against pinned GNU.
