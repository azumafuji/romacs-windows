//! Attribute validation shared by direct writes and face spec replay.
use super::{Fault, Kind, Leaf, Value, font};
use super::face::{resolve, signal, slot};
use crate::prim::FaceKeys;
use romacs_display_protocol::px;

// A style font.c's tables know (font_style_to_value).
fn style_name(cx: &mut Leaf<'_>, value: Value, slot: usize, message: &str) -> Result<(), Fault> {
    if cx.kind(value) != Kind::Symbol { return Err(Fault::Wrong("symbolp", value)); }
    let name = cx.symbol_name(value)?;
    if font::style_value(cx, slot, &name, false).is_some() { Ok(()) } else { Err(signal(cx, message, value)) }
}

fn string_nonempty(cx: &Leaf<'_>, value: Value) -> bool {
    cx.string_ref(value).is_some_and(|v| !v.bytes().is_empty())
}

fn valid_underline(cx: &mut Leaf<'_>, value: Value) -> bool {
    if value == Value::NIL || value == Value::TRUE || string_nonempty(cx, value) { return true; }
    if cx.pair(value).is_none() { return false; }
    let (position, color, style) = (cx.intern(":position"), cx.intern(":color"), cx.intern(":style"));
    let foreground = cx.intern("foreground-color");
    let styles = ["line", "double-line", "wave", "dots", "dashes"].map(|name| cx.intern(name));
    let mut list = value;
    let mut seen = std::collections::HashSet::new();
    while let Some((key, rest)) = cx.pair(list) {
        if key == Value::NIL || !seen.insert(list.0) { return true; }
        let (val, next) = cx.pair(rest).unwrap_or((Value::NIL, Value::NIL));
        list = next;
        if val == Value::NIL && key != position { return false; }
        if key == color && !(val == foreground || string_nonempty(cx, val)) { return false; }
        if key == style && !styles.contains(&val) { return false; }
    }
    true
}

fn valid_box(cx: &mut Leaf<'_>, value: Value) -> bool {
    if value == Value::NIL { return true; }
    if let Some(n) = value.integer_value() { return n != 0; }
    if matches!(cx.kind(value), Kind::String | Kind::Bytes) { return string_nonempty(cx, value); }
    let Some((car, cdr)) = cx.pair(value) else { return false; };
    if car.integer_value().is_some() && cdr.integer_value().is_some() { return true; }
    let (width, color, style) = (cx.intern(":line-width"), cx.intern(":color"), cx.intern(":style"));
    let styles = ["pressed-button", "released-button", "flat-button"].map(|name| cx.intern(name));
    let nonzero = |v: Value| v.integer_value().is_some_and(|n| n != 0);
    let mut tail = value;
    let mut seen = std::collections::HashSet::new();
    while let Some((key, rest)) = cx.pair(tail) {
        if !seen.insert(tail.0) { return false; }
        let Some((v, next)) = cx.pair(rest) else { tail = rest; break; };
        let ok = if key == width {
            cx.pair(v).is_some_and(|(a, b)| nonzero(a) && nonzero(b)) || nonzero(v)
        } else if key == color {
            v == Value::NIL || string_nonempty(cx, v)
        } else if key == style {
            v == Value::NIL || styles.contains(&v)
        } else { false };
        if !ok { return false; }
        tail = next;
    }
    tail == Value::NIL
}

/// bitmap-spec-p (xfaces.c:880): a file name, or (WIDTH HEIGHT DATA) with
/// positive dimensions and DATA a string or bool-vector holding enough bits.
fn bitmap_spec(cx: &Leaf<'_>, value: Value) -> bool {
    if cx.string_ref(value).is_some() { return true; }
    let Some((width, rest)) = cx.pair(value) else { return false; };
    let Some((height, rest)) = cx.pair(rest) else { return false; };
    let Some((data, rest)) = cx.pair(rest) else { return false; };
    let (Some(w), Some(h)) = (width.index_value(), height.index_value()) else { return false; };
    if rest != Value::NIL || w == 0 || h == 0 { return false; }
    let bytes = if let Some(string) = cx.string_ref(data) {
        string.bytes().len()
    } else {
        cx.bool_vector_size(data).unwrap_or(0) / 8
    };
    bytes / h >= w.div_ceil(8)
}

