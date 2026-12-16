mod cells;

use super::*;
use romacs_layout_input::{
    MotionRows, PlacedPos, PointPlace, SpanRows, Decor, Face, FaceHandle, FaceRun, FontAlternativeState, FontSelectionState, FontsetState,
    Hscroll, LineNumbers, LineWrap, NoFont, OneColumn, SliceView, TextSlice,
};
use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

struct CtxHold {
    faces: [Face; 1],
    alts: FontAlternativeState,
    fontsets: Arc<FontsetState>,
    no_font: NoFont,
    line_numbers: Option<LineNumbers>,
}

impl CtxHold {
    fn new() -> Self {
        Self {
            faces: [Face {
                foreground: [255; 3], background: [0; 3], family: "monospace".into(),
                pixel_size: 16.0, weight: 400, italic: false, width: 5, decor: Decor::default(),
            }],
            alts: FontAlternativeState::default(), fontsets: Arc::new(FontsetState::default()),
            no_font: NoFont::default(), line_numbers: None,
        }
    }
    fn ctx(&self, width: u32, body_height: f32, wrap: LineWrap, hscroll: Hscroll) -> WindowCtx<'_> {
        WindowCtx {
            window_id: 1, width, body_height, vscroll_px: 0, hscroll, wrap, tab_width: 8,
            left_fringe: 8, right_fringe: 8, line_glyphs: [None; 2],
            line_numbers: self.line_numbers.as_ref(), faces: &self.faces, point_byte: None,
            font_selection: FontSelectionState::default(), font_alternatives: &self.alts,
            fontsets: &self.fontsets, no_font: &self.no_font,
        }
    }
}

fn plain_slice(s: &str) -> TextSlice {
    TextSlice { utf8: s.into(), face_runs: vec![], raw: vec![], extends: vec![] }
}

struct CountingSlice<'a> { inner: SliceView<'a>, bytes_read: Cell<usize>, scan_bytes: Cell<usize> }

impl TextView for CountingSlice<'_> {
    fn bounds(&self) -> Range<usize> { self.inner.bounds() }
    fn slices<'a>(&'a self, range: Range<usize>, out: &mut Vec<Slice<'a>>) {
        self.bytes_read.set(self.bytes_read.get() + range.end.saturating_sub(range.start));
        self.inner.slices(range, out);
    }
    fn newline_after(&self, at: usize, limit: usize) -> Option<usize> {
        let nl = self.inner.newline_after(at, limit);
        let scanned = nl.map_or(limit.min(self.inner.bounds().end), |i| i + 1).saturating_sub(at);
        self.scan_bytes.set(self.scan_bytes.get() + scanned);
        nl
    }
    fn newline_before(&self, at: usize, limit: usize) -> Option<usize> {
        let nl = self.inner.newline_before(at, limit);
        let end = at.min(self.inner.bounds().end);
        let scanned = end.saturating_sub(nl.unwrap_or(limit));
        self.scan_bytes.set(self.scan_bytes.get() + scanned);
        nl
    }
    fn face_runs(&self, range: Range<usize>, out: &mut Vec<FaceRun>) { self.inner.face_runs(range, out); }
    fn floor_char_boundary(&self, at: usize) -> usize { self.inner.floor_char_boundary(at) }
}

#[test]
fn slices_to_text_borrows_single_utf8_and_decodes_raw_and_verbatim() {
    let mut raw = vec![99];
    let borrowed = slices_to_text(&[Slice::Utf8("hello")], &mut raw);
    assert!(matches!(borrowed, Cow::Borrowed("hello")));
    assert!(raw.is_empty());

    let decoded = slices_to_text(&[Slice::Utf8("a"), Slice::Raw(&[b'b', 0x80, 0xFF]), Slice::Utf8("z")], &mut raw);
    assert_eq!(decoded.as_ref(), "ab\u{80}\u{ff}z");
    assert_eq!(raw, vec![2, 4]);

    let vtext = slices_to_text(&[Slice::Utf8("x"), Slice::Verbatim("\u{e800}".as_bytes()), Slice::Verbatim(&[0xFF])], &mut raw);
    assert_eq!(vtext.as_ref(), "x\u{e800}\u{ff}");
    assert_eq!(raw, vec![1, 4]);
}

