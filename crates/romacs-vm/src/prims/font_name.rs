//! GNU font.c names. XLFD, Fontconfig and GTK write into a font-spec in field order.
use super::{Fault, Leaf, Value};
use super::font_xlfd::{self, expand_wildcards};
use super::font_record::{
    ADSTYLE, AVGWIDTH, DPI, FAMILY, FOUNDRY, REGISTRY, SIZE, SLANT, SPACING, WEIGHT, WIDTH,
    name_of, property_slot, slot, spacing, style_by_number, style_name, style_value, validate,
};
use romacs_display_protocol::px;
use std::fmt::Write;

/// `font_intern_prop`: "*" is nil; all digits an integer unless `FORCE_SYMBOL`.
pub(super) fn intern_prop(cx: &mut Leaf<'_>, text: &[u8], force_symbol: bool) -> Value {
    if text == b"*" { return Value::NIL; }
    if !force_symbol && !text.is_empty() && text.iter().all(u8::is_ascii_digit)
        && let Some(n) = std::str::from_utf8(text).ok().and_then(|t| t.parse::<i64>().ok())
        && let Ok(n) = Value::integer(n) {
        return n;
    }
    cx.intern(&String::from_utf8_lossy(text))
}
/// `FONT_SET_STYLE`: NAME's value, registering a name the table lacks.
fn set_style(cx: &mut Leaf<'_>, font: Value, slot_index: usize, name: &str) -> Result<(), Fault> {
    let encoded = style_value(cx, slot_index, name, true).unwrap();
    cx.record_set(font, slot_index, Value::expect_fixnum(encoded))
}
/// C strtod over the start of TEXT.
fn strtod(text: &[u8]) -> (f64, usize) {
    let end = text.iter().position(|b| !(b.is_ascii_digit() || *b == b'.')).unwrap_or(text.len());
    (std::str::from_utf8(&text[..end]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0), end)
}

// font.c XLFD field indices.
const XLFD_PIXEL: usize = 6;
const XLFD_POINT: usize = 7;
const XLFD_RESX: usize = 8;
const XLFD_RESY: usize = 9;
const XLFD_SPACING: usize = 10;
const XLFD_AVGWIDTH: usize = 11;

/// `font_parse_xlfd_1`: a fully specified XLFD (14 fields), else one with
/// wildcards standing for the fields it omits.
fn parse_xlfd_1(cx: &mut Leaf<'_>, name: &[u8], font: Value, surplus: usize) -> Result<bool, Fault> {
    if name.is_empty() { return Ok(false); }
    let (f, i) = font_xlfd::boundaries(name, surplus);
    if i != 14 { return parse_partial_xlfd(cx, name, &f[..=i], font); }
    let field = |n: usize| &name[f[n]..f[n + 1].saturating_sub(1).max(f[n])];
    let foundry = intern_prop(cx, field(0), true);
    cx.record_set(font, FOUNDRY, foundry)?;
    let family = intern_prop(cx, field(1), true);
    cx.record_set(font, FAMILY, family)?;
    for (n, slot_index) in [(2, WEIGHT), (3, SLANT), (4, WIDTH)] {
        let text = field(n);
        if text == b"*" { continue; }
        let Some(encoded) = style_value(cx, slot_index, &String::from_utf8_lossy(text), false) else { return Ok(false) };
        cx.record_set(font, slot_index, Value::expect_fixnum(encoded))?;
    }
    let adstyle = intern_prop(cx, field(5), true);
    cx.record_set(font, ADSTYLE, adstyle)?;
    let registry = &name[f[font_xlfd::REGISTRY]..];
    let registry = if registry == b"*-*" { Value::NIL } else { intern_prop(cx, registry, true) };
    cx.record_set(font, REGISTRY, registry)?;
    xlfd_metrics(cx, font, [field(XLFD_PIXEL), field(XLFD_POINT), field(XLFD_RESY), field(XLFD_SPACING), field(XLFD_AVGWIDTH)])
}

fn xlfd_metrics(cx: &mut Leaf<'_>, font: Value, fields: [&[u8]; 5]) -> Result<bool, Fault> {
    let [pixel, point, dpi, space, avg] = fields;
    let pixel = intern_prop(cx, pixel, false);
    if pixel.integer_value().is_some() {
        cx.record_set(font, SIZE, pixel)?;
    } else if point.first().is_some_and(u8::is_ascii_digit) {
        let digits = point.iter().take_while(|b| b.is_ascii_digit()).count();
        let points = std::str::from_utf8(&point[..digits]).ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let size = cx.float(points / 10.0);
        cx.record_set(font, SIZE, size)?;
    }
    let dpi = intern_prop(cx, dpi, false);
    if dpi != Value::NIL && dpi.integer_value().is_none() { return Ok(false); }
    cx.record_set(font, DPI, dpi)?;
    let space = intern_prop(cx, space, false);
    if !set_spacing(cx, font, space)? { return Ok(false); }
    let avg = intern_prop(cx, avg.strip_prefix(b"~").unwrap_or(avg), false);
    if avg != Value::NIL && avg.integer_value().is_none() { return Ok(false); }
    cx.record_set(font, AVGWIDTH, avg)?;
    Ok(true)
}