/// xfaces.c `face_inheritance_cycle`: FACE's inheritance reaches CHILD (or a
/// face inherits itself). A list stops at its first member with no lface.
/// GNU never lets a cycle form, so its recursion has no bound; ours does.
fn inheritance_cycle(cx: &mut Leaf<'_>, frame: Value, face: Value, child: Value, depth: usize) -> Result<bool, Fault> {
    if depth > 256 { return Ok(false); }
    let keys = cx.face_keys();
    let check = |cx: &mut Leaf<'_>, member: Value| -> Result<Option<bool>, Fault> {
        let resolved = resolve(cx, member, false)?;
        let lface = if cx.kind(resolved) == Kind::Symbol { cx.face_lookup(resolved, frame)? } else { Value::NIL };
        if lface == Value::NIL { return Ok(None); }
        let parent = cx.vector_get(lface, Value::expect_fixnum(slot::INHERIT))?;
        if parent == member || parent == child { return Ok(Some(true)); }
        if parent == Value::NIL || is_special(&keys, parent) { return Ok(Some(false)); }
        Ok(Some(inheritance_cycle(cx, frame, parent, child, depth + 1)?))
    };
    if cx.pair(face).is_some() {
        let mut tail = face;
        while let Some((member, rest)) = cx.pair(tail) {
            match check(cx, member)? { None => break, Some(true) => return Ok(true), Some(false) => {} }
            tail = rest;
        }
        return Ok(false);
    }
    if cx.kind(face) == Kind::Symbol { return Ok(check(cx, face)?.unwrap_or(false)); }
    Ok(false)
}

/// `merge_face_heights` (VALUE, 10, nil) for validation.
fn test_height(cx: &mut Leaf<'_>, value: Value) -> Result<Option<i64>, Fault> {
    if let Some(n) = value.integer_value() { return Ok(Some(n)); }
    if cx.kind(value) == Kind::Float {
        let product = cx.float_value(value)? * 10.0;
        let height = px::truncate64(product);
        return Ok((product.is_finite() && height.unsigned_abs() <= Value::MAX_FIXNUM.cast_unsigned()).then_some(height));
    }
    function_height(cx, value, 10)
}

/// `merge_face_heights` (FUNCTION, UNDER, nil) for an absolute UNDER: the
/// function's value when it is an integer (`safe_calln`), else None.
pub(super) fn function_height(cx: &mut Leaf<'_>, function: Value, under: i64) -> Result<Option<i64>, Fault> {
    if !super::vars::function_p(cx, function)? { return Ok(None); }
    // REENTRY(safe_call, held): a leaf: its engine is not suspended
    Ok(cx.safe_call(function, &[Value::expect_fixnum(under)]).integer_value())
}

pub(super) fn is_special(keys: &FaceKeys, value: Value) -> bool {
    value == keys.unspecified || value == keys.ignore_defface || value == keys.reset
}

