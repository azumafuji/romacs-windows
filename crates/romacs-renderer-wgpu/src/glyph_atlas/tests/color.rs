//! Color glyph painting and foreground-dependent cache identity.

use super::{
    exact_glyph, first_exact_glyph, fixture_font, install_fonts, mplus, try_test_atlas,
    try_test_device_and_atlas,
};
use crate::glyph_atlas::{
    AnyAtlasEntry, GlyphKey, GlyphPixelKind, RasterContent, SubpixelRequest, WgpuGlyphAtlas,
    mix_foreground, outline,
};
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    FontBackendKind, FontMemoryAsset, FontOutlineAsset, FontVariationCoord, ResolvedFont,
    ResolvedFontId, ResolvedFontIdentity,
};
use romacs_display_protocol::types::FaceId;
use std::sync::Arc;

fn install_color_face(
    atlas: &mut WgpuGlyphAtlas,
    id: ResolvedFontId,
    family: &str,
    identity: ResolvedFontIdentity,
    bytes: Arc<Vec<u8>>,
) -> (ResolvedFontId, ResolvedFont) {
    let asset =
        FontMemoryAsset::new(identity.stable_key.clone(), bytes, 0).expect("memory fixture");
    let font = ResolvedFont {
        full_name: Some(family.to_owned()),
        ..fixture_font(id, family, identity, FontOutlineAsset::Memory(asset))
    };
    install_fonts(atlas, [font.clone()]);
    (id, font)
}

/// Install the reporter's `COLRv1` face as an exact memory font.
fn install_colrv1_memory_face(atlas: &mut WgpuGlyphAtlas) -> (ResolvedFontId, ResolvedFont) {
    let bytes = std::fs::read(romacs_test_fonts::noto_color_emoji_colrv1())
        .expect("downloaded COLRv1 fixture");
    let identity = ResolvedFontIdentity::from_memory(
        FontBackendKind::Fontconfig,
        "freeTypeFontconfig:test:Noto Color Emoji".to_owned(),
        0,
        Some("NotoColorEmoji".to_owned()),
    );
    install_color_face(
        atlas,
        ResolvedFontId(542),
        "Noto Color Emoji",
        identity,
        Arc::new(bytes),
    )
}

/// Install one variation instance of the variable `COLRv1` face.
fn install_nabla_memory_face(
    atlas: &mut WgpuGlyphAtlas,
    id: u32,
    coords: &[(&[u8; 4], f32)],
) -> (ResolvedFontId, ResolvedFont) {
    static BYTES: std::sync::OnceLock<Arc<Vec<u8>>> = std::sync::OnceLock::new();
    let bytes = BYTES
        .get_or_init(|| {
            Arc::new(
                std::fs::read(romacs_test_fonts::nabla_color_colrv1())
                    .expect("downloaded Nabla fixture"),
            )
        })
        .clone();
    let variations = coords
        .iter()
        .map(|&(tag, value)| {
            FontVariationCoord::try_new(u32::from_be_bytes(*tag), value).expect("finite value")
        })
        .collect::<Vec<_>>();
    let identity = ResolvedFontIdentity::from_native_with_variations(
        FontBackendKind::Fontconfig,
        format!("freeTypeFontconfig:test:Nabla-{id}"),
        0,
        Some("Nabla".to_owned()),
        variations,
    );
    install_color_face(atlas, ResolvedFontId(id), "Nabla", identity, bytes)
}

/// A resolved variation instance must reach the color painter: the variable
/// `COLRv1` face paints different layers for different `EDPT` coordinates, and
/// the two instances lose their distinction only if the request drops them.
#[test]
fn colrv1_variation_instances_paint_differently() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (_, thin) = install_nabla_memory_face(&mut atlas, 553, &[(b"EDPT", 0.0)]);
    let (_, thick) = install_nabla_memory_face(&mut atlas, 554, &[(b"EDPT", 100.0)]);

    let thin_glyph = first_exact_glyph(&mut atlas, &thin, "A");
    let thick_glyph = first_exact_glyph(&mut atlas, &thick, "A");
    let thin_image = atlas
        .exact_glyph_image(&thin, exact_glyph(thin_glyph, 16.0), None)
        .expect("the thin instance paints");
    let thick_image = atlas
        .exact_glyph_image(&thick, exact_glyph(thick_glyph, 16.0), None)
        .expect("the thick instance paints");
    assert_eq!(thin_image.content, RasterContent::Color);
    assert!(
        thin_image.data.chunks_exact(4).any(|pixel| pixel[3] > 0),
        "the thin instance has no ink"
    );
    assert!(
        thick_image.data.chunks_exact(4).any(|pixel| pixel[3] > 0),
        "the thick instance has no ink"
    );
    assert_ne!(
        thin_image.data, thick_image.data,
        "the two EDPT instances painted identically: the request dropped the variation"
    );
}

