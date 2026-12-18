//! A buffer's text: a persistent treap of bounded immutable shared chunks.
//!
//! Positions are GNU internal byte offsets (`crate::internal`). In a unibyte
//! buffer every byte has GNU width 1; in a multibyte buffer raw bytes above
//! 127 have GNU width 2 (`#x3FFF00 + b`).

#[cfg(test)]
mod low_ascii_tests;
mod piece;
mod remove;
mod seam;
mod stream;
mod within;

pub use piece::Piece;
pub(crate) use piece::{PieceData, lower_insert, lower_piece};
use stream::clip_chunk;
pub use stream::{Chars, ChunksFrom, Cursor};

use crate::buffer::Error;
use crate::chunk::{Chunk, Slice};
use crate::tree::{Item, SubtreeDecision, Tree};
use std::borrow::Cow;
use std::ops::Range;

/// Work performed by coordinate lookups and cursor moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Bytes scanned inside chunks.
    pub scanned_bytes: usize,
    /// Tree nodes visited while seeking chunks.
    pub tree_steps: usize,
}

/// The characters of a buffer, backed by a persistent treap of chunks.
#[derive(Clone)]
pub struct Text {
    tree: Tree<Chunk>,
    multibyte: bool,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            tree: Tree::default(),
            multibyte: true,
        }
    }
}

impl Text {
    /// A text of PIECE, lowered to MULTIBYTE when needed.
    #[must_use]
    pub fn new(piece: &Piece, multibyte: bool) -> Self {
        let tree = if piece.needs_lower(multibyte) {
            piece.lower(multibyte).to_tree()
        } else {
            piece.to_tree()
        };
        Self { tree, multibyte }
    }

    pub(crate) fn from_tree(tree: Tree<Chunk>, multibyte: bool) -> Self {
        Self { tree, multibyte }
    }

    pub(crate) fn tree(&self) -> &Tree<Chunk> {
        &self.tree
    }

    #[must_use]
    #[inline]
    pub fn len_bytes(&self) -> usize {
        self.tree.len()
    }

    #[must_use]
    #[inline]
    pub fn len_chars(&self) -> usize {
        self.tree.summary_ref().map_or(0, |s| s.chars)
    }

    /// Lines: newlines plus one.
    #[must_use]
    pub fn len_lines(&self) -> usize {
        self.tree.summary().newlines + 1
    }

    /// Whether characters above 255 may be held (GNU's
    /// `enable-multibyte-characters`).
    #[must_use]
    pub fn is_multibyte(&self) -> bool {
        self.multibyte
    }

    /// Whether every character is ASCII (`< 0x80`).
    #[must_use]
    #[inline]
    pub fn is_ascii(&self) -> bool {
        !self.tree.summary_ref().is_some_and(|s| s.non_ascii())
    }

    /// An O(1) upper bound in characters on runs of codes
    /// 0..=32 (including horizontal blanks). Counts complete chunks and
    /// two boundary chunks. Declines if the cached total saturated.
    #[must_use]
    pub fn low_ascii_run_bound(&self) -> Option<usize> {
        self.tree.summary().low_ascii_run_bound()
    }

    /// Are all internal bytes in RANGE printable ASCII, including space?
    /// Whole subtrees certify success. Only the two edge chunks can
    /// contain an offending byte outside the requested interval.
    #[must_use]
    pub fn printable_ascii(&self, range: Range<usize>) -> bool {
        if range.start > range.end || range.end > self.len_bytes() {
            return false;
        }
        let mut at = range.start;
        while at < range.end {
            let (hit, _) = self.tree.find_in(true, at, range.end, |s, _| {
                if s.non_printable() { SubtreeDecision::Descend } else { SubtreeDecision::Skip }
            }, |chunk| chunk.non_printable);
            let Some((_, Some((chunk, base)))) = hit else { break };
            let len = chunk.gnu_len();
            let part = at.saturating_sub(base)..(range.end - base).min(len);
            if part.len() == len { return false; }
            let (lo, hi) = chunk.raw_range_of_gnu(part.clone());
            // Both internal bytes of an expanded raw octet fail, including
            // a range cut in the middle of the pair.
            if hi - lo != part.len() || crate::chunk::non_printable(&chunk.raw_slice()[lo..hi]) {
                return false;
            }
            at = base + len;
        }
        true
    }

