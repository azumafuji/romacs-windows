use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new(bytes: &[u8]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "romacs-otf-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// Minimal real SFNTs: mandatory face tables and one script/default langsys
// referencing a feature in each layout table. ttf-parser parses the bytes.
fn layout_table(script: [u8; 4], feature: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0, 1, 0, 0, 0, 10, 0, 30, 0, 42, 0, 1];
    out.extend(script);
    out.extend([0, 8, 0, 4, 0, 0, 0, 0, 255, 255, 0, 1, 0, 0, 0, 1]);
    out.extend(feature);
    out.extend([0, 8, 0, 0, 0, 0, 0, 0]);
    assert_eq!(out.len(), 44);
    out
}
fn sfnt(base: usize, feature: [u8; 4]) -> Vec<u8> {
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut hhea = vec![0; 36];
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
    let maxp = vec![0, 0, 0x50, 0, 0, 1];
    let tables = [
        (b"GSUB", layout_table(*b"latn", feature)),
        (b"GPOS", layout_table(*b"DFLT", *b"kern")),
        (b"head", head),
        (b"hhea", hhea),
        (b"maxp", maxp),
    ];
    let mut out = vec![0, 1, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0];
    let mut offset = 12 + 16 * tables.len();
    for (tag, bytes) in &tables {
        out.extend(*tag);
        out.extend([0; 4]);
        out.extend(u32::try_from(base + offset).expect("fixture table offset").to_be_bytes());
        out.extend(u32::try_from(bytes.len()).expect("fixture table length").to_be_bytes());
        offset += bytes.len();
    }
    for (_, bytes) in tables {
        out.extend(bytes);
    }
    out
}
fn new_cache() -> OtfCapabilityCache {
    std::sync::Mutex::new(FileCache::new(64))
}
fn counted(
    cache: &OtfCapabilityCache,
    file: &str,
    face: u32,
    reads: &mut usize,
) -> Option<OtfCapability> {
    otf_capability_in(cache, file, face, |path| {
        *reads += 1;
        std::fs::read(path).map(|data| otf_capability_from_bytes(&data, face))
    })
}
fn read(cache: &OtfCapabilityCache, file: &str, face: u32) -> Option<OtfCapability> {
    otf_capability_in(cache, file, face, |path| read_capability(path, face))
}

#[test]
fn unchanged_font_reads_once_and_preserves_both_layout_tables() {
    let font = Fixture::new(&sfnt(0, *b"liga"));
    let expected = otf_capability(font.path(), 0).unwrap();
    assert_eq!(expected.gsub[0].tag, "latn");
    assert_eq!(expected.gsub[0].lang_syses[0].features, ["liga"]);
    assert_eq!(expected.gpos[0].lang_syses[0].features, ["kern"]);
    let cache = new_cache();
    let mut reads = 0;
    for _ in 0..30 {
        assert_eq!(
            counted(&cache, font.path(), 0, &mut reads),
            Some(expected.clone())
        );
    }
    assert_eq!(
        reads, 1,
        "same selected font must not be reread per navigation command"
    );
    cache.lock().unwrap().clear();
    assert_eq!(
        counted(&cache, font.path(), 0, &mut reads),
        Some(expected)
    );
    assert_eq!(
        reads, 2,
        "native font-cache invalidation must retire OTF observations"
    );
}

#[test]
fn collection_faces_keep_distinct_capabilities() {
    let first = sfnt(20, *b"liga");
    let second_offset = 20 + first.len();
    let second = sfnt(second_offset, *b"calt");
    let mut bytes = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    bytes.extend(20u32.to_be_bytes());
    bytes.extend(u32::try_from(second_offset).expect("fixture face offset").to_be_bytes());
    bytes.extend(first);
    bytes.extend(second);
    let font = Fixture::new(&bytes);
    let cache = new_cache();
    let mut reads = 0;
    for _ in 0..3 {
        for (face, feature) in [(0, "liga"), (1, "calt")] {
            let caps = counted(&cache, font.path(), face, &mut reads).unwrap();
            assert_eq!(caps, otf_capability_from_bytes(&bytes, face).unwrap());
            assert_eq!(caps.gsub[0].lang_syses[0].features, [feature]);
        }
    }
    assert_eq!(reads, 2, "a collection face must have its own observation");
}