/// Validate and normalize a face attribute, returning None when this
/// frame ignores it. TABLE is a live frame, or nil for new-frame defaults.
pub(super) fn validate(cx: &mut Leaf<'_>, keys: &FaceKeys, face: Value, attr: Value, mut value: Value, table: Value)
    -> Result<Option<(usize, Value)>, Fault> {
    use slot::{BACKGROUND, BOX, DISTANT, FONT, FONTSET, FOREGROUND, INHERIT, SLANT, WEIGHT};
    if attr == keys.bold_key || attr == keys.italic_key {
        let (index, on) = if attr == keys.bold_key { (WEIGHT, keys.bold) } else { (SLANT, keys.italic) };
        if value != keys.reset { value = if value == Value::NIL { keys.normal } else { on }; }
        return Ok(Some((index, value)));
    }
    let Some(index) = keys.slot_of(attr) else { return Err(signal(cx, "Invalid face attribute name", attr)); };
    match index {
        // Frames without a window system ignore fonts. New-frame defaults
        // accept only special fonts and the reset fontset (xfaces.c:3627).
        FONT | FONTSET if table != Value::NIL => return Ok(None),
        FONT if !is_special(keys, value) => {
            return Err(Fault::unsupported("internal-set-lisp-face-attribute :font for new frames"));
        }
        FONTSET if value != keys.reset => {
            return Err(Fault::unsupported("internal-set-lisp-face-attribute :fontset for new frames"));
        }
        INHERIT => check_inheritance(cx, face, value, table)?,
        FOREGROUND | DISTANT | BACKGROUND if value == Value::NIL => value = keys.unspecified,
        _ if is_special(keys, value) => {}
        _ => {
            if index == BOX && value == Value::TRUE { value = Value::expect_fixnum(1); }
            check_attribute(cx, index, value, face == keys.default)?;
        }
    }
    Ok(Some((index, value)))
}

fn check_inheritance(cx: &mut Leaf<'_>, face: Value, value: Value, table: Value) -> Result<(), Fault> {
    let mut tail = if cx.kind(value) == Kind::Symbol { Value::NIL } else { value };
    let mut seen = std::collections::HashSet::new();
    while let Some((car, cdr)) = cx.pair(tail) {
        if cx.kind(car) != Kind::Symbol || !seen.insert(tail.0) { break; }
        tail = cdr;
    }
    if value == face || inheritance_cycle(cx, table, value, face, 0)? {
        return Err(signal(cx, "Face inheritance results in inheritance cycle", value));
    }
    if tail != Value::NIL { return Err(signal(cx, "Invalid face inheritance", value)); }
    Ok(())
}

fn check_string(cx: &mut Leaf<'_>, value: Value, message: &str) -> Result<(), Fault> {
    if !matches!(cx.kind(value), Kind::String | Kind::Bytes) { return Err(Fault::Wrong("stringp", value)); }
    if !string_nonempty(cx, value) { return Err(signal(cx, message, value)); }
    Ok(())
}

/// Check an ordinary slot value after shorthand and special values are resolved.
fn check_attribute(cx: &mut Leaf<'_>, index: usize, value: Value, default_face: bool) -> Result<(), Fault> {
    use slot::{BACKGROUND, BOX, DISTANT, EXTEND, FAMILY, FOREGROUND, FOUNDRY, HEIGHT, INVERSE, OVERLINE,
               SLANT, STIPPLE, STRIKE, UNDERLINE, WEIGHT, WIDTH};
    let message = match index {
        FAMILY => return check_string(cx, value, "Invalid face family"),
        FOUNDRY => return check_string(cx, value, "Invalid face foundry"),
        FOREGROUND => return check_string(cx, value, "Empty foreground color value"),
        BACKGROUND => return check_string(cx, value, "Empty background color value"),
        DISTANT => return check_string(cx, value, "Empty distant-foreground color value"),
        WEIGHT => return style_name(cx, value, font::WEIGHT, "Invalid face weight"),
        SLANT => return style_name(cx, value, font::SLANT, "Invalid face slant"),
        WIDTH => return style_name(cx, value, font::WIDTH, "Invalid face width"),
        HEIGHT if default_face && value.integer_value().is_none_or(|n| n <= 0) => "Default face height not absolute and positive",
        HEIGHT if !default_face && test_height(cx, value)?.is_none_or(|n| n <= 0) => "Face height does not produce a positive integer",
        UNDERLINE if !valid_underline(cx, value) => "Invalid face underline",
        BOX if !valid_box(cx, value) => "Invalid face box",
        OVERLINE | STRIKE => {
            match cx.kind(value) {
                Kind::Symbol if value != Value::TRUE && value != Value::NIL => {}
                Kind::String | Kind::Bytes if !string_nonempty(cx, value) => {}
                _ => return Ok(()),
            }
            if index == OVERLINE { "Invalid face overline" } else { "Invalid face strike-through" }
        }
        INVERSE | EXTEND if cx.kind(value) != Kind::Symbol => return Err(Fault::Wrong("symbolp", value)),
        INVERSE | EXTEND if value != Value::TRUE && value != Value::NIL => {
            if index == EXTEND { "Invalid extend face attribute value" } else { "Invalid inverse-video face attribute value" }
        }
        STIPPLE if value != Value::NIL && !bitmap_spec(cx, value) => "Invalid stipple attribute",
        _ => return Ok(()),
    };
    Err(signal(cx, message, value))
}