    /// Whether any chunk holds raw bytes (`>= 0x80`).
    #[must_use]
    pub fn has_raw(&self) -> bool {
        self.tree.summary().has_raw()
    }

    /// Whether byte B starts a character (the end included).
    #[must_use]
    pub fn is_boundary(&self, b: usize) -> bool {
        let len = self.len_bytes();
        if b > len {
            return false;
        }
        if b == len || !self.multibyte || self.is_ascii() {
            return true;
        }
        self.tree
            .seek(b)
            .is_some_and(|(chunk, start)| chunk.is_boundary(b - start))
    }

    fn check_range(&self, range: &Range<usize>) -> Result<(), Error> {
        if range.start <= range.end
            && range.end <= self.len_bytes()
            && self.is_boundary(range.start)
            && self.is_boundary(range.end)
        {
            Ok(())
        } else {
            Err(Error::Range(range.clone()))
        }
    }

    fn one_byte_chars(&self) -> bool {
        self.tree.summary_ref().is_none_or(|s| s.chars == s.bytes)
    }

    /// The character holding byte B and the work performed.
    #[must_use]
    pub fn char_of_byte_with_work(&self, b: usize) -> (usize, Work) {
        if b >= self.len_bytes() {
            return (self.len_chars(), Work::default());
        }
        if self.one_byte_chars() {
            return (b, Work::default());
        }
        self.tree.seek_by_counted(|s| b < s.bytes).map_or((0, Work::default()), |(c, before, steps)| {
            let (local, scanned) = c.char_of_byte_work(b - before.bytes);
            (before.chars + local, Work { scanned_bytes: scanned, tree_steps: steps })
        })
    }

    /// The byte where character C starts and the work performed.
    #[must_use]
    pub fn byte_of_char_with_work(&self, c: usize) -> (usize, Work) {
        if c >= self.len_chars() {
            return (self.len_bytes(), Work::default());
        }
        if self.one_byte_chars() {
            return (c, Work::default());
        }
        self.tree.seek_by_counted(|s| c < s.chars).map_or((0, Work::default()), |(chunk, before, steps)| {
            let (local, scanned) = chunk.byte_of_char_work(c - before.chars);
            (before.bytes + local, Work { scanned_bytes: scanned, tree_steps: steps })
        })
    }

    /// The character holding byte B (the count at the end).
    #[must_use]
    pub fn char_of_byte(&self, b: usize) -> usize {
        self.char_of_byte_with_work(b).0
    }

    /// The byte where character C starts (the length at the end).
    #[must_use]
    pub fn byte_of_char(&self, c: usize) -> usize {
        self.byte_of_char_with_work(c).0
    }

    /// The line holding byte B, from 0.
    #[must_use]
    pub fn line_of_byte(&self, b: usize) -> usize {
        let summary = self.tree.summary();
        if summary.newlines == 0 || b >= summary.bytes {
            return summary.newlines;
        }
        self.tree.seek_by(|s| b < s.bytes).map_or(0, |(c, before)| {
            before.newlines + c.line_of_byte(b - before.bytes)
        })
    }

    /// Where line LINE starts; past the last line, the end.
    #[must_use]
    pub fn byte_of_line(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        if line > self.tree.summary().newlines {
            return self.len_bytes();
        }
        let k = line - 1;
        self.tree
            .seek_by(|s| k < s.newlines)
            .map_or(self.len_bytes(), |(c, before)| {
                before.bytes + c.byte_after_newline(k - before.newlines)
            })
    }

    /// GNU's code of the character at B, None at the end or inside a char.
    #[must_use]
    pub fn code_at(&self, b: usize) -> Option<u32> {
        if b >= self.len_bytes() {
            return None;
        }
        let (chunk, start) = self.tree.seek(b)?;
        chunk.char_at(b - start).map(|(code, _)| code)
    }