fn q_rows(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, from: usize, n: i64) -> MotionRows {
    match eng.query(view, ctx, &OneColumn, Query::Rows { from, n, anchor: None, row_start: false }).unwrap() { Reply::Rows(r) => r, _ => panic!() }
}
fn q_span(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, from: usize, to: usize) -> SpanRows {
    match eng.query(view, ctx, &OneColumn, Query::RowsBetween { from, to, y_limit: None }).unwrap() { Reply::RowsBetween(s) => s, _ => panic!() }
}
fn q_pos(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, row_start: usize, goal: Goal) -> usize {
    match eng.query(view, ctx, &OneColumn, Query::PositionAt { row_start, goal }).unwrap() { Reply::PositionAt(b) => b, _ => panic!() }
}
fn q_x(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, pos: usize) -> PointPlace {
    match eng.query(view, ctx, &OneColumn, Query::XOf { pos }).unwrap() { Reply::XOf(p) => p, _ => panic!() }
}
fn q_vis(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, start: usize, pos: Option<usize>) -> Option<PlacedPos> {
    match eng.query(view, ctx, &OneColumn, Query::Visible { start, pos }).unwrap() { Reply::Visible(p) => p, _ => panic!() }
}
fn q_xy(eng: &mut LayoutEngine, view: &dyn TextView, ctx: &WindowCtx<'_>, win_start: usize, x: f32, y: f32) -> Option<PlacedPos> {
    match eng.query(view, ctx, &OneColumn, Query::PositionAtXy { win_start, x, y }).unwrap() { Reply::PositionAtXy(p) => p, _ => panic!() }
}

#[test]
fn rows_wrapped_and_word_wrapped_up_and_down() {
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let text = plain_slice("abcdefghij\nhello world again\nend");
    let view = SliceView::new(&text);

    let ctx = hold.ctx(50, 100.0, LineWrap::Window, Hscroll::default());
    let r = q_rows(&mut engine, &view, &ctx, 0, 1);
    assert_eq!((r.pos, r.moved, r.height), (5, 1, 10.0));
    let r = q_rows(&mut engine, &view, &ctx, 0, 2);
    assert_eq!((r.pos, r.moved), (11, 2));
    let r = q_rows(&mut engine, &view, &ctx, 16, -2);
    assert_eq!((r.pos, r.moved), (5, -2));
    let r = q_rows(&mut engine, &view, &ctx, 16, -99);
    assert_eq!((r.pos, r.moved), (0, -3));

    let wctx = hold.ctx(70, 100.0, LineWrap::Word, Hscroll::default());
    let span = q_span(&mut engine, &view, &wctx, 11, 28);
    assert_eq!(span.rows.iter().map(|r| r.start).collect::<Vec<_>>(), vec![11, 17, 23]);
}

#[test]
fn backwards_from_a_partial_line_counts_rows_in_utf8_bytes() {
    let (mut engine, hold) = (LayoutEngine::cells(10, 10), CtxHold::new());
    let text = plain_slice("αβγδεζηθι\nx");
    let view = SliceView::new(&text);
    let ctx = hold.ctx(30, 30.0, LineWrap::Window, Hscroll::default());
    // A start in the third row reads only part of the preceding line.
    // A start after the newline sees the whole, cached line.
    for from in [16, 19] {
        for (n, want) in [(-1, 12), (-2, 6), (-3, 0), (-4, 0)] {
            let q = Query::Rows { from, n, anchor: None, row_start: true };
            let Reply::Rows(row) = engine.query(&view, &ctx, &OneColumn, q).unwrap() else { panic!() };
            assert_eq!((row.pos, row.moved), (want, n.max(-3)), "from {from}, n {n}");
        }
    }
    assert_eq!(engine.centre(&view, &ctx, &OneColumn, 19, Some(2), 0.0).unwrap(), Some(6));
}

#[test]
fn height_limit_returns_the_first_unread_byte_even_at_a_final_newline() {
    let (mut engine, hold) = (LayoutEngine::cells(10, 10), CtxHold::new());
    let text = plain_slice("αβγδε\nx\n");
    let view = SliceView::new(&text);
    let ctx = hold.ctx(30, 30.0, LineWrap::Window, Hscroll::default());
    for (limit, end, rows) in [(0.0, 0, 0), (5.0, 6, 1), (20.0, 11, 2), (30.0, 13, 3), (31.0, 13, 4)] {
        let q = Query::RowsBetween { from: 0, to: text.utf8.len(), y_limit: Some(limit) };
        let Reply::RowsBetween(span) = engine.query(&view, &ctx, &OneColumn, q).unwrap() else { panic!() };
        assert_eq!((span.end, span.rows.len()), (end, rows), "limit {limit}");
    }
}

