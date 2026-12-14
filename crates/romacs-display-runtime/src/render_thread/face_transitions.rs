//! Face transitions: text that changes face where it stands (a keyword
//! fontified, Org `*bold*` closed, a link recoloured) eases into its new
//! colour over `MotionConfig::face_transition_ms` instead of snapping.
//!
//! Pure render-thread state, driven by explicit instants: `observe` compares
//! each committed frame's text cells with the last one's, `paint` recolours
//! the transitioning cells of the copy about to be drawn, and `tick` and
//! `deadline` pace the redraws until every transition has settled.  No Lisp
//! runs and the evaluator never waits.
//!
//! A cell transitions only when the same character stayed at the same place
//! in the same window, on the same background, and its foreground, weight or
//! slant changed.  A background change (hl-line, region, isearch) stays
//! instant, and so does a frame that changed too much to be a recolouring:
//! a window whose text mostly moved (scrolling, another buffer) or more than
//! `MAX_BULK_CELLS` cells changing at once (a theme, a whole refontification).
//!
//! A transitioning cell is drawn in a copy of its face with an eased
//! foreground.  The copy's id is derived from the face and the quantized
//! colour, so it means the same face in every frame that names it and a
//! retained root picture repaints just the cells that changed.
use romacs_display_protocol::display_rows::{DisplayRow, FrameRow, PlacedRow, RowKind};
use romacs_display_protocol::font::CharFontTable;
use romacs_display_protocol::{Color, FaceAttributes, FaceId, FrameFaceMap, FrameGlyph, FrameGlyphBuffer, GlyphRowRole};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a transitioning frame is redrawn.
const FRAME: Duration = Duration::from_micros(16_667);

/// Past this many cells changing face in one frame, the change is instant.
const MAX_BULK_CELLS: usize = 160;

/// The share of a window's cells, as a fraction, that must keep their
/// character in place for its changes to read as recolouring rather than
/// new text: three quarters.
const STABLE_SHARE: (usize, usize) = (3, 4);

/// How far towards its background a cell that changed only weight or slant
/// starts, so the new shape settles in rather than popping.
const RESTYLE_SOFTEN: f32 = 0.2;

/// Synthesized face ids live at and above this one; layout's are far below.
const SYNTHETIC_FACES: u32 = 0x8000_0000;

/// Steps per colour channel a transition is drawn in.
const LEVELS: f32 = 4095.0;

/// Where a text cell is drawn: its window, then its y and x bits.
type CellKey = (i64, u32, u32);

/// A colour quantized to `LEVELS` steps a channel, alpha last.
type Ink = [u16; 4];

/// What a text cell shows, as far as a transition cares.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cell {
    ch: char,
    fg: Color,
    bg: Color,
    weight: u16,
    italic: bool,
}

#[derive(Clone, Copy, Debug)]
struct Transition {
    ch: char,
    from: Color,
    to: Color,
    start: Instant,
    duration: Duration,
}

impl Transition {
    /// Its colour at NOW, cubic ease-out.
    fn color(&self, now: Instant) -> Color {
        let span = self.duration.as_secs_f32().max(f32::EPSILON);
        let u = (now.saturating_duration_since(self.start).as_secs_f32() / span).clamp(0.0, 1.0);
        lerp(self.from, self.to, 1.0 - (1.0 - u).powi(3))
    }

    fn settled(&self, now: Instant) -> bool {
        now >= self.start + self.duration
    }
}

/// How a cell that kept its character changed between two frames.
enum Fate {
    /// Not something to ease: its background changed.
    Instant,
    /// Unchanged.
    Same,
    /// Changed face: ease in from this colour.
    From(Color),
}

/// What comparing two frames found.
struct Changes {
    /// Transitions to start, at most `MAX_BULK_CELLS` + 1 of them, all in
    /// stable windows.
    started: Vec<(CellKey, Transition)>,
    /// Running transitions whose cells still show their target.
    kept: Vec<(CellKey, Transition)>,
    /// More than `MAX_BULK_CELLS` cells would ease at once, running and
    /// new together: none does.
    bulk: bool,
}

/// Inline-or-heap palette styles for a `PlacedRow`: single-slot rows (3 inks)
/// avoid heap allocation on every `observe`.
#[derive(PartialEq)]
enum PaletteStyles {
    Inline { len: u8, items: [Option<Cell>; 3] },
    Heap(Box<[Option<Cell>]>),
}

fn hash_cell(hasher: &mut rustc_hash::FxHasher, cell: Option<Cell>) {
    use std::hash::Hash;
    if let Some(c) = cell {
        (1u8, c.fg.r.to_bits(), c.fg.g.to_bits(), c.fg.b.to_bits(), c.fg.a.to_bits(),
         c.bg.r.to_bits(), c.bg.g.to_bits(), c.bg.b.to_bits(), c.bg.a.to_bits(),
         c.weight, c.italic).hash(hasher);
    } else {
        0u8.hash(hasher);
    }
}

