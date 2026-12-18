//! GNU image.c's primitives over the image cache (graphics.rs,
//! prim/leaf/graphics.rs).
use super::{Fault, Kind, Leaf, Next, Step, Value};
use crate::graphics::{Dependency, ImageEntry};
use romacs_display_protocol::px;
use crate::prim::leaf::graphics::{IMAGE_TYPES, ImageEnv, Spec};

fn invalid() -> Fault { Fault::Error("Invalid image specification".into()) }

defsubr! { name = "init-image-library", gnu = "image.c:13391", effect = Pure,
fn init_image_library(cx, kind: Value) {
    let name = if cx.kind(kind) == Kind::Symbol { cx.symbol_name(kind)? } else { return Ok(Value::NIL) };
    Ok(if IMAGE_TYPES.contains(&name.as_str()) { Value::TRUE } else { Value::NIL })
}}

defsubr! { name = "imagep", gnu = "image.c:13306", effect = Reads,
fn imagep(cx, spec: Value) {
    Ok(if cx.image_spec(spec)?.is_some() { Value::TRUE } else { Value::NIL })
}}

/// GNU `image_error`: a load's message, logged to *Messages* without
/// showing it (`vadd_to_log`), then RESULT.
fn logged(cx: &mut Leaf<'_>, result: Value, error: Option<String>) -> Step {
    let Some(message) = error else { return Step::Done(result) };
    let text = cx.make_string(message.into_bytes(), true);
    let format = cx.make_string(b"%s".to_vec(), false);
    let message = cx.intern("message");
    let call = cx.list(&[message, format, text]);
    let inhibit = cx.intern("inhibit-message");
    let binding = cx.list(&[inhibit, Value::TRUE]);
    let quiet = cx.list(&[binding]);
    let head = cx.intern("let");
    let form = cx.list(&[head, quiet, call]);
    Step::Call { f: cx.intern("eval"), args: vec![form], then: super::RETURN_SAVED, saved: vec![result] }
}

/// The Lisp queries that answer from an image's final facts, waiting for
/// its decode (`prim/leaf/graphics/wait.rs`).
#[derive(Clone, Copy)]
#[repr(u8)]
enum Query { Size, Mask, Metadata, Id }

const QUERIES: [Query; 4] = [Query::Size, Query::Mask, Query::Metadata, Query::Id];

/// QUERY of SPEC on FRAME, EXTRA its own argument: answered once the
/// image's facts are final, at once or in a round after its turn parked
/// (WOKEN). A spec no longer valid when it wakes is GNU's answer for one.
fn query_round(cx: &mut Leaf<'_>, query: Query, [spec, frame, extra]: [Value; 3], woken: bool) -> Next {
    let Some(parsed) = cx.image_spec(spec)? else {
        return if matches!(query, Query::Metadata) { Ok(Step::Done(Value::NIL)) } else { Err(invalid()) };
    };
    let env = cx.image_env(frame)?;
    let (key, entry, error) = cx.image_query_entry(&parsed, &env, woken)?;
    if entry.facts.pending {
        let tag = Value::integer(query as u8).map_err(Fault::Error)?;
        return cx.image_park(entry.facts.id, query_woke, &[tag, spec, frame, extra]);
    }
    let value = match query {
        Query::Size => image_size_of(cx, &entry, &env, extra),
        Query::Mask => if entry.facts.mask { Value::TRUE } else { Value::NIL },
        Query::Metadata => image_metadata_of(cx, &parsed, &entry),
        Query::Id => Value::integer(cx.image_cache_id(&key).cast_signed()).unwrap(),
    };
    Ok(logged(cx, value, error))
}

/// A parked query's wake: its quit looked at, then the next round.
fn query_woke(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    cx.image_wait_look()?;
    let query = saved[0].index_value().and_then(|n| QUERIES.get(n).copied())
        .ok_or_else(|| Fault::Error("Lost image query".into()))?;
    query_round(cx, query, [saved[1], saved[2], saved[3]], true)
}

fn image_size_of(cx: &mut Leaf<'_>, entry: &ImageEntry, env: &ImageEnv, pixels: Value) -> Value {
    let width = entry.facts.width + 2 * entry.margins.0;
    let height = entry.facts.height + 2 * entry.margins.1;
    let (w, h) = if pixels == Value::NIL {
        (cx.float(f64::from(width) / f64::from(env.column)), cx.float(f64::from(height) / f64::from(env.line)))
    } else {
        (Value::integer(width).unwrap(), Value::integer(height).unwrap())
    };
    cx.cons(w, h)
}

defsubr! { name = "image-size", gnu = "image.c:1673", effect = Global,
fn image_size(cx, spec: Value; optional pixels: Value, frame: Value) -> Next {
    query_round(cx, Query::Size, [spec, frame, pixels], false)
}}

