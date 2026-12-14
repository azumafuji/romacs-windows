//! Byte runs in the property's own text. Lisp indexes strings from zero,
//! buffers from one. The display mirror never owns unibyte properties.
use super::AnnotatedBuffer;
use crate::{
    Result, Value, coordinates::{ByteOffset, CharOffset, text_count},
    data::{LispString, Object}, properties::{Interval, Key, Plist, PropList},
    store_val::{StorePool, StoreVal, key_from_store, store_key},
    text::StoreBuf, text_access::TextRef,
};
use romacs_store::{Dir::{self, Backward, Forward}, PropSet, Runs};
use std::ops::Range;

pub(crate) type PropertyRuns = Runs<PropSet<StoreVal>>;

/// Without a reliable list of deciding keys, step over every text change.
pub(crate) fn key_boundary(
    runs: &PropertyRuns, dir: Dir, at: ByteOffset, limit: ByteOffset, keys: Option<&[Key]>,
) -> ByteOffset {
    ByteOffset(match keys {
        Some(keys) => keys.iter().fold(limit.0, |edge, &key| {
            runs.single_prop_change(dir, at.0, edge, store_key(key)).0
        }),
        None => match dir {
            Forward => runs.next_change(at.0, limit.0),
            Backward => runs.previous_change(at.0, limit.0),
        },
    })
}

#[derive(Clone, Copy)]
pub(crate) enum PropertyText<'a> {
    Buffer(TextRef<'a>),
    String(&'a LispString),
    Bytes(usize),
}

impl<'a> TextRef<'a> {
    pub(crate) fn prop_store(self) -> &'a StoreBuf {
        match self {
            Self::Multibyte(b) => b.store(),
            Self::Unibyte(b) => b.store(),
        }
    }

    pub(crate) fn overlay_text(self) -> Option<&'a AnnotatedBuffer> {
        match self {
            Self::Multibyte(b) => Some(b),
            Self::Unibyte(b) => b.shown(),
        }
    }
}

impl<'a> PropertyText<'a> {
    pub(crate) fn of(object: &'a Object) -> Option<Self> {
        match object {
            Object::String(s) | Object::RawString(s) => Some(Self::String(s)),
            Object::Bytes(bytes) => Some(Self::Bytes(bytes.len())),
            _ => TextRef::of(object).ok().map(Self::Buffer),
        }
    }

