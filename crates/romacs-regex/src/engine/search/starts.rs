//! Candidate starts in GNU search order. A scanner can reject a start,
//! but only the matcher decides a match, overflow or tentative horizon.

use super::{Search, StartAnchor, Stop, fastmap_force_disabled};
use crate::engine::pattern::{CompiledPattern, LiteralPrefilter, PREFILTER_MIN_BUILD_SPAN};
use crate::engine::scan::{FoldedScan, SparseAsciiFastmap};
use crate::engine::syntax_lead::{LeadMemo, SyntaxLead};
use crate::engine::translate::{
    AsciiPreimage, CaseTranslation, ascii_translated_leading_code,
    multibyte_translated_leading_code,
};
use memchr::memmem::FinderRev;
use regex_automata::Span;

impl Search<'_, '_> {
    pub(super) fn forward(&mut self, start: usize, anchor: StartAnchor) -> Option<Stop> {
        if start > self.last {
            return None;
        }
        match anchor {
            StartAnchor::Buffer => return if start == 0 { self.candidate(0) } else { None },
            StartAnchor::Line => return self.lines(start),
            StartAnchor::None => {}
        }
        let pattern = self.subject.pattern;
        let long = self.subject.text.len() - start >= PREFILTER_MIN_BUILD_SPAN;
        if !self.use_fastmap {
            if !fastmap_force_disabled() {
                let lead = if long {
                    pattern.syntax_lead()
                } else {
                    pattern.syntax_lead.get().and_then(Option::as_ref)
                };
                if let Some(lead) = lead {
                    return self.syntax(start, lead);
                }
            }
        } else if folds_exactly(pattern, self.subject.stop - start) {
            let literal = if long {
                pattern.literal_prefilter()
            } else {
                pattern.prefilter.get().and_then(Option::as_ref)
            };
            if let Some(prefilter) = literal {
                return self.literals(start, prefilter);
            }
            if let Some(scan) = ByteScan::new(pattern, long) {
                return self.bytes::<false>(start, scan);
            }
        }
        let text = self.subject.text;
        if self.use_fastmap
            && pattern.target_multibyte()
            && let Some(table) = pattern.translation()
        {
            return self.characters(start, |pos| folded_skip(pattern, table, text, pos));
        }
        let use_fastmap = self.use_fastmap;
        self.characters(start, |pos| skip(pattern, text, pos, use_fastmap))
    }

    pub(super) fn backward(&mut self, start: usize) -> Option<Stop> {
        let pattern = self.subject.pattern;
        let len = self.subject.text.len();
        if self.use_fastmap && start <= len && folds_exactly(pattern, start - self.last) {
            if pattern.translate.is_none()
                && let Some(finder) = pattern.backward_literal()
                && (!self.scratch.horizon || finder.needle().len() <= len - start)
            {
                return self.reverse_literal(start, finder);
            }
            let long = start - self.last >= PREFILTER_MIN_BUILD_SPAN;
            if let Some(scan) = ByteScan::new(pattern, long) {
                return self.bytes::<true>(start, scan);
            }
        }
        (self.last..=start).rev().find_map(|pos| {
            if skip(pattern, self.subject.text, pos, self.use_fastmap) == 0 {
                self.candidate(pos)
            } else {
                None
            }
        })
    }

    fn lines(&mut self, mut pos: usize) -> Option<Stop> {
        let text = self.subject.text;
        let pattern = self.subject.pattern;
        let mut at_start = pos == 0 || text[pos - 1] == b'\n';
        loop {
            let admitted = || {
                let Some(&byte) = text.get(pos) else {
                    return true;
                };
                let first = pattern
                    .translation()
                    .map_or(byte, |t| t.translate_byte(byte));
                pattern.fastmap[usize::from(first)]
            };
            if at_start
                && (!self.use_fastmap || admitted())
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
            pos += memchr::memchr(b'\n', &text[pos..self.last])? + 1;
            at_start = true;
        }
    }

