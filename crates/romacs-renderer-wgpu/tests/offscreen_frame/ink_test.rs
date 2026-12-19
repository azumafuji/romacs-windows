//! A character's ink past its text area: it draws under its own ink clip,
//! while its row's face paint (a box) keeps the text area's clip; and a
//! rounded layer's content never touches its rim or the corners outside it,
//! is exact along its straight edges and antialiased round its corners.
//! Past the text area a character's ink blends over what is there, never
//! over its face's background.

use super::*;
use romacs_display_protocol::types::Rect;

/// The text area of the frames here: from x 16.
const AREA: Rect = Rect { x: 16.0, y: 0.0, width: 64.0, height: 64.0 };
/// The room its characters may ink in: from x 8.
const INK: Rect = Rect { x: 8.0, y: 0.0, width: 80.0, height: 64.0 };
/// The target's size, `W` by `H`, in logical pixels.
const SIZE: (f32, f32) = (96.0, 64.0);

/// A pixel-wide stretch at the text area's left edge, boxed 8 pixels in on
/// its sides in green; below it an `M` whose cell starts 6 pixels left of
/// the text area, inking under INK.
fn overhang_frame() -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    frame.background = Color::BLACK;
    let (boxed, text) = (FaceId::new(31), FaceId::new(32));
    // The stretch draws in BOXED, the `M` in TEXT.
    for face in [boxed, text] {
        frame.set_face_with_font(face, Color::WHITE, Some(Color::BLACK), "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    }
    let face = frame.faces.get_mut(&boxed).unwrap();
    face.attributes |= FaceAttributes::BOX;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::GREEN);
    face.box_line_width = (-1).into();
    face.box_vertical_line_width = Some((-8).into());
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, Some(AREA));
    frame_b.add_stretch((16.0, 4.0, frame_b.slot_row(4.0)), (1.0, 16.0), Color::BLACK, boxed, romacs_display_protocol::frame_glyphs::StretchLook::default());
    frame_b.add_char('M', (10.0, 34.0, frame_b.slot_row(34.0)), (10.0, 18.0, 14.0), text, romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.edit_last_glyph(|glyph| if let FrameGlyph::Char { ink_clip, .. } = glyph { *ink_clip = Some(INK); });
    frame
}

fn green(p: [u8; 4]) -> bool { p[1] > 120 && p[1] > p[0].saturating_add(60) && p[1] > p[2].saturating_add(60) }
fn lit(p: [u8; 4]) -> bool { p[0] > 100 && p[1] > 100 && p[2] > 100 }

/// Where PIXELS show the box and the `M`: green left of the text area, any
/// green, white between the ink clip and the text area, white left of it.
fn overhang_seen(pixels: &[u8]) -> (bool, bool, bool, bool) {
    let any = |xs: std::ops::Range<u32>, ys: std::ops::Range<u32>, f: fn([u8; 4]) -> bool|
        xs.clone().any(|x| ys.clone().any(|y| f(px(pixels, x, y))));
    (any(0..16, 0..24, green), any(16..30, 0..24, green), any(8..16, 30..56, lit), any(0..8, 30..56, lit))
}

#[test]
fn a_character_inks_past_the_text_area_where_its_box_does_not() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let frame = overhang_frame();
    h.renderer.render_frame_glyphs(&h.view, &frame, &mut h.atlas, mapping_for(&frame, W, H), false);
    assert_eq!(overhang_seen(&read_back(&h)), (false, true, true, false), "root frame");
    clear(&mut h, Color::BLACK);
    h.renderer.render_frame_content(&h.view, &frame, &mut h.atlas, W, H, 0.0, 0.0, false, 0.0, None, 1.0);
    assert_eq!(overhang_seen(&read_back(&h)), (false, true, true, false), "child frame content");
}

/// Paint the whole target COLOR.
fn clear(h: &mut Harness, color: Color) {
    let mut frame = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    frame.background = color;
    h.renderer.render_frame_glyphs(&h.view, &frame, &mut h.atlas, mapping_for(&frame, W, H), false);
}

