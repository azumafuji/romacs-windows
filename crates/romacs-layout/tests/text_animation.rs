//! A text animation (`romacs_display_protocol::text_animation`) drawn over a
//! frame romacs-layout laid out: every cell of its block shows the animation's
//! character in its colour, wherever the window sits in the frame.
pub mod support;

use romacs_display_protocol::text_animation::{LogoColours, TextAnimation, TextAnimationKind, clear, paint};
use romacs_display_protocol::{Color, FrameGlyph, FrameGlyphBuffer, Px};
use romacs_layout_input::{Face, FaceRun, TextSlice, WindowSnapshot};

fn window(text: &str, face_runs: Vec<FaceRun>) -> WindowSnapshot {
    let face = |foreground| Face { foreground, ..support::face("Liberation Mono", 20.0) };
    let faces = vec![face([200; 3]), face([0x75, 0x6b, 0x59]), face([0xf4, 0xe7, 0xc3])];
    let text = TextSlice { face_runs, ..support::slice(text) };
    WindowSnapshot { id: 7, cursor_off: true, ..support::window(600, 400, text, faces) }
}

fn glyph<T>(frame: &FrameGlyphBuffer, row: u32, col: u16, f: impl Fn(&FrameGlyph) -> Option<T>) -> T {
    frame.glyph_list().iter().find(|g| matches!(g, FrameGlyph::Char { slot_id, .. } if slot_id.window_id.get() == 7 && slot_id.row == row && slot_id.col == col))
        .and_then(f).unwrap()
}

fn face(g: &FrameGlyph) -> Option<romacs_display_protocol::FaceId> {
    match g { FrameGlyph::Char { face_id, .. } => Some(*face_id), _ => None }
}

fn shown(frame: &FrameGlyphBuffer, row: u32) -> String {
    let mut cells: Vec<(u16, char)> = frame.glyph_list().iter().filter_map(|g| match g {
        FrameGlyph::Char { slot_id, char, .. } if slot_id.window_id.get() == 7 && slot_id.row == row => Some((slot_id.col, *char)),
        _ => None,
    }).collect();
    cells.sort_unstable();
    cells.into_iter().map(|(_, c)| c).collect()
}

fn logo(top: i32, cols: u32, rows: u32) -> TextAnimation {
    TextAnimation { window: 7, top, cols, rows, anchor: None, rise: None, row_byte: None, fps: 25, moving: true, still: false,
                    kind: TextAnimationKind::Logo { cell_aspect: 0.5, epoch: 0, colours: LogoColours::default() } }
}

/// CELLS from a string: each character red, a space empty.
fn cells(text: &str) -> Vec<(char, Option<u32>)> {
    text.chars().map(|c| (c, (c != ' ').then_some(0xff_5f_59))).collect()
}

fn foreground(frame: &FrameGlyphBuffer, row: u32, col: u16) -> Color {
    let id = glyph(frame, row, col, face);
    frame.faces[&id].foreground
}

#[test]
fn the_block_shows_the_animation_cells_in_their_colours() {
    // Row 1 is shorter than the block; the text below stays.
    let mut frame = romacs_layout::layout(&window("abcd\n x\nbelow", vec![]), 1).unwrap();
    let plain = glyph(&frame, 0, 0, face);
    paint(&mut frame, &logo(0, 4, 2), &cells("\u{2847}\u{28ff} ab  c"));
    assert_eq!(shown(&frame, 0), "\u{2847}\u{28ff} a");
    assert_eq!(shown(&frame, 1), "b  c");
    assert_eq!(shown(&frame, 2), "below");
    assert_eq!(foreground(&frame, 0, 0), Color::from_pixel(0xff_5f_59));
    assert_eq!(glyph(&frame, 0, 2, face), plain, "an empty cell keeps the evaluator's face");
    // A cell row 1 had no glyph for is placed on the grid like its row's.
    let x = |row, col| glyph(&frame, row, col, |g| match g { FrameGlyph::Char { x, .. } => Some(*x), _ => None });
    assert_eq!(Px(x(1, 3)), Px(x(0, 3)));
}

