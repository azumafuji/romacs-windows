//! Face attributes: the immutable record a face is made of.

use std::sync::Arc;

use crate::datum::{BoundedDatum, Datum, float_to_lisp};

/// The sixteen attributes GNU's `face-attribute-name-alist` reports, in its
/// order. `:inherit` is not an attribute here: it is the face graph's edge
/// set, held by [`crate::FaceDef`], and it is resolved away before any
/// record reaches a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Attribute {
    Family,
    Foundry,
    Width,
    Height,
    Weight,
    Slant,
    Underline,
    Overline,
    Extend,
    StrikeThrough,
    Box,
    InverseVideo,
    Foreground,
    DistantForeground,
    Background,
    Stipple,
}

pub const ATTRIBUTE_COUNT: usize = 16;

impl Attribute {
    pub const ALL: [Attribute; ATTRIBUTE_COUNT] = [
        Attribute::Family,
        Attribute::Foundry,
        Attribute::Width,
        Attribute::Height,
        Attribute::Weight,
        Attribute::Slant,
        Attribute::Underline,
        Attribute::Overline,
        Attribute::Extend,
        Attribute::StrikeThrough,
        Attribute::Box,
        Attribute::InverseVideo,
        Attribute::Foreground,
        Attribute::DistantForeground,
        Attribute::Background,
        Attribute::Stipple,
    ];

    #[must_use]
    pub fn keyword(self) -> &'static str {
        match self {
            Attribute::Family => ":family",
            Attribute::Foundry => ":foundry",
            Attribute::Width => ":width",
            Attribute::Height => ":height",
            Attribute::Weight => ":weight",
            Attribute::Slant => ":slant",
            Attribute::Underline => ":underline",
            Attribute::Overline => ":overline",
            Attribute::Extend => ":extend",
            Attribute::StrikeThrough => ":strike-through",
            Attribute::Box => ":box",
            Attribute::InverseVideo => ":inverse-video",
            Attribute::Foreground => ":foreground",
            Attribute::DistantForeground => ":distant-foreground",
            Attribute::Background => ":background",
            Attribute::Stipple => ":stipple",
        }
    }

    #[must_use]
    pub fn from_keyword(kw: &str) -> Option<Attribute> {
        Attribute::ALL.into_iter().find(|a| a.keyword() == kw)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// A face height: absolute decipoints, or a scale of whatever it merges onto.
///
/// GNU also accepts a function of the underlying height. A function is code,
/// not data, so it cannot live in an immutable face; see ledger/divergences.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub enum Height {
    Absolute(i64),
    Relative(f64),
}

impl Height {
    /// As in GNU's `merge_face_heights`, an absolute height wins and two
    /// scales multiply. Scaling absolute decipoints truncates toward zero at
    /// each merge. Out-of-range products saturate and NaN converts to zero.
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "GNU scales in double precision and truncates to decipoints at each merge"
    )]
    pub fn merge(self, under: Option<Height>) -> Height {
        match (self, under) {
            (Height::Absolute(_), _) | (Height::Relative(_), None) => self,
            (Height::Relative(s), Some(Height::Absolute(h))) => {
                Height::Absolute((s * h as f64) as i64)
            }
            (Height::Relative(s), Some(Height::Relative(t))) => Height::Relative(s * t),
        }
    }
}

/// A specified attribute value. [`validate`] checks which variants each
/// attribute accepts when reading a face spec.
#[derive(Clone, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub enum Value {
    /// A family, foundry or colour name.
    Str(Arc<str>),
    /// A weight, slant or width name from GNU's font.c tables, as given.
    Symbol(Arc<str>),
    Height(Height),
    /// `t` or `nil` for the boolean-ish attributes.
    Bool(bool),
    /// A box line width.
    Int(i64),
    /// A structured underline or box plist, or a stipple bitmap spec.
    Structured(BoundedDatum),
}

impl Value {
    pub fn to_datum(&self) -> Datum {
        match self {
            Value::Str(s) => Datum::Str(s.clone()),
            // Never `nil' or `t': no font table lists either.
            Value::Symbol(s) => Datum::Symbol(s.clone()),
            Value::Height(Height::Absolute(i)) | Value::Int(i) => Datum::Int(*i),
            Value::Height(Height::Relative(f)) => Datum::Float(*f),
            Value::Bool(true) => Datum::T,
            Value::Bool(false) => Datum::Nil,
            Value::Structured(d) => (**d).clone(),
        }
    }

    #[must_use]
    pub fn to_lisp(&self) -> String {
        match self {
            Value::Height(Height::Relative(f)) => float_to_lisp(*f),
            other => other.to_datum().to_lisp(),
        }
    }
}

