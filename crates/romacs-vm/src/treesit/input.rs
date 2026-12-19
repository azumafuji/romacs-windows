//! Tree-sitter reads absolute store offsets through a window of 1-based byte positions.
use super::native;
use crate::coordinates::{ByteOffset, text_count};
use crate::text::Text;

/// A byte position in the allocated text, as treesit.c counts from one.
pub(crate) fn byte_position(byte: ByteOffset) -> i64 {
    text_count(byte.0).saturating_add(1)
}

/// TEXT's accessible byte positions, including a narrowing.
pub(crate) fn visible_bytes(text: &Text) -> (i64, i64) {
    let region = text.accessible();
    (byte_position(region.start), byte_position(region.end))
}

/// A one-based position as a zero-based index, clipped at the beginning.
pub(crate) fn zero_based(position: i64) -> usize {
    usize::try_from(position.saturating_sub(1).max(0)).unwrap_or(usize::MAX)
}

pub(super) fn offsets((start, end): (i64, i64)) -> (usize, usize) {
    (zero_based(start), zero_based(end))
}

/// GNU stores parser-relative coordinates in `uint32_t` fields. A position
/// before the parser's visible beginning after widening wraps modulo 2^32.
pub(crate) fn relative(delta: i64) -> u32 {
    crate::repr::low_word(delta.cast_unsigned())
}

/// A text a parse can read.
pub(crate) trait Chunks {
    /// Underlying store text.
    fn store_text(&self) -> &romacs_store::Text;
}

/// The text a parse reads: TEXT's bytes in the visible region, chunk by
/// chunk, raw bytes as GNU's internal bytes (§2.3).
pub(crate) struct Reader<'a, T> {
    /// None for a killed buffer, which reads as empty.
    pub(super) text: Option<&'a T>,
    /// 0-based bytes.
    pub(super) visible: (usize, usize),
}
impl<'a, T> Reader<'a, T> {
    pub(crate) fn new(text: Option<&'a T>, visible: (i64, i64)) -> Self {
        Self { text, visible: offsets(visible) }
    }
}
impl<T: Chunks> native::Source for Reader<'_, T> {
    fn read(&self, offset: usize) -> native::Chunk<'_> {
        let at = self.visible.0.saturating_add(offset);
        let Some(text) = self.text.filter(|_| at < self.visible.1) else {
            return native::Chunk::Text(&[]);
        };
        let store = text.store_text();
        let limit = self.visible.1.min(store.len_bytes());
        let Some((slice, _)) = store.chunks(at..limit).ok().and_then(|mut it| it.next()) else {
            return native::Chunk::Text(&[]);
        };
        match slice {
            romacs_store::Slice::Utf8(s) => native::Chunk::Text(s.as_bytes()),
            romacs_store::Slice::Verbatim(b) => native::Chunk::Text(b),
            romacs_store::Slice::Raw(b) => {
                let ascii = b.iter().take_while(|&&c| c < 0x80).count();
                if ascii > 0 {
                    native::Chunk::Text(&b[..ascii])
                } else {
                    let byte = b[0];
                    native::Chunk::Raw {
                        bytes: [0xc0 | ((byte >> 6) & 1), 0x80 | (byte & 0x3f), 0, 0],
                        len: 2,
                    }
                }
            }
        }
    }
}
