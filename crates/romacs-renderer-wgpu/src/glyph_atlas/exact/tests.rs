//! Exact faces read from files: a webfont's color tables paint from its
//! decoded bytes, and a file replaced under a new catalog is read again.

use super::super::tests::{exact_glyph, first_exact_glyph, try_test_atlas};
use super::super::{RasterContent, RasterGlyphImage, WgpuGlyphAtlas};
use romacs_display_protocol::face::FrameFaceMap;
use romacs_display_protocol::font::{
    CharFontTable, FontCatalogGeneration, FrameFontBindings,
    ResolvedFont, ResolvedFontId, ResolvedFontTable,
    ShapedClusterTable,
};

/// The font at PATH's face 0, as layout resolves it, under ID.
fn file_font(path: &str, id: u32, family: &str) -> ResolvedFont {
    ResolvedFont {
        pixel_size: 32.0,
        ascent_px: 24.0,
        descent_px: 8.0,
        space_advance_px: 16.0,
        ..super::super::tests::file_font(ResolvedFontId(id), family, path)
    }
}

/// FONT installed as a frame under CATALOG installs it.
fn install(atlas: &mut WgpuGlyphAtlas, font: &ResolvedFont, catalog: FontCatalogGeneration) {
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(font.id, font.clone());
    atlas.set_current_frame_fonts(FrameFontBindings {
        catalog_generation: catalog,
        faces: &FrameFaceMap::default(),
        fonts: &fonts,
        char_fonts: &CharFontTable::default(),
        shaped_clusters: &ShapedClusterTable::default(),
    });
}

/// SFNT in an uncompressed WOFF 1.0 container: the same tables, each stored
/// at its original length.
fn woff_from_sfnt(sfnt: &[u8]) -> Vec<u8> {
    let be32 = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().expect("u32 field"));
    let word = |value: usize| u32::try_from(value).expect("fits the WOFF header");
    let align = |length: usize| (length + 3) & !3;
    let count = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
    let mut out = vec![0u8; 44 + 20 * count];
    let mut sfnt_size = 12 + 16 * count;
    for index in 0..count {
        let record = 12 + 16 * index;
        let (tag, checksum, offset, length) = (be32(record), be32(record + 4), be32(record + 8) as usize, be32(record + 12));
        let at = align(out.len());
        out.resize(at, 0);
        let entry = 44 + 20 * index;
        for (field, value) in [tag, word(at), length, length, checksum].into_iter().enumerate() {
            out[entry + 4 * field..entry + 4 * field + 4].copy_from_slice(&value.to_be_bytes());
        }
        out.extend_from_slice(&sfnt[offset..offset + length as usize]);
        sfnt_size += align(length as usize);
    }
    out.resize(align(out.len()), 0);
    let total = word(out.len());
    out[0..4].copy_from_slice(b"wOFF");
    out[4..8].copy_from_slice(&sfnt[0..4]);
    out[8..12].copy_from_slice(&total.to_be_bytes());
    out[12..14].copy_from_slice(&u16::try_from(count).expect("table count").to_be_bytes());
    out[16..20].copy_from_slice(&word(sfnt_size).to_be_bytes());
    out[20..22].copy_from_slice(&1u16.to_be_bytes());
    out
}

#[test]
fn a_color_webfont_file_paints_from_its_decoded_tables() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let sfnt = std::fs::read(romacs_test_fonts::nabla_color_colrv1()).expect("Nabla fixture");
    let file = std::env::temp_dir().join(format!("romacs-nabla-{}.woff", std::process::id()));
    std::fs::write(&file, woff_from_sfnt(&sfnt)).expect("write the WOFF fixture");
    let font = file_font(&file.to_string_lossy(), 560, "Nabla");
    install(&mut atlas, &font, FontCatalogGeneration::INITIAL);

    assert!(atlas.color_fonts.contains(font.id), "the WOFF face is classified as color");
    let glyph = first_exact_glyph(&mut atlas, &font, "A");
    let image = atlas.exact_glyph_image(&font, exact_glyph(glyph, 32.0), None).expect("A paints");
    std::fs::remove_file(&file).expect("remove the WOFF fixture");
    assert_eq!(image.content, RasterContent::Color, "the color stage painted it");
}

/// A file replaced where it lies keeps its bytes under the catalog it was
/// read in, and is read again under the next one.
#[test]
fn a_replaced_file_draws_from_its_new_bytes_under_a_new_catalog() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let [regular, bold, ..] = romacs_test_fonts::bundled_iosevka();
    let file = std::env::temp_dir().join(format!("romacs-replaced-{}.ttf", std::process::id()));
    std::fs::copy(&regular, &file).expect("install the regular face");
    let font = file_font(&file.to_string_lossy(), 561, "Iosevka");
    let mut draw = |catalog| -> RasterGlyphImage {
        install(&mut atlas, &font, catalog);
        let glyph = first_exact_glyph(&mut atlas, &font, "M");
        atlas.exact_glyph_image(&font, exact_glyph(glyph, 32.0), None).expect("M draws")
    };
    let first = FontCatalogGeneration::INITIAL;
    let before = draw(first);
    std::fs::copy(&bold, &file).expect("replace it with the bold face");
    let kept = draw(first);
    let after = draw(first.next());
    std::fs::remove_file(&file).expect("remove the font");
    assert_eq!(kept.data, before.data, "one catalog, the bytes read once");
    assert_ne!(after.data, before.data, "a new catalog reads the file again");
}

/// Text the renderer shapes in one exact font that covers both Hebrew and
/// Latin keeps each bidi run in its own direction: the Latin word after the
/// Hebrew is laid out to its left, and not reversed.
#[test]
fn mixed_direction_text_in_one_exact_font_keeps_each_run_in_its_direction() {
    use romacs_display_protocol::face::Face;
    use romacs_display_protocol::font::ResolvedCharGlyph;
    use romacs_display_protocol::types::FaceId;
    use romacs_font::{FontRequest, FontResolver};

    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    // A host font covering both scripts; none ships as a fixture.
    let Ok(mut resolver) = FontResolver::new() else {
        return;
    };
    let Ok(resolution) = resolver.resolve_char(&FontRequest::new("Liberation Sans", 16.0), '\u{5D0}') else {
        return;
    };
    if resolver.glyph_in_font(&resolution.font, 'A').is_none() {
        return;
    }
    let Some(path) = resolution.font.identity.file_path.clone() else {
        return;
    };
    let font = file_font(&path, 571, &resolution.font.family);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(font.id, font.clone());
    let mut char_fonts = CharFontTable::default();
    let glyph = ResolvedCharGlyph { resolved_font_id: font.id, ..resolution.glyph };
    char_fonts.entry(FaceId::new(1)).or_default().insert('\u{5D0}', glyph);
    atlas.install_frame_fonts(&FrameFaceMap::default(), &fonts, &char_fonts, &ShapedClusterTable::default());
    let mut face = Face::new(FaceId::new(1));
    face.font_size = 16.0;
    face.default_resolved_font_id = Some(font.id);

    let glyphs = atlas.shape_exact_text("\u{5D0}\u{5D1} AB", &face).expect("one font shapes the text");
    let clusters: Vec<u32> = glyphs.iter().map(|glyph| glyph.cluster_start).collect();
    assert_eq!(clusters, [5, 6, 4, 2, 0], "AB first and in order, then the Hebrew right to left");
    assert!(glyphs.windows(2).all(|pair| pair[0].x < pair[1].x), "glyphs advance left to right");
}
