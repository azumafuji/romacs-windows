//! A uniform line has repeated full rows and a final row. Geometry
//! requires only counts and metrics. For glyph queries, keep two real
//! rows so the usual walker can place the point or hit a glyph.
use super::{Kept, LineText, Pass, Restart, ViewSpan, Wrapped};
use crate::wrap::{Context, Mode};
use std::rc::Rc;
use romacs_layout_input::Reply;

pub(super) struct Cells {
    pub(super) line: Option<Rc<LineText>>,
    rise: (f32, f32),
    columns: usize,
    count: usize,
    len: usize,
    pen: f32,
    cell: f32,
}

impl Cells {
    pub(super) fn len_and_last_height(&self) -> (usize, Option<f32>) {
        (self.count, Some(self.rise.1))
    }

    pub(super) fn holding(&self, byte: usize) -> usize {
        (byte / self.columns).min(self.count - 1)
    }

    /// The sample's first row represents any non-final row.
    pub(super) fn offset(&self, at: usize) -> usize {
        if at == (self.count - 1) * self.columns { at - self.columns } else { at }
    }

    pub(super) fn row(&self, index: usize) -> Option<Wrapped> {
        if index >= self.count { return None; }
        let at = index * self.columns;
        let restart = Restart {
            at, continuation: index > 0, continued: repeated(self.pen, index),
            ..Restart::start(self.rise)
        };
        let continued = index + 1 < self.count;
        let (end, pen) = if continued { (at + self.columns, self.pen) }
            else { (self.len, repeated(self.cell, self.len - at)) };
        Some(plain_row(restart, end, 0.0, pen, continued))
    }
}

/// A printable character in the unboxed default font adds only its
/// advance. Nothing on the row changes its height or starts a cluster.
pub(super) fn plain_row(restart: Restart, end: usize, x0: f32, pen: f32, continued: bool) -> Wrapped {
    let height = restart.cluster_rise.1;
    Wrapped {
        restart, end, horizon: usize::MAX, raw_height: height, height, settled: None,
        continued, truncated: false, mixed: false, pen, x0, ops: None,
    }
}

impl Pass<'_, '_> {
    /// How many cells the row accepts, when an overflow is possible.
    /// Use the walker's f32 pen and overflow test. Even a window
    /// narrower than the first glyph still draws that glyph.
    fn columns(&self, len: usize, context: &Context, kept: &mut Kept) -> Option<(usize, f32, f32)> {
        if self.ctx.line_numbers.is_some() || self.default.boxed().is_some()
            || context.mode != Mode::Window || context.shift != 0.0 || context.x0 != 0.0
        { return None; }
        let cell = self.default.uniform_ascii(kept.faces, kept.fonts)?;
        let mut pen = cell;
        for columns in 1..len {
            let next = pen + cell;
            if next > context.last_x { return Some((columns, cell, pen)); }
            if next <= pen { break; }
            pen = next;
        }
        None
    }

    /// Preserve real newlines across omitted tails. A mid-line start
    /// restarts the walker at a different origin, so keep its full line.
    pub(super) fn truncated_rows(&mut self, start: usize, limit: usize, rows: usize, kept: &mut Kept) -> Result<Reply, String> {
        if start >= limit || self.ctx.width == 0 || self.ctx.line_numbers.is_some() || start != super::line_start(self.view, start)
            || self.point_line.is_some_and(|head| !(start..=limit).contains(&head))
        {
            return Ok(Reply::Projection(None));
        }
        let (mut from, mut head) = (start, start);
        let mut ranges = Vec::new();
        for _ in 0..rows {
            let line = self.read_line(kept, head, limit, false, None)?;
            let next = line.next_line_start(self.view, limit);
            let end = next.map_or(limit, |n| n - 1);
            if line.end < end {
                // Point in the tail or on its newline needs the real
                // distance from the left edge, even when offscreen.
                if self.ctx.point_byte.is_some_and(|p| (line.end..=end).contains(&p)) {
                    return Ok(Reply::Projection(None));
                }
                ranges.push(from..line.end);
                from = end;
            }
            head = next.unwrap_or(limit);
            if head == limit { break; }
        }
        if ranges.is_empty() || head != limit { return Ok(Reply::Projection(None)); }
        if from < limit { ranges.push(from..limit); }
        Ok(Reply::Clipped(ranges))
    }