    fn range_chunks(
        &self,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = (&Chunk, Range<usize>, usize)> {
        self.tree.iter_from(start).map_while(move |(chunk, at)| {
            let (r, pos) = clip_chunk(chunk, at, start, end)?;
            Some((chunk, r, pos))
        })
    }

    /// The chunks of RANGE, each clipped to it, tagged by kind, with start byte.
    ///
    /// # Errors
    /// `Error::Range` when RANGE is out of bounds, reversed, or off a character boundary.
    pub fn chunks(
        &self,
        range: Range<usize>,
    ) -> Result<impl Iterator<Item = (Slice<'_>, usize)>, Error> {
        self.check_range(&range)?;
        Ok(self
            .range_chunks(range.start, range.end)
            .map(|(c, r, at)| (c.slice_gnu(r), at)))
    }

    /// As in [`Self::chunks`], but omit chunks proven entirely printable
    /// ASCII. Gaps between returned byte offsets cost one column per byte.
    ///
    /// # Errors
    /// `Error::Range` for invalid bounds or character boundaries.
    pub fn non_printable_chunks(
        &self,
        range: Range<usize>,
    ) -> Result<impl Iterator<Item = (Slice<'_>, usize)>, Error> {
        self.check_range(&range)?;
        let mut iter = self.tree.iter_from(range.start);
        Ok(std::iter::from_fn(move || loop {
            let (chunk, at) = iter.next_descending(|s| s.non_printable())?;
            let (part, pos) = clip_chunk(chunk, at, range.start, range.end)?;
            if chunk.non_printable { return Some((chunk.slice_gnu(part), pos)); }
        }))
    }

    /// RANGE as one UTF-8 string when every chunk in RANGE is `Utf8`;
    /// borrowed when one chunk holds it, `Ok(None)` when any chunk is non-UTF-8.
    ///
    /// # Errors
    /// `Error::Range` when RANGE is out of bounds, reversed, or off a character boundary.
    pub fn contiguous(&self, range: Range<usize>) -> Result<Option<Cow<'_, str>>, Error> {
        let len = range.len();
        let mut parts = Vec::new();
        for (slice, _) in self.chunks(range)? {
            let Slice::Utf8(s) = slice else {
                return Ok(None);
            };
            if s.len() == len {
                return Ok(Some(Cow::Borrowed(s)));
            }
            parts.push(s);
        }
        if parts.is_empty() {
            return Ok(Some(Cow::Borrowed("")));
        }
        let mut out = String::with_capacity(len);
        out.extend(parts);
        Ok(Some(Cow::Owned(out)))
    }

