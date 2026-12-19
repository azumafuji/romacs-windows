//! A frame's rows in order: the windows', then the bars' (the tab bar and
//! the pane headers), each part shared by every copy of the frame until
//! one changes it (copy on write); a moved cursor paints the bars again and
//! leaves the windows' rows shared. Read, they are one sequence of glyphs.
//!
//! A row is placed from a frozen one (`PlacedRow`), or a run of glyphs
//! made one by one (`FrameRow::Loose`). A change to some glyphs copies
//! only the rows they are in: a placed row changed becomes a run of its
//! glyphs as they read.

use std::borrow::Cow;
use std::sync::Arc;

use super::{PlacedRow, RowFlags};
use crate::frame_glyphs::FrameGlyph;

/// One row of a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameRow {
    Placed(PlacedRow),
    /// Glyphs made one by one, frame-absolute, and the media among them.
    Loose { glyphs: Arc<Vec<FrameGlyph>>, flags: RowFlags },
}

/// GLYPH's media, as a row's flags.
fn flags_of(glyph: &FrameGlyph) -> RowFlags {
    RowFlags {
        images: matches!(glyph, FrameGlyph::Image { .. }),
        surfaces: matches!(glyph, FrameGlyph::Surface { .. }),
        composed: false,
        marks: matches!(glyph, FrameGlyph::Stretch { tree, rule, .. } if tree.is_some() || rule.is_some()),
    }
}

fn add(flags: &mut RowFlags, other: RowFlags) {
    flags.images |= other.images;
    flags.surfaces |= other.surfaces;
    flags.composed |= other.composed;
    flags.marks |= other.marks;
}

fn loose(glyphs: Vec<FrameGlyph>) -> FrameRow {
    let mut flags = RowFlags::default();
    for glyph in &glyphs { add(&mut flags, flags_of(glyph)); }
    FrameRow::Loose { glyphs: Arc::new(glyphs), flags }
}

impl FrameRow {
    /// How many glyphs it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Placed(placed) => placed.row.glyphs.len(),
            Self::Loose { glyphs, .. } => glyphs.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What it holds.
    #[must_use]
    pub fn flags(&self) -> RowFlags {
        match self {
            Self::Placed(placed) => placed.row.flags,
            Self::Loose { flags, .. } => *flags,
        }
    }

    /// Its glyph AT, as a frame's.
    #[must_use]
    pub fn glyph(&self, at: usize) -> Option<FrameGlyph> {
        match self {
            Self::Placed(placed) => placed.row.glyphs.get(at).map(|glyph| super::view::glyph(placed, glyph)),
            Self::Loose { glyphs, .. } => glyphs.get(at).cloned(),
        }
    }

    /// Its glyphs, as a frame's.
    pub fn glyphs(&self) -> impl Iterator<Item = FrameGlyph> + '_ {
        (0..self.len()).filter_map(|at| self.glyph(at))
    }

    /// Its glyphs, as a frame's: a run's borrowed, a placed row's read.
    pub fn glyph_refs(&self) -> impl Iterator<Item = Cow<'_, FrameGlyph>> + '_ {
        let run = match self {
            Self::Loose { glyphs, .. } => &glyphs[..],
            Self::Placed(_) => &[],
        };
        let placed = matches!(self, Self::Placed(_)).then(|| self.glyphs().map(Cow::Owned));
        run.iter().map(Cow::Borrowed).chain(placed.into_iter().flatten())
    }

    /// Change each glyph from FROM on with CHANGE, given its index from
    /// FIRST, while KEEP: a run in place, a placed row made its glyphs' run
    /// when one changes.
    fn update(&mut self, (first, from): (usize, usize), change: &mut impl FnMut(usize, &mut FrameGlyph), keep: impl Fn(usize) -> bool) {
        let Self::Loose { glyphs, .. } = self else {
            let mut glyphs: Vec<FrameGlyph> = self.glyphs().collect();
            let mut changed = false;
            for (at, glyph) in glyphs.iter_mut().enumerate().skip(from).take_while(|(at, _)| keep(first + at)) {
                let was = glyph.clone();
                change(first + at, glyph);
                changed |= *glyph != was;
            }
            if changed { *self = loose(glyphs); }
            return;
        };
        let mut kinds = false;
        for at in (from..glyphs.len()).take_while(|at| keep(first + at)) {
            let mut glyph = glyphs[at].clone();
            change(first + at, &mut glyph);
            if glyph != glyphs[at] {
                kinds |= std::mem::discriminant(&glyph) != std::mem::discriminant(&glyphs[at]);
                Arc::make_mut(glyphs)[at] = glyph;
            }
        }
        if kinds {
            let glyphs = std::mem::take(Arc::make_mut(glyphs));
            *self = loose(glyphs);
        }
    }

    /// Keep its glyphs KEEP says, keeping every glyph before FROM unconditionally.
    fn retain_from(&mut self, from: usize, keep: &mut impl FnMut(&FrameGlyph) -> bool) -> usize {
        let len = self.len();
        if from >= len { return 0; }
        let kept: Vec<bool> = self.glyphs().skip(from).map(|glyph| keep(&glyph)).collect();
        if kept.iter().all(|kept| *kept) { return 0; }
        let mut glyphs: Vec<FrameGlyph> = self.glyphs().collect();
        let mut at = 0;
        glyphs.retain(|_| {
            let idx = at;
            at += 1;
            idx < from || kept[idx - from]
        });
        let removed = len - glyphs.len();
        *self = loose(glyphs);
        removed
    }

    /// Keep its glyphs KEEP says.
    fn retain(&mut self, keep: &mut impl FnMut(&FrameGlyph) -> bool) {
        self.retain_from(0, keep);
    }
}

