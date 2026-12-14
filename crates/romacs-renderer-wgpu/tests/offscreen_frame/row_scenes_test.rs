//! A frame drawn from rows kept across frames equals the same frame drawn
//! whole, byte for byte, over a sequence of frames: edits in either of two windows,
//! a scroll, cursor moves and styles, a blink, a selection and a
//! theme change, with a mode line, a border, a scroll bar, a boxed face and
//! a wave underline on screen; at a whole and at a fractional device scale,
//! with rows that share slot ids, and with each text row placed from a row
//! kept across frames, as layout places them.
use super::*;
use romacs_display_protocol::FrameGlyphBuilder;
use romacs_display_protocol::face::UnderlineStyle;
use romacs_display_protocol::frame_glyphs::{FringeBitmapData, FringeSide, WindowCursor};
use romacs_display_protocol::display_rows::{DisplayRow, FrameRow, FrameRows, INKS_PER_SLOT, Look, PlacedRow, RowExtra, RowGlyph, RowInk, RowKind};
use romacs_renderer_wgpu::RowCache;
use std::sync::Arc;

use super::row_cache_test::rows_equal_whole;

#[derive(Clone)]
struct Scene {
    left: Vec<&'static str>,
    right: Vec<&'static str>,
    first: usize,
    selected: Option<(usize, std::ops::Range<usize>)>,
    fg: Color,
    bg: Color,
    cursor: (usize, usize, CursorStyle),
    /// A fringe bitmap wider than its column on the other window's last row.
    fringe: bool,
}

const ROW: f32 = 12.0;
const CELL: f32 = 7.0;
const SPLIT: f32 = 46.0;
const NORMAL: u32 = 0;
const SELECTED: u32 = 1;
const MODE: u32 = 2;
const BOXED: u32 = 3;
const WAVY: u32 = 4;
const UNDERLINED: u32 = 5;

fn face(frame: &mut FrameGlyphBuffer, id: u32, fg: Color, bg: Color) {
    frame.set_face_with_font(
        FaceId::new(id),
        fg,
        Some(bg),
        "monospace",
        400,
        false,
        14.0,
        0,
        None,
        0,
        None,
        0,
        None,
    );
}

/// SCENE's frame at SCALE; with `shared_slots`, a frame cell taller than
/// its rows, so glyphs of two rows can share a slot id (derived from pixels),
/// which places no cursor.
fn scene_frame(scene: &Scene, scale: f32, shared_slots: bool) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(px::of(W) / scale, px::of(H) / scale);
    (frame.char_width, frame.char_height) = (CELL, if shared_slots { 2.0 * ROW } else { ROW });
    frame.background = scene.bg;
    scene_faces(&mut frame, scene);
    let mut builder = FrameGlyphBuilder::new(&mut frame);
    scene_windows(&mut builder, scene);
    scene_mode_line(&mut builder, scene);
    scene_cursors(&mut frame, scene);
    frame
}

fn scene_faces(frame: &mut FrameGlyphBuffer, scene: &Scene) {
    face(frame, SELECTED, scene.fg, Color::rgb(0.2, 0.3, 0.6));
    face(frame, MODE, scene.fg, Color::rgb(0.35, 0.35, 0.4));
    face(frame, BOXED, scene.fg, scene.bg);
    face(frame, WAVY, scene.fg, scene.bg);
    face(frame, UNDERLINED, scene.fg, scene.bg);
    face(frame, NORMAL, scene.fg, scene.bg);
    {
        let boxed = frame.faces.get_mut(&FaceId::new(BOXED)).unwrap();
        boxed.attributes |= FaceAttributes::BOX;
        boxed.box_type = BoxType::Line;
        boxed.box_color = Some(Color::GREEN);
        boxed.box_line_width = 1.into();
        let wavy = frame.faces.get_mut(&FaceId::new(WAVY)).unwrap();
        wavy.attributes |= FaceAttributes::UNDERLINE;
        wavy.underline_style = UnderlineStyle::Wave;
        wavy.underline_color = Some(Color::RED);
        let underlined = frame.faces.get_mut(&FaceId::new(UNDERLINED)).unwrap();
        underlined.attributes |= FaceAttributes::UNDERLINE;
        underlined.underline_style = UnderlineStyle::Line;
        underlined.underline_color = Some(Color::rgb(0.3, 0.9, 0.3));
    }
}