/// A `W` on a bright blue highlight whose cell starts 6 pixels left of the
/// text area, over a dark gray fringe, inking under INK.
fn highlighted_frame() -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    frame.background = Color::rgb(0.2, 0.2, 0.2);
    frame.set_face_with_font(FaceId::new(33), Color::WHITE, Some(Color::rgb(0.0, 0.3, 1.0)), "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, Some(AREA));
    frame_b.add_char('W', (10.0, 34.0, frame_b.slot_row(34.0)), (10.0, 18.0, 14.0), FaceId::new(33), romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.edit_last_glyph(|glyph| if let FrameGlyph::Char { ink_clip, .. } = glyph { *ink_clip = Some(INK); });
    frame
}

fn blue(p: [u8; 4]) -> bool { p[2] > p[0].saturating_add(24) }

/// The pixels of columns XS in PIXELS.
fn columns(pixels: &[u8], xs: std::ops::Range<u32>) -> Vec<[u8; 4]> {
    xs.flat_map(|x| (0..64).map(move |y| px(pixels, x, y))).collect()
}

/// What PIXELS show of the highlighted `W`: blue past the text area, the
/// glyph lit there (over a fringe 124 bright), blue in the text area.
fn highlight_seen(pixels: &[u8]) -> (bool, bool, bool) {
    let (past, inside) = (columns(pixels, 8..16), columns(pixels, 16..26));
    (past.iter().any(|&p| blue(p)), past.iter().any(|p| p[0] > 180), inside.iter().any(|&p| blue(p)))
}

/// Whether PIXELS left of INK are all the fringe's.
fn fringe_untouched(pixels: &[u8]) -> bool {
    columns(pixels, 0..8).iter().all(|&p| p == px(pixels, 0, 0))
}

#[test]
fn a_characters_ink_past_the_text_area_blends_over_the_fringe_not_its_highlight() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let frame = highlighted_frame();
    h.renderer.render_frame_glyphs(&h.view, &frame, &mut h.atlas, mapping_for(&frame, W, H), false);
    let pixels = read_back(&h);
    assert_eq!((highlight_seen(&pixels), fringe_untouched(&pixels)), ((false, true, true), true), "root frame");
    clear(&mut h, frame.background);
    h.renderer.render_frame_content(&h.view, &frame, &mut h.atlas, W, H, 0.0, 0.0, false, 0.0, None, 1.0);
    let pixels = read_back(&h);
    assert_eq!((highlight_seen(&pixels), fringe_untouched(&pixels)), ((false, true, true), true), "child frame content");
}

/// The same in a rounded layer, its content cut to its rounded clip: the ink
/// past the text area blends over the layer's padding.
#[test]
fn a_rounded_layers_ink_past_the_text_area_blends_over_its_padding() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    clear(&mut h, Color::BLACK);
    let mut child = highlighted_frame();
    child.layer.radius = 24.0;
    child.layer.outline = Some(Color::RED);
    h.renderer.render_child_frame(&h.view, &child, 0.0, 0.0,
        romacs_display_protocol::RootSurfaceRect::new(0.0, 0.0, SIZE.0, SIZE.1).unwrap(),
        &mut h.atlas, W, H, false, 0.0, false, 0, 0.0, 0.0, 1.0).expect("child picture admitted");
    assert_eq!(highlight_seen(&read_back(&h)), (false, true, true));
}

