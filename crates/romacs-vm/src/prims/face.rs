//! GNU xfaces.c's live face registry. The Lisp lface vectors are the one
//! copy of a face: the display realizes from them when it shows a face, and
//! a change on a displayed frame only drops what it had realized.
use super::{Fault, Leaf, Out, Step, Value};
use super::face_display::{graphic_record, supports};
use super::face_validate::{function_height, is_special, validate};
use crate::annotations::TailWalk;
use crate::prim::leaf::Kind;
use crate::prim::FaceKeys;
use romacs_display_protocol::px;
use romacs_face::registry::{new_lface, LFACE_VECTOR_SIZE};

pub(super) fn resolve(cx: &mut Leaf<'_>, mut face: Value, signal_cycle: bool) -> Out {
    if matches!(cx.kind(face), Kind::String | Kind::Bytes) {
        let table = cx.resolve_obarray(Value::NIL)?;
        face = cx.intern_in(table, face)?;
    }
    let original = face;
    let property = cx.face_keys().face_alias;
    // Faces seen along an alias chain, kept only once there is one.
    let mut seen = std::collections::HashSet::new();
    while face != Value::NIL && cx.kind(face) == Kind::Symbol {
        let next = cx.face_property(face, property)?;
        if next == Value::NIL || cx.kind(next) != Kind::Symbol { break; }
        if !seen.insert(face.0) {
            return if signal_cycle { Err(Fault::Circular(original)) }
                else { Ok(cx.intern("default")) };
        }
        face = next;
    }
    Ok(face)
}

/// Whether the display realizes faces from FRAME's: every frame but a child
/// frame, which the display draws with its root frame's faces
/// (ledger/divergences VM2-CHILD-FRAME).
pub(super) fn displayed_faces(cx: &mut Leaf<'_>, frame: Value) -> Result<bool, Fault> {
    Ok(!cx.windows().is_child_frame(frame)?)
}

/// `car' and `cdr' at once: nil of nil, GNU's error on anything but a list.
pub(super) fn uncons(cx: &Leaf<'_>, value: Value) -> Result<(Value, Value), Fault> {
    if value == Value::NIL { return Ok((Value::NIL, Value::NIL)); }
    cx.pair(value).ok_or_else(|| Fault::Wrong("listp", value))
}

fn proper_list(cx: &Leaf<'_>, mut value: Value) -> bool {
    let mut walk = TailWalk::new(value);
    while let Some((_, rest)) = cx.pair(value) {
        if walk.cycle(rest) { return false; }
        value = rest;
    }
    value == Value::NIL
}

pub(super) fn signal(cx: &mut Leaf<'_>, message: &str, value: Value) -> Fault {
    let message = cx.string(message);
    let tail = if proper_list(cx, value) { value }
        else { cx.cons(value, Value::NIL) };
    let data = cx.cons(message, tail);
    let error = cx.intern("error");
    Fault::Signal(error, data)
}

fn new_vector(cx: &mut Leaf<'_>) -> Value {
    let marker = cx.intern("face");
    let unspecified = cx.intern("unspecified");
    cx.vector_from(new_lface(marker, unspecified))
}

fn reset(cx: &mut Leaf<'_>, vector: Value) -> Out {
    let unspecified = cx.intern("unspecified");
    for index in 1..LFACE_VECTOR_SIZE {
        cx.vector_set(vector, Value::expect_fixnum(index), unspecified)?;
    }
    Ok(vector)
}

/// `facep` (faces.el): whether FACE names a face, as `internal-lisp-face-p`
/// with no frame answers.
pub(super) fn facep(cx: &mut Leaf<'_>, face: Value) -> Result<bool, Fault> {
    let face = resolve(cx, face, true)?;
    Ok(cx.face_lookup(face, Value::NIL)? != Value::NIL)
}

defsubr! { name = "internal-lisp-face-p", gnu = "xfaces.c:3120", effect = Reads,
fn internal_lisp_face_p(cx, face: Value; optional frame: Value) {
    let face = resolve(cx, face, true)?;
    let frame = cx.face_frame(frame, false)?;
    cx.face_lookup(face, frame)
}}

