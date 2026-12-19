//! Immutable insertion payloads, their inline representation, and conversion
//! of the payload and its property boundaries to the destination buffer.
use super::Text;
use crate::chunk::{
    CHUNK_BYTES, Chunk, Codes, Encoding, ScanMode, TextSummary, append_expanded,
    chunks_from_raw_iter, chunks_from_string, count_internal_metrics, count_raw_metrics,
    scan_owned_chunks,
};
use crate::internal::Unheld;
use crate::ops::Insert;
use crate::tree::{CumulativeSummary, Item, Tree};
use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Weak};

/// Maximum raw byte length stored inline in a [`Piece`] without heap allocation.
const INLINE_MAX: usize = 32;

#[derive(Clone)]
pub(crate) enum PieceData {
    Inline {
        buf: [u8; INLINE_MAX],
        len: u8,
        enc: Encoding,
    },
    Chunks(Arc<[Chunk]>),
}

fn inline_bytes(bytes: &[u8]) -> ([u8; INLINE_MAX], u8) {
    let mut buf = [0; INLINE_MAX];
    buf[..bytes.len()].copy_from_slice(bytes);
    let Ok(len) = u8::try_from(bytes.len()) else {
        unreachable!("fits the inline buffer")
    };
    (buf, len)
}

/// An immutable text payload: small payloads (`<= 32` bytes) live inline with
/// zero heap allocations; larger payloads are a list of bounded shared chunks.
/// Cloning is O(1); every insertion into a [`Text`] builds fresh treap priorities.
#[derive(Clone)]
pub struct Piece {
    pub(crate) data: PieceData,
    pub(crate) summary: TextSummary,
    pub(crate) multibyte: bool,
}

impl Default for Piece {
    fn default() -> Self {
        Self::empty(true)
    }
}

impl fmt::Debug for Piece {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Piece")
            .field("len", &self.len())
            .field("chars", &self.len_chars())
            .field("multibyte", &self.multibyte)
            .finish_non_exhaustive()
    }
}

impl PartialEq for Piece {
    fn eq(&self, other: &Self) -> bool {
        self.multibyte == other.multibyte
            && self.len() == other.len()
            && self.len_chars() == other.len_chars()
            && self.to_internal().as_ref() == other.to_internal().as_ref()
    }
}

impl Eq for Piece {}

impl Piece {
    pub(crate) fn empty(multibyte: bool) -> Self {
        Self {
            data: PieceData::Inline {
                buf: [0; INLINE_MAX],
                len: 0,
                enc: Encoding::Internal { utf8: true },
            },
            summary: TextSummary::default(),
            multibyte,
        }
    }

