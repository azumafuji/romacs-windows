//! Document surfaces on a real headless device (skipped without one), and
//! the pure quad geometry without one.

use super::*;
use crate::document::{PlacedPage, Tint};
use crate::renderer::models::tests::read_texture;

const KEY: PageKey = PageKey {
    page: 0,
    width: 4,
    invert: false,
};
const BLUE: [f32; 3] = [0.0, 0.0, 1.0];
const WHITE: [f32; 3] = [1.0, 1.0, 1.0];

/// A headless renderer, or `None` to skip; `ROMACS_MODEL_REQUIRE_EVIDENCE=1`
/// makes a missing adapter a failure, as the model tests do.
fn try_renderer() -> Option<WgpuRenderer> {
    let renderer = crate::gpu_policy::test_gpu::renderer(64, 64).ok();
    assert!(
        renderer.is_some() || std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
        "GPU evidence required but no headless wgpu adapter"
    );
    renderer
}

fn solid_page(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat((width * height) as usize)
}

/// The pixel at (x, y) of surface `id`'s target, as the composite samples it.
fn pixel(r: &WgpuRenderer, id: u32, x: u32, y: u32) -> [u8; 4] {
    let texture = &r.caches.surface.get(id).unwrap().texture;
    let bytes = read_texture(r, texture);
    let at = ((y * texture.width() + x) * 4) as usize;
    bytes[at..at + 4].try_into().unwrap()
}

fn page_draw(background: [f32; 3], rect: [f32; 4], tints: Vec<Tint>) -> DocumentDraw {
    DocumentDraw {
        background,
        pages: vec![PlacedPage { key: KEY, rect }],
        tints,
    }
}

#[test]
fn a_document_quad_maps_device_pixels_to_clip_space() {
    let vertices = quad([0.0, 0.0, 8.0, 4.0], (8, 4), [0.0; 4]);
    let corner = |position, tex_coords| GlyphVertex { position, tex_coords, color: [0.0; 4] };
    let a = corner([-1.0, 1.0], [0.0, 0.0]);
    let b = corner([1.0, 1.0], [1.0, 0.0]);
    let c = corner([1.0, -1.0], [1.0, 1.0]);
    let d = corner([-1.0, -1.0], [0.0, 1.0]);
    assert_eq!(vertices, [a, b, c, a, c, d]);
    let [centre, ..] = quad([4.0, 2.0, 8.0, 4.0], (8, 4), [0.0; 4]);
    assert_eq!(centre.position.map(f32::to_bits), [0.0f32, 0.0].map(f32::to_bits));
}

#[test]
fn a_document_page_must_be_whole_rgba8() {
    assert!(page_refusal(4, 2, 32, 16).is_none());
    assert!(page_refusal(4, 2, 31, 16).is_some());
    assert!(page_refusal(0, 2, 0, 16).is_some());
    assert!(page_refusal(17, 1, 68, 16).is_some());
}

#[test]
fn a_document_target_is_installed_at_its_logical_and_device_sizes() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    assert_eq!(r.document_target(7, (20, 10), 2.0), Ok((40, 20)));
    assert_eq!(r.caches.surface.sizes(7), Some(((20, 10), (40, 20))));
    let max = r.device.limits().max_texture_dimension_2d;
    // One pixel high, so the edge-sized texture stays small.
    assert_eq!(
        r.document_target(7, (max, 1), 2.0),
        Ok((max, 1)),
        "clamped to the device"
    );
    assert_eq!(r.caches.surface.sizes(7), Some(((max, 1), (max, 1))));
    r.document_free(7);
}

#[test]
fn a_document_page_draws_at_its_rect_over_the_background() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    r.document_target(3, (8, 4), 1.0).unwrap();
    let red = solid_page(4, 2, [255, 0, 0, 255]);
    r.document_page_upload(3, KEY, 4, 2, &red).unwrap();
    r.document_draw(3, &page_draw(BLUE, [2.0, 1.0, 6.0, 3.0], vec![]))
        .unwrap();
    for (x, y) in [(2, 1), (5, 1), (2, 2), (5, 2)] {
        assert_eq!(pixel(&r, 3, x, y), [255, 0, 0, 255], "page at ({x}, {y})");
    }
    for (x, y) in [(0, 0), (1, 1), (6, 1), (3, 0), (3, 3), (7, 3)] {
        assert_eq!(
            pixel(&r, 3, x, y),
            [0, 0, 255, 255],
            "background at ({x}, {y})"
        );
    }
    r.document_free(3);
}

