//! Pixel-size font metric probe, porting GNU's cairo freetype driver.
//!
//! `font-info` on a font ENTITY opens the font at the entity's size — for a
//! scalable entity, `font_open_entity` (GNU src/font.c) bumps pixel size 0
//! upward until `average_width > 0 && height > 0`, which lands at 1px for
//! ordinary scalable fonts. The metrics GNU reports come from
//! `ftcrfont_open` (src/ftcrfont.c): a cairo scaled font's per-glyph
//! `x_advance` rounded via `lround` (cairo hint-metrics rounds advances to
//! integer pixels over `FreeType`'s hinted loads) and `lround`ed cairo font
//! extents for ascent/descent.
//!
//! This module reproduces that with `FreeType` directly:
//! - per-glyph width = the `FT_LOAD_TARGET_LIGHT` advance (Cairo's load
//!   under Fontconfig's default hintslight), rounded from 26.6 to integer
//!   pixels (cairo hint-metrics equivalent);
//! - ascent/descent = rounded FT size metrics (what cairo's font extents
//!   report for an FT backend with hint-metrics on).
//!
//! Byte-exactness is enforced by tests against captured GNU output for
//! concrete font files; if a future font/hinting configuration diverges,
//! the tests say so instead of the probe silently guessing.
//!
//! The GSUB/GPOS `otf_capability` reader uses ttf-parser.

use romacs_display_protocol::font::FontVariationCoord;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

/// Metrics of one font file probed at an exact pixel size, shaped like the
/// `font-info` elements GNU fills in `ftcrfont_open` + `font_open_entity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontPxMetrics {
    /// The pixel size the font actually opened at (`font_open_entity` may
    /// bump the requested size upward until the font is "manageable").
    pub pixel_size: u32,
    pub height: i32,
    pub ascent: i32,
    pub descent: i32,
    pub max_width: i32,
    pub space_width: i32,
    pub average_width: i32,
    /// `ftcrfont_open`'s `underline_position` and `underline_thickness`.
    pub underline: romacs_display_protocol::font::FontUnderline,
}

use freetype::Library;
use freetype::face::LoadFlag;
use freetype::freetype_sys as ft;

#[expect(unsafe_code, reason = "FreeType's variation calls, which freetype-rs does not wrap")]
mod variations;

pub(crate) fn open_face(library: &Library, file: &str, selector: u32) -> Option<freetype::Face> {
    library.new_face(file, isize::try_from(selector).ok()?).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Measured {
    metrics: FontPxMetrics,
    /// The common hinted advance when this face has every printable ASCII glyph.
    ascii: Option<i64>,
}

/// Probe `file`[`face_index`] like GNU `font_open_entity`: try
/// `pixel_size`, bumping upward (at most 15 times) until average
/// width and height are positive.
fn probe_px_metrics(
    file: &str,
    face_index: u32,
    pixel_size: u32,
    wght: Option<f32>,
) -> Option<Measured> {
    let library = Library::init().ok()?;
    let mut face = open_face(&library, file, face_index)?;
    // Variable fonts: GNU probes the MATCHED named instance (the
    // cairo scaled font carries the fontconfig pattern's wght), not
    // the default instance — thin/bold advances differ from regular
    // at real sizes.
    if let Some(wght) = wght {
        apply_wght_axis(&library, &mut face, wght);
    }
    let start = pixel_size.max(1);
    for psize in start..=start.saturating_add(15) {
        if let Some(found) = probe_at_exact_px(&face, psize)
            && found.metrics.average_width > 0
            && found.metrics.height > 0
        {
            return Some(found);
        }
    }
    None
}

/// The `wght` design-axis values of a variable font's fvar NAMED
/// INSTANCES (OT axis units == CSS weight), sorted ascending and
/// deduped. Empty for a non-variable font or one whose instances omit
/// a `wght` axis.
///
/// GNU/fontconfig expose named instances as separate font entities,
/// so weight resolution snaps a request to the nearest instance
/// rather than synthesizing an arbitrary axis value (the renderer's
/// emergency weight matching snaps to these).
#[must_use]
pub fn named_instance_wght_values(file: &str, face_index: u32) -> Vec<u16> {
    let Ok(library) = Library::init() else {
        return Vec::new();
    };
    let Some(mut face) = open_face(&library, file, face_index) else {
        return Vec::new();
    };
    let Some(var) = variations::of(&library, &mut face) else {
        return Vec::new();
    };
    let Some(wght) = var.axes.iter().position(|axis| axis.tag == WGHT) else {
        return Vec::new();
    };
    let mut weights: Vec<u16> = var
        .named_styles
        .iter()
        .filter_map(|coords| coords.get(wght))
        .filter_map(|&value| named_weight(value))
        .collect();
    weights.sort_unstable();
    weights.dedup();
    weights
}

fn named_weight(value: ft::FT_Fixed) -> Option<u16> {
    // Only positive CSS weights survive. Round a 16.16 half unit upward.
    let weight = u16::try_from(value.checked_add(0x8000)? >> 16).ok()?;
    (1..=1000).contains(&weight).then_some(weight)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "variation identities and replay store 16.16 design coordinates at f32 precision"
)]
fn design_units(value: ft::FT_Fixed) -> f32 {
    value as f32 / 65536.0
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "FreeType takes 16.16 units, truncating fractional bits and saturating at FT_Fixed bounds"
)]
fn fixed_units(value: f32) -> ft::FT_Fixed {
    (f64::from(value) * 65536.0) as ft::FT_Fixed
}

