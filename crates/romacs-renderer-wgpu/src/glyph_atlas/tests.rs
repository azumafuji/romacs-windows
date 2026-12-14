use super::{
    AnyAtlasEntry, ComposedGlyphKey, FontconfigSubpixelOrder,
    GlyphAtlasError, GlyphKey, GlyphPixelKind, RasterizeResult, SingleCharGlyph,
    SubpixelRequest, WgpuGlyphAtlas, effective_font_size,
    glyph_font_identity, key_uses_default_font_metrics,
    normalize_subpixel_mask, rasterize_missing_glyph_box, resolved_glyph_stream_identity,
};
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    FontFileAsset, FontOutlineAsset, FontReplay,
    ResolvedFont, ResolvedFontId, ResolvedFontIdentity, ResolvedGlyph, ResolvedGlyphId,
};
use romacs_display_protocol::types::FaceId;

#[cfg(unix)]
fn resolved_test_font(family: &str, weight: u16, size: f32) -> Option<ResolvedFont> {
    let request = romacs_font::FontRequest::new(family, size).with_weight(weight);
    romacs_font::FontResolver::new()
        .ok()?
        .resolve_primary(&request)
        .ok()
}

fn test_font_path(path: std::path::PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

fn file_replay_for(identity: &ResolvedFontIdentity) -> FontReplay {
    FontReplay::Swash {
        asset: FontOutlineAsset::File(
            FontFileAsset::from_identity(identity).expect("file-backed fixture identity"),
        ),
    }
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
pub(super) fn first_exact_glyph(atlas: &mut WgpuGlyphAtlas, font: &ResolvedFont, text: &str) -> u16 {
    let exact = atlas.exact_face(font).expect("renderer opens the exact face");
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
    assert_eq!(result.advance_width, 10.0);
    assert_eq!(result.bearing_y, 14.0);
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
    assert_eq!(effective_font_size(Some(27.0), 13.0), 27.0);
    // font_size 0.0 is the "unspecified" sentinel (see
    // key_uses_default_font_metrics): a face that inherits the frame default
    // font (minibuffer/echo-area) carries it, and it MUST resolve to the
    // default: a zero size has no glyphs to scale to.
    assert_eq!(effective_font_size(Some(0.0), 13.0), 13.0);
    // A degenerate (negative / non-finite) size is equally unusable and falls
    // back to the default.
    assert_eq!(effective_font_size(Some(-5.0), 13.0), 13.0);
    assert_eq!(effective_font_size(Some(f32::NAN), 13.0), 13.0);
    // A missing face resolves to the default as before.
    assert_eq!(effective_font_size(None, 13.0), 13.0);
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

    let err = WgpuGlyphAtlas::rasterize_result_to_pixels(&result).unwrap_err();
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

    let err = WgpuGlyphAtlas::rasterize_result_to_pixels(&result).unwrap_err();
    assert_eq!(err, GlyphAtlasError::ZeroSize);
}

#[test]
fn glyph_font_identity_discriminates_resolved_font_id() {
    use romacs_display_protocol::face::Face;
    use romacs_display_protocol::font::ResolvedFontId;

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
    let size = super::PixelSize::new(8, 8).unwrap();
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
    assert_eq!(atlas.cached_char_width, Some(7.0), "the same catalog keeps what the atlas holds");

    frame.font_catalog_generation = initial.next();
    atlas.set_current_frame_fonts(frame.font_bindings());
    assert_eq!(atlas.cached_char_width, None, "a new catalog clears it");
}

#[cfg(target_os = "linux")]
#[test]
fn renderer_keeps_missing_ascii_on_primary_font() {
    use romacs_display_protocol::face::Face;
    use romacs_display_protocol::font::{FontSlantKind, ResolvedFont, ResolvedFontId};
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
    let family = resolved.family;
    let weight = resolved.weight;
    let identity = resolved.identity;
    let id = ResolvedFontId(1);
    let font = ResolvedFont { underline: Default::default(),
        id,
        identity: identity.clone(),
        replay: file_replay_for(&identity),
        family,
        full_name: None,
        postscript_name: identity.postscript_name.clone(),
        weight,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 10.0,
        ascent_px: 8.0,
        descent_px: 2.0,
        space_advance_px: 5.0,
        glyph_advance: Default::default(),
    };
    atlas.install_frame_fonts(
        &Default::default(),
        &[(id, font)].into_iter().collect(),
        &Default::default(),
        &Default::default(),
    );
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
    assert_eq!(result.advance_width, 5.0);
    assert_eq!(result.height, 10);
    assert!(result.pixel_data.contains(&255));
}

#[cfg(unix)]
#[test]
fn renderer_uses_layouts_published_fixed_cell_advance() {
    use romacs_display_protocol::face::Face;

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
    atlas.install_frame_fonts(
        &Default::default(),
        &[(id, resolved)].into_iter().collect(),
        &Default::default(),
        &Default::default(),
    );
    let mut face = Face::new(FaceId::new(8));
    face.font_size = 14.0;
    face.default_resolved_font_id = Some(id);

    let Some(SingleCharGlyph::Resolved(glyph)) = atlas.try_fast_single_char_glyph('!', Some(&face))
    else {
        panic!("the exact primary face must cover ASCII punctuation");
    };
    assert_eq!(glyph.x_advance, cell);
}

#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn renderer_replays_named_instance_weight_on_the_exact_raw_face() {
    use romacs_display_protocol::font::{FontSlantKind, ResolvedFont, ResolvedFontId};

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
    let family = resolved.family;
    let weight = resolved.weight;
    let identity = resolved.identity;
    let font = ResolvedFont { underline: Default::default(),
        id: ResolvedFontId(1),
        identity: identity.clone(),
        replay: file_replay_for(&identity),
        family,
        full_name: None,
        postscript_name: identity.postscript_name.clone(),
        weight,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 18.0,
        ascent_px: 0.0,
        descent_px: 0.0,
        space_advance_px: 0.0,
        glyph_advance: Default::default(),
    };

    let exact = atlas
        .exact_face(&font)
        .expect("renderer must open the layout-resolved face");
    assert_eq!(exact.index(), identity.file_face_index());
    let glyph = first_exact_glyph(&mut atlas, &font, "M");
    assert!(atlas.exact_glyph_image(&font, exact_glyph(glyph, 18.0), None).is_some());
}

/// A bold face set in a family that has no bold one is emboldened, as
/// fontconfig's `embolden' has cairo do for GNU; a regular request on the
/// same face, or a bold request on a bold face, is drawn as the face is.
#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn a_bold_request_on_a_regular_face_is_emboldened() {
    use romacs_display_protocol::font::{FontSlantKind, ResolvedFont, ResolvedFontId};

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
    let family = resolved.family;
    let weight = resolved.weight;
    let identity = resolved.identity;
    let font = ResolvedFont { underline: Default::default(),
        id: ResolvedFontId(1),
        identity: identity.clone(),
        replay: file_replay_for(&identity),
        family,
        full_name: None,
        postscript_name: identity.postscript_name.clone(),
        weight,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 18.0,
        ascent_px: 0.0,
        descent_px: 0.0,
        space_advance_px: 0.0,
        glyph_advance: Default::default(),
    };

    let glyph = first_exact_glyph(&mut atlas, &font, "M");
    let requesting = |weight: u16| {
        let mut face = Face::new(FaceId::new(5));
        face.font_weight = weight;
        face
    };
    let ink = |image: super::RasterGlyphImage| image.data.iter().map(|&a| u64::from(a)).sum::<u64>();
    let regular = ink(atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 18.0), Some(&requesting(400)))
        .expect("regular raster"));
    let faux = ink(atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 18.0), Some(&requesting(700)))
        .expect("faux bold raster"));
    assert!(faux > regular * 11 / 10, "faux bold {faux} vs regular {regular}");
    assert!(super::synthetic_bold(700, 400) && !super::synthetic_bold(700, 700) && !super::synthetic_bold(400, 400));
}

