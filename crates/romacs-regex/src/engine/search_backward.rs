//! Backward search loops (`range < 0`) for [`crate::engine::search`].
//!
//! Mirrors the forward search's anchor skipping (`` \` ``, `^` via `memrchr`),
//! syntax-lead scanning, `FinderRev`/fastmap scanning, and linear-time Pike VM
//! fallback (`linear_backward::run_search_backward`) when candidate work
//! exceeds its budget.

use crate::engine::linear_backward::{self, BackwardOutcome};
use crate::engine::matcher::fail::{
    MatchScratch, fail_stack_overflow_free_span, fail_stack_push_sites, matcher_overflow_pending,
};
use crate::engine::matcher::re_match_candidate_in;
use crate::engine::pattern::{CompiledPattern, MatchRegisters, PREFILTER_MIN_BUILD_SPAN};
use crate::engine::scan::{FoldedScan, SparseAsciiFastmap};
use crate::engine::search::{HorizonSearch, syntax_lead_scan};
use crate::engine::syntax::SyntaxLookup;
use crate::engine::syntax_lead::LeadMemo;
use crate::engine::translate::{
    AsciiPreimage, ascii_translated_leading_code, multibyte_translated_leading_code,
};

/// Result of attempting one candidate start position in a search loop.
pub(crate) enum Step {
    Found(MatchRegisters),
    Miss,
    Stop(HorizonSearch),
    SwitchLinear,
}

/// Parameters fixed across one backward search over `end..=start` stopping by `stop`.
#[expect(clippy::struct_excessive_bools, reason = "independent backward search configuration flags")]
pub(crate) struct BackwardArgs<'a> {
    pub(crate) pattern: &'a CompiledPattern,
    pub(crate) text: &'a [u8],
    pub(crate) syntax: &'a dyn SyntaxLookup,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) stop: usize,
    pub(crate) horizon: bool,
    pub(crate) use_fastmap: bool,
    pub(crate) bol_anchored: bool,
    pub(crate) buf_anchored: bool,
}

/// Finish a backward search over `lo..=hi` (each candidate ending by `stop`)
/// in the linear-time Pike VM, then run one anchored match at the winning
/// rightmost start to populate exact GNU registers and overflow parity.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn linear_search_backward_rest(
    scratch: &mut MatchScratch,
    pattern: &CompiledPattern,
    text: &[u8],
    lo: usize,
    mut hi: usize,
    stop: usize,
    syntax: &dyn SyntaxLookup,
    point: usize,
) -> HorizonSearch {
    scratch.work_budget = u64::MAX;
    if lo > hi { return HorizonSearch::NotFound; }
    if scratch.horizon && hi >= stop {
        let mut regs = MatchRegisters::default();
        if re_match_candidate_in(scratch, pattern, text, hi, stop, syntax, point, &mut regs).is_some() {
            return HorizonSearch::Found(hi, regs);
        }
        if scratch.hit_horizon { return HorizonSearch::HitHorizon(hi); }
        if matcher_overflow_pending() || hi == lo { return HorizonSearch::NotFound; }
        hi -= 1;
    }
    let free_span = fail_stack_overflow_free_span(fail_stack_push_sites(&pattern.buffer));
    let skip = (pattern.fastmap_accurate && !pattern.can_be_null && pattern.translate.is_none())
        .then_some(&pattern.fastmap);
    loop {
        if lo > hi { return HorizonSearch::NotFound; }
        let span = if scratch.parity_abandoned { usize::MAX } else { free_span };
        match linear_backward::run_search_backward(pattern, text, lo, hi, stop, syntax, point, skip, span, scratch.horizon) {
            BackwardOutcome::NotFound | BackwardOutcome::Quit => return HorizonSearch::NotFound,
            BackwardOutcome::Horizon(cand) => return HorizonSearch::HitHorizon(cand),
            BackwardOutcome::Found(cand) | BackwardOutcome::Defer(cand) => {
                let mut regs = MatchRegisters::default();
                if re_match_candidate_in(scratch, pattern, text, cand, stop, syntax, point, &mut regs).is_some() {
                    return HorizonSearch::Found(cand, regs);
                }
                if scratch.hit_horizon { return HorizonSearch::HitHorizon(cand); }
                if matcher_overflow_pending() || cand <= lo { return HorizonSearch::NotFound; }
                hi = cand - 1;
            }
        }
    }
}

