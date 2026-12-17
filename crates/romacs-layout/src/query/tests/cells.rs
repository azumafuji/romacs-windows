//! A counted, plain-ASCII view and the full walker must agree at the
//! beginning, just before a break, on a break and on the last row.
use super::{CtxHold, plain_slice};
use crate::LayoutEngine;
use romacs_layout_input::{Goal, Hscroll, LineWrap, FaceRun, OneColumn, Query, Slice, SliceView, TextSlice, TextView};
use std::cell::Cell;
use std::ops::Range;

/// A view over known plain ASCII. Newline discovery never walks the
/// text after construction, like the text store's line index.
struct Indexed<'a> {
    inner: SliceView<'a>,
    breaks: Vec<usize>,
    fetched: Cell<usize>,
}

impl<'a> Indexed<'a> {
    fn new(text: &'a TextSlice) -> Self {
        assert!(text.face_runs.is_empty() && text.raw.is_empty());
        assert!(text.utf8.bytes().all(|b| b == b'\n' || (0x20..=0x7e).contains(&b)));
        let breaks = text.utf8.match_indices('\n').map(|(i, _)| i).collect();
        Self { inner: SliceView::new(text), breaks, fetched: Cell::new(0) }
    }
}

impl TextView for Indexed<'_> {
    fn bounds(&self) -> Range<usize> { self.inner.bounds() }

    fn plain_ascii(&self, range: Range<usize>) -> Result<bool, String> {
        Ok(self.newline_after(range.start, range.end).is_none())
    }

    fn slices<'a>(&'a self, range: Range<usize>, out: &mut Vec<Slice<'a>>) {
        self.fetched.set(self.fetched.get() + range.len());
        self.inner.slices(range, out);
    }

    fn newline_after(&self, at: usize, limit: usize) -> Option<usize> {
        self.breaks.get(self.breaks.partition_point(|&b| b < at)).copied().filter(|&b| b < limit)
    }

    fn newline_before(&self, at: usize, limit: usize) -> Option<usize> {
        self.breaks[..self.breaks.partition_point(|&b| b < at)].last().copied().filter(|&b| b >= limit)
    }

    fn face_runs(&self, _: Range<usize>, _: &mut Vec<FaceRun>) {}
}

fn questions(pos: usize, start: usize) -> [Query; 12] {
    [
        Query::XOf { pos },
        Query::StartForRows { from: pos, n: -2 },
        Query::Rows { from: pos, n: 0, anchor: None, row_start: false },
        Query::Rows { from: pos, n: -2, anchor: None, row_start: false },
        Query::Rows { from: pos, n: 2, anchor: Some(start), row_start: false },
        Query::Visible { start, pos: Some(pos) },
        Query::Visible { start, pos: None },
        Query::PositionAtXy { win_start: start, x: 27.0, y: 9.0 },
        Query::PositionAt { row_start: start, goal: Goal::Text(358.0) },
        Query::Centre { pos, row: None, margin: 0.0 },
        Query::JustVisible { start, pos, margin: 0.0, force_start: false, never_centre: false },
        Query::RowsBetween { from: start, to: pos, y_limit: Some(31.0) },
    ]
}

#[test]
fn distant_row_queries_read_only_local_cells() {
    let source = "01234 xyz/".repeat(4_000);
    let text = plain_slice(&source);
    let view = Indexed::new(&text);
    let mut engine = LayoutEngine::cells(10, 10);
    let ctx = CtxHold::new();
    let ctx = ctx.ctx(313, 50.0, LineWrap::Window, Hscroll::default());
    let last = source.len();
    let point = super::q_rows(&mut engine, &view, &ctx, last, 0);
    assert_eq!(point.pos, last / 31 * 31);
    assert!(view.fetched.get() <= 2 * 31, "fetched {} bytes to find the last row", view.fetched.get());
}

#[test]
fn visibility_does_not_read_text_to_wrap_a_certified_row() {
    let (mut indexed, mut full) = (LayoutEngine::cells(10, 10), LayoutEngine::cells(10, 10));
    let hold = CtxHold::new();
    let ctx = hold.ctx(1103, 83.0, LineWrap::Window, Hscroll::default());
    // An ordinary continued line at point, full rows, and a distant edit.
    for n in [257, 330, 511, 880, 4_096, 65_536] {
        let text = plain_slice(&"a".repeat(n));
        let view = Indexed::new(&text);
        for start in [0, 110, (n / 110 - 1) * 110] {
            for q in [
                Query::JustVisible { start, pos: n, margin: 0.0, force_start: false, never_centre: false },
                Query::Rows { from: n, n: -1, anchor: None, row_start: false },
                Query::Centre { pos: n, row: None, margin: 0.0 },
                Query::StartForRows { from: n, n: -2 },
                Query::RowsBetween { from: 0, to: n, y_limit: Some(81.0) },
            ] {
                let actual = indexed.query(&view, &ctx, &OneColumn, q).unwrap();
                let expected = full.query(&view.inner, &ctx, &OneColumn, q).unwrap();
                assert_eq!(actual, expected, "len={n} {q:?}");
                assert_eq!(view.fetched.get(), 0, "row-only query read text at len={n} {q:?}");
            }
        }
        let q = Query::XOf { pos: n };
        assert_eq!(indexed.query(&view, &ctx, &OneColumn, q), full.query(&view.inner, &ctx, &OneColumn, q));
        assert!((1..=220).contains(&view.fetched.get()));
    }
}

