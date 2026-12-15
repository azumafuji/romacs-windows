//! Streaming chunk-aware Org-mode structural index backed by an augmented
//! [`OffsetTree`].
//!
//! Tracks every Org headline (`^\*+ `, which in GNU Org always begins a
//! headline and terminates any unclosed block/drawer/LaTeX environment) and
//! every top-level multi-line block/drawer/footnote-def opening in byte
//! offsets, without ever copying the full document into a contiguous `String`.
#![forbid(unsafe_code)]

use std::ops::Range;

use crate::offset_tree::{OffsetTree, Summary};

use super::elements::{
    IndexedBlockKind, headline_level, is_block_close, is_drawer_end, is_latex_env_close,
    parse_block_open, parse_drawer_open, parse_footnote_def_start, parse_latex_env_open,
};

/// Chunk reader callback compatible with `romacs_store::Text::chunks_in`.
///
/// Calls `visit(chunk)` for contiguous byte slices covering `range` in order,
/// stopping early when `visit` returns `false`.
pub(crate) type ChunkReader<'a> = dyn FnMut(Range<usize>, &mut dyn FnMut(&[u8]) -> bool) + 'a;

/// Monoid summary stored on every [`OffsetTree`] node for O(log N) Org tree queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct OrgSummary {
    /// Minimum headline star level in this subtree (`u8::MAX` if no headline).
    pub(crate) min_heading_level: u8,
    /// True when any anchor in this subtree is a `[fn:...]` definition opener.
    pub(crate) has_footnote_def: bool,
    /// Total number of headlines in this subtree.
    pub(crate) heading_count: u32,
}

impl Default for OrgSummary {
    #[inline]
    fn default() -> Self {
        Self { min_heading_level: u8::MAX, has_footnote_def: false, heading_count: 0 }
    }
}

impl Summary<Anchor> for OrgSummary {
    #[inline]
    fn leaf(val: &Anchor) -> Self {
        match val.kind {
            AnchorKind::Headline { level, .. } => {
                Self { min_heading_level: level, has_footnote_def: false, heading_count: 1 }
            }
            AnchorKind::BlockOpen { kind: IndexedBlockKind::FootnoteDef, .. } => {
                Self { min_heading_level: u8::MAX, has_footnote_def: true, heading_count: 0 }
            }
            AnchorKind::BlockOpen { .. } => Self::default(),
        }
    }

    #[inline]
    fn combine(a: Self, b: Self) -> Self {
        Self {
            min_heading_level: a.min_heading_level.min(b.min_heading_level),
            has_footnote_def: a.has_footnote_def || b.has_footnote_def,
            heading_count: a.heading_count.saturating_add(b.heading_count),
        }
    }
}

/// Kind of structural anchor stored in [`Index`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum AnchorKind {
    /// Org headline (`^\*+ `). `has_unclosed` records whether this headline's
    /// section contains an unclosed block/drawer/LaTeX opener, keeping
    /// incremental resyncs strictly bounded to one section.
    Headline { level: u8, has_unclosed: bool, line_end_rel: u32 },
    /// Top-level multi-line block, drawer, LaTeX environment, or footnote definition.
    /// `end_rel` is the byte span from opening line start to closing line's next-line start.
    BlockOpen { kind: IndexedBlockKind, end_rel: u32 },
}

/// Compact `Copy` structural anchor entry in [`OffsetTree<Anchor, OrgSummary>`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Anchor {
    pub(crate) kind: AnchorKind,
}

impl Anchor {
    #[inline]
    pub(crate) fn headline(level: u8, line_end_rel: usize) -> Self {
        let clamped = u32::try_from(line_end_rel).unwrap_or(u32::MAX);
        Self { kind: AnchorKind::Headline { level, has_unclosed: false, line_end_rel: clamped } }
    }

    #[inline]
    pub(crate) fn block_open(kind: IndexedBlockKind, end_rel: usize) -> Self {
        let clamped = u32::try_from(end_rel).unwrap_or(u32::MAX);
        Self { kind: AnchorKind::BlockOpen { kind, end_rel: clamped } }
    }

    #[inline]
    pub(crate) const fn is_headline(self) -> bool {
        matches!(self.kind, AnchorKind::Headline { .. })
    }

