//! Native model journey on a real headless `WgpuRenderer` (review SHOULD 1):
//! a model created through the store and its loader, composited through both
//! surface resolver paths (root inline glyphs and child-frame content),
//! then freed, with the model budget back at its baseline.
//!
//! Skips (passes) cleanly where no GPU adapter is available, as the other
//! offscreen tests do, unless `ROMACS_MODEL_REQUIRE_EVIDENCE` is set.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use romacs_display_protocol::frame_glyphs::{FrameGlyphBuffer, GlyphRowRole};
use romacs_display_protocol::model::{ModelMeshSpec, ModelView};
use romacs_display_protocol::types::{Color, DisplayWindowId, SurfaceId};
#[path = "support/offscreen.rs"]
mod offscreen;
use offscreen::{H, W, blank_frame, mapping_for, px, read_bgra, render_target};
use romacs_renderer_wgpu::model::{ModelStatus, ModelStore};
use romacs_renderer_wgpu::{WgpuGlyphAtlas, WgpuRenderer};

const MODEL: u32 = 5;

fn try_renderer() -> Option<WgpuRenderer> {
    let renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H)
        .ok()
        .filter(|_| romacs_renderer_wgpu::gpu_policy::test_gpu::draws_models());
    assert!(
        renderer.is_some() || std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
        "GPU evidence required but no headless wgpu adapter that draws models"
    );
    renderer
}

fn frame(with_model: bool) -> FrameGlyphBuffer {
    let mut frame = blank_frame();
    frame.background = Color::BLACK;
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    if with_model {
        frame_b.add_surface((SurfaceId::new(MODEL), romacs_display_protocol::SurfacePresentation::default()), (8.0, 8.0, frame_b.slot_row(8.0)), (32.0, 32.0), romacs_display_protocol::FaceId::new(0));
    }
    frame
}

fn target(r: &WgpuRenderer) -> (wgpu::Texture, wgpu::TextureView) {
    render_target(
        r, "model-journey-target", wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureUsages::empty(),
    )
}

fn pixel(r: &WgpuRenderer, texture: &wgpu::Texture, x: u32, y: u32) -> [u8; 4] {
    px(&read_bgra(r, texture, Duration::from_secs(10)), x, y)
}

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 200 && p[1] < 40 && p[2] < 40
}

fn is_black(p: [u8; 4]) -> bool {
    p[0] < 40 && p[1] < 40 && p[2] < 40
}

/// Root composite: the frame `frame(with_model)` drawn as a top-level frame.
fn render_root(
    r: &mut WgpuRenderer,
    atlas: &mut WgpuGlyphAtlas,
    with_model: bool,
) -> (wgpu::Texture, Option<HashSet<u32>>) {
    let (texture, view) = target(r);
    let frame = frame(with_model);
    atlas.set_current_frame_fonts(frame.font_bindings());
    // Collect references as a retained build does.
    r.collect_referenced_surfaces();
    r.render_frame_glyphs(
        &view,
        &frame,
        atlas,
        mapping_for(&frame, W, H),
        false,
    );
    (texture, r.take_drawn_surfaces())
}

/// Child composite: an empty root, then the model frame through the
/// child-frame content path at offset (16, 16).
fn render_child(
    r: &mut WgpuRenderer,
    atlas: &mut WgpuGlyphAtlas,
) -> (wgpu::Texture, Option<HashSet<u32>>) {
    let (texture, view) = target(r);
    let root = frame(false);
    atlas.set_current_frame_fonts(root.font_bindings());
    r.render_frame_glyphs(
        &view,
        &root,
        atlas,
        mapping_for(&root, W, H),
        false,
    );
    r.take_drawn_surfaces();
    r.collect_referenced_surfaces();
    let child = frame(true);
    r.render_frame_content(
        &view, &child, atlas, W, H, 16.0, 16.0, false, 0.0, None, 1.0,
    );
    (texture, r.take_drawn_surfaces())
}

