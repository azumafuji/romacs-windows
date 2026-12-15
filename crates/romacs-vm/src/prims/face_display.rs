//! Display requirements in face specs and the frame attributes that satisfy them.
use super::{Fault, Kind, Leaf, Out, Value};
use super::face::{resolve, slot, uncons};
use crate::prim::FaceKeys;
use romacs_face::registry::{LFACE_ATTRIBUTES, LFACE_VECTOR_SIZE};

fn display_property(cx: &mut Leaf<'_>, name: &str) -> Out {
    let (record, key) = (cx.intern("romacs-display"), cx.intern(name));
    let props = cx.variable_value(record)?.unwrap_or(Value::NIL);
    Ok(cx.plist_value(props, key))
}

pub(super) fn graphic_record(cx: &mut Leaf<'_>) -> Result<bool, Fault> {
    Ok(display_property(cx, ":graphic")? != Value::NIL)
}

fn memq(cx: &Leaf<'_>, item: Value, mut list: Value) -> bool {
    while let Some((car, rest)) = cx.pair(list) {
        if car == item { return true; }
        list = rest;
    }
    false
}

fn featurep(cx: &mut Leaf<'_>, name: &str) -> Result<bool, Fault> {
    let (feature, features) = (cx.intern(name), cx.intern("features"));
    let list = cx.variable_value(features)?.unwrap_or(Value::NIL);
    Ok(memq(cx, feature, list))
}

fn number(cx: &Leaf<'_>, value: Value) -> Result<f64, Fault> {
    cx.number_value(value).ok_or_else(|| Fault::Wrong("number-or-marker-p", value))
}

fn window_system_matches(cx: &mut Leaf<'_>, keys: &FaceKeys, options: Value, system: Value) -> Result<bool, Fault> {
    if memq(cx, system, options) { return Ok(true); }
    let listed = ["x", "w32", "ns", "pgtk"].iter().any(|name| cx.intern(name) == system);
    if memq(cx, keys.graphic, options) && listed { return Ok(true); }
    if system == Value::NIL { let tty = cx.intern("tty"); return Ok(memq(cx, tty, options)); }
    let asks = |cx: &mut Leaf<'_>, name: &str| { let option = cx.intern(name); memq(cx, option, options) };
    Ok((asks(cx, "motif") && featurep(cx, "motif")?)
        || (asks(cx, "gtk") && featurep(cx, "gtk")?)
        || (asks(cx, "lucid") && featurep(cx, "x-toolkit")? && !featurep(cx, "motif")? && !featurep(cx, "gtk")?)
        || (asks(cx, "x-toolkit") && featurep(cx, "x-toolkit")?))
}

/// What `face-spec-set-match-display` reads of a frame, once for a pass:
/// only a write to an effect-carrying face can change it during one.
#[derive(Clone, Copy)]
pub(super) struct Class {
    pub(super) frame: Value,
    bare: bool,
    system: Value,
    cells: Value,
    display_type: Value,
    background: Value,
}

impl Class {
    pub(super) fn key(self) -> [Value; 4] {
        [self.system, self.cells, self.display_type, self.background]
    }

    pub(super) fn read(cx: &mut Leaf<'_>, keys: &FaceKeys, frame: Value) -> Result<Class, Fault> {
        // Without romacs-frame.el's display record there is one display to
        // answer for: the graphical truecolour one GNU's specs call pgtk, dark.
        if cx.display_record_missing() {
            let (system, display_type, background) = (cx.intern("pgtk"), cx.intern("color"), cx.intern("dark"));
            return Ok(Class { frame, bare: true, system, cells: Value::expect_fixnum(1 << 24), display_type, background });
        }
        Ok(Class {
            frame,
            bare: false,
            system: cx.windows().window_system(frame)?,
            cells: display_property(cx, ":color-cells")?,
            display_type: cx.stored_frame_parameter(frame, keys.display_type),
            background: cx.stored_frame_parameter(frame, keys.background_mode),
        })
    }

    /// `face-spec-set-match-display`.
    pub(super) fn matches(&self, cx: &mut Leaf<'_>, keys: &FaceKeys, display: Value) -> Result<bool, Fault> {
        let mut conjuncts = if display == Value::TRUE { Value::NIL } else { display };
        while conjuncts != Value::NIL {
            let (conjunct, rest) = uncons(cx, conjuncts)?;
            conjuncts = rest;
            let (req, options) = uncons(cx, conjunct)?;
            let matched = if req == keys.type_condition {
                let gtk = cx.intern("gtk");
                (self.bare && memq(cx, gtk, options)) || window_system_matches(cx, keys, options, self.system)?
            } else if req == keys.min_colors {
                let (cells, least) = (number(cx, self.cells)?, uncons(cx, options)?.0);
                cells >= number(cx, least)?
            } else if req == keys.class {
                memq(cx, self.display_type, options)
            } else if req == keys.background {
                memq(cx, self.background, options)
            } else if req == keys.supports {
                self.bare || supports(cx, options, self.frame)?
            } else {
                let template = cx.string("Unknown req `%S' with options `%S'");
                let text = cx.format_message(template, &[req, options])?;
                let (error, data) = (cx.intern("error"), cx.cons(text, Value::NIL));
                return Err(Fault::Signal(error, data));
            };
            if !matched { return Ok(false); }
        }
        Ok(true)
    }