    #[inline]
    pub(crate) const fn heading_level(self) -> Option<u8> {
        match self.kind {
            AnchorKind::Headline { level, .. } => Some(level),
            AnchorKind::BlockOpen { .. } => None,
        }
    }

    #[inline]
    const fn headline_has_unclosed(self) -> bool {
        matches!(self.kind, AnchorKind::Headline { has_unclosed: true, .. })
    }

    #[inline]
    const fn with_unclosed(self, flag: bool) -> Self {
        match self.kind {
            AnchorKind::Headline { level, line_end_rel, .. } => {
                Self { kind: AnchorKind::Headline { level, has_unclosed: flag, line_end_rel } }
            }
            AnchorKind::BlockOpen { .. } => self,
        }
    }

    /// Exclusive byte span covered by this anchor (including headline's line).
    #[inline]
    pub(crate) const fn span_len(self) -> usize {
        match self.kind {
            AnchorKind::Headline { line_end_rel, .. } => (line_end_rel as usize).saturating_add(1),
            AnchorKind::BlockOpen { end_rel, .. } => end_rel as usize,
        }
    }
}

/// Information about an indexed Org headline returned by O(log N) queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeadingInfo {
    pub(crate) idx: usize,
    pub(crate) beg: usize,
    pub(crate) level: u8,
    pub(crate) line_end: usize,
}

/// Byte range of the Org section containing a position, plus its owning headline if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SectionRange {
    pub(crate) heading: Option<HeadingInfo>,
    pub(crate) beg: usize,
    pub(crate) end: usize,
}

/// Incremental byte-offset structural index of an Org buffer.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Index {
    anchors: OffsetTree<Anchor, OrgSummary>,
    dirty: Option<Range<usize>>,
    len: usize,
    built: bool,
    preamble_has_unclosed: bool,
}

impl Index {
    /// Whether the document has been indexed at least once.
    #[inline]
    pub(crate) fn built(&self) -> bool { self.built }

    /// Document length in bytes as of the last edit/sync.
    #[cfg(test)]
    #[inline]
    pub(crate) fn len_bytes(&self) -> usize { self.len }

    /// Total number of structural anchors (headlines + top-level blocks).
    #[cfg(test)]
    #[inline]
    pub(crate) fn anchor_count(&self) -> usize {
        if self.anchors.is_empty() { 0 } else { self.anchors.len() }
    }

    /// Total number of Org headlines in O(1) via root monoid summary.
    #[cfg(test)]
    #[inline]
    pub(crate) fn heading_count(&self) -> u32 { self.anchors.summary().heading_count }

    /// Record a buffer edit replacing `start..end` with `inserted` bytes in O(log N).
    pub(crate) fn edit(&mut self, start: usize, end: usize, inserted: usize) {
        if !self.built {
            return;
        }
        let new_end = start + inserted;
        let shift = |p: usize| {
            if p >= end {
                p - end + new_end
            } else if p > start {
                new_end
            } else {
                p
            }
        };
        let mut dmg_start = start;
        let mut dmg_end = new_end;
        self.expand_damage_for_anchor(start, &shift, &mut dmg_start, &mut dmg_end);
        if end > start {
            self.expand_damage_for_anchor(end, &shift, &mut dmg_start, &mut dmg_end);
            self.expand_damage_for_merged_unclosed(start, end, &shift, &mut dmg_end);
        }
        self.anchors.edit_remove_and_shift(start, end, inserted);
        self.dirty = Some(match self.dirty.take() {
            Some(d) => shift(d.start).min(dmg_start)..shift(d.end).max(dmg_end),
            None => dmg_start..dmg_end,
        });
        self.len = self.len + inserted - (end - start);
    }

    fn expand_damage_for_anchor(
        &self,
        probe: usize,
        shift: &impl Fn(usize) -> usize,
        dmg_start: &mut usize,
        dmg_end: &mut usize,
    ) {
        let held = self.anchors.partition_point_le(probe);
        if let Some(prev_idx) = held.checked_sub(1)
            && let Some((a_pos, a)) = self.anchors.get(prev_idx)
        {
            let a_end = a_pos.saturating_add(a.span_len()).min(self.len);
            if a_end >= probe {
                *dmg_start = (*dmg_start).min(a_pos);
                *dmg_end = (*dmg_end).max(shift(a_end));
            }
        }
    }

