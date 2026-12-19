# crates/romacs-dmabuf
DMA-BUF interop for the renderer's wgpu device on Linux's Vulkan: the
interop device, the formats it imports, and importing a buffer to copy it
into a texture Romacs owns. The one home of these Vulkan calls.

## Boundary
- It holds every unsafe Vulkan call the browser's frames need; ash is the
  only Vulkan binding in `Cargo.lock`. `romacs-renderer-wgpu` stays
  `#![deny(unsafe_code)]` (FreeType slices in
  `crates/romacs-renderer-wgpu/src/font_materializer/mod.rs` alone) and
  calls this crate's safe functions.
- No GPU state of its own: callers pass their device and queue, and wait
  on the submission `copy_into` returns.
- No windows, no sockets, no records: the import thread in
  `crates/romacs-display-runtime/src/external_frames.rs` owns the frame sockets.

## Contracts
- `open_interop_device` adds `VK_EXT_queue_family_foreign` to what wgpu
  enables; without it every import is refused. `gpu_policy` opens it
  whenever `adapter_has_interop`, and the standard device otherwise.
- One format table serves `display` and `copy_into`: a pair `display`
  offers is one the import takes.
- A copy takes the image from the foreign queue family and gives it back,
  each in a command buffer of its own; the producer may reuse the buffer
  once the returned submission is done.

## Tests
- `cargo test --offline -p romacs-dmabuf`: on the real GPU, export a buffer
  from a second device (linear and the driver's own modifier), import, copy,
  read back. Without the extensions each test prints `skipped:`.
- `cargo test --offline -p romacs-display-runtime --lib external_frames`:
  the import thread over a socketpair, and against the real helper (build
  `romacs-browser` into the same target first; CEF at `/usr/lib/cef`; X11
  with `ROMACS_TEST_XVFB`), a page's colour read back from its surface,
  and a `<select>` list drawn over it and gone once closed.

## Traps
- The `testing` feature's exporter fills the image through wgpu; a buffer
  filled by mapping would hide what tiled modifiers do.
- The X formats' fourth byte is copied as it comes.
