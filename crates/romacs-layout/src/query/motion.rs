//! Row motion and scrolling by measured row heights.
use super::{Kept, LineHandle, Pass, Wrapped, line_start, px};
use crate::window;
use romacs_layout_input::{MotionRows, Row, SpanRows};

impl Pass<'_, '_> {
    pub(super) fn rows(&mut self, kept: &mut Kept, from: usize, n: i64, anchor: Option<usize>, row_start: bool) -> Result<MotionRows, String> {
        if self.ctx.width == 0 { return Ok(MotionRows { pos: from, moved: 0, height: self.metrics0.1, next: None }); }
        let line = if row_start { from } else { line_start(self.view, from) };
        let eff_anchor = anchor.filter(|&a| !row_start && a > line && a <= from).unwrap_or(line);
        if n >= 0 { self.rows_down(kept, eff_anchor, from, n) } else { self.rows_up(kept, line, eff_anchor, from, n) }
    }

    fn rows_down(&mut self, kept: &mut Kept, start: usize, from: usize, n: i64) -> Result<MotionRows, String> {
        let zv = self.view.bounds().end;
        let (mut cur, mut past_from, mut moved, mut last_h) = (start, false, 0i64, self.metrics0.1);
        let view = self.view;
        let row_next = |h: &LineHandle, r: &Wrapped| {
            if r.continued { Some(h.start + r.end) } else { h.next_line_start(view, zv) }
        };
        if n == 0 {
            let mut handle = self.read_line(kept, cur, zv, false, None)?;
            let i = handle.row_holding(from.saturating_sub(handle.start), kept);
            let Some(row) = handle.row(i, kept) else { return Ok(MotionRows { pos: from, moved: 0, height: self.metrics0.1, next: handle.next_line_start(self.view, zv) }); };
            let rstart = handle.start + row.restart.at;
            let next = if rstart > from { Some(rstart) } else { row_next(&handle, &row) };
            let (pos, height) = if rstart <= from { (rstart, row.height) } else { (from, self.metrics0.1) };
            return Ok(MotionRows { pos, moved: 0, height, next });
        }
        loop {
            let mut handle = self.read_line(kept, cur, zv, false, None)?;
            let base = if past_from { 0 } else {
                let i = handle.row_holding(from.saturating_sub(handle.start), kept);
                match handle.row(i, kept) { Some(r) if handle.start + r.restart.at <= from => { last_h = r.height; i + 1 } _ => i }
            };
            let want = usize::try_from(n - moved).unwrap_or(usize::MAX);
            if let Some(row) = handle.row(base.saturating_add(want - 1), kept) {
                return Ok(MotionRows { pos: handle.start + row.restart.at, moved: n, height: row.height, next: row_next(&handle, &row) });
            }
            let (len, tail_h) = handle.len_and_last_height(kept);
            if let Some(h) = tail_h { last_h = h; }
            (moved, past_from) = (moved + i64::try_from(len.saturating_sub(base)).unwrap_or(i64::MAX), true);
            let Some(next) = handle.next_line_start(self.view, zv) else { return Ok(MotionRows { pos: zv, moved, height: last_h, next: None }); };
            cur = next;
        }
    }

