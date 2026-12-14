//! GNU font.c's font objects over the open display's fonts
//! (`display_host.rs`, ledger/divergences VM2-FONT1). A font-spec, font-entity
//! or font-object is a record whose type is that symbol, its slots GNU's
//! property vector (font.h `FONT_TYPE_INDEX` ... `FONT_EXTRA_INDEX`), a
//! font-object followed by its name, full name, file and metrics. On the
//! initial terminal no font opens, as on GNU's.
use super::{Fault, Kind, Leaf, Next, Out, Step, Value};
use super::face::signal;
use super::font_host::{
    char_font, entity_of, font_dpi, frame_pixel_size, glyph_metrics, make_entity, open,
    open_entity, opened_of, pixel_size, query_of,
};
use super::font_name::{intern_prop, parse_name, parse_xlfd, unparse_xlfd};
use super::font_record::{
    ADSTYLE, ASCENT, AVERAGE_WIDTH, AVGWIDTH, CAPABILITY, DESCENT, DPI, EXTRA, FAMILY, FILE,
    FOUNDRY, FULLNAME, FontKind, MAX_WIDTH, NAME, REGISTRY, SIZE, SPACE_WIDTH, check_font,
    name_of, new_spec, property_slot, put, put_extra, slot, style_face_name, style_name, style_numeric,
};
use romacs_display_protocol::px;

pub(super) use super::font_host::opened_name;
pub(crate) use super::font_host::{BACKEND, face_font, frame_font};
pub(crate) use super::font_record::{SLANT, WEIGHT, WIDTH, style_value};

// FONT_WEIGHT_NAME_NUMERIC and its kin, as xfaces.c's merge_face_ref tests a
// face's :weight, :slant or :width: whether NAME is a style KIND has.
defsubr! { name = "romacs--font-style-p", gnu = "romacs:font", effect = Reads,
fn romacs_font_style_p(cx, kind: Value, name: Value) {
    let slot = match cx.symbol_name_ref(kind)? {
        "weight" => WEIGHT,
        "slant" => SLANT,
        "width" => WIDTH,
        _ => return Err(Fault::Wrong("font-style-kind", kind)),
    };
    if name == Value::NIL || cx.kind(name) != Kind::Symbol { return Ok(Value::NIL); }
    let name = cx.symbol_name(name)?;
    Ok(Value::from_bool(style_value(cx, slot, &name, false).is_some()))
}}

/// `font_parse_family_registry` over a fresh spec, as `Fset_fontset_font` takes
/// a (FAMILY . REGISTRY) cons: FAMILY may hold a foundry, REGISTRY an
/// encoding.
pub(super) fn spec_from_family_registry(cx: &mut Leaf<'_>, family: Value, registry: Value) -> Out {
    let spec = new_spec(cx)?;
    if family != Value::NIL {
        let text = cx.string_text(family).map_err(|_| Fault::Wrong("stringp", family))?;
        let name = if let Some((foundry, name)) = text.split_once('-') {
            let value = intern_prop(cx, foundry.as_bytes(), true);
            cx.record_set(spec, FOUNDRY, value)?;
            name
        } else { &text };
        let value = intern_prop(cx, name.as_bytes(), true);
        cx.record_set(spec, FAMILY, value)?;
    }
    if registry != Value::NIL {
        let text = cx.string_text(registry).map_err(|_| Fault::Wrong("stringp", registry))?.to_lowercase();
        let text = if text.contains('-') { text } else if text.ends_with('*') { format!("{text}-*") } else { format!("{text}*-*") };
        let value = intern_prop(cx, text.as_bytes(), true);
        cx.record_set(spec, REGISTRY, value)?;
    }
    Ok(spec)
}

/// `(font-spec :name NAME)`.
pub(super) fn spec_from_name(cx: &mut Leaf<'_>, name: Value) -> Out {
    let spec = new_spec(cx)?;
    let text = cx.string_text(name)?;
    if !parse_name(cx, text.as_bytes(), spec)? {
        return Err(signal(cx, "Invalid font name", name));
    }
    let key = cx.intern(":name");
    put_extra(cx, spec, key, name)?;
    Ok(spec)
}

pub(super) fn is_spec(cx: &mut Leaf<'_>, value: Value) -> bool {
    FontKind::of(cx, value) == Some(FontKind::Spec)
}

/// A symbol's list, or the one symbol: an `:otf' feature or `:lang' value.
fn symbol_names(cx: &Leaf<'_>, value: Value) -> Vec<String> {
    if cx.kind(value) == Kind::Symbol && value != Value::NIL { return name_of(cx, value).into_iter().collect(); }
    let (mut out, mut tail) = (Vec::new(), value);
    while let Some((item, rest)) = cx.pair(tail) {
        out.extend(name_of(cx, item));
        tail = rest;
    }
    out
}