// The size in pixels `image-size' reports at scale 1 for the image in FILE
// (found as an image spec's `:file' is), read from its header, or from an
// SVG root's `viewBox', `width' and `height', without decoding it: (WIDTH .
// HEIGHT), or nil when no window system can read it so (a type its
// signature does not tell, XBM, XPM, PBM, an SVG without dimensions, a
// file not found).  It never waits for a decode (lisp/romacs/agents/romacs-attach.el
// sizes attachments with it).
defsubr! { name = "romacs-image-header-size", gnu = "romacs:images", effect = Reads,
fn romacs_image_header_size(cx, file: Value) { cx.image_header_size(file) }}

// How many device pixels one of the frame's logical pixels spans on its
// output: an image made that much larger than its `:width' is sharp.
defsubr! { name = "romacs-device-scale", gnu = "romacs:images", effect = Reads,
fn romacs_device_scale(cx; optional frame: Value) {
    let scale = cx.image_env(frame)?.device_scale;
    Ok(cx.float(f64::from(scale)))
}}

defsubr! { name = "image-mask-p", gnu = "image.c:1710", effect = Global,
fn image_mask_p(cx, spec: Value; optional frame: Value) -> Next {
    query_round(cx, Query::Mask, [spec, frame, Value::NIL], false)
}}

defsubr! { name = "image-metadata", gnu = "image.c:1733", effect = Global,
fn image_metadata(cx, spec: Value; optional frame: Value) -> Next {
    query_round(cx, Query::Metadata, [spec, frame, Value::NIL], false)
}}

fn image_metadata_of(cx: &mut Leaf<'_>, parsed: &Spec, entry: &ImageEntry) -> Value {
    let metadata = &entry.facts.metadata;
    // GNU's `img->lisp_data': a GIF's `(count N delay D extension-data E)',
    // a WebP's `(delay D count N)'.
    let count = metadata.frame_count().map(|n| Value::integer(n).unwrap());
    let delay = metadata.frame_delay().and_then(romacs_display_protocol::ImageFrameDelay::seconds).map(|s| cx.float(s));
    let mut extension = Value::NIL;
    for (code, data) in entry.extension.iter().rev() {
        let data = cx.make_string(data.clone(), false);
        extension = cx.cons(data, extension);
        extension = cx.cons(Value::integer(*code).unwrap(), extension);
    }
    let order: &[&str] = if parsed.kind == "webp" { &["delay", "count"] } else { &["count", "delay", "extension-data"] };
    let mut list = Value::NIL;
    for name in order.iter().rev() {
        let value = match *name { "count" => count, "delay" => delay, _ => (extension != Value::NIL).then_some(extension) };
        if let Some(value) = value {
            list = cx.cons(value, list);
            let key = cx.intern(name);
            list = cx.cons(key, list);
        }
    }
    list
}

defsubr! { name = "image-flush", gnu = "image.c:2571", effect = Global,
fn image_flush(cx, spec: Value; optional frame: Value) {
    let parsed = cx.image_spec(spec)?.ok_or_else(invalid)?;
    // FRAME t flushes SPEC on every frame.
    let all = frame == Value::TRUE;
    let env = cx.image_env(if all { Value::NIL } else { frame })?;
    let (key, _, _) = cx.image_lookup_display(&parsed, &env)?;
    cx.image_uncache(|k, _| k.plist == key.plist && (all || k.frame == key.frame));
    Ok(Value::NIL)
}}

defsubr! { name = "clear-image-cache", gnu = "image.c:2467", effect = Global,
fn clear_image_cache(cx; optional filter: Value, animation_cache: Value) {
    // The animation decoder caches are the display host's own; until
    // multi-frame images are shown it keeps none for an image.
    if animation_cache != Value::NIL { return Ok(Value::NIL) }
    if filter == Value::NIL || cx.kind(filter) == Kind::Frame {
        let frame = cx.image_env(filter)?.frame;
        cx.image_uncache(|k, _| k.frame == frame);
    } else if filter == Value::TRUE {
        cx.image_uncache(|_, _| true);
    } else {
        let auto = filter == cx.intern("auto");
        let file = cx.string_view(filter).ok().map(|s| String::from_utf8_lossy(s.bytes()).into_owned());
        cx.image_uncache(|_, e| e.dependencies.iter().any(|d| match d {
            Dependency::Auto => auto,
            Dependency::File(f) => file.as_deref() == Some(f.as_str()),
        }));
    }
    Ok(Value::NIL)
}}

defsubr! { name = "image-cache-size", gnu = "image.c:13367", effect = Reads,
fn image_cache_size(cx) -> Value {
    Value::integer(cx.image_cache_bytes().cast_signed()).unwrap()
}}

defsubr! { name = "image-transforms-p", gnu = "image.c:13335", effect = Reads,
fn image_transforms_p(cx; optional frame: Value) -> Value {
    let _ = frame;
    if !cx.window_system_frame_p() { return Value::NIL }
    let (scale, rotate) = (cx.intern("scale"), cx.intern("rotate90"));
    let tail = cx.cons(rotate, Value::NIL);
    cx.cons(scale, tail)
}}