    /// Keep a full preceding row so the renderer sees a real continuation.
    /// Include a row past the screen so an offscreen point or the end of
    /// the slice cannot look like the end of the buffer. A visible
    /// newline costs at least one row even if it is the entire line.
    pub(super) fn project(&self, start: usize, limit: usize, rows: usize, kept: &mut Kept) -> Result<Option<std::ops::Range<usize>>, String> {
        // An empty tail would bypass the check of the first line.
        if start >= limit || rows == 0 || self.ctx.width == 0
            || self.ctx.hscroll.rows != 0 || self.ctx.hscroll.point_row != 0
        { return Ok(None); }
        let head = super::line_start(self.view, start);
        let Some((cols, _, _)) = self.columns(limit - head, &self.context(head, false), kept) else { return Ok(None) };
        let left = head + ((start - head) / cols).saturating_sub(1) * cols;
        let (mut line, mut from) = (head, start);
        let mut remaining = rows.saturating_add(1);
        while from < limit {
            let end = self.view.newline_after(from, limit).unwrap_or(limit);
            if !self.view.plain_ascii(line..end)? { return Ok(None); }
            let bytes = end - from;
            let budget = cols.saturating_mul(remaining);
            if budget < bytes { return Ok(Some(left..from + budget)); }
            if end == limit { break; }
            remaining -= bytes.div_ceil(cols).max(1);
            line = end + 1;
            from = line;
            if remaining == 0 { return Ok((left > head || from < limit).then_some(left..from)); }
        }
        Ok((left > head).then_some(left..limit))
    }

    pub(super) fn cells(&mut self, span: ViewSpan<'_>, context: &Context, kept: &mut Kept) -> Result<Option<Cells>, String> {
        let len = span.end - span.start;
        if len <= 256 || !self.view.plain_ascii(span.start..span.end)? { return Ok(None); }
        let Some((columns, cell, pen)) = self.columns(len, context, kept) else { return Ok(None) };
        let count = len.div_ceil(columns);
        let line = if matches!(self.read, super::Read::Glyphs) {
            let sample = ViewSpan { start: span.start + (count - 2) * columns, ..span };
            let text = self.line_view.read_from_view(self.view, sample, &mut self.scratch, &mut self.slices, &mut self.table, kept)?;
            Some(Rc::new(self.line_view.own(&text)))
        } else { None };
        Ok(Some(Cells { line, rise: (self.metrics0.0, self.metrics0.1), columns, count, len, pen, cell }))
    }
}

/// Compute n successive f32 additions, including their rounding. Inside
/// one exponent bin the stride in representable values is constant, except
/// for ties to even. After one addition any tie starts at an even value.
/// Skip only equal strides strictly inside a bin, and step over its edge.
fn repeated(width: f32, mut n: usize) -> f32 {
    let mut x = 0.0_f32;
    while n != 0 {
        let next = x + width;
        n -= 1;
        if next <= x || !next.is_finite() { return next; }
        x = next;
        let bits = x.to_bits();
        let stride = (x + width).to_bits() - bits;
        if stride == 0 { return x; }
        let last = bits | 0x7f_ffff;
        let skip = ((last - bits) / stride).min(u32::try_from(n).unwrap_or(u32::MAX));
        if skip > 1 && (x + width + width).to_bits() - bits == 2 * stride {
            x = f32::from_bits(bits + stride * skip);
            n -= skip as usize;
        }
    }
    x
}

#[cfg(test)]
mod tests {
    use super::repeated;

    #[test]
    fn skipping_rows_agrees_with_adding_one_width_at_a_time() {
        for width in [0.1_f32, 1.0, 7.3, 10.25, 767.625, 1568.0, 1901.75] {
            let (mut x, mut done) = (0.0_f32, 0);
            for count in [0, 1, 2, 3, 5, 49, 5_000, 99_999, 300_031] {
                for _ in done..count { x += width; }
                assert_eq!(repeated(width, count).to_bits(), x.to_bits(), "{count} * {width}");
                done = count;
            }
        }
        assert_eq!(repeated(1.0, usize::MAX).to_bits(), 16_777_216.0_f32.to_bits());
    }
}