    /// If `start..end` crosses into a later section that had an unclosed opener,
    /// extend damage to that section's end so the merged section updates its flag.
    fn expand_damage_for_merged_unclosed(
        &self,
        start: usize,
        end: usize,
        shift: &impl Fn(usize) -> usize,
        dmg_end: &mut usize,
    ) {
        let h_start = self.heading_at_or_before(start).map(|h| h.idx);
        let Some(h_end) = self.heading_at_or_before(end) else { return };
        if Some(h_end.idx) != h_start
            && self.anchors.get(h_end.idx).is_some_and(|(_, a)| a.headline_has_unclosed())
        {
            let sec_end = self.section_range_at(h_end.beg, self.len).end;
            *dmg_end = (*dmg_end).max(shift(sec_end));
        }
    }

    /// Synchronize the index with a document of `len_bytes` read via streaming chunks.
    ///
    /// Incremental syncs are strictly bounded by the enclosing headline section
    /// (typically 1 line, or at most one section if it holds an unclosed block).
    pub(crate) fn sync(
        &mut self,
        len_bytes: usize,
        for_each_chunk: &mut ChunkReader<'_>,
    ) -> Option<Range<usize>> {
        if !self.built || self.len != len_bytes {
            return Some(self.rebuild(len_bytes, for_each_chunk));
        }
        let dirty = self.dirty.take()?;
        let clamped_start = dirty.start.min(len_bytes);
        let clamped_end = dirty.end.min(len_bytes);
        let (scan_from, replace_lo, mut full_section) =
            if let Some((s_from, s_lo)) = self.enclosing_unclosed_section(clamped_start) {
                (s_from, s_lo, true)
            } else {
                let (s_from, s_lo) = self.pick_scan_start(clamped_start, for_each_chunk);
                (s_from, s_lo, false)
            };
        if !full_section
            && let Some(h_end) = self.heading_at_or_before(clamped_end)
            && h_end.beg >= scan_from
            && self.anchors.get(h_end.idx).is_some_and(|(_, a)| a.headline_has_unclosed())
        {
            full_section = true;
        }
        let after_idx = self.anchors.partition_point_le(clamped_end);
        Some(self.sync_local(len_bytes, scan_from, replace_lo, clamped_end, after_idx, full_section, for_each_chunk))
    }

    /// Convenience wrapper over [`Self::sync`] for a contiguous byte slice.
    #[cfg(test)]
    pub(crate) fn sync_slice(&mut self, bytes: &[u8]) -> Option<Range<usize>> {
        self.sync(bytes.len(), &mut |range, visit| {
            let _ = visit(&bytes[range]);
        })
    }

    fn enclosing_unclosed_section(&self, dirty_start: usize) -> Option<(usize, usize)> {
        let Some(h) = self.heading_at_or_before(dirty_start) else {
            return self.preamble_has_unclosed.then_some((0, 0));
        };
        if h.beg == dirty_start && h.beg > 0 {
            if let Some(prev_h) = self.heading_at_or_before(h.beg - 1) {
                if self.anchors.get(prev_h.idx).is_some_and(|(_, a)| a.headline_has_unclosed()) {
                    return Some((prev_h.beg, prev_h.idx));
                }
            } else if self.preamble_has_unclosed {
                return Some((0, 0));
            }
        }
        if self.anchors.get(h.idx).is_some_and(|(_, a)| a.headline_has_unclosed()) {
            return Some((h.beg, h.idx));
        }
        None
    }

    fn pick_scan_start(&self, dirty_start: usize, for_each_chunk: &mut ChunkReader<'_>) -> (usize, usize) {
        let held = self.anchors.partition_point_le(dirty_start);
        let Some(prev_idx) = held.checked_sub(1) else {
            return (find_line_start(0, dirty_start, for_each_chunk), 0);
        };
        let Some((a_pos, a)) = self.anchors.get(prev_idx) else {
            return (0, 0);
        };
        let a_end = a_pos.saturating_add(a.span_len()).min(self.len);
        if a_end >= dirty_start {
            return (a_pos, prev_idx);
        }
        let line_start = find_line_start(a_end, dirty_start, for_each_chunk);
        if line_start <= a_pos {
            (a_pos, prev_idx)
        } else {
            (line_start, held)
        }
    }

