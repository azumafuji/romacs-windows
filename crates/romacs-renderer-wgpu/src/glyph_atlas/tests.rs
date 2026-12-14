mod color;
mod sprites;

use super::types::GlyphAtlasError;
use super::{
    ComposedGlyphKey, FontconfigSubpixelOrder, GlyphKey, GlyphPixelKind,
    RasterizeResult, SubpixelRequest, WgpuGlyphAtlas, effective_font_size, glyph_font_identity,
    key_uses_default_font_metrics, normalize_subpixel_mask, rasterize_missing_glyph_box,
    resolved_glyph_stream_identity,
};
use romacs_display_protocol::FrameFaceMap;
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    CharFontTable, FontFileAsset, FontOutlineAsset, FontReplay, FontSlantKind, FontUnderline,
    ResolvedFont, ResolvedFontAdvance, ResolvedFontId, ResolvedFontIdentity, ResolvedGlyph,
    ResolvedGlyphId, ShapedClusterTable,
};
use romacs_display_protocol::types::{FaceId, Px};

#[cfg(unix)]
fn resolved_test_font(family: &str, weight: u16, size: f32) -> Option<ResolvedFont> {
    let request = romacs_font::FontRequest::new(family, size).with_weight(weight);
    romacs_font::FontResolver::new()
        .ok()?
        .resolve_primary(&request)
        .ok()
}

/// A normal 16px fixture face. Tests override only the metrics they exercise.
pub(super) fn fixture_font(
    id: ResolvedFontId,
    family: &str,
    identity: ResolvedFontIdentity,
    asset: FontOutlineAsset,
) -> ResolvedFont {
    ResolvedFont {
        id,
        family: family.to_owned(),
        full_name: None,
        postscript_name: identity.postscript_name.clone(),
        identity,
        replay: FontReplay::Swash { asset },
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: ResolvedFontAdvance::default(),
        underline: FontUnderline::default(),
    }
}

pub(super) fn file_font(id: ResolvedFontId, family: &str, path: &str) -> ResolvedFont {
    let identity = ResolvedFontIdentity::from_file(path, 0, None);
    let asset = FontFileAsset::from_identity(&identity).expect("file-backed fixture identity");
    fixture_font(id, family, identity, FontOutlineAsset::File(asset))
}

fn mplus(id: ResolvedFontId, family: &str) -> ResolvedFont {
    file_font(
        id,
        family,
        &romacs_test_fonts::mplus_1_code_thin().to_string_lossy(),
    )
}

pub(super) fn test_resolved_font(
    id: ResolvedFontId,
    family: &str,
    ascent_px: f32,
    space_advance_px: f32,
    glyph_advance: ResolvedFontAdvance,
) -> ResolvedFont {
    ResolvedFont {
        ascent_px,
        descent_px: 5.0,
        space_advance_px,
        glyph_advance,
        ..mplus(id, family)
    }
}

/// Keep the resolver's weight and exact file identity, with known test metrics.
#[cfg(unix)]
fn primary_face(resolved: ResolvedFont, pixel_size: f32) -> ResolvedFont {
    let asset = FontFileAsset::from_identity(&resolved.identity).expect("file-backed primary face");
    ResolvedFont {
        weight: resolved.weight,
        pixel_size,
        ascent_px: 0.0,
        descent_px: 0.0,
        space_advance_px: 0.0,
        ..fixture_font(
            ResolvedFontId(1),
            &resolved.family,
            resolved.identity,
            FontOutlineAsset::File(asset),
        )
    }
}

fn install_fonts(atlas: &mut WgpuGlyphAtlas, fonts: impl IntoIterator<Item = ResolvedFont>) {
    let table = fonts.into_iter().map(|font| (font.id, font)).collect();
    atlas.install_frame_fonts(
        &FrameFaceMap::default(),
        &table,
        &CharFontTable::default(),
        &ShapedClusterTable::default(),
    );
}