    pub(crate) fn runs(self) -> Option<&'a PropertyRuns> {
        match self {
            Self::String(s) => Some(s.properties.runs()),
            Self::Buffer(b) => Some(b.prop_store().props()),
            Self::Bytes(_) => None,
        }
    }

    pub(crate) fn accessible(self) -> Range<ByteOffset> {
        match self {
            Self::Buffer(b) => b.accessible(),
            Self::String(s) => ByteOffset(0)..ByteOffset(s.bytes().len()),
            Self::Bytes(n) => ByteOffset(0)..ByteOffset(n),
        }
    }

    pub(crate) fn bounds(self) -> Result<(i64, i64)> {
        match self {
            Self::Buffer(b) => b.bounds(),
            Self::String(s) => Ok((0, text_count(s.len()))),
            Self::Bytes(n) => Ok((0, text_count(n))),
        }
    }

    pub(crate) fn byte(self, position: i64) -> Result<ByteOffset> {
        match self {
            Self::Buffer(b) => b.byte_of_position(position),
            Self::String(s) => usize::try_from(position).ok().and_then(|i| s.byte_offset(CharOffset(i)))
                .map(ByteOffset).ok_or_else(|| "index out of range".into()),
            Self::Bytes(len) => usize::try_from(position).ok().filter(|&i| i <= len)
                .map(ByteOffset).ok_or_else(|| "index out of range".into()),
        }
    }

    pub(crate) fn position(self, byte: ByteOffset) -> Result<i64> {
        match self {
            Self::Buffer(b) => b.position(byte),
            Self::String(s) => s.char_of_byte(byte.0).map(text_count)
                .ok_or_else(|| "property boundary is not a character boundary".into()),
            Self::Bytes(_) => Ok(text_count(byte.0)),
        }
    }

    /// The visible character's own properties, including the empty end position.
    pub(crate) fn place(self, pool: &'a StorePool, position: i64) -> Result<Place<'a>> {
        let byte = self.byte(position).map_err(|_| "index out of range")?;
        self.place_at_byte(pool, byte)
    }

    pub(crate) fn place_at_byte(self, pool: &'a StorePool, byte: ByteOffset) -> Result<Place<'a>> {
        let range = self.accessible();
        if byte < range.start || byte > range.end {
            return Err("index out of range".into());
        }
        Ok(Place::at(self.runs(), pool, byte))
    }

    /// Adjacent runs with equal plists form a single interval. Undo and
    /// yank both operate on these boundaries, even across a plist reorder.
    pub(crate) fn spans(self, bytes: Range<ByteOffset>) -> impl Iterator<Item = Range<ByteOffset>> + 'a {
        let runs = self.runs();
        let mut at = bytes.start;
        std::iter::from_fn(move || {
            if at >= bytes.end { return None; }
            let start = at;
            at = runs.map_or(bytes.end, |r| ByteOffset(r.next_change(at.0, bytes.end.0)));
            Some(start..at)
        })
    }

    /// `Fobject_intervals` includes the hidden text and uses zero-based offsets.
    pub(super) fn intervals(self, pool: &StorePool) -> Result<Option<Vec<Interval>>> {
        let (had, len, base) = match self {
            Self::Bytes(_) => return Ok(None),
            Self::String(s) => (s.properties.has_intervals(), s.bytes().len(), 0),
            Self::Buffer(b) => {
                let had = match b {
                    TextRef::Multibyte(t) => t.had_intervals,
                    TextRef::Unibyte(t) => t.had_intervals,
                };
                (had, b.len_bytes(), 1)
            }
        };
        let Some(runs) = self.runs() else { return Ok(None) };
        if len == 0 || (!had && runs.props_is_empty()) { return Ok(None); }
        let offset = |b| usize::try_from(self.position(ByteOffset(b))? - base).map_err(|_| "invalid property offset".to_owned());
        if runs.is_empty() {
            return Ok(Some(vec![(0, offset(len)?, Vec::new())]));
        }
        runs.iter(0..len).map(|(r, set)| {
            Ok((offset(r.start)?, offset(r.end)?, Place::store(Some(set), pool).pairs()))
        }).collect::<Result<Vec<_>>>().map(Some)
    }
}

/// One character's own properties. Keep the store set borrowed until
/// a caller actually needs its pairs in Lisp plist order.
pub(crate) struct Place<'a>(Option<(&'a PropSet<StoreVal>, &'a StorePool)>);

impl<'a> Place<'a> {
    pub(crate) fn store(set: Option<&'a PropSet<StoreVal>>, pool: &'a StorePool) -> Self {
        Self(set.map(|s| (s, pool)))
    }

    pub(crate) fn at(runs: Option<&'a PropertyRuns>, pool: &'a StorePool, byte: ByteOffset) -> Self {
        Self::store(runs.and_then(|r| r.at(byte.0)).map(|(set, _)| set), pool)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (Key, Value)> {
        self.0.into_iter().flat_map(|(set, pool)| {
            set.props().iter().map(move |p| (key_from_store(p.key), pool.resolve(&p.value)))
        })
    }

    pub(crate) fn pairs(&self) -> PropList {
        self.iter().collect()
    }
}

impl Plist for Place<'_> {
    fn property(&self, key: Key) -> Option<Value> {
        let (set, pool) = self.0?;
        set.get(store_key(key)).map(|p| pool.resolve(&p.value))
    }
}