defsubr! { name = "internal-make-lisp-face", gnu = "xfaces.c:3029", effect = Global,
fn internal_make_lisp_face(cx, face: Value; optional frame: Value) { make_lisp_face(cx, face, frame) }}

pub(super) fn make_lisp_face(cx: &mut Leaf<'_>, face: Value, frame: Value) -> Out {
    if cx.kind(face) != Kind::Symbol { return Err(Fault::Wrong("symbolp", face)); }
    // GNU resolves before validating FRAME, including alias-cycle errors.
    let resolved = resolve(cx, face, false)?;
    let global = cx.face_lookup(resolved, Value::NIL)?;
    let frame = cx.face_frame(frame, false)?;
    // A frame showing another's faces keeps showing them while making FACE
    // on it changes nothing it shows: FACE is new there, or still empty.
    if frame != Value::NIL && cx.frame_shares_faces(frame)? {
        let owner = cx.face_owner(frame)?;
        let shown = cx.face_lookup(face, owner)?;
        if shown == Value::NIL || empty_lface(cx, shown)? { return make_lisp_face(cx, face, owner); }
        cx.face_own(frame)?;
    }
    let local = if frame == Value::NIL { Value::NIL } else { cx.face_lookup(resolved, frame)? };
    let global = if global == Value::NIL {
        let vector = new_vector(cx);
        cx.face_insert(face, Value::NIL, vector)?
    } else if frame == Value::NIL { reset(cx, global)? } else { global };
    if frame == Value::NIL { return Ok(global); }
    if local != Value::NIL { return reset(cx, local); }
    let vector = new_vector(cx);
    cx.face_insert(face, frame, vector)
}

defsubr! { name = "internal-copy-lisp-face", gnu = "xfaces.c:3145", effect = Global,
fn internal_copy_lisp_face(cx, from: Value, to: Value, frame: Value, new_frame: Value) {
    if cx.kind(from) != Kind::Symbol { return Err(Fault::Wrong("symbolp", from)); }
    if cx.kind(to) != Kind::Symbol { return Err(Fault::Wrong("symbolp", to)); }
    let live = |cx: &mut Leaf<'_>, frame: Value| if frame == Value::NIL { Err(Fault::Wrong("frame-live-p", frame)) } else { cx.face_frame(frame, false) };
    // lface_from_face_name (F, FROM, true): FROM's lface or "Invalid face".
    let (source, target) = if frame == Value::TRUE { (Value::NIL, Value::NIL) } else {
        let new_frame = if new_frame == Value::NIL { frame } else { new_frame };
        (live(cx, frame)?, live(cx, new_frame)?)
    };
    let resolved = resolve(cx, from, true)?;
    let lface = cx.face_lookup(resolved, source)?;
    if lface == Value::NIL { return Err(signal(cx, "Invalid face", from)); }
    // A frame showing another's faces gets its own only when the copy
    // changes what it shows.
    if target != Value::NIL && cx.frame_shares_faces(target)? {
        let shown = cx.face_lookup(to, target)?;
        if shown != Value::NIL && same_lface(cx, shown, lface)? { return Ok(to); }
        cx.face_own(target)?;
    }
    let copy = make_lisp_face(cx, to, target)?;
    for index in 0..LFACE_VECTOR_SIZE {
        let index = Value::expect_fixnum(index);
        let value = cx.vector_get(lface, index)?;
        cx.vector_set(copy, index, value)?;
    }
    // A frame's realized faces follow its named faces (face_change).
    if target != Value::NIL && shows_changes(cx, to, target)? {
        let height = cx.vector_get(copy, Value::expect_fixnum(slot::HEIGHT))?;
        note_height(cx, to, height, target)?;
        cx.clear_face_cache();
    }
    Ok(to)
}}

defsubr! { name = "internal-merge-in-global-face", gnu = "xfaces.c:4316", effect = Global,
fn internal_merge_in_global_face(cx, face: Value, frame: Value) {
    let frame = cx.face_frame(frame, false)?;
    merge_in_global(cx, face, frame)
}}