fn text(
    frame: &mut FrameGlyphBuilder<'_>,
    window: i64,
    x0: f32,
    lines: &[&str],
    first: usize,
    styled: impl Fn(usize, usize) -> u32,
) {
    frame.set_draw_context(DisplayWindowId::new(window), GlyphRowRole::Text, None);
    for (row, line) in lines.iter().skip(first).take(4).enumerate() {
        for (col, ch) in line.chars().enumerate() {
            let (x, y) = (x0 + 2.0 + px::count(col) * CELL, 1.0 + px::count(row) * ROW);
            let id = styled(row + first, col);
            // The first line's tail is set two pixels taller: one
            // underline run over glyphs of two heights.
            let height = if window == 1 && row + first == 0 && col >= 3 { ROW + 2.0 } else { ROW };
            if id == SELECTED {
                frame.add_stretch(
                    (x, y, frame.slot_row(y)),
                    (CELL, ROW),
                    Color::rgb(0.2, 0.3, 0.6),
                    FaceId::new(SELECTED),
                    romacs_display_protocol::frame_glyphs::StretchLook::default(),
                );
            }
            frame.add_char(ch, (x, y, frame.slot_row(y)), (CELL, height, 9.0), FaceId::new(id), BoxVerticalEdges::Both);
        }
    }
}

fn scene_windows(frame_b: &mut FrameGlyphBuilder<'_>, scene: &Scene) {
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_background(0.0, 0.0, SPLIT, 52.0, scene.bg);
    text(
        frame_b,
        1,
        0.0,
        &scene.left,
        scene.first,
        |row, col| match &scene.selected {
            Some((r, cols)) if *r == row && cols.contains(&col) => SELECTED,
            _ if row == 0 => UNDERLINED,
            _ if row == 1 && col < 4 => BOXED,
            _ => NORMAL,
        },
    );
    frame_b.add_border(SPLIT, 0.0, 2.0, 52.0, Color::rgb(0.5, 0.5, 0.5));
    frame_b.set_draw_context(DisplayWindowId::new(2), GlyphRowRole::Text, None);
    frame_b.add_background(SPLIT + 2.0, 0.0, px::of(W) - SPLIT - 2.0, 52.0, scene.bg);
    text(frame_b, 2, SPLIT + 2.0, &scene.right, 0, |row, col| {
        if row == 2 && (1..5).contains(&col) {
            WAVY
        } else {
            NORMAL
        }
    });
    if scene.fringe {
        // Sixteen columns of ink in a two-pixel fringe, on a row with no text.
        frame_b.register_fringe_bitmap(
            1,
            FringeBitmapData { bits: vec![0xFFFF; 8], width: 16, height: 8, period: 0, align: 0 },
        );
        frame_b.push_fringe_bitmap((SPLIT + 2.0, 1.0 + 3.0 * ROW, 2.0, ROW), 1, FaceId::new(NORMAL), FringeSide::Left);
    }
}

fn scene_mode_line(frame_b: &mut FrameGlyphBuilder<'_>, scene: &Scene) {
    // The mode line shows point's line and column, as a status bar does.
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
    frame_b.add_stretch(
        (0.0, 52.0, frame_b.slot_row(52.0)),
        (px::of(W), ROW),
        Color::rgb(0.35, 0.35, 0.4),
        FaceId::new(MODE),
        romacs_display_protocol::frame_glyphs::StretchLook::default(),
    );
    let (row, col, _) = scene.cursor;
    for (at, ch) in format!("L{row} C{col}").chars().enumerate() {
        frame_b.add_char(ch, (2.0 + px::count(at) * CELL, 52.0, frame_b.slot_row(52.0)), (CELL, ROW, 9.0), FaceId::new(MODE), BoxVerticalEdges::Both);
    }
}