/// Reading only the directory and the tables a face needs answers as
/// parsing the whole file does: a collection's face far into the file or at
/// a round offset, and a table past the end of the file, included.
#[test]
fn reading_tables_answers_as_the_whole_file_does() {
    let collection = |gap: usize| {
        let first = sfnt(20, *b"liga");
        let second_offset = 20 + first.len() + gap;
        let mut bytes = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        bytes.extend(20u32.to_be_bytes());
        bytes.extend(u32::try_from(second_offset).unwrap().to_be_bytes());
        bytes.extend(first);
        bytes.extend(vec![0; gap]);
        bytes.extend(sfnt(second_offset, *b"calt"));
        bytes
    };
    let liga = sfnt(0, *b"liga");
    let fixtures = [
        Fixture::new(&liga),
        Fixture::new(&collection(0)),
        Fixture::new(&collection(100_000)),
        Fixture::new(&collection(4096 - 20 - liga.len())),
        Fixture::new(&liga[..liga.len() - 2]),
        Fixture::new(b""),
        Fixture::new(b"not a font at all"),
    ];
    let installed = [romacs_test_fonts::noto_sans_mono_variable().to_path_buf(), romacs_test_fonts::bundled_iosevka()[0].clone()];
    let paths = fixtures.iter().map(|fixture| fixture.path().to_owned()).chain(installed.iter().map(|path| path.to_str().unwrap().to_owned()));
    let mut found = 0;
    for path in paths {
        let whole = std::fs::read(&path).unwrap();
        for face in 0..3 {
            let read = read_capability(&path, face).unwrap();
            assert_eq!(read, otf_capability_from_bytes(&whole, face), "{path} face {face}");
            found += usize::from(read.is_some());
        }
    }
    assert_eq!(found, 9, "one face of each whole font, two of each collection");
}

#[test]
fn last_record_wins_and_a_valid_prefix_cannot_rescue_a_truncated_table() {
    let read = |bytes: &[u8]| {
        let font = Fixture::new(bytes);
        let capability = read_capability(font.path(), 0).unwrap();
        assert_eq!(capability, otf_capability_from_bytes(bytes, 0));
        capability
    };
    let mut bytes = sfnt(0, *b"liga");
    // The second record now declares another GSUB, with GPOS's kern feature.
    bytes[28..32].copy_from_slice(b"GSUB");
    let capability = read(&bytes).unwrap();
    assert_eq!(capability.gsub[0].lang_syses[0].features, ["kern"]);
    assert!(capability.gpos.is_empty());

    // Extend that record past EOF, then the mandatory head record after it.
    bytes[40..44].copy_from_slice(&1000u32.to_be_bytes());
    assert_eq!(read(&bytes), Some(OtfCapability::default()));
    bytes[56..60].copy_from_slice(&1000u32.to_be_bytes());
    assert_eq!(read(&bytes), None);
}

/// A layout table declared larger than any font's, in a sparse file that
/// holds it, is absent rather than read.
#[test]
fn an_oversized_layout_table_is_not_read() {
    let mut bytes = sfnt(0, *b"liga");
    // GSUB's is the first record: tag, checksum, offset, length.
    let gsub_offset = u64::from(u32::from_be_bytes(bytes[20..24].try_into().unwrap()));
    bytes[24..28].copy_from_slice(&0xF000_0000u32.to_be_bytes());
    let font = Fixture::new(&bytes);
    std::fs::OpenOptions::new().write(true).open(font.path()).unwrap().set_len(gsub_offset + 0xF000_0000).unwrap();
    let capability = read_capability(font.path(), 0).unwrap().expect("the face parses");
    assert!(capability.gsub.is_empty());
    assert_eq!(capability.gpos[0].lang_syses[0].features, ["kern"]);
}