/// `internal-merge-in-global-face`.
pub(super) fn merge_in_global(cx: &mut Leaf<'_>, face: Value, frame: Value) -> Out {
    // Every attribute the face's new-frame defaults specify overrides
    // FRAME's, which face-set-after-frame-default has just computed from
    // the specs: "global before local", each slot copied as GNU copies it
    // (the frame's own values are not validated again, so a :font or
    // :fontset of `reset' arrives too).  A default of :ignore-defface
    // unspecifies FRAME's.  What changes is mirrored to the display.
    let resolved = resolve(cx, face, true)?;
    let global = cx.face_lookup(resolved, Value::NIL)?;
    if global == Value::NIL { return Err(signal(cx, "Invalid face", face)); }
    // A frame showing another's faces has this from the frame it shows:
    // comparing here, ahead of that frame's own turn, would give it a copy
    // for a difference about to vanish, on every theme switch.
    if cx.frame_shares_faces(frame)? { return Ok(Value::NIL); }
    let keys = cx.face_keys();
    let (unspecified, ignore) = (keys.unspecified, keys.ignore_defface);
    // Most faces have no defaults of their own for new frames.
    if cx.vector_slots(global).is_some_and(|slots| slots.iter().skip(1).all(|&value| value == unspecified)) {
        return Ok(Value::NIL);
    }
    let mut wanted = [None; LFACE_VECTOR_SIZE];
    for (index, attr) in wanted.iter_mut().enumerate().skip(1) {
        let value = cx.vector_get(global, Value::expect_fixnum(index))?;
        if value != unspecified { *attr = Some(if value == ignore { unspecified } else { value }); }
    }
    let mut local = cx.face_lookup(resolved, frame)?;
    if local == Value::NIL { local = make_lisp_face(cx, resolved, frame)?; }
    for (index, attr) in wanted.iter_mut().enumerate() {
        let Some(value) = *attr else { continue };
        let old = cx.vector_get(local, Value::expect_fixnum(index))?;
        if cx.equal(old, value).map_err(|_| Fault::Circular(value))? { *attr = None; }
    }
    if wanted.iter().all(Option::is_none) { return Ok(Value::NIL); }
    let shown = shows_changes(cx, resolved, frame)?;
    for (index, value) in wanted.into_iter().enumerate() {
        let Some(value) = value else { continue };
        cx.vector_set(local, Value::expect_fixnum(index), value)?;
        if shown && index == slot::HEIGHT { note_height(cx, resolved, value, frame)?; }
    }
    if shown { cx.clear_face_cache(); }
    Ok(Value::NIL)
}

defsubr! { name = "face-font", gnu = "xfaces.c:4423", effect = Reads,
fn face_font(cx, face: Value; optional frame: Value, character: Value) {
    if frame == Value::TRUE {
        // The face's defaults for new frames: (bold), (italic) or both.
        let resolved = resolve(cx, face, true)?;
        let vector = cx.face_lookup(resolved, Value::NIL)?;
        if vector == Value::NIL { return Err(signal(cx, "Invalid face", resolved)); }
        let mut result = Value::NIL;
        for (index, style) in [(slot::WEIGHT, "bold"), (slot::SLANT, "italic")] {
            let value = cx.vector_get(vector, Value::expect_fixnum(index))?;
            if value != cx.intern("unspecified") && value != cx.intern("normal") {
                let style = cx.intern(style);
                result = cx.cons(style, result);
            }
        }
        return Ok(result);
    }
    cx.face_frame(frame, true)?;
    let resolved = resolve(cx, face, true)?;
    if cx.face_lookup(resolved, Value::NIL)? == Value::NIL { return Err(signal(cx, "Invalid face", resolved)); }
    // The font the face draws CHARACTER, else ASCII, with on the display.
    // The initial terminal realizes none, but under a graphic display
    // record (a headless GUI) its one font, "tty", is every face's
    // (ledger/divergences VM2-WIN5).
    if !cx.has_font_host() {
        return Ok(if graphic_record(cx)? { cx.string("tty") } else { Value::NIL });
    }
    let ch = if character == Value::NIL { ' ' } else {
        char::from_u32(super::str::character(character)?).unwrap_or(char::REPLACEMENT_CHARACTER)
    };
    let name = cx.symbol_name(resolved)?;
    Ok(match super::font::face_font(cx, &name, ch)? { Some(font) => cx.font_name_string(&font)?, None => Value::NIL })
}}