/// Glyph ID at SIZE, in coverage-mask mode.
pub(super) fn exact_glyph(glyph_id: u16, font_size: f32) -> super::ExactGlyph {
    super::ExactGlyph {
        glyph_id,
        font_size,
        enable_subpixel: false,
    }
}

/// The first glyph TEXT shapes to in FONT's exact face.
pub(super) fn first_exact_glyph(
    atlas: &mut WgpuGlyphAtlas,
    font: &ResolvedFont,
    text: &str,
) -> u16 {
    let exact = atlas
        .exact_face(font)
        .expect("renderer opens the exact face");
    super::exact_shaping::shape_in_exact_face(&exact, font, text, 16.0, None)
        .and_then(|glyphs| glyphs.first()?.glyph_id.as_u16())
        .expect("the exact face shapes the text")
}

fn resolved_glyph(font: u32, glyph: u32, x: f32) -> ResolvedGlyph {
    ResolvedGlyph {
        resolved_font_id: ResolvedFontId(font),
        glyph_id: ResolvedGlyphId::new(glyph),
        x,
        y: 0.0,
        x_advance: 8.0,
        cluster_start: 0,
        cluster_end: 1,
    }
}

#[test]
fn composed_stream_identity_includes_exact_font_glyph_and_position() {
    let original = resolved_glyph_stream_identity(&[resolved_glyph(1, 2, 0.0)]);

    assert_ne!(
        original,
        resolved_glyph_stream_identity(&[resolved_glyph(3, 2, 0.0)])
    );
    assert_ne!(
        original,
        resolved_glyph_stream_identity(&[resolved_glyph(1, 4, 0.0)])
    );
    assert_ne!(
        original,
        resolved_glyph_stream_identity(&[resolved_glyph(1, 2, 0.25)])
    );
}

#[test]
fn composed_atlas_identity_classifies_the_published_glyph_stream() {
    let stream_a = resolved_glyph_stream_identity(&[resolved_glyph(1, 2, 0.0)]);
    let stream_b = resolved_glyph_stream_identity(&[resolved_glyph(3, 4, 0.0)]);
    let key = |stream| ComposedGlyphKey {
        text: "A©".into(),
        face_id: FaceId::new(7),
        font_size_bits: 16.0f32.to_bits(),
        font_identity: 11,
        glyph_stream_identity: Some(stream),
    };

    assert_ne!(key(stream_a).identity(), key(stream_b).identity());
}

#[test]
fn normalize_subpixel_mask_preserves_rgb_order() {
    let out = normalize_subpixel_mask(&[10, 20, 30], 1, FontconfigSubpixelOrder::Rgb);
    assert_eq!(out, vec![10, 20, 30, 30]);
}

#[test]
fn normalize_subpixel_mask_swaps_bgr_order() {
    let out = normalize_subpixel_mask(&[10, 20, 30], 1, FontconfigSubpixelOrder::Bgr);
    assert_eq!(out, vec![30, 20, 10, 30]);
}

#[test]
fn missing_glyph_box_uses_layout_advance_and_face_line_metrics() {
    let result = rasterize_missing_glyph_box(5.0, 10.0, 7.0, 2.0);

    assert_eq!(result.width, 10);
    assert_eq!(result.height, 20);
    assert_eq!(Px(result.advance_width), Px(10.0));
    assert_eq!(Px(result.bearing_y), Px(14.0));
    assert_eq!(result.pixel_data.len(), 200);
    for y in 0..result.height {
        for x in 0..result.width {
            let expected = if x == 0 || x + 1 == result.width || y == 0 || y + 1 == result.height {
                255
            } else {
                0
            };
            assert_eq!(result.pixel_data[(y * result.width + x) as usize], expected);
        }
    }
}

#[test]
fn default_metrics_ignore_nondefault_face_zero_font_size() {
    let key = GlyphKey::new('F' as u32, FaceId::new(0), 27.0_f32.to_bits());

    assert!(!key_uses_default_font_metrics(&key, 13.0));
}

#[test]
fn default_metrics_accept_unspecified_default_font_size() {
    let key = GlyphKey::new('F' as u32, FaceId::new(0), 0.0_f32.to_bits());

    assert!(key_uses_default_font_metrics(&key, 13.0));
}