    /// The table alone classifies plain text. At a syntax property
    /// the matcher must read the character's position-dependent syntax.
    fn syntax(&mut self, mut pos: usize, lead: &SyntaxLead) -> Option<Stop> {
        let subject = self.subject;
        let text = subject.text;
        let multibyte = subject.pattern.target_multibyte();
        let mut memo = LeadMemo::new();
        let mut plain_until = 0;
        while pos <= self.last {
            if pos < text.len() {
                if pos >= plain_until {
                    plain_until = subject.syntax.plain_syntax_until(pos);
                }
                if pos < plain_until {
                    let hi = plain_until.min(text.len()).min(self.last + 1);
                    let admitted = text[pos..hi]
                        .iter()
                        .position(|&b| lead.admits(b, multibyte, &mut memo, subject.syntax));
                    let Some(index) = admitted else {
                        pos = hi;
                        continue;
                    };
                    pos += index;
                } else if multibyte && continuation(text[pos]) {
                    pos += 1;
                    continue;
                }
            }
            if let Some(stop) = self.candidate(pos) {
                return Some(stop);
            }
            pos += 1;
        }
        None
    }

    fn literals(&mut self, start: usize, prefilter: &LiteralPrefilter) -> Option<Stop> {
        let text = self.subject.text;
        let offset = prefilter.offset;
        // A shorter, complete needle must not outrank an earlier needle
        // cut short by the horizon. Examine that entire suffix in order.
        let tail = if self.scratch.horizon {
            let overlap = offset.saturating_add(prefilter.max_len.saturating_sub(1));
            self.subject.stop.saturating_sub(overlap).max(start)
        } else {
            self.last + 1
        };
        let mut window = Span {
            start: start.saturating_add(offset).min(text.len()),
            end: (self.last + 1).min(text.len()),
        };
        while window.start <= window.end {
            let Some(hit) = prefilter.pf.find(text, window) else {
                break;
            };
            let pos = hit.start.saturating_sub(offset);
            if pos >= tail {
                break;
            }
            window.start = hit.start + 1;
            if pos >= start
                && !self.inside_char(pos)
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
        }
        (tail..=self.last).find_map(|pos| {
            let pattern = self.subject.pattern;
            let byte = text[pos];
            let admitted = match pattern.translation() {
                None => pattern.fastmap[usize::from(byte)],
                Some(table) if byte.is_ascii() => {
                    pattern.fastmap[usize::from(table.translate_byte(byte))]
                }
                Some(_) => true,
            };
            if admitted && !self.inside_char(pos) {
                self.candidate(pos)
            } else {
                None
            }
        })
    }

    fn reverse_literal(&mut self, start: usize, finder: &FinderRev<'_>) -> Option<Stop> {
        let width = finder.needle().len();
        let mut upper = if self.scratch.horizon {
            start + width
        } else {
            start
        };
        loop {
            let pos = self.last + finder.rfind(&self.subject.text[self.last..upper])?;
            if let Some(stop) = self.candidate(pos) {
                return Some(stop);
            }
            // Keep overlapping occurrences.
            upper = pos + width - 1;
        }
    }

    fn bytes<const REVERSE: bool>(&mut self, start: usize, scan: ByteScan<'_>) -> Option<Stop> {
        let text = self.subject.text;
        let (mut lo, last) = if REVERSE {
            (self.last, start)
        } else {
            (start, self.last)
        };
        let mut hi = (last + 1).min(text.len());
        if REVERSE
            && last == text.len()
            && let Some(stop) = self.candidate(last)
        {
            return Some(stop);
        }
        while lo < hi {
            let Some(relative) = scan.find::<REVERSE>(&text[lo..hi]) else {
                break;
            };
            let pos = lo + relative;
            if !self.inside_char(pos)
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
            if REVERSE {
                hi = pos;
            } else {
                lo = pos + 1;
            }
        }
        if !REVERSE && last == text.len() {
            self.candidate(last)
        } else {
            None
        }
    }

    #[inline]
    fn characters(&mut self, mut pos: usize, width: impl Fn(usize) -> usize) -> Option<Stop> {
        let last = self.last;
        while pos <= last {
            let skip = width(pos);
            if skip == 0
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
            pos += skip.max(1);
        }
        None
    }