/// The `(row_index, offset_in_row)` of glyph INDEX inside ROWS (whose glyphs
/// sum to TOTAL), walking from the nearer end so tail lookups are O(1).
fn locate_row(rows: &[FrameRow], total: usize, index: usize) -> Option<(usize, usize)> {
    if index >= total { return None; }
    if index <= total / 2 {
        let mut at = index;
        for (i, row) in rows.iter().enumerate() {
            if at < row.len() { return Some((i, at)); }
            at -= row.len();
        }
        None
    } else {
        let mut rem = total - index;
        for (i, row) in rows.iter().enumerate().rev() {
            if rem <= row.len() { return Some((i, row.len() - rem)); }
            rem -= row.len();
        }
        None
    }
}

/// The glyphs of a `FrameGlyphBuffer`, row by row: the windows', then the
/// bars'.
#[derive(Clone, Default)]
pub struct FrameRows {
    body: Arc<Vec<FrameRow>>,
    bars: Arc<Vec<FrameRow>>,
    /// Whether a row added now is a bar's.
    at_bars: bool,
    /// How many glyphs the body and the bars hold.
    counts: [usize; 2],
}

impl FrameRows {
    /// Whether these are OTHER's very rows, not a copy, the bars aside.
    #[must_use]
    pub fn shares(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.body, &other.body)
    }

    /// From here on, the rows added are the bars'.
    pub fn begin_bars(&mut self) {
        self.at_bars = true;
    }

    /// The rows as they were before `begin_bars`: the bars' are gone and
    /// the windows' stay shared.
    pub fn drop_bars(&mut self) {
        (self.bars, self.at_bars, self.counts[1]) = (Arc::default(), false, 0);
    }

    /// The rows rows are added to now, ADDED more glyphs counted in them.
    fn adding(&mut self, added: usize) -> &mut Vec<FrameRow> {
        self.counts[usize::from(self.at_bars)] += added;
        Arc::make_mut(if self.at_bars { &mut self.bars } else { &mut self.body })
    }

    /// Count the glyphs anew.
    fn recount(&mut self) {
        self.counts = [&self.body, &self.bars].map(|rows| rows.iter().map(FrameRow::len).sum());
    }

    /// Add PLACED, a frozen row.
    pub fn place(&mut self, placed: PlacedRow) {
        let len = placed.row.glyphs.len();
        self.adding(len).push(FrameRow::Placed(placed));
    }

    /// Add GLYPH to the run of glyphs last added, or a new one.
    pub fn push(&mut self, glyph: FrameGlyph) {
        let added = flags_of(&glyph);
        let rows = self.adding(1);
        if let Some(FrameRow::Loose { glyphs, flags }) = rows.last_mut() {
            Arc::make_mut(glyphs).push(glyph);
            add(flags, added);
        } else {
            rows.push(FrameRow::Loose { glyphs: Arc::new(vec![glyph]), flags: added });
        }
    }

    /// Every row, the windows' then the bars'.
    #[must_use = "the rows are only read"]
    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &FrameRow> + Clone {
        self.body.iter().chain(self.bars.iter())
    }

    /// The bars' rows alone.
    #[must_use]
    pub fn bar_rows(&self) -> &[FrameRow] {
        &self.bars
    }

    /// Every glyph, as a frame's.
    pub fn glyphs(&self) -> impl Iterator<Item = FrameGlyph> + '_ {
        self.rows().flat_map(FrameRow::glyphs)
    }

    /// The glyphs of the rows whose flags WANT takes, as a frame's.
    pub fn glyphs_where<'a>(&'a self, want: impl Fn(RowFlags) -> bool + 'a) -> impl Iterator<Item = Cow<'a, FrameGlyph>> + 'a {
        self.rows().filter(move |row| want(row.flags())).flat_map(FrameRow::glyph_refs)
    }

    /// The glyphs made one by one, in order: every background, border and
    /// fringe bitmap is one; a placed row holds none.
    pub fn loose_glyphs(&self) -> impl Iterator<Item = &FrameGlyph> + '_ {
        self.rows().flat_map(|row| match row {
            FrameRow::Loose { glyphs, .. } => glyphs.iter(),
            FrameRow::Placed(_) => [].iter(),
        })
    }

    /// How many glyphs there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.counts[0] + self.counts[1]
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What any row holds.
    #[must_use]
    pub fn flags(&self) -> RowFlags {
        let mut flags = RowFlags::default();
        self.rows().for_each(|row| add(&mut flags, row.flags()));
        flags
    }

    /// The glyph at INDEX, as a frame's.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<FrameGlyph> {
        let (rows, total, at) = if index < self.counts[0] {
            (&self.body[..], self.counts[0], index)
        } else {
            (&self.bars[..], self.counts[1], index - self.counts[0])
        };
        let (row, offset) = locate_row(rows, total, at)?;
        rows[row].glyph(offset)
    }

    /// The last glyph, as a frame's.
    #[must_use]
    pub fn last(&self) -> Option<FrameGlyph> {
        self.rows().rev().find(|row| !row.is_empty()).and_then(|row| row.glyph(row.len() - 1))
    }

    /// Every glyph from FROM on, as a frame's: the rows before it skipped whole.
    pub fn glyphs_from(&self, from: usize) -> impl Iterator<Item = FrameGlyph> + '_ {
        let (body, bars, skip) = if from < self.counts[0] {
            let (row, offset) = locate_row(&self.body, self.counts[0], from).unwrap_or((self.body.len(), 0));
            (&self.body[row..], &self.bars[..], offset)
        } else {
            let (row, offset) = locate_row(&self.bars, self.counts[1], from - self.counts[0]).unwrap_or((self.bars.len(), 0));
            (&[][..], &self.bars[row..], offset)
        };
        let mut rows = body.iter().chain(bars.iter());
        let first = rows.next();
        first.into_iter().flat_map(move |row| row.glyphs().skip(skip)).chain(rows.flat_map(FrameRow::glyphs))
    }

    /// Change each glyph of RANGE with CHANGE, given its index, copying
    /// only the rows a change is in.
    pub fn update(&mut self, range: std::ops::Range<usize>, mut change: impl FnMut(usize, &mut FrameGlyph)) {
        if range.is_empty() { return; }
        let body_len = self.counts[0];
        let parts = [(&mut self.body, 0usize, body_len), (&mut self.bars, body_len, self.counts[1])];
        for (part, offset, len) in parts {
            if range.start >= offset + len || range.end <= offset { continue; }
            let local_start = range.start.saturating_sub(offset);
            let Some((start_row, start_in_row)) = locate_row(part, len, local_start) else { continue };
            let mut first = offset + local_start - start_in_row;
            for row in &mut Arc::make_mut(part)[start_row..] {
                if first >= range.end { break; }
                let row_len = row.len();
                row.update((first, range.start.saturating_sub(first)), &mut change, |at| at < range.end);
                first += row_len;
            }
        }
    }

    /// Change each glyph in rows passing `row_filter` with CHANGE, skipping
    /// non-matching rows without unpacking or copying them.
    pub fn update_rows(&mut self, mut row_filter: impl FnMut(&FrameRow) -> bool, mut change: impl FnMut(usize, &mut FrameGlyph)) {
        let body_len = self.counts[0];
        for (part, mut first) in [(&mut self.body, 0usize), (&mut self.bars, body_len)] {
            if !part.iter().any(&mut row_filter) { continue; }
            for row in Arc::make_mut(part) {
                let row_len = row.len();
                if row_filter(row) {
                    row.update((first, 0), &mut change, |_| true);
                }
                first += row_len;
            }
        }
    }

    /// Keep the glyphs KEEP says in rows passing `row_filter`, skipping
    /// non-matching rows without unpacking or copying them.
    pub fn retain_rows(&mut self, mut row_filter: impl FnMut(&FrameRow) -> bool, mut keep: impl FnMut(&FrameGlyph) -> bool) {
        let [body_count, bars_count] = &mut self.counts;
        let parts = [(&mut self.body, body_count), (&mut self.bars, bars_count)];
        for (part, count) in parts {
            if !part.iter().any(&mut row_filter) { continue; }
            let rows = Arc::make_mut(part);
            let mut removed = 0usize;
            for row in rows.iter_mut() {
                if row_filter(row) { removed += row.retain_from(0, &mut keep); }
            }
            if removed > 0 {
                rows.retain(|row| !row.is_empty());
                *count -= removed;
            }
        }
    }

    /// Keep every glyph before FROM, and from FROM on keep the glyphs KEEP
    /// says, in one pass, skipping untouched rows before FROM.
    pub fn retain_from(&mut self, from: usize, mut keep: impl FnMut(&FrameGlyph) -> bool) {
        let body_len = self.counts[0];
        let [body_count, bars_count] = &mut self.counts;
        let parts = [(&mut self.body, 0usize, body_count), (&mut self.bars, body_len, bars_count)];
        for (part, offset, count) in parts {
            let len = *count;
            if from >= offset + len { continue; }
            let local = from.saturating_sub(offset);
            let Some((start_row, start_in_row)) = locate_row(part, len, local) else { continue };
            let rows = Arc::make_mut(part);
            let mut removed = rows[start_row].retain_from(start_in_row, &mut keep);
            for row in &mut rows[start_row + 1..] {
                removed += row.retain_from(0, &mut keep);
            }
            if removed > 0 {
                let mut write = start_row;
                for read in start_row..rows.len() {
                    if !rows[read].is_empty() {
                        if write != read { rows.swap(write, read); }
                        write += 1;
                    }
                }
                rows.truncate(write);
                *count -= removed;
            }
        }
    }

    /// Keep the glyphs KEEP says, in order, copying only the rows one went from.
    pub fn retain(&mut self, mut keep: impl FnMut(&FrameGlyph) -> bool) {
        for part in [&mut self.body, &mut self.bars] {
            let rows = Arc::make_mut(part);
            for row in rows.iter_mut() { row.retain(&mut keep); }
            rows.retain(|row| !row.is_empty());
        }
        self.recount();
    }

    /// Take the glyph at INDEX out.
    pub fn remove(&mut self, index: usize) -> Option<FrameGlyph> {
        let (mut at, mut part) = (index, 0);
        if at >= self.counts[0] { (at, part) = (at - self.counts[0], 1); }
        let rows = Arc::make_mut(if part == 0 { &mut self.body } else { &mut self.bars });
        for (k, row) in rows.iter_mut().enumerate() {
            if at >= row.len() { at -= row.len(); continue; }
            let glyph = row.glyph(at)?;
            let mut seen = 0;
            row.retain(&mut |_| { seen += 1; seen - 1 != at });
            if row.is_empty() { rows.remove(k); }
            self.counts[part] -= 1;
            return Some(glyph);
        }
        None
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

impl std::fmt::Debug for FrameRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.glyphs()).finish()
    }
}