    fn rows_up(&mut self, kept: &mut Kept, line: usize, anchor: usize, from: usize, n: i64) -> Result<MotionRows, String> {
        let bounds = self.view.bounds();
        let want = usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX);
        if anchor > line {
            let (at, (pos, height)) = self.row_above(kept, anchor, from, want)?;
            if at >= want { return Ok(MotionRows { pos, moved: n, height, next: None }); }
        }
        let (mut left, mut taken, mut top) = if from == line && line > bounds.start {
            (want, 0usize, (line, self.metrics0.1))
        } else {
            let (at, row) = self.row_above(kept, line, from, want)?;
            if at >= want { return Ok(MotionRows { pos: row.0, moved: n, height: row.1, next: None }); }
            (want - at, at, row)
        };
        let mut cur_line = line;
        while left > 0 && cur_line > bounds.start {
            let prev_start = line_start(self.view, cur_line - 1);
            let mut handle = self.read_line(kept, prev_start, cur_line, false, None)?;
            let count = handle.row_holding(usize::MAX, kept) + 1;
            let (pos, height) = handle.geometry(count.saturating_sub(left), kept).unwrap_or((handle.start, self.metrics0.1));
            if count >= left { return Ok(MotionRows { pos, moved: n, height, next: None }); }
            (left, taken, top) = (left - count, taken + count, (pos, height));
            cur_line = prev_start;
        }
        Ok(MotionRows { pos: top.0, moved: -i64::try_from(taken).unwrap_or(i64::MAX), height: top.1, next: None })
    }

    /// In the line read from START, the index of the row holding FROM and
    /// the start and height of the row WANT rows above it, or of its first
    /// row when it has fewer: both found by a search of its rows.
    fn row_above(&mut self, kept: &mut Kept, start: usize, from: usize, want: usize) -> Result<(usize, (usize, f32)), String> {
        let mut handle = self.read_line(kept, start, self.view.bounds().end, false, None)?;
        let at = handle.row_holding(from.saturating_sub(handle.start), kept);
        let row = handle.geometry(at.saturating_sub(want), kept);
        Ok((at, row.unwrap_or((handle.start, self.metrics0.1))))
    }

    pub(super) fn rows_between(&mut self, kept: &mut Kept, from: usize, to: usize, y_limit: Option<f32>) -> Result<SpanRows, String> {
        let mut span = SpanRows { rows: vec![], widest: 0.0, height: 0.0, end: from };
        if self.ctx.width == 0 { return Ok(span); }
        loop {
            if y_limit.is_some_and(|limit| span.height >= limit) { break; }
            let mut handle = self.read_line(kept, span.end, to, false, None)?;
            let mut i = 0;
            while let Some(row) = handle.row(i, kept) {
                span.widest = span.widest.max(row.pen);
                span.rows.push(Row { start: handle.start + row.restart.at, y: span.height, height: row.height });
                span.height += row.height;
                if !row.continued { break; }
                span.end = handle.start + row.end;
                if y_limit.is_some_and(|limit| span.height >= limit) { return Ok(span); }
                i += 1;
            }
            let next = handle.next_line_start(self.view, to);
            span.end = next.unwrap_or(to);
            if span.end >= to {
                // A final newline leaves an empty row at TO.
                if next.is_some() && y_limit.is_none_or(|limit| span.height < limit) {
                    span.widest = span.widest.max(window::gutter(self.ctx.line_numbers, self.geom.numbers_cell, span.end).0);
                    span.rows.push(Row { start: span.end, y: span.height, height: self.metrics0.1 });
                    span.height += self.metrics0.1;
                }
                break;
            }
        }
        Ok(span)
    }

    /// Walk back from POS while the preceding row fits. Search the cached
    /// rows for the tail of each earlier line and visit only as many as fit.
    pub(super) fn rows_above_while(&mut self, kept: &mut Kept, pos: usize, mut can_add: impl FnMut(f32, f32, usize, f32) -> bool) -> Result<usize, String> {
        let bounds = self.view.bounds();
        let mut line = line_start(self.view, pos);
        let mut handle = self.read_line(kept, line, bounds.end, false, None)?;
        let mut at = handle.row_holding(pos.saturating_sub(line), kept);
        let (mut top, point_height) = handle.geometry(at, kept).unwrap_or((line, self.metrics0.1));
        let (mut above, mut count) = (0.0, 0);
        loop {
            for i in (0..at).rev() {
                let Some((start, height)) = handle.geometry(i, kept) else { continue };
                if !can_add(above, height, count, point_height) { return Ok(top); }
                (top, above, count) = (start, above + height, count + 1);
            }
            if line <= bounds.start || !can_add(above, 0.001, count, point_height) { return Ok(top); }
            let prev = line_start(self.view, line - 1);
            handle = self.read_line(kept, prev, line, false, None)?;
            at = handle.row_holding(usize::MAX, kept) + 1;
            line = prev;
        }
    }

    fn rows_below_height(&mut self, kept: &mut Kept, pos: usize, lines: usize) -> Result<f32, String> {
        let zv = self.view.bounds().end;
        let line_h = self.metrics0.1.max(1.0);
        let mut cur = line_start(self.view, pos);
        let (mut found, mut taken, mut total) = (false, 0usize, 0.0f32);
        while taken < lines {
            let mut handle = self.read_line(kept, cur, zv, false, None)?;
            let mut i = if found { 0 } else { handle.row_holding(pos.saturating_sub(handle.start), kept) };
            while let Some(row) = handle.row(i, kept) {
                let rstart = handle.start + row.restart.at;
                if (found || !row.continued || pos < handle.start + row.end) && (found || rstart <= pos) {
                    found = true;
                    total += row.height;
                    taken += 1;
                    if taken == lines { return Ok(total); }
                }
                if !row.continued { break; }
                i += 1;
            }
            let Some(next) = handle.next_line_start(self.view, zv) else { break };
            cur = next;
        }
        Ok(total + px::count(lines - taken) * line_h)
    }

    pub(super) fn centre(&mut self, kept: &mut Kept, pos: usize, row: Option<i64>, margin: f32) -> Result<Option<usize>, String> {
        let body = self.ctx.body_height;
        if self.ctx.width == 0 || body <= 0.0 { return Ok(Some(pos)); }
        let line_h = self.metrics0.1.max(1.0);
        let body_rows = px::truncate((body / line_h).floor());
        let margin = margin.clamp(0.0, (body / 4.0).max(0.0));
        let margin_rows = px::truncate((margin / line_h).floor());
        match row {
            None => Ok(Some(self.centre_middle(kept, pos, body)?)),
            Some(k) if k >= 0 => {
                let want = usize::try_from(k.clamp(margin_rows, (body_rows - margin_rows - 1).max(margin_rows))).unwrap_or(usize::MAX);
                let top = self.rows_above_while(kept, pos, |above, h, count, p_h| {
                    count < want && above + h + p_h <= body
                })?;
                Ok(Some(top))
            }
            Some(k) => {
                let minimum = margin_rows.saturating_add(1);
                let lines = k.saturating_neg().clamp(minimum, (body_rows - margin_rows).max(minimum));
                let target = body - self.rows_below_height(kept, pos, usize::try_from(lines).unwrap_or(usize::MAX))?;
                if target <= 0.0 { return Ok(None); }
                let top = self.rows_above_while(kept, pos, |above, h, _, _| above + h <= target)?;
                Ok(Some(top))
            }
        }
    }

    pub(super) fn centre_middle(&mut self, kept: &mut Kept, pos: usize, body: f32) -> Result<usize, String> {
        self.rows_above_while(kept, pos, |above, h, _, p_h| {
            body / 2.0 - above > h * (2.0 / 3.0) && above + h + p_h <= body
        })
    }
}
