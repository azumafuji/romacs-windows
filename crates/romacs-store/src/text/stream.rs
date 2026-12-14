//! Borrowed character and byte streams over a text. The cursor reuses a
//! cached first chunk and seeks only if a request crosses its end.
use super::Text;
use crate::buffer::Error;
use crate::chunk::{Chunk, Codes, Slice};
use crate::tree::{Iter, Placed};
use std::ops::Range;

impl Text {
    /// GNU character codes of checked RANGE, decoding `Raw` as the byte value
    /// in unibyte or `0x3FFF00 + byte` above 127 in multibyte.
    ///
    /// # Errors
    /// `Error::Range` when RANGE is out of bounds, reversed, or off a character boundary.
    pub fn chars(&self, range: Range<usize>) -> Result<Chars<'_>, Error> {
        self.check_range(&range)?;
        let (start, end) = (range.start, range.end);
        Ok(Chars {
            iter: self.tree.iter_from(start),
            start,
            end,
            codes: None,
        })
    }

    /// A reader's cursor over the text: sequential forward and backward reads
    /// are O(1) per character, including inside mixed-width raw chunks.
    #[must_use]
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            text: self,
            inner: crate::ReadCursor::default(),
            cached: None,
        }
    }
}

/// Iterator over GNU character codes (`u32`) in a checked character-boundary range.
pub struct Chars<'a> {
    iter: Iter<'a, Chunk>,
    start: usize,
    end: usize,
    codes: Option<Codes<'a>>,
}

impl Iterator for Chars<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        loop {
            if let Some(code) = self.codes.as_mut().and_then(Iterator::next) {
                return Some(code);
            }
            let (chunk, at) = self.iter.next()?;
            let (r, _) = clip_chunk(chunk, at, self.start, self.end)?;
            let (lo, hi) = chunk.raw_range_of_gnu(r);
            self.codes = Some(Codes::new(chunk.enc, &chunk.raw_slice()[lo..hi]));
        }
    }
}

const LOCAL_NEWLINE_SCAN: usize = 4096;

#[inline]
pub(super) fn clip_chunk(
    chunk: &Chunk,
    chunk_start: usize,
    start: usize,
    end: usize,
) -> Option<(Range<usize>, usize)> {
    if start >= end || chunk_start >= end {
        return None;
    }
    let lo = start.saturating_sub(chunk_start);
    let hi = chunk.gnu_len().min(end - chunk_start);
    (lo < hi).then_some((lo..hi, chunk_start + lo))
}

/// Forward iterator of `(Slice, byte_offset)` reusing a cursor's cached chunk and skipping `check_range`.
pub struct ChunksFrom<'c, 'a> {
    text: &'a Text,
    first: Option<Placed<'a, Chunk>>,
    cache: &'c mut Option<Placed<'a, Chunk>>,
    iter: Option<Iter<'a, Chunk>>,
    at: usize,
    end: usize,
}

impl<'a> ChunksFrom<'_, 'a> {
    #[inline]
    fn next_range(&mut self) -> Option<(&'a Chunk, Range<usize>, usize)> {
        if self.at >= self.end {
            return None;
        }
        let (chunk, start) = if let Some(hit) = self.first.take() {
            hit
        } else {
            let pair = self
                .iter
                .get_or_insert_with(|| self.text.tree.iter_from(self.at))
                .next()?;
            *self.cache = Some(pair);
            pair
        };
        let Some((r, pos)) = clip_chunk(chunk, start, self.at, self.end) else {
            self.at = self.end;
            return None;
        };
        self.at = start + r.end;
        Some((chunk, r, pos))
    }
}

impl<'a> Iterator for ChunksFrom<'_, 'a> {
    type Item = (Slice<'a>, usize);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (chunk, range, pos) = self.next_range()?;
        Some((chunk.slice_gnu(range), pos))
    }
}

/// Position cursor over a [`Text`]: O(1) sequential char reads, zero-copy chunk
/// streaming, and local newline scans via one cached chunk.
pub struct Cursor<'a> {
    text: &'a Text,
    inner: crate::ReadCursor,
    cached: Option<Placed<'a, Chunk>>,
}