defsubr! { name = "internal-get-lisp-face-attribute", gnu = "xfaces.c:4230", effect = Reads,
fn internal_get_lisp_face_attribute(cx, face: Value, attribute: Value; optional frame: Value) {
    let frame = if frame == Value::TRUE { Value::NIL } else { cx.face_frame(frame, true)? };
    let resolved = resolve(cx, face, true)?;
    let vector = cx.face_lookup(resolved, frame)?;
    if vector == Value::NIL { return Err(signal(cx, "Invalid face", resolved)); }
    if cx.kind(face) != Kind::Symbol { return Err(Fault::Wrong("symbolp", face)); }
    if cx.kind(attribute) != Kind::Symbol { return Err(Fault::Wrong("symbolp", attribute)); }
    let keys = cx.face_keys();
    let Some(slot) = keys.slot_of(attribute) else { return Err(signal(cx, "Invalid face attribute name", attribute)) };
    let value = cx.vector_get(vector, Value::expect_fixnum(slot))?;
    Ok(if value == keys.ignore_defface { keys.unspecified } else { value })
}}

defsubr! { name = "face-attribute-relative-p", gnu = "xfaces.c:4193", effect = Pure,
fn face_attribute_relative_p(cx, attribute: Value, value: Value) -> Value {
    Value::from_bool(value == cx.intern("unspecified") || value == cx.intern(":ignore-defface")
        || (attribute == cx.intern(":height") && value.integer_value().is_none()))
}}

defsubr! { name = "internal-lisp-face-attribute-values", gnu = "xfaces.c:4295", effect = Pure,
fn internal_lisp_face_attribute_values(cx, attribute: Value) {
    if cx.kind(attribute) != Kind::Symbol { return Err(Fault::Wrong("symbolp", attribute)); }
    for name in [":underline", ":overline", ":strike-through", ":inverse-video", ":extend"] {
        if attribute == cx.intern(name) {
            return Ok(cx.list(&[Value::TRUE, Value::NIL]));
        }
    }
    Ok(Value::NIL)
}}

/// Whether a change to FACE on FRAME reaches the display: every frame but
/// a child frame, which it draws with its root's faces (VM2-CHILD-FRAME),
/// and every face but one GNU marks as changing nothing a redisplay shows.
fn shows_changes(cx: &mut Leaf<'_>, face: Value, frame: Value) -> Result<bool, Fault> {
    let keys = cx.face_keys();
    Ok(displayed_faces(cx, frame)? && cx.face_property(face, keys.face_no_inherit)? == Value::NIL)
}

/// Realising a face runs no Lisp, so a function `:height` is noted here as
/// its value over the default face's height on FRAME when it is set
/// (ledger/divergences VM2-FACEFN1).
pub(super) fn note_height(cx: &mut Leaf<'_>, face: Value, value: Value, frame: Value) -> Result<(), Fault> {
    let name = cx.symbol_name(face)?;
    let keys = cx.face_keys();
    let lface = cx.face_lookup(keys.default, frame)?;
    let under = if lface == Value::NIL { None } else { cx.vector_get(lface, Value::expect_fixnum(slot::HEIGHT))?.integer_value() };
    let height = if value.integer_value().is_some() || cx.kind(value) == Kind::Float || is_special(&keys, value) { None }
        else { match under { Some(under) => function_height(cx, value, under)?, None => None } };
    cx.note_face_height(name, height);
    Ok(())
}

/// The lface slots, as `LFACE_ATTRIBUTES` orders them.
pub(super) mod slot {
    pub const FAMILY: usize = 1;
    pub const FOUNDRY: usize = 2;
    pub const WIDTH: usize = 3;
    pub const HEIGHT: usize = 4;
    pub const WEIGHT: usize = 5;
    pub const SLANT: usize = 6;
    pub const UNDERLINE: usize = 7;
    pub const INVERSE: usize = 8;
    pub const FOREGROUND: usize = 9;
    pub const BACKGROUND: usize = 10;
    pub const STIPPLE: usize = 11;
    pub const OVERLINE: usize = 12;
    pub const STRIKE: usize = 13;
    pub const BOX: usize = 14;
    pub const FONT: usize = 15;
    pub const INHERIT: usize = 16;
    pub const FONTSET: usize = 17;
    pub const DISTANT: usize = 18;
    pub const EXTEND: usize = 19;
}

