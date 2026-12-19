//! Turn bounded input buffers into homogeneous runs. A character can span
//! inputs, so only a trailing partial sequence crosses a buffer boundary.
use super::{CHUNK_BYTES, Chunk, Encoding, SharedBuf};
use crate::internal::{self, BYTE8_OFFSET, Unheld};
use std::sync::Arc;

/// Position mapper passed into [`scan_sources`] during `Recode::Decode`.
pub(crate) struct Mapper<'a> {
    wanted: &'a [usize],
    out: Vec<usize>,
    old: usize,
    new: usize,
}

impl<'a> Mapper<'a> {
    pub(crate) fn new(wanted: &'a [usize]) -> Self {
        Self {
            wanted,
            out: Vec::with_capacity(wanted.len()),
            old: 0,
            new: 0,
        }
    }

    fn unit(&mut self, old: usize, new: usize) {
        let end = self.old + old;
        while let Some(&p) = self.wanted.get(self.out.len())
            && p < end
        {
            self.out.push(if p <= self.old {
                self.new
            } else {
                self.new + new
            });
        }
        (self.old, self.new) = (end, self.new + new);
    }

    fn has_none_inside(&self, len: usize) -> bool {
        self.wanted
            .get(self.out.len())
            .is_none_or(|&p| p >= self.old + len)
    }

    pub(crate) fn finish(mut self) -> Vec<usize> {
        let (old, new) = (self.old, self.new);
        let rest = self.wanted[self.out.len()..]
            .iter()
            .map(|p| new + (p - old));
        self.out.extend(rest);
        self.out
    }
}

/// Scanning rule for the shared bounded-carry ingest/decode pipeline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanMode {
    Internal,
    Mixed,
    Decode,
}

/// Cut an owned `String` into bounded `<= CHUNK_BYTES` `Internal { utf8: true }` chunks.
pub(crate) fn chunks_from_string(s: String) -> Vec<Chunk> {
    if s.is_empty() {
        return Vec::new();
    }
    if s.len() <= CHUNK_BYTES {
        let len = s.len();
        return vec![Chunk::new_internal(Arc::new(s.into_bytes()), 0, len, true)];
    }
    let mut out = Vec::with_capacity(s.len().div_ceil(CHUNK_BYTES));
    let mut at = 0;
    while at < s.len() {
        let cut = s.floor_char_boundary(at + CHUNK_BYTES);
        let part = s.as_bytes()[at..cut].to_vec();
        let len = part.len();
        out.push(Chunk::new_internal(Arc::new(part), 0, len, true));
        at = cut;
    }
    out
}

/// Keep an owned buffer intact when it fits. A view of a larger allocation
/// would let one surviving byte pin the entire input.
fn bounded_sources(
    chunks: impl IntoIterator<Item = Vec<u8>>,
) -> impl Iterator<Item = (SharedBuf, usize, usize)> {
    chunks.into_iter().flat_map(|mut bytes| {
        let count = bytes.len().div_ceil(CHUNK_BYTES);
        (0..count).map(move |i| {
            let part = if count == 1 {
                std::mem::take(&mut bytes)
            } else {
                let start = i * CHUNK_BYTES;
                bytes[start..(start + CHUNK_BYTES).min(bytes.len())].to_vec()
            };
            let len = part.len();
            (Arc::new(part), 0, len)
        })
    })
}

pub(crate) fn chunks_from_raw_iter(
    chunks: impl IntoIterator<Item = Vec<u8>>,
    multibyte: bool,
) -> Vec<Chunk> {
    bounded_sources(chunks)
        .map(|(buf, start, end)| Chunk::new_raw(buf, start, end, multibyte))
        .collect()
}

pub(crate) fn scan_owned_chunks(
    chunks: impl IntoIterator<Item = Vec<u8>>,
    mode: ScanMode,
) -> Result<Vec<Chunk>, Unheld> {
    scan_sources(bounded_sources(chunks), mode, None)
}

/// Shared bounded-carry scanner over `(SharedBuf, start, end)` slices (each `<= CHUNK_BYTES`).
pub(crate) fn scan_sources(
    sources: impl IntoIterator<Item = (SharedBuf, usize, usize)>,
    mode: ScanMode,
    map: Option<&mut Mapper<'_>>,
) -> Result<Vec<Chunk>, Unheld> {
    let mut scanner = Scanner {
        mode,
        carry: Vec::new(),
        chars: 0,
        map,
        out: Vec::new(),
    };
    for (buf, start, end) in sources {
        if start < end {
            scanner.feed(&buf, start, end)?;
        }
    }
    scanner.flush_carry()?;
    Ok(scanner.out)
}

struct Scanner<'a, 'm> {
    mode: ScanMode,
    carry: Vec<u8>,
    chars: usize,
    map: Option<&'a mut Mapper<'m>>,
    out: Vec<Chunk>,
}

impl Scanner<'_, '_> {
    fn flush_carry(&mut self) -> Result<(), Unheld> {
        if self.carry.is_empty() {
            return Ok(());
        }
        let bytes = Arc::new(std::mem::take(&mut self.carry));
        self.scan_slice(&bytes, 0, bytes.len())
    }

    fn feed(&mut self, buf: &SharedBuf, mut start: usize, end: usize) -> Result<(), Unheld> {
        if !self.carry.is_empty() {
            while start < end && self.carry.len() < 5 && (buf[start] & 0xC0) == 0x80 {
                self.carry.push(buf[start]);
                start += 1;
            }
            if start == end && trailing_incomplete(&self.carry) == self.carry.len() {
                return Ok(());
            }
            self.flush_carry()?;
        }
        let body_end = end - trailing_incomplete(&buf[start..end]);
        self.carry.extend_from_slice(&buf[body_end..end]);
        if start < body_end {
            self.scan_slice(buf, start, body_end)?;
        }
        Ok(())
    }

