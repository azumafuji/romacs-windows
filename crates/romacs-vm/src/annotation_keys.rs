//! Walks over the places a char property may change: the runs of the
//! text properties that decide it and the overlays' ends, each step one
//! store query, so a walk costs the boundaries it passes.
use crate::{
    coordinates::{ByteOffset, CharOffset},
    data::Object,
    Result, Value, Vm,
};

/// Position N's offset from the buffer start.
fn offset(n: i64) -> Result<CharOffset> {
    CharOffset::from_position(n).ok_or_else(|| "position out of range".into())
}

impl Vm {
    /// The first position after POS, at most END, of BUFFER where a text
    /// property named in KEYS or an overlay may change: where a char
    /// property KEYS decide may change, so a walk by it pays for those runs,
    /// not every property's. A unibyte buffer's properties are not kept by
    /// key: there, where any may.
    pub(crate) fn next_keys_change(&self, buffer: Value, (pos, end): (i64, i64), keys: &[crate::properties::Key]) -> Result<i64> {
        let text = self.shown_text(buffer)?;
        let (at, limit) = (text.byte_of_char(offset(pos)?)?, text.byte_of_char(offset(end)?)?);
        let next = match self.object_if(buffer) {
            Some(Object::Buffer(b)) => keys.iter()
                .fold(limit, |next, key| next.min(ByteOffset(b.store().props().single_prop_change(romacs_store::Dir::Forward, at.0, next.0, crate::store_val::store_key(*key)).0)))
                .min(self.next_overlay_change_byte(buffer, at)?),
            _ => self.next_property_boundary(buffer, at, limit)?,
        };
        Ok(text.char_of_byte(next.min(limit))?.position().max(pos + 1).min(end))
    }

    /// `next_keys_change` backward: the last position before POS, at
    /// least FLOOR, of BUFFER where a text property named in KEYS (in a
    /// unibyte buffer, any) or an overlay may change. A unibyte buffer's
    /// overlays are read from its mirror, which the caller keeps current.
    pub(crate) fn previous_keys_change(&self, buffer: Value, (pos, floor): (i64, i64), keys: &[crate::properties::Key]) -> Result<i64> {
        let text = match self.object_if(buffer) {
            Some(Object::Buffer(b)) => {
                let (at, low) = (b.byte_of_char(offset(pos)?)?, b.byte_of_char(offset(floor)?)?);
                let props = b.store().props();
                let text = keys.iter().fold(low, |p, key| {
                    p.max(ByteOffset(props.single_prop_change(romacs_store::Dir::Backward, at.0, p.0, crate::store_val::store_key(*key)).0))
                });
                b.char_of_byte(text)?.position()
            }
            Some(Object::ByteBuffer(b)) => {
                let (at, low) = (offset(pos)?.0, offset(floor)?.0);
                CharOffset(b.store().props().previous_change(at, low)).position()
            }
            _ => return Err("buffer required".into()),
        };
        let overlay = match self.overlay_store(buffer) {
            Some(o) => {
                let (at, low) = (o.byte_of_char(offset(pos)?)?, o.byte_of_char(offset(floor)?)?);
                o.char_of_byte(ByteOffset(o.store().overlays().previous_change(o.overlay_owner, at.0, low.0)))?.position()
            }
            None => floor,
        };
        Ok(text.max(overlay).min(pos - 1).max(floor))
    }
}
