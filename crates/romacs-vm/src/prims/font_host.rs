//! Convert font records at the display boundary and retain opened objects by entity and size.
use super::{Fault, Leaf, Out, Value};
use super::font_name::{unparse_fcname, unparse_xlfd};
use super::font_record::{
    ASCENT, AVERAGE_WIDTH, AVGWIDTH, CAPABILITY, DESCENT, DPI, EXTRA, FAMILY, FILE, FOUNDRY,
    FULLNAME, FontKind, MAX_WIDTH, NAME, REGISTRY, SIZE, SLANT, SPACE_WIDTH, SPACING, TYPE,
    WEIGHT, WIDTH, check_font, name_of, slot, style_by_number, style_numeric,
};
use crate::display_host::{FontEntity, FontQuery, GlyphMetrics, OpenedFont};
use romacs_display_protocol::px;

/// The backend GNU's pgtk build reports for its fonts (`font-backend`).
pub(crate) const BACKEND: &str = "ftcrhb";

fn entity_slots(cx: &mut Leaf<'_>, entity: &FontEntity, slots: &mut [Value]) {
    slots[TYPE] = cx.intern(BACKEND);
    slots[FOUNDRY] = entity.foundry.as_deref().map_or(Value::NIL, |name| cx.intern(name));
    slots[FAMILY] = cx.intern(&entity.family);
    slots[REGISTRY] = cx.intern(&entity.registry);
    for (index, numeric) in [(WEIGHT, entity.weight), (SLANT, entity.slant), (WIDTH, entity.width)] {
        slots[index] = style_by_number(index, numeric).map_or(Value::NIL, Value::expect_fixnum);
    }
    slots[SIZE] = Value::expect_fixnum(0);
    slots[SPACING] = entity.spacing.map_or(Value::NIL, Value::expect_fixnum);
    slots[AVGWIDTH] = Value::expect_fixnum(0);
    // ftfont.c keeps the face's file and index as :font-entity.
    let file = cx.string(&entity.file);
    let place = cx.cons(file, Value::expect_fixnum(entity.index));
    let key = cx.intern(":font-entity");
    let entry = cx.cons(key, place);
    slots[EXTRA] = cx.cons(entry, Value::NIL);
}
pub(super) fn make_entity(cx: &mut Leaf<'_>, entity: &FontEntity) -> Out {
    let mut slots = FontKind::Entity.slots(cx);
    entity_slots(cx, entity, &mut slots);
    cx.record(slots)
}
/// The entity behind ENTITY's record, read back from its slots.
pub(super) fn entity_of(cx: &mut Leaf<'_>, font: Value) -> Option<FontEntity> {
    let key = cx.intern(":font-entity");
    let mut extra = slot(cx, font, EXTRA);
    let mut place = None;
    while let Some((entry, rest)) = cx.pair(extra) {
        if let Some((k, v)) = cx.pair(entry) && k == key { place = cx.pair(v); }
        extra = rest;
    }
    let (file, index) = place?;
    let query = query_of(cx, font);
    Some(FontEntity {
        foundry: query.foundry,
        family: query.family?,
        weight: query.weight?,
        slant: query.slant?,
        width: query.width?,
        spacing: query.spacing,
        registry: query.registry.unwrap_or_default(),
        file: name_of(cx, file)?,
        index: u32::try_from(index.integer_value()?).ok()?,
    })
}
/// OPENED's font-object: the one made when the display first opened that
/// font at that size, as font.c `font_open_entity` returns the object on the
/// entity's list, else a new one, kept. So a font asked for again (by
/// `char-displayable-p` in a mode line, at every redisplay) costs a lookup,
/// not a record, two names and its OpenType tables.
fn font_object(cx: &mut Leaf<'_>, opened: &OpenedFont) -> Out {
    if let Some(object) = cx.cached_font_object(&opened.entity, opened.pixel_size) { return Ok(object); }
    let object = make_object(cx, opened)?;
    cx.cache_font_object(opened.entity.clone(), opened.pixel_size, object);
    Ok(object)
}