/// Two frames' rows are alike when their glyphs read alike, however they
/// are cut into rows and whatever ids the rows have.
impl PartialEq for FrameRows {
    fn eq(&self, other: &Self) -> bool {
        (self.shares(other) && Arc::ptr_eq(&self.bars, &other.bars))
            || (self.len() == other.len() && self.glyphs().eq(other.glyphs()))
    }
}

impl From<Vec<FrameGlyph>> for FrameRows {
    fn from(glyphs: Vec<FrameGlyph>) -> Self {
        let counts = [glyphs.len(), 0];
        let body = if glyphs.is_empty() { vec![] } else { vec![loose(glyphs)] };
        Self { body: Arc::new(body), counts, ..Self::default() }
    }
}

impl Extend<FrameGlyph> for FrameRows {
    fn extend<I: IntoIterator<Item = FrameGlyph>>(&mut self, glyphs: I) {
        glyphs.into_iter().for_each(|glyph| self.push(glyph));
    }
}

#[cfg(test)]
mod frame_rows_tests {
    use super::*;
    use crate::display_rows::{DisplayRow, Look, RowGlyph, RowInk, RowKind};
    use crate::face::BoxVerticalEdges;
    use crate::frame_glyphs::{DisplaySlotId, GlyphRowRole};
    use crate::types::{Color, DisplayWindowId, FaceId};

