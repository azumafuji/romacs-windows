# crates/romacs-vm/src/org
Pure-Rust Org-mode structural index, element/object parser, and single-pass
fontifier. Every position is a byte offset into the buffer text.

## Boundary
- Functions here are pure over byte slices (`&[u8]`) or streaming chunk
  readers, with `#![forbid(unsafe_code)]` and zero Lisp `Value` references.
- Structural positions live in `crates/romacs-vm/src/offset_tree.rs`
  (`OffsetTree<Anchor, OrgSummary>`), shared with `crates/romacs-vm/src/markdown/`.
- `index.rs` streams chunks via `memchr` and never copies the whole document.
- `scanner.rs` and `objects.rs` parse local section slices; `fontify.rs`
  reuses them directly to emit ascending disjoint `OrgRun`s and `SrcBlockSpan`s.
- `presentation.rs` describes blocks, document info keywords and the zeroth
  section's property drawer from elements `fontify.rs` already parsed, only
  under `FontifyOptions::PRESENTATION`.

## Contracts
- `Index::sync` after any sequence of `Index::edit` calls produces the exact
  same anchors as a full streaming rebuild from byte 0.
- `OrgSummary` maintains minimum heading level and heading count per subtree,
  so parent lookup, subtree end, and enclosing section queries run in O(log N).
- `FontifyResult::runs` are strictly ascending and disjoint byte ranges.

## Tests
- `cargo test --profile gate --locked --offline -p romacs-vm org::`.
- `crates/romacs-vm/src/org/org_tests.rs` fuzzes `OffsetTree` monoid queries
  and `Index::edit` + `Index::sync` against full rebuilds, and checks real
  `ORG-NEWS` plus 100x scaling timings.
