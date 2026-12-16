//! A uniform line has one repeated full row and a final row. Keep the
//! last two rows as real text. The usual walker answers point and goal
//! queries on either, with the original continuation width.
use super::{Kept, LineText, Pass, Restart, ViewSpan, Wrapped, wrap_loose};
use crate::wrap::{Context, Mode};
use std::rc::Rc;

pub(super) struct Cells {
    pub(super) line: Rc<LineText>,
    full: Wrapped,
    last: Wrapped,
    count: usize,
}

impl Cells {
    pub(super) fn len_and_last_height(&self) -> (usize, Option<f32>) {
        (self.count, Some(self.last.height))
    }

    pub(super) fn holding(&self, byte: usize) -> usize {
        (byte / self.full.end).min(self.count - 1)
    }

    /// The sample's first row represents any non-final row.
    pub(super) fn offset(&self, at: usize) -> usize {
        if at == (self.count - 1) * self.full.end { at - self.full.end } else { at }
    }

    pub(super) fn row(&self, index: usize) -> Option<Wrapped> {
        if index >= self.count { return None; }
        let mut row = if index + 1 == self.count { self.last.clone() } else { self.full.clone() };
        let at = index * self.full.end;
        let offset = at - row.restart.at;
        row.restart.at = at;
        row.restart.continuation = index > 0;
        row.restart.continued = repeated(self.full.pen, index);
        row.end += offset;
        row.horizon = row.horizon.saturating_add(offset);
        Some(row)
    }
}

impl Pass<'_, '_> {
    /// How many cells the row accepts, when an overflow is possible.
    /// Use the walker's f32 pen and overflow test. Even a window
    /// narrower than the first glyph still draws that glyph.
    fn columns(&self, len: usize, context: &Context, kept: &mut Kept) -> Option<(usize, f32)> {
        if self.ctx.line_numbers.is_some() || self.default.boxed().is_some()
            || context.mode != Mode::Window || context.shift != 0.0
        { return None; }
        let cell = self.default.uniform_ascii(kept.faces, kept.fonts)?;
        let mut pen = cell;
        for columns in 1..len {
            let next = pen + cell;
            if next > context.last_x { return Some((columns, cell)); }
            if next <= pen { break; }
            pen = next;
        }
        None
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
        let Some((cols, _)) = self.columns(limit - head, &self.context(head, false), kept) else { return Ok(None) };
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

    pub(super) fn cells(&mut self, span: ViewSpan<'_>, context: &Context, kept: &mut Kept) -> Result<Option<Box<Cells>>, String> {
        let len = span.end - span.start;
        if len <= 256 || !self.view.plain_ascii(span.start..span.end)? { return Ok(None); }
        let Some((columns, cell)) = self.columns(len, context, kept) else { return Ok(None) };
        let count = (span.end - span.start).div_ceil(columns);
        let sample = ViewSpan { start: span.start + (count - 2) * columns, ..span };
        let text = self.line_view.read_from_view(self.view, sample, &mut self.scratch, &mut self.slices, &mut self.table, kept)?;
        let line = Rc::new(self.line_view.own(&text));
        let start = Restart::start((self.metrics0.0, self.metrics0.1));
        let (full, next, _) = wrap_loose(&line, context, &start, None, None, kept);
        let Some(next) = next.filter(|r| r.at == columns) else { return Ok(None) };
        // The last row has the same metrics and no overflow. A query
        // asking for a glyph position still walks the actual sample.
        if full.x0 != 0.0 { return Ok(None); }
        let last = Wrapped {
            restart: next, end: line.len(), horizon: usize::MAX, continued: false,
            pen: repeated(cell, line.len() - columns), ..full.clone()
        };
        Ok(Some(Box::new(Cells { line, full, last, count })))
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
