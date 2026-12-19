//! A row the atlas could not give every glyph is drawn but never kept.

use romacs_display_protocol::call_count;
use romacs_display_protocol::face::BoxVerticalEdges;
use romacs_display_protocol::frame_glyphs::{FrameGlyphBuffer, GlyphRowRole};
use romacs_display_protocol::types::{Color, DisplayWindowId, FaceId};
use romacs_display_protocol::{
    DeviceScale, GeometrySize, LogicalPixels, PresentMapping, PresentationExtent, SurfaceState,
};

use super::RowCache;
use crate::WgpuRenderer;
use crate::cost;
use crate::glyph_atlas::WgpuGlyphAtlas;
use crate::gpu_policy::test_gpu;

const SIZE: u32 = 64;

/// One character to a row, each row's at its y, with IDENTITY as the
/// frame's layout identity.
fn frame(rows: &[(char, f32)], identity: u64) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(64.0, 64.0);
    frame.layout_identity = identity;
    frame.set_face_with_font(FaceId::new(0), Color::WHITE, Some(Color::BLACK), "monospace", 400, false, 12.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    for &(ch, y) in rows {
        frame_b.add_char(ch, (2.0, y, frame_b.slot_row(y)), (10.0, 14.0, 11.0), FaceId::new(0), BoxVerticalEdges::Both);
    }
    frame
}

/// FRAME drawn through ROWS: rows tessellated and frames replayed.
fn draw(renderer: &mut WgpuRenderer, atlas: &mut WgpuGlyphAtlas, rows: &mut RowCache, frame: &FrameGlyphBuffer) -> (u64, u64) {
    let target = renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("rows-test-target"),
        size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let Ok(SurfaceState::Drawable(surface)) = SurfaceState::from_device_size(SIZE, SIZE, DeviceScale::ONE) else {
        unreachable!("a test target is drawable")
    };
    let extent = GeometrySize::<LogicalPixels>::from_px(frame.width, frame.height).expect("a test frame's size");
    let mapping = PresentMapping::top_left_clip(surface, PresentationExtent::new(frame.presentation_id, extent));
    atlas.set_current_frame_fonts(frame.font_bindings());
    let counts = || [cost::ROWS_TESSELLATED, cost::ROOT_REPLAYS].map(call_count::of);
    let before = counts();
    renderer.render_frame_rows(&view, frame, atlas, rows, mapping, false);
    let after = counts();
    (after[0] - before[0], after[1] - before[1])
}

#[test]
fn a_row_refused_a_glyph_is_tessellated_again_and_its_frame_never_replayed() {
    let Ok(mut renderer) = test_gpu::renderer(SIZE, SIZE) else {
        println!("skipped: no GPU");
        return;
    };
    let mut atlas = WgpuGlyphAtlas::new(renderer.device());
    // One page per material, room for one glyph.
    atlas.shrink(12, 1);
    let mut rows = RowCache::default();
    draw(&mut renderer, &mut atlas, &mut rows, &frame(&[('M', 0.0)], 7));
    // The kept row pins the only page: the new row's glyph is refused.
    let both = frame(&[('M', 0.0), ('W', 20.0)], 8);
    let refusals = atlas.refusals();
    assert_eq!(draw(&mut renderer, &mut atlas, &mut rows, &both), (1, 0), "the new row is tessellated");
    assert!(atlas.refusals() > refusals, "the atlas refused the new row's glyph");
    assert_eq!(draw(&mut renderer, &mut atlas, &mut rows, &both), (1, 0), "not replayed: the row lacking its glyph again");
    // Alone, the row's glyph takes the page; then it is kept and replayed.
    let alone = frame(&[('W', 20.0)], 9);
    let refusals = atlas.refusals();
    assert_eq!(draw(&mut renderer, &mut atlas, &mut rows, &alone), (1, 0), "the row is tessellated whole");
    assert_eq!(atlas.refusals(), refusals, "nothing refused");
    assert_eq!(draw(&mut renderer, &mut atlas, &mut rows, &alone), (0, 1), "and its frame replayed");
}
