use super::*;
use crate::font_materializer::{ExactFace, ExactFaceCache};
use crate::glyph_atlas::exact_shaping::shape_in_exact_face;
use crate::glyph_atlas::outline::{OutlineRequest, render_outline};
use romacs_display_protocol::font::{
    FontFileAsset, FontOutlineAsset, ResolvedFont, ResolvedFontId,
    ResolvedFontIdentity,
};
use swash::scale::ScaleContext;

const WDTH: Tag = Tag::from_bytes(b"wdth");

fn coord(tag: [u8; 4], value: f32) -> FontVariationCoord {
    FontVariationCoord::try_new(u32::from_be_bytes(tag), value).expect("finite value")
}

/// Variable Noto Sans Mono resolved at WDTH, with its exact face.
fn noto_mono_at(wdth: f32) -> (ExactFace, ResolvedFont) {
    let path = romacs_test_fonts::noto_sans_mono_variable().to_string_lossy().into_owned();
    let identity = ResolvedFontIdentity::from_file_with_variations(&path, 0, None, vec![coord(*b"wdth", wdth)]);
    let asset = FontOutlineAsset::File(FontFileAsset::from_identity(&identity).expect("file asset"));
    let face = ExactFaceCache::new().load(&asset).expect("open fixture").clone();
    let font = ResolvedFont {
        pixel_size: 32.0,
        ascent_px: 32.0,
        descent_px: 8.0,
        space_advance_px: 16.0,
        ..super::super::tests::fixture_font(ResolvedFontId(1), "Noto Sans Mono", identity, asset)
    };
    (face, font)
}

#[test]
fn resolved_axes_come_with_weight_only_when_they_lack_it() {
    assert_eq!(variation_settings(&[], 700), vec![(WGHT, 700.0)]);
    assert_eq!(
        variation_settings(&[coord(*b"EDPT", 42.5)], 700),
        vec![(Tag::from_bytes(b"EDPT"), 42.5), (WGHT, 700.0)]
    );
    assert_eq!(
        variation_settings(&[coord(*b"wdth", 75.0), coord(*b"wght", 650.0)], 700),
        vec![(WDTH, 75.0), (WGHT, 650.0)],
        "a resolved weight is the instance's own"
    );
}

#[test]
fn a_resolved_width_shapes_the_advance_layout_measured() {
    let (narrow_face, narrow) = noto_mono_at(62.5);
    let (wide_face, wide) = noto_mono_at(100.0);
    let advance = |face, font| shape_in_exact_face(face, font, "M", 32.0, None).expect("shape")[0].x_advance;
    let (narrow_advance, wide_advance) = (advance(&narrow_face, &narrow), advance(&wide_face, &wide));
    assert!(narrow_advance < wide_advance, "wdth 62.5 shapes narrower: {narrow_advance} vs {wide_advance}");
}

#[test]
fn outlines_follow_each_resolved_width_in_one_scale_context() {
    let (face, _) = noto_mono_at(100.0);
    let glyph = face.swash().charmap().map('M');
    let mut context = ScaleContext::new();
    let mut draw = |wdth: f32| {
        let variations = variation_settings(&[coord(*b"wdth", wdth)], 400);
        let request = OutlineRequest {
            glyph_id: glyph,
            px_size: 32.0,
            variations: &variations,
            requested_weight: 400,
            face_weight: face.weight(),
            fake_italic: false,
            hint: true,
            pixel_font: false,
            format: swash::zeno::Format::Alpha,
        };
        let image = render_outline(&mut context, face.swash(), &request).expect("outline");
        (image.width, image.height, image.data)
    };
    let narrow = draw(62.5);
    let wide = draw(100.0);
    assert!(narrow.0 < wide.0, "wdth 62.5 draws narrower: {} vs {}", narrow.0, wide.0);
    assert_eq!(draw(62.5), narrow, "one face drawn at two widths keeps them apart");
}
