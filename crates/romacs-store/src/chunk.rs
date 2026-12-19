//! Immutable shared text chunks, bounded backing allocations, and the shared
//! SIMD-assisted ingest/decode scanner.
//!
//! Every chunk slices an immutable `Arc`-backed allocation of at most
//! [`CHUNK_BYTES`] bytes so one surviving byte pins at most one chunk. Two
//! storage encodings cover all text: GNU internal bytes (`Internal { utf8 }`)
//! and raw octets (`Raw { multibyte }`).

mod index;
mod ingest;

use index::{Blocks, count_with_nl_blocks};
pub(crate) use index::{count_internal_metrics, count_raw_metrics, walk_raw_bytes};

pub(crate) use ingest::{
    Mapper, ScanMode, chunks_from_raw_iter, chunks_from_string, scan_owned_chunks, scan_sources,
};
use crate::internal::{self, BYTE8_OFFSET};
use crate::tree::{CumulativeSummary, Item, MonoidSummary, Summarized, Summary};
use std::ops::Range;
use std::sync::Arc;

/// Target raw-byte size (and allocation ceiling) per chunk: L1D-sized knee
/// from 4–64 KiB measurements on 150 MiB fixtures.
pub const CHUNK_BYTES: usize = 32 * 1024;

/// Sub-chunk summary stride in physical bytes. Random coordinate lookups
/// scan at most one block, starting at the nearer indexed edge.
pub(crate) const BLOCK_BYTES: usize = 512;

/// A shared chunk bigger than this splits instead of being copied to
/// accept an insertion, and neighbours an edit leaves join up to it.
/// Held snapshots then cost a small copy per key.
pub(crate) const COPY_BYTES: usize = 4096;

/// Immutable shared byte backing, always at most [`CHUNK_BYTES`] bytes.
pub(crate) type SharedBuf = Arc<Vec<u8>>;

/// A borrowed slice of a text's bytes, tagged by its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slice<'a> {
    /// Valid UTF-8 (equal to GNU's internal bytes).
    Utf8(&'a str),
    /// Raw octets: width 1 (code `b`) in a unibyte buffer; in a multibyte
    /// buffer `< 0x80` has width 1 and `>= 0x80` has width 2 (`0x3FFF00 + b`).
    Raw(&'a [u8]),
    /// Verbatim GNU internal multibyte bytes for non-Unicode characters
    /// (lone surrogates `#xD800..=#xDFFF` or `#x110000..=#x1FFFFF`).
    Verbatim(&'a [u8]),
}

impl<'a> Slice<'a> {
    /// Borrow as `&str` when this slice is `Utf8`.
    #[must_use]
    pub fn as_str(&self) -> Option<&'a str> {
        match self {
            Self::Utf8(s) => Some(s),
            Self::Raw(_) | Self::Verbatim(_) => None,
        }
    }

    /// Underlying raw bytes of the slice.
    #[must_use]
    pub fn as_bytes(&self) -> &'a [u8] {
        match self {
            Self::Utf8(s) => s.as_bytes(),
            Self::Raw(b) | Self::Verbatim(b) => b,
        }
    }

    /// Whether the slice has no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }
}

/// The two storage encodings of a [`Chunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    /// GNU internal bytes; `utf8` is true when every char is a Unicode scalar.
    Internal { utf8: bool },
    /// Raw octets containing at least one byte `>= 0x80`.
    Raw { multibyte: bool },
}

impl Encoding {
    pub(crate) fn raw(multibyte: bool, high_bytes: usize) -> Self {
        if high_bytes == 0 { Self::Internal { utf8: true } } else { Self::Raw { multibyte } }
    }

    fn gnu_len(self, raw_len: usize, high_bytes: usize) -> usize {
        match self {
            Self::Raw { multibyte: true } => raw_len + high_bytes,
            Self::Internal { .. } | Self::Raw { multibyte: false } => raw_len,
        }
    }