fn scene_cursors(frame: &mut FrameGlyphBuffer, scene: &Scene) {
    let (row, col, style) = scene.cursor;
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(1),
        x: 2.0 + px::count(col) * CELL,
        y: 1.0 + px::count(row) * ROW,
        width: CELL,
        height: ROW,
        style,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg: Color::rgb(0.05, 0.05, 0.05),
        active: true,
        char_cell: Some(romacs_display_protocol::CharCell { x: 2.0 + px::count(col) * CELL, width: CELL, byte: None }),
    });
    // The other window's cursor, unselected: drawn hollow.
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(2),
        x: SPLIT + 2.0 + CELL,
        y: 1.0,
        width: CELL,
        height: ROW,
        style: CursorStyle::Hollow,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg: Color::BLACK,
        active: false,
        char_cell: None,
    });
}

/// The scenes a session goes through, and whether each shows its cursor.
fn sequence() -> Vec<(&'static str, Scene, bool)> {
    let start = Scene {
        left: vec!["first", "boxed one", "third", "fourth", "fifth", "sixth"],
        right: vec!["right", "side text", "a wavy word", "last"],
        first: 0,
        selected: None,
        fg: Color::rgb(0.9, 0.9, 0.85),
        bg: Color::rgb(0.10, 0.12, 0.16),
        cursor: (0, 0, CursorStyle::FilledBox),
        fringe: false,
    };
    let mut steps = vec![("start", start.clone(), true)];
    let mut next = |name, change: &dyn Fn(&mut Scene), visible| {
        let mut scene = steps.last().unwrap().1.clone();
        change(&mut scene);
        steps.push((name, scene, visible));
    };
    next("cursor moves", &|s| s.cursor.1 = 3, true);
    next("cursor blinks off", &|_| {}, false);
    next("cursor blinks on", &|_| {}, true);
    next(
        "cursor moves down",
        &|s| s.cursor = (1, 2, CursorStyle::FilledBox),
        true,
    );
    next("a character is typed", &|s| s.left[2] = "thxird", true);
    next(
        "a character is typed in the other window",
        &|s| s.right[1] = "sidee text",
        true,
    );
    next(
        "a line is deleted",
        &|s| {
            s.left.remove(2);
        },
        true,
    );
    next("the window scrolls a line", &|s| s.first = 1, true);
    next(
        "a bar cursor",
        &|s| s.cursor = (1, 2, CursorStyle::Bar(2.0)),
        true,
    );
    next(
        "a hollow cursor",
        &|s| s.cursor = (1, 2, CursorStyle::Hollow),
        true,
    );
    // No glyph in its slot: the row's last glyph places it.
    next(
        "a cursor past its line's end",
        &|s| s.cursor = (0, 5, CursorStyle::FilledBox),
        true,
    );
    next(
        "a selection",
        &|s| {
            s.selected = Some((3, 1..4));
            s.cursor = (2, 4, CursorStyle::FilledBox);
        },
        true,
    );
    next("the selection grows", &|s| s.selected = Some((3, 1..5)), true);
    next(
        "a theme change",
        &|s| {
            s.fg = Color::rgb(0.1, 0.1, 0.1);
            s.bg = Color::rgb(0.95, 0.94, 0.9);
        },
        true,
    );
    next("nothing changed", &|_| {}, true);
    // The cursor inside the taller tail of an underlined line.
    next("a cursor in a line of two heights", &|s| { s.first = 0; s.cursor = (0, 4, CursorStyle::FilledBox); }, true);
    next("a fringe indicator on a line with no text", &|s| { s.right[3] = ""; s.fringe = true; }, true);
    next("the fringe indicator goes", &|s| s.fringe = false, true);
    steps
}

fn through_rows_equals_whole(scale: f32, shared_slots: bool, alpha: f32) {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    h.renderer.set_scale_factor(scale);
    let mut rows = RowCache::default();
    let mut tessellated = std::collections::HashMap::new();
    for (name, scene, visible) in sequence() {
        let mut frame = scene_frame(&scene, scale, shared_slots);
        frame.background_alpha = alpha;
        tessellated.insert(name, rows_equal_whole(&mut h, &mut rows, &frame, scale, visible, name).tessellated);
    }
    // A row is tessellated only when what it draws changes; a cursor
    // changes none.
    for name in ["cursor blinks off", "cursor blinks on", "a bar cursor", "a hollow cursor", "nothing changed"] {
        assert_eq!(tessellated[name], 0, "{name} tessellates nothing");
    }
    for name in ["cursor moves", "cursor moves down"] {
        assert_eq!(tessellated[name], 1, "{name}: the mode line's row alone, which shows point's column");
    }
    assert_eq!(tessellated["a character is typed in the other window"], 1, "its row, not the other window's");
    assert!(tessellated["a theme change"] >= 6, "every row's paint changed");
}

