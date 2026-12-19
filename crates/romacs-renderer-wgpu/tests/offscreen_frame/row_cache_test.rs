//! The root glyph pass drawn from rows kept across frames equals it drawn
//! whole and drawn from rows kept for no frame before it, byte for byte:
//! at whole and fractional scales, with no seam between rows that moved,
//! and a frame that repeats the last one drawn, its surface's pixels new,
//! tessellates nothing.
use super::*;
use romacs_display_protocol::SurfaceId;
use romacs_display_protocol::call_count;
use romacs_renderer_wgpu::{RowCache, cost};

/// What the rows path did for one frame: rows tessellated, rows reused,
/// frames replayed, bytes uploaded, glyphs read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Drawn {
    pub(super) tessellated: u64,
    pub(super) reused: u64,
    pub(super) replayed: u64,
    pub(super) uploaded: u64,
    pub(super) walked: u64,
}

/// FRAME at SCALE through ROWS onto a new texture; what that did, and the pixels.
fn through_rows(h: &mut Harness, rows: &mut RowCache, frame: &FrameGlyphBuffer, scale: f32, visible: bool) -> (Drawn, Vec<u8>) {
    let counts = || [cost::ROWS_TESSELLATED, cost::ROWS_REUSED, cost::ROOT_REPLAYS, cost::BYTES_UPLOADED, cost::GLYPHS_WALKED].map(call_count::of);
    let mapping = mapping_for_scale(frame, W, H, scale);
    let (texture, view) = make_tex(&h.renderer, "through-rows");
    let before = counts();
    h.renderer.render_frame_rows(&view, frame, &mut h.atlas, rows, mapping, visible);
    let after = counts();
    let drawn = Drawn { tessellated: after[0] - before[0], reused: after[1] - before[1], replayed: after[2] - before[2], uploaded: after[3] - before[3],
                         walked: after[4] - before[4] };
    (drawn, read_tex(&h.renderer, &texture))
}

/// FRAME at SCALE drawn whole.
pub(super) fn whole(h: &mut Harness, frame: &FrameGlyphBuffer, scale: f32, visible: bool) -> Vec<u8> {
    let mapping = mapping_for_scale(frame, W, H, scale);
    let (texture, view) = make_tex(&h.renderer, "whole");
    h.renderer.render_frame_glyphs(&view, frame, &mut h.atlas, mapping, visible);
    read_tex(&h.renderer, &texture)
}

/// Where A and B differ, as pixel coordinates.
fn differing(a: &[u8], b: &[u8]) -> Vec<(u32, u32)> {
    (0..W * H).filter(|&i| a[i as usize * 4..i as usize * 4 + 4] != b[i as usize * 4..i as usize * 4 + 4]).map(|i| (i % W, i / W)).collect()
}

/// FRAME at SCALE through ROWS, kept across the frames before it, equals it
/// drawn whole and through rows kept for no frame before, byte for byte;
/// what the kept rows did.
pub(super) fn rows_equal_whole(h: &mut Harness, rows: &mut RowCache, frame: &FrameGlyphBuffer, scale: f32, visible: bool, label: &str) -> Drawn {
    h.atlas.set_current_frame_fonts(frame.font_bindings());
    let whole = whole(h, frame, scale, visible);
    let (drawn, kept) = through_rows(h, rows, frame, scale, visible);
    let (_, fresh) = through_rows(h, &mut RowCache::default(), frame, scale, visible);
    let kept_off = differing(&whole, &kept);
    assert!(kept_off.is_empty(), "{label} at {scale}, {drawn:?}: {} pixels differ from whole, at {kept_off:?}", kept_off.len());
    let fresh_off = differing(&fresh, &kept);
    assert!(fresh_off.is_empty(), "{label} at {scale}: {} pixels differ from fresh rows, at {fresh_off:?}", fresh_off.len());
    drawn
}

const BG: Color = Color::rgb(0.0, 0.0, 0.0);
const BAND: Color = Color::rgb(0.8, 0.1, 0.1);
const SURFACE: u32 = 9;

