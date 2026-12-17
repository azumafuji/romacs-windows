//! Layout queries read text directly from a view. A pass borrows its
//! context and reuses the engine's face and row caches. Only complete
//! lines enter the cache. Truncation reads a bounded prefix when possible.
mod cells;
mod motion;
mod viewport;
#[cfg(test)]
mod tests;

use crate::faces::Table;
use crate::line::{LineText, LineView, ViewScratch, ViewSpan};
use crate::rows::drawn;
use crate::window::{Kept, WrapGeom};
use crate::wrap::{Ask, Clip, Context, Pointed, Restart, Row as Wrapped, Walk, Walked};
use crate::{LayoutEngine, Metrics, px};
use romacs_layout_input::{Columns, Goal, Query, Reply, Slice, TextView, Visibility, WindowCtx};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::rc::Rc;

impl LayoutEngine {
    /// Answer pure layout QUERY over VIEW and CTX without building a snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error if font resolution or layout fails.
    pub fn query(
        &mut self,
        view: &dyn TextView,
        ctx: &WindowCtx<'_>,
        columns: &dyn Columns,
        q: Query,
    ) -> Result<Reply, String> {
        let store = &mut self.store;
        store.rules(ctx.font_selection, ctx.font_alternatives, ctx.fontsets, ctx.no_font);
        store.cache.begin();
        let reply = store.kept(columns, |kept| {
            let fast_rows = matches!(q, Query::Rows { .. } | Query::RowsBetween { .. } |
                Query::StartForRows { .. } | Query::Centre { .. } | Query::JustVisible { .. });
            let mut pass = Pass::new(ctx, view, kept, fast_rows)?;
            let bounds = view.bounds();
            let clamp = |at: usize| at.clamp(bounds.start, bounds.end);
            Ok(match q {
                Query::Project { start, limit, rows } => {
                    let start = clamp(start);
                    let limit = limit.clamp(start, bounds.end);
                    if pass.geom.truncate { pass.truncated_rows(start, limit, rows, kept)? }
                    else { Reply::Projection(pass.project(start, limit, rows, kept)?) }
                }
                Query::Rows { from, n, anchor, row_start } => Reply::Rows(pass.rows(kept, clamp(from), n, anchor, row_start)?),
                Query::RowsBetween { from, to, y_limit } => {
                    let from = clamp(from);
                    Reply::RowsBetween(pass.rows_between(kept, from, to.clamp(from, bounds.end), y_limit)?)
                }
                Query::PositionAt { row_start, goal } => Reply::PositionAt(pass.position_at(kept, clamp(row_start), goal)?),
                Query::PositionAtXy { win_start, x, y } => Reply::PositionAtXy(pass.hit_xy(kept, clamp(win_start), x, y)?),
                Query::XOf { pos } => Reply::XOf(pass.x_of(kept, clamp(pos))?),
                Query::Visible { start, pos } => Reply::Visible(pass.visible(kept, clamp(start), pos)?),
                Query::StartForRows { from, n } => Reply::Start(pass.rows(kept, clamp(from), n, None, false)?.pos),
                Query::Centre { pos, row, margin } => Reply::Centre(pass.centre(kept, clamp(pos), row, margin)?),
                Query::JustVisible { start, pos, margin, force_start, never_centre } => {
                    Reply::JustVisible(pass.just_visible(kept, clamp(start), clamp(pos), margin, force_start, never_centre)?)
                }
            })
        });
        store.cache.finish();
        reply
    }

    /// Window start `n` screen rows below (`n > 0`) or above (`n < 0`) `from`.
    /// # Errors
    /// Returns an error if font resolution or layout fails.
    pub fn start_for_rows(&mut self, view: &dyn TextView, ctx: &WindowCtx<'_>, columns: &dyn Columns, from: usize, n: i64) -> Result<usize, String> {
        match self.query(view, ctx, columns, Query::StartForRows { from, n })? {
            Reply::Start(pos) => Ok(pos),
            _ => unreachable!(),
        }
    }

