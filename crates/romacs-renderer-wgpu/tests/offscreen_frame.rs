//! Offscreen frame render harness.
//!
//! Renders a real `FrameGlyphBuffer` through `WgpuRenderer::render_frame_glyphs`
//! into an offscreen texture and reads pixels back, with no window-system
//! surface.
//!
//! Skips (passes) cleanly where no GPU adapter is available.

#[path = "support/offscreen.rs"]
mod offscreen;

use offscreen::{W, H, blank_frame, mapping_for, mapping_for_scale, px, read_bgra, render_target};
use romacs_display_protocol::face::BoxVerticalEdges;
#[path = "offscreen_frame/boxes_test.rs"]
mod boxes_test;
#[path = "offscreen_frame/cursor_test.rs"]
mod cursor_test;
#[path = "offscreen_frame/gl33_test.rs"]
mod gl33_test;
#[path = "offscreen_frame/ink_test.rs"]
mod ink_test;
#[path = "offscreen_frame/opacity_test.rs"]
mod opacity_test;
#[path = "offscreen_frame/row_cache_test.rs"]
mod row_cache_test;
#[path = "offscreen_frame/row_moves_test.rs"]
mod row_moves_test;
#[path = "offscreen_frame/row_scenes_test.rs"]
mod row_scenes_test;
#[path = "offscreen_frame/steady_state_test.rs"]
mod steady_state_test;
use romacs_display_protocol::frame_glyphs::{
    CursorStyle, DisplaySlotId, FrameGlyph, FrameGlyphBuffer, GlyphRowRole, WindowCursor,
};
use romacs_display_protocol::types::{
    Color, DisplayWindowId, FaceId,
};
use romacs_display_protocol::{
    BoxType, Face, FaceAttributes, ImageId, ImageLoadAttempt,
    ImageLoadToken, ImageRealization, ImageRotation, ImageSizeSpec, ImageSourceRect, PresentationId,
};
use romacs_renderer_wgpu::types::SubpixelRequest;
use romacs_renderer_wgpu::{WgpuGlyphAtlas, WgpuRenderer};

use romacs_display_protocol::px;

fn test_image_load(image: u32) -> ImageLoadToken {
    ImageLoadToken::new(
        ImageId::new(image),
        ImageLoadAttempt::new(1).expect("non-zero test image load attempt"),
    )
}

/// Make an RGBA raster resident as image `image`, the way a finished
/// off-thread decode arrives.
fn upload_test_image(renderer: &mut WgpuRenderer, image: u32, (width, height): (u32, u32), rgba: Vec<u8>) {
    let geometry = ImageRealization::default().resolve_geometry(
        ImageSizeSpec::default(),
        romacs_display_protocol::ImageNativeExtent::new(width, height),
        ImageRotation::None,
    );
    let metadata = romacs_imaging::decode::Decode::metadata_from_rgba(
        geometry,
        &rgba,
        romacs_display_protocol::ImageMaskKind::None,
        romacs_display_protocol::ImageEmbeddedMetadata::default(),
    );
    let decoded = romacs_renderer_wgpu::image_cache::SemanticImageDecoded { metadata, geometry, data: rgba };
    renderer.upload_semantic_image(test_image_load(image), &decoded);
    assert!(renderer.is_image_ready(ImageId::new(image)), "test image must be resident");
}

struct Harness {
    renderer: WgpuRenderer,
    atlas: WgpuGlyphAtlas,
    target: wgpu::Texture,
    view: wgpu::TextureView,
}

fn try_harness() -> Option<Harness> {
    Some(harness_on(romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).ok()?))
}

fn harness_on(renderer: WgpuRenderer) -> Harness {
    let mut atlas = WgpuGlyphAtlas::new(renderer.device());
    let initial_frame = FrameGlyphBuffer::default();
    atlas.set_current_frame_fonts(initial_frame.font_bindings());
    let (target, view) = render_target(
        &renderer, "offscreen-frame-target", wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureUsages::empty(),
    );
    Harness {
        renderer,
        atlas,
        target,
        view,
    }
}

fn frame_with_cursor(cursor_color: Color) -> FrameGlyphBuffer {
    let mut frame = blank_frame();
    frame.background = Color::rgb(0.10, 0.12, 0.16);
    // A bar cursor near the left edge: a clean top-layer cursor (no inverse
    // video), so its pixels are localized and its color is the only variable.
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(1),
        x: 8.0,
        y: 8.0,
        width: 4.0,
        height: 24.0,
        style: CursorStyle::Bar(4.0),
        color: cursor_color,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: None,
    });
    frame
}

fn read_back(h: &Harness) -> Vec<u8> {
    read_tex(&h.renderer, &h.target)
}

fn read_tex(r: &WgpuRenderer, texture: &wgpu::Texture) -> Vec<u8> {
    read_bgra(r, texture, std::time::Duration::from_secs(3))
}

#[test]
fn offscreen_frame_renders_background_and_cursor() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    renders_background_and_cursor(&mut h);
}