/// An `:otf` feature list: tags a font must have, then, after a nil, tags
/// it must lack.
fn otf_features(cx: &Leaf<'_>, mut list: Value) -> Vec<(String, bool)> {
    let (mut features, mut wanted) = (Vec::new(), true);
    while let Some((item, rest)) = cx.pair(list) {
        if item == Value::NIL { wanted = false; } else if let Some(tag) = name_of(cx, item) { features.push((tag, wanted)); }
        list = rest;
    }
    features
}

/// `otf_spec': the value of an `:otf' property.
fn otf_spec(cx: &Leaf<'_>, value: Value) -> Option<romacs_layout_input::OtfSpec> {
    let (script, rest) = cx.pair(value)?;
    let script = if script == Value::NIL { "DFLT".to_string() } else { name_of(cx, script)? };
    let (langsys, rest) = cx.pair(rest).unwrap_or((Value::NIL, Value::NIL));
    let (gsub, rest) = cx.pair(rest).unwrap_or((Value::NIL, Value::NIL));
    let (gpos, _) = cx.pair(rest).unwrap_or((Value::NIL, Value::NIL));
    Some(romacs_layout_input::OtfSpec { script, langsys: name_of(cx, langsys), gsub: otf_features(cx, gsub), gpos: otf_features(cx, gpos) })
}

/// A font-spec reduced to a font-def, its charsets left for the caller.
pub(super) fn font_def_of(cx: &mut Leaf<'_>, spec: Value) -> Result<romacs_layout_input::FontDef, Fault> {
    let [weight, slant, width] = [WEIGHT, SLANT, WIDTH].map(|i| style_name(cx, i, slot(cx, spec, i)));
    let mut def = romacs_layout_input::FontDef {
        family: name_of(cx, slot(cx, spec, FAMILY)),
        foundry: name_of(cx, slot(cx, spec, FOUNDRY)),
        registry: name_of(cx, slot(cx, spec, REGISTRY)).map(|registry| registry.to_lowercase()),
        name: unparse_xlfd(cx, spec, 0),
        weight: weight.as_deref().map(romacs_face::attr::css_weight),
        width: width.as_deref().map(romacs_face::attr::width_class),
        slant: slant.as_deref().map(|name| match name { "italic" => 1, "oblique" => 2, _ => 0 }),
        pixel_size: u32::try_from(pixel_size(cx, spec, 0)).ok().filter(|&size| size > 0),
        ..Default::default()
    };
    let (mut extra, script_table) = (slot(cx, spec, EXTRA), cx.variable_or_nil("script-representative-chars")?);
    while let Some((pair, rest)) = cx.pair(extra) {
        extra = rest;
        let Some((key, value)) = cx.pair(pair) else { continue };
        match name_of(cx, key).as_deref() {
            Some(":lang") => def.lang = symbol_names(cx, value),
            Some(":otf") => def.otf = otf_spec(cx, value),
            Some(":script") => {
                let Some(mut chars) = script_chars(cx, script_table, value) else { continue };
                while let Some((c, more)) = cx.pair(chars) {
                    def.script_chars.extend(script_code(c));
                    chars = more;
                }
            }
            _ => {}
        }
    }
    Ok(def)
}

/// A new fontset's NAME, in XLFD format: its registry, `fontset-*`, the
/// short alias, and the name with registry iso8859-1, its ASCII font.
pub(super) fn fontset_name_parts(cx: &mut Leaf<'_>, name: &str) -> Result<(String, String), Fault> {
    let spec = new_spec(cx)?;
    if !parse_xlfd(cx, name.as_bytes(), spec)? { return Err(Fault::Error("Fontset name must be in XLFD format".into())); }
    let short = name_of(cx, slot(cx, spec, REGISTRY)).unwrap_or_default();
    if !short.starts_with("fontset-") || short.len() < 9 {
        return Err(Fault::Error("Registry field of fontset name must be \"fontset-*\"".into()));
    }
    let registry = cx.intern("iso8859-1");
    cx.record_set(spec, REGISTRY, registry)?;
    let ascii = unparse_xlfd(cx, spec, 0);
    Ok((short, ascii))
}

defsubr! { name = "fontp", gnu = "font.c:3999", effect = Reads,
fn fontp(cx, object: Value; optional extra_type: Value) {
    let kind = FontKind::of(cx, object);
    if extra_type == Value::NIL { return Ok(Value::from_bool(kind.is_some())); }
    let want = FontKind::from_tag(cx, extra_type).ok_or_else(|| Fault::Wrong("font-extra-type", extra_type))?;
    Ok(Value::from_bool(kind == Some(want)))
}}

