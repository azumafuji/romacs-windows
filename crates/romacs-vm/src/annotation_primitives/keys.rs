//! Directional property and overlay boundaries, in the buffer's own bytes.
use crate::{
    Result, annotations::{AnnotatedBuffer, key_boundary}, coordinates::{ByteOffset, CharOffset},
    properties::Key, text_access::TextRef,
};
use romacs_store::Dir::{self, Backward, Forward};

impl AnnotatedBuffer {
    pub(super) fn overlay_boundary(&self, dir: Dir, at: ByteOffset, limit: ByteOffset) -> ByteOffset {
        let overlays = self.store().overlays();
        ByteOffset(match dir {
            Forward => overlays.next_change(self.overlay_owner, at.0, limit.0),
            Backward => overlays.previous_change(self.overlay_owner, at.0, limit.0),
        })
    }
}

impl TextRef<'_> {
    /// The closest deciding text change or overlay endpoint. A unibyte
    /// buffer's overlays are in its mirror and its text runs in its own store.
    pub(super) fn char_boundary(
        self, dir: Dir, at: ByteOffset, limit: ByteOffset, keys: Option<&[Key]>,
    ) -> Result<ByteOffset> {
        let edge = key_boundary(self.prop_store().props(), dir, at, limit, keys);
        match self {
            Self::Multibyte(b) => Ok(b.overlay_boundary(dir, at, edge)),
            Self::Unibyte(b) => {
                let Some(shown) = b.shown() else { return Ok(edge) };
                let byte = |at: ByteOffset| shown.byte_of_char(CharOffset(at.0));
                let next = shown.overlay_boundary(dir, byte(at)?, byte(edge)?);
                Ok(ByteOffset(shown.char_of_byte(next)?.0))
            }
        }
    }

    /// The command loop supplies buffer positions and asks for at least one
    /// step. For unibyte buffers any property's boundary is a stop.
    pub(super) fn keys_change(self, dir: Dir, (pos, limit): (i64, i64), keys: &[Key]) -> Result<i64> {
        let (at, end) = (self.byte_of_position(pos)?, self.byte_of_position(limit)?);
        let edge = self.char_boundary(dir, at, end, self.multibyte().then_some(keys))?;
        let next = self.position(edge)?;
        Ok(match dir {
            Forward => next.max(pos + 1).min(limit),
            Backward => next.min(pos - 1).max(limit),
        })
    }
}
