//! The cursor as drawn on its first frame after a move: its look's light
//! where it stands.
use super::*;
use romacs_display_protocol::{CursorLookConfig, CursorLookStyle};

/// A bar cursor of window ID at X, 20: the selected window's when ACTIVE.
fn bar(id: i64, x: f32, active: bool) -> WindowCursor {
    let window_id = DisplayWindowId::new(id);
    WindowCursor {
        window_id,
        x,
        y: 20.0,
        width: 8.0,
        height: 16.0,
        style: CursorStyle::Bar(2.0),
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active,
        char_cell: None,
    }
}

fn draw(h: &mut Harness, frame: &FrameGlyphBuffer, label: &str) -> Vec<u8> {
    let (texture, view) = make_tex(&h.renderer, label);
    h.renderer.render_frame_glyphs(&view, frame, &mut h.atlas, mapping_for(frame, W, H), true);
    read_tex(&h.renderer, &texture)
}

/// After a window switch (C-x o), with a bar and the `soft` look, the first
/// frame lights the selected window's cursor where it is and nothing else:
/// the window it left shows a ghost without light, and nothing lies between.
#[test]
fn after_a_window_switch_the_glow_sits_on_the_selected_cursor_only() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let mut frame = FrameGlyphBuffer::with_size(W as f32, H as f32);
    frame.window_cursors.push(bar(1, 10.0, false));
    frame.window_cursors.push(bar(2, 70.0, true));
    h.renderer.cursor_focused = true;
    let drawn = draw(&mut h, &frame, "window-switch");
    let background = pxb(&drawn, 50, 4);
    assert_ne!(pxb(&drawn, 75, 28), background, "the selected bar is lit round it");
    assert_eq!(pxb(&drawn, 15, 28), background, "the window it left has no light");
    for x in 20..62 {
        assert_eq!(pxb(&drawn, x, 28), background, "nothing between the two windows at x {x}");
    }
}