#[test]
fn renderer_rejects_an_unopenable_exact_identity() {
    use romacs_display_protocol::font::{
        FontSlantKind, ResolvedFont, ResolvedFontId, ResolvedFontIdentity,
    };

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let identity = ResolvedFontIdentity::from_file("/romacs/missing/font.ttf", 0, None);
    let font = ResolvedFont { underline: Default::default(),
        id: ResolvedFontId(1),
        identity: identity.clone(),
        replay: file_replay_for(&identity),
        family: "missing".to_string(),
        full_name: None,
        postscript_name: None,
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 14.0,
        ascent_px: 0.0,
        descent_px: 0.0,
        space_advance_px: 0.0,
        glyph_advance: Default::default(),
    };

    assert!(atlas.exact_face(&font).is_none());
}

#[test]
fn renderer_replays_the_same_decoded_woff_face_as_layout() {
    use romacs_display_protocol::font::{
        FontSlantKind, ResolvedFont, ResolvedFontId, ResolvedFontIdentity,
    };

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let path = test_font_path(romacs_test_fonts::spleen_2_2_0().woff());
    let id = ResolvedFontId(73);
    let identity = ResolvedFontIdentity::from_file(&path, 0, None);
    let font = ResolvedFont { underline: Default::default(),
        id,
        identity: identity.clone(),
        replay: file_replay_for(&identity),
        family: "Spleen 8x16".to_owned(),
        full_name: None,
        postscript_name: None,
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: Default::default(),
    };
    atlas.install_frame_fonts(
        &Default::default(),
        &[(id, font.clone())].into_iter().collect(),
        &Default::default(),
        &Default::default(),
    );

    let exact = atlas
        .exact_face_for(id)
        .expect("renderer opens the decoded exact face");
    assert_eq!(exact.index(), 0, "a decoded webfont face is a standalone SFNT");
    assert!(ttf_parser::Face::parse(exact.bytes(), 0).is_ok());
    assert_ne!(exact.bytes(), std::fs::read(&path).expect("read fixture").as_slice());
    let glyph = first_exact_glyph(&mut atlas, &font, "A");
    assert!(atlas.exact_glyph_image(&font, exact_glyph(glyph, 16.0), None).is_some());
}