#[test]
fn a_model_composites_through_both_resolvers_and_free_restores_the_budget() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut atlas = WgpuGlyphAtlas::new(r.device());
    let baseline = r.model_budget_used();

    let dir = std::env::temp_dir().join(format!("romacs-model-journey-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("quad.obj");
    std::fs::write(
        &path,
        b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n",
    )
    .unwrap();

    // Create through the store and its loader thread; the background shows
    // in the texture's corners (the quad covers only its centre).
    let mut store = ModelStore::new();
    store.create(
        MODEL,
        vec![ModelMeshSpec { path, sha256: None }],
        ModelView::default(),
        [1.0, 0.0, 0.0, 1.0],
        (32, 32),
    );
    // Still loading (the store moves on only when polled): both resolvers
    // reach the glyph and composite nothing for it. A raster built now
    // depends on the model without picturing it (SOL-REVIEW-2 MUST 3).
    assert_eq!(store.status(MODEL), Some(ModelStatus::Loading));
    let (texture, drawn) = render_root(&mut r, &mut atlas, true);
    assert_eq!(drawn, Some(HashSet::new()), "nothing to draw while loading");
    assert_eq!(
        r.take_referenced_surfaces(),
        HashSet::from([MODEL]),
        "the root resolver reached the loading model's glyph"
    );
    assert!(is_black(pixel(&r, &texture, 10, 10)), "no model pixels yet");
    let (texture, drawn) = render_child(&mut r, &mut atlas);
    assert!(!drawn.unwrap_or_default().contains(&MODEL));
    assert_eq!(
        r.take_referenced_surfaces(),
        HashSet::from([MODEL]),
        "the child resolver reached the loading model's glyph"
    );
    assert!(is_black(pixel(&r, &texture, 26, 26)));

    let deadline = Instant::now() + Duration::from_secs(20);
    while store.status(MODEL) == Some(ModelStatus::Loading) {
        assert!(Instant::now() < deadline, "the load never finished");
        std::thread::sleep(Duration::from_millis(5));
        store.poll_loads(Some(&mut r));
    }
    assert_eq!(store.status(MODEL), Some(ModelStatus::Ready));
    assert!(r.model_budget_used() > baseline, "the upload is accounted");
    store.render_dirty(&mut r);

    // Root inline composite (layer_media / draw_inline_surfaces).
    let (texture, drawn) = render_root(&mut r, &mut atlas, true);
    assert_eq!(drawn, Some(HashSet::from([MODEL])), "root resolver drew it");
    assert_eq!(r.take_referenced_surfaces(), HashSet::from([MODEL]));
    assert!(
        is_red(pixel(&r, &texture, 10, 10)),
        "model pixels in the glyph"
    );
    assert!(
        is_black(pixel(&r, &texture, 4, 4)),
        "frame outside the glyph"
    );

    // Child-frame content composite (content.rs inline surfaces).
    let (texture, drawn) = render_child(&mut r, &mut atlas);
    assert_eq!(
        drawn,
        Some(HashSet::from([MODEL])),
        "child resolver drew it"
    );
    assert!(
        is_red(pixel(&r, &texture, 26, 26)),
        "model pixels at the child offset"
    );
    assert!(
        is_black(pixel(&r, &texture, 10, 10)),
        "root left as cleared"
    );

    // Free: every reservation returns and nothing composites it any more.
    store.free(MODEL, Some(&mut r));
    assert_eq!(
        r.model_budget_used(),
        baseline,
        "budget back at its baseline"
    );
    let (texture, drawn) = render_root(&mut r, &mut atlas, true);
    assert_eq!(
        drawn,
        Some(HashSet::new()),
        "a freed model is not composited"
    );
    assert!(is_black(pixel(&r, &texture, 10, 10)));
    let (texture, drawn) = render_child(&mut r, &mut atlas);
    assert!(!drawn.unwrap_or_default().contains(&MODEL));
    assert!(is_black(pixel(&r, &texture, 26, 26)));
    std::fs::remove_dir_all(dir).unwrap();
}