/// `font_build_object`: the opened font's record, named as GNU names it.
fn make_object(cx: &mut Leaf<'_>, opened: &OpenedFont) -> Out {
    let mut slots = FontKind::Object.slots(cx);
    entity_slots(cx, &opened.entity, &mut slots);
    let object = cx.record(slots)?;
    let xlfd = unparse_xlfd(cx, object, opened.pixel_size);
    let full = unparse_fcname(cx, object, opened.pixel_size);
    let integer = Value::expect_fixnum;
    let name = cx.font_name_string(&xlfd)?;
    let full = cx.string(&full);
    let file = cx.string(&opened.entity.file);
    // font-info's CAPABILITY, (opentype GSUB . GPOS) as hbfont.c gives it.
    let gsub = otf_list(cx, &opened.otf.0);
    let gpos = otf_list(cx, &opened.otf.1);
    let tables = cx.cons(gsub, gpos);
    let format = cx.intern("opentype");
    let capability = cx.cons(format, tables);
    for (index, value) in [(SIZE, integer(opened.pixel_size)), (NAME, name), (FULLNAME, full), (FILE, file),
        (ASCENT, integer(opened.ascent)), (DESCENT, integer(opened.descent)), (MAX_WIDTH, integer(opened.max_width)),
        (SPACE_WIDTH, integer(opened.space_width)), (AVERAGE_WIDTH, integer(opened.average_width)), (CAPABILITY, capability)] {
        cx.record_set(object, index, value)?;
    }
    Ok(object)
}

/// ((SCRIPT (LANGSYS FEATURE ...) ...) ...), each tag a symbol.
fn otf_list(cx: &mut Leaf<'_>, table: &crate::OtfTable) -> Value {
    let mut scripts = Vec::new();
    for (script, langs) in table {
        let mut entries = Vec::new();
        for (lang, features) in langs {
            let mut list = Value::NIL;
            for feature in features.iter().rev() { let tag = cx.intern(feature); list = cx.cons(tag, list); }
            let lang = lang.as_deref().map_or(Value::NIL, |tag| cx.intern(tag));
            entries.push(cx.cons(lang, list));
        }
        let list = cx.list(&entries);
        let tag = cx.intern(script);
        scripts.push(cx.cons(tag, list));
    }
    cx.list(&scripts)
}

/// The query FONT's properties make (`font_list_entities`).
pub(super) fn query_of(cx: &Leaf<'_>, font: Value) -> FontQuery {
    FontQuery {
        family: name_of(cx, slot(cx, font, FAMILY)),
        foundry: name_of(cx, slot(cx, font, FOUNDRY)),
        weight: style_numeric(slot(cx, font, WEIGHT)),
        slant: style_numeric(slot(cx, font, SLANT)),
        width: style_numeric(slot(cx, font, WIDTH)),
        spacing: slot(cx, font, SPACING).integer_value(),
        registry: name_of(cx, slot(cx, font, REGISTRY)),
    }
}

/// The XLFD name of the font a def was realized to.
pub(super) fn opened_name(cx: &mut Leaf<'_>, font: &romacs_layout_input::OpenedDefFont) -> Result<Option<String>, Fault> {
    let Some(opened) = cx.with_font_host(|host| host.opened_def_font(font)).flatten() else { return Ok(None) };
    let object = font_object(cx, &opened)?;
    Ok(name_of(cx, slot(cx, object, NAME)))
}

pub(super) fn font_dpi(cx: &Leaf<'_>, font: Value) -> f64 {
    px::signed64(slot(cx, font, DPI).integer_value().unwrap_or(96))
}

/// `font_pixel_size`: an integer size, else points at the frame's 96 dpi.
pub(super) fn pixel_size(cx: &Leaf<'_>, font: Value, default: i64) -> i64 {
    let size = slot(cx, font, SIZE);
    if let Some(n) = size.integer_value() { return if n > 0 { n } else { default }; }
    match cx.float_value(size) {
        Ok(points) => px::truncate64(points * font_dpi(cx, font) / 72.0 + 0.5),
        Err(_) => default,
    }
}
/// The default face's pixel size, as GNU's frame font's.
pub(super) fn frame_pixel_size(cx: &Leaf<'_>) -> Result<i64, Fault> {
    Ok(px::truncate(cx.default_font_request()?.pixel_size.round()))
}
/// `font_open_entity` and friends: FONT (spec, entity or object) opened on
/// the display, a spec filled from the default face as `font_load_for_lface`
/// does. None when nothing matches or opens.
pub(super) fn open(cx: &mut Leaf<'_>, font: Value) -> Result<Option<Value>, Fault> {
    let kind = check_font(cx, font)?;
    if kind == FontKind::Object { return Ok(Some(font)); }
    let default = frame_pixel_size(cx)?;
    let size = pixel_size(cx, font, default);
    let entity = if kind == FontKind::Entity { entity_of(cx, font) } else {
        let mut query = query_of(cx, font);
        if query.family.is_none() { query.family = Some(cx.default_font_request()?.family); }
        cx.with_font_host(|host| host.list_fonts(&query).into_iter().next()).flatten()
    };
    let Some(entity) = entity else { return Ok(None) };
    open_entity(cx, &entity, size)
}

pub(super) fn open_entity(cx: &mut Leaf<'_>, entity: &FontEntity, pixels: i64) -> Result<Option<Value>, Fault> {
    cx.with_font_host(|host| host.open_font(entity, pixels)).flatten()
        .map(|opened| font_object(cx, &opened)).transpose()
}