    #[expect(clippy::too_many_arguments, reason = "Internal sync_local passes explicit window coordinates")]
    fn sync_local(
        &mut self,
        len_bytes: usize,
        scan_from: usize,
        replace_lo: usize,
        dirty_end: usize,
        after_idx: usize,
        full_section: bool,
        for_each_chunk: &mut ChunkReader<'_>,
    ) -> Range<usize> {
        let mut scanner = LineScanner::new();
        let mut stop_at: Option<usize> = None;
        let mut replace_hi = self.anchors.len();
        let mut next_old_idx = after_idx;
        let mut min_stop = dirty_end;

        stream_lines(scan_from, len_bytes, for_each_chunk, |line_start, line, next_start| {
            if line_start > dirty_end {
                while let Some((p, a)) = self.anchors.get(next_old_idx) {
                    if p >= line_start {
                        break;
                    }
                    min_stop = min_stop.max(p.saturating_add(a.span_len()).min(len_bytes));
                    next_old_idx += 1;
                }
                if line_start >= min_stop {
                    if headline_level(line).is_some() {
                        if !scanner.is_normal() {
                            scanner.mark_unclosed();
                        }
                        stop_at = Some(line_start);
                        replace_hi = next_old_idx;
                        return false;
                    }
                    if !full_section && scanner.is_normal() {
                        stop_at = Some(line_start);
                        replace_hi = next_old_idx;
                        return false;
                    }
                }
            }
            scanner.feed_line(line_start, line, next_start);
            true
        });

        if stop_at.is_none() {
            scanner.finish_eof();
            replace_hi = self.anchors.len();
        }
        let initial_unclosed = scanner.initial_section_unclosed;
        let damage_end = stop_at.unwrap_or(len_bytes);
        let new_items = scanner.into_anchors();
        let _ = self.anchors.replace_range(replace_lo..replace_hi, new_items);
        self.apply_initial_unclosed(scan_from, replace_lo, initial_unclosed);
        scan_from..damage_end
    }

    fn apply_initial_unclosed(&mut self, scan_from: usize, replace_lo: usize, initial_unclosed: bool) {
        if scan_from == 0 {
            self.preamble_has_unclosed = initial_unclosed;
            return;
        }
        if !initial_unclosed {
            return;
        }
        if let Some((idx, pos, &anchor)) = self.anchors.find_prev_where(
            replace_lo,
            |s| s.heading_count > 0,
            |a| a.is_headline(),
        ) {
            if !anchor.headline_has_unclosed() {
                let _ = self.anchors.replace_range(idx..(idx + 1), vec![(pos, anchor.with_unclosed(true))]);
            }
        } else {
            self.preamble_has_unclosed = true;
        }
    }

    fn rebuild(&mut self, len_bytes: usize, for_each_chunk: &mut ChunkReader<'_>) -> Range<usize> {
        let mut scanner = LineScanner::new();
        stream_lines(0, len_bytes, for_each_chunk, |line_start, line, next_start| {
            scanner.feed_line(line_start, line, next_start);
            true
        });
        scanner.finish_eof();
        self.preamble_has_unclosed = scanner.initial_section_unclosed;
        self.anchors = OffsetTree::from_sorted(scanner.into_anchors());
        self.len = len_bytes;
        self.built = true;
        self.dirty = None;
        0..len_bytes
    }

    // -----------------------------------------------------------------------
    // O(log N) Structural Queries
    // -----------------------------------------------------------------------

    /// Enclosing headline at or before `byte_pos`, in O(log N).
    pub(crate) fn heading_at_or_before(&self, byte_pos: usize) -> Option<HeadingInfo> {
        let before_idx = self.anchors.partition_point_le(byte_pos);
        let (idx, beg, anchor) = self.anchors.find_prev_where(
            before_idx,
            |s| s.heading_count > 0,
            |a| a.is_headline(),
        )?;
        heading_info(idx, beg, *anchor)
    }

