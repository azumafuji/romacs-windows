# crates/romacs-model

Wavefront OBJ models as pure data: the streaming parser (`obj`), scene
budgets and normalisation (`scene`), camera fitting and visibility
(`camera`), and Gnosis scene manifests (`validate`).

## Boundary

- No file I/O, no evaluator, no GPU: every function takes bytes already read
  or parsed meshes. `romacs-vm` reads files for its validator
  (`crates/romacs-vm/src/prims/model.rs`); the renderer streams and hashes
  them (`crates/romacs-renderer-wgpu/src/model/`).
- Only crates that handle geometry depend on this one. The values a model
  exchanges with the display (`ModelView`, `ModelChange`, `ModelEvent`, mesh
  display modes) live in `crates/romacs-display-protocol/src/model.rs`, so
  layout, fonts, imaging and the scene crate never compile an OBJ parser.

## Contracts

- One parser for the validator and the renderer: a mesh both accept is the
  same mesh, with the same budgets (`MAX_MODEL_VERTICES`,
  `MAX_MODEL_TRIANGLES`, `MAX_MODEL_MESHES`).
- Long walks take a cancel check every `CHECK_EVERY` steps; the
  `*_cancellable` forms are the ones a worker calls.
- Manifest objects keep their key order (`OrderedJson`), as Emacs's
  `json-parse-string` does.

## Tests

- `cargo test --offline -p romacs-model`.
