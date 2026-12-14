use super::*;
use crate::face::{BoxVerticalEdges, FaceAttributes, UnderlineStyle};
use crate::types::{DisplayFrameId, DisplayWindowId, ImageId, Px};

// -----------------------------------------------------------------------
// Helper: assert a Color matches expected RGBA (with tolerance for floats)
// -----------------------------------------------------------------------
fn assert_color_eq(actual: &Color, expected: &Color) {
    assert!(
        (actual.r - expected.r).abs() < 1e-5
            && (actual.g - expected.g).abs() < 1e-5
            && (actual.b - expected.b).abs() < 1e-5
            && (actual.a - expected.a).abs() < 1e-5,
        "Colors differ: actual {actual:?} vs expected {expected:?}",
    );
}

// =======================================================================
// new() - initial state
// =======================================================================

#[test]
fn new_creates_empty_buffer() {
    let buf = FrameGlyphBuffer::new();
    assert!(buf.is_empty());
    assert!(buf.faces.is_empty());
    assert!(buf.active_cursor().is_none());
}

#[test]
fn new_has_correct_defaults() {
    let buf = FrameGlyphBuffer::new();
    assert_eq!(buf.width, 0.0);
    assert_eq!(buf.height, 0.0);
    assert_eq!(buf.char_width, 8.0);
    assert_eq!(buf.char_height, 16.0);
    assert_eq!(buf.font_pixel_size, 14.0);
    assert_color_eq(&buf.background, &Color::BLACK);
    assert_eq!(buf.frame_placement.frame().get(), 0);
    assert_eq!(buf.frame_placement.parent(), None);
    assert_eq!(buf.background_alpha, 1.0);
}

#[test]
fn new_is_empty_and_len_zero() {
    let buf = FrameGlyphBuffer::new();
    assert!(buf.is_empty());
    assert_eq!(buf.len(), 0);
}

// =======================================================================
// with_size()
// =======================================================================

#[test]
fn with_size_sets_dimensions() {
    let buf = FrameGlyphBuffer::with_size(1920.0, 1080.0);
    assert_eq!(buf.width, 1920.0);
    assert_eq!(buf.height, 1080.0);
    // Everything else should match new()
    assert!(buf.is_empty());
    assert_eq!(buf.char_width, 8.0);
}

#[test]
fn set_face_with_font_registers_baseline_render_face() {
    let mut buf = FrameGlyphBuffer::new();
    let fg = Color::rgb(0.8, 0.7, 0.6);
    let bg = Color::rgb(0.1, 0.2, 0.3);
    let ul = Color::rgb(0.9, 0.1, 0.2);

    buf.set_face_with_font(
        FaceId::new(42),
        fg,
        Some(bg),
        "DejaVu Sans",
        700,
        true,
        18.0,
        3,
        Some(ul),
        1,
        None,
        0,
        None,
    );

    let face = buf
        .faces
        .get(&FaceId::new(42))
        .expect("face entry should exist");
    assert_eq!(face.id, FaceId::new(42));
    assert_eq!(face.font_family, "DejaVu Sans");
    assert_eq!(face.font_size, 18.0);
    assert_eq!(face.font_weight, 700);
    assert!(face.attributes.contains(FaceAttributes::BOLD));
    assert!(face.attributes.contains(FaceAttributes::ITALIC));
    assert!(face.attributes.contains(FaceAttributes::UNDERLINE));
    assert!(face.attributes.contains(FaceAttributes::STRIKE_THROUGH));
    assert_eq!(face.underline_style, UnderlineStyle::Wave);
    assert_eq!(face.underline_color, Some(ul));
    assert_color_eq(&face.foreground, &fg);
    assert_color_eq(&face.background, &bg);
}