    /// Enclosing parent headline (first earlier headline with `level < my_level`), in O(log N).
    pub(crate) fn parent_heading(&self, heading_idx: usize) -> Option<HeadingInfo> {
        let (_, anchor) = self.anchors.get(heading_idx)?;
        let my_level = anchor.heading_level()?;
        if my_level <= 1 {
            return None;
        }
        let (idx, beg, parent) = self.anchors.find_prev_where(
            heading_idx,
            |s| s.min_heading_level < my_level,
            |a| a.heading_level().is_some_and(|l| l < my_level),
        )?;
        heading_info(idx, beg, *parent)
    }

    /// Exact `:end` byte of headline `heading_idx` (start of next headline with
    /// `level <= my_level`, or `doc_len`), in O(log N).
    pub(crate) fn subtree_end(&self, heading_idx: usize, doc_len: usize) -> usize {
        let Some((_, anchor)) = self.anchors.get(heading_idx) else {
            return doc_len;
        };
        let Some(my_level) = anchor.heading_level() else {
            return doc_len;
        };
        self.anchors
            .find_next_where(
                heading_idx,
                |s| s.min_heading_level <= my_level,
                |a| a.heading_level().is_some_and(|l| l <= my_level),
            )
            .map_or(doc_len, |(_, pos, _)| pos)
    }

    /// Exact enclosing Org section around `byte_pos` in O(log N):
    /// `(enclosing_heading_opt, section_beg, section_end)`.
    pub(crate) fn section_range_at(&self, byte_pos: usize, doc_len: usize) -> SectionRange {
        let heading = self.heading_at_or_before(byte_pos);
        let (beg, search_after) = match heading {
            Some(h) => (h.beg, Some(h.idx)),
            None => (0, None),
        };
        let end = match search_after {
            Some(idx) => self
                .anchors
                .find_next_where(idx, |s| s.heading_count > 0, |a| a.is_headline())
                .map_or(doc_len, |(_, pos, _)| pos),
            None => self
                .anchors
                .find_next_where(0, |s| s.heading_count > 0, |a| a.is_headline())
                .or_else(|| {
                    self.anchors
                        .get(0)
                        .filter(|(_, a)| a.is_headline())
                        .map(|(p, a)| (0, p, a))
                })
                .map_or(doc_len, |(_, pos, _)| pos),
        };
        let end = if search_after.is_none()
            && let Some((pos, a)) = self.anchors.get(0)
            && a.is_headline()
        {
            pos.min(end)
        } else {
            end
        };
        SectionRange { heading, beg, end: end.min(doc_len) }
    }

    /// Expand `[beg, end)` to enclosing block/drawer/headline boundaries for
    /// accurate fontification or local element parsing, in O(log N).
    pub(crate) fn fontify_window(&self, beg: usize, end: usize, doc_len: usize) -> Range<usize> {
        let beg = beg.min(doc_len);
        let end = end.clamp(beg, doc_len);
        let (mut win_start, mut win_end) = (beg, end);

        let lo = self.anchors.partition_point_le(beg);
        if let Some(prev_idx) = lo.checked_sub(1)
            && let Some((a_pos, a)) = self.anchors.get(prev_idx)
        {
            let a_end = a_pos.saturating_add(a.span_len()).min(doc_len);
            if a_end > beg {
                win_start = win_start.min(a_pos);
                win_end = win_end.max(a_end);
            }
        }
        let hi = self.anchors.partition_point_lt(win_end);
        if let Some(last_idx) = hi.checked_sub(1)
            && let Some((a_pos, a)) = self.anchors.get(last_idx)
        {
            let a_end = a_pos.saturating_add(a.span_len()).min(doc_len);
            if a_end > win_end {
                win_end = a_end;
            }
        }
        win_start..win_end.min(doc_len)
    }

