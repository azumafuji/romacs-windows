# crates/romacs-vm
The evaluator, collector and host boundary. See `crates/romacs-vm/README.md`
for the route from source to a running function.

## Boundary
- The display is behind the host traits, `crates/romacs-display-protocol`
  and `crates/romacs-layout-input`. Keep the renderer and layout engine out.
- Put a new primitive in its subject under `crates/romacs-vm/src/prims/`.
  A leaf can allocate. To call Lisp return a continuation with live values
  saved in registers, or put the loop in `lisp/vm/`. Keep object references
  behind the heap boundary in `crates/romacs-vm/src/handle.rs`.

## Contracts
- Put collector classifications directly above their declarations.
  `// GC_CLASS(Class)` covers every Vm field and heap Object variant.
  An entry type exposing a public field needs `// GC_PUBLIC: reason`.
  Fields, enums and aliases enclosing a cell or lock in the VM sources
  need `// CELL(Class)`. Use a class from Behind, Plain for no Lisp value.
  See `crates/romacs-vm/tests/no_remote_references.rs`.
- A call that can collect or reenter Lisp without taking `brand::Gc` needs
  `// REENTRY(callee, class): reason` directly above the call. Explain how
  live values stay rooted. See `crates/romacs-vm/tests/reentry_sites.rs`.

## Tests
- `cargo test --profile gate --locked --offline -p romacs-vm --test TARGET`
  runs one integration file. The folded targets are `all` and `gnu`.
- Check primitive declarations with `primitive_registry` and
  `production_registry`, leaf isolation with `primitive_gc_boundary` and
  rooted values with `rooting_brand_rules` and `compile_boundaries`.