#[test]
fn truncated_hscroll_x_of_visible_and_position_at_xy() {
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let text = plain_slice("0123456789abcdefghij\nsecond\n");
    let view = SliceView::new(&text);
    let ctx = hold.ctx(60, 100.0, LineWrap::Truncate, Hscroll::uniform(30));

    let place = q_x(&mut engine, &view, &ctx, 5);
    assert_eq!((place.x, place.line_x, place.truncated_left, place.truncated_right), (20.0, 50.0, true, true));

    let p_left = q_vis(&mut engine, &view, &ctx, 0, Some(1)).unwrap();
    assert!(p_left.left_hidden);
    assert_eq!(romacs_display_protocol::Px(p_left.rect[0]), romacs_display_protocol::Px(-20.0));

    let p_right = q_vis(&mut engine, &view, &ctx, 0, Some(15)).unwrap();
    assert!(p_right.right_hidden);

    let hit = q_xy(&mut engine, &view, &ctx, 0, 25.0, 15.0).unwrap();
    assert_eq!((hit.vpos, hit.byte), (1, 26));

    assert_eq!(q_pos(&mut engine, &view, &ctx, 0, Goal::Text(45.0)), 4);

    // Zero-height body with multiple lines hides every row (6b).
    let zero_ctx = hold.ctx(60, 0.0, LineWrap::Truncate, Hscroll::default());
    assert_eq!(q_vis(&mut engine, &view, &zero_ctx, 0, Some(0)), None);
    assert_eq!(q_xy(&mut engine, &view, &zero_ctx, 0, 5.0, 0.0), None);
}

#[test]
fn line_numbers_shift_gutter_and_x() {
    let mut engine = LayoutEngine::cells(10, 10);
    let mut hold = CtxHold::new();
    hold.line_numbers = Some(LineNumbers {
        columns: 3, face: FaceHandle(0), current: FaceHandle(0),
        labels: vec![(0, " 1 ".into(), true), (4, " 2 ".into(), false)],
    });
    let text = plain_slice("abc\ndef");
    let view = SliceView::new(&text);
    let ctx = hold.ctx(100, 100.0, LineWrap::Window, Hscroll::default());
    let p = q_x(&mut engine, &view, &ctx, 1);
    assert_eq!((p.gutter, p.x), (30.0, 40.0));
    assert_eq!(q_pos(&mut engine, &view, &ctx, 0, Goal::Window(45.0)), 1);
}

#[test]
fn long_truncated_line_reads_bounded_prefix_only() {
    let mut engine = LayoutEngine::cells(10, 10);
    let hold = CtxHold::new();
    let ctx = hold.ctx(80, 100.0, LineWrap::Truncate, Hscroll::default());
    let counts = [10_000, 1_000_000].map(|len| {
        let s = format!("before\n{}\nafter\n", "x".repeat(len));
        let slice = plain_slice(&s);
        let view = CountingSlice { inner: SliceView::new(&slice), bytes_read: Cell::new(0), scan_bytes: Cell::new(0) };
        // Row-0 visible and hit-test on a huge truncated line must neither scan backward nor forward past the prefix.
        let mid_start = 7 + len / 2;
        let vis0 = q_vis(&mut engine, &view, &ctx, mid_start, Some(mid_start + 3)).unwrap();
        assert_eq!((vis0.vpos, vis0.byte), (0, mid_start + 3));
        let hit0 = q_xy(&mut engine, &view, &ctx, mid_start, 25.0, 5.0).unwrap();
        assert_eq!((hit0.vpos, hit0.byte), (0, mid_start + 2));
        let row0_total = view.bytes_read.get() + view.scan_bytes.get();

        let span = q_span(&mut engine, &view, &ctx, 0, s.len());
        assert_eq!(span.rows.len(), 4);
        let hit = q_xy(&mut engine, &view, &ctx, 0, 5.0, 25.0).unwrap();
        assert_eq!(hit.byte, 7 + len + 1);
        let vis = q_vis(&mut engine, &view, &ctx, 0, Some(7 + len / 2)).unwrap();
        assert!(vis.right_hidden && vis.vpos == 1);
        (row0_total, view.bytes_read.get())
    });
    assert_eq!(counts[0], counts[1], "work must follow view width, not line length: {counts:?}");
    assert!(counts[0].0 < 1024 && counts[0].1 < 2048, "expected bounded reads: {:?}", counts[0]);
}