#[test]
fn replacement_in_place_changes_and_failures_do_not_pin_stale_metadata() {
    let font = Fixture::new(&sfnt(0, *b"liga"));
    let cache = new_cache();
    let mut reads = 0;
    let first = counted(&cache, font.path(), 0, &mut reads).unwrap();
    let original_time = std::fs::metadata(&font.0).unwrap().modified().unwrap();
    let replacement = Fixture::new(&sfnt(0, *b"calt"));
    std::fs::OpenOptions::new().write(true).open(&replacement.0)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(original_time))
        .unwrap();
    std::fs::rename(&replacement.0, &font.0).unwrap();
    let second = counted(&cache, font.path(), 0, &mut reads).unwrap();
    assert_ne!(first, second);
    assert_eq!(second.gsub[0].lang_syses[0].features, ["calt"]);
    // Same inode, same length, and restored mtime: ctime still invalidates.
    std::fs::write(&font.0, sfnt(0, *b"liga")).unwrap();
    std::fs::OpenOptions::new().write(true).open(&font.0)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(original_time))
        .unwrap();
    assert_eq!(
        counted(&cache, font.path(), 0, &mut reads),
        Some(first.clone())
    );
    std::fs::write(&font.0, b"invalid font").unwrap();
    assert_eq!(counted(&cache, font.path(), 0, &mut reads), None);
    let before = reads;
    assert_eq!(counted(&cache, font.path(), 0, &mut reads), None);
    assert_eq!(reads, before, "unchanged readable parse failure is cached");
    std::fs::write(&font.0, sfnt(0, *b"liga")).unwrap();
    assert_eq!(
        counted(&cache, font.path(), 0, &mut reads),
        Some(first.clone())
    );
    std::fs::remove_file(&font.0).unwrap();
    assert_eq!(counted(&cache, font.path(), 0, &mut reads), None);
    std::fs::write(&font.0, sfnt(0, *b"liga")).unwrap();
    assert_eq!(counted(&cache, font.path(), 0, &mut reads), Some(first));
}

#[test]
fn failed_read_is_retryable_and_cache_is_bounded() {
    let bytes = sfnt(0, *b"liga");
    let font = Fixture::new(&bytes);
    let cache = new_cache();
    assert_eq!(
        otf_capability_in(&cache, font.path(), 0, |_| Err::<Option<OtfCapability>, _>(
            std::io::ErrorKind::PermissionDenied.into()
        )),
        None
    );
    assert!(read(&cache, font.path(), 0).is_some());
    cache.lock().unwrap().clear();
    let old = otf_capability_in(&cache, font.path(), 0, |path| {
            let data = std::fs::read(path)?;
            std::fs::write(path, sfnt(0, *b"calt"))?;
            Ok(otf_capability_from_bytes(&data, 0))
        })
        .unwrap();
    let current = read(&cache, font.path(), 0).unwrap();
    assert_ne!(
        old, current,
        "an asset changed during the read must not be cached"
    );
    let fonts: Vec<_> = (0..65).map(|_| Fixture::new(&bytes)).collect();
    let mut reads = 0;
    for font in &fonts {
        assert!(counted(&cache, font.path(), 0, &mut reads).is_some());
    }
    assert!(counted(&cache, fonts[0].path(), 0, &mut reads).is_some());
    assert_eq!(
        reads, 66,
        "overflow must retire earlier entries instead of growing indefinitely"
    );
}

fn px_cache() -> PxMetricsCache {
    std::sync::Mutex::new(FileCache::new(256))
}
fn px_counted(cache: &PxMetricsCache, file: &str, px: u32, probes: &mut usize) -> Option<Measured> {
    observe_file(cache, file, (0, px, None), || {
        *probes += 1;
        probe_px_metrics(file, 0, px, None)
    })
}

