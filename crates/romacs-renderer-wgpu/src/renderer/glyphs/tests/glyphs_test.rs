use romacs_display_protocol::types::Px;
use super::frame_default_glyph_metrics;
use romacs_display_protocol::face::BoxVerticalEdges;
use romacs_display_protocol::frame_glyphs::{
    FrameGlyph, FrameGlyphBuffer, GlyphRowRole,
};
use romacs_display_protocol::types::FaceId;
use romacs_display_protocol::types::{Color, DisplayWindowId};

#[test]
fn adjacent_box_paints_merge_across_interleaved_complements() {
    use crate::renderer::frame_pass::{BoxSpan, BoxSpanAccumulator};
    use romacs_display_protocol::types::Rect;

    let face_id = FaceId::new(9);
    let clip = Some(Rect::new(0.0, 0.0, 20.0, 10.0));
    let make = |x, face_id, clip, box_vertical_edges| BoxSpan {
        window: 0,
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        face_id,
        row_role: GlyphRowRole::Text,
        bg: Some(Color::BLACK),
        clip,
        requires_background_fill: false,
        box_vertical_edges,
    };
    let mut spans = BoxSpanAccumulator::default();
    spans.push(make(0.0, face_id, clip, BoxVerticalEdges::Left));
    spans.push(make(
        0.0,
        FaceId::new(1),
        Some(Rect::new(20.0, 0.0, 10.0, 10.0)),
        BoxVerticalEdges::Both,
    ));
    spans.push(make(10.0, face_id, clip, BoxVerticalEdges::Right));

    assert_eq!(
        spans.group_count(),
        2,
        "one indexed entry per semantic group"
    );
    let spans = spans.finish();
    let alternate = spans.iter().find(|span| span.face_id == face_id).unwrap();
    assert_eq!((alternate.x, alternate.width), (0.0, 20.0));
}

#[test]
fn adjacent_same_face_box_runs_keep_explicit_internal_terminals() {
    use crate::renderer::frame_pass::{BoxSpan, BoxSpanAccumulator};

    let face_id = FaceId::new(9);
    let make = |x, edges| BoxSpan {
        window: 0,
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        face_id,
        row_role: GlyphRowRole::Text,
        bg: Some(Color::BLACK),
        clip: None,
        requires_background_fill: false,
        box_vertical_edges: edges,
    };
    let mut spans = BoxSpanAccumulator::default();
    spans.push(make(0.0, BoxVerticalEdges::Both));
    spans.push(make(10.0, BoxVerticalEdges::Both));

    let spans = spans.finish();
    assert_eq!(spans.len(), 2, "Right|Left is an explicit run boundary");
    assert_eq!(spans[0].box_vertical_edges, BoxVerticalEdges::Both);
    assert_eq!(spans[1].box_vertical_edges, BoxVerticalEdges::Both);
}

#[test]
fn box_runs_of_two_windows_meet_without_joining() {
    use crate::renderer::frame_pass::{BoxSpan, BoxSpanAccumulator};

    // The same boxed face, open at the seam, either side of a window edge:
    // each window's run is its own, as GNU draws a window's boxes.
    let make = |window, x, edges| BoxSpan {
        window,
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        face_id: FaceId::new(9),
        row_role: GlyphRowRole::Text,
        bg: Some(Color::BLACK),
        clip: None,
        requires_background_fill: false,
        box_vertical_edges: edges,
    };
    let mut spans = BoxSpanAccumulator::default();
    spans.push(make(1, 0.0, BoxVerticalEdges::Left));
    spans.push(make(2, 10.0, BoxVerticalEdges::Right));
    assert_eq!(spans.finish().len(), 2);
    let mut spans = BoxSpanAccumulator::default();
    spans.push(make(1, 0.0, BoxVerticalEdges::Left));
    spans.push(make(1, 10.0, BoxVerticalEdges::Right));
    assert_eq!(spans.finish().len(), 1, "within a window the run joins");
}

#[test]
fn sharp_chrome_keeps_distinct_face_materials_while_edges_supply_continuity() {
    use crate::renderer::frame_pass::{BoxSpan, BoxSpanAccumulator};

    let make = |x, face_id, row_role| BoxSpan {
        window: 0,
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        face_id,
        row_role,
        bg: Some(Color::BLACK),
        clip: None,
        requires_background_fill: false,
        box_vertical_edges: if x == 0.0 {
            BoxVerticalEdges::Left
        } else {
            BoxVerticalEdges::Right
        },
    };
    let first = FaceId::new(1);
    let second = FaceId::new(2);

    let mut continuous = BoxSpanAccumulator::default();
    continuous.push(make(0.0, first, GlyphRowRole::ModeLine));
    continuous.push(make(10.0, second, GlyphRowRole::ModeLine));
    let continuous = continuous.finish();
    assert_eq!(continuous.len(), 2);
    assert_eq!(continuous[0].box_vertical_edges, BoxVerticalEdges::Left);
    assert_eq!(continuous[1].box_vertical_edges, BoxVerticalEdges::Right);

    let mut separate = BoxSpanAccumulator::default();
    separate.push(make(0.0, first, GlyphRowRole::ModeLine));
    separate.push(make(10.0, second, GlyphRowRole::ModeLine));
    assert_eq!(separate.finish().len(), 2);
}