    fn placed_row(y: f32, count: u16, start_ch: u32) -> PlacedRow {
        let glyphs: Vec<RowGlyph> = (0..count).map(|i| RowGlyph {
            x: f32::from(i) * 8.0, y: 0.0, dy: 0.0, width: 8.0, height: 16.0, ascent: 12.0,
            ch: start_ch + u32::from(i), byte: u32::from(i), slot: 0, kind: RowKind::Char,
            look: Look::new(BoxVerticalEdges::Both, RowInk::Face),
        }).collect();
        PlacedRow {
            origin: (0.0, y), window: DisplayWindowId::new(1), role: GlyphRowRole::Text,
            clip: None, ink_clip: None, cell: (8.0, 16.0),
            palette: Arc::from([FaceId::new(1), FaceId::new(1), FaceId::new(1)]),
            row: Arc::new(DisplayRow::new(glyphs, vec![]).lasting()),
        }
    }

    #[test]
    fn tail_get_glyphs_from_update_and_retain_from_match_linear() {
        let mut rows = FrameRows::default();
        for r in 0..40u16 {
            rows.place(placed_row(f32::from(r * 16), 10, u32::from(b'a')));
        }
        rows.begin_bars();
        for i in 0..15u16 {
            rows.push(FrameGlyph::Stretch {
                window_id: DisplayWindowId::new(1), row_role: GlyphRowRole::ModeLine, clip_rect: None,
                slot_id: DisplaySlotId { window_id: DisplayWindowId::new(1), row: 40, col: i },
                x: f32::from(i) * 8.0, y: 640.0, width: 8.0, height: 16.0, bg: Color::BLACK,
                face_id: FaceId::new(2), box_vertical_edges: BoxVerticalEdges::Both, tree: None, rule: None,
            });
        }
        assert_eq!(rows.len(), 415);
        let all: Vec<FrameGlyph> = rows.glyphs().collect();
        for idx in [0, 1, 9, 10, 199, 200, 399, 400, 414] {
            assert_eq!(rows.get(idx), Some(all[idx].clone()), "get({idx})");
            assert_eq!(rows.glyphs_from(idx).collect::<Vec<_>>(), all[idx..], "glyphs_from({idx})");
        }
        assert_eq!(rows.get(415), None);
        // Updating a bar glyph keeps body Arc shared.
        let cloned = rows.clone();
        rows.update(414..415, |_, g| if let FrameGlyph::Stretch { width, .. } = g { *width = 99.0; });
        assert!(rows.shares(&cloned), "bar update must preserve body COW sharing");
        assert!(matches!(rows.get(414), Some(FrameGlyph::Stretch { width, .. }) if width.to_bits() == 99.0f32.to_bits()));
        // retain_from removes only matching glyphs from index >= from.
        rows.retain_from(395, |g| !matches!(g, FrameGlyph::Stretch { .. }));
        assert_eq!(rows.len(), 400);
        assert_eq!(rows.glyphs().collect::<Vec<_>>(), all[..400]);
    }
}
