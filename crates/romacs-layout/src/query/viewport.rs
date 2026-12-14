//! Hit testing and point visibility on the rows inside one viewport.
use super::{After, Clip, Goal, Kept, LineHandle, Pass, Visibility, Wrapped, line_start, px};
use crate::wrap::settled_cursor;
use romacs_layout_input::{PlacedPos, PointPlace, TextView};
use std::ops::ControlFlow;

fn place_truncated_left(place: PointPlace, shift: f64) -> bool {
    place.truncated_left && f64::from(place.line_x) - shift < f64::from(place.gutter) - 0.5
}

fn place_truncated_right(place: PointPlace, shift: f64) -> bool {
    place.truncated_right && f64::from(place.line_x) - shift > f64::from(place.x) + 0.5
}

/// One visible row emitted while walking a window from its start.
struct VisRow {
    row: Wrapped,
    y: f32,
    vpos: usize,
}

#[derive(Default)]
struct ScreenScan {
    hit: Option<(bool, bool)>,
    hit_full: bool,
    middle: Option<usize>,
    edges: [(Option<usize>, Option<usize>); 3],
    end_after: Option<usize>,
    last_bottom: f32,
}

impl Pass<'_, '_> {
    pub(super) fn position_at(&mut self, kept: &mut Kept, start: usize, goal: Goal) -> Result<usize, String> {
        if self.ctx.width == 0 { return Ok(start); }
        let mut handle = self.read_line(kept, start, self.view.bounds().end, false, None)?;
        Ok(handle.row(0, kept).map_or(start, |row| handle.start + handle.goal(&row, goal, kept)))
    }

    pub(super) fn x_of(&mut self, kept: &mut Kept, pos: usize) -> Result<PointPlace, String> {
        if self.ctx.width == 0 { return Ok(PointPlace::default()); }
        let start = line_start(self.view, pos);
        let mut handle = self.read_line(kept, start, self.view.bounds().end, true, Some(pos))?;
        let local = pos - handle.start;
        let i = handle.row_holding(local, kept);
        if let Some(row) = handle.row(i, kept) && row.restart.at <= local && (local < row.end || !row.continued) {
            return Ok(handle.probe(&row.restart, local, None, kept).1.map_or_else(PointPlace::default, |p| p.place));
        }
        Ok(PointPlace::default())
    }

    fn first_line_rows(&mut self, kept: &mut Kept, start: usize) -> Result<(LineHandle, usize), String> {
        let zv = self.view.bounds().end;
        if self.geom.truncate {
            let on_pt = self.point_line.is_some_and(|pl| pl == start || (pl < start && line_start(self.view, start) == pl));
            return Ok((self.read_line(kept, start, zv, on_pt, None)?, 0));
        }
        let line = line_start(self.view, start);
        if start == line {
            return Ok((self.read_line(kept, start, zv, false, None)?, 0));
        }
        let mut handle = self.read_line(kept, line, zv, false, None)?;
        let i = handle.row_holding(start - line, kept);
        if handle.row(i, kept).is_some_and(|row| row.restart.at == start - line) { return Ok((handle, i)); }
        Ok((self.read_line(kept, start, zv, false, None)?, 0))
    }

    /// Walk visible window rows from `start`, invoking `visit` on each row until
    /// it returns `ControlFlow::Break(result)` or the window/text ends.
    fn walk_window_rows<T>(
        &mut self,
        kept: &mut Kept,
        start: usize,
        mut visit: impl FnMut(&LineHandle, VisRow, &mut Kept) -> ControlFlow<T>,
    ) -> Result<Option<T>, String> {
        let zv = self.view.bounds().end;
        let body = self.ctx.body_height;
        let mut y = -px::of(self.ctx.vscroll_px);
        let mut vpos = 0usize;
        let (mut handle, mut first_idx) = self.first_line_rows(kept, start)?;
        loop {
            let mut i = first_idx;
            first_idx = 0;
            while let Some(row) = handle.row(i, kept) {
                if y >= body { return Ok(None); }
                let row = if y < 0.0 { handle.probe(&row.restart, 0, Some(Clip { y, body }), kept).0 } else { row };
                let row_h = row.height;
                let continued = row.continued;
                if let ControlFlow::Break(done) = visit(&handle, VisRow { row, y, vpos }, kept) {
                    return Ok(Some(done));
                }
                y += row_h;
                vpos += 1;
                if y >= body { return Ok(None); }
                if !continued { break; }
                i += 1;
            }
            let Some(next) = handle.next_line_start(self.view, zv) else { return Ok(None) };
            handle = self.read_line(kept, next, zv, false, None)?;
        }
    }