#[test]
fn a_scene_takes_its_blocks_cells_out_and_leaves_the_rest() {
    // The block's cells draw nothing past the frame's background: a scene
    // over the block covers them, and they go rather than being blanked.
    let mut frame = romacs_layout::layout(&window("abcd\n x\nbelow", vec![]), 1).unwrap();
    let before = frame.len();
    clear(&mut frame, &logo(0, 4, 2));
    assert_eq!(shown(&frame, 0), "");
    assert_eq!(shown(&frame, 1), "");
    assert_eq!(shown(&frame, 2), "below");
    assert!(frame.len() < before);
    // A cell that paints something of its own (a background, a box) stays,
    // blanked: the scene may not cover it.
    for decorate in [|f: &mut romacs_display_protocol::Face| f.background = Color::rgb(0.5, 0.0, 0.0),
                     |f: &mut romacs_display_protocol::Face| f.attributes |= romacs_display_protocol::FaceAttributes::BOX] {
        let mut frame = romacs_layout::layout(&window("abcd\n x\nbelow", vec![]), 1).unwrap();
        let id = glyph(&frame, 0, 1, face);
        decorate(frame.faces.get_mut(&id).unwrap());
        clear(&mut frame, &logo(0, 4, 2));
        assert_eq!(shown(&frame, 0), "    ", "the block's first row, its own faces kept and blanked");
        assert_eq!(shown(&frame, 2), "below");
    }
}

#[test]
fn a_block_scrolled_above_the_window_shows_its_lower_rows() {
    let mut frame = romacs_layout::layout(&window("xxxx\nyyyy", vec![]), 1).unwrap();
    paint(&mut frame, &logo(-1, 4, 2), &cells("1234@@@@"));
    assert_eq!(shown(&frame, 0), "@@@@");
    assert_eq!(shown(&frame, 1), "yyyy");
}

#[test]
fn a_window_below_and_right_of_the_frame_corner_shows_its_block() {
    // A window placed down and to the right: its slots count from the
    // frame's corner, the block from the window's.
    let mut snapshot = window("xxxx\nyyyy\nzzzz", vec![]);
    snapshot.id = 9;
    let frame_snapshot = support::frame(1200, 900, vec![support::placed(300, 400, snapshot)]);
    let (mut frame, _) = romacs_layout::LayoutEngine::new().unwrap().layout_frame(&std::rc::Rc::new(frame_snapshot), 1, None).unwrap();
    let mut animation = logo(0, 4, 2);
    animation.window = 9;
    paint(&mut frame, &animation, &cells("@@@@::::"));
    let rows: Vec<String> = {
        let mut cells: Vec<(u32, u16, char)> = frame.glyph_list().iter().filter_map(|g| match g {
            FrameGlyph::Char { slot_id, char, .. } if slot_id.window_id.get() == 9 => Some((slot_id.row, slot_id.col, *char)),
            _ => None,
        }).collect();
        cells.sort_unstable();
        let first = cells[0].0;
        (0..3).map(|r| cells.iter().filter(|c| c.0 == first + r).map(|c| c.2).collect()).collect()
    };
    assert_eq!(rows, ["@@@@", "::::", "zzzz"]);
}

#[test]
fn a_character_keeps_the_font_layout_resolved_for_it() {
    // Layout resolved U+2847 through a fallback font under the evaluator's
    // face; drawn in a new colour, the character keeps that font and glyph.
    let mut frame = romacs_layout::layout(&window("ab", vec![]), 1).unwrap();
    let base = glyph(&frame, 0, 0, face);
    let fallback = romacs_display_protocol::font::ResolvedCharGlyph {
        resolved_font_id: romacs_display_protocol::font::ResolvedFontId(77),
        glyph_id: romacs_display_protocol::font::ResolvedGlyphId::new(1234),
        advance_px: 10.0,
    };
    frame.char_fonts.entry(base).or_default().insert('\u{2847}', fallback);
    paint(&mut frame, &logo(0, 2, 1), &cells("\u{2847} "));
    let coloured = glyph(&frame, 0, 0, face);
    assert_ne!(coloured, base);
    assert_eq!(frame.char_fonts[&coloured][&'\u{2847}'], fallback);
}