    /// Window start putting `pos` on visual row `row` (middle when `None`), inside `margin` px.
    /// # Errors
    /// Returns an error if font resolution or layout fails.
    pub fn centre(&mut self, view: &dyn TextView, ctx: &WindowCtx<'_>, columns: &dyn Columns, pos: usize, row: Option<i64>, margin: f32) -> Result<Option<usize>, String> {
        match self.query(view, ctx, columns, Query::Centre { pos, row, margin })? {
            Reply::Centre(start) => Ok(start),
            _ => unreachable!(),
        }
    }

    /// Point visibility rule over `view` and `ctx`: least scroll inside `margin` px when near, else centre.
    /// # Errors
    /// Returns an error if font resolution or layout fails.
    #[expect(clippy::too_many_arguments, reason = "direct layout entrypoint mirroring Query::JustVisible")]
    pub fn just_visible(&mut self, view: &dyn TextView, ctx: &WindowCtx<'_>, columns: &dyn Columns, start: usize, pos: usize, margin: f32, force_start: bool, never_centre: bool) -> Result<Visibility, String> {
        let q = Query::JustVisible { start, pos, margin, force_start, never_centre };
        match self.query(view, ctx, columns, q)? {
            Reply::JustVisible(vis) => Ok(vis),
            _ => unreachable!(),
        }
    }
}

/// Decode borrowed `Slice` chunks into contiguous UTF-8 (borrowing when the
/// range is a single `Slice::Utf8`) and record byte offsets of raw/non-Unicode
/// placeholder characters into `raw`.
pub(crate) fn slices_to_text<'a>(slices: &[Slice<'a>], raw: &mut Vec<usize>) -> Cow<'a, str> {
    raw.clear();
    match slices {
        [] => Cow::Borrowed(""),
        [Slice::Utf8(s)] => Cow::Borrowed(s),
        _ => {
            let cap: usize = slices.iter().map(|s| match s {
                Slice::Utf8(s) => s.len(),
                Slice::Raw(b) | Slice::Verbatim(b) => b.len(),
            }).sum();
            let mut out = String::with_capacity(cap);
            for &slice in slices {
                match slice {
                    Slice::Utf8(s) => out.push_str(s),
                    Slice::Raw(bytes) => push_raw(bytes, &mut out, raw),
                    Slice::Verbatim(bytes) => push_verbatim(bytes, &mut out, raw),
                }
            }
            Cow::Owned(out)
        }
    }
}

fn push_raw(bytes: &[u8], out: &mut String, raw: &mut Vec<usize>) {
    for &b in bytes {
        if b >= 0x80 { raw.push(out.len()); }
        out.push(char::from(b));
    }
}

fn push_verbatim(bytes: &[u8], out: &mut String, raw: &mut Vec<usize>) {
    raw.push(out.len());
    match std::str::from_utf8(bytes) {
        Ok(s) => out.push_str(s),
        Err(_) => out.extend(bytes.iter().map(|&b| char::from(b))),
    }
}

fn line_start(view: &dyn TextView, at: usize) -> usize {
    let begv = view.bounds().start;
    view.newline_before(at.max(begv), begv).map_or(begv, |nl| nl + 1)
}

/// Which information a query needs. Clipping a scrolled row needs
/// glyphs too. Plain short lines only skip measurement on a fixed font.
enum Read { Glyphs, Rows, FixedRows }

/// The view, geometry and scratch space for one query.
struct Pass<'a, 'v> {
    view: &'v dyn TextView,
    ctx: &'a WindowCtx<'a>,
    table: Table<'a>,
    line_view: LineView,
    scratch: ViewScratch,
    slices: Vec<Slice<'v>>,
    metrics0: Metrics,
    geom: WrapGeom,
    point_line: Option<usize>,
    default: Rc<crate::faces::Realized>,
    read: Read,
    /// Per face handle, once asked: whether it lays out as the default.
    plain_faces: Vec<Option<bool>>,
}

