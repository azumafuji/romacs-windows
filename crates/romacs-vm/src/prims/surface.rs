//! Surfaces Lisp holds (lisp/romacs/graphics/romacs-surface.el, prim/leaf/surface.rs):
//! freeing one, and feeding one from another process's pictures over a
//! stream (`surface-frames`, doc/external-surfaces.org).
use super::Value;

// Free surface ID now: t if it was live, nil if already freed or unknown.
// A producer bound to it is unbound.
defsubr! { name = "romacs-surface-destroy", gnu = "romacs:display", effect = Global,
fn romacs_surface_destroy(cx, id: Value) { cx.surface_destroy(id) }}

// Connect to the local socket PATH, a process that paints pictures for
// surfaces, and attach it to the display: its stream id, a positive
// integer.  Signal an error when the connection fails or there is no
// display (`--batch').
defsubr! { name = "romacs-surface-connect-stream", gnu = "romacs:display", effect = Global,
fn romacs_surface_connect_stream(cx, path: Value) { cx.surface_connect_stream(path) }}

// Detach stream STREAM-ID: its pictures are dropped and its socket
// closed.  t if it was attached, nil if not.
defsubr! { name = "romacs-surface-detach-stream", gnu = "romacs:display", effect = Global,
fn romacs_surface_detach_stream(cx, stream: Value) { cx.surface_detach_stream(stream) }}

// Draw producer PRODUCER-ID's pictures on stream STREAM-ID in a fresh
// surface, and return its id for a `(surface :id ID ...)' display object;
// nil when the session has no display.
defsubr! { name = "romacs-surface-bind", gnu = "romacs:display", effect = Global,
fn romacs_surface_bind(cx, stream: Value, producer: Value) { cx.surface_bind(stream, producer) }}

// Capture the pointer for surface SURFACE-ID on behalf of the current
// buffer: it is hidden, and its raw motion and buttons come to the
// buffer's `romacs-surface-pointer-function' as `relative', `down' and
// `up' events, until C-g, focus loss, another buffer in the selected
// window, or `romacs-surface-release-pointer'.  A `capture' event says
// whether it was taken; the buffer's own capture of SURFACE-ID asked again
// stays, and any other capture held is released first.  t when
// asked, nil when there is no display; an error when SURFACE-ID is no live
// surface (never made, or destroyed).
defsubr! { name = "romacs-surface-capture-pointer", gnu = "romacs:display", effect = Global,
fn romacs_surface_capture_pointer(cx, id: Value) { cx.surface_capture_pointer(id) }}

// Let any pointer capture go; the pointer shows again.  Nil.
defsubr! { name = "romacs-surface-release-pointer", gnu = "romacs:display", effect = Global,
fn romacs_surface_release_pointer(cx) -> Value { cx.surface_release_pointer() }}

// Drop producer PRODUCER-ID's pictures on stream STREAM-ID from now on;
// its surface keeps the last until `romacs-surface-destroy'.  Nil.
defsubr! { name = "romacs-surface-unbind", gnu = "romacs:display", effect = Global,
fn romacs_surface_unbind(cx, stream: Value, producer: Value) { cx.surface_unbind(stream, producer) }}