    pub(crate) fn summary(self, raw_len: usize, chars: usize, newlines: usize, high_bytes: usize, non_printable: bool, unproved: u32) -> TextSummary {
        let has_raw = match self {
            Self::Internal { utf8 } => !utf8,
            Self::Raw { .. } => high_bytes != 0,
        };
        TextSummary {
            bytes: self.gnu_len(raw_len, high_bytes),
            chars,
            newlines,
            unproved,
            flags: (u8::from(non_printable) * NON_PRINTABLE)
                | (u8::from(has_raw || chars != raw_len) * NON_ASCII)
                | (u8::from(has_raw) * HAS_RAW),
        }
    }

    fn high_bytes(self, bytes: &[u8], summary: TextSummary) -> usize {
        match self {
            Self::Internal { .. } => 0,
            Self::Raw { multibyte: true } => summary.bytes - bytes.len(),
            Self::Raw { multibyte: false } => count_raw_metrics(bytes).0,
        }
    }
}

/// GNU codes in a character-aligned slice of backing storage. A raw
/// octet always consumes one physical byte, even when its GNU width is two.
pub(crate) struct Codes<'a> {
    enc: Encoding,
    bytes: &'a [u8],
}

impl<'a> Codes<'a> {
    pub(crate) fn new(enc: Encoding, bytes: &'a [u8]) -> Self {
        Self { enc, bytes }
    }
}

impl Iterator for Codes<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let (code, width) = match self.enc {
            Encoding::Internal { .. } => internal::decode(self.bytes)?,
            Encoding::Raw { multibyte: true } => (decode_raw_multibyte(*self.bytes.first()?).0, 1),
            Encoding::Raw { multibyte: false } => (u32::from(*self.bytes.first()?), 1),
        };
        self.bytes = &self.bytes[width..];
        Some(code)
    }
}

/// Append at most LEN internal bytes, which may end halfway through a pair.
pub(crate) fn append_expanded(raw: &[u8], mut len: usize, out: &mut Vec<u8>) {
    for &b in raw {
        if len == 0 { break; }
        if b < 0x80 {
            out.push(b);
        } else {
            out.push(0xC0 | ((b >> 6) & 1));
            len -= 1;
            if len == 0 { break; }
            out.push(0x80 | (b & 0x3F));
        }
        len -= 1;
    }
}

/// Monoidal aggregate cached on each treap node of a [`crate::Text`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextSummary {
    pub(crate) bytes: usize,
    pub(crate) chars: usize,
    pub(crate) newlines: usize,
    flags: u8,
    unproved: u32,
}

// One union operation per level of the text tree. These observations
// survive concatenation independently, including raw multibyte slices.
const NON_PRINTABLE: u8 = 1;
const NON_ASCII: u8 = 2;
const HAS_RAW: u8 = 4;

impl TextSummary {
    /// A run of bytes at most 0x20 can touch two partial chunks. All whole
    /// chunks inside it contribute at least their character count.
    pub(crate) fn low_ascii_run_bound(self) -> Option<usize> {
        (self.unproved != u32::MAX)
            .then(|| self.chars.min((self.unproved as usize).saturating_add(2 * CHUNK_BYTES)))
    }

    /// The inserted piece and the old chunk now form one chunk. Remove
    /// any charge made redundant by their shared byte above 0x20.
    pub(crate) fn grow(&mut self, added: &Self, retired: u32) {
        *self = self.add(added);
        if self.unproved != u32::MAX {
            self.unproved -= retired;
        }
    }

    pub(crate) fn non_printable(self) -> bool { self.flags & NON_PRINTABLE != 0 }
    pub(crate) fn non_ascii(self) -> bool { self.flags & NON_ASCII != 0 }
    pub(crate) fn has_raw(self) -> bool { self.flags & HAS_RAW != 0 }
}

impl Summary for TextSummary {
    #[inline]
    fn len(&self) -> usize {
        self.bytes
    }
}

impl MonoidSummary for TextSummary {
    fn add_len(&mut self, delta: isize) {
        self.bytes = self.bytes.wrapping_add_signed(delta);
    }
}