/// Named faces whose colours mirror into frame parameters.
#[derive(Clone, Copy)]
pub(super) enum FrameColors {
    Default,
    ScrollBar,
    Background(&'static str),
}

impl FrameColors {
    pub(super) fn of(keys: &FaceKeys, face: Value) -> Option<Self> {
        if face == keys.default { Some(Self::Default) }
        else if face == keys.scroll_bar { Some(Self::ScrollBar) }
        else if face == keys.border { Some(Self::Background("border-color")) }
        else if face == keys.cursor { Some(Self::Background("cursor-color")) }
        else if face == keys.mouse { Some(Self::Background("mouse-color")) }
        else { None }
    }

    pub(super) fn store(self, cx: &mut Leaf<'_>, index: usize, value: Value, frame: Value) -> Result<(), Fault> {
        let parameter = match (self, index) {
            (Self::Default, slot::FOREGROUND) => "foreground-color",
            (Self::Default, slot::BACKGROUND) => "background-color",
            (Self::ScrollBar, slot::FOREGROUND) => "scroll-bar-foreground",
            (Self::ScrollBar, slot::BACKGROUND) => "scroll-bar-background",
            (Self::Background(name), slot::BACKGROUND) => name,
            _ => return Ok(()),
        };
        let key = cx.intern(parameter);
        if frame == Value::NIL { return store_frame_default(cx, key, value); }
        cx.windows().store_frame_parameter(frame, key, value)?;
        // A new background may change which specs apply. A quit from the
        // rescan exits this write too (xfaces.c:3896).
        if parameter == "background-color" && cx.windows().window_system(frame)? != Value::NIL && !cx.frame_shares_faces(frame)? {
            let function = cx.intern("frame-set-background-mode");
            if cx.fboundp(function) { cx.call_propagating(function, &[frame])?; }
        }
        Ok(())
    }
}

/// GNU `store_in_alist (&Vdefault_frame_alist, PARAM, VALUE)`.
fn store_frame_default(cx: &mut Leaf<'_>, key: Value, value: Value) -> Result<(), Fault> {
    let name = cx.intern("default-frame-alist");
    let alist = cx.variable_value(name)?.unwrap_or(Value::NIL);
    let mut tail = alist;
    while let Some((entry, rest)) = cx.pair(tail) {
        if cx.pair(entry).is_some_and(|(k, _)| k == key) {
            cx.setcdr(entry, value)?;
            return Ok(());
        }
        tail = rest;
    }
    let entry = cx.cons(key, value);
    let alist = cx.cons(entry, alist);
    cx.store_variable(name, alist)?;
    Ok(())
}

pub(super) fn set_lisp_face_attribute(cx: &mut Leaf<'_>, face: Value, attr: Value, value: Value, frame: Value) -> Out {
    if cx.kind(face) != Kind::Symbol { return Err(Fault::Wrong("symbolp", face)); }
    if cx.kind(attr) != Kind::Symbol { return Err(Fault::Wrong("symbolp", attr)); }
    let face = resolve(cx, face, true)?;
    if frame.integer_value() == Some(0) {
        set_lisp_face_attribute(cx, face, attr, value, Value::TRUE)?;
        let mut tail = cx.windows().frame_list();
        while let Some((each, rest)) = cx.pair(tail) {
            // A frame showing another's faces has this change through it.
            if !cx.frame_shares_faces(each)? { set_lisp_face_attribute(cx, face, attr, value, each)?; }
            tail = rest;
        }
        return Ok(face);
    }
    let table = if frame == Value::TRUE { Value::NIL } else { cx.face_frame(frame, true)? };
    set_on_frame(cx, face, attr, value, table)
}

/// Nil FRAME is the table of new-frame defaults, as in `face_lookup`.
fn set_on_frame(cx: &mut Leaf<'_>, face: Value, attr: Value, mut value: Value, frame: Value) -> Out {
    let keys = cx.face_keys();
    let mut lface = cx.face_lookup(face, frame)?;
    if frame == Value::NIL {
        if lface == Value::NIL { return Err(signal(cx, "Invalid face", face)); }
        if value == keys.unspecified { value = keys.ignore_defface; }
    } else if lface == Value::NIL {
        lface = make_lisp_face(cx, face, frame)?;
    }
    let Some((index, value)) = validate(cx, &keys, face, attr, value, frame)? else { return Ok(face); };
    let at = Value::expect_fixnum(index);
    // A frame showing another's faces gets its own only when VALUE changes
    // what it shows.
    if frame != Value::NIL && cx.frame_shares_faces(frame)? {
        let shown = cx.vector_get(lface, at)?;
        if cx.equal(shown, value).map_err(|_| Fault::Circular(value))? { return Ok(face); }
        cx.face_own(frame)?;
        lface = cx.face_lookup(face, frame)?;
    }
    let old = cx.vector_get(lface, at)?;
    cx.vector_set(lface, at, value)?;
    if cx.equal(old, value).map_err(|_| Fault::Circular(value))? { return Ok(face); }
    if frame != Value::NIL && shows_changes(cx, face, frame)? {
        if index == slot::HEIGHT { note_height(cx, face, value, frame)?; }
        cx.clear_face_cache();
    }
    if !is_special(&keys, value) && let Some(colors) = FrameColors::of(&keys, face) {
        colors.store(cx, index, value, frame)?;
    }
    Ok(face)
}

defsubr! { name = "internal-set-lisp-face-attribute", gnu = "xfaces.c:3217", effect = Global,
fn internal_set_lisp_face_attribute(cx, face: Value, attr: Value, value: Value; optional frame: Value) {
    set_lisp_face_attribute(cx, face, attr, value, frame)
}}

defsubr! { name = "display-supports-face-attributes-p", gnu = "xfaces.c:5764", effect = Reads,
fn display_supports_face_attributes_p(cx, attributes: Value; optional display: Value) {
    Ok(Value::from_bool(supports(cx, attributes, display)?))
}}

defsubr! { name = "frame--face-hash-table", gnu = "xfaces.c:4619", effect = Global,
fn frame_face_hash_table(cx; optional frame: Value) {
    // A live frame always has its face table, as GNU's frames do; a child
    // frame showing another's faces answers with that frame's.
    let frame = cx.face_frame(frame, true)?;
    let owner = cx.face_owner(frame)?;
    cx.face_table(owner, true)
}}

// Whether FRAME (nil for the selected frame) shows another frame's faces: a child
// frame that no face was ever set on alone, whose faces are those of its nearest ancestor
// with faces of its own.  `face-spec-recalc' has nothing to recompute on such a frame.
// Signals unless FRAME is nil or a live frame.
defsubr! { name = "romacs--frame-shares-faces-p", gnu = "romacs:faces", effect = Reads,
fn romacs_frame_shares_faces_p(cx; optional frame: Value) {
    // FRAME shows another frame's faces: a child frame nothing set a face
    // on alone (ledger/divergences VM2-CHILD-FRAME). `face-spec-recalc' has
    // nothing to recompute there.
    let frame = cx.face_frame(frame, true)?;
    Ok(Value::from_bool(cx.frame_shares_faces(frame)?))
}}

defsubr! { name = "internal-lisp-face-equal-p", gnu = "xfaces.c:4382", effect = Reads,
fn internal_lisp_face_equal_p(cx, face1: Value, face2: Value; optional frame: Value, inherit: Value) {
    // FRAME t: the defaults for new frames; nil: the selected frame.
    let frame = if frame == Value::TRUE { Value::NIL } else { cx.face_frame(frame, true)? };
    // lface_from_face_name (F, FACE, true): an alias cycle signals.
    let lface = |cx: &mut Leaf<'_>, face: Value| -> Out {
        let resolved = resolve(cx, face, true)?;
        let found = cx.face_lookup(resolved, frame)?;
        if found == Value::NIL { Err(signal(cx, "Invalid face", face)) } else { Ok(found) }
    };
    let (a, b) = (lface(cx, face1)?, lface(cx, face2)?);
    let mut equal = true;
    for index in 1..LFACE_VECTOR_SIZE {
        let index = Value::expect_fixnum(index);
        let (x, y) = (cx.vector_get(a, index)?, cx.vector_get(b, index)?);
        if !face_attr_equal(cx, x, y)? { equal = false; break; }
    }
    // A face that inherits directly from the other, and whose other
    // attributes are its parent's or unspecified, equals it.
    if !equal && inherit != Value::NIL {
        let slot = Value::expect_fixnum(slot::INHERIT);
        let unspecified = cx.intern("unspecified");
        for (child, parent, other) in [(a, b, face2), (b, a, face1)] {
            if cx.vector_get(child, slot)? != other { continue; }
            equal = true;
            for index in 1..LFACE_VECTOR_SIZE {
                let at = Value::expect_fixnum(index);
                if at == slot { continue; }
                let (x, y) = (cx.vector_get(child, at)?, cx.vector_get(parent, at)?);
                if !(x == unspecified || face_attr_equal(cx, x, y)?) { equal = false; break; }
            }
            break;
        }
    }
    Ok(Value::from_bool(equal))
}}