impl<'a, 'v> Pass<'a, 'v> {
    fn new(ctx: &'a WindowCtx<'a>, view: &'v dyn TextView, kept: &mut Kept, fast_rows: bool) -> Result<Self, String> {
        if ctx.faces.is_empty() { return Err("missing face".into()); }
        let mut table = Table::new(ctx.faces);
        let default = table.get(0, kept.faces, kept.fonts)?;
        let metrics0 = default.metrics;
        let fixed = ctx.line_numbers.is_none() && !default.binds_ascii() && default.boxed().is_none() && metrics0.2 > 0.0;
        let read = if !fast_rows || ctx.vscroll_px != 0 { Read::Glyphs }
            else if fixed { Read::FixedRows } else { Read::Rows };
        let numbers_cell = match ctx.line_numbers {
            Some(numbers) => table.get(numbers.face.0 as usize, kept.faces, kept.fonts)?.metrics.2,
            None => 0.0,
        };
        let geom = WrapGeom::new(
            ctx.width, ctx.wrap, ctx.hscroll, ctx.tab_width,
            [ctx.left_fringe, ctx.right_fringe], ctx.line_glyphs, numbers_cell, &default, kept,
        );
        let point_line = (ctx.hscroll.point_row != ctx.hscroll.rows)
            .then(|| ctx.point_byte.map(|pt| line_start(view, pt)))
            .flatten();
        Ok(Self {
            view, ctx, table, line_view: LineView::default(), scratch: ViewScratch::default(), slices: Vec::new(),
            metrics0, geom, point_line, default, read, plain_faces: Vec::new(),
        })
    }

    fn context(&self, line_start: usize, force_point_shift: bool) -> Context {
        let shift = if force_point_shift || self.point_line == Some(line_start) {
            px::of(self.ctx.hscroll.point_row)
        } else {
            px::of(self.ctx.hscroll.rows)
        };
        self.geom.context(self.ctx.line_numbers, line_start, shift, None)
    }

    /// Read up to LIMIT. In a truncated window double the budget until
    /// the row truncates, always reaching the byte requested by `x_of`.
    fn read_line(&mut self, kept: &mut Kept, start: usize, limit: usize, force_point_shift: bool, must_reach: Option<usize>) -> Result<LineHandle, String> {
        let context = self.context(start, force_point_shift);
        let mut budget = if self.geom.truncate {
            let cols = px::cells(((self.geom.width + context.shift) / self.metrics0.2.max(1.0)).ceil());
            let reach = must_reach.map_or(0, |at| at.saturating_sub(start).saturating_add(16));
            cols.saturating_mul(2).max(128).max(reach)
        } else {
            usize::MAX
        };
        loop {
            let mut probe = limit;
            if limit.saturating_sub(start) > budget {
                let cut = self.view.floor_char_boundary(start + budget);
                if cut > start { probe = cut; }
            }
            let nl = self.view.newline_after(start, probe);
            let end = nl.unwrap_or(probe);
            let span = ViewSpan { start, end, has_newline: nl.is_some(), line_numbers: self.ctx.line_numbers };
            if nl.is_some() || probe >= limit {
                return self.make_line(kept, span, context);
            }
            let text = self.line_view.read_from_view(self.view, span, &mut self.scratch, &mut self.slices, &mut self.table, kept)?;
            let line = Rc::new(self.line_view.own(&text));
            let rise = (self.metrics0.0, self.metrics0.1);
            let (row, next, _) = wrap_loose(&line, &context, &Restart::start(rise), None, None, kept);
            // Leave lookahead after the overflowing cluster. A selector
            // or trailing ZWJ at the probe boundary can change its glyph.
            if row.truncated && row.horizon.saturating_add(4) < text.len() {
                let kind = LineKind::Direct { line, rows: vec![(row, next)] };
                return Ok(LineHandle { start, end, after: After::Prefix(OnceCell::new()), context, kind });
            }
            budget = budget.saturating_mul(2);
        }
    }