/// Decode the complete axis tuple selected by a Fontconfig/FreeType
/// encoded face selector. `FreeType` numbers named instances from one in
/// bits 16-30; the raw collection face remains in bits 0-15.
#[must_use]
pub fn named_instance_variation_coords(
    file: &str,
    face_selector: u32,
) -> Vec<FontVariationCoord> {
    let named_instance = ((face_selector >> 16) & 0x7fff) as usize;
    if named_instance == 0 {
        return Vec::new();
    }
    let Ok(library) = Library::init() else {
        return Vec::new();
    };
    let Some(mut face) = open_face(&library, file, face_selector & 0xffff) else {
        return Vec::new();
    };
    let Some(var) = variations::of(&library, &mut face) else {
        return Vec::new();
    };
    let Some(coords) = var.named_styles.get(named_instance - 1) else {
        return Vec::new();
    };
    var.axes
        .iter()
        .zip(coords)
        .filter(|&(axis, value)| *value != axis.default)
        .filter_map(|(axis, value)| {
            #[cfg(windows)]
            let tag = axis.tag;
            #[cfg(not(windows))]
            let tag = u32::try_from(axis.tag).ok()?;
            FontVariationCoord::try_new(tag, design_units(*value))
        })
        .collect()
}

/// Set the `wght` design axis (OT axis units == CSS weight), leaving
/// all other axes at their defaults. No-op for non-variable fonts.
fn apply_wght_axis(library: &Library, face: &mut freetype::Face, wght: f32) {
    let Some(var) = variations::of(library, face) else {
        return;
    };
    let coords: Vec<ft::FT_Fixed> = var
        .axes
        .iter()
        .map(|axis| if axis.tag == WGHT { fixed_units(wght) } else { axis.default })
        .collect();
    variations::set_design_coordinates(face, &coords);
}

/// The `wght` axis tag.
const WGHT: ft::FT_ULong = u32::from_be_bytes(*b"wght") as ft::FT_ULong;

/// Hinted 26.6 advances and extents round half up in the Cairo driver.
pub(crate) fn hinted_pixels(value: impl Into<i64>) -> i64 {
    value.into().saturating_add(32) >> 6
}

struct Widths {
    space: i32,
    max: i32,
    average: i32,
    ascii: Option<i64>,
}