defsubr! { name = "font-spec", gnu = "font.c:4018", effect = Reads,
fn font_spec(cx; rest args) {
    let spec = new_spec(cx)?;
    let name_key = cx.intern(":name");
    for pair in args.chunks(2) {
        let key = pair[0];
        if cx.kind(key) != Kind::Symbol { return Err(Fault::Wrong("symbolp", key)); }
        let Some(&value) = pair.get(1) else {
            let name = cx.symbol_name(key)?;
            return Err(Fault::Error(format!("No value for key ‘{name}’")));
        };
        if key == name_key {
            let text = cx.string_view(value)?;
            if !parse_name(cx, text.bytes(), spec)? {
                return Err(Fault::Error(format!("Invalid font name: {}", String::from_utf8_lossy(text.bytes()))));
            }
            put_extra(cx, spec, key, value)?;
        } else {
            let index = property_slot(cx, key);
            put(cx, spec, key, index, value)?;
        }
    }
    Ok(spec)
}}

defsubr! { name = "font-get", gnu = "font.c:4210", effect = Reads,
fn font_get(cx, font: Value, key: Value) {
    let kind = check_font(cx, font)?;
    if cx.kind(key) != Kind::Symbol { return Err(Fault::Wrong("symbolp", key)); }
    if let Some(index) = property_slot(cx, key).filter(|&i| i < EXTRA) {
        let value = slot(cx, font, index);
        if !(WEIGHT..=WIDTH).contains(&index) { return Ok(value); }
        return Ok(style_name(cx, index, value).map_or(Value::NIL, |name| cx.intern(&name)));
    }
    let mut extra = slot(cx, font, EXTRA);
    while let Some((entry, rest)) = cx.pair(extra) {
        if let Some((k, v)) = cx.pair(entry) && k == key { return Ok(v); }
        extra = rest;
    }
    // A font-object answers its OpenType capability, (GSUB . GPOS); Romacs's
    // fonts have no combining capability of their own.
    if kind == FontKind::Object && key == cx.intern(":otf") {
        return Ok(cx.pair(slot(cx, font, CAPABILITY)).map_or(Value::NIL, |(_, tables)| tables));
    }
    Ok(Value::NIL)
}}

defsubr! { name = "font-put", gnu = "font.c:4358", effect = Global,
fn font_put(cx, font: Value, prop: Value, val: Value) {
    let index = property_slot(cx, prop);
    if index.is_some() || prop == cx.intern(":name") {
        FontKind::Spec.require(cx, font)?;
    } else {
        check_font(cx, font)?;
    }
    put(cx, font, prop, index, val)?;
    Ok(val)
}}

defsubr! { name = "list-fonts", gnu = "font.c:4394", effect = Reads,
fn list_fonts(cx, font_spec: Value; optional frame: Value, num: Value, prefer: Value) {
    cx.windows().check_live_frame(frame)?;
    FontKind::Spec.require(cx, font_spec)?;
    let limit = if num == Value::NIL { usize::MAX } else {
        let n = num.integer_value().ok_or_else(|| Fault::Wrong("fixnump", num))?;
        if n <= 0 { return Ok(Value::NIL); }
        usize::try_from(n).unwrap_or(usize::MAX)
    };
    if prefer != Value::NIL { FontKind::Spec.require(cx, prefer)?; }
    let query = query_of(cx, font_spec);
    let entities = cx.with_font_host(|host| host.list_fonts(&query)).unwrap_or_default();
    let list = entities.iter().take(limit).map(|entity| make_entity(cx, entity)).collect::<Result<Vec<_>, _>>()?;
    Ok(cx.list(&list))
}}

defsubr! { name = "find-font", gnu = "font.c:4466", effect = Reads,
fn find_font(cx, font_spec: Value; optional frame: Value) {
    cx.windows().check_live_frame(frame)?;
    FontKind::Spec.require(cx, font_spec)?;
    let query = query_of(cx, font_spec);
    let first = cx.with_font_host(|host| host.list_fonts(&query).into_iter().next()).flatten();
    match first { Some(entity) => make_entity(cx, &entity), None => Ok(Value::NIL) }
}}

defsubr! { name = "font-family-list", gnu = "font.c:4442", effect = Reads,
fn font_family_list(cx; optional frame: Value) {
    cx.windows().check_live_frame(frame)?;
    let families = cx.with_font_host(crate::display_host::DisplayHost::font_families).unwrap_or_default();
    let mut list = Value::NIL;
    for family in families.iter().rev() { let name = cx.string(family); list = cx.cons(name, list); }
    Ok(list)
}}

