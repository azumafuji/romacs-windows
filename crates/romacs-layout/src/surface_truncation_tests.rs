//! A surface glyph on a truncated row (`truncate-lines`) shows at its
//! place, clipped to the text area, never as the `$` glyph; text and
//! images truncate as GNU's do. Each layout here is also checked against
//! the whole-window layout (`Store::check`, on under test).

use romacs_display_protocol::{FrameGlyph, Rect};
use romacs_layout_input::{Face, FaceHandle, InlineImage, LineWrap, TextSlice, WindowSnapshot};

/// A 120 pixel wide window of 12 pixel columns, truncating: nine columns
/// before the `$` column. TEXT's spaces at the bytes IMAGES name show them.
fn window(text: &str, images: Vec<InlineImage>) -> WindowSnapshot {
    let face = Face { decor: romacs_layout_input::Decor::default(), foreground: [255; 3], background: [0; 3], family: "Liberation Mono".into(),
        pixel_size: 20.0, weight: 400, italic: false, width: 5 };
    WindowSnapshot { underline_rules: romacs_layout_input::UnderlineRules::default(), band_stretches: romacs_layout_input::BandStretches::default(), header_line_rule: None, id: 1, width: 120,
        height: 100, start_byte: 0, point_byte: 0, buffer_version: 1, mode_line: None, mode_line_face: FaceHandle(0), header_line: None,
        header_line_face: FaceHandle(0), vscroll_px: 0, hscroll: romacs_layout_input::Hscroll::default(), tab_width: 8, wrap: LineWrap::Truncate,
        cursor_off: false, cursor: romacs_layout_input::CursorKinds::default(), stretches: vec![], images, wrap_flips: vec![], line_numbers: None,
        chrome: romacs_layout_input::WindowChrome::default(), text: TextSlice { extends: vec![], raw: vec![], utf8: text.into(), face_runs: vec![] }, faces: vec![face] }
}

/// A WIDTH by 20 slot at BYTE: surface 9 when SURFACE, else image 7.
fn slot(byte: usize, width: i64, surface: bool) -> InlineImage {
    InlineImage { byte, image: if surface { 0 } else { 7 }, surface: if surface { 9 } else { 0 }, presentation: romacs_display_protocol::SurfacePresentation::default(),
        width, ascent: 20, descent: 0, body_x: 0, body_y: 0, source: (0, 0, width, 20), full: (width, 20), relief: 0, relief_background: None }
}

/// The surface glyphs SNAPSHOT shows, `(x, width, clip)`, and its characters.
fn shown(snapshot: &WindowSnapshot) -> (Vec<(f32, f32, Option<Rect>)>, String) {
    let frame = crate::test_fonts::engine().layout(snapshot, 1).unwrap();
    let surfaces = frame.glyphs().filter_map(|g| match g {
        FrameGlyph::Surface { x, width, clip_rect, .. } => Some((x, width, clip_rect)),
        _ => None,
    }).collect();
    let chars = frame.glyphs().filter_map(|g| match g { FrameGlyph::Char { char, .. } => Some(char), _ => None }).collect();
    (surfaces, chars)
}

/// The text area a surface is clipped to.
fn text_area(clip: Option<Rect>) -> (f32, f32) {
    let clip = clip.expect("a surface keeps the text area's clip");
    (clip.x, clip.x + clip.width)
}

#[test]
fn a_surface_as_wide_as_the_window_shows_whole() {
    let (surfaces, chars) = shown(&window(" ", vec![slot(0, 120, true)]));
    assert_eq!(surfaces.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(0.0, 120.0)]);
    assert_eq!(text_area(surfaces[0].2), (0.0, 120.0));
    assert!(!chars.contains('$'), "{chars:?}");
}

#[test]
fn a_surface_wider_than_the_window_is_clipped_not_truncated() {
    let (surfaces, chars) = shown(&window(" \nab", vec![slot(0, 200, true)]));
    assert_eq!(surfaces.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(0.0, 200.0)]);
    assert_eq!(text_area(surfaces[0].2), (0.0, 120.0));
    assert_eq!(chars, "ab");
}

#[test]
fn a_surface_beside_text_shows_and_the_text_past_it_is_cut() {
    let (surfaces, chars) = shown(&window("ab cd\nxy", vec![slot(2, 100, true)]));
    assert_eq!(surfaces.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(24.0, 100.0)]);
    assert_eq!(text_area(surfaces[0].2), (0.0, 120.0));
    assert_eq!(chars, "abxy", "the text past the edge shows no `$` of its own");
}

#[test]
fn an_image_past_the_edge_still_truncates_as_gnus() {
    let (surfaces, chars) = shown(&window("ab cd\nxy", vec![slot(2, 100, false)]));
    assert!(surfaces.is_empty());
    assert_eq!(chars, "ab$xy");
}
