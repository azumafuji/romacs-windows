//! Lisp font records, encoded styles and property validation.
use super::{Fault, Kind, Leaf, Out, Value};
use super::face::signal;

// font.h font_property_index, as record slots (the type is slot 0).
pub(super) const TYPE: usize = 1;
pub(super) const FOUNDRY: usize = 2;
pub(super) const FAMILY: usize = 3;
pub(super) const ADSTYLE: usize = 4;
pub(super) const REGISTRY: usize = 5;
pub(crate) const WEIGHT: usize = 6;
pub(crate) const SLANT: usize = 7;
pub(crate) const WIDTH: usize = 8;
pub(super) const SIZE: usize = 9;
pub(super) const DPI: usize = 10;
pub(super) const SPACING: usize = 11;
pub(super) const AVGWIDTH: usize = 12;
pub(super) const EXTRA: usize = 13;
pub(super) const NAME: usize = 15;
pub(super) const FULLNAME: usize = 16;
pub(super) const FILE: usize = 17;
// A font-object's metrics (GNU's struct font).
pub(super) const ASCENT: usize = 18;
pub(super) const DESCENT: usize = 19;
pub(super) const MAX_WIDTH: usize = 20;
pub(super) const SPACE_WIDTH: usize = 21;
pub(super) const AVERAGE_WIDTH: usize = 22;
pub(super) const CAPABILITY: usize = 23;

/// font.c `font_property_table`'s keys in index order: the first twelve are
/// slots, the rest live in the extra alist.
const PROPERTIES: [&str; 15] = [":type", ":foundry", ":family", ":adstyle", ":registry", ":weight", ":slant",
    ":width", ":size", ":dpi", ":spacing", ":avgwidth", ":lang", ":script", ":otf"];
// Beyond the record slots these property numbers address entries in EXTRA.
const LANG: usize = EXTRA;
const SCRIPT: usize = EXTRA + 1;