    fn scan_slice(&mut self, buf: &SharedBuf, start: usize, end: usize) -> Result<(), Unheld> {
        let slice = &buf[start..end];
        let can_fast = self
            .map
            .as_deref()
            .is_none_or(|m| m.has_none_inside(slice.len()));
        if can_fast && simdutf8::basic::from_utf8(slice).is_ok() {
            let chunk = Chunk::new_internal(buf.clone(), start, end, true);
            self.chars += chunk.chars;
            if let Some(m) = self.map.as_deref_mut() {
                m.old += slice.len();
                m.new += slice.len();
            }
            self.out.push(chunk);
            return Ok(());
        }
        self.scan_runs(buf, start, end)
    }

    fn scan_runs(&mut self, buf: &SharedBuf, start: usize, end: usize) -> Result<(), Unheld> {
        let (mut at, mut run_start) = (start, start);
        let mut encoding = None;
        let mut raw = Vec::new();
        while at < end {
            let (enc, width, octet) = self.mode.step(&buf[at..end], self.chars)?;
            if let Some(prev) = encoding && prev != enc {
                self.out.push(run(buf, prev, run_start, at, &mut raw));
                run_start = at;
            }
            encoding = Some(enc);
            if let Some(b) = octet {
                raw.push(b);
            }
            if let Some(map) = self.map.as_deref_mut() {
                let gnu = if matches!(enc, Encoding::Raw { .. }) { 2 } else { width };
                map.unit(width, gnu);
            }
            at += width;
            self.chars += 1;
        }
        if let Some(enc) = encoding {
            self.out.push(run(buf, enc, run_start, end, &mut raw));
        }
        Ok(())
    }
}

/// Trailing bytes (`0..=4`) at the end of `bytes` that form an incomplete sequence.
fn trailing_incomplete(bytes: &[u8]) -> usize {
    let len = bytes.len();
    if len == 0 || bytes[len - 1] < 0x80 {
        return 0;
    }
    let lo = len.saturating_sub(4);
    let mut pos = len - 1;
    while pos > lo && (bytes[pos] & 0xC0) == 0x80 {
        pos -= 1;
    }
    let expected = match bytes[pos] {
        0xC0..0xE0 => 2,
        0xE0..0xF0 => 3,
        0xF0..0xF8 => 4,
        0xF8 => 5,
        _ => 1,
    };
    let rem = len - pos;
    if rem < expected && bytes[pos + 1..].iter().all(|&b| (b & 0xC0) == 0x80) {
        rem
    } else {
        0
    }
}

fn run(buf: &SharedBuf, enc: Encoding, start: usize, end: usize, raw: &mut Vec<u8>) -> Chunk {
    match enc {
        Encoding::Internal { utf8 } => Chunk::new_internal(buf.clone(), start, end, utf8),
        Encoding::Raw { multibyte } if raw.is_empty() => Chunk::new_raw(buf.clone(), start, end, multibyte),
        Encoding::Raw { .. } => {
            let owned = std::mem::take(raw);
            let len = owned.len();
            Chunk::new_raw(Arc::new(owned), 0, len, true)
        }
    }
}

impl ScanMode {
    /// The run encoding, input width, and recovered octet for GNU byte8 pairs.
    fn step(self, rest: &[u8], chars: usize) -> Result<(Encoding, usize, Option<u8>), Unheld> {
        if self == Self::Internal {
            return internal_step(rest, chars);
        }
        let width = internal::sequence_len(rest);
        if width == 0 {
            return Ok((Encoding::Raw { multibyte: true }, 1, None));
        }
        if self == Self::Decode && width == 5 {
            let code = internal::decode(rest).map_or(0, |(c, _)| c);
            return Err(Unheld::FiveByte { code, chars });
        }
        let utf8 = width == 1 || if self == Self::Mixed {
            simdutf8::basic::from_utf8(&rest[..width]).is_ok()
        } else {
            internal::decode(rest).is_some_and(|(c, _)| char::from_u32(c).is_some())
        };
        if self == Self::Mixed && !utf8 {
            Ok((Encoding::Raw { multibyte: true }, 1, None))
        } else {
            Ok((Encoding::Internal { utf8 }, width, None))
        }
    }
}

fn internal_step(rest: &[u8], chars: usize) -> Result<(Encoding, usize, Option<u8>), Unheld> {
    let (code, w) = internal::decode(rest).ok_or(Unheld::Malformed)?;
    if char::from_u32(code).is_some() {
        simdutf8::basic::from_utf8(&rest[..w]).map_err(|_| Unheld::Malformed)?;
        Ok((Encoding::Internal { utf8: true }, w, None))
    } else if w == 2 && code > 0x3F_FF7F {
        let raw = u8::try_from(code - BYTE8_OFFSET).map_err(|_| Unheld::Malformed)?;
        Ok((Encoding::Raw { multibyte: true }, w, Some(raw)))
    } else if (w == 3 && (0xD800..=0xDFFF).contains(&code))
        || (w == 4 && (0x11_0000..=0x1F_FFFF).contains(&code))
    {
        Ok((Encoding::Internal { utf8: false }, w, None))
    } else if w == 5 && (0x20_0000..=0x3F_FF7F).contains(&code) {
        Err(Unheld::FiveByte { code, chars })
    } else {
        Err(Unheld::Malformed)
    }
}