    fn try_fast_ascii(&mut self, span: ViewSpan<'_>, context: &Context) -> Option<Wrapped> {
        let len = span.end - span.start;
        let cell = self.metrics0.2;
        let bound = context.last_x.min(self.geom.width);
        if !matches!(self.read, Read::FixedRows) || context.shift != 0.0 || len > 256 || context.x0 + px::count(len) * cell >= bound {
            return None;
        }
        let range = span.start..span.end;
        self.scratch.runs.clear();
        self.view.face_runs(range.clone(), &mut self.scratch.runs);
        // A face that asks for the default's font lays out as no face.
        let (faces, plain) = (self.ctx.faces, &mut self.plain_faces);
        if !self.scratch.runs.iter().all(|run| {
            let at = run.face.0 as usize;
            if plain.len() <= at { plain.resize(at + 1, None); }
            *plain[at].get_or_insert_with(|| faces.get(at).is_some_and(|face| face.lays_out_as(&faces[0])))
        }) { return None; }
        self.scratch.stretches.clear();
        self.view.stretches(range.clone(), &mut self.scratch.stretches);
        if !self.scratch.stretches.is_empty() { return None; }
        self.scratch.images.clear();
        self.view.images(range.clone(), &mut self.scratch.images);
        if !self.scratch.images.is_empty() { return None; }
        self.scratch.flips.clear();
        self.view.wrap_flips(range.clone(), &mut self.scratch.flips);
        if !self.scratch.flips.is_empty() { return None; }
        self.slices.clear();
        self.view.slices(range, &mut self.slices);
        if !self.slices.iter().all(|s| matches!(s, Slice::Utf8(t) if t.bytes().all(|b| (0x20..=0x7E).contains(&b)))) {
            return None;
        }
        let start = Restart::start((self.metrics0.0, self.metrics0.1));
        Some(cells::plain_row(start, len, context.x0, context.x0 + px::count(len) * cell, false))
    }

    fn make_line(&mut self, kept: &mut Kept, span: ViewSpan<'_>, context: Context) -> Result<LineHandle, String> {
        let ViewSpan { start, end, has_newline, .. } = span;
        let kind = if let Some(row) = self.try_fast_ascii(span, &context) {
            LineKind::Fast(row)
        } else if let Some(rows) = self.cells(span, &context, kept)? {
            LineKind::Cells(rows)
        } else {
            let text = self.line_view.read_from_view(self.view, span, &mut self.scratch, &mut self.slices, &mut self.table, kept)?;
            if has_newline || end == self.view.bounds().end {
                let key = kept.cache.key(&self.line_view, &text, self.ctx.window_id);
                LineKind::Cached { key, layout: kept.cache.layout(key, &context) }
            } else {
                LineKind::Direct { line: Rc::new(self.line_view.own(&text)), rows: Vec::new() }
            }
        };
        let after = if has_newline { After::Newline } else { After::Limit };
        Ok(LineHandle { start, end, after, context, kind })
    }
}

/// A truncated prefix leaves its newline search until a caller actually
/// needs the next line. A hit on this row may never need to find it.
enum After {
    Newline,
    Limit,
    Prefix(OnceCell<Option<usize>>),
}

enum LineKind {
    Cached { key: u64, layout: usize },
    Direct { line: Rc<LineText>, rows: Vec<(Wrapped, Option<Restart>)> },
    Fast(Wrapped),
    Cells(cells::Cells),
}

struct LineHandle {
    start: usize,
    end: usize,
    after: After,
    context: Context,
    kind: LineKind,
}

impl LineHandle {
    fn next_line_start(&self, view: &dyn TextView, limit: usize) -> Option<usize> {
        match &self.after {
            After::Newline => Some(self.end + 1),
            After::Limit => None,
            After::Prefix(next) => *next.get_or_init(|| view.newline_after(self.end, limit).map(|nl| nl + 1)),
        }
    }

    fn row(&mut self, index: usize, kept: &mut Kept) -> Option<Wrapped> {
        match &mut self.kind {
            LineKind::Cells(rows) => rows.row(index),
            LineKind::Cached { key, layout } => kept.cache.row(*key, *layout, index, false, kept.faces, kept.fonts),
            LineKind::Fast(row) => (index == 0).then(|| row.clone()),
            LineKind::Direct { line, rows } => {
                // Extend a partial line from its last row, wrapping each once.
                while rows.len() <= index {
                    let restart = match rows.last() {
                        None => Restart::start((line.faces[0].metrics.0, line.faces[0].metrics.1)),
                        Some((_, next)) => (*next)?,
                    };
                    let (row, next, _) = wrap_loose(line, &self.context, &restart, None, None, kept);
                    rows.push((row, next));
                }
                rows.get(index).map(|(row, _)| row.clone())
            }
        }
    }