#[test]
fn renderer_replays_a_native_memory_asset() {
    use romacs_display_protocol::font::{
        FontBackendKind, FontMemoryAsset, FontSlantKind, ResolvedFont, ResolvedFontId,
    };
    use std::sync::Arc;

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let bytes = crate::font_materializer::read_outline_source(&path.to_string_lossy(), 0)
        .expect("decode downloaded WOFF fixture")
        .bytes
        .as_ref()
        .clone();
    let identity = ResolvedFontIdentity::from_memory(
        FontBackendKind::Fontconfig,
        "memory:test:Spleen".to_owned(),
        0,
        Some("Spleen-8x16".to_owned()),
    );
    let asset = FontOutlineAsset::Memory(
        FontMemoryAsset::new(identity.stable_key.clone(), Arc::new(bytes), 0)
            .expect("native-memory fixture"),
    );
    let id = ResolvedFontId(74);
    let font = ResolvedFont { underline: Default::default(),
        id,
        identity,
        replay: FontReplay::Swash { asset },
        family: "Spleen 8x16".to_owned(),
        full_name: None,
        postscript_name: Some("Spleen-8x16".to_owned()),
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: Default::default(),
    };
    atlas.install_frame_fonts(
        &Default::default(),
        &[(id, font.clone())].into_iter().collect(),
        &Default::default(),
        &Default::default(),
    );

    let exact = atlas
        .exact_face_for(id)
        .expect("renderer opens the native-memory face");
    assert_eq!(exact.index(), 0);
    let glyph = first_exact_glyph(&mut atlas, &font, "A");
    assert!(atlas.exact_glyph_image(&font, exact_glyph(glyph, 16.0), None).is_some());
}

#[test]
fn reused_resolved_font_id_invalidates_renderer_identity_caches() {
    use romacs_display_protocol::font::{
        FontSlantKind, ResolvedFont, ResolvedFontId, ResolvedFontIdentity, ResolvedFontTable,
    };

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let id = ResolvedFontId(9);
    let font = |path: &str| {
        let identity = ResolvedFontIdentity::from_file(path, 0, None);
        ResolvedFont { underline: Default::default(),
            id,
            identity: identity.clone(),
            replay: file_replay_for(&identity),
            family: "Fixture".to_string(),
            full_name: None,
            postscript_name: None,
            weight: 400,
            slant: FontSlantKind::Normal,
            width: 5,
            pixel_size: 14.0,
            ascent_px: 0.0,
            descent_px: 0.0,
            space_advance_px: 0.0,
            glyph_advance: Default::default(),
        }
    };
    let mut first = ResolvedFontTable::default();
    first.insert(id, font("/fonts/first.ttf"));
    atlas.install_frame_fonts(
        &Default::default(),
        &first,
        &Default::default(),
        &Default::default(),
    );
    atlas.color_fonts.mark_color(id);

    let mut replacement = ResolvedFontTable::default();
    replacement.insert(id, font("/fonts/replacement.ttf"));
    atlas.install_frame_fonts(
        &Default::default(),
        &replacement,
        &Default::default(),
        &Default::default(),
    );

    assert!(!atlas.color_fonts.contains(id));
    assert_eq!(
        atlas.frame_fonts.get(&id).unwrap().identity,
        replacement.get(&id).unwrap().identity
    );
}