/// The frame's font's name while the frame is on a display: the default
/// face's font, the one its ASCII characters draw with.
pub(crate) fn frame_font(cx: &mut Leaf<'_>) -> Result<Option<String>, Fault> {
    face_font(cx, "default", ' ')
}

/// xfaces.c `Fface_font` on a display: the name of the font the face FACE
/// draws CH with, as painting resolves it from the face's family and
/// pixel size. None without a display, or for a face painting cannot
/// realize.
pub(crate) fn face_font(cx: &mut Leaf<'_>, face: &str, ch: char) -> Result<Option<String>, Fault> {
    if !cx.has_font_host() { return Ok(None); }
    let Ok(request) = cx.face_font_request(face) else { return Ok(None) };
    let key = request.key();
    if ch == ' ' && let Some(name) = cx.cached_face_font(&key) { return Ok(Some(name)); }
    let Some((opened, _)) = cx.with_font_host(|host| host.char_font(&request, ch)).flatten() else { return Ok(None) };
    // font_build_object's name: the entity's XLFD at the opened size.
    let entity = make_entity(cx, &opened.entity)?;
    let name = unparse_xlfd(cx, entity, opened.pixel_size);
    if ch == ' ' { cx.cache_face_font(key, name.clone()); }
    Ok(Some(name))
}

/// The `OpenedFont` a font-object is.
pub(super) fn opened_of(cx: &mut Leaf<'_>, font: Value) -> Option<OpenedFont> {
    let entity = entity_of(cx, font)?;
    let size = slot(cx, font, SIZE).integer_value()?;
    cx.with_font_host(|host| host.open_font(&entity, size)).flatten()
}

pub(super) fn glyph_metrics(cx: &mut Leaf<'_>, font: &OpenedFont, code: u32) -> Option<GlyphMetrics> {
    let c = char::from_u32(code)?;
    cx.with_font_host(|host| host.glyph_metrics(font, c)).flatten()
}

/// The font and glyph code the frame draws CH with: (FONT-OBJECT . CODE).
pub(super) fn char_font(cx: &mut Leaf<'_>, ch: i64) -> Out {
    let Some(ch) = u32::try_from(ch).ok().and_then(char::from_u32) else { return Ok(Value::NIL) };
    let request = cx.default_font_request()?;
    let Some((opened, code)) = cx.with_font_host(|host| host.char_font(&request, ch)).flatten() else { return Ok(Value::NIL) };
    let object = font_object(cx, &opened)?;
    Ok(cx.cons(object, Value::expect_fixnum(code)))
}

#[cfg(test)]
mod tests {
    use crate::{DisplayHost, FaceFont, FontEntity, FontQuery, OpenedFont, Vm};

    struct Fonts;

    impl DisplayHost for Fonts {
        fn window_system(&self) -> &'static str { "pgtk" }
        fn display_name(&self) -> String { String::new() }
        fn font_families(&mut self) -> Vec<String> { vec!["Mono".into()] }

        fn list_fonts(&mut self, _: &FontQuery) -> Vec<FontEntity> {
            vec![FontEntity {
                foundry: Some("Acme".into()), family: "Mono".into(), weight: 80, slant: 100,
                width: 100, spacing: Some(100), registry: "iso10646-1".into(),
                file: "Mono.ttf".into(), index: 3,
            }]
        }

        fn open_font(&mut self, entity: &FontEntity, pixel_size: i64) -> Option<OpenedFont> {
            assert_eq!(entity, &self.list_fonts(&FontQuery::default())[0]);
            Some(OpenedFont {
                entity: entity.clone(), pixel_size, ascent: 10, descent: 4, max_width: 8,
                space_width: 7, average_width: 8, otf: std::sync::Arc::default(),
            })
        }

        fn char_font(&mut self, _: &FaceFont, _: char) -> Option<(OpenedFont, u32)> { None }
    }

    #[test]
    fn opened_font_identity_follows_entity_size_and_cache_lifetime() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.set_display_host(Some(Box::new(Fonts)));
        assert!(vm.open_display());
        vm.set_collection_floor(1);
        let result = vm.eval_source_raw(r#"(let* ((e (find-font (font-spec :family "Mono")))
                 (a (open-font e 14)) (b (open-font e 16)))
            (garbage-collect)
            (list (fontp a 'font-object) (eq a (open-font e 14)) (eq a b)
                  (aref (query-font b) 2)
                  (progn (clear-font-cache) (eq a (open-font e 14)))))"#)?;
        assert_eq!(vm.display(result)?, "(t t nil 16 nil)");
        Ok(())
    }
}