impl PaletteStyles {
    fn from_placed(placed: &PlacedRow, faces: &FrameFaceMap) -> (Self, u64) {
        use std::hash::Hasher;
        let mut hasher = rustc_hash::FxHasher::default();
        if let Ok(len) = u8::try_from(placed.palette.len()) && len <= 3 {
            let mut items = [None; 3];
            for (dst, &id) in items.iter_mut().zip(placed.palette.iter()) {
                let cell = face_cell(faces, id);
                hash_cell(&mut hasher, cell);
                *dst = cell;
            }
            return (Self::Inline { len, items }, hasher.finish());
        }
        let boxed: Box<[Option<Cell>]> = placed.palette.iter().map(|&id| {
            let cell = face_cell(faces, id);
            hash_cell(&mut hasher, cell);
            cell
        }).collect();
        (Self::Heap(boxed), hasher.finish())
    }

    fn get(&self, idx: usize) -> Option<Cell> {
        match self {
            Self::Inline { len, items } => (idx < usize::from(*len)).then(|| items[idx]).flatten(),
            Self::Heap(items) => items.get(idx).copied().flatten(),
        }
    }
}

/// Cached identity and resolved palette styles of a lasting `PlacedRow`.
struct KeptRow {
    window: i64,
    origin_x: f32,
    origin_y: f32,
    row: Arc<DisplayRow>,
    palette: PaletteStyles,
    palette_hash: u64,
    /// Cached plain-char count, computed lazily once and carried across unchanged frames.
    char_count: std::cell::Cell<Option<usize>>,
}

impl KeptRow {
    fn from_placed(placed: &PlacedRow, faces: &FrameFaceMap) -> Self {
        let (palette, palette_hash) = PaletteStyles::from_placed(placed, faces);
        Self {
            window: placed.window.get(),
            origin_x: placed.origin.0,
            origin_y: placed.origin.1,
            row: Arc::clone(&placed.row),
            palette,
            palette_hash,
            char_count: std::cell::Cell::new(None),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.row.id == other.row.id
            && self.origin_x.to_bits() == other.origin_x.to_bits()
            && self.origin_y.to_bits() == other.origin_y.to_bits()
            && self.palette_hash == other.palette_hash
            && self.palette == other.palette
    }

    fn y_range(&self) -> (f32, f32) {
        (self.origin_y + self.row.extent.0, self.origin_y + self.row.extent.1)
    }

    fn char_count(&self) -> usize {
        if let Some(n) = self.char_count.get() { return n; }
        let n = self.row.glyphs.iter().filter(|g| {
            g.kind == RowKind::Char && self.palette.get(g.look.ink().at(g.slot)).is_some()
        }).count();
        self.char_count.set(Some(n));
        n
    }

    fn unpack(&self, out: &mut Vec<(CellKey, Cell)>) {
        for g in &self.row.glyphs {
            if g.kind != RowKind::Char { continue; }
            let Some(look) = self.palette.get(g.look.ink().at(g.slot)) else { continue };
            let ch = char::from_u32(g.ch).unwrap_or(char::REPLACEMENT_CHARACTER);
            let x = self.origin_x + g.x;
            let at = self.origin_y + g.y;
            let y = if g.dy == 0.0 { at } else { at + g.dy };
            out.push(((self.window, y.to_bits(), x.to_bits()), Cell { ch, ..look }));
        }
    }
}

#[derive(Default)]
pub(crate) struct FaceTransitions {
    /// The last observed frame's text cells, sorted by key (loose / fallback path).
    cells: Vec<(CellKey, Cell)>,
    /// The last observed frame's lasting placed text rows (fast path).
    rows: Vec<KeptRow>,
    /// The cells of the frame being observed; its allocation is kept.
    scratch: Vec<(CellKey, Cell)>,
    active: FxHashMap<CellKey, Transition>,
    /// When the next redraw is due, while one is owed.
    next_frame: Option<Instant>,
    unfocused: bool,
    occluded: bool,
}

impl FaceTransitions {
    /// Compare FRAME, committed at NOW, with the last frame, and start a
    /// transition over DURATION for each cell that changed face in place.
    pub(crate) fn observe(&mut self, frame: &FrameGlyphBuffer, now: Instant, duration: Duration) {
        if duration.is_zero() || self.halted() {
            self.settle();
            return;
        }
        // Finished ones neither go on nor count towards the cap.
        self.prune(now);
        let new_rows = match collect_placed_rows(frame) {
            Some(new_rows) if self.cells.is_empty() => {
                self.observe_placed(new_rows, now, duration);
                return;
            }
            other => other,
        };
        if !self.rows.is_empty() {
            unpack_kept_rows(&self.rows, &mut self.cells);
            self.rows.clear();
        }
        snapshot(frame, &mut self.scratch);
        let changes = self.compare(now, duration);
        if let Some(new_rows) = new_rows {
            self.cells.clear();
            self.rows = new_rows;
        } else {
            std::mem::swap(&mut self.cells, &mut self.scratch);
        }
        self.apply_changes(changes, now);
    }