#[test]
fn merged_box_span_keeps_first_left_and_last_right_edge_ownership() {
    use crate::renderer::frame_pass::{BoxSpan, BoxSpanAccumulator};

    let mut spans = BoxSpanAccumulator::default();
    let span = |x, edges| BoxSpan {
        window: 0,
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        face_id: FaceId::new(7),
        row_role: GlyphRowRole::Text,
        bg: Some(Color::BLACK),
        clip: None,
        requires_background_fill: false,
        box_vertical_edges: edges,
    };
    spans.push(span(0.0, BoxVerticalEdges::Left));
    spans.push(span(10.0, BoxVerticalEdges::Right));

    let spans = spans.finish();
    assert_eq!(spans.len(), 1);
    assert_eq!(Px(spans[0].width), Px(20.0));
    assert_eq!(spans[0].box_vertical_edges, BoxVerticalEdges::Both);
}

#[test]
fn media_glyphs_participate_in_the_shared_main_and_child_box_collection() {
    use crate::renderer::frame_pass::collect_frame_box_spans;
    use romacs_display_protocol::face::{BoxType, Face};
    use romacs_display_protocol::{ImageId, ImageSourceRect, Rect};

    let face_id = FaceId::new(13);
    let mut face = Face::new(face_id);
    face.box_type = BoxType::Line;
    face.box_line_width = 1.into();
    let mut frame = FrameGlyphBuffer::new();
    frame.faces.insert(face_id, face);
    frame.rows.push(FrameGlyph::Image {
        window_id: DisplayWindowId::new(2),
        row_role: GlyphRowRole::Text,
        clip_rect: Some(Rect::new(0.0, 0.0, 40.0, 20.0)),
        slot_id: None,
        image_id: ImageId::new(7),
        source_rect: ImageSourceRect::FULL,
        slot_rect: Rect::new(1.0, 2.0, 24.0, 14.0),
        box_rect: Rect::new(1.0, 0.0, 24.0, 20.0),
        x: 3.0,
        y: 4.0,
        width: 20.0,
        height: 10.0,
        face_id,
        box_vertical_edges: BoxVerticalEdges::Right,
    });

    let spans = collect_frame_box_spans(&frame, &frame.faces);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].face_id, face_id);
    assert_eq!(spans[0].box_vertical_edges, BoxVerticalEdges::Right);
    assert_eq!(
        (spans[0].x, spans[0].y, spans[0].width, spans[0].height),
        (1.0, 0.0, 24.0, 20.0),
        "boxes use the full GNU row-height glyph string, not intrinsic texture bounds"
    );
    assert!(spans[0].requires_background_fill);
}

#[test]
fn frame_default_glyph_metrics_use_frame_font_and_line_height() {
    let mut frame = FrameGlyphBuffer::new();
    frame.font_pixel_size = 27.0;
    frame.char_height = 33.0;

    assert_eq!(frame_default_glyph_metrics(&frame), Some((27.0, 33.0)));
}

#[test]
fn frame_default_glyph_metrics_none_without_font_size() {
    // A frame without a resolved font size must not produce invented
    // metrics: set_metrics clears the whole glyph atlas on a default-metric
    // change, so a fabricated fallback from a synthetic frame (e.g. a
    // filled-box cursor mini-frame) would evict every cached glyph twice.
    let mut frame = FrameGlyphBuffer::new();
    frame.font_pixel_size = f32::NAN;
    frame.char_height = 0.0;

    assert_eq!(frame_default_glyph_metrics(&frame), None);
}

#[test]
fn frame_default_glyph_metrics_derive_line_height_from_font_size() {
    let mut frame = FrameGlyphBuffer::new();
    frame.font_pixel_size = 14.0;
    frame.char_height = 0.0;

    let (font_size, line_height) =
        frame_default_glyph_metrics(&frame).expect("real font size yields metrics");
    assert_eq!(Px(font_size), Px(14.0));
    assert!((line_height - 16.8).abs() < 0.001);
}

#[test]
fn coverage_shader_validates_grayscale_and_subpixel_entry_points() {
    let module = naga::front::wgsl::parse_str(crate::renderer::pipelines::COVERAGE_SHADER).expect("coverage WGSL syntax");
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("coverage WGSL validation");
    for name in ["vs_main", "fs_grayscale", "fs_subpixel"] {
        assert!(
            module.entry_points.iter().any(|entry| entry.name == name),
            "missing coverage entry point {name}"
        );
    }
}
