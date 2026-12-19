//! Bounded, quittable, char-boundary-aligned byte-windowing helpers for native
//! Org fontification and `org-element-at-point` over arbitrarily large sections.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::{POLL_STRIDE, R, align_byte_ceil, align_byte_floor, read_byte_slice};
use crate::buffer::bulk_runs::{ChunkControl, ChunkVisitError, for_each_text_chunk};
use crate::org::Index;
use crate::org::elements::{is_blank_line, line_bounds, parse_list_item_start, skip_indent};
use crate::org::scanner::RangeStart;
use crate::prim::Fault;
use crate::quit::NativeStop;

/// Threshold above which `org-element-at-point` narrows a giant section to a
/// local window bounded by two consecutive blank lines (or enclosing anchors).
pub(super) const LARGE_SECTION_BYTES: usize = 65_536;

/// Target chunk size for streaming `romacs-org--fontify-region` over multi-MB buffers.
pub(super) const FONTIFY_CHUNK_BYTES: usize = 512 * 1024;

/// Streaming chunk step for backward/forward blank-line and newline scans.
const SCAN_STEP: usize = 4096;

/// Longest section prefix a parse window is pulled back over to start at the
/// section body.  GNU admits planning and a property drawer only right after a
/// headline line or a top comment, so the scanner must see that start; a
/// window further in starts as [`RangeStart::Body`].
const SECTION_HEAD_REACH: usize = SCAN_STEP;

/// Widen `[beg, end)` to whole lines within `[floor, ceil]`.
pub(super) fn widen_to_lines(
    text: &romacs_store::Text,
    beg: usize,
    end: usize,
    floor: usize,
    ceil: usize,
    stop: Option<&NativeStop>,
) -> R<Range<usize>> {
    let beg = beg.clamp(floor, ceil);
    let end = end.clamp(beg, ceil);
    let line_beg = find_line_start(text, floor, beg, stop)?;
    let needs_end_widen = end < ceil && (end == beg || !ends_with_newline(text, floor, end, stop)?);
    let line_end = if needs_end_widen {
        find_line_end_after_nl(text, end, ceil, stop)?
    } else {
        end
    };
    Ok(line_beg..line_end)
}

/// Find the byte offset of the first non-blank line in `[start, end)`.
pub(super) fn find_first_non_blank(
    text: &romacs_store::Text,
    start: usize,
    end: usize,
    stop: Option<&NativeStop>,
) -> R<Option<usize>> {
    let mut cur = align_byte_floor(text, start);
    let end = align_byte_ceil(text, end);
    let mut steps = 0usize;
    while cur < end {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let hi = align_byte_ceil(text, cur.saturating_add(SCAN_STEP).min(end));
        let chunk_end = find_line_end_after_nl(text, hi, end, stop)?;
        let slice = read_byte_slice(text, cur..chunk_end, stop)?;
        let mut off = 0usize;
        while off < slice.len() {
            steps += 1;
            if steps.is_multiple_of(POLL_STRIDE) && stop.is_some_and(NativeStop::due) {
                return Err(Fault::Error("romacs-org: interrupted".into()));
            }
            let (lend, lnext) = line_bounds(&slice, off);
            if !is_blank_line(&slice[off..lend]) {
                return Ok(Some(cur + off));
            }
            off = lnext;
        }
        cur = chunk_end;
    }
    Ok(None)
}

/// Narrow a giant section `[body_start, sec_end)` around `byte_pos` to a local
/// window bounded by two consecutive blank lines and any enclosing index anchors.
pub(super) fn bounded_section_window(
    index: &Index,
    text: &romacs_store::Text,
    body_start: usize,
    sec_end: usize,
    byte_pos: usize,
    doc_len: usize,
    stop: Option<&NativeStop>,
) -> R<Range<usize>> {
    if sec_end.saturating_sub(body_start) <= LARGE_SECTION_BYTES {
        return Ok(body_start..sec_end);
    }
    let probe_end = align_byte_ceil(text, byte_pos.saturating_add(1).min(sec_end));
    let anchor = index.fontify_window(byte_pos, probe_end, doc_len);
    let mut seed_start = align_byte_floor(text, anchor.start.clamp(body_start, byte_pos));
    let mut seed_end = align_byte_ceil(text, anchor.end.clamp(probe_end, sec_end));
    let stop_col0 = !index.has_footnote_def_in(body_start, probe_end);
    for _ in 0..4 {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let cand_start = scan_back_double_blank(text, body_start, seed_start, stop_col0, stop)?;
        let cand_end = scan_fwd_double_blank(text, seed_end, sec_end, stop_col0, stop)?;
        let expanded = index.fontify_window(cand_start, cand_end, doc_len);
        let next_start = align_byte_floor(text, expanded.start.clamp(body_start, cand_start));
        let next_end = align_byte_ceil(text, expanded.end.clamp(cand_end, sec_end));
        seed_start = next_start;
        seed_end = next_end;
        if next_start >= cand_start && next_end <= cand_end {
            break;
        }
    }
    if seed_start.saturating_sub(body_start) <= SECTION_HEAD_REACH {
        seed_start = body_start;
    }
    Ok(seed_start..seed_end)
}