/// The signed distance from pixel (X, Y)'s centre to the target's box
/// inset by INSET, its corners RADIUS less INSET round.
fn rounded_distance(x: u16, y: u16, inset: f32, radius: f32) -> f32 {
    let (half_w, half_h) = (SIZE.0 / 2.0 - inset, SIZE.1 / 2.0 - inset);
    let r = (radius - inset).max(0.0);
    let qx = (f32::from(x) + 0.5 - SIZE.0 / 2.0).abs() - half_w + r;
    let qy = (f32::from(y) + 0.5 - SIZE.1 / 2.0).abs() - half_h + r;
    (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r
}

/// A glass layer the whole target, corners 24 round and a red hairline
/// round it, under white `M`s everywhere when INKED, unclipped.
fn glass(h: &mut Harness, inked: bool) -> Vec<u8> {
    clear(h, Color::BLACK);
    let mut child = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    child.background = Color::rgb(0.1, 0.1, 0.3);
    child.layer.radius = 24.0;
    child.layer.outline = Some(Color::RED);
    child.set_face_with_font(FaceId::new(0), Color::WHITE, None, "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut child_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut child);
    child_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    for row in 0..8u8 {
        for col in 0..14u8 {
            if inked { child_b.add_char('M', (f32::from(col) * 7.0 - 4.0, f32::from(row) * 9.0 - 6.0, child_b.slot_row(f32::from(row) * 9.0 - 6.0)), (8.0, 18.0, 14.0), FaceId::new(0), romacs_display_protocol::BoxVerticalEdges::Both); }
        }
    }
    h.renderer.render_child_frame(&h.view, &child, 0.0, 0.0,
        romacs_display_protocol::RootSurfaceRect::new(0.0, 0.0, SIZE.0, SIZE.1).unwrap(),
        &mut h.atlas, W, H, false, 0.0, false, 0, 0.0, 0.0, 1.0).expect("child picture admitted");
    read_back(h)
}

#[test]
fn a_rounded_layers_content_leaves_its_rim_and_corners_alone() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    assert_eq!((W, H), (96, 64), "SIZE is the target's");
    let (bare, inked) = (glass(&mut h, false), glass(&mut h, true));
    let (mut rim, mut inside) = (0, 0);
    for y in 0..64u16 {
        for x in 0..96u16 {
            let (at_x, at_y) = (u32::from(x), u32::from(y));
            // Inside the hairline by half a pixel, nothing of it shows.
            if rounded_distance(x, y, 1.0, 24.0) > -0.5 {
                rim += 1;
                assert_eq!(px(&inked, at_x, at_y), px(&bare, at_x, at_y), "content touched the rim or a corner at {x}, {y}");
            } else if px(&inked, at_x, at_y) != px(&bare, at_x, at_y) {
                inside += 1;
            }
        }
    }
    assert!(rim > 0 && inside > 0, "rim {rim}, inked inside {inside}");
}

/// Fill FRAME's content with one green stretch over all of it.
fn fill_green(frame: &mut FrameGlyphBuffer) {
    let (fill, size) = (FaceId::new(51), (frame.width, frame.height));
    frame.set_face_with_font(fill, Color::WHITE, Some(Color::GREEN), "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    let look = romacs_display_protocol::frame_glyphs::StretchLook::default();
    frame_b.add_stretch((0.0, 0.0, frame_b.slot_row(0.0)), size, Color::GREEN, fill, look);
}

/// A rounded layer the whole target, corners 24 round and a red hairline
/// round it, at ALPHA, its background at `background_alpha`; when FILLED its
/// content is one green stretch over all of it, unclipped.
fn filled_layer(h: &mut Harness, filled: bool, (alpha, background_alpha): (f32, f32)) -> Vec<u8> {
    clear(h, Color::BLACK);
    let mut child = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    child.background = Color::rgb(0.1, 0.1, 0.3);
    child.background_alpha = background_alpha;
    child.layer.radius = 24.0;
    child.layer.outline = Some(Color::RED);
    if filled {
        fill_green(&mut child);
    }
    h.renderer.render_child_frame(&h.view, &child, 0.0, 0.0,
        romacs_display_protocol::RootSurfaceRect::new(0.0, 0.0, SIZE.0, SIZE.1).unwrap(),
        &mut h.atlas, W, H, false, 0.0, false, 0, 0.0, 0.0, alpha).expect("child picture admitted");
    read_back(h)
}

/// Drawn straight into the target, and through a picture for the layer's
/// opacity or its background's, content fills its rounded clip exactly
/// to the pixel along the straight edges, leaves every pixel wholly
/// outside alone, and shares the pixels its corners' arcs cross.
#[test]
fn a_rounded_clip_is_exact_on_its_edges_and_antialiased_round_its_corners() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    for opacities in [(1.0, 1.0), (0.5, 1.0), (1.0, 0.5)] {
        let (bare, filled) = (filled_layer(&mut h, false, opacities), filled_layer(&mut h, true, opacities));
        let inside = px(&filled, 48, 32);
        let mut shared = 0;
        for y in 0..64u16 {
            for x in 0..96u16 {
                let (d, at) = (rounded_distance(x, y, 1.0, 24.0), (u32::from(x), u32::from(y)));
                let (got, was) = (px(&filled, at.0, at.1), px(&bare, at.0, at.1));
                if d >= 0.5 {
                    assert_eq!(got, was, "{opacities:?}: content outside its clip at {x}, {y}");
                } else if d <= -0.5 {
                    assert_eq!(got, inside, "{opacities:?}: content short of its clip at {x}, {y}");
                } else if got != was && got != inside {
                    shared += 1;
                }
            }
        }
        assert!(shared > 0, "{opacities:?}: no corner pixel antialiased");
    }
}

/// An image clear of a rounded layer's corners draws the same pixels as
/// in a square one: inside its clip nothing is cut or blurred.
#[test]
fn a_rounded_clip_leaves_an_images_pixels_exact() {
    const IMAGE: u32 = 702;
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let rgba = (0..64u32).flat_map(|i| if (i % 8 + i / 8) % 2 == 0 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }).collect();
    upload_test_image(&mut h.renderer, IMAGE, (8, 8), rgba);
    let mut child = FrameGlyphBuffer::with_size(SIZE.0, SIZE.1);
    let face = FaceId::new(52);
    child.faces.insert(face, Face::new(face));
    let slot = romacs_display_protocol::Rect::new(32.0, 16.0, 32.0, 32.0);
    child.rows.push(FrameGlyph::Image {
        window_id: DisplayWindowId::new(1), row_role: GlyphRowRole::Text, clip_rect: None, slot_id: None,
        image_id: ImageId::new(IMAGE), source_rect: ImageSourceRect::new(0.0, 0.0, 1.0, 1.0).expect("whole image"),
        slot_rect: slot, box_rect: slot, x: 32.0, y: 16.0, width: 32.0, height: 32.0,
        face_id: face, box_vertical_edges: BoxVerticalEdges::Both,
    });
    let mut drawn = Vec::new();
    for radius in [0.0, 24.0] {
        clear(&mut h, Color::BLACK);
        h.renderer.render_child_frame(&h.view, &child, 0.0, 0.0,
            romacs_display_protocol::RootSurfaceRect::new(0.0, 0.0, SIZE.0, SIZE.1).unwrap(),
            &mut h.atlas, W, H, false, radius, false, 0, 0.0, 0.0, 1.0).expect("child picture admitted");
        let pixels = read_back(&h);
        drawn.push((16..48).flat_map(|y| (32..64).map(move |x| (x, y))).map(|(x, y)| px(&pixels, x, y)).collect::<Vec<_>>());
    }
    assert!(drawn[0].iter().any(|p| p[0] > 200) && drawn[0].iter().any(|p| p[2] > 200), "the image drew");
    assert_eq!(drawn[0], drawn[1]);
}

