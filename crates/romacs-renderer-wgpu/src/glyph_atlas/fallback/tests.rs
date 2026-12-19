use romacs_display_protocol::FrameGlyphBuffer;
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{ResolvedFontAdvance, ResolvedFontId};
use romacs_display_protocol::types::FaceId;

use super::super::tests::{test_resolved_font, try_test_atlas};
use super::super::{RasterizeResult, WgpuGlyphAtlas};

fn draw(atlas: &mut WgpuGlyphAtlas, text: &str, face: &Face) -> Option<RasterizeResult> {
    atlas.rasterize_unpublished_text(text, Some(face), false)
}

/// Opening a font resolver lists the platform catalog: neither the atlas,
/// nor its first frame, nor text its exact face draws may pay for it.
#[test]
fn text_in_an_exact_face_never_opens_the_fallback() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    assert!(!atlas.fallback.is_open(), "a new atlas and its first frame open no resolver");
    let id = ResolvedFontId(611);
    let mut frame = FrameGlyphBuffer::default();
    frame.fonts.insert(id, test_resolved_font(id, "M PLUS 1 Code", 12.0, 8.0, ResolvedFontAdvance::default()));
    let mut face = Face::new(FaceId::new(0));
    face.font_size = 16.0;
    face.default_resolved_font_id = Some(id);
    frame.faces.insert(FaceId::new(0), face.clone());
    atlas.set_current_frame_fonts(frame.font_bindings());

    assert!(draw(&mut atlas, "fi", &face).is_some(), "exact text draws");
    assert!(!atlas.fallback.is_open(), "exact text must not open the fallback resolver");
    assert_eq!(atlas.unresolved_face_text_total(), 0);
}

/// A face layout published no font for draws through the fallback, which
/// splits mixed scripts into runs of the fonts covering them and returns one
/// raster spanning the whole text.
#[test]
fn a_miss_draws_mixed_scripts_in_one_raster() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let mut face = Face::new(FaceId::new(3));
    face.font_family = "monospace".to_owned();
    face.font_size = 16.0;
    let latin = draw(&mut atlas, "A", &face).expect("the fallback draws Latin text");
    assert!(atlas.fallback.is_open(), "the first miss opens the resolver");
    let mixed = draw(&mut atlas, "A\u{4F60}", &face).expect("the fallback draws mixed-script text");
    assert!(
        mixed.advance_width > latin.advance_width,
        "the CJK run adds its advance: {} vs {}",
        mixed.advance_width,
        latin.advance_width
    );
    assert_eq!(atlas.unresolved_face_text_total(), 2, "each miss is counted");
}