/// One chunk of a fontification pass: parse window, clipped write range, and
/// the parse state at `parse_win.start`.
pub(super) struct FontifyChunk {
    pub(super) parse_win: Range<usize>,
    pub(super) write_chunk: Range<usize>,
    pub(super) start: RangeStart,
}

/// Split `write_range` into [`FontifyChunk`]s of ~512 KiB each, snapping chunk
/// boundaries to headlines or safe block/blank-line boundaries.
pub(super) fn plan_fontify_chunks(
    index: &Index,
    text: &romacs_store::Text,
    write_range: Range<usize>,
    doc_len: usize,
    stop: Option<&NativeStop>,
) -> R<Vec<FontifyChunk>> {
    if write_range.len() <= FONTIFY_CHUNK_BYTES {
        let (parse_win, start) = fontify_parse_window(index, text, write_range.start, write_range.end, doc_len, stop);
        return Ok(vec![FontifyChunk { parse_win, write_chunk: write_range, start }]);
    }
    let mut out = Vec::with_capacity(write_range.len() / FONTIFY_CHUNK_BYTES + 2);
    let mut cur = write_range.start;
    while cur < write_range.end {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let target = align_byte_ceil(text, cur.saturating_add(FONTIFY_CHUNK_BYTES).min(write_range.end));
        let chunk_end = if target >= write_range.end {
            write_range.end
        } else {
            snap_chunk_end(index, text, cur, target, write_range.end, doc_len, stop)?
        };
        let (parse_win, start) = fontify_parse_window(index, text, cur, chunk_end, doc_len, stop);
        out.push(FontifyChunk { parse_win, write_chunk: cur..chunk_end, start });
        cur = chunk_end;
    }
    Ok(out)
}

#[inline]
fn aligned_fontify_window(
    index: &Index,
    text: &romacs_store::Text,
    beg: usize,
    end: usize,
    doc_len: usize,
) -> Range<usize> {
    let raw = index.fontify_window(beg, end, doc_len);
    align_byte_floor(text, raw.start)..align_byte_ceil(text, raw.end)
}

/// [`aligned_fontify_window`] pulled back by [`section_parse_start`].
fn fontify_parse_window(
    index: &Index,
    text: &romacs_store::Text,
    beg: usize,
    end: usize,
    doc_len: usize,
    stop: Option<&NativeStop>,
) -> (Range<usize>, RangeStart) {
    let win = aligned_fontify_window(index, text, beg, end, doc_len);
    let (start, state) = section_parse_start(index, text, win.start, stop);
    (start..win.end, state)
}

/// Pull `win_start` back to its section body when that is at most
/// [`SECTION_HEAD_REACH`] bytes before it, returning the start and its state.
fn section_parse_start(
    index: &Index,
    text: &romacs_store::Text,
    win_start: usize,
    stop: Option<&NativeStop>,
) -> (usize, RangeStart) {
    let Some(h) = index.heading_at_or_before(win_start) else {
        if win_start <= SECTION_HEAD_REACH {
            return (0, RangeStart::Document);
        }
        return (win_start, RangeStart::Body);
    };
    let cr_end = align_byte_ceil(text, h.line_end.saturating_add(1));
    let crlf = read_byte_slice(text, align_byte_floor(text, h.line_end)..cr_end, stop).ok().as_deref() == Some(b"\r");
    let body = h.line_end.saturating_add(if crlf { 2 } else { 1 });
    if win_start > h.beg && win_start >= body && win_start - body <= SECTION_HEAD_REACH {
        (body, RangeStart::Headline)
    } else {
        (win_start, RangeStart::Body)
    }
}