fn set_spacing(cx: &mut Leaf<'_>, font: Value, value: Value) -> Result<bool, Fault> {
    if value == Value::NIL { return Ok(true); }
    let Some(space) = spacing(cx, value) else { return Ok(false) };
    cx.record_set(font, SPACING, space)?;
    Ok(true)
}

fn partial_fields(cx: &mut Leaf<'_>, name: &[u8], f: &[usize]) -> Option<[Value; 14]> {
    let count = f.len() - 1;
    let (mut props, mut wild) = ([Value::NIL; 14], false);
    for j in 0..count {
        let start = f[j];
        if name.get(start) == Some(&b'*') {
            if name.get(start + 1).is_some_and(|&b| b != b'-') { return None; }
            wild = true;
        } else if j + 1 < count {
            props[j] = intern_prop(cx, &name[start..f[j + 1].saturating_sub(1).max(start)], false);
        } else {
            props[j] = intern_prop(cx, &name[start..f[count]], false);
        }
    }
    if !wild { return None; }
    expand_wildcards(cx, &props[..count])
}

/// `font_parse_xlfd_1`'s wildcarded branch: the fields F marks, placed by
/// `expand_wildcards`.
fn parse_partial_xlfd(cx: &mut Leaf<'_>, name: &[u8], f: &[usize], font: Value) -> Result<bool, Fault> {
    let Some(props) = partial_fields(cx, name, f) else { return Ok(false) };
    cx.record_set(font, FOUNDRY, props[0])?;
    cx.record_set(font, FAMILY, props[1])?;
    for (n, slot_index) in [(2, WEIGHT), (3, SLANT), (4, WIDTH)] {
        let value = props[n];
        if value == Value::NIL { continue; }
        let encoded = if let Some(numeric) = value.integer_value() {
            style_by_number(slot_index, numeric)
        } else {
            let name = cx.symbol_name(value)?;
            style_value(cx, slot_index, &name, true)
        };
        let Some(encoded) = encoded else { return Ok(false) };
        cx.record_set(font, slot_index, Value::expect_fixnum(encoded))?;
    }
    cx.record_set(font, ADSTYLE, props[5])?;
    let (registry, encoding) = (props[font_xlfd::REGISTRY], props[font_xlfd::ENCODING]);
    if registry != Value::NIL || encoding != Value::NIL {
        let text = |v| if v == Value::NIL { "*".to_owned() } else { name_of(cx, v).unwrap_or_default() };
        let symbol = cx.intern(&format!("{}-{}", text(registry), text(encoding)));
        cx.record_set(font, REGISTRY, symbol)?;
    }
    if props[XLFD_PIXEL].integer_value().is_some() {
        cx.record_set(font, SIZE, props[XLFD_PIXEL])?;
    } else if let Some(point) = props[XLFD_POINT].integer_value() {
        let size = cx.float(px::signed64(point) / 10.0);
        cx.record_set(font, SIZE, size)?;
    }
    if props[XLFD_RESX].integer_value().is_some() { cx.record_set(font, DPI, props[XLFD_RESY])?; }
    if !set_spacing(cx, font, props[XLFD_SPACING])? { return Ok(false); }
    if props[XLFD_AVGWIDTH].integer_value().is_some() { cx.record_set(font, AVGWIDTH, props[XLFD_AVGWIDTH])?; }
    Ok(true)
}

/// `font_parse_xlfd`: again with the family taking surplus dashes.
pub(super) fn parse_xlfd(cx: &mut Leaf<'_>, name: &[u8], font: Value) -> Result<bool, Fault> {
    if parse_xlfd_1(cx, name, font, 0)? { return Ok(true); }
    let segments = memchr::memchr_iter(b'-', name).count();
    Ok(segments > 14 && parse_xlfd_1(cx, name, font, segments - 14)?)
}

const FC_WEIGHTS: [&str; 14] = ["thin", "ultra-light", "light", "semi-light", "book", "medium", "normal", "semibold",
    "demibold", "bold", "ultra-bold", "black", "heavy", "ultra-heavy"];