#[test]
fn add_char_appends_char_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_char('H', (10.0, 20.0, buf_b.slot_row(20.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);

    assert_eq!(buf.len(), 1);
    match &buf.glyph_list()[0] {
        FrameGlyph::Char {
            char: ch,
            x,
            y,
            width,
            height,
            ascent,
            composed,
            ..
        } => {
            assert_eq!(*ch, 'H');
            assert_eq!(*x, 10.0);
            assert_eq!(*y, 20.0);
            assert_eq!(*width, 8.0);
            assert_eq!(*height, 16.0);
            assert_eq!(*ascent, 12.0);
            assert!(!buf.glyph_list()[0].row_role().unwrap().is_chrome());
            assert!(composed.is_none());
        }
        other => panic!("Expected Char glyph, got {other:?}"),
    }
}

#[test]
fn cell_rect_returns_glyph_cell_and_none_for_non_cells() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('A', (30.0, 40.0, buf_b.slot_row(40.0)), (18.0, 33.0, 26.0), FaceId::new(0), BoxVerticalEdges::Both);
    assert_eq!(buf_b.glyph_list()[0].cell_rect(), Some((30.0, 40.0, 18.0, 33.0)));

    // A border occupies no cursor cell.
    buf_b.add_border(0.0, 0.0, 100.0, 100.0, Color::BLACK);
    let border = buf.rows.last().expect("border glyph");
    assert_eq!(border.cell_rect(), None);
}

#[test]
fn frame_reports_the_distinct_image_assets_its_presentation_keeps_alive() {
    let mut frame = FrameGlyphBuffer::new();
    let mut frame_b = FrameGlyphBuilder::new(&mut frame);
    frame_b.add_image((ImageId::new(9), crate::image::ImageSourceRect::FULL), (0.0, 0.0, frame_b.slot_row(0.0)), (16.0, 16.0), crate::types::Rect::new(0.0, 0.0, 16.0, 16.0), FaceId::new(0));
    frame_b.add_image((ImageId::new(7), crate::image::ImageSourceRect::FULL), (16.0, 0.0, frame_b.slot_row(0.0)), (16.0, 16.0), crate::types::Rect::new(16.0, 0.0, 16.0, 16.0), FaceId::new(0));
    frame_b.add_image((ImageId::new(9), crate::image::ImageSourceRect::FULL), (32.0, 0.0, frame_b.slot_row(0.0)), (16.0, 16.0), crate::types::Rect::new(32.0, 0.0, 16.0, 16.0), FaceId::new(0));

    let retained = frame
        .referenced_images()
        .collect::<crate::RetainedImageSet>();
    let mut images = retained.iter().collect::<Vec<_>>();
    images.sort_unstable();

    assert_eq!(images, [ImageId::new(7), ImageId::new(9)]);
}