    fn apply_changes(&mut self, Changes { started, kept, bulk }: Changes, now: Instant) {
        self.active = kept.into_iter().collect();
        if bulk {
            self.active.clear();
        } else if !started.is_empty() {
            self.active.extend(started);
            self.next_frame = Some(now + FRAME);
        }
    }

    /// Row-identity diffing for frames whose text rows are all lasting `PlacedRow`s:
    /// unchanged rows are skipped in O(1) without unpacking glyphs.
    fn observe_placed(&mut self, new_rows: Vec<KeptRow>, now: Instant, duration: Duration) {
        let mut prev_by_key: FxHashMap<(i64, u32), usize> =
            FxHashMap::with_capacity_and_hasher(self.rows.len(), rustc_hash::FxBuildHasher);
        for (i, row) in self.rows.iter().enumerate() {
            prev_by_key.insert((row.window, row.origin_y.to_bits()), i);
        }
        let mut prev_matched = vec![false; self.rows.len()];
        let mut new_matched = vec![false; new_rows.len()];
        for (j, new_row) in new_rows.iter().enumerate() {
            if let Some(&i) = prev_by_key.get(&(new_row.window, new_row.origin_y.to_bits()))
                && self.rows[i].matches(new_row)
            {
                if let Some(n) = self.rows[i].char_count.get() { new_row.char_count.set(Some(n)); }
                (prev_matched[i], new_matched[j]) = (true, true);
            }
        }
        if prev_matched.iter().all(|&m| m) && new_matched.iter().all(|&m| m) {
            self.rows = new_rows;
            return;
        }
        promote_overlapping(&self.rows, &new_rows, &mut prev_matched, &mut new_matched);
        let changes = self.diff_placed(&new_rows, &prev_matched, &new_matched, now, duration);
        for (j, new_row) in new_rows.iter().enumerate() {
            if new_matched[j] && new_row.char_count.get().is_none()
                && let Some(&i) = prev_by_key.get(&(new_row.window, new_row.origin_y.to_bits()))
            {
                new_row.char_count.set(self.rows[i].char_count.get());
            }
        }
        self.rows = new_rows;
        self.apply_changes(changes, now);
    }

    fn diff_placed(&self, new_rows: &[KeptRow], prev_matched: &[bool], new_matched: &[bool], now: Instant, duration: Duration) -> Changes {
        let mut counts: Vec<WindowCount> = Vec::new();
        let (mut prev_diff, mut new_diff) = (Vec::new(), Vec::new());
        for (row, &matched) in self.rows.iter().zip(prev_matched) {
            if matched {
                let c = row.char_count();
                let wc = window_count(&mut counts, row.window);
                (wc.before, wc.now, wc.kept) = (wc.before + c, wc.now + c, wc.kept + c);
            } else {
                row.unpack(&mut prev_diff);
            }
        }
        for (row, &matched) in new_rows.iter().zip(new_matched) {
            if !matched { row.unpack(&mut new_diff); }
        }
        sort_cells(&mut prev_diff);
        sort_cells(&mut new_diff);
        for ((window, ..), _) in &prev_diff { window_count(&mut counts, *window).before += 1; }
        join(&prev_diff, &new_diff, |(window, ..), prev, cell| {
            let wc = window_count(&mut counts, window);
            wc.now += 1;
            wc.kept += usize::from(prev.is_some_and(|p| p.ch == cell.ch));
        });
        let stable: FxHashSet<i64> = counts.iter().filter(|c| c.stable()).map(|c| c.window).collect();
        let mut changes = Changes { started: Vec::new(), kept: Vec::new(), bulk: false };
        keep_matched_active(&self.active, new_rows, new_matched, &stable, [&prev_diff, &new_diff], &mut changes.kept);
        self.collect_diff(&prev_diff, &new_diff, &stable, now, duration, &mut changes);
        changes.bulk = changes.started.len() + changes.kept.len() > MAX_BULK_CELLS;
        changes
    }

    fn collect_diff(&self, old: &[(CellKey, Cell)], new: &[(CellKey, Cell)], stable: &FxHashSet<i64>, now: Instant, duration: Duration, changes: &mut Changes) {
        join(old, new, |key, prev, new| {
            if !stable.contains(&key.0) { return; }
            let Some(prev) = prev.filter(|prev| prev.ch == new.ch) else { return };
            let running = if self.active.is_empty() { None } else { self.active.get(&key) };
            match fate(prev, new) {
                Fate::Instant => {}
                Fate::Same => changes.kept.extend(running.filter(|t| t.to == new.fg).map(|t| (key, *t))),
                Fate::From(_) if changes.started.len() > MAX_BULK_CELLS => {}
                Fate::From(from) => {
                    let from = running.map_or(from, |t| t.color(now));
                    changes.started.push((key, Transition { ch: new.ch, from, to: new.fg, start: now, duration }));
                }
            }
        });
    }

