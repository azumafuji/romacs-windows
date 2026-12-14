//! Font source containers: which adapter replays a file, and the bytes an
//! outline face is read from.
//!
//! Platform selection names a durable file face. This module refuses legacy
//! bitmap containers, which no renderer path materializes, and turns an
//! outline source into SFNT bytes Swash and `HarfRust` parse directly: an SFNT
//! file as it is, a WOFF/WOFF2 file decoded to a standalone face.

use allsorts::binary::read::ReadScope;
use allsorts::font_data::FontData;
use allsorts::tables::{FontTableProvider, SfntVersion};
use flate2::read::GzDecoder;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use super::raster_sources::{SfntFaceRasterSources, classify_sfnt_face};

const HEAD_TAG: u32 = u32::from_be_bytes(*b"head");
const TTCF_TAG: u32 = u32::from_be_bytes(*b"ttcf");
const CFF_TAG: u32 = u32::from_be_bytes(*b"CFF ");
const CFF2_TAG: u32 = u32::from_be_bytes(*b"CFF2");
const OTTO_TAG: u32 = u32::from_be_bytes(*b"OTTO");
const TRUE_TYPE_TAG: u32 = 0x0001_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FontContainer {
    Sfnt,
    WebFont,
    LegacyBitmap(LegacyBitmapFormat),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegacyBitmapFormat {
    Bdf,
    Pcf,
    CompressedPcf,
    OpenTypeMonochromeBitmap,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FontSourceError {
    #[error("the outline path does not materialize {format:?} containers")]
    Unsupported { format: LegacyBitmapFormat },
    #[error("failed reading font source {path}: {reason}")]
    Read { path: String, reason: String },
    #[error("failed decoding webfont source {path}: {reason}")]
    Decode { path: String, reason: String },
    #[error("decoded font source {path} contains no usable tables")]
    MissingTables { path: String },
    #[error("font source {path} is not a parseable font")]
    Rejected { path: String },
    #[error("font source {path} has no face at index {face_index}")]
    MissingFace { path: String, face_index: u32 },
}

/// SFNT bytes holding one outline face, and the index of that face in them.
///
/// The index is local to the bytes: a face decoded from a webfont collection
/// is a standalone SFNT at index zero, whatever its durable index was.
#[derive(Clone, Debug)]
pub struct OutlineSource {
    pub bytes: Arc<Vec<u8>>,
    pub index: u32,
}

/// The outline source for face `FACE_INDEX` of the file PATH whose contents are
/// BYTES. SFNT bytes are returned as they are, so faces of one collection
/// share them; a webfont is decoded; a legacy bitmap container is refused.
pub fn outline_source(
    path: &str,
    bytes: Arc<Vec<u8>>,
    face_index: u32,
) -> Result<OutlineSource, FontSourceError> {
    match FontContainer::detect(Path::new(path), &bytes, face_index) {
        FontContainer::LegacyBitmap(format) => Err(FontSourceError::Unsupported { format }),
        FontContainer::WebFont => {
            let sfnt = WebFont::decode_to_sfnt(path, face_index, &bytes)?;
            ttf_parser::Face::parse(&sfnt, 0).map_err(|error| FontSourceError::Decode {
                path: path.to_owned(),
                reason: format!("decoded face {face_index} is not a valid standalone SFNT: {error}"),
            })?;
            Ok(OutlineSource { bytes: Arc::new(sfnt), index: 0 })
        }
        FontContainer::Sfnt => Ok(OutlineSource { bytes, index: face_index }),
    }
}

/// Read the file PATH and return the outline source of its face `FACE_INDEX`.
pub fn read_outline_source(path: &str, face_index: u32) -> Result<OutlineSource, FontSourceError> {
    let bytes = std::fs::read(path).map_err(|error| FontSourceError::Read {
        path: path.to_owned(),
        reason: error.to_string(),
    })?;
    outline_source(path, Arc::new(bytes), face_index)
}

/// Build a standalone SFNT from native platform table bytes.
///
/// `CoreText` and future native adapters use this one serializer instead of
/// handing platform handles to layout/rendering or duplicating `OpenType`
/// checksum rules. The output contains one face at collection index zero.
pub fn standalone_sfnt_from_tables(mut tables: Vec<(u32, Vec<u8>)>) -> Option<Vec<u8>> {
    tables.retain(|(_, data)| !data.is_empty());
    tables.sort_unstable_by_key(|(tag, _)| *tag);
    tables.dedup_by_key(|(tag, _)| *tag);
    if tables.is_empty() {
        return None;
    }
    for (tag, data) in &mut tables {
        if *tag == HEAD_TAG && data.len() >= 12 {
            data[8..12].fill(0);
        }
    }
    let sfnt_version = if tables
        .iter()
        .any(|(tag, _)| *tag == CFF_TAG || *tag == CFF2_TAG)
    {
        OTTO_TAG
    } else {
        TRUE_TYPE_TAG
    };
    Some(WebFont::serialize_sfnt(sfnt_version, tables))
}

impl FontContainer {
    /// Select the adapter that can replay this face exactly.
    ///
    /// A face with no usable scalable source and nothing but monochrome
    /// strikes is a legacy bitmap face; every other SFNT is Swash's,
    /// including the ones whose color source a later stage rasterizes.
    fn from_raster_source(raster: Option<SfntFaceRasterSources>) -> Self {
        match raster {
            Some(sources) if !sources.swash_owned() && sources.monochrome_bitmap_strikes() => {
                Self::LegacyBitmap(LegacyBitmapFormat::OpenTypeMonochromeBitmap)
            }
            _ => Self::Sfnt,
        }
    }

    fn detect(path: &Path, bytes: &[u8], face_index: u32) -> Self {
        if bytes.starts_with(b"wOFF") || bytes.starts_with(b"wOF2") {
            return Self::WebFont;
        }
        if bytes.starts_with(b"STARTFONT") {
            return Self::LegacyBitmap(LegacyBitmapFormat::Bdf);
        }
        if bytes.starts_with(&[0x01, b'f', b'c', b'p']) {
            return Self::LegacyBitmap(LegacyBitmapFormat::Pcf);
        }
        if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut magic = [0; 4];
            if GzDecoder::new(bytes).read_exact(&mut magic).is_ok()
                && magic == [0x01, b'f', b'c', b'p']
            {
                return Self::LegacyBitmap(LegacyBitmapFormat::CompressedPcf);
            }
        }

        if is_sfnt(bytes) {
            return Self::from_raster_source(classify_sfnt_face(bytes, face_index));
        }

        match path.extension().and_then(|extension| extension.to_str()) {
            Some(extension)
                if extension.eq_ignore_ascii_case("woff")
                    || extension.eq_ignore_ascii_case("woff2") =>
            {
                Self::WebFont
            }
            // An unrecognized source is intentionally NOT called an
            // unsupported bitmap solely because of its suffix. Let the parser
            // reject it so malformed and mislabeled inputs remain visible.
            _ => Self::Sfnt,
        }
    }
}

fn is_sfnt(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
        || bytes.starts_with(b"OTTO")
        || bytes.starts_with(b"ttcf")
        || bytes.starts_with(b"true")
        || bytes.starts_with(b"typ1")
}

/// WOFF/WOFF2 decoding and SFNT serialization.
pub(crate) struct WebFont;

impl WebFont {
    fn decode_to_sfnt(
        file_path: &str,
        face_index: u32,
        bytes: &[u8],
    ) -> Result<Vec<u8>, FontSourceError> {
        let ctxt = ReadScope::new(bytes);
        let font_data = ctxt
            .read::<FontData<'_>>()
            .map_err(|error| FontSourceError::Decode {
                path: file_path.to_owned(),
                reason: format!("{error:?}"),
            })?;

        let provider = font_data
            .table_provider(face_index as usize)
            .map_err(|error| FontSourceError::Decode {
                path: file_path.to_owned(),
                reason: format!("face {face_index}: {error:?}"),
            })?;

        let tables = Self::extract_web_font_tables(file_path, &provider)?;
        let sfnt_version = Self::sfnt_version_for_tables(provider.sfnt_version(), &tables);
        Ok(Self::serialize_sfnt(sfnt_version, tables))
    }

    fn extract_web_font_tables(
        file_path: &str,
        provider: &impl FontTableProvider,
    ) -> Result<Vec<(u32, Vec<u8>)>, FontSourceError> {
        let mut tags = provider.table_tags().unwrap_or_default();
        if tags.is_empty() {
            return Err(FontSourceError::MissingTables {
                path: file_path.to_owned(),
            });
        }
        tags.sort_unstable();
        tags.dedup();

        let mut tables = Vec::with_capacity(tags.len());
        for tag in tags {
            let mut data = match provider.table_data(tag) {
                Ok(Some(data)) => data.into_owned(),
                Ok(None) => continue,
                Err(error) => {
                    return Err(FontSourceError::Decode {
                        path: file_path.to_owned(),
                        reason: format!("table {tag:#010x}: {error:?}"),
                    });
                }
            };

            // OpenType requires this field zeroed while checksums are computed.
            if tag == HEAD_TAG && data.len() >= 12 {
                data[8..12].fill(0);
            }
            tables.push((tag, data));
        }

        if tables.is_empty() {
            return Err(FontSourceError::MissingTables {
                path: file_path.to_owned(),
            });
        }
        Ok(tables)
    }

    fn sfnt_version_for_tables(provider_version: u32, tables: &[(u32, Vec<u8>)]) -> u32 {
        if provider_version != TTCF_TAG {
            return provider_version;
        }
        // allsorts currently reports the WOFF2 container's `ttcf` flavor
        // for every selected collection member. We emit one standalone
        // face, so its header must name that face's outline flavor.
        if tables
            .iter()
            .any(|(tag, _)| *tag == CFF_TAG || *tag == CFF2_TAG)
        {
            OTTO_TAG
        } else {
            TRUE_TYPE_TAG
        }
    }

    fn serialize_sfnt(sfnt_version: u32, tables: Vec<(u32, Vec<u8>)>) -> Vec<u8> {
        #[derive(Clone, Copy)]
        struct Record {
            tag: u32,
            checksum: u32,
            offset: u32,
            length: u32,
        }

        let num_tables = tables.len() as u16;
        let table_dir_len = 12usize + tables.len() * 16;
        let table_data_start = Self::align4(table_dir_len);
        let mut out = vec![0u8; table_data_start];
        let mut records = Vec::with_capacity(tables.len());

        for (tag, table) in tables {
            let length = table.len() as u32;
            let checksum = Self::checksum(&table);
            let offset = out.len() as u32;
            out.extend_from_slice(&table);

            let pad = (4 - (table.len() % 4)) % 4;
            if pad > 0 {
                out.resize(out.len() + pad, 0);
            }

            records.push(Record {
                tag,
                checksum,
                offset,
                length,
            });
        }

        let (search_range, entry_selector, range_shift) = Self::sfnt_search_params(num_tables);
        Self::write_u32_be(&mut out, 0, sfnt_version);
        Self::write_u16_be(&mut out, 4, num_tables);
        Self::write_u16_be(&mut out, 6, search_range);
        Self::write_u16_be(&mut out, 8, entry_selector);
        Self::write_u16_be(&mut out, 10, range_shift);

        for (i, rec) in records.iter().enumerate() {
            let base = 12 + i * 16;
            Self::write_u32_be(&mut out, base, rec.tag);
            Self::write_u32_be(&mut out, base + 4, rec.checksum);
            Self::write_u32_be(&mut out, base + 8, rec.offset);
            Self::write_u32_be(&mut out, base + 12, rec.length);
        }

        if let Some(head_rec) = records.iter().find(|rec| rec.tag == HEAD_TAG) {
            let head_off = head_rec.offset as usize;
            if head_off + 12 <= out.len() {
                let whole_sum = Self::checksum(&out);
                let check_sum_adjustment = 0xB1B0_AFBAu32.wrapping_sub(whole_sum);
                Self::write_u32_be(&mut out, head_off + 8, check_sum_adjustment);
            }
        }

        out
    }

    fn sfnt_search_params(num_tables: u16) -> (u16, u16, u16) {
        if num_tables == 0 {
            return (0, 0, 0);
        }

        let mut max_pow2 = 1u16;
        let mut entry_selector = 0u16;
        while max_pow2.saturating_mul(2) <= num_tables {
            max_pow2 *= 2;
            entry_selector += 1;
        }
        let search_range = max_pow2 * 16;
        let range_shift = num_tables * 16 - search_range;
        (search_range, entry_selector, range_shift)
    }

    fn checksum(bytes: &[u8]) -> u32 {
        let mut sum = 0u32;
        for chunk in bytes.chunks(4) {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            sum = sum.wrapping_add(u32::from_be_bytes(word));
        }
        sum
    }

    fn write_u16_be(out: &mut [u8], offset: usize, value: u16) {
        out[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn write_u32_be(out: &mut [u8], offset: usize, value: u32) {
        out[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }

    fn align4(value: usize) -> usize {
        (value + 3) & !3
    }
}

#[cfg(test)]
#[path = "sources/tests/sources_test.rs"]
mod tests;