impl CumulativeSummary for TextSummary {
    fn add(&self, other: &Self) -> Self {
        Self {
            bytes: self.bytes + other.bytes,
            chars: self.chars + other.chars,
            newlines: self.newlines + other.newlines,
            flags: self.flags | other.flags,
            unproved: self.unproved.saturating_add(other.unproved),
        }
    }
}

/// One non-empty slice of a bounded shared byte allocation, with cached metrics
/// and an optional 512-byte cumulative block table (lead bytes for non-ASCII
/// `Internal`, high bytes for multibyte `Raw`) shared across splits.
#[derive(Clone)]
pub(crate) struct Chunk {
    pub(crate) buf: SharedBuf,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) enc: Encoding,
    pub(crate) chars: usize,
    newlines: usize,
    pub(crate) non_printable: bool,
    unproved: u32,
    high_bytes: usize,
    blocks: Option<Blocks>,
}

pub(crate) fn decode_raw_multibyte(b: u8) -> (u32, usize) {
    if b < 0x80 {
        (u32::from(b), 1)
    } else {
        (BYTE8_OFFSET + u32::from(b), 2)
    }
}

/// A printable block has no line breaks or multi-byte characters. Test
/// a block at a time so ordinary multi-line chunks can stop at the first one.
#[inline]
pub(crate) fn non_printable(bytes: &[u8]) -> bool {
    #[inline]
    fn controls(bytes: &[u8]) -> bool {
        bytes.iter().fold(0u8, |bad, &b| bad | u8::from(!(b' '..=b'~').contains(&b))) != 0
    }

    if let [b] = bytes { return !(b' '..=b'~').contains(b); }
    let (blocks, rest) = bytes.as_chunks::<BLOCK_BYTES>();
    blocks.iter().any(|block| controls(block)) || controls(rest)
}

/// The charge for one chunk. Space and the lower ASCII controls
/// are their own bytes in every encoding. Any other byte breaks a run.
#[inline]
pub(crate) fn unproved(bytes: &[u8]) -> u32 {
    if bytes.first().is_some_and(|&b| b > b' ') { return 0; }
    let (blocks, tail) = bytes.as_chunks::<BLOCK_BYTES>();
    let low = |block: &[u8; BLOCK_BYTES]| {
        block.iter().fold(0u8, |max, &b| max.max(b)) <= b' '
    };
    if blocks.iter().all(low) && tail.iter().all(|&b| b <= b' ') {
        u32::try_from(bytes.len()).unwrap_or(u32::MAX)
    } else {
        0
    }
}


impl Chunk {
    pub(crate) fn new_internal(buf: SharedBuf, start: usize, end: usize, utf8: bool) -> Self {
        Self::indexed(buf, start, end, Encoding::Internal { utf8 })
    }

    pub(crate) fn new_raw(buf: SharedBuf, start: usize, end: usize, multibyte: bool) -> Self {
        Self::indexed(buf, start, end, Encoding::Raw { multibyte })
    }

    fn indexed(buf: SharedBuf, start: usize, end: usize, enc: Encoding) -> Self {
        let bytes = &buf[start..end];
        let non_printable = non_printable(bytes);
        let (chars, newlines, high_bytes, blocks) = if non_printable {
            let (n, lines, blocks) = count_with_nl_blocks(bytes, start, enc);
            match enc {
                Encoding::Internal { .. } => (n, lines, 0, blocks),
                Encoding::Raw { .. } => (bytes.len(), lines, n, blocks),
            }
        } else {
            // In either encoding the coordinate map is the identity.
            (bytes.len(), 0, 0, None)
        };
        let enc = match enc {
            Encoding::Raw { multibyte } => Encoding::raw(multibyte, high_bytes),
            internal @ Encoding::Internal { .. } => internal,
        };
        let unproved = unproved(bytes);
        Self { buf, start, end, enc, chars, newlines, non_printable, unproved, high_bytes, blocks }
    }

    /// Build a fresh chunk of its own holding BYTES, with room for CAPACITY.
    pub(crate) fn fresh(bytes: &[u8], enc: Encoding, summary: TextSummary, capacity: usize) -> Self {
        let mut buf = Vec::with_capacity(capacity);
        buf.extend_from_slice(bytes);
        Self {
            buf: Arc::new(buf),
            start: 0,
            end: bytes.len(),
            enc,
            chars: summary.chars,
            newlines: summary.newlines,
            non_printable: summary.non_printable(),
            unproved: summary.unproved,
            high_bytes: enc.high_bytes(bytes, summary),
            blocks: None,
        }
    }