/// One attribute slot of a face record.
#[must_use]
#[derive(Clone, Debug, PartialEq, Default, romacs_snapshot::Snapshot)]
pub enum Slot {
    #[default]
    Unspecified,
    /// GNU's `reset`: take the default face's value.
    Reset,
    Set(Value),
}

impl Slot {
    /// GNU `merge-face-attribute`: an unspecified or relative value is
    /// completed by the value beneath it.
    pub fn merge(&self, under: &Slot) -> Slot {
        match (self, under) {
            (Slot::Unspecified, u) => u.clone(),
            (Slot::Set(Value::Height(h)), Slot::Set(Value::Height(u))) => {
                Slot::Set(Value::Height(h.merge(Some(*u))))
            }
            (s, _) => s.clone(),
        }
    }

    #[must_use]
    pub fn to_lisp(&self) -> String {
        match self {
            Slot::Unspecified => "unspecified".into(),
            Slot::Reset => "reset".into(),
            Slot::Set(v) => v.to_lisp(),
        }
    }
}

/// An immutable attribute record. Build it with [`AttrsBuilder`] or merge
/// two existing records.
#[must_use]
#[derive(Clone, Debug, PartialEq, Default, romacs_snapshot::Snapshot)]
pub struct Attrs {
    slots: [Slot; ATTRIBUTE_COUNT],
}

impl Attrs {
    pub fn get(&self, attr: Attribute) -> &Slot {
        &self.slots[attr.index()]
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(|s| matches!(s, Slot::Unspecified))
    }

    /// `self` over `under`, slot by slot, with `merge-face-attribute` rules.
    pub fn merge(&self, under: &Attrs) -> Attrs {
        Attrs {
            slots: std::array::from_fn(|i| self.slots[i].merge(&under.slots[i])),
        }
    }

    pub(crate) fn set(&mut self, attr: Attribute, slot: Slot) {
        self.slots[attr.index()] = slot;
    }
}

/// The only way to put values into a record from outside a merge.
#[derive(Default)]
pub struct AttrsBuilder {
    attrs: Attrs,
}

impl AttrsBuilder {
    pub fn set(&mut self, attr: Attribute, slot: Slot) -> &mut Self {
        self.attrs.set(attr, slot);
        self
    }