#[test]
fn start_for_rows_centre_and_just_visible_rules() {
    let (mut eng, hold, mut text) = (LayoutEngine::cells(10, 10), CtxHold::new(), String::with_capacity(200));
    for i in 0..50 { let _ = std::fmt::Write::write_fmt(&mut text, format_args!("L{i:02}\n")); }
    let (slice, ctx, line) = (plain_slice(&text), hold.ctx(100, 100.0, LineWrap::Window, Hscroll::default()), |n: usize| n * 4);
    let view = SliceView::new(&slice);
    let v = |start, point, clear_vscroll| Visibility { start, point, clear_vscroll };
    // start_for_rows: down, up, zero, clamped at edges.
    for (from, n, want) in [(line(10) + 2, 0, line(10)), (line(10), 8, line(18)), (line(10), -4, line(6)), (line(2), -10, 0), (line(48), 10, text.len())] {
        assert_eq!(eng.start_for_rows(&view, &ctx, &OneColumn, from, n).unwrap(), want);
    }
    // centre: middle, top K, bottom -K, margin cap, kept when -K fills window.
    for (pos, row, m, want) in [
        (line(25) + 1, None, 0.0, Some(line(20))), (line(25), Some(0), 0.0, Some(line(25))),
        (line(25), Some(0), 20.0, Some(line(23))), (line(25), Some(-1), 0.0, Some(line(16))),
        (line(25), Some(-3), 0.0, Some(line(18))), (line(25), Some(-20), 0.0, None),
        (text.len(), Some(-3), 0.0, Some(line(43))),
    ] {
        assert_eq!(eng.centre(&view, &ctx, &OneColumn, pos, row, m).unwrap(), want);
    }
    // just_visible: visible stays, near scrolls just enough, far centres (unless never_centre), margin, force_start.
    for (s, p, m, force, never, want) in [
        (line(10), line(15), 0.0, false, false, v(line(10), line(15), false)),
        (line(10), line(20), 0.0, false, false, v(line(11), line(20), true)),
        (line(10), line(29), 0.0, false, false, v(line(20), line(29), true)),
        (line(10), line(30), 0.0, false, false, v(line(25), line(30), true)),
        (line(10), line(30), 0.0, false, true, v(line(21), line(30), true)),
        (line(20), line(19), 0.0, false, false, v(line(19), line(19), true)),
        (line(20), line(9), 0.0, false, false, v(line(4), line(9), true)),
        (0, line(1), 20.0, false, false, v(0, line(1), false)),
        (line(10), line(11), 20.0, false, false, v(line(9), line(11), true)),
        (line(10), line(18), 20.0, false, false, v(line(11), line(18), true)),
        // The fifth row ends exactly halfway down a ten-row body.
        (line(20), line(5), 20.0, true, false, v(line(20), line(24), false)),
        (line(20), line(40), 20.0, true, false, v(line(20), line(24), false)),
        (line(20), line(25), 20.0, true, false, v(line(20), line(25), false)),
    ] {
        assert_eq!(eng.just_visible(&view, &ctx, &OneColumn, s, p, m, force, never).unwrap(), want);
    }
    // vscroll keeps shown row and clears hidden row; tall row counts as shown.
    let mut vctx = ctx;
    vctx.vscroll_px = 20;
    assert_eq!(eng.just_visible(&view, &vctx, &OneColumn, line(10), line(15), 0.0, false, false).unwrap(), v(line(10), line(15), false));
    assert_eq!(eng.just_visible(&view, &vctx, &OneColumn, line(10), line(10), 0.0, false, false).unwrap(), v(line(10), line(10), true));
    let tiny = hold.ctx(100, 6.0, LineWrap::Window, Hscroll::default());
    assert_eq!(eng.just_visible(&view, &tiny, &OneColumn, line(10), line(10), 0.0, false, false).unwrap(), v(line(10), line(10), false));
}

