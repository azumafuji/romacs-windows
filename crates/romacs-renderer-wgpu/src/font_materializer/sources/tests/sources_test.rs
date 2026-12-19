use super::*;

fn standalone_spleen_sfnt() -> Vec<u8> {
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let bytes = std::fs::read(&path).expect("read downloaded WOFF fixture");
    WebFont::decode_to_sfnt(&path.to_string_lossy(), 0, &bytes)
        .expect("decode fixture as standalone SFNT")
}

#[test]
fn a_webfont_source_decodes_to_a_standalone_face() {
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    let source = read_outline_source(&path.to_string_lossy(), 0).expect("decode WOFF");
    assert_eq!(source.index, 0);
    assert_eq!(source.bytes.as_slice(), standalone_spleen_sfnt().as_slice());
}

#[test]
fn an_sfnt_source_is_its_own_bytes() {
    let bytes = Arc::new(standalone_spleen_sfnt());
    let source = outline_source("spleen.otf", Arc::clone(&bytes), 0).expect("SFNT source");
    assert!(Arc::ptr_eq(&source.bytes, &bytes), "an SFNT file is not copied");
    assert_eq!(source.index, 0);
}

#[test]
fn a_legacy_bitmap_source_is_refused() {
    let bytes = Arc::new(b"STARTFONT 2.1\n".to_vec());
    assert_eq!(
        outline_source("font.bdf", bytes, 0).map(|source| source.index),
        Err(FontSourceError::Unsupported { format: LegacyBitmapFormat::Bdf })
    );
}

#[test]
fn native_table_serializer_builds_a_valid_checksummed_sfnt() {
    let source = standalone_spleen_sfnt();
    let provider = ReadScope::new(&source)
        .read::<FontData<'_>>()
        .expect("parse decoded fixture")
        .table_provider(0)
        .expect("fixture face");
    let tables = provider
        .table_tags()
        .expect("fixture table tags")
        .into_iter()
        .map(|tag| {
            let data = provider
                .table_data(tag)
                .expect("read fixture table")
                .expect("fixture table bytes")
                .into_owned();
            (tag, data)
        })
        .collect();

    let rebuilt =
        standalone_sfnt_from_tables(tables).expect("serialize native table payload");

    ttf_parser::Face::parse(&rebuilt, 0).expect("rebuilt font is a standalone face");
    assert_eq!(WebFont::checksum(&rebuilt), 0xB1B0_AFBA);
}

#[test]
fn sfnt_directory_search_fields_must_fit_their_words() {
    assert_eq!(WebFont::sfnt_search_params(1), Some((16, 0, 0)));
    assert_eq!(WebFont::sfnt_search_params(4095), Some((32768, 11, 32752)));
    assert_eq!(WebFont::sfnt_search_params(4096), None);
    assert_eq!(WebFont::sfnt_search_params(u16::MAX), None);
    let tables = (0..4096).map(|tag| (tag, vec![1])).collect();
    assert!(standalone_sfnt_from_tables(tables).is_none());
}