/// Half-alpha yellow over a white page blends in linear light (the target
/// is sRGB): blue is 0.5 linear, which encodes as sRGB 0.735, byte 188.
#[test]
fn a_document_tint_blends_over_the_page() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    r.document_target(4, (8, 4), 1.0).unwrap();
    let white = solid_page(4, 2, [255, 255, 255, 255]);
    r.document_page_upload(4, KEY, 4, 2, &white).unwrap();
    let tint = Tint {
        rect: [0.0, 0.0, 4.0, 4.0],
        color: [1.0, 1.0, 0.0, 0.5],
    };
    let draw = page_draw(BLUE, [0.0, 0.0, 8.0, 4.0], vec![tint]);
    r.document_draw(4, &draw).unwrap();
    let [red, green, blue, alpha] = pixel(&r, 4, 1, 1);
    assert_eq!((red, green, alpha), (255, 255, 255), "opaque yellow-ish");
    assert!(blue.abs_diff(188) <= 2, "blue {blue}, expected about 188");
    assert_eq!(pixel(&r, 4, 6, 1), [255, 255, 255, 255], "untinted page");
    r.document_free(4);
}

#[test]
fn a_document_draw_leaves_out_missing_pages() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    r.document_target(5, (8, 4), 1.0).unwrap();
    let red = solid_page(4, 2, [255, 0, 0, 255]);
    r.document_page_upload(5, KEY, 4, 2, &red).unwrap();
    r.document_page_drop(5, KEY);
    r.document_page_drop(5, KEY);
    r.document_draw(5, &page_draw(WHITE, [0.0, 0.0, 8.0, 4.0], vec![]))
        .unwrap();
    assert_eq!(pixel(&r, 5, 3, 2), [255, 255, 255, 255]);
    assert!(r.document_page_upload(5, KEY, 4, 2, &red[1..]).is_err());
    assert!(r.document_page_upload(99, KEY, 4, 2, &red).is_err());
    r.document_free(5);
}

#[test]
fn a_resized_document_keeps_its_pages_and_draws() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    r.document_target(6, (8, 4), 1.0).unwrap();
    let red = solid_page(4, 2, [255, 0, 0, 255]);
    r.document_page_upload(6, KEY, 4, 2, &red).unwrap();
    assert_eq!(r.document_target(6, (8, 4), 2.0), Ok((16, 8)));
    assert_eq!(r.caches.surface.sizes(6), Some(((8, 4), (16, 8))));
    r.document_draw(6, &page_draw(BLUE, [8.0, 0.0, 16.0, 8.0], vec![]))
        .unwrap();
    assert_eq!(pixel(&r, 6, 12, 4), [255, 0, 0, 255]);
    assert_eq!(pixel(&r, 6, 3, 4), [0, 0, 255, 255]);
    // Same device size, new logical size: the entry follows.
    assert_eq!(r.document_target(6, (16, 8), 1.0), Ok((16, 8)));
    assert_eq!(r.caches.surface.sizes(6), Some(((16, 8), (16, 8))));
    r.document_draw(6, &page_draw(BLUE, [8.0, 0.0, 16.0, 8.0], vec![]))
        .unwrap();
    assert_eq!(pixel(&r, 6, 12, 4), [255, 0, 0, 255]);
    r.document_free(6);
}

#[test]
fn a_freed_document_leaves_the_surface_cache() {
    let Some(mut r) = try_renderer() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    r.document_target(8, (8, 4), 1.0).unwrap();
    assert!(r.caches.surface.get(8).is_some());
    r.document_free(8);
    assert!(r.caches.surface.get(8).is_none());
    r.document_free(8);
    assert!(
        r.document_draw(8, &page_draw(WHITE, [0.0; 4], vec![]))
            .is_err()
    );
}