    /// `face-spec-choose`: the attributes SPEC gives FRAME, None for no match.
    pub(super) fn choose(&self, cx: &mut Leaf<'_>, keys: &FaceKeys, spec: Value) -> Result<Option<Value>, Fault> {
        let (mut tail, mut defaults, mut chosen) = (spec, Value::NIL, None);
        while tail != Value::NIL {
            let (entry, rest) = uncons(cx, tail)?;
            tail = rest;
            let (display, attrs) = uncons(cx, entry)?;
            // An old-style entry: the attribute list is the first element.
            let (first, more) = uncons(cx, attrs)?;
            let value = if more == Value::NIL { first } else { attrs };
            if display == keys.default {
                defaults = value;
            } else if self.matches(cx, keys, display)? {
                chosen = Some(value);
                break;
            }
        }
        if defaults != Value::NIL { return append(cx, defaults, chosen.unwrap_or(Value::NIL)).map(Some); }
        Ok(chosen)
    }
}

/// `(append DEFAULTS RESULT)`.
fn append(cx: &mut Leaf<'_>, defaults: Value, result: Value) -> Out {
    let items = cx.list_elements(defaults)?;
    Ok(items.into_iter().rev().fold(result, |list, item| cx.cons(item, list)))
}

/// `display-supports-face-attributes-p`.
pub(super) fn supports(cx: &mut Leaf<'_>, attributes: Value, display: Value) -> Result<bool, Fault> {
    // GNU gives up in batch before examining either argument; without a
    // graphic display record a frame is an initial-terminal frame
    // (VM2-WIN5), which supports no attribute.
    let batch = cx.intern("noninteractive");
    if cx.variable_value(batch)?.is_some_and(|v| v != Value::NIL) || !graphic_record(cx)? {
        return Ok(false);
    }
    // Romacs has one display: a DISPLAY that is not a frame names it.
    let frame = cx.face_frame(if cx.kind(display) == Kind::Frame { display } else { Value::NIL }, true)?;
    let unspecified = cx.intern("unspecified");
    let mut attrs = [unspecified; LFACE_VECTOR_SIZE];
    merge_face_ref(cx, attributes, frame, &mut attrs, 0)?;
    let default = cx.intern("default");
    let default = cx.face_lookup(default, frame)?;
    gui_supports(cx, &attrs, default)
}