defsubr! { name = "internal-lisp-face-empty-p", gnu = "xfaces.c:4600", effect = Reads,
fn internal_lisp_face_empty_p(cx, face: Value; optional frame: Value) {
    // FRAME t: the defaults for new frames; nil: the selected frame.
    let frame = if frame == Value::TRUE { Value::NIL } else { cx.face_frame(frame, true)? };
    let resolved = resolve(cx, face, true)?;
    let lface = cx.face_lookup(resolved, frame)?;
    if lface == Value::NIL { return Err(signal(cx, "Invalid face", resolved)); }
    Ok(Value::from_bool(empty_lface(cx, lface)?))
}}

// xfaces.c:812: a string (a file name), or (WIDTH HEIGHT DATA) whose
// positive fixnum sizes DATA's bytes hold, rows of (WIDTH + 7) / 8 bytes.
defsubr! { name = "bitmap-spec-p", gnu = "xfaces.c:812", effect = Pure,
fn bitmap_spec_p(cx, object: Value) {
    let valid = match cx.kind(object) {
        Kind::String | Kind::Bytes => true,
        _ => bitmap_list(cx, object)?,
    };
    Ok(Value::from_bool(valid))
}}

/// Whether OBJECT is a list (WIDTH HEIGHT DATA ...) of a bitmap DATA holds.
fn bitmap_list(cx: &Leaf<'_>, object: Value) -> Result<bool, Fault> {
    let Some((width, rest)) = cx.pair(object) else { return Ok(false) };
    let Some((height, rest)) = cx.pair(rest) else { return Ok(false) };
    let Some((data, _)) = cx.pair(rest) else { return Ok(false) };
    let size = |v: Value| v.integer_value().filter(|n| (1..=i64::from(i32::MAX)).contains(n));
    let (Some(width), Some(height)) = (size(width), size(height)) else { return Ok(false) };
    if !matches!(cx.kind(data), Kind::String | Kind::Bytes) { return Ok(false); }
    let bytes = i64::try_from(cx.string_view_from(data, 0)?.bytes().len()).unwrap_or(i64::MAX);
    Ok(height <= bytes / ((width + 7) / 8))
}