#[test]
fn default_metrics_accept_explicit_default_font_size() {
    let key = GlyphKey::new('F' as u32, FaceId::new(0), 13.05_f32.to_bits());

    assert!(key_uses_default_font_metrics(&key, 13.0));
}

#[test]
fn effective_font_size_resolves_zero_sentinel_to_default() {
    // An explicit, positive size is honored verbatim.
    assert_eq!(Px(effective_font_size(Some(27.0), 13.0)), Px(27.0));
    // font_size 0.0 is the "unspecified" sentinel (see
    // key_uses_default_font_metrics): a face that inherits the frame default
    // font (minibuffer/echo-area) carries it, and it MUST resolve to the
    // default: a zero size has no glyphs to scale to.
    assert_eq!(Px(effective_font_size(Some(0.0), 13.0)), Px(13.0));
    // A degenerate (negative / non-finite) size is equally unusable and falls
    // back to the default.
    assert_eq!(Px(effective_font_size(Some(-5.0), 13.0)), Px(13.0));
    assert_eq!(Px(effective_font_size(Some(f32::NAN), 13.0)), Px(13.0));
    // A missing face resolves to the default as before.
    assert_eq!(Px(effective_font_size(None, 13.0)), Px(13.0));
}

#[test]
fn rasterize_result_to_pixels_rejects_mismatched_alpha_length() {
    let result = RasterizeResult {
        width: 2,
        height: 2,
        pixel_data: vec![255],
        bearing_x: 0.0,
        bearing_y: 0.0,
        pixel_kind: GlyphPixelKind::AlphaMask,
        advance_width: 0.0,
    };

    let err = WgpuGlyphAtlas::rasterize_result_to_pixels(result).unwrap_err();
    assert!(matches!(
        err,
        GlyphAtlasError::PixelDataLength {
            expected: 4,
            actual: 1,
            ..
        }
    ));
}

#[test]
fn rasterize_result_to_pixels_rejects_zero_size() {
    let result = RasterizeResult {
        width: 0,
        height: 2,
        pixel_data: Vec::new(),
        bearing_x: 0.0,
        bearing_y: 0.0,
        pixel_kind: GlyphPixelKind::AlphaMask,
        advance_width: 0.0,
    };

    let err = WgpuGlyphAtlas::rasterize_result_to_pixels(result).unwrap_err();
    assert_eq!(err, GlyphAtlasError::ZeroSize);
}

#[test]
fn glyph_font_identity_discriminates_resolved_font_id() {
    let mut a = Face::new(FaceId::new(5));
    a.font_family = "Mono".to_string();
    let mut b = a.clone();

    // Same request fields, different realized fonts -> different identity.
    a.default_resolved_font_id = Some(ResolvedFontId(1));
    b.default_resolved_font_id = Some(ResolvedFontId(2));
    assert_ne!(glyph_font_identity(Some(&a)), glyph_font_identity(Some(&b)));

    // Same realized font -> same identity.
    b.default_resolved_font_id = Some(ResolvedFontId(1));
    assert_eq!(glyph_font_identity(Some(&a)), glyph_font_identity(Some(&b)));

    // Unresolved differs from resolved.
    b.default_resolved_font_id = None;
    assert_ne!(glyph_font_identity(Some(&a)), glyph_font_identity(Some(&b)));

    // Emergency non-ASCII fallback semantics are also part of an unresolved
    // face's raster identity.
    a.default_resolved_font_id = None;
    b.font_family = "Different Effective Family".to_string();
    assert_ne!(glyph_font_identity(Some(&a)), glyph_font_identity(Some(&b)));
}

fn try_test_device_and_atlas() -> Option<(wgpu::Device, wgpu::Queue, WgpuGlyphAtlas)> {
    let (device, queue) = crate::gpu_policy::test_gpu::device(&wgpu::DeviceDescriptor {
        label: Some("glyph-atlas-font-boundary-test"),
        ..Default::default()
    })?;
    let atlas = WgpuGlyphAtlas::new(&device);
    Some((device, queue, atlas))
}

