//! Live images (lane live-image): the live VM copied at idle and written as
//! an image a worker adopts in place of the world (`world::save`). Not in
//! GNU. The policy, when a pass is asked for and which image a zygote
//! adopts, is Lisp's (lisp/vm/live-image.el).
use super::{Fault, Leaf, Value};

/// KEY, 64 hexadecimal digits, as bytes.
fn key_of(cx: &Leaf<'_>, key: Value) -> std::result::Result<[u8; 32], Fault> {
    cx.string_ref(key).and_then(|view| crate::digest::parse_sha256(view.bytes()))
        .ok_or_else(|| Fault::Wrong("stringp", key))
}

// Ask for a live image of this session in DIR, derived from the world whose
// key is WORLD-KEY (64 hexadecimal digits, as `isolate-world' holds it):
// the command loop's next idle starts its pass. t.
defsubr! { name = "romacs--live-image-start", gnu = "romacs:live-image", effect = Global,
fn live_image_start(cx, dir: Value, world_key: Value) {
    let dir = crate::host::file_path(cx.file_name_bytes(dir)?).map_err(|e| Fault::Error(e.to_string()))?;
    let world = key_of(cx, world_key)?;
    cx.live_image_start(dir, world);
    Ok(Value::TRUE)
}}

// The live images' state: a plist of :asked and :running (t or nil),
// :abandoned (how many passes ended without an image), :why (why the last
// did, or nil) and :last, the last image written: a plist of its :file,
// :at, :generation and :pass, the pass's :steps and their CPU time's
// :cpu-p50-us, :cpu-p99-us and :cpu-max-us.
defsubr! { name = "romacs--live-image-state", gnu = "romacs:live-image", effect = Reads,
fn live_image_state(cx) -> Value {
    cx.live_image_state()
}}

// The last live image's generation, or nil before the first: what a spawn
// asks to choose its zygote, reading no file and making no list.
defsubr! { name = "romacs--live-image-generation", gnu = "romacs:live-image", effect = Reads,
fn live_image_generation(cx) -> Value {
    cx.live_image_generation()
}}