#[test]
fn fixed_cells_and_full_wrapping_answer_identically() {
    let (mut indexed, mut full) = (LayoutEngine::cells(10, 10), LayoutEngine::cells(10, 10));
    let hold = CtxHold::new();
    for (columns, extra) in [(1, 0), (12, 4), (31, 0), (80, 9)] {
        let width = columns * 10 + extra;
        let mut ctx = hold.ctx(width, 53.0, LineWrap::Window, Hscroll::default());
        let count = columns as usize;
        let row = count * 507;
        for tail in ["", "x", "q\n", "r\nmore\n"] {
            let text = plain_slice(&("a ".repeat(row) + tail));
            let view = Indexed::new(&text);
            for pos in [0, row - 1, row, row + 1, row * 2 - 1, row * 2, text.utf8.len()] {
                ctx.vscroll_px = if pos.is_multiple_of(2) { 0 } else { 6 };
                let start = pos.saturating_sub(count);
                for q in questions(pos, start) {
                    let actual = indexed.query(&view, &ctx, &OneColumn, q).unwrap();
                    let expected = full.query(&view.inner, &ctx, &OneColumn, q).unwrap();
                    assert_eq!(actual, expected, "width={width} tail={tail:?} {q:?}");
                }
            }
        }
    }
}
#[test]
fn a_projection_keeps_continuations_and_one_row_past_the_screen() {
    let source = "01234 xyz/".repeat(4_000);
    let slice = plain_slice(&source);
    let view = Indexed::new(&slice);
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let limit = source.len();
    let mut ask = |start, wrap| {
        let q = Query::Project { start, limit, rows: 5 };
        let ctx = hold.ctx(313, 50.0, wrap, Hscroll::default());
        engine.query(&view, &ctx, &OneColumn, q).unwrap()
    };
    let mid = 31 * 600;
    assert_eq!(ask(limit, LineWrap::Window), romacs_layout_input::Reply::Projection(None));
    assert_eq!(ask(0, LineWrap::Window), romacs_layout_input::Reply::Projection(Some(0..186)));
    assert_eq!(ask(mid, LineWrap::Window), romacs_layout_input::Reply::Projection(Some(mid - 31..mid + 186)));
    assert_eq!(ask(mid + 9, LineWrap::Window), romacs_layout_input::Reply::Projection(Some(mid - 31..mid + 195)));
    assert_eq!(ask(mid, LineWrap::Word), romacs_layout_input::Reply::Projection(None));
    assert_eq!(ask(mid, LineWrap::Truncate), romacs_layout_input::Reply::Projection(None));
    assert_eq!(view.fetched.get(), 0);
}

/// Keep the publication bounded even when the first row is a short
/// heading or the last few cells of a different huge line.
#[test]
fn the_line_after_the_window_start_is_bounded_too() {
    let line = "x".repeat(31 * 5000);
    let source = format!("h\n{line}\n\n{line}\n");
    let slice = plain_slice(&source);
    let view = Indexed::new(&slice);
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let ctx = hold.ctx(313, 50.0, LineWrap::Window, Hscroll::default());
    let limit = source.len();
    let mut ask = |start| {
        let q = Query::Project { start, limit, rows: 5 };
        engine.query(&view, &ctx, &OneColumn, q).unwrap()
    };
    assert_eq!(ask(0), romacs_layout_input::Reply::Projection(Some(0..2 + 5 * 31)));
    let first_end = 2 + line.len();
    let visible = first_end - 2 * 31..first_end + 2 + 4 * 31;
    assert_eq!(ask(first_end - 9), romacs_layout_input::Reply::Projection(Some(visible)));
    assert_eq!(view.fetched.get(), 0);
}


/// Check row starts with the actual walker on both views, with the
/// fixed-cell shortcut disabled even for the uncut text.
fn check_window_rows(
    engine: &mut LayoutEngine,
    ctx: &romacs_layout_input::WindowCtx<'_>,
    source: &str,
    rows: usize,
    start: usize,
    cut: Range<usize>,
) {
    let full = plain_slice(source);
    let slice = plain_slice(&source[cut.clone()]);
    let views = (SliceView::new(&full), SliceView::new(&slice));
    for n in 0..=i64::try_from(rows).unwrap() {
        let a = super::q_rows(engine, &views.0, ctx, start, n);
        let b = super::q_rows(engine, &views.1, ctx, start - cut.start, n);
        assert_eq!((a.pos, a.moved), (cut.start + b.pos, b.moved), "{start} + {n} in {cut:?}");
    }
}