    fn inline_utf8(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self::empty(true);
        }
        let (buf, len) = inline_bytes(bytes);
        let (chars, newlines) = count_internal_metrics(bytes);
        let enc = Encoding::Internal { utf8: true };
        Self {
            data: PieceData::Inline { buf, len, enc },
            summary: enc.summary(bytes.len(), chars, newlines, 0, crate::chunk::non_printable(bytes), crate::chunk::unproved(bytes)),
            multibyte: true,
        }
    }

    pub(crate) fn inline_raw(bytes: &[u8], multibyte: bool) -> Self {
        if bytes.is_empty() {
            return Self::empty(multibyte);
        }
        let (buf, len) = inline_bytes(bytes);
        let (high, newlines) = count_raw_metrics(bytes);
        let enc = Encoding::raw(multibyte, high);
        Self {
            data: PieceData::Inline { buf, len, enc },
            summary: enc.summary(bytes.len(), bytes.len(), newlines, high, crate::chunk::non_printable(bytes), crate::chunk::unproved(bytes)),
            multibyte,
        }
    }

    pub(crate) fn from_chunks(chunks: Vec<Chunk>, multibyte: bool) -> Self {
        if chunks.is_empty() {
            return Self::empty(multibyte);
        }
        let summary = chunks
            .iter()
            .fold(TextSummary::default(), |acc, c| acc.add(&c.summary()));
        Self {
            data: PieceData::Chunks(Arc::from(chunks)),
            summary,
            multibyte,
        }
    }

    /// Plain Unicode text.
    #[must_use]
    pub fn plain(text: &str) -> Self {
        if text.len() <= INLINE_MAX {
            return Self::inline_utf8(text.as_bytes());
        }
        Self::from_string(text.to_owned())
    }

    /// Owned UTF-8 text (zero copy when `<= 32 KiB`, bounded chunks otherwise).
    #[must_use]
    pub fn from_string(text: String) -> Self {
        Self::from_chunks(chunks_from_string(text), true)
    }

    /// Sequence of chunk-sized raw byte buffers (zero copy for each `<= 32 KiB` buffer).
    #[must_use]
    pub fn from_raw_chunks(chunks: impl IntoIterator<Item = Vec<u8>>, multibyte: bool) -> Self {
        Self::from_chunks(chunks_from_raw_iter(chunks, multibyte), multibyte)
    }

    /// Sequence of chunk-sized GNU internal byte buffers (zero copy for each
    /// `<= 32 KiB` buffer, with a bounded cross-chunk carry).
    ///
    /// # Errors
    /// `Unheld` for a five-byte character or bytes that are not internal form.
    pub fn from_internal_chunks(chunks: impl IntoIterator<Item = Vec<u8>>) -> Result<Self, Unheld> {
        Ok(Self::from_chunks(
            scan_owned_chunks(chunks, ScanMode::Internal)?,
            true,
        ))
    }

    /// Sequence of chunk-sized buffers: UTF-8/raw mixed when `multibyte`,
    /// unibyte raw otherwise (zero copy for each `<= 32 KiB` buffer).
    #[must_use]
    pub fn from_bytes_chunks(chunks: impl IntoIterator<Item = Vec<u8>>, multibyte: bool) -> Self {
        if multibyte {
            let chunks = scan_owned_chunks(chunks, ScanMode::Mixed).unwrap_or_default();
            Self::from_chunks(chunks, true)
        } else {
            Self::from_raw_chunks(chunks, false)
        }
    }

    /// Owned raw bytes (copied once into bounded `<= 32 KiB` chunk buffers when larger).
    #[must_use]
    pub fn from_raw(bytes: Vec<u8>, multibyte: bool) -> Self {
        Self::from_raw_chunks([bytes], multibyte)
    }

    /// Owned bytes: UTF-8/raw mixed when `multibyte`, unibyte raw otherwise.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>, multibyte: bool) -> Self {
        Self::from_bytes_chunks([bytes], multibyte)
    }

    /// Owned GNU internal multibyte bytes.
    ///
    /// # Errors
    /// `Unheld` for a five-byte character or bytes that are not internal form.
    pub fn from_internal(bytes: Vec<u8>) -> Result<Self, Unheld> {
        Self::from_internal_chunks([bytes])
    }

    /// GNU internal multibyte bytes.
    ///
    /// # Errors
    /// `Unheld` for text a buffer cannot hold.
    pub fn internal(bytes: &[u8]) -> Result<Self, Unheld> {
        if bytes.len() <= INLINE_MAX && simdutf8::basic::from_utf8(bytes).is_ok() {
            return Ok(Self::inline_utf8(bytes));
        }
        Self::from_internal(bytes.to_vec())
    }

    /// Unibyte octets: every byte has GNU width 1.
    #[must_use]
    pub fn octets(octets: &[u8]) -> Self {
        if octets.len() <= INLINE_MAX {
            return Self::inline_raw(octets, false);
        }
        Self::from_raw(octets.to_vec(), false)
    }

    /// Multibyte raw octets: bytes `>= 0x80` have GNU width 2 (`#x3FFF00 + b`).
    #[must_use]
    pub fn raw_multibyte(octets: &[u8]) -> Self {
        if octets.len() <= INLINE_MAX {
            return Self::inline_raw(octets, true);
        }
        Self::from_raw(octets.to_vec(), true)
    }

    /// GNU byte length of the piece.
    #[must_use]
    pub fn len(&self) -> usize {
        self.summary.bytes
    }

    /// Character count of the piece.
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.summary.chars
    }

    /// Whether the piece holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.summary.bytes == 0
    }

    /// Whether the piece carries any raw (non-UTF-8) bytes.
    #[must_use]
    pub fn has_raw(&self) -> bool {
        self.summary.has_raw()
    }

    /// Weak handles to each chunk's backing allocation, for retention tests.
    #[must_use]
    pub fn weak_backings(&self) -> Vec<Weak<dyn Any + Send + Sync>> {
        match &self.data {
            PieceData::Inline { .. } => Vec::new(),
            PieceData::Chunks(chunks) => chunks
                .iter()
                .map(|c| Arc::downgrade(&c.buf) as Weak<dyn Any + Send + Sync>)
                .collect(),
        }
    }

    /// GNU's internal byte form of the piece.
    #[must_use]
    pub fn to_internal(&self) -> Cow<'_, [u8]> {
        if self.is_empty() {
            return Cow::Borrowed(&[]);
        }
        match &self.data {
            PieceData::Inline { buf, len, enc } => {
                let raw = &buf[..usize::from(*len)];
                if *enc != (Encoding::Raw { multibyte: true }) {
                    return Cow::Borrowed(raw);
                }
                let mut out = Vec::with_capacity(self.len());
                append_expanded(raw, self.len(), &mut out);
                Cow::Owned(out)
            }
            PieceData::Chunks(chunks) => {
                if let [only] = chunks.as_ref()
                    && let Some(bytes) = only.internal_bytes()
                {
                    return Cow::Borrowed(bytes);
                }
                let mut out = Vec::with_capacity(self.len());
                for c in chunks.iter() {
                    c.append_internal(0..c.gnu_len(), &mut out);
                }
                Cow::Owned(out)
            }
        }
    }

    pub(super) fn needs_lower(&self, multibyte: bool) -> bool {
        self.multibyte != multibyte && self.summary.non_ascii()
    }

    /// Cross-mode insert converts octets above ASCII to GNU byte8 characters
    /// and multibyte characters to their low octet, including verbatim codes.
    pub(super) fn lower(&self, multibyte: bool) -> Self {
        debug_assert!(self.needs_lower(multibyte));
        match &self.data {
            PieceData::Inline { buf, len, enc } => {
                let raw = &buf[..usize::from(*len)];
                if multibyte {
                    return Self::inline_raw(raw, true);
                }
                let mut bytes = [0; INLINE_MAX];
                for (out, code) in bytes.iter_mut().zip(Codes::new(*enc, raw)) {
                    *out = code.to_le_bytes()[0];
                }
                Self::inline_raw(&bytes[..self.len_chars()], false)
            }
            PieceData::Chunks(chunks) if multibyte => {
                let mapped = chunks.iter().map(|c| c.with_raw_multibyte(true)).collect();
                Self::from_chunks(mapped, true)
            }
            PieceData::Chunks(chunks) => {
                let mut octets = chunks
                    .iter()
                    .flat_map(|c| Codes::new(c.enc, c.raw_slice()))
                    .map(|code| code.to_le_bytes()[0]);
                let len = self.len_chars();
                let buffers = (0..len.div_ceil(CHUNK_BYTES)).map(|_| {
                    let mut buf = Vec::with_capacity(len.min(CHUNK_BYTES));
                    buf.extend(octets.by_ref().take(CHUNK_BYTES));
                    buf
                });
                Self::from_raw_chunks(buffers, false)
            }
        }
    }

    /// Build a fresh-priority treap sharing this piece's bounded chunk backings.
    pub(super) fn to_tree(&self) -> Tree<Chunk> {
        if self.is_empty() {
            return Tree::default();
        }
        match &self.data {
            PieceData::Inline { buf, len, enc } => {
                // Leave room for successive keystrokes in a new inline insertion.
                let chunk = Chunk::fresh(&buf[..usize::from(*len)], *enc, self.summary, 256);
                Tree::from_items([chunk])
            }
            PieceData::Chunks(chunks) => Tree::from_items(chunks.iter().cloned()),
        }
    }
}

