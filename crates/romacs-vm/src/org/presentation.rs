//! Spans Org's built-in display decorates: complete blocks, document info
//! keywords and the zeroth-section property drawer.  The fontifier reports
//! them from the elements it already parsed, so Lisp never searches again.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::elements::{line_bounds, parse_block_open, skip_indent};

/// One display span in absolute buffer byte offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PresentationSpan {
    /// A block closed by its `#+end_` line; the fields are the arguments of
    /// Lisp `org--fontify-block-end`.
    Block {
        name: Range<usize>,
        begin: usize,
        head_end: usize,
        lang: Option<Range<usize>>,
        body: usize,
        close: usize,
        end: usize,
    },
    /// `#+title:`, `#+subtitle:`, `#+author:`, `#+email:` or `#+date:`:
    /// `hash` is its `#` and `value` the first byte of its value.
    Info { key: Range<usize>, hash: usize, value: usize },
    /// The zeroth section's `:PROPERTIES:` drawer: `open` is the opening
    /// token and `line_end` the end of its line.
    Properties { open: Range<usize>, line_end: usize },
}

impl PresentationSpan {
    /// The first byte the span covers.
    pub(crate) const fn begin(&self) -> usize {
        match self {
            Self::Block { begin, .. } => *begin,
            Self::Info { hash, .. } => *hash,
            Self::Properties { open, .. } => open.start,
        }
    }
}

/// The line of `bytes` (whose byte 0 is buffer offset `base`) starting at
/// absolute `begin`, with its relative end and next-line start.
fn line_at(bytes: &[u8], base: usize, begin: usize) -> Option<(&[u8], usize)> {
    let rel = begin.checked_sub(base).filter(|&rel| rel <= bytes.len())?;
    let (end, next) = line_bounds(bytes, rel);
    Some((&bytes[rel..end], next))
}

/// Describe the block whose `#+begin_` line starts at `begin` and whose
/// `#+end_` line starts at `close` and ends at `end`.  `None` for a
/// dynamic block.
pub(super) fn block_span(bytes: &[u8], base: usize, begin: usize, close: usize, end: usize) -> Option<PresentationSpan> {
    let (line, next) = line_at(bytes, base, begin)?;
    let (_, name, rest) = parse_block_open(line)?;
    if name.is_empty() {
        return None;
    }
    let name_start = begin + skip_indent(line) + b"#+begin_".len();
    let head_end = name_start + name.len();
    let lang_off = skip_indent(rest);
    let word = &rest[lang_off..];
    let lang_len = word.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(word.len());
    let lang_start = head_end + lang_off;
    Some(PresentationSpan::Block {
        name: name_start..head_end,
        begin,
        head_end,
        lang: (lang_len > 0).then_some(lang_start..lang_start + lang_len),
        body: base + next,
        close,
        end,
    })
}

/// Describe the property drawer whose opening line starts at `begin`.
pub(super) fn properties_span(bytes: &[u8], base: usize, begin: usize) -> Option<PresentationSpan> {
    let (line, _) = line_at(bytes, base, begin)?;
    let colon = skip_indent(line);
    let close = colon + 1 + memchr::memchr(b':', line.get(colon + 1..)?)?;
    Some(PresentationSpan::Properties { open: (begin + colon)..(begin + close + 1), line_end: begin + line.len() })
}