/// xfaces.c `merge_face_ref` into ATTRS: a face name, a property list,
/// (foreground-color . COLOR), (background-color . COLOR), or a list of
/// these whose first takes precedence. Invalid references merge nothing.
fn merge_face_ref(cx: &mut Leaf<'_>, face: Value, frame: Value, attrs: &mut [Value], depth: usize)
    -> Result<(), Fault> {
    if face == Value::NIL || depth > 64 { return Ok(()); }
    let Some((first, rest)) = cx.pair(face) else { return merge_named_face(cx, face, frame, attrs, depth) };
    let (fg, bg) = (cx.intern("foreground-color"), cx.intern("background-color"));
    if first == fg || first == bg {
        if matches!(cx.kind(rest), Kind::String | Kind::Bytes) {
            attrs[if first == fg { slot::FOREGROUND } else { slot::BACKGROUND }] = rest;
        }
        return Ok(());
    }
    if cx.kind(first) == Kind::Symbol && cx.symbol_name_ref(first).is_ok_and(|n| n.starts_with(':')) {
        let inherit = cx.intern(":inherit");
        let mut tail = face;
        while let Some((keyword, rest)) = cx.pair(tail) {
            let Some((value, next)) = cx.pair(rest) else { break };
            if keyword == inherit { merge_face_ref(cx, value, frame, attrs, depth + 1)?; }
            else if let Ok(name) = cx.symbol_name_ref(keyword)
                && let Some(index) = LFACE_ATTRIBUTES.iter().position(|&attr| attr == name) {
                attrs[index + 1] = value;
            }
            tail = next;
        }
        return Ok(());
    }
    merge_face_ref(cx, rest, frame, attrs, depth + 1)?;
    merge_face_ref(cx, first, frame, attrs, depth + 1)
}

/// `merge_named_face`: FACE's attributes on FRAME over those it inherits.
fn merge_named_face(cx: &mut Leaf<'_>, face: Value, frame: Value, attrs: &mut [Value], depth: usize)
    -> Result<(), Fault> {
    if cx.kind(face) != Kind::Symbol { return Ok(()); }
    let Ok(face) = resolve(cx, face, false) else { return Ok(()) };
    let lface = cx.face_lookup(face, frame)?;
    if lface == Value::NIL { return Ok(()); }
    let unspecified = cx.intern("unspecified");
    let parent = cx.vector_get(lface, Value::expect_fixnum(slot::INHERIT))?;
    if parent != unspecified { merge_face_ref(cx, parent, frame, attrs, depth + 1)?; }
    for (index, attr) in attrs.iter_mut().enumerate().take(LFACE_VECTOR_SIZE).skip(1) {
        let value = cx.vector_get(lface, Value::expect_fixnum(index))?;
        if value != unspecified && index != slot::INHERIT { *attr = value; }
    }
    Ok(())
}

/// `gui_supports_face_attributes_p`: each specified attribute differs from
/// the default face's (`reset` meaning the default's own), and one that
/// selects a font selects another font than the default face's.
fn gui_supports(cx: &mut Leaf<'_>, attrs: &[Value; LFACE_VECTOR_SIZE], default: Value) -> Result<bool, Fault> {
    use slot::{BACKGROUND, BOX, DISTANT, EXTEND, FAMILY, FOREGROUND, FOUNDRY, HEIGHT, INVERSE, OVERLINE,
               SLANT, STIPPLE, STRIKE, UNDERLINE, WEIGHT, WIDTH};
    let (unspecified, reset) = (cx.intern("unspecified"), cx.intern("reset"));
    let default_of = |index| {
        let value = if default == Value::NIL { unspecified } else { cx.vector_get(default, Value::expect_fixnum(index))? };
        // realize_default_face makes these nil where the default leaves them unspecified.
        let nil = matches!(index, EXTEND | UNDERLINE | OVERLINE | STRIKE | BOX | INVERSE | STIPPLE);
        Ok::<_, Fault>(if value == unspecified && nil { Value::NIL } else { value })
    };
    for index in [UNDERLINE, INVERSE, EXTEND, FOREGROUND, DISTANT, BACKGROUND, STIPPLE, OVERLINE, STRIKE, BOX] {
        let theirs = default_of(index)?;
        let value = if attrs[index] == reset { theirs } else { attrs[index] };
        if value != unspecified && cx.equal(value, theirs).map_err(|_| Fault::Circular(value))? { return Ok(false); }
    }
    if [FAMILY, FOUNDRY, HEIGHT, WEIGHT, SLANT, WIDTH].iter().all(|&i| attrs[i] == unspecified) {
        let style = cx.pair(attrs[UNDERLINE]).filter(|&(key, _)| key == cx.intern(":style"))
            .map(|(_, rest)| cx.pair(rest).map_or(Value::NIL, |(style, _)| style));
        return Ok(style.is_none_or(|s| s == cx.intern("line") || s == cx.intern("wave")));
    }
    let mut defaults = [Value::NIL; LFACE_VECTOR_SIZE];
    let mut merged = *attrs;
    for (index, value) in merged.iter_mut().enumerate() {
        defaults[index] = default_of(index)?;
        if *value == unspecified || *value == reset || index == 0 { *value = defaults[index]; }
    }
    different_font(cx, &merged, &defaults)
}

fn different_font(cx: &mut Leaf<'_>, merged: &[Value], defaults: &[Value]) -> Result<bool, Fault> {
    let Ok(crate::FaceFont { family, .. }) = cx.face_font_request("default") else { return Ok(false) };
    let wanted = cx.string_ref(merged[slot::FAMILY])
        .map_or_else(|| family.clone(), |name| String::from_utf8_lossy(name.bytes()).into_owned());
    // An unknown family falls back to any family, as font_find_for_lface's last alternative does.
    let font = closest_font(cx, Some(&wanted), merged).or_else(|| closest_font(cx, None, merged));
    let Some(font) = font else { return Ok(false) };
    if closest_font(cx, Some(&family), defaults).as_ref() != Some(&font) { return Ok(true); }
    // The same face: a different size is still another font.
    let height = merged[slot::HEIGHT];
    Ok(height != defaults[slot::HEIGHT] && !matches!(cx.float_value(height), Ok(1.0))
        && !cx.equal(height, defaults[slot::HEIGHT]).map_err(|_| Fault::Circular(height))?)
}

/// `font_find_for_lface` over Romacs's installed fonts: FAMILY's face (any
/// family's for nil) nearest LFACE's width, weight and slant, compared in
/// that order, the default `face-font-selection-order`.
fn closest_font(cx: &mut Leaf<'_>, family: Option<&str>, lface: &[Value]) -> Option<crate::display_host::FontEntity> {
    use super::font::{style_value, SLANT, WEIGHT, WIDTH};
    let mut style = |index: usize, slot: usize, normal: i64| {
        let name = cx.symbol_name(lface[index]).ok();
        name.and_then(|n| style_value(cx, slot, &n, false)).map_or(normal, |v| v >> 8)
    };
    let (width, weight, slant) = (style(slot::WIDTH, WIDTH, 100), style(slot::WEIGHT, WEIGHT, 80), style(slot::SLANT, SLANT, 100));
    let fonts = cx.with_font_host(|host| host.family_fonts(family))?;
    fonts.iter().min_by_key(|f| ((f.width - width).abs(), (f.weight - weight).abs(), (f.slant - slant).abs())).cloned()
}