fn renders_background_and_cursor(h: &mut Harness) {
    let frame = frame_with_cursor(Color::rgb(1.0, 0.0, 0.0));
    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        true,
    );
    let buf = read_back(h);
    // A corner pixel is background (dark blue-ish), definitely not the red cursor.
    let corner = px(&buf, W - 2, H - 2);
    assert!(
        corner[2] > corner[0],
        "corner should be background (blue>red), got {corner:?}"
    );
    // The red bar cursor occupies its slot (x≈8..12, y≈8..31): red-dominant
    // pixels clearly distinct from the background.
    let mut found_red = false;
    for y in 8..31 {
        for x in 8..12 {
            let p = px(&buf, x, y);
            if p[0] > 180 && p[0] > p[1] + 60 && p[0] > p[2] + 60 {
                found_red = true;
            }
        }
    }
    assert!(found_red, "expected the red bar cursor to be drawn");
}

#[test]
fn primary_frame_inline_image_samples_only_its_source_slice() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    inline_image_samples_only_its_source_slice(&mut h);
}

fn draw_image(h: &mut Harness, image_id: u32, face: Face, source_rect: ImageSourceRect) -> Vec<u8> {
    let mut frame = blank_frame();
    frame.background = Color::BLACK;
    let image_face_id = face.id;
    frame.faces.insert(image_face_id, face);
    frame.rows.push(FrameGlyph::Image {
        window_id: DisplayWindowId::new(1),
        row_role: GlyphRowRole::Text,
        clip_rect: None,
        slot_id: None,
        image_id: ImageId::new(image_id),
        source_rect,
        slot_rect: romacs_display_protocol::Rect::new(16.0, 16.0, 32.0, 16.0),
        box_rect: romacs_display_protocol::Rect::new(16.0, 8.0, 32.0, 32.0),
        x: 20.0,
        y: 20.0,
        width: 24.0,
        height: 8.0,
        face_id: image_face_id,
        box_vertical_edges: BoxVerticalEdges::Both,
    });

    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    read_back(h)
}

fn inline_image_samples_only_its_source_slice(h: &mut Harness) {
    const IMAGE: u32 = 701;
    let mut rgba = [255, 0, 0, 255].repeat(8 * 4);
    rgba.extend([0, 0, 255, 255].repeat(8 * 4));
    upload_test_image(&mut h.renderer, IMAGE, (8, 8), rgba);

    let mut face = Face::new(FaceId::new(41));
    face.background = Color::GREEN;
    face.box_type = BoxType::Line;
    face.box_color = Some(Color::RED);
    face.box_line_width = 1.into();
    let slice = ImageSourceRect::new(0.0, 0.5, 1.0, 0.5).expect("bottom-half slice");
    let rendered = draw_image(h, IMAGE, face, slice);
    let sampled = px(&rendered, 24, 24);
    assert!(
        sampled[2] > 180 && sampled[2] > sampled[0] + 80,
        "the bottom-half slice must sample blue pixels, got {sampled:?}"
    );
    let horizontal_margin = px(&rendered, 17, 20);
    assert!(
        horizontal_margin[1] > 180 && horizontal_margin[0] < 80,
        "the boxed image face must fill its horizontal margin, got {horizontal_margin:?}"
    );
    let row_above_image = px(&rendered, 24, 12);
    assert!(
        row_above_image[1] > 180 && row_above_image[0] < 80,
        "the boxed image face must fill the complete row-height box slot, got {row_above_image:?}"
    );
}

/// REGRESSION (telega reply icon on dark themes): an image glyph whose face
/// has NO box must still paint that face's background across its GNU box
/// extent.  The image texture covers only its margin-inset content rect;
/// without this fill a masked/transparent image (telega's reply.svg arrow)
/// shows the window background through its slot instead of the face
/// background GNU paints behind the glyph.
#[test]
fn unboxed_image_face_background_fills_the_glyph_box_extent() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };

    upload_test_image(&mut h.renderer, 702, (8, 8), [255, 0, 0, 255].repeat(64));
    let mut face = Face::new(FaceId::new(42));
    // The telega reply icon has no box pass to fill its face background.
    face.background = Color::GREEN;
    let rendered = draw_image(&mut h, 702, face, ImageSourceRect::FULL);
    let content = px(&rendered, 24, 24);
    assert!(
        content[0] > 180 && content[1] < 80,
        "the image content rect must sample the red texture, got {content:?}"
    );
    let horizontal_margin = px(&rendered, 17, 20);
    assert!(
        horizontal_margin[1] > 180 && horizontal_margin[0] < 80,
        "the unboxed image face must fill its horizontal margin with its background, got {horizontal_margin:?}"
    );
    let row_above_image = px(&rendered, 24, 12);
    assert!(
        row_above_image[1] > 180 && row_above_image[0] < 80,
        "the unboxed image face must fill the complete row-height box slot, got {row_above_image:?}"
    );
    let corner = px(&rendered, 2, 2);
    assert!(
        corner[0] < 80 && corner[1] < 80 && corner[2] < 80,
        "the face-background fill must stay clipped to the box extent, got {corner:?}"
    );
}