/// xfaces.c `face_attr_equal_p`: lface attributes X and Y of one type,
/// strings by their bytes, numbers and symbols only when `eq`, other
/// objects `equal`.
fn face_attr_equal(cx: &Leaf<'_>, x: Value, y: Value) -> Result<bool, Fault> {
    if x == y { return Ok(true); }
    let text = |k: Kind| matches!(k, Kind::String | Kind::Bytes);
    let (kx, ky) = (cx.kind(x), cx.kind(y));
    if kx != ky && !(text(kx) && text(ky)) { return Ok(false); }
    match kx {
        Kind::String | Kind::Bytes => Ok(cx.string_view_from(x, 0)?.bytes() == cx.string_view_from(y, 0)?.bytes()),
        Kind::Symbol | Kind::Integer => Ok(false),
        _ => cx.equal(x, y).map_err(|_| Fault::Circular(x)),
    }
}

/// Whether lface vector LFACE has every attribute unspecified.
fn empty_lface(cx: &mut Leaf<'_>, lface: Value) -> Result<bool, Fault> {
    let unspecified = cx.intern("unspecified");
    for index in 1..LFACE_VECTOR_SIZE {
        if cx.vector_get(lface, Value::expect_fixnum(index))? != unspecified { return Ok(false); }
    }
    Ok(true)
}