#[test]
fn a_frame_through_rows_equals_it_drawn_whole() {
    through_rows_equals_whole(1.0, false, 1.0);
}

#[test]
fn a_translucent_frame_through_rows_equals_it_drawn_whole() {
    // A frame whose background lets the desktop through (`alpha-background').
    through_rows_equals_whole(1.0, false, 0.9);
}

#[test]
fn a_frame_through_rows_equals_it_drawn_whole_where_rows_share_slots() {
    // Rows two to a grid slot: the cursor inverts the glyph it covers, never
    // its slot-mate a row away, in the whole pass and in its patch alike.
    through_rows_equals_whole(1.0, true, 1.0);
}

#[test]
fn a_frame_through_rows_equals_it_drawn_whole_at_a_fractional_scale() {
    through_rows_equals_whole(1.5, false, 1.0);
}


/// GLYPHS, one text row of a window from TOP, frozen as layout freezes a
/// row: under the id of a row KEPT holds alike, as a line's cache would.
fn freeze(glyphs: &[FrameGlyph], top: f32, cell: (f32, f32), kept: &mut Vec<Arc<DisplayRow>>) -> PlacedRow {
    let (mut faces, mut extras, mut frozen) = (Vec::new(), Vec::new(), Vec::new());
    for glyph in glyphs {
        let face = glyph.face_id().unwrap_or_default();
        let slot = faces.iter().position(|&id| id == face).unwrap_or_else(|| { faces.push(face); faces.len() - 1 });
        let row_glyph = |kind, ch, (x, y, width, height, ascent), edges| RowGlyph {
            x, y: y - top, dy: 0.0, width, height, ascent, ch, byte: RowGlyph::NO_BYTE, slot: u16::try_from(slot).unwrap_or(u16::MAX), kind,
            look: Look::new(edges, RowInk::Face),
        };
        frozen.push(match glyph {
            FrameGlyph::Char { char, x, y, width, height, ascent, box_vertical_edges, .. } =>
                row_glyph(RowKind::Char, u32::from(*char), (*x, *y, *width, *height, *ascent), *box_vertical_edges),
            FrameGlyph::Stretch { x, y, width, height, bg, box_vertical_edges, tree, rule, .. } => {
                extras.push(RowExtra::Stretch { bg: *bg, tree: tree.clone(), rule: *rule });
                let at = u32::try_from(extras.len() - 1).unwrap_or(u32::MAX);
                row_glyph(RowKind::Stretch, at, (*x, *y, *width, *height, 0.0), *box_vertical_edges)
            }
            _ => unreachable!("a scene's text rows hold characters and stretches"),
        });
    }
    let row = DisplayRow::new(frozen, extras);
    let at = kept.iter().position(|kept| **kept == row).unwrap_or_else(|| { kept.push(Arc::new(row.lasting())); kept.len() - 1 });
    let row = Arc::clone(&kept[at]);
    let first = &glyphs[0];
    PlacedRow { origin: (0.0, top), window: first.window_id().unwrap_or_default(), role: GlyphRowRole::Text, clip: first.clip_rect(),
        ink_clip: None, cell, palette: faces.iter().flat_map(|&face| [face; INKS_PER_SLOT]).collect(), row }
}

/// FRAME with each text row of its windows placed from a row KEPT
/// shares, as layout places the rows its line caches keep; its other
/// glyphs as they are.
fn placed(frame: &FrameGlyphBuffer, kept: &mut Vec<Arc<DisplayRow>>) -> FrameGlyphBuffer {
    let line = |glyph: &FrameGlyph| match glyph {
        FrameGlyph::Char { row_role: GlyphRowRole::Text, window_id, y, .. }
        | FrameGlyph::Stretch { row_role: GlyphRowRole::Text, window_id, y, .. } => Some((*window_id, y.to_bits())),
        _ => None,
    };
    let (glyphs, mut out) = (frame.glyph_list(), FrameGlyphBuffer { rows: FrameRows::default(), ..frame.clone() });
    let mut at = 0;
    while at < glyphs.len() {
        let Some(this) = line(&glyphs[at]) else { out.rows.push(glyphs[at].clone()); at += 1; continue };
        let end = at + glyphs[at..].iter().take_while(|glyph| line(glyph) == Some(this)).count();
        out.rows.place(freeze(&glyphs[at..end], f32::from_bits(this.1), (frame.char_width, frame.char_height), kept));
        at = end;
    }
    out
}