defsubr! { name = "lookup-image", gnu = "image.c:13315", effect = Global,
fn lookup_image(cx, spec: Value) -> Next {
    // GNU defines it only in GLYPH_DEBUG builds: the image's cache id.
    query_round(cx, Query::Id, [spec, Value::NIL, Value::NIL], false)
}}

defsubr! { name = "lookup-image-map", gnu = "xdisp.c:36552", effect = Reads,
fn lookup_image_map(cx, map: Value, x: Value, y: Value) {
    if map == Value::NIL { return Ok(Value::NIL) }
    let x = x.integer_value().ok_or_else(|| Fault::Wrong("fixnump", x))?.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let y = y.integer_value().ok_or_else(|| Fault::Wrong("fixnump", y))?.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    // find_hot_spot: the first element whose AREA holds X, Y.
    let mut tail = map;
    for _ in 0..cx.list_limit() {
        let Some((element, rest)) = cx.pair(tail) else { break };
        if let Some((area, _)) = cx.pair(element) && on_hot_spot(cx, area, x, y) { return Ok(element) }
        tail = rest;
    }
    Ok(Value::NIL)
}}

/// xdisp.c `on_hot_spot_p': `(rect . ((X0 . Y0) . (X1 . Y1)))',
/// `(circle . ((X0 . Y0) . R))' or `(poly . [X0 Y0 X1 Y1 ...])' holds X, Y.
fn on_hot_spot(cx: &mut Leaf<'_>, area: Value, x: i64, y: i64) -> bool {
    let Some((shape, body)) = cx.pair(area) else { return false };
    let int = Value::integer_value;
    if shape == cx.intern("rect") {
        let Some(((x0, y0), (x1, y1))) = cx.pair(body).and_then(|(a, b)| Some((cx.pair(a)?, cx.pair(b)?))) else { return false };
        return int(x0).is_some_and(|v| x >= v) && int(y0).is_some_and(|v| y >= v)
            && int(x1).is_some_and(|v| x <= v) && int(y1).is_some_and(|v| y <= v);
    }
    if shape == cx.intern("circle") {
        let Some((center, radius)) = cx.pair(body) else { return false };
        let Some((cx0, cy0)) = cx.pair(center) else { return false };
        let Some(r) = cx.number_value(radius) else { return false };
        let (Some(x0), Some(y0)) = (int(cx0), int(cy0)) else { return false };
        let (dx, dy) = (px::signed64(x0 - x), px::signed64(y0 - y));
        return dx * dx + dy * dy <= r * r;
    }
    if shape == cx.intern("poly") {
        let Some(points) = cx.vector_slots(body) else { return false };
        let n = points.len();
        if n < 6 || n % 2 == 1 { return false }
        let (Some(mut x0), Some(mut y0)) = (int(points[n - 2]), int(points[n - 1])) else { return false };
        let mut inside = false;
        for pair in points.chunks(2) {
            let (x1, y1) = (x0, y0);
            let (Some(px), Some(py)) = (int(pair[0]), int(pair[1])) else { return false };
            (x0, y0) = (px, py);
            // Does this segment cross the line from (X, Y) to (X, infinity)?
            if x0 >= x { if x1 >= x { continue } } else if x1 < x { continue }
            if y > y0 && y > y1 { continue }
            if y < y0 + ((y1 - y0) * (x - x0)) / (x1 - x0) { inside = !inside; }
        }
        return inside;
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn raw_xbm_accepts_byte_aligned_bool_rows_and_checks_the_full_height() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source_raw(
            r#"(let ((bits (make-bool-vector 32 t)))
                 (list (imagep (list 'image :type 'xbm :data-width 10 :data-height 2 :stride 16 :data bits))
                       (imagep (list 'image :type 'xbm :data-width 10 :data-height 2 :stride 10 :data bits))
                       (imagep (list 'image :type 'xbm :data-width 10 :data-height 3 :stride 16 :data bits))
                       (imagep '(image :type xbm :data-width 8 :data-height 2 :data ["a" "b"]))
                       (imagep '(image :type xbm :data-width 8 :data-height 2 :data ["a"]))))"#,
        )?;
        assert_eq!(vm.display(value)?, "(t nil nil t nil)");
        Ok(())
    }

    #[test]
    fn image_map_returns_the_first_matching_area_unchanged() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let value = vm.eval_source_raw(
            "(let ((map '(((poly . [0 0 0 8 8 8 8 0]) . square)
                            ((circle . ((4 . 4) . 5)) . circle))))
                 (list (eq (lookup-image-map map 4 4) (car map))
                       (eq (lookup-image-map map 9 4) (car (cdr map)))
                       (lookup-image-map map 10 4)))",
        )?;
        assert_eq!(vm.display(value)?, "(t t nil)");
        Ok(())
    }
}