    /// What changed from the last cells to the new (`scratch`) at NOW, in
    /// windows that kept their text in place: only their cells count
    /// towards the bulk cap, and no more than it plus one are collected.
    fn compare(&self, now: Instant, duration: Duration) -> Changes {
        let stable: FxHashSet<i64> = stable_windows(&self.cells, &self.scratch).into_iter().collect();
        let mut changes = Changes { started: Vec::new(), kept: Vec::new(), bulk: false };
        self.collect_diff(&self.cells, &self.scratch, &stable, now, duration, &mut changes);
        // Running and new together: more than the cap easing at once is bulk.
        changes.bulk = changes.started.len() + changes.kept.len() > MAX_BULK_CELLS;
        changes
    }

    /// Recolour FRAME, a frame about to be drawn, where its cells are
    /// transitioning at NOW.  FRAME is copied only when one is drawn; whether
    /// one was.  Every draw comes here: one that finds every transition
    /// settled draws the settled colours itself, so no further redraw is
    /// owed.
    pub(crate) fn paint(&mut self, frame: &mut Arc<FrameGlyphBuffer>, now: Instant) -> bool {
        self.prune(now);
        if self.active.is_empty() {
            self.next_frame = None;
            return false;
        }
        let active_ys = index_active_ys(&self.active);
        if !frame.rows.rows().any(|row| row_overlaps_active(row, &active_ys)) {
            return false;
        }
        let frame = Arc::make_mut(frame);
        let FrameGlyphBuffer { rows, faces, char_fonts, .. } = frame;
        let mut made: FxHashMap<(FaceId, Ink), Option<FaceId>> = FxHashMap::default();
        let mut changed = false;
        rows.update_rows(|row| row_overlaps_active(row, &active_ys), |_, glyph| {
            let FrameGlyph::Char { window_id, row_role: GlyphRowRole::Text, composed: None, x, y, char, face_id, .. } = glyph else {
                return;
            };
            let Some(t) = self.active.get(&(window_id.get(), y.to_bits(), x.to_bits())) else { return };
            if t.ch != *char || faces.get(face_id).is_none_or(|face| face.foreground != t.to) {
                return;
            }
            let ink = quantize(t.color(now));
            let Some(id) = *made.entry((*face_id, ink)).or_insert_with(|| synthesize(faces, *face_id, ink)) else {
                return;
            };
            mirror_char_font(char_fonts, *face_id, id, *char);
            *face_id = id;
            changed = true;
        });
        if changed {
            // Its glyphs are no longer the producer's: a retained picture of
            // the same layout must not stand in for it.
            frame.layout_identity = 0;
        }
        changed
    }

    /// Whether a transition runs: whether `paint` may change a frame.
    pub(crate) fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Whether a redraw is due at NOW: one while transitions run, and one
    /// more once they have settled unless a draw already showed that.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        if self.next_frame.is_none_or(|due| now < due) {
            return false;
        }
        self.prune(now);
        self.next_frame = self.is_active().then(|| now + FRAME);
        true
    }

    /// When the next redraw is due; None once everything has settled.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.next_frame
    }

    pub(crate) fn focus(&mut self, focused: bool) {
        self.unfocused = !focused;
        if !focused { self.settle(); }
    }

    pub(crate) fn occlude(&mut self, occluded: bool) {
        self.occluded = occluded;
        if occluded { self.settle(); }
    }

    fn halted(&self) -> bool {
        self.unfocused || self.occluded
    }

    /// Settle every transition now and forget the frame they started from:
    /// transitions were turned off or the window stopped showing motion.  A
    /// redraw owed by one that ran still comes, and shows the settled colours.
    pub(crate) fn settle(&mut self) {
        self.active.clear();
        self.cells.clear();
        self.rows.clear();
    }

    fn prune(&mut self, now: Instant) {
        self.active.retain(|_, t| !t.settled(now));
    }
}

fn face_cell(faces: &FrameFaceMap, id: FaceId) -> Option<Cell> {
    faces.get(&id).map(|face| Cell {
        ch: '\0',
        fg: face.foreground,
        bg: face.background,
        weight: face.font_weight,
        italic: face.attributes.contains(FaceAttributes::ITALIC),
    })
}

fn sort_cells(cells: &mut [(CellKey, Cell)]) {
    if !cells.is_sorted_by_key(|(key, _)| *key) {
        cells.sort_unstable_by_key(|(key, _)| *key);
    }
}

/// Collect lasting placed text rows of FRAME when every plain text cell lives in
/// a lasting `PlacedRow` with a unique `(window, origin_y)` key.
fn collect_placed_rows(frame: &FrameGlyphBuffer) -> Option<Vec<KeptRow>> {
    let mut out = Vec::new();
    let mut seen: FxHashSet<(i64, u32)> = FxHashSet::default();
    for row in frame.rows.rows() {
        match row {
            FrameRow::Placed(placed) => {
                if placed.role != GlyphRowRole::Text { continue; }
                if !placed.row.id.lasts() || !seen.insert((placed.window.get(), placed.origin.1.to_bits())) {
                    return None;
                }
                out.push(KeptRow::from_placed(placed, &frame.faces));
            }
            FrameRow::Loose { glyphs, .. } => {
                if glyphs.iter().any(|g| matches!(g, FrameGlyph::Char { row_role: GlyphRowRole::Text, composed: None, .. })) {
                    return None;
                }
            }
        }
    }
    Some(out)
}