/// A session's frames, each text row placed from rows kept across them,
/// read as the frame's own glyphs, drawn as the frame whole, and each row
/// tessellated only when what it draws changes: a frame that changes none
/// reads none of its placed rows' glyphs.
fn placed_rows_equal_whole(scale: f32) {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    h.renderer.set_scale_factor(scale);
    let (mut rows, mut kept, mut tessellated) = (RowCache::default(), Vec::new(), std::collections::HashMap::new());
    for (name, scene, visible) in sequence() {
        let frame = scene_frame(&scene, scale, false);
        let placed = placed(&frame, &mut kept);
        assert_eq!(placed.rows, frame.rows, "{name}: placed rows read as the frame's glyphs");
        assert!(placed.rows.rows().filter(|row| matches!(row, FrameRow::Placed(_))).count() >= 6, "{name}: its text rows are placed");
        let drawn = rows_equal_whole(&mut h, &mut rows, &placed, scale, visible, name);
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        if name == "cursor blinks off" {
            assert_eq!(drawn.walked, count(placed.rows.loose_glyphs().count()), "{name}: only the glyphs made one by one are read");
        }
        if drawn.tessellated == 0 {
            assert!(drawn.walked < count(placed.len()), "{name}: kept placed rows are read only under the cursor: {drawn:?}");
        }
        tessellated.insert(name, drawn.tessellated);
    }
    for name in ["cursor blinks off", "cursor blinks on", "a bar cursor", "nothing changed"] {
        assert_eq!(tessellated[name], 0, "{name} tessellates nothing");
    }
    assert_eq!(tessellated["a character is typed in the other window"], 1, "its row, not the other window's");
    assert!(tessellated["a theme change"] >= 6, "every row's paint changed");
}

#[test]
fn a_frame_of_placed_rows_equals_it_drawn_whole() {
    placed_rows_equal_whole(1.0);
}

#[test]
fn a_frame_of_placed_rows_equals_it_drawn_whole_at_a_fractional_scale() {
    placed_rows_equal_whole(1.5);
}

#[test]
fn a_filled_box_matches_whole_over_adjacent_ink() {
    let mut h = try_harness().expect("this comparison requires a GPU adapter");

    for (label, scale, frame_alpha, base_alpha, cursor_alpha) in [
        ("opaque", 1.0, 1.0, 1.0, 1.0),
        ("alpha-over-alpha", 1.0, 0.71, 1.0, 0.43),
        ("fractional-device-scale", 1.25, 0.71, 1.0, 0.43),
        ("nonopaque-base-color", 1.25, 0.71, 0.82, 0.43),
    ] {
        h.renderer.set_scale_factor(scale);
        let mut frame = filled_box_frame();
        frame.background_alpha = frame_alpha;
        frame.background.a = base_alpha;
        frame.active_cursor_mut().unwrap().color.a = cursor_alpha;
        frame.active_cursor_mut().unwrap().cursor_fg.a = 0.73;
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);

        // A glyph outside the cursor's slot, next to its box.
        frame_b.add_char('W', (9.0, 16.0, frame_b.slot_row(16.0)), (10.0, 18.0, 14.0), FaceId::new(0), BoxVerticalEdges::Both);

        // Its second layer has a different ink color and baseline. The
        // overlay and the face background must also stay in draw order.
        face(
            &mut frame_b,
            1,
            Color::new(0.80, 0.21, 0.31, 0.51),
            Color::new(0.12, 0.42, 0.72, 0.58),
        );
        frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
        let row = frame_b.slot_row(16.0);
        frame_b.add_char('f', (12.0, 16.0, row), (10.0, 18.0, 12.0), FaceId::new(1), BoxVerticalEdges::Both);
        frame_b.edit_last_glyph(|glyph| if let FrameGlyph::Char { composed, .. } = glyph {
            *composed = Some("ffi".into());
        });
        frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
        frame_b.add_stretch((20.0, 25.0, frame_b.slot_row(25.0)), (4.0, 5.0), Color::new(0.2, 0.7, 0.2, 0.53), FaceId::new(1), romacs_display_protocol::frame_glyphs::StretchLook::default());

        let mut rows = RowCache::default();
        let mut previous: Option<Vec<u8>> = None;
        for (step, visible) in [("first", true), ("warm", true), ("blinked", false), ("shown", true)] {
            let drawn = rows_equal_whole(&mut h, &mut rows, &frame, scale, visible, &format!("{label}, {step}"));
            if step != "first" {
                assert_eq!(drawn.tessellated, 0, "{label}, {step}: the rows are kept");
            }
            let whole = super::row_cache_test::whole(&mut h, &frame, scale, visible);
            if let Some(previous) = previous.as_ref().filter(|_| step != "warm") {
                assert_ne!(&whole, previous, "{label}, {step} must visibly change");
            }
            previous = Some(whole);
        }
    }
}