#[inline]
fn next_bol_backward(text: &[u8], pos: usize, end: usize) -> Option<usize> {
    if pos <= end { return None; }
    let nl_hi = (pos - 1).min(text.len());
    let nl_lo = end.saturating_sub(1).min(nl_hi);
    match memchr::memrchr(b'\n', &text[nl_lo..nl_hi]) {
        Some(idx) => Some(nl_lo + idx + 1),
        None => (end == 0 && pos > 0).then_some(0),
    }
}

#[inline]
fn fastmap_accepts_at(pattern: &CompiledPattern, text: &[u8], pos: usize) -> bool {
    if pos >= text.len() { return true; }
    let byte = text[pos];
    if pattern.target_multibyte && (byte & 0xC0) == 0x80 { return false; }
    match pattern.translate.as_ref() {
        Some(table) if pattern.target_multibyte => {
            let lead = if byte < 0x80 {
                ascii_translated_leading_code(table, byte)
            } else {
                multibyte_translated_leading_code(table, text, pos).0
            };
            pattern.fastmap_translated[lead]
        }
        Some(table) => pattern.fastmap[table.translate_byte(byte) as usize],
        None => pattern.fastmap[byte as usize],
    }
}

/// Run the backward candidate scan, returning `Ok(outcome)` or `Err(failed_pos)`
/// when the work budget requests a switch to the linear backward matcher.
pub(crate) fn scan_backward(
    args: &BackwardArgs<'_>,
    mut try_pos: impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    if args.buf_anchored {
        if args.end != 0 { return Ok(HorizonSearch::NotFound); }
        return match try_pos(0, args.stop) {
            Step::Found(regs) => Ok(HorizonSearch::Found(0, regs)),
            Step::Stop(out) => Ok(out),
            Step::Miss | Step::SwitchLinear => Ok(HorizonSearch::NotFound),
        };
    }
    if args.bol_anchored {
        return scan_bol(args, &mut try_pos);
    }
    let long_span = args.start.saturating_sub(args.end) >= PREFILTER_MIN_BUILD_SPAN;
    let plain_syntax = !args.syntax.position_dependent()
        || args.syntax.plain_syntax_until(args.end)
            >= args.start.saturating_add(1).min(args.text.len());
    if !args.use_fastmap && plain_syntax
        && let Some(lead) = syntax_lead_scan(args.pattern, false, long_span)
    {
        return scan_syntax_lead(args, lead, &mut try_pos);
    }
    if args.use_fastmap {
        return scan_fastmap(args, long_span, &mut try_pos);
    }
    for pos in (args.end..=args.start).rev() {
        if args.pattern.target_multibyte && pos < args.text.len() && (args.text[pos] & 0xC0) == 0x80 {
            continue;
        }
        match try_pos(pos, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(pos, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(pos),
            Step::Miss => {}
        }
    }
    Ok(HorizonSearch::NotFound)
}

fn bol_single_byte(args: &BackwardArgs<'_>, long_span: bool) -> Option<u8> {
    if !args.use_fastmap || args.start > args.text.len() { return None; }
    let sparse = match args.pattern.translate.as_ref() {
        None => args.pattern.sparse_ascii_fastmap(),
        Some(table) if table.ascii_preimage_for_span(args.start - args.end) == AsciiPreimage::AsciiOnly => {
            match args.pattern.folded_scan(table, long_span) {
                Some(FoldedScan::Sparse(s)) => Some(*s),
                _ => None,
            }
        }
        Some(_) => None,
    };
    match sparse {
        Some(SparseAsciiFastmap::One(b0)) if b0 != b'\n' => Some(b0),
        _ => None,
    }
}

fn scan_bol(
    args: &BackwardArgs<'_>,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let text = args.text;
    let long_span = args.start.saturating_sub(args.end) >= PREFILTER_MIN_BUILD_SPAN;
    if let Some(b0) = bol_single_byte(args, long_span) {
        return scan_bol_byte(args, b0, try_pos);
    }
    let plain_syntax = !args.syntax.position_dependent()
        || args.syntax.plain_syntax_until(args.end)
            >= args.start.saturating_add(1).min(text.len());
    let lead = (!args.use_fastmap && plain_syntax)
        .then(|| syntax_lead_scan(args.pattern, false, long_span))
        .flatten();
    let mut memo = LeadMemo::new();
    let mut pos = args.start;
    loop {
        if pos == 0 || (pos <= text.len() && text[pos - 1] == b'\n') {
            let first_ok = if args.use_fastmap {
                fastmap_accepts_at(args.pattern, text, pos)
            } else if let Some(lead) = lead {
                pos >= text.len() || lead.admits(text[pos], args.pattern.target_multibyte, &mut memo, args.syntax)
            } else {
                !(args.pattern.target_multibyte && pos < text.len() && (text[pos] & 0xC0) == 0x80)
            };
            if first_ok {
                match try_pos(pos, args.stop) {
                    Step::Found(regs) => return Ok(HorizonSearch::Found(pos, regs)),
                    Step::Stop(out) => return Ok(out),
                    Step::SwitchLinear => return Err(pos),
                    Step::Miss => {}
                }
            }
        }
        let Some(next) = next_bol_backward(text, pos, args.end) else {
            return Ok(HorizonSearch::NotFound);
        };
        pos = next;
    }
}

fn scan_bol_byte(
    args: &BackwardArgs<'_>,
    b0: u8,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let (text, text_len) = (args.text, args.text.len());
    let mut upper = args.start;
    if upper >= text_len {
        if upper == 0 || (upper == text_len && text[text_len - 1] == b'\n') {
            match try_pos(upper, args.stop) {
                Step::Found(regs) => return Ok(HorizonSearch::Found(upper, regs)),
                Step::Stop(out) => return Ok(out),
                Step::SwitchLinear => return Err(upper),
                Step::Miss => {}
            }
        }
        if args.end >= text_len || text_len == 0 { return Ok(HorizonSearch::NotFound); }
        upper = text_len - 1;
    }
    loop {
        let Some(idx) = memchr::memrchr(b0, &text[args.end..=upper]) else {
            return Ok(HorizonSearch::NotFound);
        };
        let cand = args.end + idx;
        if cand == 0 || text[cand - 1] == b'\n' {
            match try_pos(cand, args.stop) {
                Step::Found(regs) => return Ok(HorizonSearch::Found(cand, regs)),
                Step::Stop(out) => return Ok(out),
                Step::SwitchLinear => return Err(cand),
                Step::Miss => {}
            }
        }
        if cand == args.end { return Ok(HorizonSearch::NotFound); }
        upper = cand - 1;
    }
}

fn scan_syntax_lead(
    args: &BackwardArgs<'_>,
    lead: &crate::engine::syntax_lead::SyntaxLead,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let (text, text_len, multibyte) = (args.text, args.text.len(), args.pattern.target_multibyte);
    let mut memo = LeadMemo::new();
    let mut upper = args.start;
    if upper >= text_len {
        match try_pos(upper, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(upper, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(upper),
            Step::Miss => {}
        }
        if args.end >= text_len || text_len == 0 { return Ok(HorizonSearch::NotFound); }
        upper = text_len - 1;
    }
    loop {
        let window = &text[args.end..=upper];
        let Some(idx) = window.iter().rposition(|&b| lead.admits(b, multibyte, &mut memo, args.syntax)) else {
            return Ok(HorizonSearch::NotFound);
        };
        let cand = args.end + idx;
        match try_pos(cand, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(cand, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(cand),
            Step::Miss => {}
        }
        if cand == args.end { return Ok(HorizonSearch::NotFound); }
        upper = cand - 1;
    }
}

fn scan_fastmap(
    args: &BackwardArgs<'_>,
    long_span: bool,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let (pattern, text, text_len) = (args.pattern, args.text, args.text.len());
    let translate = pattern.translate.as_ref();
    let literal = if translate.is_none() && args.start <= text_len {
        pattern.backward_literal().filter(|f| !args.horizon || args.start + f.needle().len() <= text_len)
    } else {
        None
    };
    if let Some(finder) = literal {
        let mut upper = args.start.saturating_add(finder.needle().len()).min(args.stop);
        loop {
            if upper < args.end { return Ok(HorizonSearch::NotFound); }
            let Some(idx) = finder.rfind(&text[args.end..upper]) else { return Ok(HorizonSearch::NotFound); };
            let cand = args.end + idx;
            match try_pos(cand, args.stop) {
                Step::Found(regs) => return Ok(HorizonSearch::Found(cand, regs)),
                Step::Stop(out) => return Ok(out),
                Step::SwitchLinear => return Err(cand),
                Step::Miss => {}
            }
            upper = cand + finder.needle().len() - 1;
        }
    }
    let unfolded;
    let folded = match translate {
        Some(table) if args.start <= text_len && table.ascii_preimage_for_span(args.start - args.end) == AsciiPreimage::AsciiOnly => {
            pattern.folded_scan(table, long_span)
        }
        None if args.start <= text_len => {
            unfolded = pattern.sparse_ascii_fastmap().map(FoldedScan::Sparse);
            unfolded.as_ref()
        }
        _ => None,
    };
    if let Some(scan @ (FoldedScan::Sparse(_) | FoldedScan::Table(_))) = folded {
        return scan_folded_backward(args, scan, try_pos);
    }
    scan_fastmap_fallback(args, try_pos)
}

fn scan_folded_backward(
    args: &BackwardArgs<'_>,
    scan: &FoldedScan,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let (text, text_len) = (args.text, args.text.len());
    let mut upper = args.start;
    if upper == text_len {
        match try_pos(text_len, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(text_len, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(text_len),
            Step::Miss => {}
        }
        if args.end == text_len { return Ok(HorizonSearch::NotFound); }
        upper = text_len - 1;
    }
    loop {
        let window = &text[args.end..=upper];
        let found = match scan {
            FoldedScan::Sparse(SparseAsciiFastmap::One(b0)) => memchr::memrchr(*b0, window),
            FoldedScan::Sparse(SparseAsciiFastmap::Two(b0, b1)) => memchr::memrchr2(*b0, *b1, window),
            FoldedScan::Sparse(SparseAsciiFastmap::Three(b0, b1, b2)) => memchr::memrchr3(*b0, *b1, *b2, window),
            FoldedScan::Table(accept) => window.iter().rposition(|&b| accept[b as usize]),
            FoldedScan::PerChar => unreachable!("excluded by caller"),
        };
        let Some(idx) = found else { return Ok(HorizonSearch::NotFound); };
        let cand = args.end + idx;
        match try_pos(cand, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(cand, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(cand),
            Step::Miss => {}
        }
        if cand == args.end { return Ok(HorizonSearch::NotFound); }
        upper = cand - 1;
    }
}

fn scan_fastmap_fallback(
    args: &BackwardArgs<'_>,
    try_pos: &mut impl FnMut(usize, usize) -> Step,
) -> Result<HorizonSearch, usize> {
    let (pattern, text) = (args.pattern, args.text);
    for pos in (args.end..=args.start).rev() {
        if !fastmap_accepts_at(pattern, text, pos) { continue; }
        match try_pos(pos, args.stop) {
            Step::Found(regs) => return Ok(HorizonSearch::Found(pos, regs)),
            Step::Stop(out) => return Ok(out),
            Step::SwitchLinear => return Err(pos),
            Step::Miss => {}
        }
    }
    Ok(HorizonSearch::NotFound)
}