fn unpack_kept_rows(rows: &[KeptRow], out: &mut Vec<(CellKey, Cell)>) {
    out.clear();
    for row in rows { row.unpack(out); }
    sort_cells(out);
}

/// Whether two row vertical extents can share a glyph Y coordinate: half-open
/// `[top, bot)` when both have positive height (touching adjacent rows do not
/// overlap), closed when either is degenerate.
fn extents_overlap((t1, b1): (f32, f32), (t2, b2): (f32, f32)) -> bool {
    if t1 < b1 && t2 < b2 { t1 < b2 && t2 < b1 } else { t1 <= b2 && t2 <= b1 }
}

/// Whether glyph Y lies within a row's extent `[top, bot)` (or `== top` when degenerate).
#[expect(clippy::float_cmp, reason = "degenerate zero-height row extent matches exact glyph Y")]
fn y_in_extent(y: f32, (top, bot): (f32, f32)) -> bool {
    if top < bot { y >= top && y < bot } else { y == top }
}

/// Unmatch any matched row whose Y extent overlaps an unmatched row in the same
/// window, so cross-row Y collisions are handled identically to a full diff.
fn promote_overlapping(prev: &[KeptRow], new: &[KeptRow], prev_matched: &mut [bool], new_matched: &mut [bool]) {
    let mut dirty: FxHashMap<i64, Vec<(f32, f32)>> = FxHashMap::default();
    for (row, &m) in prev.iter().zip(prev_matched.iter()) {
        if !m { dirty.entry(row.window).or_default().push(row.y_range()); }
    }
    for (row, &m) in new.iter().zip(new_matched.iter()) {
        if !m { dirty.entry(row.window).or_default().push(row.y_range()); }
    }
    let overlaps = |row: &KeptRow, ranges: &[(f32, f32)]| {
        let range = row.y_range();
        ranges.iter().any(|&dirty_range| extents_overlap(range, dirty_range))
    };
    for (row, m) in prev.iter().zip(prev_matched.iter_mut()) {
        if *m && dirty.get(&row.window).is_some_and(|rs| overlaps(row, rs)) { *m = false; }
    }
    for (row, m) in new.iter().zip(new_matched.iter_mut()) {
        if *m && dirty.get(&row.window).is_some_and(|rs| overlaps(row, rs)) { *m = false; }
    }
}

/// Retain active transitions belonging to unchanged matched rows in stable
/// windows, excluding any key already handled by DIFFS (`[prev_diff, new_diff]`).
fn keep_matched_active(
    active: &FxHashMap<CellKey, Transition>, new_rows: &[KeptRow], new_matched: &[bool],
    stable: &FxHashSet<i64>, diffs: [&[(CellKey, Cell)]; 2],
    kept: &mut Vec<(CellKey, Transition)>,
) {
    if active.is_empty() { return; }
    let mut ranges: FxHashMap<i64, Vec<(f32, f32)>> = FxHashMap::default();
    for (row, &m) in new_rows.iter().zip(new_matched) {
        if m && stable.contains(&row.window) {
            ranges.entry(row.window).or_default().push(row.y_range());
        }
    }
    for (&key, &t) in active {
        if diffs.iter().any(|diff| diff.binary_search_by_key(&key, |(k, _)| *k).is_ok()) {
            continue;
        }
        let y = f32::from_bits(key.1);
        if ranges.get(&key.0).is_some_and(|rs| rs.iter().any(|&range| y_in_extent(y, range))) {
            kept.push((key, t));
        }
    }
}

/// Active transition Y coordinates per window, sorted and deduplicated.
fn index_active_ys(active: &FxHashMap<CellKey, Transition>) -> FxHashMap<i64, Vec<f32>> {
    let mut by_window: FxHashMap<i64, Vec<f32>> = FxHashMap::default();
    for &(window, y_bits, _) in active.keys() {
        by_window.entry(window).or_default().push(f32::from_bits(y_bits));
    }
    for ys in by_window.values_mut() {
        ys.sort_unstable_by(f32::total_cmp);
        ys.dedup();
    }
    by_window
}

/// Whether ROW can hold any active transition in `active_ys`.
fn row_overlaps_active(row: &FrameRow, active_ys: &FxHashMap<i64, Vec<f32>>) -> bool {
    let FrameRow::Placed(placed) = row else { return true };
    if placed.role != GlyphRowRole::Text { return false; }
    let Some(ys) = active_ys.get(&placed.window.get()) else { return false };
    let (top, bot) = (placed.origin.1 + placed.row.extent.0, placed.origin.1 + placed.row.extent.1);
    let at = ys.partition_point(|&y| y < top);
    ys.get(at).is_some_and(|&y| y <= bot)
}