    /// True when any `[fn:...]` definition anchor starts in `[start, end)`, in O(log N)
    /// (O(1) when the buffer has no footnote definitions).
    pub(crate) fn has_footnote_def_in(&self, start: usize, end: usize) -> bool {
        if start >= end || !self.anchors.summary().has_footnote_def {
            return false;
        }
        let is_fn = |a: &Anchor| matches!(a.kind, AnchorKind::BlockOpen { kind: IndexedBlockKind::FootnoteDef, .. });
        let lo = self.anchors.partition_point_lt(start);
        if let Some((pos, a)) = self.anchors.get(lo) && pos < end && is_fn(a) {
            return true;
        }
        self.anchors.find_next_where(lo, |s| s.has_footnote_def, is_fn).is_some_and(|(_, pos, _)| pos < end)
    }

    /// Visit all headlines with start position in `[beg, end)` in O(log N + k),
    /// stopping early if `visit` returns `false`.
    pub(crate) fn headings_in_range(&self, beg: usize, end: usize, mut visit: impl FnMut(HeadingInfo) -> bool) {
        self.anchors.for_each_in_range(beg, end, |idx, pos, anchor| {
            heading_info(idx, pos, *anchor).is_none_or(&mut visit)
        });
    }

    #[cfg(test)]
    pub(crate) fn anchors_vec(&self) -> Vec<(usize, Anchor)> { self.anchors.to_vec() }

    #[cfg(test)]
    pub(crate) fn assert_invariants(&self) { self.anchors.assert_invariants(); }
}

#[inline]
fn heading_info(idx: usize, beg: usize, anchor: Anchor) -> Option<HeadingInfo> {
    match anchor.kind {
        AnchorKind::Headline { level, line_end_rel, .. } => {
            Some(HeadingInfo { idx, beg, level, line_end: beg.saturating_add(line_end_rel as usize) })
        }
        AnchorKind::BlockOpen { .. } => None,
    }
}

/// Find the byte offset of the line start at or before `pos`, bounded below by `floor`.
fn find_line_start(floor: usize, pos: usize, for_each_chunk: &mut ChunkReader<'_>) -> usize {
    if pos <= floor {
        return floor;
    }
    let (mut step, mut hi) = (4096usize, pos);
    while hi > floor {
        let lo = hi.saturating_sub(step).max(floor);
        let (mut last_nl, mut cursor) = (None, lo);
        for_each_chunk(lo..hi, &mut |chunk| {
            if let Some(rel) = memchr::memrchr(b'\n', chunk) {
                last_nl = Some(cursor + rel);
            }
            cursor += chunk.len();
            true
        });
        if let Some(nl) = last_nl {
            return nl + 1;
        }
        hi = lo;
        step = step.saturating_mul(2);
    }
    floor
}

/// Stream lines from `start..len` via `for_each_chunk` without copying full text.
fn stream_lines(
    start: usize,
    len: usize,
    for_each_chunk: &mut ChunkReader<'_>,
    mut on_line: impl FnMut(usize, &[u8], usize) -> bool,
) {
    if start >= len {
        return;
    }
    let mut carry: Vec<u8> = Vec::new();
    let (mut line_start, mut cursor, mut stopped) = (start, start, false);

    for_each_chunk(start..len, &mut |chunk| {
        if stopped || chunk.is_empty() {
            return !stopped;
        }
        let mut off = 0usize;
        while off < chunk.len() {
            if let Some(rel) = memchr::memchr(b'\n', &chunk[off..]) {
                let nl = off + rel;
                let next_start = cursor + nl + 1;
                let keep = if carry.is_empty() {
                    let raw = &chunk[off..nl];
                    let line = raw.strip_suffix(b"\r").unwrap_or(raw);
                    on_line(line_start, line, next_start)
                } else {
                    carry.extend_from_slice(&chunk[off..nl]);
                    let line = carry.strip_suffix(b"\r").unwrap_or(&carry);
                    let cont = on_line(line_start, line, next_start);
                    carry.clear();
                    cont
                };
                line_start = next_start;
                off = nl + 1;
                if !keep {
                    stopped = true;
                    return false;
                }
            } else {
                carry.extend_from_slice(&chunk[off..]);
                break;
            }
        }
        cursor += chunk.len();
        true
    });

    if !stopped && !carry.is_empty() {
        let line = carry.strip_suffix(b"\r").unwrap_or(&carry);
        let _ = on_line(line_start, line, len);
    }
}