/// Whether lface vectors A and B hold `equal` attributes.
fn same_lface(cx: &Leaf<'_>, a: Value, b: Value) -> Result<bool, Fault> {
    for index in 1..LFACE_VECTOR_SIZE {
        let index = Value::expect_fixnum(index);
        let (x, y) = (cx.vector_get(a, index)?, cx.vector_get(b, index)?);
        if !cx.equal(x, y).map_err(|_| Fault::Circular(x))? { return Ok(false); }
    }
    Ok(true)
}

defsubr! { name = "color-values-from-color-spec", gnu = "xfaces.c:1029", effect = Pure,
fn color_values_from_color_spec(cx, spec: Value) {
    let bytes = cx.string_view_from(spec, 0)?.bytes();
    // parse_color_spec reads a C string.
    let bytes = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    let Some((r, g, b)) = romacs_display_protocol::x11_colors::x11_color_spec_16bit(bytes) else {
        return Ok(Value::NIL);
    };
    let mut list = Value::NIL;
    for c in [b, g, r] { list = cx.cons(Value::expect_fixnum(c), list); }
    Ok(list)
}}

// xfaces.c Fmerge_face_attribute: VALUE1 unless it is unspecified, then
// VALUE2; for :height, merge_face_heights (VALUE1, VALUE2, VALUE1): a scale
// applies to VALUE2 and a function is called on it.
defsubr! { name = "merge-face-attribute", gnu = "xfaces.c:4214", effect = Global,
fn merge_face_attribute(cx, attribute: Value, value1: Value, value2: Value) -> Next {
    if value1 == cx.intern("unspecified") || value1 == cx.intern(":ignore-defface") { return Ok(Step::Done(value2)); }
    if attribute != cx.intern(":height") || value1.integer_value().is_some() { return Ok(Step::Done(value1)); }
    if cx.kind(value1) == Kind::Float {
        let scale = cx.float_value(value1)?;
        return Ok(Step::Done(if let Some(to) = value2.integer_value() {
            super::checked_fixnum(px::truncate64(scale * px::signed64(to)))?
        } else if let Ok(to) = cx.float_value(value2) { cx.float(scale * to) } else { value1 }));
    }
    let lambda = cx.pair(value1).is_some_and(|(car, _)| car == cx.intern("lambda") || car == cx.intern("closure"));
    if matches!(cx.kind(value1), Kind::Closure | Kind::Subr) || lambda
        || (cx.kind(value1) == Kind::Symbol && value1 != Value::NIL && cx.fboundp(value1)) {
        let (then, saved) = if value2.integer_value().is_some() {
            (ABSOLUTE_HEIGHT, vec![value1])
        } else { (super::RETURNED, vec![]) };
        return Ok(Step::Call { f: value1, args: vec![value2], then, saved });
    }
    Ok(Step::Done(value1))
}}

/// An absolute input height requires an absolute result.
const ABSOLUTE_HEIGHT: super::Then = |_, result, saved| {
    Ok(Step::Done(if result.integer_value().is_some() { result } else { saved[0] }))
};

// xfaces.c:794. THOROUGHLY also frees unused fonts in GNU; the display
// host owns opened fonts here, so only the realized faces go.
defsubr! { name = "clear-face-cache", gnu = "xfaces.c:794", effect = Global,
fn clear_face_cache(cx; optional thoroughly: Value) -> Value {
    cx.clear_face_cache();
    Value::NIL
}}
