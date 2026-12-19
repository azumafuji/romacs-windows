use super::*;

const GLYPH: (f32, f32, f32, f32) = (10.0, 20.0, 100.0, 50.0);

fn pres(fit: SurfaceFit) -> SurfacePresentation { SurfacePresentation { fit, ..SurfacePresentation::default() } }

/// A placement as `[x, y, w, h, u0, v0, u1, v1]`.
fn parts(placement: SurfacePlacement) -> [f32; 8] {
    let (r, (u0, v0, u1, v1)) = (placement.rect, placement.uv);
    [r.x, r.y, r.width, r.height, u0, v0, u1, v1]
}

fn assert_close(got: Option<SurfacePlacement>, want: [f32; 8]) {
    let got = parts(got.expect("a placement"));
    assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4), "got {got:?}, want {want:?}");
}

fn native(texture: (u32, u32), scale: f32) -> Option<SurfacePlacement> {
    surface_place(pres(SurfaceFit::Native), SurfaceFit::Fill, GLYPH, texture, scale)
}

/// A shader, document or model surface (default Fill) spans its glyph.
#[test]
fn fill_spans_the_glyph() {
    assert_close(surface_place(SurfacePresentation::default(), SurfaceFit::Fill, GLYPH, (7, 3), 1.0), [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
    assert_close(surface_place(pres(SurfaceFit::Fill), SurfaceFit::Native, GLYPH, (7, 3), 2.0), [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
}

/// `:fit` omitted takes the surface's own fit: an external one is native.
#[test]
fn default_takes_the_surface_fit() {
    let got = surface_place(SurfacePresentation::default(), SurfaceFit::Native, GLYPH, (200, 100), 1.0);
    assert_close(got, [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 0.5, 0.5]);
}

/// A texture larger than its glyph shows its top-left, 1:1.
#[test]
fn native_crops_a_larger_texture_from_its_top_left() {
    assert_close(native((200, 100), 1.0), [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 0.5, 0.5]);
}

/// A texture smaller than its glyph draws short, 1:1, not stretched.
#[test]
fn native_draws_a_smaller_texture_short() {
    assert_close(native((50, 25), 1.0), [10.0, 20.0, 50.0, 25.0, 0.0, 0.0, 1.0, 1.0]);
}

/// At scale 2 a texture of twice the glyph's logical size spans it.
#[test]
fn native_counts_device_pixels() {
    assert_close(native((200, 100), 2.0), [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
    assert_close(native((100, 50), 2.0), [10.0, 20.0, 50.0, 25.0, 0.0, 0.0, 1.0, 1.0]);
}

/// At a fractional scale a texture within one device pixel of the glyph
/// spans it exactly: no seam, whole UVs. One past it crops.
#[test]
fn native_absorbs_a_rounded_device_size() {
    assert_close(native((125, 63), 1.25), [10.0, 20.0, 100.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
    let beyond = parts(native((127, 63), 1.25).expect("a placement"));
    assert!(beyond[6] < 1.0, "a texture past the tolerance crops: {beyond:?}");
}

/// A wide texture in a taller box is letterboxed top and bottom.
#[test]
fn contain_letterboxes_a_wide_texture() {
    let got = surface_place(pres(SurfaceFit::Contain), SurfaceFit::Native, GLYPH, (400, 100), 1.0);
    assert_close(got, [10.0, 32.5, 100.0, 25.0, 0.0, 0.0, 1.0, 1.0]);
}

/// A tall texture is pillarboxed left and right.
#[test]
fn contain_pillarboxes_a_tall_texture() {
    let got = surface_place(pres(SurfaceFit::Contain), SurfaceFit::Native, GLYPH, (100, 200), 1.0);
    assert_close(got, [47.5, 20.0, 25.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
}

/// `:aspect` overrides the texture's: a 256x224 console picture shown 4:3.
#[test]
fn contain_keeps_an_asked_aspect() {
    let asked = SurfacePresentation { fit: SurfaceFit::Contain, aspect: Some(4.0 / 3.0), ..SurfacePresentation::default() };
    let got = surface_place(asked, SurfaceFit::Native, GLYPH, (256, 224), 1.0);
    assert_close(got, [(100.0 - 50.0 * 4.0 / 3.0) / 2.0 + 10.0, 20.0, 50.0 * 4.0 / 3.0, 50.0, 0.0, 0.0, 1.0, 1.0]);
    let unusable = SurfacePresentation { aspect: Some(f32::NAN), ..asked };
    let got = surface_place(unusable, SurfaceFit::Native, GLYPH, (400, 100), 1.0);
    assert_close(got, [10.0, 32.5, 100.0, 25.0, 0.0, 0.0, 1.0, 1.0]);
}

/// Contain is in logical pixels: the scale does not move it.
#[test]
fn contain_ignores_the_scale() {
    let one = surface_place(pres(SurfaceFit::Contain), SurfaceFit::Native, GLYPH, (400, 100), 1.0);
    let two = surface_place(pres(SurfaceFit::Contain), SurfaceFit::Native, GLYPH, (800, 200), 2.0);
    assert_eq!(one, two);
}

/// An empty glyph or texture draws nothing.
#[test]
fn nothing_draws_empty() {
    assert!(surface_place(pres(SurfaceFit::Fill), SurfaceFit::Fill, (10.0, 20.0, 0.0, 50.0), (8, 8), 1.0).is_none());
    assert!(native((0, 8), 1.0).is_none());
    assert!(surface_place(pres(SurfaceFit::Contain), SurfaceFit::Fill, GLYPH, (8, 0), 1.0).is_none());
}

/// A clip on all four edges trims the place and the texture part together.
#[test]
fn a_clip_trims_place_and_texture() {
    let clip = Rect { x: 20.0, y: 30.0, width: 60.0, height: 20.0 };
    assert_close(surface_clip(native((200, 100), 1.0).expect("placed"), Some(&clip)), [20.0, 30.0, 60.0, 20.0, 0.05, 0.1, 0.35, 0.3]);
    let fill = surface_place(pres(SurfaceFit::Fill), SurfaceFit::Fill, GLYPH, (8, 8), 1.0).expect("placed");
    assert_close(surface_clip(fill, Some(&clip)), [20.0, 30.0, 60.0, 20.0, 0.1, 0.2, 0.7, 0.6]);
}

/// A clip meets only the drawn part of a short texture; one beside it, or
/// missing the glyph, leaves nothing.
#[test]
fn a_clip_meets_only_the_drawn_part() {
    let short = native((50, 25), 1.0).expect("placed");
    let wide = Rect { x: 0.0, y: 0.0, width: 500.0, height: 500.0 };
    assert_close(surface_clip(short, Some(&wide)), [10.0, 20.0, 50.0, 25.0, 0.0, 0.0, 1.0, 1.0]);
    assert!(surface_clip(short, Some(&Rect { x: 70.0, y: 20.0, width: 40.0, height: 50.0 })).is_none());
    assert!(surface_clip(short, Some(&Rect { x: 200.0, y: 0.0, width: 10.0, height: 10.0 })).is_none());
}

/// A pointer maps to the texture point drawn under it, clipped or not; a
/// letterbox bar and a cropped-away edge hit nothing.
#[test]
fn hit_uv_round_trips_the_draw() {
    let contain = surface_place(pres(SurfaceFit::Contain), SurfaceFit::Native, GLYPH, (400, 100), 1.0).expect("placed");
    assert_eq!(surface_hit_uv(contain, 10.0, 32.5), Some((0.0, 0.0)));
    let (u, v) = surface_hit_uv(contain, 60.0, 45.0).expect("inside");
    assert!((u - 0.5).abs() < 1e-5 && (v - 0.5).abs() < 1e-5);
    assert_eq!(surface_hit_uv(contain, 60.0, 25.0), None, "the bar above");
    assert_eq!(surface_hit_uv(contain, 60.0, 60.0), None, "the bar below");
    let cropped = native((200, 100), 1.0).expect("placed");
    let clipped = surface_clip(cropped, Some(&Rect { x: 20.0, y: 30.0, width: 60.0, height: 20.0 })).expect("clipped");
    for (px, py) in [(25.0, 35.0), (79.0, 49.0)] {
        let (a, b) = (surface_hit_uv(cropped, px, py).expect("in"), surface_hit_uv(clipped, px, py).expect("in"));
        assert!((a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5, "{a:?} {b:?}");
    }
    assert_eq!(surface_hit_uv(clipped, 15.0, 35.0), None);
    let (u, v) = surface_hit_uv(cropped, 60.0, 45.0).expect("in");
    assert!((u * 200.0 - 50.0).abs() < 1e-3 && (v * 100.0 - 25.0).abs() < 1e-3, "device pixels from the top-left");
}

/// Presentations compare bit for bit, NaN aspects too.
#[test]
fn presentations_compare_by_bits() {
    let nan = SurfacePresentation { aspect: Some(f32::NAN), ..SurfacePresentation::default() };
    assert_eq!(nan, nan);
    assert_ne!(nan, SurfacePresentation::default());
}