pub(super) fn try_test_atlas() -> Option<WgpuGlyphAtlas> {
    try_test_device_and_atlas().map(|(_, _, mut atlas)| {
        let frame = romacs_display_protocol::FrameGlyphBuffer::default();
        atlas.set_current_frame_fonts(frame.font_bindings());
        atlas
    })
}

#[test]
fn page_pins_hold_across_every_pass_of_one_submission() {
    let Some((device, _queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    atlas.advance_generation(1);
    let size = super::types::PixelSize::new(8, 8).unwrap();
    let page = atlas
        .allocate_with_eviction(super::GlyphMaterialKind::AlphaMask, size, &device)
        .unwrap()
        .page_id;
    let pinned = |atlas: &WgpuGlyphAtlas| {
        atlas
            .atlas_pages
            .page(super::GlyphMaterialKind::AlphaMask, page)
            .unwrap()
            .pinned_this_frame
    };
    // A later pass of the same submission must not make the page evictable:
    // its rewrite would land before the earlier pass that samples it.
    atlas.advance_generation(1);
    assert!(pinned(&atlas));
    atlas.advance_generation(2);
    assert!(!pinned(&atlas));
}

#[test]
fn frame_font_installation_invalidates_atlas_on_catalog_generation_change() {
    let Some((_, _, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let mut frame = romacs_display_protocol::FrameGlyphBuffer::default();
    let initial = romacs_display_protocol::font::FontCatalogGeneration::default();

    atlas.set_current_frame_fonts(frame.font_bindings());
    atlas.cached_char_width = Some(7.0);
    atlas.set_current_frame_fonts(frame.font_bindings());
    assert_eq!(
        atlas.cached_char_width,
        Some(7.0),
        "the same catalog keeps what the atlas holds"
    );

    frame.font_catalog_generation = initial.next();
    atlas.set_current_frame_fonts(frame.font_bindings());
    assert_eq!(atlas.cached_char_width, None, "a new catalog clears it");
}

#[cfg(target_os = "linux")]
#[test]
fn renderer_keeps_missing_ascii_on_primary_font() {
    use super::SingleCharGlyph;
    let requested_family = "Symbols Nerd Font Mono";
    let Some(resolved) = resolved_test_font(requested_family, 400, 10.0) else {
        return;
    };
    if !resolved.family.eq_ignore_ascii_case(requested_family) {
        return;
    }
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let font = ResolvedFont {
        ascent_px: 8.0,
        descent_px: 2.0,
        space_advance_px: 5.0,
        ..primary_face(resolved, 10.0)
    };
    let id = font.id;
    install_fonts(&mut atlas, [font]);
    let mut face = Face::new(FaceId::new(7));
    face.font_family = requested_family.to_string();
    face.font_size = 10.0;
    face.font_ascent = 8;
    face.font_descent = 2;
    face.default_resolved_font_id = Some(id);

    assert!(matches!(
        atlas.try_fast_single_char_glyph(' ', Some(&face)),
        Some(SingleCharGlyph::MissingPrimaryAscii { advance_width: 5.0 })
    ));
    let result = atlas
        .rasterize_glyph(' ', Some(&face), false, None)
        .expect("missing ASCII renders GNU's empty box");
    assert_eq!(result.width, 5);
    assert_eq!(Px(result.advance_width), Px(5.0));
    assert_eq!(result.height, 10);
    assert!(result.pixel_data.contains(&255));
}

#[cfg(unix)]
#[test]
fn renderer_uses_layouts_published_fixed_cell_advance() {
    use super::SingleCharGlyph;

    let Some(resolved) = resolved_test_font("JetBrains Mono", 400, 14.0) else {
        return;
    };
    let Some(cell) = resolved.glyph_advance.cell_advance_px() else {
        return;
    };
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let id = resolved.id;
    install_fonts(&mut atlas, [resolved]);
    let mut face = Face::new(FaceId::new(8));
    face.font_size = 14.0;
    face.default_resolved_font_id = Some(id);

    let Some(SingleCharGlyph::Resolved(glyph)) = atlas.try_fast_single_char_glyph('!', Some(&face))
    else {
        panic!("the exact primary face must cover ASCII punctuation");
    };
    assert_eq!(Px(glyph.x_advance), Px(cell));
}

#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn renderer_replays_named_instance_weight_on_the_exact_raw_face() {
    let Some(resolved) = resolved_test_font("Noto Sans", 700, 18.0) else {
        tracing::info!("skipping: Noto Sans Bold is not installed");
        return;
    };
    if resolved.identity.file_path.is_none() {
        tracing::info!("skipping: Fontconfig match has no file");
        return;
    }
    let Some(mut atlas) = try_test_atlas() else {
        tracing::info!("skipping: no headless wgpu adapter");
        return;
    };
    let expected_index = resolved.identity.file_face_index();
    let font = primary_face(resolved, 18.0);

    let exact = atlas
        .exact_face(&font)
        .expect("renderer must open the layout-resolved face");
    assert_eq!(exact.index(), expected_index);
    let glyph = first_exact_glyph(&mut atlas, &font, "M");
    assert!(
        atlas
            .exact_glyph_image(&font, exact_glyph(glyph, 18.0), None)
            .is_some()
    );
}

/// A bold face set in a family that has no bold one is emboldened, as
/// fontconfig's `embolden' has cairo do for GNU; a regular request on the
/// same face, or a bold request on a bold face, is drawn as the face is.
#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn a_bold_request_on_a_regular_face_is_emboldened() {
    let Some(resolved) = resolved_test_font("Liberation Mono", 400, 18.0) else {
        tracing::info!("skipping: Liberation Mono is not installed");
        return;
    };
    if resolved.identity.file_path.is_none() {
        tracing::info!("skipping: Fontconfig match has no file");
        return;
    }
    let Some(mut atlas) = try_test_atlas() else {
        tracing::info!("skipping: no headless wgpu adapter");
        return;
    };
    let font = primary_face(resolved, 18.0);

    let glyph = first_exact_glyph(&mut atlas, &font, "M");
    let requesting = |weight: u16| {
        let mut face = Face::new(FaceId::new(5));
        face.font_weight = weight;
        face
    };
    let ink =
        |image: super::RasterGlyphImage| image.data.iter().map(|&a| u64::from(a)).sum::<u64>();
    let regular = ink(atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 18.0), Some(&requesting(400)))
        .expect("regular raster"));
    let faux = ink(atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 18.0), Some(&requesting(700)))
        .expect("faux bold raster"));
    assert!(
        faux > regular * 11 / 10,
        "faux bold {faux} vs regular {regular}"
    );
    assert!(
        super::synthetic_bold(700, 400)
            && !super::synthetic_bold(700, 700)
            && !super::synthetic_bold(400, 400)
    );
}

