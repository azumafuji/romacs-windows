# lean

The Lake project for the Lean specs of the core's pure algorithms: one model,
its proofs and an oracle per algorithm, the sources beside their crate.

## Boundary

- One `lean_lib` per crate, its `srcDir` the crate's `lean/` directory
  (`crates/romacs-store/lean/`, `crates/romacs-display-runtime/lean/` or
  `crates/romacs-layout/lean/`).
  Normal Rust builds and tests have no dependency on Lean.
- `.lake` holds builds and packages and is never tracked: make it a symlink
  to a directory on a disk with room before the first build. Fetch Mathlib's
  builds with `lake exe cache get`, never build it from source.

## Contracts

- A model transcribes the Rust it specifies and imports no proof, so an
  oracle built from it stays small.

## Tests

- `lake build` here: the models, their `#guard` checks and the proofs.
- `lake build follow-oracle` here, then from the root
  `ROMACS_FOLLOW_ORACLE=$PWD/lean/.lake/build/bin/follow-oracle cargo test
  --offline -p romacs-store --test follow_oracle -- --ignored`: the store's
  `follow` and `dropped_since` against the model, on seeded histories.
- Build with `lake build input-oracle` here. From the repository root run
  `ROMACS_INPUT_ORACLE=$PWD/lean/.lake/build/bin/input-oracle cargo test
  --offline -p romacs-display-runtime --test input_oracle -- --ignored`
  to compare input discard decisions in transit and in the queue. The
  model assumes completed discards and no wraparound of the u64 counter.
- Build with `lake build grid-oracle` here. From the repository root run
  `ROMACS_GRID_ORACLE=$PWD/lean/.lake/build/bin/grid-oracle cargo test
  --offline -p romacs-layout --lib clipping_agrees_with_the_independent_grid_model -- --ignored`
  to compare fixed-width clipping with Lean. The model assumes a verified
  uniform grid and accounts for partial rows and hard newlines.