/// Content drawn by itself with a corner radius is cut to its frame's box
/// with those corners round, where its offset puts the box: here its lower
/// two thirds, so a clip read upside down shows.
#[test]
fn frame_content_with_a_corner_radius_is_cut_to_its_rounded_box() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let size = (SIZE.0, SIZE.1 - 16.0);
    let mut frame = FrameGlyphBuffer::with_size(size.0, size.1);
    fill_green(&mut frame);
    clear(&mut h, Color::BLACK);
    h.renderer.render_frame_content(&h.view, &frame, &mut h.atlas, W, H, 0.0, 16.0, false, 16.0, None, 1.0);
    let pixels = read_back(&h);
    let green = |x, y| px(&pixels, x, y)[1] > 200;
    assert_eq!([green(0, 16), green(95, 63), green(48, 8)], [false; 3], "corners outside the arcs, the rows above");
    assert_eq!([green(48, 40), green(0, 40), green(48, 16), green(48, 63)], [true; 4], "inside and along the edges");
}

/// At two device pixels per logical one the clip is cut in device pixels:
/// a corner 8 logical pixels round clears the 16 device pixels its arc
/// does, and the straight edges keep their outermost device pixels.
#[test]
fn a_rounded_clip_cuts_in_device_pixels() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    h.renderer.set_scale_factor(2.0);
    let size = (SIZE.0 / 2.0, SIZE.1 / 2.0);
    let mut frame = FrameGlyphBuffer::with_size(size.0, size.1);
    fill_green(&mut frame);
    h.renderer.render_frame_content(&h.view, &frame, &mut h.atlas, W, H, 0.0, 0.0, false, 8.0, None, 1.0);
    let pixels = read_back(&h);
    let green = |x, y| px(&pixels, x, y)[1] > 200;
    assert_eq!([green(1, 1), green(3, 3), green(94, 62)], [false; 3], "outside the corners' arcs");
    assert_eq!([green(0, 32), green(95, 32), green(48, 0), green(48, 63), green(8, 8)], [true; 5], "the edges and inside");
}