/// Start at the true line head or after a heading. Include partial
/// rows, empty tails, exact multiples, clipping and trailing newlines.
#[test]
#[ignore = "requires lake build grid-oracle in lean/"]
fn clipping_agrees_with_the_independent_grid_model() {
    let oracle = std::env::var_os("ROMACS_GRID_ORACLE").expect("set ROMACS_GRID_ORACLE");
    let output = std::process::Command::new(oracle).output().expect("run the Lean grid oracle");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let records = String::from_utf8(output.stdout).unwrap();
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let mut seen = std::collections::HashSet::new();
    for line in records.lines() {
        let v: Vec<usize> = line.split_ascii_whitespace().map(|s| s.parse().unwrap()).collect();
        let [cols, rows, head, offset, lines, first, second, tail, left, right]: [usize; 10] = v.try_into().unwrap();
        assert!(seen.insert([cols, rows, head, offset, lines, first, second, tail]));
        let mut source = "top\n"[..head].to_owned() + &"a".repeat(offset + first);
        if lines == 3 {
            source.push('\n');
            source.push_str(&"b".repeat(second));
            source.push('\n');
            source.push_str(&"c".repeat(tail));
        } else {
            assert_eq!(lines, 1);
        }
        let start = head + offset;
        let limit = source.len();
        let slice = plain_slice(&source);
        let view = Indexed::new(&slice);
        let ctx = hold.ctx(u32::try_from(cols * 10 + 3).unwrap(), 90.0, LineWrap::Window, Hscroll::default());
        let reply = engine.query(&view, &ctx, &OneColumn, Query::Project { start, limit, rows }).unwrap();
        let want = (right != 0).then_some(left..right);
        assert_eq!(reply, romacs_layout_input::Reply::Projection(want.clone()), "{line}");
        assert_eq!(view.fetched.get(), 0);
        check_window_rows(&mut engine, &ctx, &source, rows, start, want.unwrap_or(head..limit));
    }
    assert_eq!(seen.len(), 22_048);
}

#[test]
fn every_partial_row_of_a_fractional_grid_matches_the_walker() {
    let engine = || LayoutEngine { store: crate::Store::cells(11.25, 7.3), last: None };
    let (mut indexed, mut full) = (engine(), engine());
    let hold = CtxHold::new();
    let ctx = hold.ctx(230, 57.0, LineWrap::Window, Hscroll::default());
    // Each line fills 31 cells per row. Include the last, full row too.
    for tail in 1..=31 {
        let n = 31 * 50 + tail;
        for ending in ["", "\n"] {
            let text = plain_slice(&("iW ".repeat(n / 3) + &"x".repeat(n % 3) + ending));
            let view = Indexed::new(&text);
            let start = n - tail;
            let q = Query::RowsBetween { from: start, to: n, y_limit: None };
            let actual = indexed.query(&view, &ctx, &OneColumn, q).unwrap();
            let expected = full.query(&view.inner, &ctx, &OneColumn, q).unwrap();
            assert_eq!(actual, expected, "span of {tail} cells, ending {ending:?}");
            assert!(view.fetched.get() <= 62, "walked {} bytes", view.fetched.get());
            for q in questions(n - 1, start) {
                let actual = indexed.query(&view, &ctx, &OneColumn, q).unwrap();
                let expected = full.query(&view.inner, &ctx, &OneColumn, q).unwrap();
                assert_eq!(actual, expected, "{tail} cells, ending {ending:?} {q:?}");
            }
        }
    }
}

#[test]
fn truncated_projection_preserves_point_shift_and_skips_only_hidden_tails() {
    use romacs_layout_input::Reply;
    let text = plain_slice(&format!("{}\n{}\nend", "x".repeat(9000), "y".repeat(9000)));
    let view = Indexed::new(&text);
    let hold = CtxHold::new();
    let mut ctx = hold.ctx(110, 30.0, LineWrap::Truncate, Hscroll { rows: 0, point_row: 1500 });
    let mut engine = LayoutEngine::cells(10, 10);
    let q = Query::Project { start: 0, limit: text.utf8.len(), rows: 3 };
    ctx.point_byte = Some(9160);
    let Reply::Clipped(parts) = engine.query(&view, &ctx, &OneColumn, q).unwrap() else { panic!("no projection") };
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0].start, 0);
    assert!((12..150).contains(&parts[0].end));
    assert_eq!(parts[1].start, 9000);
    assert!(parts[1].end >= 9001 + 162);
    assert_eq!(&text.utf8[parts[2].clone()], "\nend");
    assert!(view.fetched.get() < 1024);
    ctx.point_byte = Some(15000);
    assert_eq!(engine.query(&view, &ctx, &OneColumn, q).unwrap(), Reply::Projection(None));
}