defsubr! { name = "font-xlfd-name", gnu = "font.c:4478", effect = Reads,
fn font_xlfd_name(cx, font: Value; optional fold_wildcards: Value, _long_xlfds: Value) {
    let kind = check_font(cx, font)?;
    let mut name = match (kind, name_of(cx, slot(cx, font, NAME))) {
        (FontKind::Object, Some(name)) if name.starts_with('-') => name,
        _ => {
            let pixels = if kind == FontKind::Object { slot(cx, font, SIZE).integer_value().unwrap_or(0) } else { 0 };
            let name = unparse_xlfd(cx, font, pixels);
            if name.len() >= 256 && _long_xlfds == Value::NIL { return Ok(Value::NIL); }
            name
        }
    };
    if fold_wildcards != Value::NIL {
        while let Some(at) = name.find("-*-*") { name.replace_range(at..at + 2, ""); }
    }
    Ok(cx.string(&name))
}}

defsubr! { name = "query-font", gnu = "font.c:5277", effect = Reads,
fn query_font(cx, font_object: Value) {
    FontKind::Object.require(cx, font_object)?;
    let items = [NAME, FILE, SIZE, MAX_WIDTH, ASCENT, DESCENT, SPACE_WIDTH, AVERAGE_WIDTH, CAPABILITY]
        .map(|index| slot(cx, font_object, index));
    Ok(cx.vector(&items))
}}

defsubr! { name = "font-has-char-p", gnu = "font.c:5335", effect = Reads,
fn font_has_char_p(cx, font: Value, ch: Value; optional frame: Value) {
    check_font(cx, font)?;
    let c = super::str::character(ch)?;
    if frame != Value::NIL && cx.kind(frame) != Kind::Frame { return Err(Fault::Wrong("framep", frame)); }
    let Some(object) = open(cx, font)? else { return Ok(Value::NIL) };
    let Some(opened) = opened_of(cx, object) else { return Ok(Value::NIL) };
    Ok(Value::from_bool(glyph_metrics(cx, &opened, c).is_some()))
}}

// Fopen_font: at SIZE pixels, points when a float, or the entity's own; 0 is
// 120, as in GNU.
defsubr! { name = "open-font", gnu = "font.c:5242", effect = Reads,
fn open_font(cx, font_entity: Value; optional size: Value, frame: Value) {
    FontKind::Entity.require(cx, font_entity)?;
    cx.face_frame(frame, true)?;
    let pixels = if size == Value::NIL {
        // An entity without a size opens at the frame's, as ftcrfont_open.
        match slot(cx, font_entity, SIZE).integer_value().unwrap_or(0) { 0 => frame_pixel_size(cx)?, n => n }
    } else {
        let pixels = if let Some(n) = size.integer_value() {
            n
        } else if let Ok(points) = cx.float_value(size) {
            px::truncate64(points * 96.0 / 72.27 + 0.5)
        } else {
            return Err(Fault::Wrong("numberp", size));
        };
        if !(i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&pixels) { return Err(Fault::Range(font_entity, size)); }
        if pixels == 0 { 120 } else { pixels }
    };
    let Some(entity) = entity_of(cx, font_entity) else { return Ok(Value::NIL) };
    Ok(open_entity(cx, &entity, pixels)?.unwrap_or(Value::NIL))
}}

/// `font_match_p`'s style and size test: FONT differs from SPEC in nothing
/// SPEC names (`font_score`, zero).
fn matches_spec(cx: &Leaf<'_>, spec: Value, font: Value) -> bool {
    for index in [FOUNDRY, FAMILY, ADSTYLE, REGISTRY] {
        let (want, have) = (slot(cx, spec, index), slot(cx, font, index));
        if want != Value::NIL && have != Value::NIL && want != have { return false; }
    }
    for index in [WEIGHT, SLANT, WIDTH] {
        let (want, have) = (slot(cx, spec, index), slot(cx, font, index));
        if want != Value::NIL && want != have && have.integer_value().is_some()
            && style_numeric(want) != style_numeric(have) { return false; }
    }
    // font_score's size: a size named must be the font's, its dpi and
    // average width with it.
    let have = slot(cx, font, SIZE).integer_value().unwrap_or(0);
    if slot(cx, spec, SIZE) == Value::NIL || have <= 0 { return true; }
    let same = |index| { let want = slot(cx, spec, index); want == Value::NIL || want == slot(cx, font, index) };
    pixel_size(cx, spec, 0) == have && same(DPI) && same(AVGWIDTH)
}