    /// Indexed chunks must keep their table and are always shared on insert.
    pub(crate) fn unindexed_bytes(&self) -> Option<&[u8]> {
        self.blocks.is_none().then(|| self.raw_slice())
    }

    /// Whether ADDED raw bytes of ENC (ASCII or not) fit this chunk with
    /// no block table: within a chunk, and within a block unless all ASCII.
    pub(crate) fn can_grow(&self, added: usize, enc: Encoding, ascii: bool) -> bool {
        let len = self.raw_len() + added;
        self.enc == enc && self.blocks.is_none() && len <= CHUNK_BYTES
            && (len <= BLOCK_BYTES || (ascii && self.is_ascii()))
    }

    /// Grow the whole backing in place when unique. Small views and shared
    /// chunks can take the same edit by copying just the visible bytes.
    /// Return the charge retired by combining the two pieces.
    pub(crate) fn try_insert(&mut self, local: usize, bytes: &[u8], enc: Encoding, summary: TextSummary) -> Option<u32> {
        debug_assert!(self.raw_len() > 0 && !bytes.is_empty());
        if !self.can_grow(bytes.len(), enc, !summary.non_ascii()) {
            return None;
        }
        let len = self.raw_len() + bytes.len();
        let mid = if self.is_expanded_raw() { self.raw_multibyte_pos(local).0 } else { local };
        if self.start == 0 && self.end == self.buf.len() && let Some(buf) = Arc::get_mut(&mut self.buf) {
            buf.splice(mid..mid, bytes.iter().copied());
        } else {
            if self.raw_len() > COPY_BYTES {
                return None;
            }
            let (left, right) = self.raw_slice().split_at(mid);
            let mut buf = Vec::with_capacity(len);
            buf.extend_from_slice(left);
            buf.extend_from_slice(bytes);
            buf.extend_from_slice(right);
            self.buf = Arc::new(buf);
            self.start = 0;
        }
        self.end = len;
        self.chars += summary.chars;
        self.newlines += summary.newlines;
        self.non_printable |= summary.non_printable();
        let separate = self.unproved + summary.unproved;
        self.unproved = if self.unproved != 0 && summary.unproved != 0 { separate } else { 0 };
        self.high_bytes += enc.high_bytes(bytes, summary);
        Some(separate - self.unproved)
    }

    pub(crate) fn raw_slice(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    pub(crate) fn raw_len(&self) -> usize {
        self.end - self.start
    }

    pub(crate) fn gnu_len(&self) -> usize {
        self.enc.gnu_len(self.raw_len(), self.high_bytes)
    }

    pub(crate) fn is_ascii(&self) -> bool {
        !self.summary().non_ascii()
    }

    pub(crate) fn is_expanded_raw(&self) -> bool {
        self.enc == Encoding::Raw { multibyte: true }
    }

    pub(crate) fn with_raw_multibyte(&self, multibyte: bool) -> Self {
        let enc = match self.enc {
            Encoding::Raw { .. } => Encoding::Raw { multibyte },
            other @ Encoding::Internal { .. } => other,
        };
        if enc == (Encoding::Raw { multibyte: true })
            && self.blocks.is_none()
            && self.raw_len() > BLOCK_BYTES
        {
            return Self::new_raw(self.buf.clone(), self.start, self.end, true);
        }
        Self {
            enc,
            ..self.clone()
        }
    }

    pub(crate) fn to_unibyte(&self) -> Self {
        match self.enc {
            Encoding::Internal { .. } if self.is_ascii() => self.clone(),
            Encoding::Raw { .. } => Self {
                enc: Encoding::Raw { multibyte: false },
                blocks: None,
                ..self.clone()
            },
            Encoding::Internal { .. } => Self {
                buf: self.buf.clone(),
                start: self.start,
                end: self.end,
                enc: Encoding::Raw { multibyte: false },
                chars: self.raw_len(),
                newlines: self.newlines,
                non_printable: self.non_printable,
                unproved: self.unproved,
                high_bytes: count_raw_metrics(self.raw_slice()).0,
                blocks: None,
            },
        }
    }

    pub(crate) fn as_slice(&self) -> Slice<'_> {
        self.slice_gnu(0..self.gnu_len())
    }