fn unavailable_font(id: ResolvedFontId, family: &str, path: &str) -> ResolvedFont {
    ResolvedFont {
        pixel_size: 14.0,
        ascent_px: 0.0,
        descent_px: 0.0,
        space_advance_px: 0.0,
        ..file_font(id, family, path)
    }
}

#[test]
fn renderer_rejects_an_unopenable_exact_identity() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let font = unavailable_font(ResolvedFontId(1), "missing", "/romacs/missing/font.ttf");

    assert!(atlas.exact_face(&font).is_none());
}

#[test]
fn renderer_replays_the_same_decoded_woff_face_as_layout() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let id = ResolvedFontId(73);
    let font = file_font(id, "Spleen 8x16", &path.to_string_lossy());
    install_fonts(&mut atlas, [font.clone()]);

    let exact = atlas
        .exact_face_for(id)
        .expect("renderer opens the decoded exact face");
    assert_eq!(
        exact.index(),
        0,
        "a decoded webfont face is a standalone SFNT"
    );
    assert!(ttf_parser::Face::parse(exact.bytes(), 0).is_ok());
    assert_ne!(
        exact.bytes(),
        std::fs::read(&path).expect("read fixture").as_slice()
    );
    let glyph = first_exact_glyph(&mut atlas, &font, "A");
    assert!(
        atlas
            .exact_glyph_image(&font, exact_glyph(glyph, 16.0), None)
            .is_some()
    );
}