/// Bands TALL logical pixels each from FIRST down, each a full-width
/// stretch with a character, numbered from FIRST; with a surface at the
/// top left when SURFACE is set, and IDENTITY as its layout identity.
fn band_frame(scale: f32, tall: f32, first: usize, identity: u64, surface: bool) -> FrameGlyphBuffer {
    let (width, height) = (px::of(W) / scale, px::of(H) / scale);
    let mut frame = FrameGlyphBuffer::with_size(width, height);
    (frame.char_width, frame.char_height) = (6.0, tall);
    frame.background = BG;
    frame.layout_identity = identity;
    frame.set_face_with_font(FaceId::new(0), Color::WHITE, Some(BAND), "monospace", 400, false, 10.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    let mut y = 0.0;
    for at in first.. {
        if y + tall > height {
            break;
        }
        let ch = char::from(b'a' + u8::try_from(at % 26).unwrap_or(0));
        frame_b.add_char(ch, (0.0, y, frame_b.slot_row(y)), (6.0, tall, tall * 0.75), FaceId::new(0), BoxVerticalEdges::Both);
        frame_b.add_stretch((6.0, y, frame_b.slot_row(y)), (width - 6.0, tall), BAND, FaceId::new(0), romacs_display_protocol::frame_glyphs::StretchLook::default());
        y += tall;
    }
    if surface {
        frame_b.add_surface((SurfaceId::new(SURFACE), romacs_display_protocol::SurfacePresentation::default()), (20.0, 0.0, frame_b.slot_row(0.0)), (8.0, 8.0), FaceId::new(0));
    }
    frame
}

#[test]
fn rows_kept_across_scrolls_equal_fresh_rows_at_fractional_scales() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    for scale in [1.25, 1.5] {
        h.renderer.set_scale_factor(scale);
        let mut rows = RowCache::default();
        let mut reused = 0;
        for first in [0, 0, 1, 2, 6, 5, 4, 0] {
            reused += rows_equal_whole(&mut h, &mut rows, &band_frame(scale, 7.0, first, 0, false), scale, false, "bands").reused;
        }
        assert!(reused > 0, "at {scale}, rows that scrolled are reused");
    }
}

#[test]
fn rows_moved_at_a_fractional_scale_leave_no_seam() {
    // Bands seven tall at 1.25 end on no whole device pixel; scrolled, each
    // is drawn from where it was kept: no frame background shows between.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let scale = 1.25;
    h.renderer.set_scale_factor(scale);
    let mut rows = RowCache::default();
    for first in [0, 1, 4, 3] {
        let frame = band_frame(scale, 7.0, first, 0, false);
        h.atlas.set_current_frame_fonts(frame.font_bindings());
        let (_, pixels) = through_rows(&mut h, &mut rows, &frame, scale, false);
        // Seven bands seven tall cover 49 logical rows, device rows 0..61;
        // column 60 is stretch only.
        let bottom = 61;
        let seams: Vec<u32> = (0..bottom).filter(|&y| px(&pixels, 60, y)[..3] == [0, 0, 0]).collect();
        assert!(seams.is_empty(), "scroll to {first}: frame background between bands at rows {seams:?}");
    }
}

/// Write COLOUR, in the texture's BGRA order, into every pixel of the 8x8 surface TEXTURE.
fn paint_surface(h: &Harness, texture: &wgpu::Texture, colour: [u8; 4]) {
    let pixels: Vec<u8> = colour.repeat(64);
    h.renderer.queue().write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        &pixels,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(32), rows_per_image: Some(8) },
        wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 1 },
    );
}

#[test]
fn a_frame_that_repeats_the_last_replays_it_with_its_surface_s_new_pixels() {
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let texture = romacs_renderer_wgpu::renderer::external_surfaces::texture(h.renderer.device(), (8, 8), wgpu::TextureFormat::Bgra8UnormSrgb);
    paint_surface(&h, &texture, [0, 0, 255, 255]);
    h.renderer.install_external_surface(SURFACE, texture.clone()).expect("installed");
    let frame = band_frame(1.0, 8.0, 0, 7, true);
    let mut rows = RowCache::default();
    let first = rows_equal_whole(&mut h, &mut rows, &frame, 1.0, false, "first");
    assert_eq!(first.replayed, 0, "nothing to replay");
    let (drawn, blue) = {
        paint_surface(&h, &texture, [255, 0, 0, 255]);
        h.renderer.external_surface_written(SURFACE);
        through_rows(&mut h, &mut rows, &frame, 1.0, false)
    };
    assert_eq!((drawn.tessellated, drawn.reused, drawn.replayed), (0, 0, 1), "the same frame again replays");
    let expected = whole(&mut h, &frame, 1.0, false);
    assert!(differing(&expected, &blue).is_empty(), "the replay shows the surface's new pixels");
    assert_eq!(px(&blue, 22, 2)[..3], [0, 0, 255], "the surface is blue");
    let moved = band_frame(1.0, 8.0, 1, 8, true);
    let scrolled = rows_equal_whole(&mut h, &mut rows, &moved, 1.0, false, "scrolled");
    assert_eq!((scrolled.replayed, scrolled.tessellated), (0, 1), "a scroll by a row tessellates the row that entered");
}

#[test]
fn rows_kept_under_another_frame_background_equal_it_drawn_whole() {
    // The same glyphs and faces, the frame's background and its opacity
    // changed: what the kept rows draw from them follows.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut rows = RowCache::default();
    let frame = band_frame(1.0, 8.0, 0, 0, false);
    rows_equal_whole(&mut h, &mut rows, &frame, 1.0, false, "opaque");
    let mut translucent = frame.clone();
    (translucent.background, translucent.background_alpha) = (Color::rgb(0.2, 0.3, 0.4), 0.9);
    rows_equal_whole(&mut h, &mut rows, &translucent, 1.0, false, "translucent");
    rows_equal_whole(&mut h, &mut rows, &frame, 1.0, false, "opaque again");
}