fn printable_widths(face: &freetype::Face) -> Option<Widths> {
    // ASCII printables loop (ftcrfont.c ftcrfont_open): per-glyph
    // width is the hinted advance rounded to integer pixels (cairo
    // lround of x_advance with hint-metrics on). Glyphs a char is
    // missing fall back to glyph id 0, mirroring the cairo
    // text_to_glyphs failure path.
    let mut max_width = 0i32;
    let mut space_width = 0i32;
    let mut average_width = 0i64;
    let mut n = 0i64;
    // Cairo under fontconfig's default hintstyle=hintslight loads
    // with FT_LOAD_TARGET_LIGHT: vertical-only hinting, so horizontal
    // advances stay fractional and hint-metrics rounding (lround)
    // decides the pixel width. Full bytecode hinting (LOAD_DEFAULT)
    // would widen some glyphs (Noto '@'-class) to 2px where GNU
    // reports 1.
    let load_flags = LoadFlag::TARGET_LIGHT;
    let mut same = true;
    let mut cell = 0;
    for c in 32u8..127 {
        let loaded = match face.get_char_index(usize::from(c)) {
            Some(id) if id != 0 => face.load_glyph(id, load_flags),
            _ => {
                same = false;
                face.load_char(usize::from(c), load_flags)
            }
        };
        if loaded.is_err() {
            same = false;
            if face.load_glyph(0, load_flags).is_err() { continue; }
        }
        // Layout uses horiAdvance, the GNU metric uses advance.x.
        let width = hinted_pixels(face.glyph().metrics().horiAdvance);
        if c == 32 { cell = width; }
        same &= width == cell;
        // 26.6 fixed-point hinted advance → integer pixels, round
        // half up (lround semantics for the non-negative advances
        // fonts produce).
        let advance = face.glyph().advance().x;
        let this_width = i32::try_from(hinted_pixels(advance)).ok()?;
        if this_width > 0 {
            if this_width > max_width {
                max_width = this_width;
            }
            if c == 32 {
                space_width = this_width;
            }
            average_width += i64::from(this_width);
            n += 1;
        }
    }
    if n > 0 {
        average_width /= n;
    }
    Some(Widths {
        space: space_width,
        max: max_width,
        average: i32::try_from(average_width).ok()?,
        ascii: (same && cell > 0).then_some(cell),
    })
}

fn probe_at_exact_px(face: &freetype::Face, pixel_size: u32) -> Option<Measured> {
    face.set_pixel_sizes(pixel_size, pixel_size).ok()?;

    let widths = printable_widths(face)?;
    // Font extents (cairo_scaled_font_extents → lround): for an FT
    // backend with hint-metrics on these are the grid-fitted size
    // metrics.
    let size_metrics = face.size_metrics()?;
    let ascent = i32::try_from(hinted_pixels(size_metrics.ascender)).ok()?;
    let descent = i32::try_from(hinted_pixels(size_metrics.descender.checked_neg()?)).ok()?;

    // ftcrfont_open: a scalable face's underline metrics, scaled to
    // the size, a thick line raised by half its thickness; none for
    // a fixed-size one.
    let raw = face.raw();
    let scalable = raw.face_flags & freetype::freetype_sys::FT_FACE_FLAG_SCALABLE != 0;
    let underline = if scalable && raw.units_per_EM > 0 {
        let scale = |units: i64| i32::try_from(units * i64::from(pixel_size) / i64::from(raw.units_per_EM)).ok();
        romacs_display_protocol::font::FontUnderline::scaled(
            scale(-i64::from(raw.underline_position))?, scale(i64::from(raw.underline_thickness))?)
    } else {
        romacs_display_protocol::font::FontUnderline::default()
    };
    let metrics = FontPxMetrics {
        pixel_size,
        height: ascent.checked_add(descent)?,
        ascent,
        descent,
        max_width: widths.max,
        space_width: widths.space,
        average_width: widths.average,
        underline,
    };
    Some(Measured { metrics, ascii: widths.ascii })
}

// The probe tests exercise the FreeType functions against real fonts.
#[cfg(test)]
#[path = "probe/tests/probe_test.rs"]
mod tests;

/// One langsys of an OpenType script: `None` tag = the default langsys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtfLangSys {
    pub tag: Option<String>,
    pub features: Vec<String>,
}

/// One script of a GSUB/GPOS table with its langsyses (default first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtfScript {
    pub tag: String,
    pub lang_syses: Vec<OtfLangSys>,
}

/// GSUB/GPOS capability of a font file, shaped like GNU's
/// `hbfont_otf_capability` (src/hbfont.c): per table, scripts in table
/// order; per script the default langsys first (tag `None`) then named
/// langsyses in table order, langsyses without features skipped; features
/// are the langsys's feature indices mapped to tags in index order. Tags
/// keep their trailing spaces ("MKD ").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OtfCapability {
    pub gsub: Vec<OtfScript>,
    pub gpos: Vec<OtfScript>,
}