/// A layer SIZE logical pixels large at the target's origin, corners
/// RADIUS round and a red hairline round it, drawn on a fresh target at
/// SCALE device pixels per logical one; when FILLED its content is green.
fn outlined_layer((size, radius, scale): ((f32, f32), f32, f32), filled: bool) -> Option<Vec<u8>> {
    let mut h = try_harness()?;
    h.renderer.set_scale_factor(scale);
    let mut child = FrameGlyphBuffer::with_size(size.0, size.1);
    child.background = Color::rgb(0.1, 0.1, 0.3);
    child.layer.radius = radius;
    child.layer.outline = Some(Color::RED);
    if filled {
        fill_green(&mut child);
    }
    h.renderer.render_child_frame(&h.view, &child, 0.0, 0.0,
        romacs_display_protocol::RootSurfaceRect::new(0.0, 0.0, SIZE.0 / scale, SIZE.1 / scale).unwrap(),
        &mut h.atlas, W, H, false, 0.0, false, 0, 0.0, 0.0, 1.0).expect("child picture admitted");
    Some(read_back(&h))
}

/// A layer rounder than its height allows rounds no further than half its
/// height, its chrome and its content's clip alike: no content shows where
/// the chrome draws nothing.
#[test]
fn a_short_rounded_layers_content_stays_inside_its_chrome() {
    let layer = ((SIZE.0, 24.0), 24.0, 1.0);
    let (Some(bare), Some(filled)) = (outlined_layer(layer, false), outlined_layer(layer, true)) else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    for (y, x) in (0..H).flat_map(|y| (0..W).map(move |x| (y, x))) {
        if px(&bare, x, y) == [0; 4] {
            assert_eq!(px(&filled, x, y), [0; 4], "content outside the chrome at {x}, {y}");
        }
    }
    assert!(px(&filled, 48, 12)[1] > 200, "the content drew: {:?}", px(&filled, 48, 12));
}

/// At two device pixels per logical one, content wholly covering a pixel
/// covers none of the hairline round it: the hairline's inside edge and the
/// content's clip fade across the same device pixels.
#[test]
fn a_rounded_layers_content_leaves_its_hairline_whole_at_a_scale_of_two() {
    let layer = ((SIZE.0 / 2.0, SIZE.1 / 2.0), 8.0, 2.0);
    let (Some(bare), Some(filled)) = (outlined_layer(layer, false), outlined_layer(layer, true)) else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let plain = px(&bare, 48, 32);
    for (y, x) in (0..64u16).flat_map(|y| (0..96u16).map(move |x| (y, x))) {
        let (d, at) = (rounded_distance(x, y, 2.0, 16.0), (u32::from(x), u32::from(y)));
        if d <= -0.5 {
            assert_eq!(px(&bare, at.0, at.1), plain, "hairline under opaque content at {x}, {y}");
        } else if d >= 0.5 {
            assert_eq!(px(&filled, at.0, at.1), px(&bare, at.0, at.1), "content over the hairline at {x}, {y}");
        }
    }
}