/// One layout slot. The cluster has two glyphs in the same slot, the second
/// extending beyond the first glyph's cell.
fn typing_slot(frame: &mut romacs_display_protocol::FrameGlyphBuilder<'_>, ch: char, slot: DisplaySlotId, x: f32, y: f32) -> f32 {
    let width = match ch {
        'W' => 12.0,
        'i' => 4.0,
        '@' => 8.0,
        _ => unreachable!("unexpected typing fixture character"),
    };
    let mut add = |ch, x, width| {
        frame.add_char(ch, (x, y, frame.slot_row(y)), (width, ROW, 9.0), FaceId::new(NORMAL), BoxVerticalEdges::Both);
        frame.edit_last_glyph(|glyph| if let FrameGlyph::Char { slot_id, .. } = glyph { *slot_id = slot; });
    };
    if ch == '@' {
        add('i', x, 4.0);
        add('l', x + 4.0, 4.0);
    } else {
        add(ch, x, width);
    }
    width
}

fn typing_frame(lines: [&str; 2], (row, col): (u32, u16)) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(96.0, 64.0);
    let window_id = DisplayWindowId::new(1);
    frame.background = Color::BLACK;
    frame.set_face_with_font(
        FaceId::new(NORMAL), Color::WHITE, Some(Color::BLACK), "DejaVu Sans",
        400, false, 12.0, 0, None, 0, None, 0, None,
    );
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(window_id, GlyphRowRole::Text, None);
    for (line, y, row) in [(lines[0], 0.0, 0), (lines[1], ROW, 1)] {
        let mut x = 2.0;
        for (ch, col) in line.chars().zip(0_u16..) {
            x += typing_slot(&mut frame_b, ch, DisplaySlotId { window_id, row, col }, x, y);
        }
    }
    frame.window_cursors.push(WindowCursor {
        window_id,
        x: 2.0 + f32::from(col) * CELL,
        y: if row == 0 { 0.0 } else { ROW },
        width: CELL,
        height: ROW,
        style: CursorStyle::FilledBox,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: Some(romacs_display_protocol::CharCell { x: 2.0 + f32::from(col) * CELL, width: CELL, byte: None }),
    });
    frame
}

#[test]
fn typing_through_rows_equals_whole_frames() {
    let mut h = try_harness().expect("typing pixel comparison requires an offscreen GPU adapter");
    // Each step's lines and cursor, and the rows it tessellates.
    let steps = [
        (["WiW", ""], (0, 3), 1),
        (["WiW", ""], (0, 3), 0),
        (["WiWi", ""], (0, 4), 1),
        // Inserting the cluster wraps it to the next row. The empty cursor
        // slot follows two glyphs tied at the preceding column.
        (["WiWi", "@"], (1, 1), 1),
        (["WiWi", "@"], (1, 0), 0),
        (["WiW@", ""], (0, 3), 1),
        (["WiW", ""], (0, 3), 0),
    ];
    let mut rows = RowCache::default();
    for (step, (lines, cursor, tessellated)) in steps.into_iter().enumerate() {
        let drawn = rows_equal_whole(&mut h, &mut rows, &typing_frame(lines, cursor), 1.0, true, &format!("typing step {step}, {lines:?}"));
        assert_eq!(drawn.tessellated, tessellated, "typing step {step}, {lines:?}");
    }
}