/// The mail search buffer's shape, scaled to the target: a header line
/// taller than a row (0..14), text rows 12 tall from y 16, and on row 0 a
/// column-0 glyph of short ascent settled 2 px down, so the cursor on it
/// starts at y 18, 1.5 rows of 12 down. Row 1 (28..40) holds `b` in column
/// 0. Glyph slots are layout's: each row's from its top.
pub(super) fn tall_header_frame(style: CursorStyle, cursor_fg: Option<Color>) -> FrameGlyphBuffer {
    let window = DisplayWindowId::new(1);
    let mut frame = FrameGlyphBuffer::with_size(W as f32, H as f32);
    (frame.char_width, frame.char_height) = (7.0, 12.0);
    frame.background = Color::rgb(0.10, 0.12, 0.16);
    frame.set_face_with_font(FaceId::default(), Color::rgb(0.9, 0.9, 0.9), None, "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(window, GlyphRowRole::HeaderLine, None);
    frame_b.add_char('H', (0.0, 0.0, frame_b.slot_row(0.0)), (7.0, 14.0, 11.0), FaceId::default(), romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.set_draw_context(window, GlyphRowRole::Text, None);
    let (top, next) = (frame_b.slot_row(16.0), frame_b.slot_row(28.0));
    let face = FaceId::default();
    frame_b.add_char('M', (0.0, 18.0, top), (7.0, 10.0, 7.0), face, BoxVerticalEdges::Both);
    frame_b.add_char('a', (7.0, 16.0, top), (7.0, 12.0, 9.0), face, BoxVerticalEdges::Both);
    frame_b.add_char('b', (0.0, 28.0, next), (7.0, 12.0, 9.0), face, BoxVerticalEdges::Both);
    if let Some(cursor_fg) = cursor_fg {
        frame.window_cursors.push(WindowCursor {
            window_id: window,
            x: 0.0,
            y: 18.0,
            width: 7.0,
            height: 10.0,
            style,
            color: Color::rgb(1.0, 0.5, 0.0),
            cursor_fg,
            active: true,
            char_cell: Some(romacs_display_protocol::CharCell { x: 0.0, width: 7.0, byte: None }),
        });
    }
    frame
}

/// A row scrolled so its first character, `M` 10 wide, starts at 5, left
/// of a text area clipped from 8 (a left fringe), and the next `M` at 15;
/// a box clamped to the text area's edge, 8..18, shows on the first in
/// the given foreground.
pub(super) fn scrolled_frame(cursor_fg: Color) -> FrameGlyphBuffer {
    let window = DisplayWindowId::new(1);
    let mut frame = FrameGlyphBuffer::with_size(W as f32, H as f32);
    (frame.char_width, frame.char_height) = (10.0, 12.0);
    frame.background = Color::rgb(0.10, 0.12, 0.16);
    frame.set_face_with_font(FaceId::default(), Color::rgb(0.9, 0.9, 0.9), None, "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(window, GlyphRowRole::Text, Some(romacs_display_protocol::Rect::new(8.0, 0.0, W as f32 - 8.0, H as f32)));
    frame_b.add_char('M', (5.0, 16.0, frame_b.slot_row(16.0)), (10.0, 12.0, 9.0), FaceId::default(), romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.add_char('M', (15.0, 16.0, frame_b.slot_row(16.0)), (10.0, 12.0, 9.0), FaceId::default(), romacs_display_protocol::BoxVerticalEdges::Both);
    frame.window_cursors.push(WindowCursor {
        window_id: window,
        x: 8.0,
        y: 16.0,
        width: 10.0,
        height: 12.0,
        style: CursorStyle::FilledBox,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg,
        active: true,
        char_cell: Some(romacs_display_protocol::CharCell { x: 5.0, width: 10.0, byte: None }),
    });
    frame
}

/// Whether A and B differ anywhere in columns LEFT..RIGHT of rows 16..28.
fn differs_in_columns(a: &[u8], b: &[u8], (left, right): (u32, u32)) -> bool {
    (16..28).any(|y| (left..right).any(|x| pxb(a, x, y) != pxb(b, x, y)))
}

/// A box clamped off the character it shows on draws that character in
/// its foreground, and the next character, which starts under the box,
/// in its own.
#[test]
fn a_box_clamped_off_its_character_inverts_that_one_not_the_next() {
    let Some(mut h) = try_harness() else {
        return;
    };
    h.renderer.cursor_look = CursorLookConfig { style: CursorLookStyle::Plain, ..Default::default() };
    let black = draw(&mut h, &scrolled_frame(Color::BLACK), "scrolled-black");
    let white = draw(&mut h, &scrolled_frame(Color::WHITE), "scrolled-white");
    assert!(differs_in_columns(&black, &white, (8, 15)), "the first character takes the cursor's foreground");
    assert!(!differs_in_columns(&black, &white, (15, 18)), "the next keeps its own under the box");
}

/// Whether DRAWN and BARE, the frame without its cursor, differ anywhere in
/// the first 8 columns of rows TOP..BOTTOM.
fn differs_in_rows(drawn: &[u8], bare: &[u8], (top, bottom): (u32, u32)) -> bool {
    (top..bottom).any(|y| (0..8).any(|x| pxb(drawn, x, y) != pxb(bare, x, y)))
}

/// A cursor whose settled top lies 1.5 grid rows down, under a header line
/// taller than a row, draws on its own row: the grid row its y rounds to is
/// the next one's, whose glyph it never lands on nor inverts.
#[test]
fn a_cursor_under_a_tall_header_line_stays_on_its_row() {
    let Some(mut h) = try_harness() else {
        return;
    };
    h.renderer.cursor_look = CursorLookConfig { style: CursorLookStyle::Plain, ..Default::default() };
    let bare = draw(&mut h, &tall_header_frame(CursorStyle::FilledBox, None), "bare");
    for style in [CursorStyle::FilledBox, CursorStyle::Bar(2.0)] {
        let drawn = draw(&mut h, &tall_header_frame(style, Some(Color::BLACK)), "tall-header");
        assert!(differs_in_rows(&drawn, &bare, (18, 28)), "{style:?} draws on row 0");
        assert!(!differs_in_rows(&drawn, &bare, (0, 14)), "{style:?} leaves the header line");
        assert!(!differs_in_rows(&drawn, &bare, (28, 40)), "{style:?} leaves row 1");
    }
    // The box inverts the glyph it sits on, not the next row's.
    let black = draw(&mut h, &tall_header_frame(CursorStyle::FilledBox, Some(Color::BLACK)), "fg-black");
    let white = draw(&mut h, &tall_header_frame(CursorStyle::FilledBox, Some(Color::WHITE)), "fg-white");
    assert!(differs_in_rows(&black, &white, (18, 28)), "row 0's glyph takes the cursor's foreground");
    assert!(!differs_in_rows(&black, &white, (28, 40)), "row 1's glyph keeps its own");
}

/// FRAMES in turn, each its cursor moved from the last, the glyphs the
/// same: through rows each as the whole pass draws it, and no row
/// tessellated after the first frame, the cursor painted as rows are placed.
fn cursor_moves_through_rows(frames: &[&FrameGlyphBuffer]) {
    let Some(mut h) = try_harness() else {
        return;
    };
    h.renderer.cursor_look = CursorLookConfig { style: CursorLookStyle::Plain, ..Default::default() };
    let mut rows = romacs_renderer_wgpu::RowCache::default();
    for (at, frame) in frames.iter().enumerate() {
        let drawn = super::row_cache_test::rows_equal_whole(&mut h, &mut rows, frame, 1.0, true, &format!("frame {at}"));
        if at > 0 {
            assert_eq!(drawn.tessellated, 0, "frame {at}: a cursor move tessellates no row");
        }
    }
}

/// A box cursor moving off the short-ascent glyph under a tall header line
/// and back: the glyph it left in its own colours and the one it reached in
/// the cursor's.
#[test]
fn a_cursor_moving_under_a_tall_header_line_is_drawn_through_rows_as_whole() {
    let on_icon = tall_header_frame(CursorStyle::FilledBox, Some(Color::BLACK));
    let mut on_a = on_icon.clone();
    let cursor = &mut on_a.window_cursors[0];
    (cursor.x, cursor.y, cursor.width, cursor.height) = (7.0, 16.0, 7.0, 12.0);
    cursor.char_cell = Some(romacs_display_protocol::CharCell { x: 7.0, width: 7.0, byte: None });
    cursor_moves_through_rows(&[&on_icon, &on_icon, &on_a, &on_icon]);
}

/// A box narrower and shorter than the character it covers (a box run's
/// side, a glyph taller than point's row): the whole pass draws all of the
/// character in the cursor's colours, and so must the rows.
#[test]
fn a_box_smaller_than_its_character_is_drawn_through_rows_as_whole() {
    let mut frame = filled_box_frame();
    let cursor = &mut frame.window_cursors[0];
    (cursor.x, cursor.width, cursor.height) = (19.0, 2.0, 4.0);
    let mut moved = frame.clone();
    moved.window_cursors[0].x = 60.0;
    moved.window_cursors[0].char_cell = None;
    cursor_moves_through_rows(&[&frame, &frame, &moved, &frame]);
}

/// A box clamped to the text area's edge off the character it shows on,
/// partly scrolled out on the left, and moved there from the character
/// after it.
#[test]
fn a_cursor_clamped_off_its_character_is_drawn_through_rows_as_whole() {
    let on_b = scrolled_frame(Color::BLACK);
    let mut on_c = on_b.clone();
    let cursor = &mut on_c.window_cursors[0];
    (cursor.x, cursor.char_cell) = (15.0, Some(romacs_display_protocol::CharCell { x: 15.0, width: 10.0, byte: None }));
    cursor_moves_through_rows(&[&on_c, &on_c, &on_b, &on_c]);
}
