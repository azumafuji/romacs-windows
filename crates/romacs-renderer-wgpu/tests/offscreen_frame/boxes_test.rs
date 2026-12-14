//! Device pixel widths and open edges of primary and child-frame boxes.

use super::*;

fn boxed_stretch_frame(scale: f32, face_id: FaceId) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(px::of(W) / scale, px::of(H) / scale);
    frame.background = Color::BLACK;
    frame.set_face_with_font(
        face_id,
        Color::WHITE,
        Some(Color::BLACK),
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
    let face = frame.faces.get_mut(&face_id).unwrap();
    face.attributes |= FaceAttributes::BOX;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::GREEN);
    face.box_line_width = 1.into();
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_stretch((10.0, 8.0, frame_b.slot_row(8.0)), (20.0, 10.0), Color::BLACK, face_id, romacs_display_protocol::frame_glyphs::StretchLook::default());
    frame
}

fn top_box_edge_green_rows(buf: &[u8]) -> usize {
    let physical_x = 30;
    let physical_top = 16;
    (physical_top..physical_top + 4)
        .filter(|&y| {
            let pixel = px(buf, physical_x, y);
            pixel[1] > 180 && pixel[1] > pixel[0] + 80 && pixel[1] > pixel[2] + 80
        })
        .count()
}

#[test]
fn gnu_box_line_width_is_one_device_pixel_at_two_x_scale() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let scale = 2.0;
    let frame = boxed_stretch_frame(scale, FaceId::new(22));

    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for_scale(&frame, W, H, scale),
        false,
    );
    let buf = read_back(&h);

    assert_eq!(
        top_box_edge_green_rows(&buf),
        1,
        "GNU :box line-width 1 must paint exactly one device-pixel row"
    );
}

#[test]
fn child_frame_box_line_width_is_one_device_pixel_at_two_x_scale() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let scale = 2.0;
    h.renderer.set_scale_factor(scale);
    h.renderer.resize(W, H);
    let frame = boxed_stretch_frame(scale, FaceId::new(23));

    h.renderer.render_frame_content(
        &h.view,
        &frame,
        &mut h.atlas,
        W,
        H,
        0.0,
        0.0,
        false,
        0.0,
        None,
        1.0,
    );
    let buf = read_back(&h);

    assert_eq!(
        top_box_edge_green_rows(&buf),
        1,
        "child-frame rendering must preserve GNU device-pixel box widths"
    );
}

#[test]
fn negative_box_line_width_paints_an_inset_border() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let mut frame = blank_frame();
    frame.background = Color::BLACK;
    let face_id = FaceId::new(20);
    frame.set_face_with_font(
        face_id,
        Color::WHITE,
        Some(Color::BLACK),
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
    let face = frame.faces.get_mut(&face_id).unwrap();
    face.attributes |= FaceAttributes::BOX;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::GREEN);
    face.box_line_width = (-2).into();
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::TabBar, None);
    frame_b.add_stretch((20.0, 20.0, frame_b.slot_row(20.0)), (40.0, 20.0), Color::BLACK, face_id, romacs_display_protocol::frame_glyphs::StretchLook::default());

    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    let buf = read_back(&h);
    let top = px(&buf, 40, 20);
    let interior = px(&buf, 40, 25);
    assert!(
        top[1] > 180 && top[1] > top[0] + 80 && top[1] > top[2] + 80,
        "negative line-width must still paint its top box edge, got {top:?}"
    );
    assert!(
        interior[0] < 30 && interior[1] < 30 && interior[2] < 30,
        "inset border must not fill the box interior, got {interior:?}"
    );
}

fn boxed_one_cell_frame() -> FrameGlyphBuffer {
    let mut frame = blank_frame();
    frame.background = Color::BLACK;
    let face_id = FaceId::new(21);
    frame.set_face_with_font(
        face_id,
        Color::WHITE,
        Some(Color::rgb(0.2, 0.2, 0.2)),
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
    let face = frame.faces.get_mut(&face_id).unwrap();
    face.attributes |= FaceAttributes::BOX;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::BLACK);
    face.box_line_width = (-4).into();
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_char('p', (20.0, 20.0, frame_b.slot_row(20.0)), (8.0, 18.0, 14.0), face_id, romacs_display_protocol::BoxVerticalEdges::Both);
    frame
}

fn boxed_p_is_visible(buf: &[u8]) -> bool {
    (20..28).any(|x| {
        (20..38).any(|y| {
            let pixel = px(buf, x, y);
            pixel[0] > 120 && pixel[1] > 120 && pixel[2] > 120
        })
    })
}

#[test]
fn negative_box_border_does_not_cover_a_one_cell_glyph() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = boxed_one_cell_frame();
    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    let buf = read_back(&h);
    assert!(
        boxed_p_is_visible(&buf),
        "GNU draws character glyphs over their box; the boxed `p` must remain visible"
    );
}

#[test]
fn child_frame_negative_box_border_does_not_cover_a_one_cell_glyph() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = boxed_one_cell_frame();
    h.renderer.render_frame_content(
        &h.view,
        &frame,
        &mut h.atlas,
        W,
        H,
        0.0,
        0.0,
        false,
        0.0,
        None,
        1.0,
    );
    let buf = read_back(&h);
    assert!(
        boxed_p_is_visible(&buf),
        "child-frame glyphs must be drawn over their boxes like GNU Emacs"
    );
}

fn open_ended_box_frame() -> FrameGlyphBuffer {
    let mut frame = blank_frame();
    frame.background = Color::BLACK;
    let face_id = FaceId::new(22);
    frame.set_face_with_font(
        face_id,
        Color::WHITE,
        Some(Color::BLUE),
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
    let face = frame.faces.get_mut(&face_id).unwrap();
    face.attributes |= FaceAttributes::BOX;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::RED);
    face.box_line_width = 2.into();
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_stretch((20.0, 20.0, frame_b.slot_row(20.0)), (8.0, 20.0), Color::BLUE, face_id, romacs_display_protocol::frame_glyphs::StretchLook::default());
    frame_b.add_stretch((28.0, 20.0, frame_b.slot_row(20.0)), (40.0, 20.0), Color::BLUE, face_id, romacs_display_protocol::frame_glyphs::StretchLook::default());
    frame.edit_last_glyph(|glyph| if let FrameGlyph::Stretch { box_vertical_edges, .. } = glyph {
        *box_vertical_edges = BoxVerticalEdges::Neither;
    });
    frame
}

fn assert_open_ended_box(buf: &[u8]) {
    let left = px(buf, 20, 30);
    let top = px(buf, 60, 20);
    let right = px(buf, 67, 30);
    assert!(
        left[0] > 180 && left[0] > left[2] + 80,
        "the owned left side must remain red, got {left:?}"
    );
    assert!(
        top[0] > 180 && top[0] > top[2] + 80,
        "the box's top rail must extend across the filler, got {top:?}"
    );
    assert!(
        right[2] > 180 && right[2] > right[0] + 80,
        "the non-owning filler end must stay open over its blue fill, got {right:?}"
    );
}

#[test]
fn primary_frame_sharp_extend_box_has_no_terminal_vertical_edge() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = open_ended_box_frame();
    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    assert_open_ended_box(&read_back(&h));
}

#[test]
fn child_frame_sharp_extend_box_has_no_terminal_vertical_edge() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = open_ended_box_frame();
    h.renderer.render_frame_content(
        &h.view,
        &frame,
        &mut h.atlas,
        W,
        H,
        0.0,
        0.0,
        false,
        0.0,
        None,
        1.0,
    );
    assert_open_ended_box(&read_back(&h));
}