/// FRAME's plain text cells into CELLS, sorted by key.
fn snapshot(frame: &FrameGlyphBuffer, cells: &mut Vec<(CellKey, Cell)>) {
    cells.clear();
    // The last face looked up, as a cell of no character: runs of one face
    // look it up once.
    let mut last: Option<(FaceId, Option<Cell>)> = None;
    for glyph in frame.glyphs() {
        let FrameGlyph::Char { window_id, row_role: GlyphRowRole::Text, composed: None, x, y, char, face_id, .. } = &glyph else {
            continue;
        };
        let look = match last {
            Some((id, look)) if id == *face_id => look,
            _ => {
                let look = face_cell(&frame.faces, *face_id);
                last = Some((*face_id, look));
                look
            }
        };
        let Some(look) = look else { continue };
        cells.push(((window_id.get(), y.to_bits(), x.to_bits()), Cell { ch: *char, ..look }));
    }
    sort_cells(cells);
}

/// Visit each of NEW's cells with OLD's cell at its key, if any.  Both are
/// sorted by key.
fn join(old: &[(CellKey, Cell)], new: &[(CellKey, Cell)], mut visit: impl FnMut(CellKey, Option<&Cell>, &Cell)) {
    let mut i = 0;
    for (key, cell) in new {
        while old.get(i).is_some_and(|(k, _)| k < key) {
            i += 1;
        }
        visit(*key, old.get(i).filter(|(k, _)| k == key).map(|(_, c)| c), cell);
    }
}

/// How NEW differs from PREV, the same character at its place in the last
/// frame.
fn fate(prev: &Cell, new: &Cell) -> Fate {
    if prev.bg != new.bg {
        Fate::Instant
    } else if prev.fg != new.fg {
        Fate::From(prev.fg)
    } else if prev.weight != new.weight || prev.italic != new.italic {
        Fate::From(lerp(new.fg, new.bg, RESTYLE_SOFTEN))
    } else {
        Fate::Same
    }
}

/// The windows of NEW that kept most of OLD's characters in place.
fn stable_windows(old: &[(CellKey, Cell)], new: &[(CellKey, Cell)]) -> Vec<i64> {
    let mut counts: Vec<WindowCount> = Vec::new();
    for ((window, ..), _) in old {
        window_count(&mut counts, *window).before += 1;
    }
    join(old, new, |(window, ..), prev, cell| {
        let count = window_count(&mut counts, window);
        count.now += 1;
        count.kept += usize::from(prev.is_some_and(|prev| prev.ch == cell.ch));
    });
    counts.iter().filter(|c| c.stable()).map(|c| c.window).collect()
}

/// A window's text cells in the last frame and this one, and how many kept
/// their character in place.
struct WindowCount {
    window: i64,
    before: usize,
    now: usize,
    kept: usize,
}

impl WindowCount {
    /// Whether most of its characters stayed in place: its changes are
    /// recolouring, not scrolling or another buffer.
    fn stable(&self) -> bool {
        let (part, whole) = STABLE_SHARE;
        self.kept * whole >= self.before.max(self.now) * part
    }
}

/// WINDOW's count in COUNTS, added if missing; cells come window by window,
/// so the last is the likeliest.
fn window_count(counts: &mut Vec<WindowCount>, window: i64) -> &mut WindowCount {
    let at = counts.iter().rposition(|c| c.window == window).unwrap_or_else(|| {
        counts.push(WindowCount { window, before: 0, now: 0, kept: 0 });
        counts.len() - 1
    });
    &mut counts[at]
}

/// A copy of face BASE drawn in INK, added to FACES; its id.  None when
/// FACES has no BASE.
fn synthesize(faces: &mut FrameFaceMap, base: FaceId, ink: Ink) -> Option<FaceId> {
    let mut face = faces.get(&base)?.clone();
    let mut id = synthetic_id(base, ink);
    while faces.contains_key(&FaceId::new(id)) {
        id = SYNTHETIC_FACES | id.wrapping_add(1);
    }
    face.id = FaceId::new(id);
    face.foreground = dequantize(ink);
    faces.insert(face.id, face);
    Some(FaceId::new(id))
}

/// The id of face BASE drawn in INK: the same in every frame.
fn synthetic_id(base: FaceId, ink: Ink) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    (base.get(), ink).hash(&mut hasher);
    SYNTHETIC_FACES | u32::try_from(hasher.finish() >> 33).unwrap_or_default()
}

/// Give face ID the font layout resolved for CH under face BASE.
fn mirror_char_font(char_fonts: &mut CharFontTable, base: FaceId, id: FaceId, ch: char) {
    if let Some(glyph) = char_fonts.get(&base).and_then(|by_char| by_char.get(&ch)).copied() {
        char_fonts.entry(id).or_default().insert(ch, glyph);
    }
}