/// `font_check_otf_features`: TABLE has SCRIPT, its LANGSYS or default one,
/// and it has each feature wanted and none unwanted.
fn otf_features_match(table: &crate::OtfTable, spec: &romacs_layout_input::OtfSpec, features: &[(String, bool)]) -> bool {
    let Some((_, langs)) = table.iter().find(|(tag, _)| *tag == spec.script) else { return false };
    let lang = match &spec.langsys {
        Some(tag) => langs.iter().find(|(lang, _)| lang.as_ref() == Some(tag)),
        None => langs.iter().find(|(lang, _)| lang.is_none()).or(langs.first()),
    };
    lang.is_some_and(|(_, present)| features.iter().all(|(tag, wanted)| present.contains(tag) == *wanted))
}

defsubr! { name = "font-match-p", gnu = "font.c:5492", effect = Reads,
fn font_match_p(cx, spec: Value, font: Value) {
    FontKind::Spec.require(cx, spec)?;
    let is_object = check_font(cx, font)? == FontKind::Object;
    if !matches_spec(cx, spec, font) { return Ok(Value::NIL); }
    let mut extra = slot(cx, spec, EXTRA);
    while let Some((pair, rest)) = cx.pair(extra) {
        extra = rest;
        let Some((key, value)) = cx.pair(pair) else { continue };
        match name_of(cx, key).as_deref() {
            Some(":lang") => return Ok(Value::NIL),
            Some(":script") => {
                let table = cx.variable_or_nil("script-representative-chars")?;
                let Some(chars) = script_chars(cx, table, value) else { continue };
                if !is_object { return Ok(Value::NIL); }
                let Some(opened) = opened_of(cx, font) else { return Ok(Value::NIL) };
                if !script_matches(cx, &opened, chars) { return Ok(Value::NIL); }
            }
            Some(":otf") => {
                if !is_object { return Ok(Value::NIL); }
                let (Some(spec), Some(opened)) = (otf_spec(cx, value), opened_of(cx, font)) else { return Ok(Value::NIL) };
                if !spec.gsub.is_empty() && !otf_features_match(&opened.otf.0, &spec, &spec.gsub) { return Ok(Value::NIL); }
                if !spec.gpos.is_empty() && !otf_features_match(&opened.otf.1, &spec, &spec.gpos) { return Ok(Value::NIL); }
            }
            _ => {}
        }
    }
    Ok(Value::TRUE)
}}

/// A script list requires every character, a vector any one of them.
fn script_matches(cx: &mut Leaf<'_>, opened: &crate::OpenedFont, mut chars: Value) -> bool {
    let has = |cx: &mut Leaf<'_>, c| script_code(c).and_then(|code| glyph_metrics(cx, opened, code)).is_some();
    if let Ok(any) = cx.vector_values(chars) {
        return any.is_empty() || any.into_iter().any(|c| has(cx, c));
    }
    while let Some((c, more)) = cx.pair(chars) {
        if !has(cx, c) { return false; }
        chars = more;
    }
    true
}

/// Representative characters use the low word of an integer in the script table.
fn script_code(value: Value) -> Option<u32> {
    Some(crate::repr::low_word(value.integer_value()?.cast_unsigned()))
}

/// SCRIPT's row of `script-representative-chars`, its cdr.
fn script_chars(cx: &Leaf<'_>, mut table: Value, script: Value) -> Option<Value> {
    while let Some((row, next)) = cx.pair(table) {
        table = next;
        if let Some((name, chars)) = cx.pair(row) && name == script { return Some(chars); }
    }
    None
}

defsubr! { name = "font-face-attributes", gnu = "font.c:4278", effect = Reads,
fn font_face_attributes(cx, font: Value; optional frame: Value) {
    cx.face_frame(frame, true)?;
    let font = if matches!(cx.kind(font), Kind::String | Kind::Bytes) {
        let spec = new_spec(cx)?;
        let text = cx.string_text(font)?;
        if !parse_name(cx, text.as_bytes(), spec)? { return Err(signal(cx, "Invalid font name", font)); }
        spec
    } else if FontKind::of(cx, font).is_some() { font } else { return Err(signal(cx, "Invalid font object", font)); };
    let mut items = Vec::with_capacity(10);
    let family = slot(cx, font, FAMILY);
    if family != Value::NIL {
        let name = name_of(cx, family).unwrap_or_default();
        items.extend([cx.intern(":family"), cx.string(&name)]);
    }
    let size = slot(cx, font, SIZE);
    let height = if let Some(pixels) = size.integer_value() {
        let tenths = px::signed64(pixels.wrapping_mul(10));
        Some(px::truncate64(tenths * 72.27 / font_dpi(cx, font) + 0.5))
    } else { cx.float_value(size).ok().map(|points| px::truncate64(points).wrapping_mul(10)) };
    if let Some(height) = height {
        items.extend([cx.intern(":height"), super::checked_fixnum(height)?]);
    }
    for (key, index) in [(":weight", WEIGHT), (":slant", SLANT), (":width", WIDTH)] {
        if let Some(name) = style_face_name(cx, index, slot(cx, font, index)) {
            items.extend([cx.intern(key), cx.intern(&name)]);
        }
    }
    Ok(cx.list(&items))
}}