/// Observations of font files by path and arguments, each kept only while
/// its file's identity is unchanged. Every observation has one process-wide
/// cache (`probe_font_px_metrics`, `otf_capability`), so the display host,
/// the layout engines and their resolvers observe a font once between them
/// (twice at most when two threads miss the same entry at once).
pub struct FileCache<A, V> {
    entries: std::collections::HashMap<(String, A), (FontFileIdentity, V)>,
    cap: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FontFileIdentity {
    len: u64,
    modified: std::time::SystemTime,
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl FontFileIdentity {
    #[cfg(unix)]
    fn for_file(file: &str) -> Option<Self> {
        // Inode and device distinguish replacement, and ctime catches
        // in-place changes even if mtime is restored.
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(file).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    /// Windows: std's stable metadata has no file index, volume serial or
    /// change time: the creation time stands for the inode, and `changed`
    /// repeats the last write, so a same-length rewrite with its time put
    /// back is missed. NTFS tunnelling can also reuse a creation time.
    #[cfg(windows)]
    fn for_file(file: &str) -> Option<Self> {
        use std::os::windows::fs::MetadataExt;
        let metadata = std::fs::metadata(file).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            device: 0,
            inode: metadata.creation_time(),
            changed: (i64::try_from(metadata.last_write_time()).ok()?, 0),
        })
    }
}

impl<A: Clone + Eq + std::hash::Hash, V: Clone> FileCache<A, V> {
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self { entries: std::collections::HashMap::new(), cap }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The observation of FILE at ARGS while FILE is still IDENTITY. A
    /// missing or changed file retires the earlier observation.
    fn hit(&mut self, file: &str, args: &A, identity: Option<&FontFileIdentity>) -> Option<V> {
        let key = (file.to_owned(), args.clone());
        match (identity, self.entries.get(&key)) {
            (Some(identity), Some((cached, value))) if identity == cached => Some(value.clone()),
            _ => {
                self.entries.remove(&key);
                None
            }
        }
    }

    fn keep(&mut self, file: &str, args: A, identity: FontFileIdentity, value: V) {
        if self.entries.len() >= self.cap {
            self.clear();
        }
        self.entries.insert((file.to_owned(), args), (identity, value));
    }
}

/// FILE's observation at ARGS from CACHE, or OBSERVE's, made without holding
/// CACHE's lock. OBSERVE returns `None` for a failure worth retrying (an
/// unreadable file), which is never cached; an observation is cached only
/// if FILE's identity is the same after it as before. This is a metadata
/// observation, not an atomic defense against adversarial replacement.
pub fn observe_file<A: Clone + Eq + std::hash::Hash, V: Clone>(
    cache: &std::sync::Mutex<FileCache<A, V>>,
    file: &str,
    args: A,
    observe: impl FnOnce() -> Option<V>,
) -> Option<V> {
    let lock = || cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let identity = FontFileIdentity::for_file(file);
    if let Some(value) = lock().hit(file, &args, identity.as_ref()) {
        return Some(value);
    }
    let value = observe()?;
    if let Some(identity) = identity
        && Some(&identity) == FontFileIdentity::for_file(file).as_ref()
    {
        lock().keep(file, args, identity, value.clone());
    }
    Some(value)
}

type PxMetricsCache = std::sync::Mutex<FileCache<(u32, u32, Option<u32>), Measured>>;
type OtfCapabilityCache = std::sync::Mutex<FileCache<u32, Option<OtfCapability>>>;

fn px_metrics_cache() -> &'static PxMetricsCache {
    static CACHE: std::sync::OnceLock<PxMetricsCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(FileCache::new(256)))
}

fn otf_capability_cache() -> &'static OtfCapabilityCache {
    static CACHE: std::sync::OnceLock<OtfCapabilityCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(FileCache::new(64)))
}