/// Deep in one long word-wrapped line, the questions that find a row
/// by searching the line's kept rows answer what a walk from the
/// line's start finds: upward motion lands on the row N above, a
/// window starting on a continuation row counts its rows from there,
/// and scrolling to a far point puts its row on the window's last.
#[test]
fn rows_found_deep_in_a_long_line_agree_with_the_walk() {
    let (mut eng, hold) = (LayoutEngine::cells(10, 10), CtxHold::new());
    let words = (0..600).map(|i| format!("word{i} ")).collect::<Vec<_>>().concat();
    let slice = plain_slice(&format!("{words}\nend"));
    let (view, ctx) = (SliceView::new(&slice), hold.ctx(130, 100.0, LineWrap::Word, Hscroll::default()));
    let starts: Vec<usize> = q_span(&mut eng, &view, &ctx, 0, words.len()).rows.iter().map(|r| r.start).collect();
    assert!(starts.len() > 400, "{} rows", starts.len());
    // Rows to the middle of the line, read short of its end and wrapped
    // on from each other, are the cached whole line's.
    let whole: Vec<usize> = q_span(&mut eng, &view, &ctx, 0, words.len() + 1).rows.iter().map(|r| r.start).collect();
    assert_eq!(whole[..starts.len()], starts[..]);
    let half: Vec<usize> = q_span(&mut eng, &view, &ctx, 0, starts[201] - 1).rows.iter().map(|r| r.start).collect();
    assert_eq!(half[..], starts[..=200]);
    // From row K up N rows: to row WANT, MOVED rows.
    for (k, n, want, moved) in [(400, 1, 399, -1), (400, 7, 393, -7), (250, 120, 130, -120), (3, 3, 0, -3), (3, 10, 0, -3)] {
        let r = q_rows(&mut eng, &view, &ctx, starts[k] + 2, -n);
        assert_eq!((r.pos, r.moved), (starts[want], moved), "row {k} up {n}");
    }
    let placed = q_vis(&mut eng, &view, &ctx, starts[300], Some(starts[303] + 1)).unwrap();
    assert_eq!((placed.vpos, placed.row_start), (3, starts[303]));
    let vis = eng.just_visible(&view, &ctx, &OneColumn, starts[300], starts[340] + 1, 0.0, false, true).unwrap();
    assert_eq!((vis.start, vis.point), (starts[331], starts[340] + 1));
}

#[test]
fn rows_down_x_of_and_rows_below_height_seek_deep_in_long_line() {
    let (mut eng, hold) = (LayoutEngine::cells(10, 10), CtxHold::new());
    let words = (0..600).map(|i| format!("word{i} ")).collect::<Vec<_>>().concat();
    let slice = plain_slice(&format!("{words}\nnext\nend"));
    let (view, ctx) = (SliceView::new(&slice), hold.ctx(130, 100.0, LineWrap::Word, Hscroll::default()));
    let starts: Vec<usize> = q_span(&mut eng, &view, &ctx, 0, words.len()).rows.iter().map(|r| r.start).collect();
    let last = starts.len() - 1;
    // rows_down: n = 0, small n, large n, crossing into next line, past EOF.
    for (k, n, want_pos, want_moved) in [
        (300, 0, starts[300], 0),
        (300, 1, starts[301], 1),
        (300, 50, starts[350], 50),
        (last, 0, starts[last], 0),
        (last, 1, words.len() + 1, 1),
        (last - 2, 3, words.len() + 1, 3),
        (last - 2, 100, slice.utf8.len(), 4),
    ] {
        let r = q_rows(&mut eng, &view, &ctx, starts[k] + 1, n);
        assert_eq!((r.pos, r.moved), (want_pos, want_moved), "row {k} down {n}");
    }
    // x_of deep in the wrapped line matches column offset on its row.
    for k in [0, 150, 350, last] {
        let p = eng.query(&view, &ctx, &OneColumn, Query::XOf { pos: starts[k] + 2 }).unwrap();
        let Reply::XOf(place) = p else { panic!("expected XOf") };
        assert_eq!(place.x.to_bits(), 20.0f32.to_bits(), "row {k}");
    }
    // centre with negative row uses rows_below_height deep in the wrapped line.
    assert_eq!(eng.centre(&view, &ctx, &OneColumn, starts[350] + 1, Some(-3), 0.0).unwrap(), Some(starts[343]));
    assert_eq!(eng.centre(&view, &ctx, &OneColumn, starts[last] + 1, Some(-3), 0.0).unwrap(), Some(starts[last - 7]));
}