/// Install the reporter's `COLRv1` face as an exact memory font.
fn install_colrv1_memory_face(atlas: &mut WgpuGlyphAtlas) -> (ResolvedFontId, ResolvedFont) {
    use romacs_display_protocol::font::{
        FontBackendKind, FontMemoryAsset, FontSlantKind, ResolvedFontTable,
    };
    use std::sync::Arc;

    let bytes = std::fs::read(romacs_test_fonts::noto_color_emoji_colrv1())
        .expect("downloaded COLRv1 fixture");
    let identity = ResolvedFontIdentity::from_memory(
        FontBackendKind::Fontconfig,
        "freeTypeFontconfig:test:Noto Color Emoji".to_owned(),
        0,
        Some("NotoColorEmoji".to_owned()),
    );
    let asset = FontOutlineAsset::Memory(
        FontMemoryAsset::new(identity.stable_key.clone(), Arc::new(bytes), 0)
            .expect("COLRv1 memory fixture"),
    );
    let id = ResolvedFontId(542);
    let font = ResolvedFont { underline: Default::default(),
        id,
        identity,
        replay: FontReplay::Swash { asset },
        family: "Noto Color Emoji".to_owned(),
        full_name: Some("Noto Color Emoji".to_owned()),
        postscript_name: Some("NotoColorEmoji".to_owned()),
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: Default::default(),
    };
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(id, font.clone());
    atlas.install_frame_fonts(
        &Default::default(),
        &fonts,
        &Default::default(),
        &Default::default(),
    );
    (id, font)
}

