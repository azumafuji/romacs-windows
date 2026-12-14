//! Plan a text property change over an already validated region.
//! Only strings support dropping the entire interval tree. Buffers retain
//! their character positions so hooks and undo can use them.
use crate::{
    coordinates::ByteOffset, lstring::StrView, prim::Fault, properties::Key, Value,
};
use std::ops::Range;

/// A text-property primitive's change: an Add or Set plist, one property
/// to Put (an Add that needs no plist), the names to Remove, or a Face
/// combined into each character's `face` (append or prepend,
/// `add-face-text-property`).
pub(crate) enum PropertyEdit { Add(Value), Put(Value, Value), Set(Value), Remove(Vec<Value>), Face { face: Value, append: bool } }

/// What a property primitive will install on OBJECT's characters
/// START..END (buffer positions; 0 for strings).
pub(crate) struct PropertyPlan {
    pub object: Value,
    pub start: i64,
    pub end: i64,
    pub range: Range<ByteOffset>,
    /// Where GNU's interval walk starts changing text (the interval its
    /// retry check watches).
    pub first: ByteOffset,
    pub(super) change: Change,
}

/// How a plan changes OBJECT's properties when installed.  It holds the
/// keys and values alone: what the text has is read when it is installed,
/// so a change costs the runs it touches.
pub(super) enum Change {
    /// Every interval dropped: a nil plist over a whole string.
    Reset,
    /// `add_properties`: each key takes its value.
    Add(Pairs),
    /// `set_properties`: these pairs and nothing else.
    Set(Pairs),
    /// `remove_properties`.
    Remove(Vec<Key>),
    /// `add_properties` with `TEXT_PROPERTY_APPEND` or `_PREPEND`.
    Face { face: Value, append: bool },
}

/// A plist's pairs.  The one pair of put-text-property is held in place.
pub(super) enum Pairs { One([(Key, Value); 1]), Many(Vec<(Key, Value)>) }
impl std::ops::Deref for Pairs {
    type Target = [(Key, Value)];
    fn deref(&self) -> &Self::Target {
        match self { Self::One(pair) => pair, Self::Many(pairs) => pairs }
    }
}

enum Target {
    Buffer { start: i64, end: i64 },
    String { whole: bool },
}

pub(super) struct Region {
    range: Range<ByteOffset>,
    target: Target,
    has_intervals: bool,
}

impl Region {
    pub(super) fn buffer(range: Range<ByteOffset>, (start, end): (i64, i64), has_intervals: bool) -> Self {
        Self { range, target: Target::Buffer { start, end }, has_intervals }
    }

    pub(super) fn string(string: StrView<'_>, start: usize, end: usize, has_intervals: bool) -> Self {
        let offset = |index| ByteOffset(if string.is_multibyte() {
            string.chars().take(index)
                .map(|code| crate::lstring::char_string(code, &mut [0; 5]))
                .sum()
        } else {
            index
        });
        let range = offset(start)..offset(end);
        let whole = range.start.0 == 0 && range.end.0 == string.bytes().len();
        Self { range, target: Target::String { whole }, has_intervals }
    }

    /// The first byte differing from CHANGE is where GNU starts changing
    /// intervals. When hooks already ran, FORCE keeps even a no-op plan.
    pub(super) fn plan(
        self,
        object: Value,
        edit: &PropertyEdit,
        plist: &[(Value, Value)],
        force: bool,
        first_unlike: impl Fn(Range<ByteOffset>, Key, Option<Value>) -> Option<ByteOffset>,
    ) -> Result<Option<PropertyPlan>, Fault> {
        let range = self.range;
        let clear = matches!(edit, PropertyEdit::Set(_)) && plist.is_empty();
        if clear && !self.has_intervals && !force { return Ok(None); }
        let (start, end, change) = match self.target {
            Target::Buffer { start, end } => (start, end, edit.change(plist)?),
            Target::String { whole: true } if clear => (0, 0, Change::Reset),
            Target::String { .. } => (0, 0, edit.change(plist)?),
        };
        let unlike = |key, value| first_unlike(range.clone(), key, value);
        let first = match &change {
            Change::Add(pairs) => pairs.iter().filter_map(|&(key, value)| unlike(key, Some(value))).min(),
            Change::Remove(keys) => keys.iter().filter_map(|&key| unlike(key, None)).min(),
            Change::Face { face, .. } => unlike(Key::FACE, Some(*face)),
            Change::Set(_) | Change::Reset => Some(range.start),
        };
        let Some(first) = first.or(force.then_some(range.start)) else { return Ok(None) };
        Ok(Some(PropertyPlan { object, start, end, range, first, change }))
    }
}

impl PropertyEdit {
    fn change(&self, plist: &[(Value, Value)]) -> Result<Change, Fault> {
        let pairs = || {
            plist.iter().map(|&(key, value)| Ok((text_property_key(key)?, value)))
                .collect::<Result<Vec<_>, Fault>>().map(Pairs::Many)
        };
        Ok(match self {
            Self::Add(_) => Change::Add(pairs()?),
            Self::Put(key, value) => Change::Add(Pairs::One([(text_property_key(*key)?, *value)])),
            Self::Set(_) => Change::Set(pairs()?),
            Self::Remove(names) => Change::Remove(names.iter().copied().map(text_property_key).collect::<Result<_, _>>()?),
            Self::Face { face, append } => Change::Face { face: *face, append: *append },
        })
    }
}

/// A property's key: its symbol.  GNU takes any object (VM2-FR5-3).
fn text_property_key(key: Value) -> Result<Key, Fault> {
    Key::of(key).ok_or_else(|| Fault::Error("text property keys other than symbols are not implemented".into()))
}