fn snap_chunk_end(
    index: &Index,
    text: &romacs_store::Text,
    cur: usize,
    target: usize,
    limit: usize,
    doc_len: usize,
    stop: Option<&NativeStop>,
) -> R<usize> {
    let probe_hi = align_byte_ceil(text, target.saturating_add(FONTIFY_CHUNK_BYTES).min(limit));
    let mut snapped = None;
    index.headings_in_range(target, probe_hi, |h| {
        if h.beg > cur {
            snapped = Some(h.beg);
            return false;
        }
        true
    });
    if let Some(h_beg) = snapped {
        return Ok(align_byte_floor(text, h_beg.min(limit)));
    }
    let stop_col0 = !index.has_footnote_def_in(cur, limit);
    let mut split = align_byte_ceil(text, target);
    for _ in 0..4 {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let cand = scan_fwd_double_blank(text, split, limit, stop_col0, stop)?;
        let expanded = aligned_fontify_window(index, text, cur, cand, doc_len);
        let next = align_byte_ceil(text, expanded.end.max(cand).min(limit));
        split = next;
        if next <= cand || next >= limit {
            break;
        }
    }
    Ok(split)
}

fn ends_with_newline(
    text: &romacs_store::Text,
    floor: usize,
    end: usize,
    stop: Option<&NativeStop>,
) -> R<bool> {
    if end <= floor {
        return Ok(true);
    }
    let prev = align_byte_floor(text, end - 1).max(floor);
    let byte = read_byte_slice(text, prev..end, stop)?;
    Ok(byte.last() == Some(&b'\n'))
}

fn find_line_start(
    text: &romacs_store::Text,
    floor: usize,
    pos: usize,
    stop: Option<&NativeStop>,
) -> R<usize> {
    let floor = align_byte_floor(text, floor);
    let (mut span, mut hi) = (SCAN_STEP, align_byte_floor(text, pos));
    while hi > floor {
        let lo = align_byte_floor(text, hi.saturating_sub(span).max(floor));
        let (mut last_nl, mut cursor) = (None, lo);
        match for_each_text_chunk(text, lo..hi, stop, |_, bytes| {
            if let Some(rel) = memchr::memrchr(b'\n', bytes) {
                last_nl = Some(cursor + rel);
            }
            cursor += bytes.len();
            ChunkControl::Continue
        }) {
            Ok(_) => {}
            Err(ChunkVisitError::Quit) => return Err(Fault::Error("romacs-org: interrupted".into())),
            Err(ChunkVisitError::Range) => return Err(Fault::Error("romacs-org: invalid byte range".into())),
        }
        if let Some(nl) = last_nl {
            return Ok(nl + 1);
        }
        hi = lo;
        span = span.saturating_mul(2);
    }
    Ok(floor)
}

/// Find the byte offset immediately after the first `\n` at or after `pos`,
/// clamped to `ceil` and aligned to UTF-8/Emacs character boundaries.
pub(super) fn find_line_end_after_nl(
    text: &romacs_store::Text,
    pos: usize,
    ceil: usize,
    stop: Option<&NativeStop>,
) -> R<usize> {
    let start = align_byte_floor(text, pos);
    let end = align_byte_ceil(text, ceil);
    if start >= end {
        return Ok(end);
    }
    let mut found = None;
    let mut cursor = start;
    match for_each_text_chunk(text, start..end, stop, |_, bytes| {
        if let Some(rel) = memchr::memchr(b'\n', bytes) {
            found = Some(cursor + rel + 1);
            return ChunkControl::Stop;
        }
        cursor += bytes.len();
        ChunkControl::Continue
    }) {
        Ok(_) => Ok(found.unwrap_or(end)),
        Err(ChunkVisitError::Quit) => Err(Fault::Error("romacs-org: interrupted".into())),
        Err(ChunkVisitError::Range) => Err(Fault::Error("romacs-org: invalid byte range".into())),
    }
}

fn is_col0_non_list(line: &[u8]) -> bool {
    !line.is_empty() && !matches!(line[0], b' ' | b'\t') && parse_list_item_start(line).is_none()
}