fn lerp(from: Color, to: Color, t: f32) -> Color {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Color::new(mix(from.r, to.r), mix(from.g, to.g), mix(from.b, to.b), mix(from.a, to.a))
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=1 first, so the step fits a u16")]
fn quantize(color: Color) -> Ink {
    [color.r, color.g, color.b, color.a].map(|c| (c.clamp(0.0, 1.0) * LEVELS).round() as u16)
}

fn dequantize(ink: Ink) -> Color {
    let [r, g, b, a] = ink.map(|c| f32::from(c) / LEVELS);
    Color::new(r, g, b, a)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod placed_row_tests {
    use super::*;
    use romacs_display_protocol::display_rows::{DisplayRow, Look, RowGlyph, RowInk, RowKind};
    use romacs_display_protocol::face::{BoxVerticalEdges, Face};
    use romacs_display_protocol::types::DisplayWindowId;

    fn make_row(text: &str) -> Arc<DisplayRow> {
        let glyphs: Vec<RowGlyph> = (0u16..).zip(text.chars()).map(|(c, ch)| RowGlyph {
            x: f32::from(c) * 8.0, y: 0.0, dy: 0.0, width: 8.0, height: 16.0, ascent: 12.0,
            ch: ch as u32, byte: u32::from(c), slot: 0, kind: RowKind::Char,
            look: Look::new(BoxVerticalEdges::Both, RowInk::Face),
        }).collect();
        Arc::new(DisplayRow::new(glyphs, vec![]).lasting())
    }

    fn make_frame(window: i64, rows: &[(Arc<DisplayRow>, u32)], fg1: Color, fg2: Color) -> Arc<FrameGlyphBuffer> {
        let mut frame = FrameGlyphBuffer::new();
        frame.char_width = 8.0;
        frame.layout_identity = 11;
        for (id, fg) in [(1u32, fg1), (2u32, fg2)] {
            let mut f = Face::new(FaceId::new(id));
            f.foreground = fg;
            f.background = Color::BLACK;
            frame.faces.insert(f.id, f);
        }
        for (r, (row, face)) in (0u16..).zip(rows.iter()) {
            let id = FaceId::new(*face);
            frame.rows.place(PlacedRow {
                origin: (0.0, f32::from(r) * 16.0), window: DisplayWindowId::new(window),
                role: GlyphRowRole::Text, clip: None, ink_clip: None, cell: (8.0, 16.0),
                palette: Arc::from([id, id, id]), row: Arc::clone(row),
            });
        }
        Arc::new(frame)
    }

    fn to_loose(frame: &FrameGlyphBuffer) -> Arc<FrameGlyphBuffer> {
        let mut out = frame.clone();
        out.rows = romacs_display_protocol::display_rows::FrameRows::from(frame.glyphs().collect::<Vec<_>>());
        Arc::new(out)
    }

    #[test]
    fn placed_row_observe_and_paint_match_loose_and_keep_untouched_rows_placed() {
        let (grey, blue, green) = (Color::rgb(0.4, 0.4, 0.4), Color::rgb(0.1, 0.2, 0.9), Color::rgb(0.1, 0.8, 0.2));
        let shared: Vec<Arc<DisplayRow>> = (0..40).map(|i| make_row(&format!("row-{i:02}-abcdefgh"))).collect();
        let f1 = make_frame(1, &shared.iter().map(|r| (Arc::clone(r), 1)).collect::<Vec<_>>(), grey, blue);
        let mut rows2: Vec<_> = shared.iter().map(|r| (Arc::clone(r), 1)).collect();
        rows2[17].1 = 2;
        let f2 = make_frame(1, &rows2, grey, blue);
        // CLOCK: unit test synthetic base instant for FaceTransitions::observe and paint
        let t0 = Instant::now();
        let dur = Duration::from_millis(100);
        let (mut fast, mut slow) = (FaceTransitions::default(), FaceTransitions::default());
        fast.observe(&f1, t0, dur);
        slow.observe(&to_loose(&f1), t0, dur);
        fast.observe(&f2, t0 + Duration::from_millis(10), dur);
        slow.observe(&to_loose(&f2), t0 + Duration::from_millis(10), dur);
        assert_eq!(fast.active.len(), slow.active.len());
        assert_eq!(fast.active.len(), "row-17-abcdefgh".len());
        // Painting only unpacks row 17; the other 39 rows stay FrameRow::Placed.
        let mut drawn_fast = Arc::clone(&f2);
        let mut drawn_slow = to_loose(&f2);
        assert!(fast.paint(&mut drawn_fast, t0 + Duration::from_millis(50)));
        assert!(slow.paint(&mut drawn_slow, t0 + Duration::from_millis(50)));
        assert_eq!(drawn_fast.glyphs().collect::<Vec<_>>(), drawn_slow.glyphs().collect::<Vec<_>>());
        let placed_count = drawn_fast.rows.rows().filter(|r| matches!(r, FrameRow::Placed(_))).count();
        assert_eq!(placed_count, 39, "39 untouched rows must remain Placed");
        // Unchanged re-observe keeps active transitions; palette change on row 5 starts new ones.
        fast.observe(&f2, t0 + Duration::from_millis(20), dur);
        slow.observe(&to_loose(&f2), t0 + Duration::from_millis(20), dur);
        assert_eq!(fast.active.len(), slow.active.len());
        let f3 = make_frame(1, &rows2, grey, green);
        fast.observe(&f3, t0 + Duration::from_millis(30), dur);
        slow.observe(&to_loose(&f3), t0 + Duration::from_millis(30), dur);
        assert_eq!(fast.active.len(), slow.active.len());
    }

    #[test]
    fn adjacent_row_edit_never_double_counts_active_transitions_or_trips_bulk() {
        let (grey, blue) = (Color::rgb(0.4, 0.4, 0.4), Color::rgb(0.1, 0.2, 0.9));
        let line90 = "x".repeat(90);
        let shared: Vec<Arc<DisplayRow>> = (0..30).map(|_| make_row(&line90)).collect();
        let f1 = make_frame(1, &shared.iter().map(|r| (Arc::clone(r), 1)).collect::<Vec<_>>(), grey, blue);
        // Row 17 (90 chars, > MAX_BULK_CELLS / 2) starts easing on F1 -> F2.
        let mut rows2: Vec<_> = shared.iter().map(|r| (Arc::clone(r), 1)).collect();
        rows2[17].1 = 2;
        let f2 = make_frame(1, &rows2, grey, blue);
        // Adjacent Row 18 edits on F2 -> F3 (total active should stay 90, NOT 180 > MAX_BULK_CELLS!).
        let mut rows3 = rows2.clone();
        rows3[18].0 = make_row(&format!("{}y", "x".repeat(89)));
        let f3 = make_frame(1, &rows3, grey, blue);
        // CLOCK: unit test synthetic base instant for adjacent-row regression test
        let t0 = Instant::now();
        let dur = Duration::from_millis(100);
        let (mut fast, mut slow) = (FaceTransitions::default(), FaceTransitions::default());
        for (i, frame) in [&f1, &f2, &f3].into_iter().enumerate() {
            let at = t0 + Duration::from_millis(10 * i as u64);
            fast.observe(frame, at, dur);
            slow.observe(&to_loose(frame), at, dur);
        }
        assert_eq!(fast.active.len(), 90, "row 17's 90 transitions must stay active without bulk cancel");
        assert_eq!(fast.active.len(), slow.active.len());
        assert_eq!(
            fast.active.keys().copied().collect::<FxHashSet<_>>(),
            slow.active.keys().copied().collect::<FxHashSet<_>>(),
        );
    }

    #[test]
    fn placed_loose_placed_recovers_fast_path_with_exact_parity() {
        let (grey, blue) = (Color::rgb(0.4, 0.4, 0.4), Color::rgb(0.1, 0.2, 0.9));
        let shared: Vec<Arc<DisplayRow>> = (0..20).map(|i| make_row(&format!("line-{i:02}-text"))).collect();
        let f1 = make_frame(1, &shared.iter().map(|r| (Arc::clone(r), 1)).collect::<Vec<_>>(), grey, blue);
        let mut rows2: Vec<_> = shared.iter().map(|r| (Arc::clone(r), 1)).collect();
        rows2[5].1 = 2;
        let f2_loose = to_loose(&make_frame(1, &rows2, grey, blue));
        let mut rows3 = rows2.clone();
        rows3[9].1 = 2;
        let f3_placed = make_frame(1, &rows3, grey, blue);
        let mut rows4 = rows3.clone();
        rows4[12].1 = 2;
        let f4_placed = make_frame(1, &rows4, grey, blue);
        // CLOCK: unit test synthetic base instant for placed->loose->placed recovery test
        let t0 = Instant::now();
        let dur = Duration::from_millis(100);
        let (mut fast, mut slow) = (FaceTransitions::default(), FaceTransitions::default());
        fast.observe(&f1, t0, dur);
        slow.observe(&to_loose(&f1), t0, dur);
        assert!(fast.cells.is_empty() && !fast.rows.is_empty());

        fast.observe(&f2_loose, t0 + Duration::from_millis(10), dur);
        slow.observe(&f2_loose, t0 + Duration::from_millis(10), dur);
        assert!(!fast.cells.is_empty() && fast.rows.is_empty());
        assert_eq!(fast.active.len(), slow.active.len());

        // Loose -> Placed must clear `cells` and re-populate `rows` so next frame uses fast path.
        fast.observe(&f3_placed, t0 + Duration::from_millis(20), dur);
        slow.observe(&to_loose(&f3_placed), t0 + Duration::from_millis(20), dur);
        assert!(fast.cells.is_empty() && fast.rows.len() == 20, "fast path must recover immediately");
        assert_eq!(fast.active.len(), slow.active.len());

        // Subsequent Placed -> Placed runs in fast path with exact parity.
        fast.observe(&f4_placed, t0 + Duration::from_millis(30), dur);
        slow.observe(&to_loose(&f4_placed), t0 + Duration::from_millis(30), dur);
        assert!(fast.cells.is_empty() && fast.rows.len() == 20);
        assert_eq!(
            fast.active.keys().copied().collect::<FxHashSet<_>>(),
            slow.active.keys().copied().collect::<FxHashSet<_>>(),
        );
    }
}