    /// Borrow GNU internal bytes directly when no multibyte raw-byte expansion
    /// is needed, without re-validating UTF-8.
    #[inline]
    pub(crate) fn internal_bytes(&self) -> Option<&[u8]> {
        (!self.is_expanded_raw()).then(|| self.raw_slice())
    }

    /// Borrow a checked character-boundary GNU-byte subrange as a [`Slice`].
    pub(crate) fn slice_gnu(&self, local: Range<usize>) -> Slice<'_> {
        let (lo, hi) = self.raw_range_of_gnu(local);
        let bytes = &self.buf[self.start + lo..self.start + hi];
        match self.enc {
            Encoding::Internal { utf8: true } => {
                Slice::Utf8(simdutf8::basic::from_utf8(bytes).unwrap_or(""))
            }
            Encoding::Internal { utf8: false } => Slice::Verbatim(bytes),
            Encoding::Raw { .. } => Slice::Raw(bytes),
        }
    }

    pub(crate) fn raw_range_of_gnu(&self, local: Range<usize>) -> (usize, usize) {
        let end = local.end.min(self.gnu_len());
        let start = local.start.min(end);
        if self.is_expanded_raw() {
            (
                self.raw_multibyte_pos(start).0,
                self.raw_multibyte_pos(end).0,
            )
        } else {
            (start, end)
        }
    }

    pub(crate) fn is_boundary(&self, local: usize) -> bool {
        if local == self.gnu_len() {
            return true;
        }
        if local > self.gnu_len() {
            return false;
        }
        match self.enc {
            Encoding::Internal { .. } => (self.raw_slice()[local] & 0xC0) != 0x80,
            Encoding::Raw { multibyte: false } => true,
            Encoding::Raw { multibyte: true } => self.raw_multibyte_pos(local).1,
        }
    }

    pub(crate) fn line_of_byte(&self, local: usize) -> usize {
        let local = local.min(self.gnu_len());
        if self.newlines == 0 || local == self.gnu_len() {
            return self.newlines;
        }
        let raw_end = if self.is_expanded_raw() {
            self.raw_multibyte_pos(local).0
        } else {
            local
        };
        memchr::memchr_iter(b'\n', &self.raw_slice()[..raw_end]).count()
    }

    fn gnu_offset(&self, raw: usize) -> usize {
        if self.is_expanded_raw() { raw + self.metric_at_raw(raw).0 } else { raw }
    }

    /// A newline is always one physical and one GNU byte. Rounding either
    /// endpoint down inside a raw pair cannot add or lose a newline.
    pub(crate) fn newlines_in(&self, local: Range<usize>) -> impl DoubleEndedIterator<Item = usize> + '_ {
        let (lo, hi) = if self.newlines == 0 { (0, 0) } else { self.raw_range_of_gnu(local) };
        memchr::memchr_iter(b'\n', &self.raw_slice()[lo..hi]).map(move |i| self.gnu_offset(lo + i))
    }

    pub(crate) fn byte_after_newline(&self, k: usize) -> usize {
        let bytes = self.raw_slice();
        let mut positions = memchr::memchr_iter(b'\n', bytes);
        let newline = if k < self.newlines / 2 {
            positions.nth(k)
        } else {
            positions.nth_back(self.newlines - 1 - k)
        };
        newline.map_or(self.gnu_len(), |raw| self.gnu_offset(raw) + 1)
    }

    pub(crate) fn char_at(&self, local: usize) -> Option<(u32, usize)> {
        if local >= self.gnu_len() {
            return None;
        }
        let bytes = self.raw_slice();
        match self.enc {
            Encoding::Internal { .. } if (bytes[local] & 0xC0) != 0x80 => {
                internal::decode(&bytes[local..])
            }
            Encoding::Internal { .. } => None,
            Encoding::Raw { multibyte: false } => Some((u32::from(bytes[local]), 1)),
            Encoding::Raw { multibyte: true } => {
                let (idx, true) = self.raw_multibyte_pos(local) else {
                    return None;
                };
                Some(decode_raw_multibyte(*bytes.get(idx)?))
            }
        }
    }

    /// Append exact GNU internal bytes for arbitrary byte range `local`,
    /// clipping cleanly through expanded 2-byte raw characters.
    pub(crate) fn append_internal(&self, local: Range<usize>, out: &mut Vec<u8>) {
        let end = local.end.min(self.gnu_len());
        let start = local.start.min(end);
        if start == end {
            return;
        }
        if !self.is_expanded_raw() {
            out.extend_from_slice(&self.raw_slice()[start..end]);
            return;
        }
        let (idx, boundary) = self.raw_multibyte_pos(start);
        let bytes = &self.raw_slice()[idx..];
        if boundary {
            append_expanded(bytes, end - start, out);
        } else {
            out.push(0x80 | (bytes[0] & 0x3F));
            append_expanded(&bytes[1..], end - start - 1, out);
        }
    }

    /// Slice this chunk to a checked non-empty interior character-boundary GNU range.
    pub(crate) fn slice_chunk(&self, local: Range<usize>) -> Self {
        let (lo, hi) = self.raw_range_of_gnu(local);
        if lo == 0 && hi == self.raw_len() {
            return self.clone();
        }
        let mut chunk = self.clone();
        if lo > 0 {
            chunk = chunk.split_at_raw(lo).1;
        }
        let keep = hi - lo;
        if keep < chunk.raw_len() { chunk.split_at_raw(keep).0 } else { chunk }
    }

    /// Count only the smaller side of a split. The other side follows from
    /// the chunk totals, even when the physical and GNU byte counts differ.
    fn left_counts(&self, mid: usize) -> (usize, usize, usize) {
        let (left, right) = self.raw_slice().split_at(mid);
        let small_left = left.len() <= right.len();
        let small = if small_left { left } else { right };
        let (chars, nl, high) = match self.enc {
            Encoding::Raw { .. } => {
                let (high, nl) = count_raw_metrics(small);
                (small.len(), nl, high)
            }
            Encoding::Internal { .. } => {
                let (chars, nl) = count_internal_metrics(small);
                (chars, nl, 0)
            }
        };
        if small_left {
            (chars, nl, high)
        } else {
            (self.chars - chars, self.newlines - nl, self.high_bytes - high)
        }
    }

    fn split_at_raw(&self, mid: usize) -> (Self, Self) {
        let (chars, nl, high) = self.left_counts(mid);
        let cut = self.start + mid;
        let left = self.part(self.start..cut, chars, nl, high, 0);
        let skipped = if self.is_expanded_raw() { high } else { chars };
        let right = self.part(
            cut..self.end, self.chars - chars, self.newlines - nl, self.high_bytes - high, skipped,
        );
        (left, right)
    }

    fn part(&self, range: Range<usize>, chars: usize, newlines: usize, high_bytes: usize, skipped: usize) -> Self {
        let enc = match self.enc {
            Encoding::Raw { multibyte } => Encoding::raw(multibyte, high_bytes),
            other @ Encoding::Internal { .. } => other,
        };
        let keep = range.len() > BLOCK_BYTES
            && !matches!(enc, Encoding::Raw { multibyte: false })
            && !(matches!(enc, Encoding::Internal { utf8: true }) && chars == range.len());
        Self {
            buf: self.buf.clone(),
            unproved: unproved(&self.buf[range.clone()]),
            non_printable: self.non_printable && (newlines != 0 || high_bytes != 0
                || chars != range.len() || non_printable(&self.buf[range.clone()])),
            start: range.start,
            end: range.end,
            enc,
            chars,
            newlines,
            high_bytes,
            blocks: self.blocks.as_ref().filter(|_| keep).map(|index| index.after(skipped)),
        }
    }
}