#[test]
fn a_row_scrolled_above_the_frame_at_one_and_a_half_equals_it_drawn_whole() {
    // A row 14 tall from -13, its baseline at -1: -1.5 device pixels, a
    // negative half, drawn from its origin at -14 as from the frame's.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let scale = 1.5;
    h.renderer.set_scale_factor(scale);
    let mut frame = band_frame(scale, 14.0, 0, 0, false);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(2), GlyphRowRole::Text, None);
    for (col, ch) in "gjpqy".chars().enumerate() {
        let x = 10.0 + 6.0 * f32::from(u8::try_from(col).unwrap_or(0));
        frame_b.add_char(ch, (x, -13.0, frame_b.slot_row(-13.0)), (6.0, 14.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
    }
    let mut rows = RowCache::default();
    rows_equal_whole(&mut h, &mut rows, &frame, scale, false, "scrolled above");
    rows_equal_whole(&mut h, &mut rows, &frame, scale, false, "kept");
}

#[test]
fn rows_kept_through_many_replays_are_drawn_again_after_them() {
    // Replays draw no rows and age none: a row scrolled out just before
    // more replays than a row is kept idle comes back from the cache.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut rows = RowCache::default();
    rows_equal_whole(&mut h, &mut rows, &band_frame(1.0, 8.0, 0, 7, false), 1.0, false, "first");
    let scrolled = band_frame(1.0, 8.0, 1, 8, false);
    rows_equal_whole(&mut h, &mut rows, &scrolled, 1.0, false, "scrolled");
    for _ in 0..70 {
        assert_eq!(through_rows(&mut h, &mut rows, &scrolled, 1.0, false).0.replayed, 1, "the same frame replays");
    }
    rows_equal_whole(&mut h, &mut rows, &band_frame(1.0, 8.0, 2, 9, false), 1.0, false, "scrolled again");
    let back = rows_equal_whole(&mut h, &mut rows, &band_frame(1.0, 8.0, 0, 10, false), 1.0, false, "back at the start");
    assert_eq!(back.tessellated, 0, "every row is kept");
}

#[test]
fn a_replayed_frame_uploads_none_of_its_rows_rectangles() {
    // Bands of a stretch each: their backgrounds are uploaded once, when
    // the frame is assembled, and drawn from there by every repeat.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut rows = RowCache::default();
    let frame = band_frame(1.0, 8.0, 0, 7, false);
    let first = rows_equal_whole(&mut h, &mut rows, &frame, 1.0, false, "first");
    let (replay, pixels) = through_rows(&mut h, &mut rows, &frame, 1.0, false);
    let (again, _) = through_rows(&mut h, &mut rows, &frame, 1.0, false);
    eprintln!("bytes uploaded: assembled {}, replayed {}, {}", first.uploaded, replay.uploaded, again.uploaded);
    assert_eq!((replay.replayed, again.replayed), (1, 1), "the same frame replays");
    assert!(replay.uploaded < first.uploaded, "a replay uploads less than its assembly: {replay:?} / {first:?}");
    assert_eq!(replay.uploaded, again.uploaded, "every replay uploads alike");
    assert!(differing(&whole(&mut h, &frame, 1.0, false), &pixels).is_empty(), "the replay draws the frame");
}

#[test]
fn frames_drawn_in_one_submission_each_draw_their_own_rows() {
    // Uploads within one frame submission all land before it: a frame
    // assembled after one replayed or assembled in it puts its layers after
    // theirs, which their passes still read.
    let Some(mut h) = try_harness() else {
        eprintln!("SKIP: no GPU adapter");
        return;
    };
    let mut rows = RowCache::default();
    let (one, two) = (band_frame(1.0, 8.0, 0, 7, false), band_frame(1.0, 6.0, 3, 8, false));
    h.atlas.set_current_frame_fonts(one.font_bindings());
    through_rows(&mut h, &mut rows, &one, 1.0, false);
    let targets = [(&one, "replayed"), (&two, "assembled after a replay"), (&one, "assembled after an assembly")]
        .map(|(frame, label)| (frame, label, make_tex(&h.renderer, label)));
    h.renderer.begin_frame_submission();
    for (frame, _, (_, view)) in &targets {
        h.renderer.render_frame_rows(view, frame, &mut h.atlas, &mut rows, mapping_for_scale(frame, W, H, 1.0), false);
    }
    h.renderer.finish_frame_submission();
    for (frame, label, (texture, _)) in &targets {
        let drawn = read_tex(&h.renderer, texture);
        assert!(differing(&whole(&mut h, frame, 1.0, false), &drawn).is_empty(), "the frame {label} draws its own rows");
    }
}