impl<'a> Cursor<'a> {
    #[inline]
    fn cached_at(&self, at: usize) -> Option<Placed<'a, Chunk>> {
        self.cached
            .filter(|&(chunk, start)| at >= start && at < start + chunk.gnu_len())
    }

    #[inline]
    fn ensure_chunk(&mut self, at: usize) -> Option<Placed<'a, Chunk>> {
        if let Some(hit) = self.cached_at(at) {
            return Some(hit);
        }
        let (chunk, start) = self.text.tree.seek(at)?;
        if at >= start + chunk.gnu_len() {
            return None;
        }
        self.cached = Some((chunk, start));
        self.cached
    }

    /// Borrow the chunk holding byte B as a tagged [`Slice`] with its start offset.
    pub fn slice_at(&mut self, b: usize) -> Option<(Slice<'a>, usize)> {
        self.ensure_chunk(b).map(|(c, start)| (c.as_slice(), start))
    }

    /// Borrow the GNU internal bytes of the chunk holding byte B with its start
    /// offset, without UTF-8 re-validation. Returns `None` at EOF or on an
    /// expanded multibyte raw chunk.
    #[inline]
    pub fn internal_bytes_at(&mut self, b: usize) -> Option<(&'a [u8], usize)> {
        let (c, start) = self.ensure_chunk(b)?;
        Some((c.internal_bytes()?, start))
    }

    /// Stream GNU internal byte slices of `range` in one in-order walk without
    /// UTF-8 re-validation. Returns `Ok(true)` when finished, `Ok(false)` if
    /// `f` stops early.
    ///
    /// # Errors
    /// Returns the first byte offset requiring expansion of multibyte raw data.
    pub fn visit_internal_bytes(
        &mut self,
        range: Range<usize>,
        mut f: impl FnMut(&'a [u8]) -> bool,
    ) -> Result<bool, usize> {
        let mut chunks = self.chunks_in(range);
        while let Some((chunk, local, pos)) = chunks.next_range() {
            let bytes = chunk.internal_bytes().ok_or(pos)?;
            if !f(&bytes[local]) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Forward iterator of `(Slice, byte_offset)` over `range`, skipping `check_range`.
    #[inline]
    pub fn chunks_in(&mut self, range: Range<usize>) -> ChunksFrom<'_, 'a> {
        let end = range.end.min(self.text.len_bytes());
        let at = range.start.min(end);
        let first = self.cached_at(at);
        ChunksFrom {
            text: self.text,
            first,
            cache: &mut self.cached,
            iter: None,
            at,
            end,
        }
    }

    /// First newline byte offset in `at..limit`. Switch to the tree after
    /// local scans have covered at least 4 KiB.
    pub fn newline_after(&mut self, at: usize, limit: usize) -> Option<usize> {
        let limit = limit.min(self.text.len_bytes());
        if at >= limit {
            return None;
        }
        let scan_limit = limit.min(at.saturating_add(LOCAL_NEWLINE_SCAN));
        let mut pos = at;
        loop {
            let (chunk, start) = self.ensure_chunk(pos)?;
            let hi = chunk.gnu_len().min(limit - start);
            if let Some(rel) = chunk.newlines_in(pos - start..hi).next() {
                return Some(start + rel);
            }
            pos = start + hi;
            if pos >= limit {
                return None;
            }
            if pos >= scan_limit {
                return self.text.newline_after(pos, limit);
            }
        }
    }

    /// Last newline byte offset in `limit..at`, scanning the cached chunk before tree lookup.
    pub fn newline_before(&mut self, at: usize, limit: usize) -> Option<usize> {
        let at = at.min(self.text.len_bytes());
        if at <= limit {
            return None;
        }
        let (chunk, start) = self.ensure_chunk(at - 1)?;
        let lo = limit.saturating_sub(start);
        if let Some(rel) = chunk.newlines_in(lo..at - start).next_back() {
            return Some(start + rel);
        }
        (start > limit)
            .then(|| self.text.newline_before(start, limit))
            .flatten()
    }

    /// GNU's code of the character at B and its width; None at the end or off-boundary.
    pub fn char_at(&mut self, b: usize) -> Option<(u32, usize)> {
        self.inner.char_at_byte(self.text, b)
    }

    /// GNU's code of the character before B and its width; None at 0 or off-boundary.
    pub fn char_before(&mut self, b: usize) -> Option<(u32, usize)> {
        self.inner.char_before_byte(self.text, b)
    }
}