/// Regression for issue #542: a `COLRv1` face materializes through Swash, but
/// nothing in the Swash source chain can paint it — its emoji glyphs have
/// paint graphs in `BaseGlyphList` and empty `glyf` outlines, so the Swash
/// chain returns an empty bitmap and the cell stays blank. The color stage
/// must paint it before Swash is consulted.
#[test]
fn colrv1_memory_asset_paints_through_the_color_stage() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (_id, font) = install_colrv1_memory_face(&mut atlas);
    let exact = atlas
        .exact_face(&font)
        .expect("renderer opens the COLRv1 face");
    let glyph = first_exact_glyph(&mut atlas, &font, "\u{1F347}");

    // The bug: Swash cannot paint this face's emoji glyphs at all.
    let request = outline::OutlineRequest {
        glyph_id: glyph,
        px_size: 16.0,
        variations: &[],
        requested_weight: 400,
        face_weight: exact.weight(),
        fake_italic: false,
        hint: true,
        pixel_font: false,
        format: swash::zeno::Format::Alpha,
    };
    let swash_only = outline::render_outline(&mut atlas.scale_context, exact.swash(), &request);
    assert!(
        swash_only
            .as_ref()
            .is_none_or(|image| image.width == 0 || image.height == 0),
        "the Swash chain is expected to produce nothing for a COLRv1 emoji glyph"
    );

    let image = atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 16.0), None)
        .expect("the color stage paints the emoji glyph");
    assert_eq!(image.content, RasterContent::Color);
    assert!(
        (12..=20).contains(&image.width) && (12..=20).contains(&image.height),
        "16 px emoji rasterized {}x{}",
        image.width,
        image.height
    );
    let painted = image
        .data
        .chunks_exact(4)
        .filter(|pixel| pixel[3] > 0)
        .count();
    assert!(painted > 0, "the emoji raster has no visible pixels");
}

/// A cluster layout left for the renderer to shape is shaped in its exact
/// face, and a `COLRv1` face's glyphs then paint through the color stage, not
/// the Swash chain that would leave them blank.
#[test]
fn colrv1_cluster_shaped_by_the_renderer_paints_in_color() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (id, _font) = install_colrv1_memory_face(&mut atlas);
    let mut face = Face::new(FaceId::new(11));
    face.font_size = 16.0;
    face.default_resolved_font_id = Some(id);
    let raster = atlas
        .rasterize_unpublished_text("\u{1F347}", Some(&face), false)
        .expect("the renderer shapes and paints the emoji");
    assert_eq!(raster.pixel_kind, GlyphPixelKind::ColorRgba);
    assert!(raster.pixel_data.chunks_exact(4).any(|pixel| pixel[3] > 0));
    assert_eq!(
        atlas.unresolved_face_text_total(),
        0,
        "exact text is no emergency"
    );
}

/// A color face's paint graph may resolve palette index 0xFFFF to the text
/// foreground, and the resulting color raster is drawn untinted, so two faces
/// that differ only in colour must not share one cached raster.  Mask glyphs
/// are unaffected: their colour is applied when the mask is drawn.
#[test]
fn color_rasters_are_not_shared_across_foregrounds() {
    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    atlas.set_current_frame_fonts(
        romacs_display_protocol::FrameGlyphBuffer::default().font_bindings(),
    );
    let (id, _font) = install_colrv1_memory_face(&mut atlas);
    assert_eq!(
        mix_foreground(7, 1),
        mix_foreground(7, 1),
        "the mixer is deterministic"
    );
    assert_ne!(
        mix_foreground(7, 1),
        mix_foreground(7, 2),
        "different foregrounds must produce different identities"
    );

    let face_with = |foreground: romacs_display_protocol::Color| {
        let mut face = Face::new(FaceId::new(11));
        face.font_family = "Noto Color Emoji".to_owned();
        face.font_size = 16.0;
        face.default_resolved_font_id = Some(id);
        face.foreground = foreground;
        face
    };
    let key = GlyphKey::new('\u{1F347}' as u32, FaceId::new(11), 16.0_f32.to_bits());
    let red = atlas
        .get_or_create_atlas(
            &device,
            &queue,
            &key,
            Some(&face_with(romacs_display_protocol::Color::rgb(
                1.0, 0.0, 0.0,
            ))),
            SubpixelRequest::Disabled,
        )
        .expect("a red-face raster");
    let blue = atlas
        .get_or_create_atlas(
            &device,
            &queue,
            &key,
            Some(&face_with(romacs_display_protocol::Color::rgb(
                0.0, 0.0, 1.0,
            ))),
            SubpixelRequest::Disabled,
        )
        .expect("a blue-face raster");
    assert!(
        matches!(red.entry, AnyAtlasEntry::Color(_)),
        "the fast path must produce a color entry: {:?}",
        red.entry
    );
    assert!(matches!(blue.entry, AnyAtlasEntry::Color(_)));
    assert_eq!(
        atlas.len(),
        2,
        "two foregrounds must not share one cached color raster"
    );
}