/// `validate_subarray`: negative indices count from the end. Check both
/// bounds' types before reporting a range error with the original arguments.
fn glyph_range(object: Value, from: Value, to: Value, size: usize) -> Result<std::ops::Range<usize>, Fault> {
    let bound = |v: Value| {
        let n = v.integer_value().ok_or_else(|| Fault::Wrong("integerp", v))?;
        let i = usize::try_from(n.unsigned_abs()).ok();
        Ok(if n < 0 { i.and_then(|i| size.checked_sub(i)) } else { i })
    };
    match (bound(from)?, bound(to)?) {
        (Some(start), Some(end)) if start <= end && end <= size => Ok(start..end),
        _ => Err(Fault::Range3(object, from, to)),
    }
}

fn glyph_chars(cx: &mut Leaf<'_>, object: Value, from: Value, to: Value) -> Result<Vec<u32>, Fault> {
    if object == Value::NIL {
        let span = cx.text_span(from, to, true)?;
        return Ok(if span.multibyte {
            String::from_utf8_lossy(&span.bytes).chars().map(u32::from).collect()
        } else {
            span.bytes.iter().copied().map(u32::from).collect()
        });
    }
    if let Some(values) = cx.vector_slots(object) {
        let range = glyph_range(object, from, to, values.len())?;
        return values[range].iter().copied().map(super::str::character).collect();
    }
    let string = cx.string_ref(object).ok_or_else(|| Fault::Wrong("arrayp", object))?;
    let range = glyph_range(object, from, to, string.len())?;
    let mut chars = Vec::with_capacity(range.len());
    chars.extend(cx.string_view_from(object, range.start)?.chars().take(range.len()));
    Ok(chars)
}

defsubr! { name = "font-get-glyphs", gnu = "font.c:5362", effect = Reads,
fn font_get_glyphs(cx, font_object: Value, from: Value, to: Value; optional object: Value) {
    FontKind::Object.require(cx, font_object)?;
    let chars = glyph_chars(cx, object, from, to)?;
    if chars.is_empty() { return Ok(Value::NIL); }
    let Some(opened) = opened_of(cx, font_object) else { return Ok(Value::NIL) };
    let mut glyphs = Vec::with_capacity(chars.len());
    for (index, code) in chars.into_iter().enumerate() {
        let Some(m) = glyph_metrics(cx, &opened, code) else {
            glyphs.push(Value::NIL);
            continue;
        };
        let i = super::checked_fixnum(index)?;
        let integer = Value::expect_fixnum;
        glyphs.push(cx.vector(&[i, i, Value::expect_fixnum(code), Value::expect_fixnum(m.code),
            integer(m.width), integer(m.lbearing), integer(m.rbearing), integer(m.ascent), integer(m.descent), Value::NIL]));
    }
    Ok(cx.vector_from(glyphs))
}}

// Fclear_font_cache: the display forgets its fonts, and what was resolved
// from them goes, as free_realized_fontsets.
defsubr! { name = "clear-font-cache", gnu = "font.c:4576", effect = Global,
fn clear_font_cache(cx) -> Value {
    cx.with_font_host(crate::display_host::DisplayHost::clear_font_cache);
    cx.forget_font_objects();
    cx.fontsets_mut().touch();
    cx.note_fontset_change();
    Value::NIL
}}