fn scan_back_double_blank(
    text: &romacs_store::Text,
    floor: usize,
    from: usize,
    stop_on_col0: bool,
    stop: Option<&NativeStop>,
) -> R<usize> {
    let mut hi = find_line_start(text, floor, from, stop)?;
    let mut blanks = 0usize;
    let mut next_is_col0 = false;
    let mut span = SCAN_STEP;
    let mut steps = 0usize;
    while hi > floor {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let target = align_byte_floor(text, hi.saturating_sub(span).max(floor));
        let lo = find_line_start(text, floor, target, stop)?;
        let slice = read_byte_slice(text, lo..hi, stop)?;
        let mut lines = Vec::new();
        let mut off = 0usize;
        while off < slice.len() {
            steps += 1;
            if steps.is_multiple_of(POLL_STRIDE) && stop.is_some_and(NativeStop::due) {
                return Err(Fault::Error("romacs-org: interrupted".into()));
            }
            let (lend, lnext) = line_bounds(&slice, off);
            lines.push((off, lend, lnext));
            off = lnext;
        }
        for &(lstart, lend, lnext) in lines.iter().rev() {
            let line = &slice[lstart..lend];
            if is_blank_line(line) {
                blanks += 1;
                if blanks >= 2 || (stop_on_col0 && next_is_col0) {
                    return Ok(lo + lnext);
                }
            } else {
                blanks = 0;
                next_is_col0 = stop_on_col0 && is_col0_non_list(line);
            }
        }
        hi = lo;
        span = span.saturating_mul(2);
    }
    Ok(floor)
}

fn scan_fwd_double_blank(
    text: &romacs_store::Text,
    from: usize,
    ceil: usize,
    stop_on_col0: bool,
    stop: Option<&NativeStop>,
) -> R<usize> {
    scan_fwd_blanks(text, from, ceil, 2, stop_on_col0, stop)
}

fn scan_fwd_blanks(
    text: &romacs_store::Text,
    from: usize,
    ceil: usize,
    needed: usize,
    stop_on_col0: bool,
    stop: Option<&NativeStop>,
) -> R<usize> {
    let mut cur = find_line_end_after_nl(text, from, ceil, stop)?;
    let mut blanks = 0usize;
    let mut span = SCAN_STEP;
    let mut steps = 0usize;
    while cur < ceil {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let target = align_byte_ceil(text, cur.saturating_add(span).min(ceil));
        let hi = find_line_end_after_nl(text, target, ceil, stop)?;
        let slice = read_byte_slice(text, cur..hi, stop)?;
        let mut off = 0usize;
        while off < slice.len() {
            steps += 1;
            if steps.is_multiple_of(POLL_STRIDE) && stop.is_some_and(NativeStop::due) {
                return Err(Fault::Error("romacs-org: interrupted".into()));
            }
            let (lend, lnext) = line_bounds(&slice, off);
            let line = &slice[off..lend];
            if is_blank_line(line) {
                blanks += 1;
                if blanks >= needed {
                    return Ok(cur + lnext);
                }
            } else {
                if stop_on_col0 && blanks >= 1 && is_col0_non_list(line) {
                    return Ok(cur + off);
                }
                blanks = 0;
            }
            off = lnext;
        }
        cur = hi;
        span = span.saturating_mul(2);
    }
    Ok(ceil)
}

/// Read `win` bytes and determine the section's first non-blank byte offset.
pub(super) fn read_section_window_and_first_nb(
    text: &romacs_store::Text,
    body_start: usize,
    win: &Range<usize>,
    stop: Option<&NativeStop>,
) -> R<(Vec<u8>, Option<usize>)> {
    let slice = read_byte_slice(text, win.clone(), stop)?;
    let first_nb = if win.start == body_start {
        super::syms::first_non_blank_in(&slice, body_start, win.end).0
    } else if let Some(pos) = find_first_non_blank(text, body_start, win.start, stop)? {
        Some(pos)
    } else {
        super::syms::first_non_blank_in(&slice, win.start, win.end).0
    };
    Ok((slice, first_nb))
}

/// Strip leading `# ` or `: ` markers from comment / fixed-width lines.
pub(super) fn strip_line_prefix(bytes: &[u8], marker: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let (mut cur, mut first) = (0usize, true);
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let line = &bytes[cur..lend];
        let rest = line.get(skip_indent(line)..).unwrap_or(&[]);
        let body = if rest.first() == Some(&marker) {
            if rest.get(1) == Some(&b' ') { &rest[2..] } else { &rest[1..] }
        } else {
            rest
        };
        if !first {
            out.push(b'\n');
        }
        first = false;
        out.extend_from_slice(body);
        cur = lnext;
    }
    out
}

/// True when any line inside a verbatim block starts with an Org comma-escape.
pub(super) fn has_comma_escape(bytes: &[u8]) -> bool {
    let mut cur = 0usize;
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let rest = &bytes[cur + skip_indent(&bytes[cur..lend])..lend];
        if rest.starts_with(b",*") || rest.starts_with(b",#*") || rest.starts_with(b",#+") || rest.starts_with(b",,") {
            return true;
        }
        cur = lnext;
    }
    false
}