#[test]
fn rows_flag_their_media_as_they_are_added_and_taken() {
    let mut frame = FrameGlyphBuffer::new();
    let mut frame_b = FrameGlyphBuilder::new(&mut frame);
    frame_b.add_char('A', (0.0, 0.0, 0), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    assert!(!frame_b.has_images() && !frame_b.has_surfaces());
    frame_b.rows.begin_bars();
    frame_b.add_surface((crate::types::SurfaceId::new(3), crate::surface_fit::SurfacePresentation::default()), (8.0, 0.0, 0), (16.0, 16.0), FaceId::new(0));
    assert!(frame_b.has_surfaces() && !frame_b.has_images());
    frame_b.rows.drop_bars();
    assert!(!frame_b.has_images() && !frame_b.has_surfaces());
    frame_b.add_image((ImageId::new(9), crate::image::ImageSourceRect::FULL), (0.0, 0.0, 0), (16.0, 16.0), crate::types::Rect::new(0.0, 0.0, 16.0, 16.0), FaceId::new(0));
    let copy = frame_b.rows.clone();
    frame_b.retain_glyphs(|glyph| glyph.image_id().is_none());
    assert!(!frame_b.has_images() && copy.flags().images);
    let mut rebuilt = crate::FrameRows::from(copy.glyphs().collect::<Vec<_>>());
    assert!(rebuilt.flags().images);
    rebuilt.remove(1);
    assert!(!rebuilt.flags().images && rebuilt.len() == 1);
    rebuilt.extend(copy.glyphs());
    assert!(rebuilt.flags().images);
}

#[test]
fn a_glyph_changed_in_place_keeps_its_rows_media_known() {
    let mut frame = FrameGlyphBuffer::new();
    let mut frame_b = FrameGlyphBuilder::new(&mut frame);
    for x in [0.0, 8.0, 16.0] {
        frame_b.add_char('A', (x, 0.0, 0), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    }
    frame_b.set_char_bytes(0, Some(0));
    frame_b.add_image((ImageId::new(4), crate::image::ImageSourceRect::FULL), (24.0, 0.0, 0), (16.0, 16.0), crate::types::Rect::new(24.0, 0.0, 16.0, 16.0), FaceId::new(0));
    frame_b.add_surface((crate::types::SurfaceId::new(3), crate::surface_fit::SurfacePresentation::default()), (40.0, 0.0, 0), (16.0, 16.0), FaceId::new(0));
    let (image, surface) = (frame.glyph_list()[3].clone(), frame.glyph_list()[4].clone());
    frame.retain_glyphs(|glyph| matches!(glyph, FrameGlyph::Char { .. }));
    assert!(!frame.has_images() && !frame.has_surfaces() && frame.referenced_images().next().is_none());
    frame.rows.update(0..1, |_, glyph| *glyph = image.clone());
    assert!(frame.has_images() && !frame.has_surfaces());
    assert_eq!(frame.referenced_images().collect::<Vec<_>>(), [ImageId::new(4)]);
    frame.rows.update(1..2, |_, glyph| *glyph = surface.clone());
    assert!(frame.has_surfaces());
    frame.rows.update(0..1, |_, glyph| *glyph = surface.clone());
    assert!(!frame.has_images() && frame.has_surfaces() && frame.len() == 3);
}

#[test]
fn add_char_resolves_its_face_from_the_table() {
    let mut buf = FrameGlyphBuffer::new();
    let fg = Color::rgb(1.0, 0.0, 0.0);
    let bg = Color::rgb(0.0, 0.0, 1.0);
    buf.set_face_with_font(
        FaceId::new(42),
        fg,
        Some(bg),
        "monospace",
        700,
        true,
        14.0,
        1,
        Some(Color::GREEN), // underline
        1,
        Some(Color::RED), // strike-through
        1,
        Some(Color::BLUE),
    );
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
    buf_b.add_char('X', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(42), BoxVerticalEdges::Both);

    match &buf.glyph_list()[0] {
        FrameGlyph::Char { face_id, .. } => {
            assert_eq!(*face_id, FaceId::new(42));
            // The face-derived attributes are resolved from the face table.
            let rf = buf.resolved_face(*face_id);
            assert_color_eq(&rf.fg, &fg);
            assert_eq!(rf.bg, bg);
            assert_eq!(rf.font_weight, 700);
            assert!(rf.italic);
            assert_eq!(rf.underline, UnderlineStyle::Line);
            assert_eq!(rf.underline_color, Some(Color::GREEN));
            assert!(rf.strike_through);
            assert_eq!(rf.strike_through_color, Some(Color::RED));
            assert!(rf.overline);
            assert_eq!(rf.overline_color, Some(Color::BLUE));
            assert!(buf.glyph_list()[0].row_role().unwrap().is_chrome());
        }
        other => panic!("Expected Char glyph, got {other:?}"),
    }
}

#[test]
fn add_char_multiple_appends_in_order() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_char('A', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('B', (8.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('C', (16.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);

    assert_eq!(buf.len(), 3);
    let chars: Vec<char> = buf
        .glyph_list()
        .iter()
        .map(|g| match g {
            FrameGlyph::Char { char: ch, .. } => *ch,
            _ => panic!("Expected Char"),
        })
        .collect();
    assert_eq!(chars, vec!['A', 'B', 'C']);
}

#[test]
fn add_char_takes_its_draw_contexts_row_role() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
    buf_b.add_char('M', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    assert!(buf_b.glyph_list()[0].row_role().unwrap().is_chrome());

    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('N', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    assert!(!buf.glyph_list()[1].row_role().unwrap().is_chrome());
}

// =======================================================================
// add_composed_char()
// =======================================================================

#[test]
fn add_composed_char_stores_text_and_base() {
    let mut buf = FrameGlyphBuffer::new();
    // Emoji ZWJ sequence: family emoji
    let composed_text = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_composed_char(
        (composed_text, '\u{1F468}'),
        (0.0, 0.0, 0),
        (24.0, 16.0, 12.0),
        FaceId::new(0),
        BoxVerticalEdges::Both,
    );

    assert_eq!(buf.len(), 1);
    match &buf.glyph_list()[0] {
        FrameGlyph::Char {
            char: ch,
            composed,
            width,
            ..
        } => {
            assert_eq!(*ch, '\u{1F468}');
            assert!(composed.is_some());
            assert_eq!(&**composed.as_ref().unwrap(), composed_text);
            assert_eq!(*width, 24.0);
        }
        other => panic!("Expected Char glyph, got {other:?}"),
    }
}

#[test]
fn add_composed_char_uses_its_face_and_edges() {
    let mut buf = FrameGlyphBuffer::new();
    let fg = Color::rgb(0.5, 0.5, 0.5);
    buf.set_face_with_font(
        FaceId::new(10),
        fg,
        None,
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
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_composed_char(("e\u{0301}", 'e'), (0.0, 0.0, 0), (8.0, 16.0, 12.0), FaceId::new(10), BoxVerticalEdges::Left);

    match &buf.glyph_list()[0] {
        FrameGlyph::Char { face_id, box_vertical_edges, .. } => {
            assert_eq!(*face_id, FaceId::new(10));
            assert_eq!(*box_vertical_edges, BoxVerticalEdges::Left);
            // Colors resolve from the face; a `None` background synthesizes a
            // transparent face background.
            let rf = buf.resolved_face(*face_id);
            assert_color_eq(&rf.fg, &fg);
            assert_eq!(rf.bg, Color::TRANSPARENT);
        }
        other => panic!("Expected Char glyph, got {other:?}"),
    }
}

// =======================================================================
// add_cursor()
// =======================================================================

#[test]
fn add_cursor_appends_window_cursor_visual() {
    let mut buf = FrameGlyphBuffer::new();
    let cursor_color = Color::rgb(0.0, 1.0, 0.0);
    buf.add_cursor(
        DisplayWindowId::new(42),
        100.0,
        200.0,
        2.0,
        16.0,
        CursorStyle::Bar(2.0),
        cursor_color,
    );

    assert!(buf.is_empty());
    assert_eq!(buf.window_cursors.len(), 1);
    let cursor = &buf.window_cursors[0];
    assert_eq!(cursor.window_id.get(), 42);
    assert_eq!(cursor.x, 100.0);
    assert_eq!(cursor.y, 200.0);
    assert_eq!(cursor.width, 2.0);
    assert_eq!(cursor.height, 16.0);
    assert_eq!(cursor.style, CursorStyle::Bar(2.0));
    assert_color_eq(&cursor.color, &cursor_color);
}

#[test]
fn add_cursor_all_styles() {
    let mut buf = FrameGlyphBuffer::new();
    let c = Color::WHITE;
    buf.add_cursor(
        DisplayWindowId::new(1),
        0.0,
        0.0,
        8.0,
        16.0,
        CursorStyle::FilledBox,
        c,
    );
    buf.add_cursor(
        DisplayWindowId::new(1),
        0.0,
        0.0,
        8.0,
        16.0,
        CursorStyle::Bar(2.0),
        c,
    );
    buf.add_cursor(
        DisplayWindowId::new(1),
        0.0,
        0.0,
        8.0,
        16.0,
        CursorStyle::Hbar(2.0),
        c,
    );
    buf.add_cursor(
        DisplayWindowId::new(1),
        0.0,
        0.0,
        8.0,
        16.0,
        CursorStyle::Hollow,
        c,
    );

    assert!(buf.is_empty());
    assert_eq!(buf.window_cursors.len(), 4);
    let expected = [
        CursorStyle::FilledBox,
        CursorStyle::Bar(2.0),
        CursorStyle::Hbar(2.0),
        CursorStyle::Hollow,
    ];
    for (i, expected_style) in expected.iter().enumerate() {
        assert_eq!(
            buf.window_cursors[i].style, *expected_style,
            "Cursor {i} has wrong style"
        );
    }
}

#[test]
fn cursor_visual_is_not_counted_as_overlay_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    buf.add_cursor(
        DisplayWindowId::new(1),
        0.0,
        0.0,
        8.0,
        16.0,
        CursorStyle::FilledBox,
        Color::WHITE,
    );
    assert!(buf.is_empty());
    assert_eq!(buf.window_cursors.len(), 1);
}

// =======================================================================
// add_stretch()
// =======================================================================

#[test]
fn add_stretch_appends_stretch_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    let bg = Color::rgb(0.2, 0.2, 0.2);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_stretch((0.0, 100.0, buf_b.slot_row(100.0)), (800.0, 16.0), bg, FaceId::new(5), StretchLook::default());

    assert_eq!(buf.len(), 1);
    match &buf.glyph_list()[0] {
        FrameGlyph::Stretch {
            x,
            y,
            width,
            height,
            bg: stretch_bg,
            face_id,
            ..
        } => {
            assert_eq!(*x, 0.0);
            assert_eq!(*y, 100.0);
            assert_eq!(*width, 800.0);
            assert_eq!(*height, 16.0);
            assert_color_eq(stretch_bg, &bg);
            assert_eq!(*face_id, FaceId::new(5));
            assert!(!buf.glyph_list()[0].row_role().unwrap().is_chrome());
        }
        other => panic!("Expected Stretch glyph, got {other:?}"),
    }
}

#[test]
fn add_stretch_takes_its_draw_contexts_row_role() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
    buf_b.add_stretch((0.0, 0.0, buf_b.slot_row(0.0)), (800.0, 20.0), Color::BLUE, FaceId::new(0), StretchLook::default());
    assert!(buf.glyph_list()[0].row_role().unwrap().is_chrome());
}

// =======================================================================
// set_face_with_font()
// =======================================================================

#[test]
fn each_char_resolves_the_face_it_names() {
    let mut buf = FrameGlyphBuffer::new();

    // A character in face 0, the default
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_char('A', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);

    // Another in face 5, set up now
    let red = Color::rgb(1.0, 0.0, 0.0);
    buf_b.set_face_with_font(
        FaceId::new(5),
        red,
        None,
        "monospace",
        700,
        true,
        14.0,
        0,
        None,
        0,
        None,
        0,
        None,
    );
    buf_b.add_char('B', (8.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(5), BoxVerticalEdges::Both);

    // The first resolves face 0
    match &buf.glyph_list()[0] {
        FrameGlyph::Char { face_id, .. } => {
            assert_eq!(*face_id, FaceId::new(0));
            let rf = buf.resolved_face(*face_id);
            assert_eq!(rf.font_weight, 400);
            assert!(!rf.italic);
        }
        _ => panic!("Expected Char"),
    }

    // The second resolves face 5
    match &buf.glyph_list()[1] {
        FrameGlyph::Char { face_id, .. } => {
            assert_eq!(*face_id, FaceId::new(5));
            let rf = buf.resolved_face(*face_id);
            assert_eq!(rf.font_weight, 700);
            assert!(rf.italic);
            assert_color_eq(&rf.fg, &red);
        }
        _ => panic!("Expected Char"),
    }
}

#[test]
fn set_face_with_font_stores_font_family() {
    let mut buf = FrameGlyphBuffer::new();
    let fg = Color::WHITE;
    buf.set_face_with_font(
        FaceId::new(7),
        fg,
        None,
        "Fira Code",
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

    // set_face_with_font keeps the face table coherent.
    assert_eq!(buf.faces.get(&FaceId::new(7)).unwrap().font_family, "Fira Code");
}

#[test]
fn set_face_with_font_updates_font_size() {
    let mut buf = FrameGlyphBuffer::new();
    buf.set_face_with_font(
        FaceId::new(1),
        Color::WHITE,
        None,
        "monospace",
        400,
        false,
        24.0,
        0,
        None,
        0,
        None,
        0,
        None,
    );
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_char('A', (0.0, 0.0, buf_b.slot_row(0.0)), (12.0, 24.0, 18.0), FaceId::new(1), BoxVerticalEdges::Both);

    match &buf.glyph_list()[0] {
        FrameGlyph::Char { face_id, .. } => {
            assert_eq!(buf.resolved_face(*face_id).font_size, 24.0);
        }
        _ => panic!("Expected Char"),
    }
}

#[test]
fn set_face_with_font_decoration_attributes() {
    let mut buf = FrameGlyphBuffer::new();
    let ul_color = Color::rgb(1.0, 1.0, 0.0);
    let st_color = Color::rgb(1.0, 0.0, 1.0);
    let ol_color = Color::rgb(0.0, 1.0, 1.0);
    buf.set_face_with_font(
        FaceId::new(3),
        Color::WHITE,
        None,
        "monospace",
        400,
        false,
        14.0,
        3,
        Some(ul_color), // wave underline
        1,
        Some(st_color), // strike-through
        1,
        Some(ol_color),
    );
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_char('D', (0.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(3), BoxVerticalEdges::Both);

    match &buf.glyph_list()[0] {
        FrameGlyph::Char { face_id, .. } => {
            let rf = buf.resolved_face(*face_id);
            assert_eq!(rf.underline, UnderlineStyle::Wave);
            assert_eq!(rf.underline_color, Some(ul_color));
            assert!(rf.strike_through);
            assert_eq!(rf.strike_through_color, Some(st_color));
            assert!(rf.overline);
            assert_eq!(rf.overline_color, Some(ol_color));
        }
        _ => panic!("Expected Char"),
    }
}

// =======================================================================
// WindowCursor::covers()
// =======================================================================

/// A box cursor of window 1 at RECT.
fn box_cursor((x, y, width, height): (f32, f32, f32, f32)) -> WindowCursor {
    WindowCursor {
        window_id: DisplayWindowId::new(1),
        x,
        y,
        width,
        height,
        style: CursorStyle::FilledBox,
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: Some(CharCell { x, width, byte: None }),
    }
}

#[test]
fn covers_the_short_ascent_icon_under_a_tall_header_line() {
    // The mail search buffer: a `:height 1.1' header line 29 px tall,
    // text from y=35 in 26 px rows, and a column-0 icon whose short ascent
    // settles it 4 px down. The cursor's y, 39, is 1.5 rows of 26: the
    // grid row it rounds to holds the next row's glyph, not the icon.
    let mut buf = FrameGlyphBuffer::with_size(400.0, 200.0);
    buf.char_height = 26.0;
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::HeaderLine, None);
    buf_b.add_char('H', (0.0, 0.0, buf_b.slot_row(0.0)), (10.0, 29.0, 23.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('\u{f0e0}', (0.0, 39.0, buf_b.slot_row(39.0)), (14.0, 22.0, 16.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('a', (14.0, 35.0, buf_b.slot_row(35.0)), (10.0, 26.0, 20.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('b', (0.0, 61.0, buf_b.slot_row(61.0)), (10.0, 26.0, 20.0), FaceId::new(0), BoxVerticalEdges::Both);
    let cursor = box_cursor((0.0, 39.0, 14.0, 22.0));
    let covered: Vec<char> = buf
        .glyph_list()
        .iter()
        .filter(|g| cursor.covers(g))
        .filter_map(|g| match g {
            FrameGlyph::Char { char, .. } => Some(*char),
            _ => None,
        })
        .collect();
    assert_eq!(covered, vec!['\u{f0e0}'], "only the icon the box sits on");
}

#[test]
fn covers_no_neighbour_sharing_an_edge_or_another_window() {
    let mut buf = FrameGlyphBuffer::with_size(400.0, 200.0);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('a', (10.0, 20.0, buf_b.slot_row(20.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('b', (18.0, 20.0, buf_b.slot_row(20.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('c', (18.0, 36.0, buf_b.slot_row(36.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.set_draw_context(DisplayWindowId::new(2), GlyphRowRole::Text, None);
    buf_b.add_char('d', (18.0, 20.0, buf_b.slot_row(20.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    // Float rounding puts the box a hair off its glyph's origin.
    let cursor = box_cursor((18.000_002, 19.999_998, 8.0, 16.0));
    let covered: Vec<bool> = buf.glyph_list().iter().map(|g| cursor.covers(g)).collect();
    assert_eq!(covered, vec![false, true, false, false]);
}

/// Which of BUF's characters CURSOR draws inverse.
fn covered(buf: &FrameGlyphBuffer, cursor: &WindowCursor) -> Vec<char> {
    buf.glyph_list()
        .iter()
        .filter(|g| cursor.covers(g))
        .filter_map(|g| match g {
            FrameGlyph::Char { char, .. } => Some(*char),
            _ => None,
        })
        .collect()
}

#[test]
fn covers_the_partly_scrolled_out_character_its_clamped_box_shows_on() {
    // A left fringe 8 wide and a row scrolled so its first character
    // starts at 5: the cursor clamps to the text's edge, 8, but shows on
    // that character, not the one after it at 15.
    let mut buf = FrameGlyphBuffer::with_size(400.0, 200.0);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('a', (5.0, 0.0, buf_b.slot_row(0.0)), (10.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.add_char('b', (15.0, 0.0, buf_b.slot_row(0.0)), (10.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    let cursor = WindowCursor { char_cell: Some(CharCell { x: 5.0, width: 10.0, byte: None }), ..box_cursor((8.0, 0.0, 10.0, 16.0)) };
    assert_eq!(covered(&buf, &cursor), vec!['a']);
}

#[test]
fn covers_no_line_number_band_character_or_cell_less_point() {
    // An oversized current line number's digit, and a header line's
    // character settled down across the text's top, both at the body
    // character's place.
    let mut buf = FrameGlyphBuffer::with_size(400.0, 200.0);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::LineNumber, None);
    buf_b.add_char('7', (20.0, 20.0, buf_b.slot_row(20.0)), (12.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::HeaderLine, None);
    buf_b.add_char('H', (20.0, 18.0, buf_b.slot_row(18.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    buf_b.add_char('a', (20.0, 20.0, buf_b.slot_row(20.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    let cursor = box_cursor((20.0, 20.0, 8.0, 16.0));
    assert_eq!(covered(&buf, &cursor), vec!['a'], "only the body character");
    let at_eol = WindowCursor { char_cell: None, ..cursor };
    assert!(covered(&buf, &at_eol).is_empty(), "a line's end shows on no character");
}

#[test]
fn covers_one_of_a_zero_width_mark_and_the_character_at_its_place() {
    // `a' U+0301 `B': the mark, zero wide, and B both at 20.
    let mut buf = FrameGlyphBuffer::with_size(400.0, 200.0);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    for (at, (ch, x, width)) in [(0_u32, ('a', 10.0, 10.0)), (1, ('\u{301}', 20.0, 0.0)), (3, ('B', 20.0, 10.0))] {
        buf_b.add_char(ch, (x, 0.0, buf_b.slot_row(0.0)), (width, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
        buf_b.set_char_bytes(buf_b.len() - 1, Some(at));
    }
    let on = |x: f32, width: f32, byte: u32| WindowCursor { char_cell: Some(CharCell { x, width, byte: Some(byte) }), ..box_cursor((x, 0.0, width.max(1.0), 16.0)) };
    assert_eq!(covered(&buf, &on(20.0, 0.0, 1)), vec!['\u{301}']);
    assert_eq!(covered(&buf, &on(20.0, 10.0, 3)), vec!['B']);
}

#[test]
fn add_cursor_keeps_layout_rect_at_least_a_pixel() {
    let mut buf = FrameGlyphBuffer::new();
    buf.add_cursor(DisplayWindowId::new(1), 3.25, 39.0, 0.0, 22.0, CursorStyle::FilledBox, Color::WHITE);
    assert_eq!(buf.window_cursors[0].rect(), (3.25, 39.0, 1.0, 22.0));
}

// =======================================================================
// add_background()
// =======================================================================

#[test]
fn add_background_adds_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    let bg = Color::rgb(0.15, 0.15, 0.15);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_background(10.0, 20.0, 780.0, 560.0, bg);

    assert_eq!(buf.len(), 1);

    match &buf.glyph_list()[0] {
        FrameGlyph::Background { bounds, color } => {
            assert_eq!(*bounds, Rect::new(10.0, 20.0, 780.0, 560.0));
            assert_color_eq(color, &bg);
        }
        other => panic!("Expected Background glyph, got {other:?}"),
    }
}

// =======================================================================
// add_border()
// =======================================================================

#[test]
fn add_border_appends_border_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    let border_color = Color::rgb(0.3, 0.3, 0.3);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_border(400.0, 0.0, 1.0, 600.0, border_color);

    assert_eq!(buf.len(), 1);
    match &buf.glyph_list()[0] {
        FrameGlyph::Border {
            x,
            y,
            width,
            height,
            color,
            ..
        } => {
            assert_eq!(*x, 400.0);
            assert_eq!(*y, 0.0);
            assert_eq!(*width, 1.0);
            assert_eq!(*height, 600.0);
            assert_color_eq(color, &border_color);
        }
        other => panic!("Expected Border glyph, got {other:?}"),
    }
}

#[test]
fn border_glyph_is_not_overlay() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_border(0.0, 0.0, 1.0, 100.0, Color::WHITE);
    assert!(!buf.glyph_list()[0].row_role().unwrap().is_chrome());
}

// =======================================================================
// add_image()
// =======================================================================

#[test]
fn add_image_appends_image_glyph() {
    let mut buf = FrameGlyphBuffer::new();
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_image((ImageId::new(42), crate::image::ImageSourceRect::FULL), (100.0, 200.0, buf_b.slot_row(200.0)), (320.0, 240.0), crate::types::Rect::new(100.0, 200.0, 320.0, 240.0), FaceId::new(0));

    assert_eq!(buf.len(), 1);
    match &buf.glyph_list()[0] {
        FrameGlyph::Image {
            slot_id,
            image_id,
            x,
            y,
            width,
            height,
            ..
        } => {
            assert_eq!(
                *slot_id,
                Some(DisplaySlotId::from_pixels(
                    DisplayWindowId::new(0),
                    Px(100.0),
                    Px(200.0),
                    Px(buf.char_width),
                    Px(buf.char_height)
                ))
            );
            assert_eq!(image_id.get(), 42);
            assert_eq!(*x, 100.0);
            assert_eq!(*y, 200.0);
            assert_eq!(*width, 320.0);
            assert_eq!(*height, 240.0);
        }
        other => panic!("Expected Image glyph, got {other:?}"),
    }
}


// =======================================================================
// Full frame simulation: realistic multi-window frame
// =======================================================================

#[test]
fn full_frame_simulation() {
    let frame_bg = Color::rgb(0.12, 0.12, 0.12);
    let mut buf = FrameGlyphBuffer::with_size(1920.0, 1080.0);
    buf.background = frame_bg;
    buf.frame_placement = crate::presented_frame::PresentedFramePlacement::new(
        DisplayFrameId::new(0x1),
        buf.presentation_id,
        None,
        crate::presented_frame::ParentFrameRect::new(0.0, 0.0, buf.width, buf.height).unwrap(),
        0,
    );

    // Window 1: left pane background
    let win_bg = Color::rgb(0.13, 0.13, 0.13);
    let mut buf_b = FrameGlyphBuilder::new(&mut buf);
    buf_b.add_background(0.0, 0.0, 960.0, 1060.0, win_bg);

    // Window 1: some text
    let text_fg = Color::rgb(0.87, 0.87, 0.87);
    buf_b.set_face_with_font(
        FaceId::new(0),
        text_fg,
        None,
        "Iosevka",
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
    for (i, ch) in "Hello, Romacs!".chars().enumerate() {
        buf_b.add_char(ch, (i as f32 * 8.0, 0.0, buf_b.slot_row(0.0)), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    }

    // Window 1: cursor
    buf_b.add_cursor(
        DisplayWindowId::new(1),
        15.0 * 8.0,
        0.0,
        2.0,
        16.0,
        CursorStyle::Bar(2.0),
        Color::WHITE,
    );
    buf_b.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(1),
        x: 15.0 * 8.0,
        y: 0.0,
        width: 2.0,
        height: 16.0,
        style: CursorStyle::Bar(2.0),
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: None,
    });

    // Vertical border
    buf_b.add_border(960.0, 0.0, 1.0, 1060.0, Color::rgb(0.3, 0.3, 0.3));

    // Window 2: right pane background
    buf_b.add_background(961.0, 0.0, 959.0, 1060.0, win_bg);

    // Mode-line (overlay)
    let ml_bg = Color::rgb(0.2, 0.2, 0.3);
    buf_b.set_face_with_font(
        FaceId::new(10),
        Color::WHITE,
        Some(ml_bg),
        "monospace",
        700,
        false,
        14.0,
        0,
        None,
        0,
        None,
        0,
        None,
    );
    buf_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::ModeLine, None);
    buf_b.add_stretch((0.0, 1060.0, buf_b.slot_row(1060.0)), (1920.0, 20.0), ml_bg, FaceId::new(10), StretchLook::default());

    assert_eq!(
        buf.glyph_list()
            .iter()
            .filter(|glyph| matches!(glyph, FrameGlyph::Char { .. }))
            .count(),
        14
    );
    assert_eq!(buf.len(), 18);
    // One decorative cursor from add_cursor plus the active cursor from
    // an active one (both window 1) live in the same unified list.
    assert_eq!(buf.window_cursors.len(), 2);
    assert!(buf.active_cursor().is_some());
    assert_eq!(buf.frame_placement.frame().get(), 0x1);
    assert_eq!(buf.width, 1920.0);
    assert_eq!(buf.height, 1080.0);

    // Verify chrome row count
    let chrome_count = buf
        .glyph_list()
        .iter()
        .filter(|g| g.row_role().is_some_and(GlyphRowRole::is_chrome))
        .count();
    assert_eq!(chrome_count, 1); // just the mode-line stretch
}