    /// Arbitrary byte RANGE in GNU's internal bytes (clipped exactly through
    /// expanded raw bytes), borrowed when one non-expanded chunk holds it.
    #[must_use]
    pub fn bytes(&self, range: Range<usize>) -> Cow<'_, [u8]> {
        let end = range.end.min(self.len_bytes());
        let start = range.start.min(end);
        if start == end {
            return Cow::Borrowed(&[]);
        }
        if let Some((chunk, at)) = self.tree.seek(start)
            && at + chunk.gnu_len() >= end
            && let Some(bytes) = chunk.internal_bytes()
        {
            return Cow::Borrowed(&bytes[start - at..end - at]);
        }
        Cow::Owned(self.internal(start..end))
    }

    /// Arbitrary byte RANGE in GNU's internal form (exact byte clipping).
    #[must_use]
    pub fn internal(&self, range: Range<usize>) -> Vec<u8> {
        let end = range.end.min(self.len_bytes());
        let start = range.start.min(end);
        let mut out = Vec::with_capacity(end - start);
        for (chunk, r, _) in self.range_chunks(start, end) {
            chunk.append_internal(r, &mut out);
        }
        out
    }

    /// Checked RANGE as a shared piece without copying bytes.
    ///
    /// # Errors
    /// `Error::Range` when RANGE is out of bounds, reversed, or off a character boundary.
    pub fn piece(&self, range: Range<usize>) -> Result<Piece, Error> {
        self.check_range(&range)?;
        if range.is_empty() {
            return Ok(Piece::empty(self.multibyte));
        }
        let out = self
            .range_chunks(range.start, range.end)
            .map(|(c, r, _)| c.slice_chunk(r))
            .collect();
        Ok(Piece::from_chunks(out, self.multibyte))
    }

    /// The first newline at or after AT and before LIMIT, in O(log n).
    #[must_use]
    pub fn newline_after(&self, at: usize, limit: usize) -> Option<usize> {
        let limit = limit.min(self.len_bytes());
        if at >= limit || self.tree.summary().newlines == 0 {
            return None;
        }
        let (chunk, before) = self.tree.seek_by(|s| at < s.bytes)?;
        let start = before.bytes;
        if let Some(nl) = chunk.newlines_in(at - start..limit - start).next() {
            return Some(start + nl);
        }
        let next_line = before.newlines + chunk.summary().newlines;
        if start + chunk.gnu_len() >= limit || next_line >= self.tree.summary().newlines {
            return None;
        }
        let nl = self.byte_of_line(next_line + 1) - 1;
        (nl < limit).then_some(nl)
    }

    /// The last newline before AT and at or after LIMIT, in O(log n).
    #[must_use]
    pub fn newline_before(&self, at: usize, limit: usize) -> Option<usize> {
        if at <= limit || self.tree.summary().newlines == 0 {
            return None;
        }
        let (chunk, before) = self.tree.seek_by(|s| at <= s.bytes)?;
        let start = before.bytes;
        let range = limit.saturating_sub(start)..at - start;
        if let Some(nl) = chunk.newlines_in(range).next_back() {
            return Some(start + nl);
        }
        if start <= limit || before.newlines == 0 {
            return None;
        }
        let nl = self.byte_of_line(before.newlines) - 1;
        (nl >= limit).then_some(nl)
    }

    /// Flip the multibyte flag on an all-ASCII text (no positions change).
    pub(crate) fn set_multibyte(&mut self, on: bool) {
        self.multibyte = on;
    }

    #[cfg(test)]
    pub(crate) fn depth(&self) -> usize {
        self.tree.depth()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CHUNK_BYTES, internal};

    fn check_printable(text: &Text, points: &[usize]) {
        let bytes = text.internal(0..text.len_bytes());
        for &start in points {
            for &end in points.iter().filter(|&&end| start <= end) {
                let expected = bytes[start..end].iter().all(|b| (0x20..=0x7e).contains(b));
                assert_eq!(text.printable_ascii(start..end), expected, "{start}..{end}");
            }
        }
    }

    #[test]
    fn non_printable_chunks_skip_ascii_gaps_and_clip_edges() {
        let pad = "a".repeat(12 * CHUNK_BYTES);
        let source = format!("xxλ{pad}\t{pad}βzz");
        let text = Text::new(&Piece::plain(&source), true);
        let end = source.len() - 2;
        let mut next = 2;
        let mut skipped = 0;
        for (slice, at) in text.non_printable_chunks(next..end).expect("valid range") {
            assert!(source[next..at].bytes().all(|b| b == b'a'));
            skipped += at - next;
            let Slice::Utf8(s) = slice else { panic!("plain text") };
            next = at + s.len();
            assert_eq!(s, &source[at..next]);
        }
        assert_eq!(next, end);
        assert!(skipped > pad.len());
    }

    #[test]
    fn printable_ascii_matches_internal_bytes_even_inside_characters() {
        for text in [
            Text::default(),
            Text::new(&Piece::plain("\0 ~\t\r\n\x7fα🦀!"), true),
            Text::new(&Piece::octets(b"a\x80 ~\xffb"), false),
            Text::new(&Piece::raw_multibyte(b"a\x80 ~\xffb"), true),
            Text::new(&Piece::internal(b"a\xed\xa0\x80 ~").expect("surrogate"), true),
        ] {
            check_printable(&text, &(0..=text.len_bytes()).collect::<Vec<_>>());
        }
        let octets: Vec<u8> = (0..=255).collect();
        let text = Text::new(&Piece::octets(&octets), false);
        for byte in 0..=255 {
            assert_eq!(text.printable_ascii(byte..byte + 1), (32..=126).contains(&byte));
        }
        assert!(!text.printable_ascii(257..257));
        assert!(!text.printable_ascii(text.len_bytes()..0));
    }

    #[test]
    fn printable_prefixes_ignore_raw_bytes_outside_an_indexed_slice() {
        let mut bytes = vec![b' '; CHUNK_BYTES];
        bytes[31] = 0xfe;
        bytes[CHUNK_BYTES - 15] = 0xff;
        let mut text = Text::new(&Piece::from_raw(bytes, true), true);
        let cut = text.byte_of_char(CHUNK_BYTES - 15);
        let points = [31, 32, 33, cut, cut + 1, cut + 2, text.len_bytes()];
        check_printable(&text, &points);
        let removed = text.remove(cut..cut + 2, true).expect("kept");
        assert!(text.printable_ascii(33..text.len_bytes()));
        text.insert(cut, &removed);
        check_printable(&text, &points);
    }

    #[test]
    fn printable_blocks_keep_exact_coordinates_across_a_wide_insertion() {
        let n = 2 * CHUNK_BYTES + 1;
        let s = "~".repeat(n);
        for piece in [Piece::plain(&s), Piece::from_raw(s.as_bytes().to_vec(), true)] {
            let old = Text::new(&piece, true);
            for cut in [511, 512, 513, CHUNK_BYTES - 1, CHUNK_BYTES, CHUNK_BYTES + 1] {
                let mut next = old.clone();
                next.insert(cut, &Piece::plain("β\n"));
                assert_eq!(next.len_chars(), n + 2);
                assert_eq!(next.len_bytes(), n + 3);
                assert_eq!(next.byte_of_line(1), cut + 3);
                assert!(!next.printable_ascii(0..next.len_bytes()));
                assert!(next.printable_ascii(cut + 3..next.len_bytes()));
                for c in [0, cut - 1, cut, cut + 1, cut + 2, n, n + 1, n + 2] {
                    let byte = c + usize::from(c > cut);
                    let (i, work) = next.byte_of_char_with_work(c);
                    assert_eq!((i, next.char_of_byte(byte)), (byte, c));
                    assert!(work.scanned_bytes <= crate::chunk::BLOCK_BYTES);
                }
                next.remove(cut..cut + 3, true).expect("present");
                assert!(next.printable_ascii(0..n));
                assert_eq!(next.bytes(0..n), old.bytes(0..n));
                assert_eq!(old.len_chars(), n);
                assert!(old.printable_ascii(0..n));
            }
        }
    }

    #[test]
    fn printable_line_survives_splits_joins_and_undo() {
        let prefix = "α\t\n";
        let line = " ~".repeat(2 * CHUNK_BYTES + 19);
        let mut text = Text::new(&Piece::plain(&format!("{prefix}{line}\n\rβ")), true);
        let (start, end) = (prefix.len(), prefix.len() + line.len());
        let cut = CHUNK_BYTES + 37;
        let original = text.clone();
        text.insert(cut, &Piece::plain("\t"));
        text.insert(cut + 1, &Piece::plain("~"));
        let edited = text.clone();
        let tab = text.remove(cut..cut + 1, true).expect("kept");
        assert!(text.printable_ascii(start..end + 1));
        let deleted = text.clone();
        text.insert(cut, &tab);
        assert!(!text.printable_ascii(start..end + 2));
        for version in [&original, &edited, &deleted, &text] {
            let last = version.len_bytes() - "\n\rβ".len();
            check_printable(version, &[start - 1, start, cut, cut + 1, last, last + 1]);
        }
    }

    #[test]
    fn positions_lines_and_raw_bytes() {
        let mut bytes = b"ab\n".to_vec();
        bytes.extend(internal::encode(0x3F_FF80).expect("raw"));
        bytes.extend("é\nz".as_bytes());
        let text = Text::new(&Piece::internal(&bytes).expect("held"), true);
        assert_eq!(text.len_bytes(), bytes.len());
        assert_eq!(text.len_chars(), 7);
        assert_eq!(text.code_at(3), Some(0x3F_FF80));
        assert_eq!(text.code_at(5), Some(0xE9));
        assert!(text.has_raw());
        assert_eq!(text.internal(0..text.len_bytes()), bytes);
        assert_eq!(text.line_of_byte(4), 1);
        assert_eq!(text.byte_of_line(2), 8);
        assert_eq!(text.newline_after(0, 9), Some(2));
        assert_eq!(text.newline_after(2, 9), Some(2));
        assert_eq!(text.newline_after(3, 9), Some(7));
        assert_eq!(text.newline_before(8, 0), Some(7));
        assert_eq!(text.newline_before(3, 0), Some(2));
        assert_eq!(text.newline_before(2, 0), None);
        let codes: Vec<u32> = text.chars(0..text.len_bytes()).expect("valid").collect();
        assert_eq!(
            codes,
            vec![
                u32::from('a'),
                u32::from('b'),
                u32::from('\n'),
                0x3F_FF80,
                0xE9,
                u32::from('\n'),
                u32::from('z')
            ]
        );
    }

    /// Sequential inserts larger than an inline piece fill a chunk in place
    /// rather than each adding one, and a copy taken midway keeps its text.
    #[test]
    fn small_sequential_inserts_fill_a_chunk() {
        let line = b"int x = f(a, \"b;\"); /* c; */ y = 2;\n";
        let mut text = Text::new(&Piece::from_bytes(line.to_vec(), true), true);
        let mut copy = None;
        for n in 1..10_000 {
            text.insert(text.len_bytes(), &Piece::from_bytes(line.to_vec(), true));
            if n == 5_000 { copy = Some(text.clone()); }
        }
        let whole = line.repeat(10_000);
        assert_eq!(text.bytes(0..text.len_bytes()).as_ref(), whole.as_slice());
        let one = Text::new(&Piece::from_bytes(whole.clone(), true), true);
        let metrics = |t: &Text| (t.tree.summary().bytes, t.tree.summary().chars, t.tree.summary().newlines);
        assert_eq!(metrics(&text), metrics(&one));
        assert!(text.tree.items().count() <= whole.len() / CHUNK_BYTES + 2, "{} chunks", text.tree.items().count());
        let copy = copy.expect("taken");
        assert_eq!(copy.bytes(0..copy.len_bytes()).as_ref(), &whole[..5_001 * line.len()]);
    }

    #[test]
    fn edits_keep_raw_bytes_in_place() {
        let mut text = Text::new(&Piece::plain("hello"), true);
        text.insert(2, &Piece::raw_multibyte(b"\xff"));
        assert_eq!(text.code_at(2), Some(0x3F_FFFF));
        assert_eq!(text.code_at(4), Some(u32::from('l')));
        assert_eq!(text.contiguous(0..text.len_bytes()), Ok(None));
        let gone = text.remove(1..4, true).expect("kept");
        assert!(gone.has_raw());
        assert_eq!(gone.to_internal().as_ref(), b"e\xc1\xbf");
        assert!(!text.has_raw());
        assert_eq!(
            text.contiguous(0..text.len_bytes())
                .expect("valid")
                .as_deref(),
            Some("hllo")
        );
    }

    #[test]
    fn partial_byte_reads_clip_and_checked_reads_refuse_mid_char() {
        let single = Text::new(&Piece::raw_multibyte(&[0xFF]), true);
        assert_eq!(single.piece(0..1), Err(Error::Range(0..1)));
        assert_eq!(single.bytes(0..1).as_ref(), &[0xC1]);
        assert_eq!(single.bytes(1..2).as_ref(), &[0xBF]);
        assert_eq!(single.bytes(1..1).as_ref(), &[]);
        assert_eq!(single.chunks(0..1).err(), Some(Error::Range(0..1)));

        let mixed = Text::new(&Piece::from_bytes(b"\xc3\xa9\xff".to_vec(), true), true);
        assert_eq!(mixed.bytes(2..3).as_ref(), &[0xC1]);
        assert_eq!(mixed.bytes(3..4).as_ref(), &[0xBF]);
        assert_eq!(mixed.internal(1..3), vec![0xA9, 0xC1]);
        assert_eq!(mixed.contiguous(0..1), Err(Error::Range(0..1)));
        assert_eq!(mixed.chunks(2..2).expect("empty boundary").count(), 0);
        assert_eq!(
            mixed.contiguous(2..2).expect("empty boundary").as_deref(),
            Some("")
        );
    }

    #[test]
    fn cursor_walks_forward_and_backward_across_mixed_raw_and_chunk_boundary() {
        let mut a = vec![b'a', 0x80, b'b', 0xFF];
        let mut b = vec![0xFE, b'c', 0x81, b'd'];
        a.resize(CHUNK_BYTES, 0x90);
        b.resize(64, b'z');
        let piece = Piece::from_raw_chunks([a, b], true);
        let text = Text::new(&piece, true);
        let expected: Vec<u32> = text.chars(0..text.len_bytes()).expect("valid").collect();
        let mut cursor = text.cursor();
        let mut forward = Vec::with_capacity(expected.len());
        let mut pos = 0;
        while let Some((code, w)) = cursor.char_at(pos) {
            forward.push(code);
            pos += w;
        }
        assert_eq!(pos, text.len_bytes());
        assert_eq!(forward, expected);

        let mut backward = Vec::with_capacity(expected.len());
        while let Some((code, w)) = cursor.char_before(pos) {
            backward.push(code);
            pos -= w;
        }
        assert_eq!(pos, 0);
        backward.reverse();
        assert_eq!(backward, expected);
    }

    #[test]
    fn newline_after_and_before_cross_chunks_limits_and_raw() {
        let mut c0 = vec![b'a'; CHUNK_BYTES];
        c0[10] = b'\n';
        c0[CHUNK_BYTES - 5] = b'\n';
        let c1 = vec![b'b'; CHUNK_BYTES]; // no newlines
        let mut c2 = vec![b'c'; 64];
        c2[12] = b'\n';
        c2[50] = b'\n';
        let text = Text::new(&Piece::from_bytes_chunks([c0, c1, c2], true), true);
        let nl0 = 10;
        let nl1 = CHUNK_BYTES - 5;
        let nl2 = 2 * CHUNK_BYTES + 12;
        let nl3 = 2 * CHUNK_BYTES + 50;
        let end = text.len_bytes();

        assert_eq!(text.newline_after(0, end), Some(nl0));
        assert_eq!(text.newline_after(nl0, end), Some(nl0));
        assert_eq!(text.newline_after(nl0 + 1, end), Some(nl1));
        assert_eq!(text.newline_after(nl1 + 1, end), Some(nl2));
        assert_eq!(text.newline_after(nl1 + 1, nl2), None);
        assert_eq!(text.newline_after(nl1 + 1, nl2 + 1), Some(nl2));
        assert_eq!(text.newline_after(nl2 + 1, end), Some(nl3));
        assert_eq!(text.newline_after(nl3 + 1, end), None);

        assert_eq!(text.newline_before(end, 0), Some(nl3));
        assert_eq!(text.newline_before(nl3, 0), Some(nl2));
        assert_eq!(text.newline_before(nl2, 0), Some(nl1));
        assert_eq!(text.newline_before(nl2, nl1 + 1), None);
        assert_eq!(text.newline_before(nl2, nl1), Some(nl1));
        assert_eq!(text.newline_before(nl1, 0), Some(nl0));
        assert_eq!(text.newline_before(nl0, 0), None);

        let raw = Text::new(&Piece::from_raw_chunks([vec![0x80, b'\n', 0xFF, b'\n', b'x']], true), true);
        assert_eq!(raw.newline_after(0, raw.len_bytes()), Some(2));
        assert_eq!(raw.newline_after(3, raw.len_bytes()), Some(5));
        assert_eq!(raw.newline_before(raw.len_bytes(), 0), Some(5));
        assert_eq!(raw.newline_before(5, 0), Some(2));
        assert_eq!(raw.newline_before(2, 0), None);
    }

    #[test]
    fn read_cursor_and_block_index_bound_work_on_raw_and_split_chunks() {
        let mut raw = Vec::with_capacity(CHUNK_BYTES * 4);
        let mut s = 0x1234_5678u32;
        for _ in 0..CHUNK_BYTES * 4 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let b = (s >> 24) as u8;
            raw.push(if b == b'\n' { 0x0b } else { b });
        }
        let mut text = Text::new(&Piece::from_raw(raw.clone(), true), true);
        // Force unaligned split inside chunk 0 so block_base/block_origin are exercised.
        let cut_a = text.byte_of_char(700);
        let cut_b = text.byte_of_char(1_234);
        text.remove(cut_a..cut_b, false);
        text.insert(cut_a, &Piece::from_raw(vec![0x81, b'x', 0xFF], true));
        let expected_codes: Vec<u32> = text.chars(0..text.len_bytes()).expect("chars").collect();

        let mut cur = crate::ReadCursor::default();
        let before = cur.work();
        for (i, &want) in expected_codes.iter().enumerate() {
            assert_eq!(cur.char_at_char(&text, i), Some(want), "forward char {i}");
        }
        let fwd_work = cur.work();
        assert_eq!(fwd_work.scanned_bytes - before.scanned_bytes, 0);
        assert!(fwd_work.tree_steps - before.tree_steps <= 64);

        let before = cur.work();
        for (i, &want) in expected_codes.iter().enumerate().rev() {
            assert_eq!(cur.char_at_char(&text, i), Some(want), "backward char {i}");
        }
        let bwd_work = cur.work();
        assert_eq!(bwd_work.scanned_bytes - before.scanned_bytes, 0);

        // Random misses across the whole 128 KiB raw text must scan <= 512 B each.
        for k in 0..100 {
            let c = (k * 1_297) % expected_codes.len();
            let before = cur.work();
            let b = cur.byte_of_char(&text, c);
            assert!(
                cur.work().scanned_bytes - before.scanned_bytes <= 512,
                "random raw byte_of_char({c}) scanned {}",
                cur.work().scanned_bytes - before.scanned_bytes
            );
            assert_eq!(cur.char_of_byte(&text, b), Some(c));
        }
    }

    #[test]
    fn cursor_chunks_in_and_newlines_match_text() {
        use std::fmt::Write as _;
        let mut s = String::new();
        for i in 0..3_000 {
            writeln!(s, "line-{i:04}-αβγ-text").unwrap();
        }
        let text = Text::new(&Piece::plain(&s), true);
        let len = text.len_bytes();
        assert!(text.chunks(0..len).unwrap().count() >= 3);
        let mut cur = text.cursor();
        assert_eq!(cur.chunks_in(100..len).collect::<Vec<_>>(), text.chunks(100..len).unwrap().collect::<Vec<_>>());
        assert!(cur.chunks_in(len..len).next().is_none());
        for at in [0, 5, 100, CHUNK_BYTES - 3, CHUNK_BYTES, CHUNK_BYTES + 17, len - 1, len] {
            let at = if text.is_boundary(at) { at } else { text.byte_of_char(text.char_of_byte(at)) };
            assert_eq!(cur.newline_after(at, len), text.newline_after(at, len));
            assert_eq!(cur.newline_before(at, 0), text.newline_before(at, 0));
            let end = (at + 120).min(len);
            let end = if text.is_boundary(end) { end } else { text.byte_of_char(text.char_of_byte(end)) };
            assert_eq!(cur.chunks_in(at..end).collect::<Vec<_>>(), text.chunks(at..end).unwrap().collect::<Vec<_>>());
        }
        let long = Text::new(&Piece::plain(&format!("{}\n{}", "a".repeat(10_000), "b".repeat(10_000))), true);
        let mut lcur = long.cursor();
        assert_eq!((lcur.newline_after(0, long.len_bytes()), lcur.newline_before(long.len_bytes(), 0)), (Some(10_000), Some(10_000)));
    }

    #[test]
    fn repeated_paste_of_one_piece_stays_balanced() {
        let piece = Piece::plain(&"x".repeat(513));
        let mut text = Text::default();
        for _ in 0..4_096 {
            let at = text.len_bytes();
            text.insert(at, &piece);
        }
        assert_eq!(text.len_bytes(), 513 * 4_096);
        assert!(text.depth() < 60, "depth {}", text.depth());
    }
}