    pub(super) fn visible(&mut self, kept: &mut Kept, start: usize, pos: Option<usize>) -> Result<Option<PlacedPos>, String> {
        if self.ctx.width == 0 || pos.is_some_and(|p| p < start) { return Ok(None); }
        let zv = self.view.bounds().end;
        let body = self.ctx.body_height;
        let mut last_vis = None;
        let view = self.view;
        let found = self.walk_window_rows(kept, start, |handle, vis, kept| {
            let rstart = handle.start + vis.row.restart.at;
            last_vis = Some((vis.vpos, rstart, vis.y, vis.row.height));
            let Some(target) = pos else { return ControlFlow::Continue(()) };
            if row_contains(handle, &vis.row, target, view, zv) {
                return ControlFlow::Break(place_on_row(handle, &vis, target, body, kept));
            }
            ControlFlow::Continue(())
        })?;
        if pos.is_some() { return Ok(found); }
        Ok(last_vis.map(|(vpos, row_start, row_y, row_height)| PlacedPos {
            byte: row_start, row_start, row_y, row_height, vpos,
            rect: [0.0, row_y, 0.0, row_height], text_x: 0.0, left_hidden: false, right_hidden: false,
        }))
    }

    pub(super) fn hit_xy(&mut self, kept: &mut Kept, start: usize, click_x: f32, click_y: f32) -> Result<Option<PlacedPos>, String> {
        if self.ctx.width == 0 { return Ok(None); }
        let body = self.ctx.body_height;
        let view = self.view;
        let zv = view.bounds().end;
        self.walk_window_rows(kept, start, |handle, vis, kept| {
            let row_bottom = vis.y + vis.row.height;
            let wins = row_bottom > click_y || row_bottom >= body || (!vis.row.continued && handle.next_line_start(view, zv).is_none());
            if !wins { return ControlFlow::Continue(()); }
            let shift = handle.context.shift;
            let hit = handle.start + handle.goal(&vis.row, Goal::Window(click_x + shift), kept);
            ControlFlow::Break(place_on_row(handle, &vis, hit, body, kept))
        })
    }

    fn just_visible_start(&mut self, kept: &mut Kept, pos: usize, body: f32, margin: f32, at_top: bool) -> Result<usize, String> {
        self.rows_above_while(kept, pos, |above, h, _, p_h| {
            if p_h > body { return false; }
            let eff = margin.min(((body - p_h) / 2.0).max(0.0));
            above + h + p_h <= body - eff && (!at_top || above < eff)
        })
    }

    fn within_height(&mut self, kept: &mut Kept, from: usize, target: usize, rem: f32, include_target: bool) -> Result<bool, String> {
        if rem < 0.0 { return Ok(false); }
        let (start, to) = if include_target {
            let zv = self.view.bounds().end;
            (from, self.view.newline_after(target, zv).map_or(zv, |nl| nl + 1))
        } else {
            (self.rows(kept, from, 0, None, false)?.pos, target)
        };
        let span = self.rows_between(kept, start, to, Some(rem + 0.5))?;
        let dist: f32 = span.rows.iter()
            .take_while(|r| if include_target { r.start <= target } else { r.start < target })
            .map(|r| r.height).sum();
        Ok(dist <= rem)
    }

    fn scan_screen(&mut self, kept: &mut Kept, start: usize, pos: usize, margin: f32) -> Result<ScreenScan, String> {
        let (zv, body, at_bob) = (self.view.bounds().end, self.ctx.body_height, start == self.view.bounds().start && self.ctx.vscroll_px == 0);
        let mut scan = ScreenScan::default();
        let view = self.view;
        self.walk_window_rows(kept, start, |handle, vis, _| {
            let rstart = handle.start + vis.row.restart.at;
            let fit = row_margin_fit(vis.y, vis.row.height, body, margin, at_bob);
            let full = (vis.row.height > body && vis.y < body && vis.y + vis.row.height > 0.0)
                || (vis.y >= 0.0 && vis.y + vis.row.height <= body);
            // GNU force_start stops at the first bottom reaching half height or ZV.
            if scan.last_bottom < (body / 2.0).floor() { scan.middle = Some(rstart); }
            for (slot, ok) in scan.edges.iter_mut().zip([fit == (true, true), full, vis.y + vis.row.height > 0.0]) {
                if ok { slot.0.get_or_insert(rstart); slot.1 = Some(rstart); }
            }
            scan.last_bottom = vis.y + vis.row.height;
            scan.end_after = if vis.row.continued { Some(handle.start + vis.row.end) } else { handle.next_line_start(view, zv) };
            if row_contains(handle, &vis.row, pos, view, zv) {
                scan.hit = Some(fit);
                scan.hit_full = full;
                if fit == (true, true) { return ControlFlow::Break(()); }
            }
            ControlFlow::Continue(())
        })?;
        Ok(scan)
    }