// ---------------------------------------------------------------------------
// Deterministic single-pass line state machine for Org structural anchors
// ---------------------------------------------------------------------------

enum OpenState {
    Normal,
    InBlock { open_pos: usize, kind: IndexedBlockKind, name: Vec<u8> },
    InDrawer { open_pos: usize, is_property: bool },
    InLatex { open_pos: usize, env: Vec<u8> },
}

struct LineScanner {
    state: OpenState,
    anchors: Vec<(usize, Anchor)>,
    cur_headline_idx: Option<usize>,
    initial_section_unclosed: bool,
}

impl LineScanner {
    fn new() -> Self {
        Self {
            state: OpenState::Normal,
            anchors: Vec::new(),
            cur_headline_idx: None,
            initial_section_unclosed: false,
        }
    }

    #[inline]
    fn is_normal(&self) -> bool {
        matches!(self.state, OpenState::Normal)
    }

    fn mark_unclosed(&mut self) {
        if let Some(i) = self.cur_headline_idx {
            self.anchors[i].1 = self.anchors[i].1.with_unclosed(true);
        } else {
            self.initial_section_unclosed = true;
        }
    }

    fn feed_line(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        if let Some(level) = headline_level(line) {
            if !self.is_normal() {
                self.mark_unclosed();
                self.state = OpenState::Normal;
            }
            self.cur_headline_idx = Some(self.anchors.len());
            self.anchors.push((line_start, Anchor::headline(level, line.len())));
            return;
        }
        match &self.state {
            OpenState::Normal => self.feed_normal(line_start, line, next_start),
            OpenState::InBlock { open_pos, kind, name } => {
                if is_block_close(line, *kind, name) {
                    let (pos, k) = (*open_pos, *kind);
                    self.anchors.push((pos, Anchor::block_open(k, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
            OpenState::InDrawer { open_pos, is_property } => {
                if is_drawer_end(line) {
                    let pos = *open_pos;
                    let k = if *is_property {
                        IndexedBlockKind::PropertyDrawer
                    } else {
                        IndexedBlockKind::Drawer
                    };
                    self.anchors.push((pos, Anchor::block_open(k, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
            OpenState::InLatex { open_pos, env } => {
                if is_latex_env_close(line, env) {
                    let pos = *open_pos;
                    self.anchors
                        .push((pos, Anchor::block_open(IndexedBlockKind::LatexEnv, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
        }
    }

    fn feed_normal(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        let Some(&b0) = line.first() else { return };
        if b0 == b'[' {
            if parse_footnote_def_start(line).is_some() {
                self.anchors.push((
                    line_start,
                    Anchor::block_open(IndexedBlockKind::FootnoteDef, next_start - line_start),
                ));
            }
            return;
        }
        if matches!(b0, b' ' | b'\t' | b'#' | b':' | b'\\') {
            self.feed_indented_opener(line_start, line, next_start);
        }
    }

    fn feed_indented_opener(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        let Some(&first_non_ws) = line.iter().find(|&&b| !matches!(b, b' ' | b'\t')) else {
            return;
        };
        match first_non_ws {
            b'#' => {
                if let Some((kind, name, _)) = parse_block_open(line) {
                    self.state = OpenState::InBlock { open_pos: line_start, kind, name: name.to_vec() };
                }
            }
            b':' => {
                if let Some((_, is_property)) = parse_drawer_open(line) {
                    self.state = OpenState::InDrawer { open_pos: line_start, is_property };
                }
            }
            b'\\' => {
                if let Some(env) = parse_latex_env_open(line) {
                    if is_latex_env_close(line, env) {
                        self.anchors.push((
                            line_start,
                            Anchor::block_open(IndexedBlockKind::LatexEnv, next_start - line_start),
                        ));
                    } else {
                        self.state = OpenState::InLatex { open_pos: line_start, env: env.to_vec() };
                    }
                }
            }
            _ => {}
        }
    }

    fn finish_eof(&mut self) {
        if !self.is_normal() {
            self.mark_unclosed();
            self.state = OpenState::Normal;
        }
    }

    fn into_anchors(self) -> Vec<(usize, Anchor)> {
        self.anchors
    }
}