#[test]
fn renderer_replays_a_native_memory_asset() {
    use romacs_display_protocol::font::{FontBackendKind, FontMemoryAsset};

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let bytes = crate::font_materializer::read_outline_source(&path.to_string_lossy(), 0)
        .expect("decode downloaded WOFF fixture")
        .bytes;
    let identity = ResolvedFontIdentity::from_memory(
        FontBackendKind::Fontconfig,
        "memory:test:Spleen".to_owned(),
        0,
        Some("Spleen-8x16".to_owned()),
    );
    let asset = FontOutlineAsset::Memory(
        FontMemoryAsset::new(identity.stable_key.clone(), bytes, 0).expect("native-memory fixture"),
    );
    let id = ResolvedFontId(74);
    let font = fixture_font(id, "Spleen 8x16", identity, asset);
    install_fonts(&mut atlas, [font.clone()]);

    let exact = atlas
        .exact_face_for(id)
        .expect("renderer opens the native-memory face");
    assert_eq!(exact.index(), 0);
    let glyph = first_exact_glyph(&mut atlas, &font, "A");
    assert!(
        atlas
            .exact_glyph_image(&font, exact_glyph(glyph, 16.0), None)
            .is_some()
    );
}

#[test]
fn reused_resolved_font_id_invalidates_renderer_identity_caches() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let id = ResolvedFontId(9);
    let font = |path| unavailable_font(id, "Fixture", path);
    install_fonts(&mut atlas, [font("/fonts/first.ttf")]);
    atlas.color_fonts.mark_color(id);

    let replacement = font("/fonts/replacement.ttf");
    install_fonts(&mut atlas, [replacement.clone()]);
    assert!(!atlas.color_fonts.contains(id));
    assert_eq!(
        atlas.frame_fonts.get(&id).unwrap().identity,
        replacement.identity
    );
}

/// The renderer's own text (the busy indicator, the FPS readout) asks for
/// glyphs with no face. It draws in the frame's default face, from the font
/// layout resolved: choosing a font on the render thread opens every font
/// in the catalog the first time, a stall of hundreds of milliseconds.
#[test]
fn faceless_text_draws_in_the_frames_default_face() {
    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let faceless = |ch: char| GlyphKey::new(ch as u32, FaceId::new(0), 0.0_f32.to_bits());
    let mut frame = romacs_display_protocol::FrameGlyphBuffer::default();
    atlas.set_current_frame_fonts(frame.font_bindings());
    // With no default face yet, the font is chosen here: counted.
    let _ = atlas.get_or_create_atlas(
        &device,
        &queue,
        &faceless('E'),
        None,
        SubpixelRequest::Disabled,
    );
    assert_eq!(atlas.unresolved_face_text_total(), 1);

    let id = ResolvedFontId(611);
    frame.fonts.insert(id, mplus(id, "M PLUS 1 Code"));
    let mut face = Face::new(FaceId::new(0));
    face.font_family = "M PLUS 1 Code".to_owned();
    face.font_size = 16.0;
    face.default_resolved_font_id = Some(id);
    frame.faces.insert(FaceId::new(0), face);
    atlas.set_current_frame_fonts(frame.font_bindings());
    for ch in "Evaluating C-g to quit"
        .chars()
        .filter(|ch| !ch.is_whitespace())
    {
        assert!(
            atlas
                .get_or_create_atlas(
                    &device,
                    &queue,
                    &faceless(ch),
                    None,
                    SubpixelRequest::Disabled
                )
                .is_some(),
            "{ch} draws"
        );
    }
    assert_eq!(
        atlas.unresolved_face_text_total(),
        1,
        "no font chosen on the render thread"
    );
}
