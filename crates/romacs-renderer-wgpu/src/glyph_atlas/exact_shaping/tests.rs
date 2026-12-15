use super::*;
use crate::font_materializer::{ExactFaceCache, read_outline_source};
use romacs_display_protocol::font::{
    FontBackendKind, FontMemoryAsset, FontOutlineAsset, ResolvedFontId,
    ResolvedFontIdentity,
};
use romacs_display_protocol::types::Px;
use std::sync::Arc;

fn memory_font(bytes: Arc<Vec<u8>>, key: &str) -> (ExactFace, ResolvedFont) {
    let identity = ResolvedFontIdentity::from_memory(FontBackendKind::Fontconfig, key.to_owned(), 0, None);
    let asset = FontOutlineAsset::Memory(FontMemoryAsset::new(key, bytes, 0).expect("fixture"));
    let face = ExactFaceCache::new().load(&asset).expect("open fixture").clone();
    let font = super::super::tests::fixture_font(ResolvedFontId(1), "Fixture", identity, asset);
    (face, font)
}

fn spleen() -> (ExactFace, ResolvedFont) {
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let bytes = read_outline_source(&path.to_string_lossy(), 0).expect("decode").bytes;
    memory_font(bytes, "test:spleen")
}

#[test]
fn shaped_glyphs_advance_along_the_run_in_logical_pixels() {
    let (face, font) = spleen();
    let glyphs = shape_in_exact_face(&face, &font, "AB", 16.0, None).expect("shape");
    assert_eq!(glyphs.len(), 2);
    assert_eq!(Px(glyphs[0].x), Px(0.0));
    assert_eq!(Px(glyphs[1].x), Px(glyphs[0].x_advance), "the pen moves by the advance");
    assert_eq!((glyphs[0].cluster_start, glyphs[0].cluster_end), (0, 1));
    assert_eq!((glyphs[1].cluster_start, glyphs[1].cluster_end), (1, 2));
    assert_eq!(
        glyphs[0].glyph_id.as_u16(),
        Some(face.swash().charmap().map('A')),
        "an isolated letter shapes to its cmap glyph"
    );
}

#[test]
fn a_cluster_the_face_cannot_cover_is_left_to_the_fallback() {
    let (face, font) = spleen();
    assert!(shape_in_exact_face(&face, &font, "\u{1F347}", 16.0, None).is_none());
}

#[test]
fn a_zwj_sequence_shapes_to_the_emoji_face_ligature() {
    let bytes = Arc::new(std::fs::read(romacs_test_fonts::noto_color_emoji_colrv1()).expect("fixture"));
    let (face, font) = memory_font(bytes, "test:emoji");
    // WOMAN, ZWJ, PERSONAL COMPUTER: one technologist glyph.
    let glyphs = shape_in_exact_face(&face, &font, "\u{1F469}\u{200D}\u{1F4BB}", 16.0, None).expect("shape");
    assert_eq!(glyphs.len(), 1, "the sequence ligates");
    assert_eq!((glyphs[0].cluster_start, glyphs[0].cluster_end), (0, 11));
}

#[test]
fn a_sequence_with_a_variation_selector_shapes_to_one_glyph() {
    let bytes = Arc::new(std::fs::read(romacs_test_fonts::noto_color_emoji_colrv1()).expect("fixture"));
    let (face, font) = memory_font(bytes, "test:emoji");
    // WOMAN, ZWJ, HEAVY BLACK HEART, VS16, ZWJ, WOMAN: one couple glyph.
    let kiss = "\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F469}";
    let glyphs = shape_in_exact_face(&face, &font, kiss, 16.0, Some(harfrust::Direction::LeftToRight)).expect("shape");
    assert_eq!(glyphs.len(), 1, "the sequence ligates");
}

/// A run's direction comes from the bidi pass, not a guess from its script:
/// left-to-right letters given a right-to-left direction come out reversed.
#[test]
fn an_explicit_direction_orders_the_glyphs() {
    let (face, font) = spleen();
    let ltr = shape_in_exact_face(&face, &font, "AB", 16.0, Some(harfrust::Direction::LeftToRight)).expect("shape");
    let rtl = shape_in_exact_face(&face, &font, "AB", 16.0, Some(harfrust::Direction::RightToLeft)).expect("shape");
    assert_eq!(ltr.iter().map(|glyph| glyph.cluster_start).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(rtl.iter().map(|glyph| glyph.cluster_start).collect::<Vec<_>>(), [1, 0]);
}

#[test]
fn a_keycap_shapes_to_one_glyph_in_the_emoji_face() {
    let bytes = Arc::new(std::fs::read(romacs_test_fonts::noto_color_emoji_colrv1()).expect("fixture"));
    let (face, font) = memory_font(bytes, "test:emoji");
    let glyphs = shape_in_exact_face(&face, &font, "1\u{FE0F}\u{20E3}", 16.0, Some(harfrust::Direction::LeftToRight))
        .expect("shape");
    assert_eq!(glyphs.len(), 1, "the keycap ligates");
}
