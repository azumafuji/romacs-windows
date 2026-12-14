# crates
Rust owns machine state and native engines. Keep pure editor code independent
of the evaluator. Preserve the provenance of patched upstream crates under
`crates/vendor/`.

## Boundary
- Route host queries and effects through `crates/romacs-vm/src/host.rs`.
  Above a direct exception put `// HOST(API, CLASS): reason`. A classless
  `// HOST(API)` only fences VM state or an import.
- Give each function the host exposes to the workspace and every descriptor,
  standard stream or process operation outside it `// HOST(CLASS): reason`
  directly above the site. Choose exactly one class.

## Contracts
- `block` may wait for a peer. `escape` is externally visible or a write
  with no logged inverse. `acquisition` makes a resource. `take` consumes
  ready input. `logged-inverse` is a host write the VM can undo. `pure`
  only queries. See `crates/romacs-vm/tests/host_boundary_lint.rs`.

## Tests
- `cargo test --profile gate --locked --offline -p romacs-vm --test host_boundary_lint`
  checks the host boundary across the runner's dependencies.
