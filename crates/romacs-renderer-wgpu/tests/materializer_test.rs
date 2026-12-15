#![cfg(any(windows, target_os = "linux"))]

use romacs_display_protocol::font::{FontFileAsset, FontOutlineAsset};
use romacs_renderer_wgpu::font_materializer::{ExactFaceCache, FontSourceError, LegacyBitmapFormat};

fn bitmap_fixture() -> String {
    romacs_test_fonts::spleen_2_2_0()
        .bdf()
        .to_string_lossy()
        .into_owned()
}

fn file_asset(path: &str, face_index: u32) -> FontOutlineAsset {
    FontOutlineAsset::File(FontFileAsset::new(path, face_index).expect("fixture path"))
}

#[test]
fn exact_face_boundary_distinguishes_bitmap_capability_from_io_failure() {
    let mut cache = ExactFaceCache::new();
    assert_eq!(
        cache.load(&file_asset(&bitmap_fixture(), 0)).map(romacs_renderer_wgpu::font_materializer::ExactFace::index),
        Err(FontSourceError::Unsupported {
            format: LegacyBitmapFormat::Bdf,
        })
    );
    assert!(matches!(
        cache.load(&file_asset("/romacs/missing/font.ttf", 0)),
        Err(FontSourceError::Read { .. })
    ));
}

#[test]
fn exact_face_opens_a_deterministic_woff_fixture() {
    let path = romacs_test_fonts::spleen_2_2_0().woff().to_string_lossy().into_owned();
    let mut cache = ExactFaceCache::new();
    let face = cache.load(&file_asset(&path, 0)).expect("decoded WOFF source");
    let parsed = ttf_parser::Face::parse(face.bytes(), face.index()).expect("standalone SFNT");
    assert!(parsed.names().into_iter().any(|name| {
        name.to_string().is_some_and(|name| name.contains("Spleen"))
    }));
}

#[test]
fn decoded_woff2_collection_preserves_a_nonzero_source_selector() {
    let path = romacs_test_fonts::woff2_collection().to_string_lossy().into_owned();
    let mut cache = ExactFaceCache::new();
    let first = cache.load(&file_asset(&path, 0)).expect("decode source face 0").bytes().to_vec();
    let selected = cache
        .load(&file_asset(&path, 1))
        .expect("decode source face 1 as standalone SFNT face 0");
    assert_eq!(selected.index(), 0);
    assert_ne!(selected.bytes(), first.as_slice(), "face 1 is not face 0");
}

#[test]
fn failed_exact_faces_retry_only_after_an_explicit_generation_boundary() {
    let source = romacs_test_fonts::spleen_2_2_0().woff();
    let unique = format!(
        "romacs-retry-exact-face-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test clock after Unix epoch")
            .as_nanos()
    );
    let initially_missing = source.with_file_name(unique);
    let asset = file_asset(&initially_missing.to_string_lossy(), 0);
    let mut cache = ExactFaceCache::new();

    assert!(matches!(cache.load(&asset), Err(FontSourceError::Read { .. })));
    std::fs::copy(&source, &initially_missing).expect("make the exact face available");
    assert!(
        cache.load(&asset).is_err(),
        "the same generation must keep its observed failure"
    );

    cache.retry_failed();
    assert!(
        cache.load(&asset).is_ok(),
        "the next generation must retry a transient source failure"
    );
    std::fs::remove_file(initially_missing).expect("remove the derived cached fixture");
}

#[test]
fn exact_face_detects_webfonts_by_magic_without_an_extension() {
    let source = romacs_test_fonts::spleen_2_2_0().woff();
    let extensionless = source.with_file_name("spleen-8x16-extensionless-webfont");
    std::fs::copy(&source, &extensionless).expect("derive extensionless cached fixture");

    let mut cache = ExactFaceCache::new();
    assert!(
        cache.load(&file_asset(&extensionless.to_string_lossy(), 0)).is_ok(),
        "WOFF magic is authoritative"
    );
}

#[test]
fn exact_face_magic_overrides_a_misleading_bitmap_suffix() {
    let source = romacs_test_fonts::spleen_2_2_0().woff();
    let mislabeled = source.with_file_name("spleen-8x16-webfont.pcf");
    std::fs::copy(&source, &mislabeled).expect("derive mislabeled cached fixture");

    let mut cache = ExactFaceCache::new();
    assert!(
        cache.load(&file_asset(&mislabeled.to_string_lossy(), 0)).is_ok(),
        "container magic must win over the path hint"
    );
}

#[test]
fn exact_face_detects_bitmap_only_sfnt_without_an_otb_suffix() {
    let source = romacs_test_fonts::spleen_2_2_0().otb();
    let extensionless = source.with_file_name("spleen-8x16-extensionless-bitmap-sfnt");
    std::fs::copy(&source, &extensionless).expect("derive extensionless cached fixture");

    let mut cache = ExactFaceCache::new();
    assert_eq!(
        cache.load(&file_asset(&extensionless.to_string_lossy(), 0)).map(romacs_renderer_wgpu::font_materializer::ExactFace::index),
        Err(FontSourceError::Unsupported {
            format: LegacyBitmapFormat::OpenTypeMonochromeBitmap,
        })
    );
}

#[test]
fn exact_face_accepts_scalable_color_bitmap_sfnt() {
    let path = romacs_test_fonts::noto_color_emoji_2_051().to_string_lossy().into_owned();
    let mut cache = ExactFaceCache::new();

    let face = cache
        .load(&file_asset(&path, 0))
        .expect("Swash owns scalable CBDT/CBLC color bitmap faces");

    let parsed = ttf_parser::Face::parse(face.bytes(), face.index()).expect("parse face");
    assert!(parsed.names().into_iter().any(|name| {
        name.name_id == ttf_parser::name_id::POST_SCRIPT_NAME
            && name.to_string().as_deref() == Some("NotoColorEmoji")
    }));
}