/// Probe `file`[`face_index`] like GNU `font_open_entity` (see
/// `probe_px_metrics`), once per unchanged file and arguments (see
/// `FileCache`).
pub fn probe_font_px_metrics(
    file: &str,
    face_index: u32,
    pixel_size: u32,
    wght: Option<f32>,
) -> Option<FontPxMetrics> {
    observe_file(px_metrics_cache(), file, (face_index, pixel_size, wght.map(f32::to_bits)), || {
        probe_px_metrics(file, face_index, pixel_size, wght)
    }).map(|found| found.metrics)
}

/// Keep an existing ASCII measurement with this opening of the file.
/// A cache miss, a different file during open, a variation override or a
/// bumped size leaves the layout engine to resolve the actual characters.
pub(crate) fn scalable_face(
    library: &Library, file: &str, selector: u32, px: u32,
) -> Option<(freetype::Face, Option<i64>)> {
    let before = FontFileIdentity::for_file(file);
    let face = open_face(library, file, selector)?;
    if !face.is_scalable() { return None; }
    face.set_pixel_sizes(0, px).ok()?;
    let ascii = before.filter(|id| Some(id) == FontFileIdentity::for_file(file).as_ref())
        .and_then(|id| px_metrics_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            .hit(file, &(selector, px, None), Some(&id)))
        .filter(|found| found.metrics.pixel_size == px)
        .and_then(|found| found.ascii);
    Some((face, ascii))
}

/// The GSUB/GPOS capability of `file`[`face_index`], read once per
/// unchanged file. A malformed but readable file caches `None`; a read
/// error stays retryable.
#[must_use]
pub fn otf_capability(file: &str, face_index: u32) -> Option<OtfCapability> {
    otf_capability_in(otf_capability_cache(), file, face_index, |file| read_capability(file, face_index))
}

/// BUF from FILE at OFFSET, all of it, without moving any shared cursor
/// another reader of FILE relies on (the file is this reader's own).
#[cfg(unix)]
fn read_exact_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Windows: `seek_read` may answer short, so it is asked again for the rest,
/// as `read_exact_at` does on Unix.
#[cfg(windows)]
fn read_exact_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The largest layout table `read_capability` reads: a font's run to a few
/// megabytes, and a larger one (a sparse file's, say) is not allocated.
const LAYOUT_TABLE_LIMIT: u64 = 64 << 20;

struct FontFile {
    file: std::fs::File,
    len: u64,
}

impl FontFile {
    /// Require the entire range to fit even where only its prefix is parsed.
    fn read(&self, offset: u64, length: u64, need: u64) -> std::io::Result<Option<Vec<u8>>> {
        if offset.checked_add(length).is_none_or(|end| end > self.len) {
            return Ok(None);
        }
        let mut data = vec![0; usize::try_from(length.min(need)).map_err(std::io::Error::other)?];
        read_exact_at(&self.file, &mut data, offset)?;
        Ok(Some(data))
    }

    /// A collection face follows the complete offset array. Its directory
    /// records still name offsets from the beginning of the file.
    fn directory(&self, index: u32) -> std::io::Result<Option<Vec<u8>>> {
        let Some(mut header) = self.read(0, 12, 12)? else { return Ok(None) };
        let start = if let Some(faces) = ttf_parser::fonts_in_collection(&header) {
            let first = 12 + 4 * u64::from(faces);
            if index >= faces || first > self.len {
                return Ok(None);
            }
            let mut offset = [0; 4];
            read_exact_at(&self.file, &mut offset, 12 + 4 * u64::from(index))?;
            let start = u64::from(u32::from_be_bytes(offset));
            if start < first || start + 12 > self.len {
                return Ok(None);
            }
            read_exact_at(&self.file, &mut header, start)?;
            if &header[..4] == b"ttcf" {
                return Ok(None);
            }
            start
        } else if index == 0 {
            0
        } else {
            return Ok(None);
        };
        let records = u16::from_be_bytes([header[4], header[5]]);
        let length = 12 + 16 * u64::from(records);
        self.read(start, length, length)
    }

    fn table(&self, record: Option<ttf_parser::TableRecord>, prefix: Option<u64>) -> std::io::Result<Option<Vec<u8>>> {
        let Some(record) = record else { return Ok(None) };
        let length = u64::from(record.length);
        let need = match prefix {
            Some(size) => size,
            None if length <= LAYOUT_TABLE_LIMIT => length,
            None => return Ok(None),
        };
        self.read(u64::from(record.offset), length, need)
    }
}