defsubr! { name = "font-info", gnu = "font.c:5594", effect = Reads,
fn font_info(cx, name: Value; optional frame: Value) {
    let is_font = FontKind::of(cx, name).is_some();
    if !is_font && !matches!(cx.kind(name), Kind::String | Kind::Bytes) { return Err(Fault::Wrong("stringp", name)); }
    cx.windows().check_live_frame(frame)?;
    if !cx.has_font_host() {
        // The initial terminal's one font is "tty" (VM2-WIN5), whose
        // metrics are the frame's canonical character, which the host lays
        // out. Any other font does not open.
        if is_font || !cx.string_view(name).is_ok_and(|n| n.bytes() == b"tty") { return Ok(Value::NIL); }
        let width = cx.windows().frame_char_size(frame, true)?;
        let height = cx.windows().frame_char_size(frame, false)?;
        let zero = Value::expect_fixnum(0);
        let format = cx.intern("x");
        let capability = cx.cons(format, Value::NIL);
        return Ok(cx.vector(&[name, name, height, height, zero, zero, zero, width, height, zero, width, width, Value::NIL, capability]));
    }
    let font = if is_font { name } else {
        let spec = new_spec(cx)?;
        let text = cx.string_view(name)?;
        if !parse_name(cx, text.bytes(), spec)? { return Ok(Value::NIL); }
        spec
    };
    let Some(object) = open(cx, font)? else { return Ok(Value::NIL) };
    let get = |index| slot(cx, object, index);
    let (ascent, descent) = (get(ASCENT).integer_value().unwrap_or(0), get(DESCENT).integer_value().unwrap_or(0));
    let zero = Value::expect_fixnum(0);
    let values = [get(NAME), get(FULLNAME), get(SIZE), super::checked_fixnum(ascent + descent)?, zero, zero, zero,
        get(MAX_WIDTH), Value::expect_fixnum(ascent), Value::expect_fixnum(descent),
        get(SPACE_WIDTH), get(AVERAGE_WIDTH), get(FILE), get(CAPABILITY)];
    Ok(cx.vector(&values))
}}

fn character_position(cx: &mut Leaf<'_>, position: Value) -> Out {
    let shape = cx.buffer_shape()?;
    let at = position.integer_value().or_else(|| cx.marker_position(position))
        .ok_or_else(|| Fault::Wrong("integer-or-marker-p", position))?;
    if !(shape.begv <= at && at < shape.zv) {
        return Err(Fault::Range3(position, Value::expect_fixnum(shape.begv), Value::expect_fixnum(shape.zv)));
    }
    Ok(Value::expect_fixnum(at))
}

defsubr! { name = "internal-char-font", gnu = "font.c:4762", effect = Reads,
fn internal_char_font(cx, position: Value; optional ch: Value) -> Next {
    if position == Value::NIL {
        let Some(c) = ch.integer_value().filter(|c| (0..=0x3f_ff_ff).contains(c)) else { return Err(Fault::Wrong("characterp", ch)) };
        // Without a display, terminal_glyph_code: the initial terminal has none.
        if !cx.has_font_host() { return Ok(Step::Done(Value::NIL)); }
        return Ok(Step::Done(char_font(cx, c)?));
    }
    let at = character_position(cx, position)?;
    let code = ch.integer_value();
    if ch != Value::NIL && code.is_none_or(|c| c < 0) { return Err(Fault::Wrong("wholenump", ch)); }
    let buffer = cx.current_buffer()?;
    if cx.windows().get_buffer_window(buffer, Value::NIL)? == Value::NIL || !cx.has_font_host() {
        return Ok(Step::Done(Value::NIL));
    }
    if let Some(code) = code { return Ok(Step::Done(char_font(cx, code)?)); }
    let f = cx.intern("char-after");
    Ok(Step::Call { f, args: vec![at], then: font_of_char, saved: vec![] })
}}
fn font_of_char(cx: &mut Leaf<'_>, ch: Value, _: &[Value]) -> Next {
    Ok(Step::Done(match ch.integer_value() { Some(c) => char_font(cx, c)?, None => Value::NIL }))
}

defsubr! { name = "font-at", gnu = "font.c:5503", effect = Reads,
fn font_at(cx, position: Value; optional window: Value, string: Value) -> Step {
    // decode_live_window, then the window's buffer.
    let f = cx.intern("window-buffer");
    Step::Call { f, args: vec![window], then: font_at_window, saved: vec![position, string] }
}}
fn font_at_window(cx: &mut Leaf<'_>, buffer: Value, saved: &[Value]) -> Next {
    let (position, string) = (saved[0], saved[1]);
    if string == Value::NIL {
        if buffer != cx.current_buffer()? { return Err(Fault::Error("Specified window is not displaying the current buffer".into())); }
        let at = character_position(cx, position)?;
        if !cx.has_font_host() { return Ok(Step::Done(Value::NIL)); }
        let f = cx.intern("char-after");
        return Ok(Step::Call { f, args: vec![at], then: font_object_of_char, saved: vec![] });
    }
    let at = position.integer_value().ok_or_else(|| Fault::Wrong("fixnump", position))?;
    cx.string_shape(string)?;
    let ch = match usize::try_from(at) { Ok(at) => cx.string_char(string, at)?, Err(_) => None };
    let Some(ch) = ch else { return Err(Fault::Range(string, position)) };
    if !cx.has_font_host() { return Ok(Step::Done(Value::NIL)); }
    font_object_of_char(cx, Value::expect_fixnum(ch), &[])
}
fn font_object_of_char(cx: &mut Leaf<'_>, ch: Value, _: &[Value]) -> Next {
    let found = match ch.integer_value() { Some(c) => char_font(cx, c)?, None => Value::NIL };
    Ok(Step::Done(cx.pair(found).map_or(Value::NIL, |(object, _)| object)))
}