#[test]
fn stale_presentation_is_clipped_at_native_scale_after_surface_growth() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut frame = FrameGlyphBuffer::with_size(px::of(W / 2), px::of(H));
    frame.presentation_id = PresentationId::new(501);
    frame.background = Color::BLACK;
    frame.set_face_with_font(
        FaceId::new(1),
        Color::WHITE,
        Some(Color::RED),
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
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_stretch(
        (0.0, 0.0, frame_b.slot_row(0.0)),
        (px::of(W / 2), px::of(H)),
        Color::RED,
        FaceId::new(1),
        romacs_display_protocol::frame_glyphs::StretchLook::default(),
    );

    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    let buf = read_back(&h);

    let old_content = px(&buf, W / 4, H / 2);
    assert!(
        old_content[0] > 180 && old_content[1] < 80 && old_content[2] < 80,
        "the stale presentation must remain at its original size: {old_content:?}"
    );
    let newly_exposed_surface = px(&buf, W * 3 / 4, H / 2);
    assert!(
        newly_exposed_surface[0] < 40
            && newly_exposed_surface[1] < 40
            && newly_exposed_surface[2] < 40,
        "new surface area must expose background, not stretched stale pixels: {newly_exposed_surface:?}"
    );
}

#[test]
fn ime_preedit_cjk_background_covers_the_shaped_run() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let mut frame = blank_frame();
    frame.background = Color::rgb(0.10, 0.12, 0.16);
    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    let base = read_back(&h);

    let preedit = "你好";
    let shaped = h
        .atlas
        .get_or_create_composed_atlas(
            h.renderer.device(),
            h.renderer.queue(),
            preedit,
            FaceId::new(0),
            0.0_f32.to_bits(),
            None,
            SubpixelRequest::Disabled,
        )
        .expect("the GUI test environment must provide a CJK fallback font");
    let shaped_width = shaped.advance_width;
    let fixed_cell_width = px::count(preedit.chars().count()) * h.atlas.default_char_width();
    assert!(
        shaped_width > fixed_cell_width + 2.0,
        "the regression needs a wide CJK run: shaped={shaped_width}, fixed={fixed_cell_width}"
    );

    let cursor_x = 8.0;
    let cursor_y = 8.0;
    h.renderer.render_ime_preedit(
        &h.view,
        preedit,
        cursor_x,
        cursor_y,
        24.0,
        &mut h.atlas,
        W,
        H,
    );
    let rendered = read_back(&h);

    // Sample inside the final shaped advance.  The preedit background must
    // cover the complete run; using `chars().count() * default_char_width`
    // leaves this pixel untouched and also places adjacent CJK glyphs on top
    // of one another.
    let tail_x = px::extent((cursor_x + 2.0 + shaped_width - 1.0).floor());
    let sample_y = px::extent(cursor_y + 2.0);
    assert_ne!(
        px(&rendered, tail_x, sample_y),
        px(&base, tail_x, sample_y),
        "the preedit visual must cover its shaped run through x={tail_x}"
    );
}

#[test]
fn cursor_visible_false_suppresses_cursor() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = frame_with_cursor(Color::rgb(1.0, 0.0, 0.0));
    h.renderer.render_frame_glyphs(
        &h.view,
        &frame,
        &mut h.atlas,
        mapping_for(&frame, W, H),
        false,
    );
    let buf = read_back(&h);
    let mut red = 0;
    for y in 0..H {
        for x in 0..W {
            let p = px(&buf, x, y);
            if p[0] > 180 && p[0] > p[1] + 60 && p[0] > p[2] + 60 {
                red += 1;
            }
        }
    }
    eprintln!("cursor_visible=false red pixels: {red}");
    assert_eq!(red, 0, "cursor_visible=false must draw no cursor");
}
fn make_tex(r: &WgpuRenderer, label: &str) -> (wgpu::Texture, wgpu::TextureView) {
    render_target(
        r, label, wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureUsages::TEXTURE_BINDING,
    )
}

// A filled-box cursor over a glyph. The glyph renders as an emergency
// fallback here.
fn filled_box_frame() -> FrameGlyphBuffer {
    use romacs_display_protocol::types::FaceId;
    let mut frame = blank_frame();
    frame.background = Color::rgb(0.10, 0.12, 0.16);
    frame.set_face_with_font(
        FaceId::default(),
        Color::rgb(0.9, 0.9, 0.9),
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
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_char('A', (20.0, 16.0, frame_b.slot_row(16.0)), (10.0, 18.0, 14.0), FaceId::default(), romacs_display_protocol::BoxVerticalEdges::Both);
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(1),
        x: 20.0,
        y: 16.0,
        width: 10.0,
        height: 18.0,
        style: CursorStyle::FilledBox,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg: Color::rgb(0.05, 0.05, 0.05),
        active: true,
        char_cell: Some(romacs_display_protocol::CharCell { x: 20.0, width: 10.0, byte: None }),
    });
    frame
}