    /// The last row starting at or before AT. The cache searches the
    /// rows it has already wrapped, including on a walk back up the window.
    fn row_holding(&mut self, at: usize, kept: &mut Kept) -> usize {
        match self.kind {
            LineKind::Cached { key, layout } => kept.cache.locate(key, layout, at, kept.faces, kept.fonts),
            LineKind::Fast(_) => 0,
            LineKind::Cells(ref rows) => rows.holding(at),
            LineKind::Direct { .. } => {
                let mut index = 0;
                while self.row(index + 1, kept).is_some_and(|row| row.restart.at <= at) { index += 1; }
                index
            }
        }
    }

    fn geometry(&mut self, index: usize, kept: &mut Kept) -> Option<(usize, f32)> {
        if let LineKind::Fast(row) = &self.kind { return (index == 0).then_some((self.start, row.height)); }
        self.row(index, kept).map(|row| (self.start + row.restart.at, row.height))
    }

    fn len_and_last_height(&self, kept: &Kept) -> (usize, Option<f32>) {
        match &self.kind {
            LineKind::Cached { key, layout } => kept.cache.len_and_last_height(*key, *layout),
            LineKind::Direct { rows, .. } => (rows.len(), rows.last().map(|(row, _)| row.height)),
            LineKind::Fast(row) => (1, Some(row.height)),
            LineKind::Cells(rows) => rows.len_and_last_height(),
        }
    }

    /// The text covering a row and its offset in this logical line.
    fn sample(&self, at: usize, kept: &Kept) -> (Rc<LineText>, usize) {
        match &self.kind {
            LineKind::Cells(rows) => {
                let Some(line) = &rows.line else { unreachable!("only row queries omit the glyph sample") };
                (line.clone(), rows.offset(at))
            }
            LineKind::Cached { key, .. } => (kept.cache.line(*key), 0),
            LineKind::Direct { line, .. } => (line.clone(), 0),
            LineKind::Fast(_) => unreachable!("fast ASCII rows are only built for row-only queries"),
        }
    }

    fn probe(&self, restart: &Restart, point: usize, clip: Option<Clip>, kept: &mut Kept) -> (Wrapped, Option<Pointed>) {
        let (line, offset) = self.sample(restart.at, kept);
        let local = Restart { at: restart.at - offset, ..*restart };
        let (mut row, _, pointed) = wrap_loose(&line, &self.context, &local, point.checked_sub(offset), clip, kept);
        row.restart = *restart;
        row.end += offset;
        row.horizon = row.horizon.saturating_add(offset);
        (row, pointed)
    }

    fn goal(&self, row: &Wrapped, goal: Goal, kept: &mut Kept) -> usize {
        let (line, offset) = self.sample(row.restart.at, kept);
        let local = Restart { at: row.restart.at - offset, ..row.restart };
        let mut walk = Walk { line: &line, context: &self.context, faces: kept.faces, fonts: kept.fonts.reborrow() };
        match walk.row(&walk.standing(&local, false), &local, Ask { goal: Some(goal), ..Ask::default() }) {
            Walked::At(standing) => standing.state.at + offset,
            Walked::Row { .. } if row.continued && row.end > row.restart.at => {
                walk.line.text[..row.end - offset].char_indices().next_back().map_or(row.restart.at, |(at, _)| at + offset)
            }
            Walked::Row { .. } => row.end,
        }
    }
}

fn wrap_loose(
    line: &LineText,
    context: &Context,
    restart: &Restart,
    point: Option<usize>,
    clip: Option<Clip>,
    kept: &mut Kept,
) -> (Wrapped, Option<Restart>, Option<Pointed>) {
    let mut walk = Walk { line, context, faces: kept.faces, fonts: kept.fonts.reborrow() };
    let standing = walk.standing(restart, false);
    if clip.is_none()
        && let Walked::Row { row, next, point, unsettled: false, .. } = walk.row(&standing, restart, Ask { point, ..Ask::default() })
    {
        return (row, next, point);
    }
    let (row, next, point, _) = drawn(&mut walk, &standing, restart, &Ask { clip, point, ..Ask::default() }, false);
    (row, next, point)
}