    pub(super) fn just_visible(&mut self, kept: &mut Kept, start: usize, pos: usize, margin: f32, force_start: bool, never_centre: bool) -> Result<Visibility, String> {
        let body = self.ctx.body_height;
        if self.ctx.width == 0 || body <= 0.0 { return Ok(Visibility { start, point: pos, clear_vscroll: false }); }
        let margin = margin.clamp(0.0, (body / 4.0).max(0.0));
        if !force_start && pos < start {
            let near = never_centre || self.within_height(kept, pos, start, body, false)?;
            let new_start = if near { self.just_visible_start(kept, pos, body, margin, true)? }
                else { self.centre_middle(kept, pos, body)? };
            return Ok(Visibility { start: new_start, point: pos, clear_vscroll: true });
        }
        let scan = self.scan_screen(kept, start, pos, margin)?;
        if scan.hit == Some((true, true)) { return Ok(Visibility { start, point: pos, clear_vscroll: false }); }
        if force_start && !scan.hit_full {
            let (first, last) = scan.edges.into_iter().find(|e| e.0.is_some()).unwrap_or_default();
            let row = match scan.hit { None => scan.middle, Some((false, _)) => first, Some(_) => last };
            return Ok(Visibility { start, point: row.unwrap_or(start), clear_vscroll: false });
        }
        // A visible cursor inside the margin sends force_start to try_to_scroll.
        let above = scan.hit.is_some_and(|(top_ok, _)| !top_ok);
        let near = never_centre || !force_start && (scan.hit.is_some() || match scan.end_after {
            Some(after) => self.within_height(kept, after, pos, body - (scan.last_bottom - body).max(0.0), true)?,
            None => true,
        });
        let new_start = if near { self.just_visible_start(kept, pos, body, margin, above)? }
            else { self.centre_middle(kept, pos, body)? };
        Ok(Visibility { start: new_start, point: pos, clear_vscroll: true })
    }
}

fn row_contains(
    handle: &LineHandle,
    row: &Wrapped,
    target: usize,
    view: &dyn TextView,
    zv: usize,
) -> bool {
    let rstart = handle.start + row.restart.at;
    rstart <= target && if row.continued {
        target < handle.start + row.end
    } else if target <= handle.end {
        true
    } else if matches!(handle.after, After::Prefix(_)) {
        handle.next_line_start(view, zv).map_or(target <= zv, |next| target < next)
    } else {
        false
    }
}

fn place_on_row(
    handle: &LineHandle,
    vis: &VisRow,
    target: usize,
    body: f32,
    kept: &mut Kept,
) -> PlacedPos {
    let row_start = handle.start + vis.row.restart.at;
    let cut_past = matches!(handle.after, After::Prefix(_)) && target > handle.end;
    let probe_local = if cut_past { handle.end - handle.start } else { target - handle.start };
    let clip = (vis.y < 0.0).then_some(Clip { y: vis.y, body });
    let (probed_row, pointed) = handle.probe(&vis.row.restart, probe_local, clip, kept);
    let shift = f64::from(handle.context.shift);
    let (mut rect, text_x, left_hidden, right_hidden) = match pointed {
        Some(p) => {
            let (dy, h) = probed_row.settled.map_or((0.0, p.rect.2), |ascent| settled_cursor(p.rect, ascent, probed_row.height));
            let left = place_truncated_left(p.place, shift);
            let right = cut_past || place_truncated_right(p.place, shift);
            let rx = if left { px::narrow(f64::from(p.place.line_x) - shift) } else { p.rect.0 };
            let tx = (p.place.line_x - vis.row.restart.continued - p.place.gutter).max(0.0);
            ([rx, vis.y + dy, p.rect.1, h], tx, left, right)
        }
        None => ([0.0, vis.y, 0.0, probed_row.height], 0.0, false, cut_past),
    };
    if cut_past { rect[0] = rect[0].max(0.0); }
    PlacedPos {
        byte: target, row_start, row_y: vis.y, row_height: probed_row.height,
        vpos: vis.vpos, rect, text_x, left_hidden, right_hidden,
    }
}

fn row_margin_fit(y: f32, h: f32, body: f32, margin: f32, at_bob: bool) -> (bool, bool) {
    if h > body { let shown = y < body && y + h > 0.0; return (shown, shown); }
    let eff = margin.min(((body - h) / 2.0).max(0.0));
    (if at_bob { y >= 0.0 } else { y >= eff }, y + h <= body - eff)
}