impl Summarized for Chunk {
    type Summary = TextSummary;
    #[inline]
    fn item_len(&self) -> usize {
        self.gnu_len()
    }
}

impl Item for Chunk {
    fn summary(&self) -> TextSummary {
        self.enc.summary(self.raw_len(), self.chars, self.newlines, self.high_bytes, self.non_printable, self.unproved)
    }

    fn fix_summary(
        &self,
        dst: &mut TextSummary,
        left: Option<crate::tree::Branch<'_, Self>>,
        right: Option<crate::tree::Branch<'_, Self>>,
    ) {
        let mut s = self.summary();
        if let Some(l) = left {
            s = l.summary().add(&s);
        }
        if let Some(r) = right {
            s = s.add(r.summary());
        }
        *dst = s;
    }

    fn split(&self, at: usize) -> (Self, Self) {
        let mid = if self.is_expanded_raw() {
            self.raw_multibyte_pos(at).0
        } else {
            at
        };
        self.split_at_raw(mid.clamp(1, self.raw_len() - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_selection_counts_from_either_end_in_gnu_bytes() {
        let bytes = b"\x80\n\nx\n\xff\nz\n";
        let chunk = Chunk::new_raw(Arc::new(bytes.to_vec()), 0, bytes.len(), true);
        assert_eq!([0, 1, 2, 3, 4].map(|k| chunk.byte_after_newline(k)), [3, 4, 6, 9, 11]);
    }

    #[test]
    fn split_inside_raw_multibyte_chunk_at_gnu_positions() {
        let c = Chunk::new_raw(Arc::new(b"a\x80\n\xffz".to_vec()), 0, 5, true);
        assert_eq!((c.gnu_len(), c.chars), (7, 5));
        assert!(c.is_boundary(0) && c.is_boundary(1) && !c.is_boundary(2) && c.is_boundary(3));
        assert!(c.is_boundary(4) && !c.is_boundary(5) && c.is_boundary(6) && c.is_boundary(7));
        assert_eq!(c.char_at(1), Some((0x3F_FF80, 2)));
        assert_eq!(c.char_at(2), None);
        assert_eq!(
            crate::Text::new(&crate::Piece::raw_multibyte(b"a\x80\n\xffz"), true)
                .cursor()
                .char_before(3),
            Some((0x3F_FF80, 2))
        );
        assert_eq!(c.byte_after_newline(0), 4);

        let (left, right) = c.split(4);
        assert_eq!((left.gnu_len(), left.chars, left.raw_slice()), (4, 3, &b"a\x80\n"[..]));
        assert_eq!((right.gnu_len(), right.chars, right.raw_slice()), (3, 2, &b"\xffz"[..]));
        assert_eq!(right.char_at(0), Some((0x3F_FFFF, 2)));
        assert_eq!(right.char_at(2), Some((u32::from('z'), 1)));

        let (r_left, r_right) = right.split(2);
        assert_eq!(
            (r_left.enc, r_right.enc),
            (
                Encoding::Raw { multibyte: true },
                Encoding::Internal { utf8: true }
            )
        );
    }

    #[test]
    fn mixed_input_splits_into_utf8_and_raw_chunks() {
        let chunks = scan_owned_chunks([b"hello \xc3\xa9 \xff\xfe world".to_vec()], ScanMode::Mixed)
            .expect("mixed");
        let slices: Vec<_> = chunks.iter().map(Chunk::as_slice).collect();
        assert_eq!(
            slices,
            vec![
                Slice::Utf8("hello é "),
                Slice::Raw(b"\xff\xfe"),
                Slice::Utf8(" world"),
            ]
        );
    }

    #[test]
    fn cross_chunk_carry_joins_split_multibyte_sequences() {
        let chunks = scan_owned_chunks([b"hi \xc3".to_vec(), b"\xa9!".to_vec()], ScanMode::Internal)
            .expect("internal");
        let joined: String = chunks
            .iter()
            .map(|c| c.as_slice().as_str().expect("utf8"))
            .collect();
        assert_eq!(joined, "hi é!");
    }
}