/// An unescaped colon introduces Fontconfig properties. A dash starts the
/// point size only when the text through the next colon is a decimal.
fn fc_delimiter(name: &[u8]) -> Option<usize> {
    let mut at = 0;
    while at < name.len() {
        match name[at] {
            b'\\' => { at += 2; continue; }
            b':' => return Some(at),
            b'-' => {
                let mut non_digits = name[at + 1..].iter().copied()
                    .take_while(|&b| b != b':').filter(|b| !b.is_ascii_digit());
                if matches!(non_digits.next(), None | Some(b'.')) && non_digits.next().is_none() {
                    return Some(at);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

fn fc_keyword(cx: &mut Leaf<'_>, font: Value, text: &str) -> Result<(), Fault> {
    if FC_WEIGHTS.contains(&text) { return set_style(cx, font, WEIGHT, text); }
    if ["roman", "italic", "oblique"].contains(&text) { return set_style(cx, font, SLANT, text); }
    let spacing = match text { "charcell" => 110, "mono" => 100, "proportional" => 0, _ => return Ok(()) };
    cx.record_set(font, SPACING, Value::expect_fixnum(spacing))
}

/// A keyword or a property (including its initial colon).
fn fc_property(cx: &mut Leaf<'_>, font: Value, field: &[u8]) -> Result<(), Fault> {
    let Some(eq) = memchr::memchr(b'=', field) else {
        return fc_keyword(cx, font, &String::from_utf8_lossy(&field[1..]));
    };
    let prop = if &field[..eq] == b":pixelsize" { Some(SIZE) } else {
        let key = intern_prop(cx, &field[..eq], true);
        property_slot(cx, key)
    };
    let value = intern_prop(cx, &field[eq + 1..], false);
    if let Some(idx) = prop.filter(|&idx| (FOUNDRY..=AVGWIDTH).contains(&idx)) {
        let value = validate(cx, idx, value)?;
        cx.record_set(font, idx, value)?;
    }
    Ok(())
}

/// `font_parse_fcname`: Fontconfig `FAMILY[-SIZE][:PROP[=VAL]]...` or GTK
/// `FAMILY [STYLE...] [SIZE]`.
fn parse_fcname(cx: &mut Leaf<'_>, name: &[u8], font: Value) -> Result<bool, Fault> {
    if name.is_empty() { return Ok(false); }
    let Some(end) = fc_delimiter(name) else {
        parse_gtk_name(cx, name, font)?;
        return Ok(true);
    };
    if end > 0 {
        let family = intern_prop(cx, &name[..end], true);
        cx.record_set(font, FAMILY, family)?;
    }
    let mut props = &name[end..];
    if let Some(size) = props.strip_prefix(b"-") {
        let (points, used) = strtod(size);
        let value = cx.float(points);
        cx.record_set(font, SIZE, value)?;
        props = &size[used..];
    }
    while !props.is_empty() {
        let end = memchr::memchr(b':', &props[1..]).map_or(props.len(), |i| i + 1);
        fc_property(cx, font, &props[..end])?;
        props = &props[end..];
    }
    Ok(true)
}

/// GTK: a trailing size, then style words, scanning backwards.
fn parse_gtk_name(cx: &mut Leaf<'_>, mut name: &[u8], font: Value) -> Result<(), Fault> {
    let digits = name.iter().rposition(|b| !b.is_ascii_digit()).map_or(0, |i| i + 1);
    let mut size = None;
    if digits < name.len() && (digits == 0 || name[digits - 1] == b' ') {
        size = Some(strtod(&name[digits..]).0);
        name = &name[..digits.saturating_sub(1)];
    }
    let (name, styles) = gtk_styles(name);
    if !name.is_empty() {
        let family = intern_prop(cx, name, true);
        cx.record_set(font, FAMILY, family)?;
    }
    if let Some(points) = size { let value = cx.float(points); cx.record_set(font, SIZE, value)?; }
    for (index, value) in [WEIGHT, SLANT, WIDTH].into_iter().zip(styles) {
        if let Some(value) = value { set_style(cx, font, index, value)?; }
    }
    Ok(())
}

/// The rightmost word for each style wins. An escaped space belongs to its word.
fn gtk_styles(mut name: &[u8]) -> (&[u8], [Option<&'static str>; 3]) {
    let mut styles = [None; 3];
    while !name.is_empty() {
        let mut start = name.len();
        while start > 0 {
            if start >= 2 && name[start - 2] == b'\\' { start -= 2; }
            else if name[start - 1] == b' ' { break; }
            else { start -= 1; }
        }
        let (index, style) = match &name[start..] {
            b"Ultra-Light" => (WEIGHT, "ultra-light"),
            b"Light" => (WEIGHT, "light"),
            b"Book" => (WEIGHT, "book"),
            b"Medium" => (WEIGHT, "medium"),
            b"Semi-Bold" => (WEIGHT, "semi-bold"),
            b"Bold" => (WEIGHT, "bold"),
            b"Italic" => (SLANT, "italic"),
            b"Oblique" => (SLANT, "oblique"),
            b"Semi-Condensed" => (WIDTH, "semi-condensed"),
            b"Condensed" => (WIDTH, "condensed"),
            _ => break,
        };
        styles[index - WEIGHT].get_or_insert(style);
        name = &name[..start.saturating_sub(1)];
    }
    (name, styles)
}

/// `font_parse_name`.
pub(super) fn parse_name(cx: &mut Leaf<'_>, name: &[u8], font: Value) -> Result<bool, Fault> {
    if name.first() == Some(&b'-') || name.contains(&b'*') || name.contains(&b'?') { parse_xlfd(cx, name, font) }
    else { parse_fcname(cx, name, font) }
}

/// `font_unparse_xlfd`, `PIXEL_SIZE` standing for a size of 0.
pub(super) fn unparse_xlfd(cx: &mut Leaf<'_>, font: Value, pixel_size: i64) -> String {
    let [weight, slant, width] = [WEIGHT, SLANT, WIDTH].map(|index| {
        let value = slot(cx, font, index);
        style_name(cx, index, value).map_or("*".to_owned(), |name| name.chars().filter(|c| !matches!(c, '-' | '?' | ',' | '"')).collect())
    });
    let field = |index: usize, registry: bool| match name_of(cx, slot(cx, font, index)) {
        None => if registry { "*-*".to_owned() } else { "*".to_owned() },
        Some(name) if registry && !name.contains('-') => format!("{name}{}-*", if name.ends_with('*') { "" } else { "*" }),
        Some(name) => name,
    };
    let size = slot(cx, font, SIZE);
    let pixel = if let Some(n) = size.integer_value() {
        let v = if n > 0 { n } else { pixel_size };
        if v > 0 { format!("{v}-*") } else { "*-*".to_owned() }
    } else if let Ok(points) = cx.float_value(size) { format!("*-{:.0}", points * 10.0) } else { "*-*".to_owned() };
    let dpi = slot(cx, font, DPI).integer_value().map_or("*-*".to_owned(), |v| format!("{v}-{v}"));
    let spacing = slot(cx, font, SPACING).integer_value().map_or("*", |n| match n { ..=0 => "p", 1..=90 => "d", 91..=100 => "m", _ => "c" });
    let avg = slot(cx, font, AVGWIDTH).integer_value().map_or("*".to_owned(), |n| n.to_string());
    format!("-{}-{}-{}-{}-{}-{}-{}-{}-{}-{}-{}", field(FOUNDRY, false), field(FAMILY, false), weight, slant,
        width, field(ADSTYLE, false), pixel, dpi, spacing, avg, field(REGISTRY, true))
}
/// `font_unparse_fcname`.
pub(super) fn unparse_fcname(cx: &mut Leaf<'_>, font: Value, pixel_size: i64) -> String {
    let mut name = name_of(cx, slot(cx, font, FAMILY)).unwrap_or_default();
    let size = slot(cx, font, SIZE);
    if let Some(n) = size.integer_value() {
        let pixels = if n != 0 { n } else { pixel_size };
        if pixels > 0 { let _ = write!(name, ":pixelsize={pixels}"); }
    } else if let Ok(points) = cx.float_value(size) {
        let points = px::truncate64(points);
        if points > 0 {
            if !name.is_empty() { name.push('-'); }
            let _ = write!(name, "{points}");
        }
    }
    if let Some(foundry) = name_of(cx, slot(cx, font, FOUNDRY)) { let _ = write!(name, ":foundry={foundry}"); }
    for (index, key) in [(WEIGHT, "weight"), (SLANT, "slant"), (WIDTH, "width")] {
        let value = slot(cx, font, index);
        if let Some(style) = style_name(cx, index, value) { let _ = write!(name, ":{key}={style}"); }
    }
    if let Some(dpi) = slot(cx, font, DPI).integer_value() { let _ = write!(name, ":dpi={dpi}"); }
    if let Some(spacing) = slot(cx, font, SPACING).integer_value() { let _ = write!(name, ":spacing={spacing}"); }
    if let Some(avg) = slot(cx, font, AVGWIDTH).integer_value() {
        name.push_str(if avg == 0 { ":scalable=true" } else { ":scalable=false" });
    }
    name
}