#[cfg(test)]
mod tests {
    use super::{Fault, Leaf, Value, glyph_chars, glyph_range};

    #[test]
    fn font_names_keep_family_style_size_and_encoding() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        for (name, expected) in [
            ("-*-Iosevka-bold-i-*-16-*-iso10646-1", "(Iosevka bold i 16 iso10646-1)"),
            ("-*-Acme-Sans-bold-r-normal-*-16-120-96-96-m-100-iso8859-1", "(Acme-Sans bold r 16 iso8859-1)"),
            ("Acme-12.5:bold:italic:dpi=144", "(Acme bold italic 12.5 nil)"),
            ("Acme Semi-Bold Bold Italic 13", "(Acme bold italic 13.0 nil)"),
        ] {
            let form = format!(r#"(let ((f (font-spec :name "{name}")))
                (list (font-get f :family) (font-get f :weight) (font-get f :slant)
                      (font-get f :size) (font-get f :registry)))"#);
            let result = vm.eval_source_raw(&form)?;
            assert_eq!(vm.display(result)?, expected, "{name}");
        }
        Ok(())
    }

    #[test]
    fn font_properties_keep_slot_numbers_and_error_data() {
        use super::super::printed;
        assert_eq!(printed(r#"(let ((f (font-spec :name "Acme-12:weight=bold:width=condensed:pixelsize=17:spacing=m"
                                      :registry "ISO10646-1" :lang 'en :script 'latin)))
            (list (font-get f :family) (font-get f :weight) (font-get f :width) (font-get f :size)
                  (font-get f :spacing) (font-get f :registry) (font-get f :lang) (font-get f :script)))"#),
            "(Acme bold condensed 17 100 iso10646-1 en latin)");
        assert_eq!(printed(r#"(let ((f (font-spec :name "-*-Acme-bold-r-normal-*-*-125-96-96-m-~80-iso10646-1")))
            (list (font-get f :size) (font-get f :dpi) (font-get f :spacing) (font-get f :avgwidth)))"#),
            "(12.5 96 100 80)");
        assert_eq!(printed("(list (condition-case e (font-spec :weight '(bad)) (error e))
                                  (condition-case e (font-put (font-spec) :weight '(bad . value)) (error e)))"),
            r#"((error "invalid font property" :weight bad) (error "invalid font property" (:weight bad . value)))"#);
    }

    #[test]
    fn font_records_check_both_tag_and_length() {
        assert_eq!(super::super::printed("(list (fontp (font-spec)) (fontp (record 'font-spec 1))
            (condition-case e (font-put nil :lang 'foo) (error e))
            (condition-case e (font-put nil :foo 'foo) (error e)))"),
            "(t nil (wrong-type-argument font-spec nil) (wrong-type-argument font nil))");
    }

    #[test]
    fn glyph_slices_count_characters_and_check_only_selected_slots() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let string = cx.string("xλ界z");
        let from = Value::expect_fixnum(-3);
        let to = Value::expect_fixnum(-1);
        let vector = cx.vector(&[Value::NIL, Value::expect_fixnum(955), Value::expect_fixnum(30_028), Value::TRUE]);
        for object in [string, vector] {
            assert!(matches!(glyph_chars(&mut cx, object, from, to), Ok(chars) if chars == [955, 30_028]));
        }
        let first = Value::expect_fixnum(0);
        assert!(matches!(glyph_chars(&mut cx, vector, first, to), Err(Fault::Wrong("characterp", Value::NIL))));
    }

    #[test]
    fn glyph_indices_check_types_before_reporting_original_bounds() {
        let start = Value::expect_fixnum(-5);
        let end = Value::expect_fixnum(1);
        assert!(matches!(glyph_range(Value::TRUE, start, Value::NIL, 4), Err(Fault::Wrong("integerp", Value::NIL))));
        assert!(matches!(glyph_range(Value::TRUE, start, end, 4),
            Err(Fault::Range3(Value::TRUE, a, b)) if a == start && b == end));
    }
}