/// Install one variation instance of the variable `COLRv1` face.
fn install_nabla_memory_face(
    atlas: &mut WgpuGlyphAtlas,
    id: u32,
    coords: &[(&[u8; 4], f32)],
) -> (ResolvedFontId, ResolvedFont) {
    use romacs_display_protocol::font::{
        FontBackendKind, FontMemoryAsset, FontSlantKind, FontVariationCoord, ResolvedFontTable,
    };
    use std::sync::Arc;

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
    let asset = FontOutlineAsset::Memory(
        FontMemoryAsset::new(identity.stable_key.clone(), bytes, 0).expect("Nabla memory fixture"),
    );
    let resolved_id = ResolvedFontId(id);
    let font = ResolvedFont { underline: Default::default(),
        id: resolved_id,
        identity,
        replay: FontReplay::Swash { asset },
        family: "Nabla".to_owned(),
        full_name: Some("Nabla".to_owned()),
        postscript_name: Some("Nabla".to_owned()),
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: Default::default(),
    };
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(resolved_id, font.clone());
    atlas.install_frame_fonts(
        &Default::default(),
        &fonts,
        &Default::default(),
        &Default::default(),
    );
    (resolved_id, font)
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
    assert_eq!(thin_image.content, super::RasterContent::Color);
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
    let exact = atlas.exact_face(&font).expect("renderer opens the COLRv1 face");
    let glyph = first_exact_glyph(&mut atlas, &font, "\u{1F347}");

    // The bug: Swash cannot paint this face's emoji glyphs at all.
    let request = super::outline::OutlineRequest {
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
    let swash_only = super::outline::render_outline(&mut atlas.scale_context, exact.swash(), &request);
    assert!(
        swash_only
            .as_ref()
            .is_none_or(|image| image.width == 0 || image.height == 0),
        "the Swash chain is expected to produce nothing for a COLRv1 emoji glyph"
    );

    let image = atlas
        .exact_glyph_image(&font, exact_glyph(glyph, 16.0), None)
        .expect("the color stage paints the emoji glyph");
    assert_eq!(image.content, super::RasterContent::Color);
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
    assert_eq!(atlas.unresolved_face_text_total(), 0, "exact text is no emergency");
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
        super::mix_foreground(7, 1),
        super::mix_foreground(7, 1),
        "the mixer is deterministic"
    );
    assert_ne!(
        super::mix_foreground(7, 1),
        super::mix_foreground(7, 2),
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
    use romacs_display_protocol::font::{FontSlantKind, ResolvedFontTable};

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (color_id, _color_font) = install_colrv1_memory_face(&mut atlas);
    let outline_identity = ResolvedFontIdentity::from_file(
        &test_font_path(romacs_test_fonts::mplus_1_code_thin().to_path_buf()),
        0,
        None,
    );
    let outline_id = ResolvedFontId(543);
    let outline_font = ResolvedFont { underline: Default::default(),
        id: outline_id,
        replay: file_replay_for(&outline_identity),
        identity: outline_identity,
        family: "M PLUS 1 Code".to_owned(),
        full_name: None,
        postscript_name: None,
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: Default::default(),
    };
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(color_id, atlas.frame_fonts.get(&color_id).unwrap().clone());
    fonts.insert(outline_id, outline_font);
    atlas.install_frame_fonts(
        &Default::default(),
        &fonts,
        &Default::default(),
        &Default::default(),
    );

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
    use romacs_display_protocol::font::{CharFontTable, ResolvedFontTable, ShapedClusterTable};

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let (color_id, color_font) = install_colrv1_memory_face(&mut atlas);
    atlas.set_metrics(31.0, 37.0);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(color_id, color_font);
    let faces = romacs_display_protocol::FrameFaceMap::default();
    atlas.install_frame_fonts(&faces, &fonts, &CharFontTable::default(), &ShapedClusterTable::default());
    let face_in = |foreground| {
        let mut face = Face::new(FaceId::new(21));
        face.default_resolved_font_id = Some(color_id);
        face.foreground = foreground;
        face
    };
    assert_ne!(
        atlas.glyph_font_identity_for_char(Some(&face_in(romacs_display_protocol::Color::rgb(1.0, 0.0, 0.0))), '\u{1F347}'),
        atlas.glyph_font_identity_for_char(Some(&face_in(romacs_display_protocol::Color::rgb(0.0, 0.0, 1.0))), '\u{1F347}'),
        "the color classification must survive the clear"
    );
}

/// A color font whose file could not be read when it was installed is
/// classified again once failed faces are retried, within the same catalog,
/// though frames keep resending it unchanged.
#[test]
fn a_color_font_whose_file_comes_back_is_classified_again() {
    use romacs_display_protocol::font::{CharFontTable, ResolvedFontAdvance, ResolvedFontTable, ShapedClusterTable};

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("romacs-color-font-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("emoji.ttf");
    let _ = std::fs::remove_file(&path);
    let identity = ResolvedFontIdentity::from_file(&test_font_path(path.clone()), 0, None);
    let id = ResolvedFontId(612);
    let font = ResolvedFont {
        replay: file_replay_for(&identity),
        identity,
        ..test_resolved_font(id, "Emoji", 12.0, 8.0, ResolvedFontAdvance::default())
    };
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(id, font);
    let faces = romacs_display_protocol::FrameFaceMap::default();
    let install = |atlas: &mut WgpuGlyphAtlas| {
        atlas.install_frame_fonts(&faces, &fonts, &CharFontTable::default(), &ShapedClusterTable::default());
    };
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

/// The renderer's own text (the busy indicator, the FPS readout) asks for
/// glyphs with no face. It draws in the frame's default face, from the font
/// layout resolved: choosing a font on the render thread opens every font
/// in the catalog the first time, a stall of hundreds of milliseconds.
#[test]
fn faceless_text_draws_in_the_frames_default_face() {
    use romacs_display_protocol::font::{FontSlantKind, FontUnderline, ResolvedFontAdvance};

    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let faceless = |ch: char| {
        GlyphKey::new(ch as u32, FaceId::new(0), 0.0_f32.to_bits())
    };
    let mut frame = romacs_display_protocol::FrameGlyphBuffer::default();
    atlas.set_current_frame_fonts(frame.font_bindings());
    // With no default face yet, the font is chosen here: counted.
    let _ = atlas.get_or_create_atlas(&device, &queue, &faceless('E'), None, SubpixelRequest::Disabled);
    assert_eq!(atlas.unresolved_face_text_total(), 1);

    let identity = ResolvedFontIdentity::from_file(
        &test_font_path(romacs_test_fonts::mplus_1_code_thin().to_path_buf()),
        0,
        None,
    );
    let id = ResolvedFontId(611);
    frame.fonts.insert(id, ResolvedFont { underline: FontUnderline::default(),
        id,
        replay: file_replay_for(&identity),
        identity,
        family: "M PLUS 1 Code".to_owned(),
        full_name: None,
        postscript_name: None,
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px: 12.0,
        descent_px: 4.0,
        space_advance_px: 8.0,
        glyph_advance: ResolvedFontAdvance::default(),
    });
    let mut face = Face::new(FaceId::new(0));
    face.font_family = "M PLUS 1 Code".to_owned();
    face.font_size = 16.0;
    face.default_resolved_font_id = Some(id);
    frame.faces.insert(FaceId::new(0), face);
    atlas.set_current_frame_fonts(frame.font_bindings());
    for ch in "Evaluating C-g to quit".chars().filter(|ch| !ch.is_whitespace()) {
        assert!(
            atlas.get_or_create_atlas(&device, &queue, &faceless(ch), None, SubpixelRequest::Disabled).is_some(),
            "{ch} draws"
        );
    }
    assert_eq!(atlas.unresolved_face_text_total(), 1, "no font chosen on the render thread");
}

pub(super) fn test_resolved_font(
    id: ResolvedFontId,
    family: &str,
    ascent_px: f32,
    space_advance_px: f32,
    glyph_advance: romacs_display_protocol::font::ResolvedFontAdvance,
) -> ResolvedFont {
    use romacs_display_protocol::font::{FontSlantKind, FontUnderline};

    let identity = ResolvedFontIdentity::from_file(
        &test_font_path(romacs_test_fonts::mplus_1_code_thin().to_path_buf()),
        0,
        None,
    );
    ResolvedFont {
        underline: FontUnderline::default(),
        id,
        replay: file_replay_for(&identity),
        identity,
        family: family.to_owned(),
        full_name: None,
        postscript_name: None,
        weight: 400,
        slant: FontSlantKind::Normal,
        width: 5,
        pixel_size: 16.0,
        ascent_px,
        descent_px: 5.0,
        space_advance_px,
        glyph_advance,
    }
}

#[test]
fn geometric_sprites_rasterize_pixel_exact_cell_bitmaps_for_monospace_faces() {
    use romacs_display_protocol::FrameFaceMap;
    use romacs_display_protocol::font::{
        CharFontTable, FontAdvancePx, ResolvedFontAdvance, ResolvedFontTable, ShapedClusterTable,
    };

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(701);
    let prop_id = ResolvedFontId(702);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(
        mono_id,
        test_resolved_font(
            mono_id,
            "M PLUS 1 Code",
            14.0,
            9.0,
            ResolvedFontAdvance::MonospaceCells(FontAdvancePx::new(9.0).unwrap()),
        ),
    );
    fonts.insert(
        prop_id,
        test_resolved_font(
            prop_id,
            "Proportional Fixture",
            14.0,
            9.0,
            ResolvedFontAdvance::PerGlyph,
        ),
    );
    atlas.install_frame_fonts(
        &FrameFaceMap::default(),
        &fonts,
        &CharFontTable::default(),
        &ShapedClusterTable::default(),
    );

    let mut mono_face = Face::new(FaceId::new(31));
    mono_face.font_size = 16.0;
    mono_face.font_ascent = 14;
    mono_face.font_descent = 5;
    mono_face.default_resolved_font_id = Some(mono_id);

    for ch in ['─', '╭', '█', '⣿', '\u{E0B0}'] {
        let res = atlas
            .try_rasterize_geometric_char(ch, Some(&mono_face), None)
            .unwrap_or_else(|| panic!("expected procedural sprite for U+{:04X}", ch as u32));
        assert_eq!((res.width, res.height), (9, 19));
        assert_eq!(res.bearing_x.to_bits(), 0.0_f32.to_bits());
        assert_eq!(res.bearing_y.to_bits(), 14.0_f32.to_bits());
        assert_eq!(res.advance_width.to_bits(), 9.0_f32.to_bits());
        assert_eq!(res.pixel_kind, GlyphPixelKind::AlphaMask);
        assert_eq!(res.pixel_data.len(), 9 * 19);
    }

    // HiDPI 2x scale doubles physical dimensions and bearings cleanly.
    atlas.set_scale_factor(2.0);
    let hi = atlas
        .try_rasterize_geometric_char('┌', Some(&mono_face), None)
        .expect("2x procedural box corner");
    assert_eq!((hi.width, hi.height), (18, 38));
    assert_eq!(hi.bearing_x.to_bits(), 0.0_f32.to_bits());
    assert_eq!(hi.bearing_y.to_bits(), 28.0_f32.to_bits());
    assert_eq!(hi.advance_width.to_bits(), 18.0_f32.to_bits());

    // Proportional fonts (PerGlyph) and degenerate metrics fall back safely.
    let mut prop_face = mono_face.clone();
    prop_face.default_resolved_font_id = Some(prop_id);
    assert!(atlas.try_rasterize_geometric_char('─', Some(&prop_face), None).is_none());

    let mut zero_metrics_face = mono_face.clone();
    zero_metrics_face.font_ascent = 0;
    zero_metrics_face.font_descent = 0;
    assert!(
        atlas
            .try_rasterize_geometric_char('─', Some(&zero_metrics_face), None)
            .is_none()
    );
    assert!(atlas.try_rasterize_geometric_char('A', Some(&mono_face), None).is_none());
}

#[test]
fn geometric_sprites_use_layout_cell_box_and_distinct_cache_keys_for_fallback_rows_and_powerline() {
    use romacs_display_protocol::FrameFaceMap;
    use romacs_display_protocol::font::{
        CharFontTable, FontAdvancePx, ResolvedCharGlyph, ResolvedFontAdvance, ResolvedFontTable,
        ShapedClusterTable,
    };

    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(711);
    let icon_id = ResolvedFontId(712);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(
        mono_id,
        test_resolved_font(
            mono_id,
            "Adwaita Mono Fixture",
            14.0,
            10.0,
            ResolvedFontAdvance::MonospaceCells(FontAdvancePx::new(10.0).unwrap()),
        ),
    );
    fonts.insert(
        icon_id,
        test_resolved_font(
            icon_id,
            "Icon Fallback Fixture",
            16.0,
            8.0,
            ResolvedFontAdvance::PerGlyph,
        ),
    );
    let face_id = FaceId::new(32);
    let mut char_fonts = CharFontTable::default();
    char_fonts.entry(face_id).or_default().insert(
        '\u{E0B2}',
        ResolvedCharGlyph {
            resolved_font_id: icon_id,
            glyph_id: ResolvedGlyphId::new(42),
            advance_px: 8.0,
        },
    );
    atlas.install_frame_fonts(
        &FrameFaceMap::default(),
        &fonts,
        &char_fonts,
        &ShapedClusterTable::default(),
    );

    let mut face = Face::new(face_id);
    face.font_size = 16.0;
    face.font_ascent = 14;
    face.font_descent = 5;
    face.default_resolved_font_id = Some(mono_id);

    // S1: Row A uses face height (19px, ascent 14); Row B uses taller fallback row (21px, ascent 16).
    let no_box = romacs_display_protocol::BoxVerticalEdges::default();
    let key_row_19 = GlyphKey::for_cell('│', face_id, 16.0_f32.to_bits(), (Some(&face), no_box), (10.0, 19.0, 14.0, 1.0));
    let key_row_21 = GlyphKey::for_cell('│', face_id, 16.0_f32.to_bits(), (Some(&face), no_box), (10.0, 21.0, 16.0, 1.0));
    assert_ne!(key_row_19.identity(0), key_row_21.identity(0));

    let entry_19 = atlas
        .get_or_create_atlas(&device, &queue, &key_row_19, Some(&face), SubpixelRequest::Disabled)
        .expect("19px box vertical bar");
    let entry_21 = atlas
        .get_or_create_atlas(&device, &queue, &key_row_21, Some(&face), SubpixelRequest::Disabled)
        .expect("21px fallback-row box vertical bar");
    assert_eq!((entry_19.entry.rect().width(), entry_19.entry.rect().height()), (10, 19));
    assert_eq!(entry_19.entry.metrics().bearing_y.to_bits(), 14.0_f32.to_bits());
    assert_eq!((entry_21.entry.rect().width(), entry_21.entry.rect().height()), (10, 21));
    assert_eq!(entry_21.entry.metrics().bearing_y.to_bits(), 16.0_f32.to_bits());
    assert_eq!(atlas.len(), 2, "distinct row heights must not collide in the atlas cache");

    // S2: Powerline U+E0B2 spans the allocated 10px host column width, not the 8px fallback font advance.
    let key_powerline = GlyphKey::for_cell(
        '\u{E0B2}',
        face_id,
        16.0_f32.to_bits(),
        (Some(&face), no_box),
        (10.0, 21.0, 16.0, 1.0),
    );
    let pl = atlas
        .get_or_create_atlas(&device, &queue, &key_powerline, Some(&face), SubpixelRequest::Disabled)
        .expect("procedural Powerline left triangle");
    assert_eq!((pl.entry.rect().width(), pl.entry.rect().height()), (10, 21));
    assert_eq!(pl.advance_width.to_bits(), 10.0_f32.to_bits());
    assert_eq!(pl.entry.metrics().bearing_y.to_bits(), 16.0_f32.to_bits());
}

#[test]
fn boxed_face_trailing_geometric_glyph_stays_inside_right_and_horizontal_borders() {
    use romacs_display_protocol::{BoxVerticalEdges, FrameFaceMap};
    use romacs_display_protocol::face::{BoxLineWidth, BoxType};
    use romacs_display_protocol::font::{
        CharFontTable, FontAdvancePx, ResolvedFontAdvance, ResolvedFontTable, ShapedClusterTable,
    };

    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(721);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(
        mono_id,
        test_resolved_font(
            mono_id,
            "Adwaita Mono Boxed",
            14.0,
            10.0,
            ResolvedFontAdvance::MonospaceCells(FontAdvancePx::new(10.0).unwrap()),
        ),
    );
    atlas.install_frame_fonts(
        &FrameFaceMap::default(),
        &fonts,
        &CharFontTable::default(),
        &ShapedClusterTable::default(),
    );

    let face_id = FaceId::new(33);
    let mut boxed_face = Face::new(face_id);
    boxed_face.font_size = 16.0;
    boxed_face.font_ascent = 14;
    boxed_face.font_descent = 5;
    boxed_face.default_resolved_font_id = Some(mono_id);
    boxed_face.box_type = BoxType::Line;
    boxed_face.box_line_width = BoxLineWidth::from_gnu(2);
    boxed_face.box_vertical_line_width = Some(BoxLineWidth::from_gnu(2));

    // Layout adds 2px right-border trail to the trailing glyph (width = 10 + 2 = 12)
    // and 2px top/bottom padding to the row (height = 19 + 4 = 23, ascent = 14 + 2 = 16).
    let trailing_key = GlyphKey::for_cell(
        '█',
        face_id,
        16.0_f32.to_bits(),
        (Some(&boxed_face), BoxVerticalEdges::Right),
        (12.0, 23.0, 16.0, 1.0),
    );
    let trailing = atlas
        .get_or_create_atlas(&device, &queue, &trailing_key, Some(&boxed_face), SubpixelRequest::Disabled)
        .expect("boxed trailing full block");
    assert_eq!((trailing.entry.rect().width(), trailing.entry.rect().height()), (10, 19));
    assert_eq!(trailing.entry.metrics().bearing_x.to_bits(), 0.0_f32.to_bits());
    assert_eq!(trailing.entry.metrics().bearing_y.to_bits(), 14.0_f32.to_bits());

    // An inside-box single glyph owning both left and right edges insets both sides.
    let inside_both_key = GlyphKey::for_cell(
        '█',
        face_id,
        16.0_f32.to_bits(),
        (Some(&boxed_face), BoxVerticalEdges::Both),
        (10.0, 19.0, 14.0, 1.0),
    );
    assert_ne!(trailing_key.identity(0), inside_both_key.identity(0));
    let inside = atlas
        .get_or_create_atlas(&device, &queue, &inside_both_key, Some(&boxed_face), SubpixelRequest::Disabled)
        .expect("inside-boxed full block");
    assert_eq!((inside.entry.rect().width(), inside.entry.rect().height()), (6, 15));
    assert_eq!(inside.entry.metrics().bearing_x.to_bits(), 2.0_f32.to_bits());
    assert_eq!(inside.entry.metrics().bearing_y.to_bits(), 12.0_f32.to_bits());
}