pub(crate) fn lower_piece(piece: &mut Piece, multibyte: bool) {
    if piece.needs_lower(multibyte) {
        *piece = piece.lower(multibyte);
    } else {
        piece.multibyte = multibyte;
    }
}

/// Convert the property runs along with their text before applying or logging
/// the insertion. Unibyte offsets are character counts, so the multibyte
/// side alone needs an index.
pub(crate) fn lower_insert<V: Clone>(ins: &mut Insert<V>, multibyte: bool) {
    if !ins.piece.needs_lower(multibyte) {
        ins.piece.multibyte = multibyte;
        return;
    }
    let piece = ins.piece.lower(multibyte);
    if !ins.props.is_empty()
        && ins.props.iter().map(|(len, _)| len).sum::<usize>() == ins.piece.len()
    {
        let indexed = Text::new(if multibyte { &piece } else { &ins.piece }, true);
        let mut remapped = Vec::with_capacity(ins.props.len());
        let (mut src, mut prev) = (0, 0);
        for (len, set) in ins.props.iter() {
            src += len;
            let dst = if multibyte {
                indexed.byte_of_char(src)
            } else {
                indexed.char_of_byte(src)
            };
            if dst > prev {
                remapped.push((dst - prev, set.clone()));
                prev = dst;
            }
        }
        ins.props = remapped.into();
    }
    ins.piece = piece;
}
