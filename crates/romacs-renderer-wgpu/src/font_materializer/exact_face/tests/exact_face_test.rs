use super::*;

fn spleen_sfnt() -> Arc<Vec<u8>> {
    let path = romacs_test_fonts::spleen_2_2_0().woff();
    crate::font_materializer::read_outline_source(&path.to_string_lossy(), 0)
        .expect("decode the WOFF fixture")
        .bytes
}

fn memory(key: &str, bytes: Arc<Vec<u8>>) -> FontOutlineAsset {
    FontOutlineAsset::Memory(FontMemoryAsset::new(key, bytes, 0).expect("memory fixture"))
}

#[test]
fn a_native_memory_face_reads_from_its_own_bytes_once() {
    let bytes = spleen_sfnt();
    let asset = memory("coretext:test:Spleen", Arc::clone(&bytes));
    let mut cache = ExactFaceCache::new();
    let first = cache.load(&asset).expect("open the memory face").clone();
    assert_eq!(first.index(), 0);
    assert_eq!(first.bytes().as_ptr(), bytes.as_ptr(), "a memory face is not copied");
    let again = cache.load(&asset).expect("reuse the memory face");
    assert_eq!(again.swash().key, first.swash().key, "one Swash cache key per face");
}

#[test]
fn an_unparseable_face_is_rejected_and_remembered() {
    let asset = memory("test:invalid-face", Arc::new(vec![0; 16]));
    let mut cache = ExactFaceCache::new();
    assert!(matches!(cache.load(&asset), Err(FontSourceError::Rejected { .. })));
    assert!(cache.faces.values().all(Result::is_err));
    cache.retry_failed();
    assert!(cache.faces.is_empty(), "a generation boundary retries failures");
}

#[test]
fn an_absent_collection_index_is_a_missing_face() {
    let asset = FontOutlineAsset::Memory(
        FontMemoryAsset::new("test:index", spleen_sfnt(), 3).expect("memory fixture"),
    );
    assert!(matches!(
        ExactFaceCache::new().load(&asset),
        Err(FontSourceError::MissingFace { face_index: 3, .. })
    ));
}

#[test]
fn the_faces_of_one_file_share_its_bytes() {
    let path = romacs_test_fonts::noto_color_emoji_colrv1();
    let path = path.to_string_lossy();
    let mut cache = ExactFaceCache::new();
    let file = |index| {
        FontOutlineAsset::File(romacs_display_protocol::font::FontFileAsset::new(path.as_ref(), index).expect("path"))
    };
    let first = cache.load(&file(0)).expect("open the file face").bytes().as_ptr();
    // A second identity of the same file (a different selector) reads no
    // file: the bytes are the ones already held.
    let second = cache.file_source(&path, 0).expect("reuse the file").bytes.as_ptr();
    assert_eq!(first, second);
    assert_eq!(cache.files.len(), 1);
}

#[test]
fn the_face_weight_is_its_os2_weight_class() {
    let face = ExactFaceCache::new()
        .load(&memory("test:weight", spleen_sfnt()))
        .expect("open")
        .clone();
    let parsed = ttf_parser::Face::parse(face.bytes(), 0).expect("parse");
    assert_eq!(face.weight(), parsed.weight().to_number());
}