    pub fn build(self) -> Attrs {
        self.attrs
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("invalid face attribute {keyword} {value} for face `{face}': {reason}")]
pub struct AttrError {
    pub face: String,
    pub keyword: &'static str,
    pub value: String,
    pub reason: &'static str,
}

/// Fontconfig weight for a GNU `:weight` name. Unknown names use `normal`.
#[must_use]
pub fn css_weight(name: &str) -> u16 {
    weight(name).unwrap_or(400)
}

/// OS/2 width class for a GNU `:width` name. Unknown names use `normal`.
#[must_use]
pub fn width_class(name: &str) -> u16 {
    width(name).unwrap_or(5)
}

// GNU font.c names. Validation needs to distinguish unknown from normal.
fn weight(name: &str) -> Option<u16> {
    Some(match name {
        "thin" => 100,
        "ultra-light" | "ultralight" | "extra-light" | "extralight" => 200,
        "light" => 300,
        "semi-light" | "semilight" | "demilight" => 350,
        "regular" | "normal" | "unspecified" | "book" => 400,
        "medium" => 500,
        "semi-bold" | "semibold" | "demibold" | "demi-bold" | "demi" => 600,
        "bold" => 700,
        "extra-bold" | "extrabold" | "ultra-bold" | "ultrabold" => 800,
        "black" | "heavy" | "ultra-heavy" | "ultraheavy" => 900,
        _ => return None,
    })
}

fn width(name: &str) -> Option<u16> {
    Some(match name {
        "ultra-condensed" | "ultracondensed" => 1,
        "extra-condensed" | "extracondensed" => 2,
        "condensed" | "compressed" | "narrow" => 3,
        "semi-condensed" | "semicondensed" | "demicondensed" => 4,
        "normal" | "medium" | "regular" | "unspecified" => 5,
        "semi-expanded" | "semiexpanded" | "demiexpanded" => 6,
        "expanded" => 7,
        "extra-expanded" | "extraexpanded" => 8,
        "ultra-expanded" | "ultraexpanded" | "wide" => 9,
        _ => return None,
    })
}

const SLANTS: &[&str] = &[
    "reverse-oblique",
    "ro",
    "reverse-italic",
    "ri",
    "normal",
    "r",
    "unspecified",
    "italic",
    "i",
    "ot",
    "oblique",
    "o",
];

/// Validate one attribute as GNU's `internal-set-lisp-face-attribute` does.
///
/// # Errors
/// Returns [`AttrError`] for an unsupported value. Absolute heights must be
/// positive. A scale must yield at least one decipoint from ten and is
/// invalid on the default face.
pub fn validate(face: &str, attr: Attribute, value: &BoundedDatum) -> Result<Slot, AttrError> {
    validate_raw(face, attr, value)
}

pub(crate) fn validate_raw(face: &str, attr: Attribute, value: &Datum) -> Result<Slot, AttrError> {
    use Attribute as A;
    match value.as_symbol() {
        Some("unspecified") => return Ok(Slot::Unspecified),
        Some("reset") => return Ok(Slot::Reset),
        _ => {}
    }
    let parsed = match attr {
        A::Family | A::Foundry => nonempty(value, "not a string"),
        A::Foreground | A::DistantForeground | A::Background => {
            // HANDLE_INVALID_NIL_VALUE: GNU warns and stores `unspecified'.
            if value.is_nil() {
                return Ok(Slot::Unspecified);
            }
            nonempty(value, "not a colour string")
        }
        A::Weight => font_name(value, |n| weight(n).is_some(), "unknown weight"),
        A::Slant => font_name(value, |n| SLANTS.contains(&n), "unknown slant"),
        A::Width => font_name(value, |n| width(n).is_some(), "unknown width"),
        A::Height => height(face, value).map(Value::Height),
        A::InverseVideo | A::Extend => match value {
            Datum::Nil => Ok(Value::Bool(false)),
            Datum::T => Ok(Value::Bool(true)),
            _ => Err("not t or nil"),
        },
        A::Underline | A::Overline | A::StrikeThrough | A::Box | A::Stipple => {
            decoration(attr, value)
        }
    };
    parsed.map(Slot::Set).map_err(|reason| AttrError {
        face: face.to_owned(),
        keyword: attr.keyword(),
        value: value.to_lisp(),
        reason,
    })
}

fn nonempty(value: &Datum, wrong_type: &'static str) -> Result<Value, &'static str> {
    match value {
        Datum::Str(s) if s.is_empty() => Err("empty string"),
        Datum::Str(s) => Ok(Value::Str(s.clone())),
        _ => Err(wrong_type),
    }
}

fn font_name(
    value: &Datum,
    known: impl FnOnce(&str) -> bool,
    unknown: &'static str,
) -> Result<Value, &'static str> {
    if let Datum::Symbol(name) = value
        && known(name)
    {
        return Ok(Value::Symbol(name.clone()));
    }
    Err(unknown)
}

fn height(face: &str, value: &Datum) -> Result<Height, &'static str> {
    let h = match value {
        Datum::Int(i) => Height::Absolute(*i),
        Datum::Float(f) => Height::Relative(*f),
        _ => return Err("not an integer or float (function heights are not data)"),
    };
    if face == "default" {
        if !matches!(h, Height::Absolute(i) if i > 0) {
            return Err("default face height not absolute and positive");
        }
    } else if !matches!(h.merge(Some(Height::Absolute(10))), Height::Absolute(i) if i > 0) {
        return Err("face height does not produce a positive integer");
    }
    Ok(h)
}

fn decoration(attr: Attribute, value: &Datum) -> Result<Value, &'static str> {
    use Attribute as A;
    match (attr, value) {
        (_, Datum::Nil) => Ok(Value::Bool(false)),
        // Stipple filenames, even empty ones, are stored as structured data.
        (A::Stipple, Datum::Str(_) | Datum::List(_))
        | (
            A::Underline | A::Box | A::Overline | A::StrikeThrough,
            Datum::List(_) | Datum::Dotted(..),
        )
        | (A::Overline | A::StrikeThrough, Datum::Int(_) | Datum::Float(_)) => Ok(
            Value::Structured(BoundedDatum::new(value).expect("bounded boundary child")),
        ),
        (A::Stipple, _) => Err("invalid stipple"),
        (A::Box, Datum::T) => Ok(Value::Int(1)),
        (A::Box, Datum::Int(0)) => Err("zero box width"),
        (A::Box, Datum::Int(i)) => Ok(Value::Int(*i)),
        (_, Datum::T) => Ok(Value::Bool(true)),
        (_, Datum::Str(_)) => nonempty(value, "not a string"),
        (A::Box, _) => Err("invalid box"),
        (A::Underline, _) => Err("invalid underline"),
        _ => Err("invalid line value"),
    }
}