    #[inline]
    fn inside_char(&self, pos: usize) -> bool {
        self.subject.pattern.target_multibyte()
            && self.subject.text.get(pos).is_some_and(|&b| continuation(b))
    }
}

/// Zero admits a candidate. A nonzero result gives the number of bytes
/// the forward scanner may pass without testing another start.
#[inline]
fn skip(pattern: &CompiledPattern, text: &[u8], pos: usize, use_fastmap: bool) -> usize {
    let Some(&byte) = text.get(pos) else {
        return 0;
    };
    if !use_fastmap {
        return usize::from(pattern.target_multibyte() && continuation(byte));
    }
    match pattern.translation() {
        Some(table) if pattern.target_multibyte() => folded_skip(pattern, table, text, pos),
        Some(table) => usize::from(!pattern.fastmap[usize::from(table.translate_byte(byte))]),
        None => usize::from(
            (pattern.target_multibyte() && continuation(byte))
                || !pattern.fastmap[usize::from(byte)],
        ),
    }
}

/// A translated multibyte candidate must be checked by the leading
/// code of its translation. ASCII and continuation bytes cost one step.
#[inline]
fn folded_skip(
    pattern: &CompiledPattern,
    table: &CaseTranslation,
    text: &[u8],
    pos: usize,
) -> usize {
    let Some(&byte) = text.get(pos) else {
        return 0;
    };
    if byte.is_ascii() {
        return usize::from(
            !pattern.fastmap_translated[ascii_translated_leading_code(table, byte)],
        );
    }
    if continuation(byte) {
        return 1;
    }
    let (lead, width) = multibyte_translated_leading_code(table, text, pos);
    if pattern.fastmap_translated[lead] {
        0
    } else {
        width
    }
}

fn folds_exactly(pattern: &CompiledPattern, span: usize) -> bool {
    pattern
        .translation()
        .is_none_or(|t| t.ascii_preimage_for_span(span) == AsciiPreimage::AsciiOnly)
}

#[inline]
fn continuation(byte: u8) -> bool {
    (byte & 0xC0) == 0x80
}

/// A byte-only scan can use the same fastmap in either direction.
#[derive(Clone, Copy)]
enum ByteScan<'a> {
    Sparse(SparseAsciiFastmap),
    Table(&'a [bool; 256]),
}

impl<'a> ByteScan<'a> {
    fn new(pattern: &'a CompiledPattern, long: bool) -> Option<Self> {
        let Some(table) = pattern.translation() else {
            return Some(
                pattern
                    .sparse_ascii_fastmap()
                    .map_or(Self::Table(&pattern.fastmap), Self::Sparse),
            );
        };
        match pattern.folded_scan(table, long)? {
            FoldedScan::Sparse(bytes) => Some(Self::Sparse(*bytes)),
            FoldedScan::Table(accept) => Some(Self::Table(accept)),
            FoldedScan::PerChar => None,
        }
    }

    #[inline]
    fn find<const REVERSE: bool>(&self, text: &[u8]) -> Option<usize> {
        match *self {
            Self::Sparse(SparseAsciiFastmap::One(a)) => {
                if REVERSE {
                    memchr::memrchr(a, text)
                } else {
                    memchr::memchr(a, text)
                }
            }
            Self::Sparse(SparseAsciiFastmap::Two(a, b)) => {
                if REVERSE {
                    memchr::memrchr2(a, b, text)
                } else {
                    memchr::memchr2(a, b, text)
                }
            }
            Self::Sparse(SparseAsciiFastmap::Three(a, b, c)) => {
                if REVERSE {
                    memchr::memrchr3(a, b, c, text)
                } else {
                    memchr::memchr3(a, b, c, text)
                }
            }
            Self::Table(accept) => {
                let admitted = |&b: &u8| accept[usize::from(b)];
                if REVERSE {
                    text.iter().rposition(admitted)
                } else {
                    text.iter().position(admitted)
                }
            }
        }
    }
}
