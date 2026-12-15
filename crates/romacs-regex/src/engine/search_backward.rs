//! Candidate starts from right to left, sharing the forward search's
//! matcher, fastmap, syntax leads and work budget.

use super::starts::{ByteScan, folds_exactly, skip, syntax_lead_scan};
use super::{Search, StartAnchor, Stop};
use crate::engine::pattern::PREFILTER_MIN_BUILD_SPAN;
use crate::engine::scan::SparseAsciiFastmap;
use crate::engine::syntax_lead::{LeadMemo, SyntaxLead};
use memchr::memmem::FinderRev;

impl Search<'_, '_> {
    pub(super) fn backward(&mut self, start: usize, anchor: StartAnchor) -> Option<Stop> {
        if anchor == StartAnchor::Buffer {
            return if self.last == 0 {
                self.candidate(0)
            } else {
                None
            };
        }
        let subject = self.subject;
        let pattern = subject.pattern;
        let text = subject.text;
        let long = start - self.last >= PREFILTER_MIN_BUILD_SPAN;
        if self.use_fastmap && folds_exactly(pattern, start - self.last) {
            if anchor == StartAnchor::None
                && pattern.translate.is_none()
                && let Some(finder) = pattern.backward_literal()
                && (!self.scratch.horizon || finder.needle().len() <= text.len() - start)
            {
                return self.reverse_literal(start, finder);
            }
            if let Some(scan) = ByteScan::new(pattern, long) {
                if anchor == StartAnchor::None {
                    return self.bytes::<true>(start, scan);
                }
                if let ByteScan::Sparse(SparseAsciiFastmap::One(byte)) = scan
                    && byte != b'\n'
                {
                    return self.backward_line_byte(start, byte);
                }
            }
        }
        self.backward_characters(start, anchor, long)
    }

    fn reverse_literal(&mut self, start: usize, finder: &FinderRev<'_>) -> Option<Stop> {
        let width = finder.needle().len();
        let mut upper = start.saturating_add(width).min(self.subject.stop);
        loop {
            let pos = self.last + finder.rfind(&self.subject.text[self.last..upper])?;
            if let Some(stop) = self.candidate(pos) {
                return Some(stop);
            }
            // Keep overlapping occurrences.
            upper = pos + width - 1;
        }
    }

    fn backward_characters(
        &mut self,
        start: usize,
        anchor: StartAnchor,
        long: bool,
    ) -> Option<Stop> {
        let subject = self.subject;
        let pattern = subject.pattern;
        let text = subject.text;
        // A syntax property at the highest candidate must also disable skipping.
        let lead = if !self.use_fastmap
            && (!subject.syntax.position_dependent()
                || subject.syntax.plain_syntax_until(self.last) >= (start + 1).min(text.len()))
        {
            syntax_lead_scan(pattern, long)
        } else {
            None
        };
        if anchor == StartAnchor::Line {
            return self.backward_lines(start, lead);
        }
        if let Some(lead) = lead {
            return self.backward_syntax(start, lead);
        }
        (self.last..=start).rev().find_map(|pos| {
            if skip(pattern, text, pos, self.use_fastmap) == 0 {
                self.candidate(pos)
            } else {
                None
            }
        })
    }

    fn backward_lines(&mut self, mut pos: usize, lead: Option<&SyntaxLead>) -> Option<Stop> {
        let subject = self.subject;
        let text = subject.text;
        let mut memo = LeadMemo::new();
        loop {
            let mut admitted = || match (lead, text.get(pos)) {
                (Some(lead), Some(&byte)) => lead.admits(
                    byte,
                    subject.pattern.target_multibyte(),
                    &mut memo,
                    subject.syntax,
                ),
                _ => skip(subject.pattern, text, pos, self.use_fastmap) == 0,
            };
            if (pos == 0 || text[pos - 1] == b'\n')
                && admitted()
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
            if pos <= self.last {
                return None;
            }
            let lo = self.last.saturating_sub(1);
            pos = match memchr::memrchr(b'\n', &text[lo..pos - 1]) {
                Some(index) => lo + index + 1,
                None if self.last == 0 => 0,
                None => return None,
            };
        }
    }

    /// For a single possible first byte, search for it directly and check BOL.
    fn backward_line_byte(&mut self, start: usize, byte: u8) -> Option<Stop> {
        let text = self.subject.text;
        if start == text.len()
            && (start == 0 || text[start - 1] == b'\n')
            && let Some(stop) = self.candidate(start)
        {
            return Some(stop);
        }
        let mut hi = (start + 1).min(text.len());
        while self.last < hi {
            let pos = self.last + memchr::memrchr(byte, &text[self.last..hi])?;
            if (pos == 0 || text[pos - 1] == b'\n')
                && let Some(stop) = self.candidate(pos)
            {
                return Some(stop);
            }
            hi = pos;
        }
        None
    }

    fn backward_syntax(&mut self, start: usize, lead: &SyntaxLead) -> Option<Stop> {
        let subject = self.subject;
        let text = subject.text;
        let multibyte = subject.pattern.target_multibyte();
        let mut memo = LeadMemo::new();
        if start == text.len()
            && let Some(stop) = self.candidate(start)
        {
            return Some(stop);
        }
        let mut hi = (start + 1).min(text.len());
        while self.last < hi {
            let index = text[self.last..hi]
                .iter()
                .rposition(|&b| lead.admits(b, multibyte, &mut memo, subject.syntax))?;
            hi = self.last + index;
            if let Some(stop) = self.candidate(hi) {
                return Some(stop);
            }
        }
        None
    }
}