// The FreeType probe exists only with the Fontconfig adapter.
#[test]
fn px_metrics_are_probed_once_per_unchanged_file_and_size() {
    let font = Fixture::new(&std::fs::read(romacs_test_fonts::noto_sans_mono_variable()).unwrap());
    let direct = probe_px_metrics(font.path(), 0, 19, None).unwrap();
    assert_eq!(probe_font_px_metrics(font.path(), 0, 19, None), Some(direct.metrics));
    let cache = px_cache();
    let mut probes = 0;
    for _ in 0..5 {
        assert_eq!(px_counted(&cache, font.path(), 19, &mut probes), Some(direct));
    }
    assert_eq!(probes, 1);
    assert_eq!(px_counted(&cache, font.path(), 30, &mut probes), probe_px_metrics(font.path(), 0, 30, None));
    assert_eq!(probes, 2, "each pixel size is its own observation");
    // Same bytes, same length, restored mtime: the new ctime still misses.
    let modified = std::fs::metadata(&font.0).unwrap().modified().unwrap();
    std::fs::write(&font.0, std::fs::read(romacs_test_fonts::noto_sans_mono_variable()).unwrap()).unwrap();
    std::fs::OpenOptions::new().write(true).open(&font.0).unwrap().set_times(std::fs::FileTimes::new().set_modified(modified)).unwrap();
    assert_eq!(px_counted(&cache, font.path(), 19, &mut probes), Some(direct));
    assert_eq!(probes, 3);
}

#[test]
fn the_ascii_width_belongs_to_one_file_and_exact_size() {
    let library = Library::init().unwrap();
    let fixed = std::fs::read(&romacs_test_fonts::bundled_iosevka()[0]).unwrap();
    let font = Fixture::new(&fixed);
    let width = |size| scalable_face(&library, font.path(), 0, size).unwrap().1;
    assert_eq!(width(20), None);
    probe_font_px_metrics(font.path(), 0, 20, Some(400.0)).unwrap();
    assert_eq!(width(20), None);
    let measured = probe_font_px_metrics(font.path(), 0, 20, None).unwrap();
    assert_eq!(width(20), Some(i64::from(measured.space_width)));
    assert_eq!(width(19), None);
    let data = std::fs::read(romacs_test_fonts::noto_sans_mono_variable()).unwrap();
    let new = Fixture::new(&data);
    std::fs::rename(&new.0, &font.0).unwrap();
    assert_eq!(width(20), None, "a different file needs its own measurement");
}

#[test]
fn absent_glyphs_cannot_prove_one_ascii_advance() {
    let file = romacs_test_fonts::noto_color_emoji_colrv1();
    let library = Library::init().unwrap();
    let face = open_face(&library, file.to_str().unwrap(), 0).unwrap();
    face.set_pixel_sizes(20, 20).unwrap();
    assert_eq!(face.get_char_index(usize::from(b'A')).unwrap_or_default(), 0);
    assert_eq!(printable_widths(&face).unwrap().ascii, None);
}

// The file is made unreadable with mode 000 on Unix; on Windows, by a handle
// open with no sharing, which fails every other open until it is dropped.
#[test]
fn unreadable_or_missing_fonts_are_not_cached() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let font = Fixture::new(&std::fs::read(romacs_test_fonts::noto_sans_mono_variable()).unwrap());
    let cache = px_cache();
    let mut probes = 0;
    #[cfg(unix)]
    std::fs::set_permissions(&font.0, std::fs::Permissions::from_mode(0o000)).unwrap();
    #[cfg(windows)]
    let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(&font.0).unwrap();
    // Root reads it anyway; the retry below is what matters.
    let unreadable = std::fs::read(&font.0).is_err();
    let first = px_counted(&cache, font.path(), 19, &mut probes);
    if unreadable {
        assert_eq!(first, None);
    }
    #[cfg(windows)]
    assert!(unreadable, "a handle with no sharing makes the file unreadable");
    #[cfg(unix)]
    std::fs::set_permissions(&font.0, std::fs::Permissions::from_mode(0o644)).unwrap();
    #[cfg(windows)]
    drop(held);
    assert!(px_counted(&cache, font.path(), 19, &mut probes).is_some());
    assert_eq!(probes, 2, "a failed probe is retried");
    std::fs::remove_file(&font.0).unwrap();
    assert_eq!(px_counted(&cache, font.path(), 19, &mut probes), None);
    assert_eq!(probes, 3, "a missing file never answers from the cache");
}