/// The other half of the foreground rule: a face whose font has no color
/// source resolves no palette index to the text foreground, so its glyph
/// identities — and therefore its atlas hit rate — must not
/// depend on the foreground colour.
#[test]
fn mask_glyph_identities_ignore_the_foreground() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (color_id, _color_font) = install_colrv1_memory_face(&mut atlas);
    let outline_id = ResolvedFontId(543);
    let color_font = atlas.frame_fonts.get(&color_id).unwrap().clone();
    install_fonts(&mut atlas, [color_font, mplus(outline_id, "M PLUS 1 Code")]);

    let face_for = |resolved: ResolvedFontId, foreground: romacs_display_protocol::Color| {
        let mut face = Face::new(FaceId::new(21));
        face.font_family = "Fixture".to_owned();
        face.font_size = 16.0;
        face.default_resolved_font_id = Some(resolved);
        face.foreground = foreground;
        face
    };
    let red = romacs_display_protocol::Color::rgb(1.0, 0.0, 0.0);
    let blue = romacs_display_protocol::Color::rgb(0.0, 0.0, 1.0);

    assert_ne!(
        atlas.glyph_font_identity_for_char(Some(&face_for(color_id, red)), '\u{1F347}'),
        atlas.glyph_font_identity_for_char(Some(&face_for(color_id, blue)), '\u{1F347}'),
        "a color face's glyph identity must separate foregrounds"
    );
    assert_eq!(
        atlas.glyph_font_identity_for_char(Some(&face_for(outline_id, red)), 'A'),
        atlas.glyph_font_identity_for_char(Some(&face_for(outline_id, blue)), 'A'),
        "a mask glyph's identity must ignore the foreground"
    );
}

/// Frames resend every font they use, and a font installed unchanged is not
/// classified again; so a cache clear between frames must not forget that a
/// color font's glyph identities fold in the foreground.
#[test]
fn a_color_font_resent_after_a_cache_clear_keeps_its_classification() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (color_id, color_font) = install_colrv1_memory_face(&mut atlas);
    atlas.set_metrics(31.0, 37.0);
    install_fonts(&mut atlas, [color_font]);
    let face_in = |foreground| {
        let mut face = Face::new(FaceId::new(21));
        face.default_resolved_font_id = Some(color_id);
        face.foreground = foreground;
        face
    };
    assert_ne!(
        atlas.glyph_font_identity_for_char(
            Some(&face_in(romacs_display_protocol::Color::rgb(1.0, 0.0, 0.0))),
            '\u{1F347}'
        ),
        atlas.glyph_font_identity_for_char(
            Some(&face_in(romacs_display_protocol::Color::rgb(0.0, 0.0, 1.0))),
            '\u{1F347}'
        ),
        "the color classification must survive the clear"
    );
}

/// A color font whose file could not be read when it was installed is
/// classified again once failed faces are retried, within the same catalog,
/// though frames keep resending it unchanged.
#[test]
fn a_color_font_whose_file_comes_back_is_classified_again() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("romacs-color-font-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("emoji.ttf");
    let _ = std::fs::remove_file(&path);
    let id = ResolvedFontId(612);
    let font = ResolvedFont {
        descent_px: 5.0,
        ..super::file_font(id, "Emoji", &path.to_string_lossy())
    };
    let install = |atlas: &mut WgpuGlyphAtlas| install_fonts(atlas, [font.clone()]);
    let identities = |atlas: &WgpuGlyphAtlas| {
        let face_in = |foreground| {
            let mut face = Face::new(FaceId::new(21));
            face.default_resolved_font_id = Some(id);
            face.foreground = foreground;
            face
        };
        let red = romacs_display_protocol::Color::rgb(1.0, 0.0, 0.0);
        let blue = romacs_display_protocol::Color::rgb(0.0, 0.0, 1.0);
        (
            atlas.glyph_font_identity_for_char(Some(&face_in(red)), '\u{1F347}'),
            atlas.glyph_font_identity_for_char(Some(&face_in(blue)), '\u{1F347}'),
        )
    };
    install(&mut atlas);
    let (red, blue) = identities(&atlas);
    assert_eq!(red, blue, "an unread font is not known to paint in color");

    std::fs::copy(romacs_test_fonts::noto_color_emoji_colrv1(), &path).expect("restore the file");
    atlas.clear();
    install(&mut atlas);
    let (red, blue) = identities(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(red, blue, "the restored color font folds the foreground in");
}