/// font.c `weight_table`, `slant_table` and `width_table`: numeric value and
/// names, the first the canonical one.
type StyleTable = &'static [(i64, &'static [&'static str])];
const WEIGHTS: StyleTable = &[(0, &["thin"]), (40, &["ultra-light", "ultralight", "extra-light", "extralight"]),
    (50, &["light"]), (55, &["semi-light", "semilight", "demilight"]), (80, &["regular", "normal", "unspecified", "book"]),
    (100, &["medium"]), (180, &["semi-bold", "semibold", "demibold", "demi-bold", "demi"]), (200, &["bold"]),
    (205, &["extra-bold", "extrabold", "ultra-bold", "ultrabold"]), (210, &["black", "heavy"]),
    (250, &["ultra-heavy", "ultraheavy"])];
const SLANTS: StyleTable = &[(0, &["reverse-oblique", "ro"]), (10, &["reverse-italic", "ri"]),
    (100, &["normal", "r", "unspecified"]), (200, &["italic", "i", "ot"]), (210, &["oblique", "o"])];
const WIDTHS: StyleTable = &[(50, &["ultra-condensed", "ultracondensed"]),
    (63, &["extra-condensed", "extracondensed"]), (75, &["condensed", "compressed", "narrow"]),
    (87, &["semi-condensed", "semicondensed", "demicondensed"]), (100, &["normal", "medium", "regular", "unspecified"]),
    (113, &["semi-expanded", "semiexpanded", "demiexpanded"]), (125, &["expanded"]),
    (150, &["extra-expanded", "extraexpanded"]), (200, &["ultra-expanded", "ultraexpanded", "wide"])];

fn table(slot: usize) -> StyleTable {
    match slot { WEIGHT => WEIGHTS, SLANT => SLANTS, _ => WIDTHS }
}

/// The low byte selects a style row and alias, four bits each.
fn style_indices(n: i64) -> (usize, usize) {
    let code = n.to_le_bytes()[0];
    (usize::from(code >> 4), usize::from(code & 15))
}
fn encode(numeric: i64, row: usize, name: usize) -> Option<i64> {
    Some((numeric << 8) | (i64::try_from(row).ok()? << 4) | i64::try_from(name).ok()?)
}

/// `font_style_to_value` with NOERROR: choose the nearest row, ties downward.
pub(super) fn style_by_number(slot: usize, numeric: i64) -> Option<i64> {
    let table = table(slot);
    let row = table.partition_point(|(n, _)| *n < numeric);
    let at = |i: usize| encode(table.get(i)?.0, i, 0);
    if row == 0 || table.get(row).is_some_and(|(n, _)| *n == numeric) { return at(row); }
    if row == table.len() || numeric - table[row - 1].0 <= table[row].0 - numeric {
        at(row - 1)
    } else {
        at(row)
    }
}
/// The style names `font_style_to_value` registered past TABLE's own rows,
/// one per row, numeric value 100, as GNU appends them to its table.
const EXTRAS: &str = "#:vm2-font-style-extras";
fn extras(cx: &mut Leaf<'_>, slot: usize) -> Vec<String> {
    let mut list = cx.hidden_value(&format!("{EXTRAS}-{slot}"));
    let mut names = Vec::new();
    while let Some((name, rest)) = cx.pair(list) { names.push(cx.symbol_name(name).unwrap_or_default()); list = rest; }
    names
}
/// `font_style_to_value` for a symbol: the table's rows, then the names
/// registered past them, exactly and then case-insensitively; with
/// NOERROR an unknown name is registered.
pub(crate) fn style_value(cx: &mut Leaf<'_>, slot: usize, name: &str, noerror: bool) -> Option<i64> {
    let table = table(slot);
    let built_in = |same: &dyn Fn(&str) -> bool| table.iter().enumerate()
        .find_map(|(row, (numeric, names))| encode(*numeric, row, names.iter().position(|n| same(n))?));
    if let Some(n) = built_in(&|n| n == name) { return Some(n); }
    let extra = extras(cx, slot);
    let dynamic = |same: &dyn Fn(&str) -> bool| encode(100, table.len() + extra.iter().position(|n| same(n))?, 0);
    let folded = |n: &str| n.eq_ignore_ascii_case(name);
    if let Some(n) = dynamic(&|n| n == name).or_else(|| built_in(&folded)).or_else(|| dynamic(&folded)) {
        return Some(n);
    }
    if !noerror { return None; }
    let row = table.len() + extra.len();
    let key = format!("{EXTRAS}-{slot}");
    let mut list = Value::NIL;
    for name in extra.iter().map(String::as_str).chain([name]).rev() {
        let symbol = cx.intern(name);
        list = cx.cons(symbol, list);
    }
    cx.set_hidden_value(&key, list);
    encode(100, row, 0)
}

pub(super) fn style_name(cx: &mut Leaf<'_>, slot: usize, value: Value) -> Option<String> {
    let n = value.integer_value()?;
    let (row, name) = style_indices(n);
    let table = table(slot);
    match table.get(row) {
        Some((_, names)) => names.get(name).map(|name| (*name).to_owned()),
        None => extras(cx, slot).into_iter().nth(row - table.len()).filter(|_| name == 0),
    }
}
/// `font_style_symbolic` for a face: the style's row's first name.
pub(super) fn style_face_name(cx: &mut Leaf<'_>, slot: usize, value: Value) -> Option<String> {
    let table = table(slot);
    let (row, _) = style_indices(value.integer_value()?);
    match table.get(row) {
        Some((_, names)) => names.first().map(ToString::to_string),
        None => style_name(cx, slot, value),
    }
}
pub(super) fn style_numeric(value: Value) -> Option<i64> { value.integer_value().map(|n| n >> 8) }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FontKind { Spec, Entity, Object }

impl FontKind {
    fn layout(self) -> (&'static str, usize) {
        match self {
            Self::Spec => ("font-spec", EXTRA + 1),
            Self::Entity => ("font-entity", NAME),
            Self::Object => ("font-object", CAPABILITY + 1),
        }
    }

    pub(super) fn slots(self, cx: &mut Leaf<'_>) -> Vec<Value> {
        let (tag, len) = self.layout();
        let mut slots = vec![Value::NIL; len];
        slots[0] = cx.intern(tag);
        slots
    }

    pub(super) fn from_tag(cx: &mut Leaf<'_>, tag: Value) -> Option<Self> {
        [Self::Spec, Self::Entity, Self::Object].into_iter().find(|kind| tag == cx.intern(kind.layout().0))
    }

    pub(super) fn of(cx: &mut Leaf<'_>, value: Value) -> Option<Self> {
        let slots = cx.record_slots(value)?;
        let (tag, count) = (*slots.first()?, slots.len());
        Self::from_tag(cx, tag).filter(|kind| count == kind.layout().1)
    }

    pub(super) fn require(self, cx: &mut Leaf<'_>, value: Value) -> Result<(), Fault> {
        if Self::of(cx, value) == Some(self) { Ok(()) } else { Err(Fault::Wrong(self.layout().0, value)) }
    }
}

pub(super) fn check_font(cx: &mut Leaf<'_>, value: Value) -> Result<FontKind, Fault> {
    FontKind::of(cx, value).ok_or_else(|| Fault::Wrong("font", value))
}

pub(super) fn new_spec(cx: &mut Leaf<'_>) -> Out {
    let slots = FontKind::Spec.slots(cx);
    cx.record(slots)
}

pub(super) fn slot(cx: &Leaf<'_>, font: Value, index: usize) -> Value {
    cx.record_slots(font).and_then(|slots| slots.get(index).copied()).unwrap_or(Value::NIL)
}

pub(super) fn name_of(cx: &Leaf<'_>, value: Value) -> Option<String> {
    if value == Value::NIL { return None; }
    if cx.kind(value) == Kind::Symbol { return cx.symbol_name(value).ok(); }
    cx.string_ref(value).map(|s| String::from_utf8_lossy(s.bytes()).into_owned())
}

/// font.c `get_font_prop_index`.
pub(super) fn property_slot(cx: &mut Leaf<'_>, key: Value) -> Option<usize> {
    PROPERTIES.iter().position(|name| key == cx.intern(name)).map(|i| i + 1)
}

/// Validate one property in the same slot numbering that font-get reads.
pub(super) fn validate(cx: &mut Leaf<'_>, index: usize, value: Value) -> Out {
    if value == Value::NIL { return Ok(value); }
    let regular = match index {
        TYPE..=REGISTRY | LANG | SCRIPT => {
            let value = if matches!(cx.kind(value), Kind::String | Kind::Bytes) {
                let name = name_of(cx, value).unwrap_or_default();
                cx.intern(&name)
            } else { value };
            if cx.kind(value) != Kind::Symbol { None }
            else if index == REGISTRY { let name = cx.symbol_name_ref(value)?.to_lowercase(); Some(cx.intern(&name)) }
            else { Some(value) }
        }
        WEIGHT..=WIDTH => validated_style(cx, index, value)?,
        SIZE | DPI | AVGWIDTH => {
            let ok = value.integer_value().is_some_and(|n| n >= 0)
                || (cx.kind(value) == Kind::Float && cx.float_value(value)? >= 0.0);
            ok.then_some(value)
        }
        SPACING => spacing(cx, value),
        _ => otf_valid(cx, value).then_some(value),
    };
    regular.ok_or_else(|| {
        let prop = cx.intern(PROPERTIES[index - 1]);
        let pair = cx.cons(prop, value);
        signal(cx, "invalid font property", pair)
    })
}

fn validated_style(cx: &mut Leaf<'_>, index: usize, value: Value) -> Result<Option<Value>, Fault> {
    if let Some(n) = value.integer_value() {
        let (row, name) = style_indices(n);
        let table = table(index);
        let valid = match table.get(row) {
            Some((numeric, names)) => name < names.len() && *numeric == n >> 8,
            None => name == 0 && n >> 8 == 100 && row < table.len() + extras(cx, index).len(),
        };
        return Ok(valid.then_some(value));
    }
    if cx.kind(value) != Kind::Symbol { return Ok(None); }
    let name = cx.symbol_name(value)?;
    Ok(style_value(cx, index, &name, false).map(Value::expect_fixnum))
}

pub(super) fn put(cx: &mut Leaf<'_>, font: Value, prop: Value, index: Option<usize>, value: Value) -> Result<(), Fault> {
    let value = if let Some(index) = index {
        let value = validate(cx, index, value)?;
        if index < EXTRA { return cx.record_set(font, index, value); }
        value
    } else { value };
    put_extra(cx, font, prop, value)
}

/// `font_prop_validate_spacing`.
pub(super) fn spacing(cx: &Leaf<'_>, value: Value) -> Option<Value> {
    if value == Value::NIL || value.integer_value().is_some_and(|n| (0..=110).contains(&n)) { return Some(value); }
    if cx.kind(value) != Kind::Symbol { return None; }
    let name = cx.symbol_name_ref(value).ok()?;
    let n = match name.as_bytes() { [b'c' | b'C'] => 110, [b'm' | b'M'] => 100, [b'p' | b'P'] => 0, [b'd' | b'D'] => 90, _ => return None };
    Some(Value::expect_fixnum(n))
}
fn otf_valid(cx: &Leaf<'_>, value: Value) -> bool {
    let Some((script, mut tail)) = cx.pair(value) else { return false };
    if cx.kind(script) != Kind::Symbol { return false; }
    if tail == Value::NIL { return true; }
    let Some((_, rest)) = cx.pair(tail) else { return false };
    tail = rest;
    for _ in 0..2 {
        if tail == Value::NIL { return true; }
        let Some((features, rest)) = cx.pair(tail) else { return false };
        let mut list = features;
        while let Some((feature, next)) = cx.pair(list) {
            if cx.kind(feature) != Kind::Symbol { return false; }
            list = next;
        }
        if list != Value::NIL { return false; }
        tail = rest;
    }
    true
}

/// `font_put_extra`: replace PROP's entry, else insert it keeping the alist
/// sorted by property name.
pub(super) fn put_extra(cx: &mut Leaf<'_>, font: Value, prop: Value, value: Value) -> Result<(), Fault> {
    let extra = slot(cx, font, EXTRA);
    let mut tail = extra;
    while let Some((entry, rest)) = cx.pair(tail) {
        if cx.pair(entry).is_some_and(|(key, _)| key == prop) { cx.setcdr(entry, value)?; return Ok(()); }
        tail = rest;
    }
    cx.symbol_name_ref(prop)?; // PROP must be a symbol.
    let mut entries = Vec::new();
    let mut tail = extra;
    while let Some((entry, rest)) = cx.pair(tail) { entries.push(entry); tail = rest; }
    // Ordered as string-lessp orders the names (font.c), not by their keys.
    let at = entries.iter().position(|&entry| {
        let key = cx.pair(entry).map_or(Value::NIL, |(key, _)| key);
        cx.string_order(prop, key).is_ok_and(std::cmp::Ordering::is_lt)
    }).unwrap_or(entries.len());
    let entry = cx.cons(prop, value);
    entries.insert(at, entry);
    let list = entries.into_iter().rev().fold(tail, |rest, entry| cx.cons(entry, rest));
    cx.record_set(font, EXTRA, list)
}