/// The capability of `file`'s face `face_index`, read table by table rather than
/// whole: a font collection runs to tens of megabytes, of which the table
/// directory and the tables a face needs are a small part. Ok(None) for a
/// face ttf-parser refuses, as `otf_capability_from_bytes` would.
fn read_capability(file: &str, face_index: u32) -> std::io::Result<Option<OtfCapability>> {
    let file = std::fs::File::open(file)?;
    let font = FontFile { len: file.metadata()?.len(), file };
    let Some(directory) = font.directory(face_index)? else { return Ok(None) };
    let Ok(raw) = ttf_parser::RawFace::parse(&directory, 0) else { return Ok(None) };

    // As in Face::parse, the last record for each tag wins, even if truncated.
    let (mut head, mut hhea, mut maxp, mut gsub, mut gpos) = (None, None, None, None, None);
    for record in raw.table_records {
        match &record.tag.to_bytes() {
            b"head" => head = Some(record),
            b"hhea" => hhea = Some(record),
            b"maxp" => maxp = Some(record),
            b"GSUB" => gsub = Some(record),
            b"GPOS" => gpos = Some(record),
            _ => {}
        }
    }
    let (Some(head), Some(hhea), Some(maxp)) = (
        font.table(head, Some(54))?,
        font.table(hhea, Some(36))?,
        font.table(maxp, Some(6))?,
    ) else {
        return Ok(None);
    };
    let (gsub, gpos) = (font.table(gsub, None)?, font.table(gpos, None)?);
    let tables = ttf_parser::RawFaceTables {
        head: &head,
        hhea: &hhea,
        maxp: &maxp,
        gsub: gsub.as_deref(),
        gpos: gpos.as_deref(),
        ..Default::default()
    };
    Ok(ttf_parser::Face::from_raw_tables(tables).ok().map(|face| capability_of(&face)))
}

fn otf_capability_in(
    cache: &OtfCapabilityCache,
    file: &str,
    face_index: u32,
    read: impl FnOnce(&str) -> std::io::Result<Option<OtfCapability>>,
) -> Option<OtfCapability> {
    observe_file(cache, file, face_index, || read(file).ok()).flatten()
}

#[cfg(test)]
#[path = "probe/tests/otf_cache_test.rs"]
mod otf_cache_tests;

#[must_use]
pub fn otf_capability_from_bytes(data: &[u8], face_index: u32) -> Option<OtfCapability> {
    ttf_parser::Face::parse(data, face_index).ok().map(|face| capability_of(&face))
}

fn capability_of(face: &ttf_parser::Face) -> OtfCapability {
    let tables = face.tables();
    OtfCapability {
        gsub: tables.gsub.map(otf_table_scripts).unwrap_or_default(),
        gpos: tables.gpos.map(otf_table_scripts).unwrap_or_default(),
    }
}

fn otf_table_scripts(table: ttf_parser::opentype_layout::LayoutTable) -> Vec<OtfScript> {
    // GNU only reports a table with at least one feature tag.
    if table.features.is_empty() {
        return Vec::new();
    }
    let feature_tag = |index: u16| -> Option<String> {
        table
            .features
            .get(index)
            .map(|feature| tag_string(feature.tag))
    };
    let mut scripts = Vec::new();
    for script in table.scripts {
        let mut lang_syses = Vec::new();
        let mut push_langsys =
            |tag: Option<String>, lang: ttf_parser::opentype_layout::LanguageSystem| {
                let features: Vec<String> = lang
                    .feature_indices
                    .into_iter()
                    .filter_map(feature_tag)
                    .collect();
                if !features.is_empty() {
                    lang_syses.push(OtfLangSys { tag, features });
                }
            };
        if let Some(default) = script.default_language {
            push_langsys(None, default);
        }
        for lang in script.languages {
            push_langsys(Some(tag_string(lang.tag)), lang);
        }
        scripts.push(OtfScript {
            tag: tag_string(script.tag),
            lang_syses,
        });
    }
    scripts
}

fn tag_string(tag: ttf_parser::Tag) -> String {
    String::from_utf8_lossy(&tag.to_bytes()).into_owned()
}
