//! Multi-version reference glyph template bank.
//!
//! Frozen compositor captures are checked against `FreeType` glyph templates.
//! Host `FreeType` releases occasionally re-hint existing fonts (for example,
//! `FreeType` 2.15.0 changed full-hinted Liberation Mono `=`, `+`, and `@`
//! relative to 2.13.2/2.14.x). Rather than vendoring `FreeType`, this module
//! carries compact recordings of historical `FreeType` reference templates
//! keyed by font-file SHA-256 and pixel size.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::glyphs::{Hint, Style, Template, derived_metrics, load_face_bytes, render_glyph};
use crate::spec::FontSpec;

/// Schema version of serialized template bank files.
pub const BANK_FORMAT_VERSION: u32 = 1;

const EMBEDDED_BANKS: &[&[u8]] = &[include_bytes!("../templates/freetype-2.13.2.json.gz")];

/// A collection of recorded `FreeType` reference templates across one or more
/// `FreeType` versions, font files, and pixel sizes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TemplateBank {
    pub format_version: u32,
    pub entries: Vec<BankEntry>,
}

/// Recorded glyph templates and metrics for one font file at one pixel size
/// under a specific `FreeType` release.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BankEntry {
    pub freetype_version: String,
    pub font_name: String,
    pub font_sha256: String,
    pub pixel_size: u32,
    pub ascent: i32,
    pub descent: i32,
    pub cell_width: i32,
    pub glyphs: Vec<RecordedGlyph>,
}

/// One recorded glyph bitmap with raw `FreeType` bearings.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordedGlyph {
    pub ch: char,
    pub hint: Hint,
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
    /// Grayscale coverage bytes (`0..=255`, row-major `w * h`), lowercase hex.
    pub cov_hex: String,
}

/// Compute the lowercase hex SHA-256 digest of raw bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02x}"));
    }
    out
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_cov(hex: &str, w: i32, h: i32) -> Result<Vec<f32>, String> {
    let w_u = usize::try_from(w).map_err(|_| format!("negative template width {w}"))?;
    let h_u = usize::try_from(h).map_err(|_| format!("negative template height {h}"))?;
    let expected = w_u.saturating_mul(h_u);
    let raw = hex.as_bytes();
    if raw.len() != expected * 2 {
        return Err(format!(
            "coverage hex length {} does not match {w}x{h}",
            raw.len()
        ));
    }
    let mut cov = Vec::with_capacity(expected);
    for pair in raw.chunks_exact(2) {
        let hi = decode_hex_nibble(pair[0]).ok_or("invalid hex nibble in coverage")?;
        let lo = decode_hex_nibble(pair[1]).ok_or("invalid hex nibble in coverage")?;
        cov.push(f32::from((hi << 4) | lo) / 255.0);
    }
    Ok(cov)
}

fn decode_bank_gz(bytes: &[u8]) -> Result<TemplateBank, String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut json = String::new();
    decoder
        .read_to_string(&mut json)
        .map_err(|e| format!("decompress template bank: {e}"))?;
    let bank: TemplateBank =
        serde_json::from_str(&json).map_err(|e| format!("parse template bank: {e}"))?;
    if bank.format_version != BANK_FORMAT_VERSION {
        return Err(format!(
            "unsupported template bank format version {}",
            bank.format_version
        ));
    }
    Ok(bank)
}

/// Return all embedded historical reference banks.
///
/// # Errors
/// Returns an error if an embedded bank fails to decompress or parse.
pub fn embedded_banks() -> Result<&'static [TemplateBank], String> {
    static CACHE: OnceLock<Result<Vec<TemplateBank>, String>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            EMBEDDED_BANKS
                .iter()
                .map(|raw| decode_bank_gz(raw))
                .collect()
        })
        .as_deref()
        .map_err(Clone::clone)
}

/// Record all unique font files in `spec` using the currently linked `FreeType`.
///
/// # Errors
/// Returns an error if any font file cannot be read or rasterised by `FreeType`.
pub fn record_spec(
    spec: &FontSpec,
    alphabet: &[char],
    freetype_version: &str,
) -> Result<TemplateBank, String> {
    let lib = freetype::Library::init().map_err(|e| format!("freetype: {e}"))?;
    let mut paths = vec![spec.regular.as_path()];
    if let Some(p) = spec.bold.as_deref() {
        paths.push(p);
    }
    if let Some(p) = spec.italic.as_deref() {
        paths.push(p);
    }
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        entries.push(record_face(
            &lib,
            path,
            spec.pixel_size,
            alphabet,
            freetype_version,
        )?);
    }
    Ok(TemplateBank {
        format_version: BANK_FORMAT_VERSION,
        entries,
    })
}

fn record_face(
    lib: &freetype::Library,
    path: &Path,
    pixel_size: u32,
    alphabet: &[char],
    freetype_version: &str,
) -> Result<BankEntry, String> {
    let (face, font_sha256) = load_face_bytes(lib, path, pixel_size)?;
    let (ascent, descent, cell_width) = derived_metrics(&face)?;
    let font_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let mut glyphs = Vec::new();
    for hint in Hint::ALL {
        for &ch in alphabet {
            if let Some(raw) = render_glyph(&face, ch, hint)? {
                glyphs.push(RecordedGlyph {
                    ch,
                    hint,
                    left: raw.left,
                    top: raw.top,
                    w: raw.w,
                    h: raw.h,
                    cov_hex: encode_hex(&raw.bitmap),
                });
            }
        }
    }
    Ok(BankEntry {
        freetype_version: freetype_version.to_string(),
        font_name,
        font_sha256,
        pixel_size,
        ascent,
        descent,
        cell_width,
        glyphs,
    })
}

/// Write a `TemplateBank` as deterministic gzip-compressed JSON (`mtime = 0`).
///
/// # Errors
/// Returns an error if serialization, compression, or writing fails.
pub fn write_bank_gz(bank: &TemplateBank, out_path: &Path) -> Result<(), String> {
    let json = serde_json::to_vec(bank).map_err(|e| format!("serialize bank: {e}"))?;
    let mut encoder = GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::best());
    encoder
        .write_all(&json)
        .map_err(|e| format!("compress bank: {e}"))?;
    let gz = encoder
        .finish()
        .map_err(|e| format!("finish bank gzip: {e}"))?;
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(out_path, gz).map_err(|e| format!("{}: {e}", out_path.display()))
}

fn template_matches_existing(existing: &[Template], cand: &Template) -> bool {
    existing.iter().any(|t| {
        t.ch == cand.ch
            && t.style == cand.style
            && t.hint == cand.hint
            && t.x == cand.x
            && t.y == cand.y
            && t.w == cand.w
            && t.h == cand.h
            && t.cov == cand.cov
    })
}

/// Append recorded historical templates matching `(font_sha256, pixel_size)`
/// for characters in `alphabet`, skipping bit-identical duplicates already
/// rendered at runtime.
pub(crate) fn append_matching_templates(
    font_sha256: &str,
    pixel_size: u32,
    style: Style,
    ascent: i32,
    alphabet: &[char],
    out: &mut Vec<Template>,
) -> Result<(), String> {
    let wanted: HashSet<char> = alphabet.iter().copied().collect();
    for bank in embedded_banks()? {
        for entry in &bank.entries {
            if entry.font_sha256 != font_sha256 || entry.pixel_size != pixel_size {
                continue;
            }
            append_entry_templates(entry, style, ascent, &wanted, out)?;
        }
    }
    Ok(())
}

fn append_entry_templates(
    entry: &BankEntry,
    style: Style,
    ascent: i32,
    wanted: &HashSet<char>,
    out: &mut Vec<Template>,
) -> Result<(), String> {
    for g in &entry.glyphs {
        if !wanted.contains(&g.ch) {
            continue;
        }
        let cov = decode_cov(&g.cov_hex, g.w, g.h)?;
        let cand = Template {
            ch: g.ch,
            style,
            hint: g.hint,
            x: g.left,
            y: ascent - g.top,
            w: g.w,
            h: g.h,
            cov,
        };
        if !template_matches_existing(out, &cand) {
            out.push(cand);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::{FontModel, alphabet};

    #[test]
    fn embedded_bank_has_provenance_and_valid_glyphs() {
        let banks = embedded_banks().expect("embedded banks must decode");
        assert!(!banks.is_empty());
        let ft213 = &banks[0];
        assert_eq!(ft213.format_version, BANK_FORMAT_VERSION);
        assert_eq!(ft213.entries.len(), 3);
        for entry in &ft213.entries {
            assert_eq!(entry.freetype_version, "2.13.2");
            assert_eq!(entry.font_sha256.len(), 64);
            assert_eq!(entry.pixel_size, 20);
            assert_eq!((entry.ascent, entry.descent, entry.cell_width), (17, 6, 12));
            assert!(!entry.glyphs.is_empty());
            for g in &entry.glyphs {
                let cov = decode_cov(&g.cov_hex, g.w, g.h).expect("valid glyph hex");
                assert_eq!(usize::try_from(g.w * g.h), Ok(cov.len()));
            }
        }
    }

    #[test]
    fn bank_augments_recorded_font_and_skips_unrecorded_sizes() {
        let regular = Path::new("/usr/share/fonts/liberation/LiberationMono-Regular.ttf");
        let alpha = alphabet([]);
        let spec20 = FontSpec {
            family: "Liberation Mono".into(),
            pixel_size: 20,
            regular: regular.to_path_buf(),
            bold: None,
            italic: None,
            ascent: None,
            descent: None,
            cell_width: None,
        };
        let model20 = FontModel::load(&spec20, &alpha).expect("load 20px");
        assert_eq!((model20.cell_w, model20.ascent, model20.descent), (12, 17, 6));
        assert!(model20.templates.len() >= 492);

        // Overriding ascent shifts both runtime and bank templates identically.
        let mut spec20_shifted = spec20.clone();
        spec20_shifted.ascent = Some(16);
        let shifted = FontModel::load(&spec20_shifted, &['=', '+', '@']).expect("load shifted");
        let base = FontModel::load(&spec20, &['=', '+', '@']).expect("load base");
        assert_eq!(shifted.templates.len(), base.templates.len());
        for (a, b) in base.templates.iter().zip(&shifted.templates) {
            assert_eq!(a.y - 1, b.y, "ascent override must shift every template");
        }

        // An unrecorded pixel size falls back purely to runtime FreeType templates.
        let mut spec16 = spec20;
        spec16.pixel_size = 16;
        let model16 = FontModel::load(&spec16, &['H', 'o', '=', '+']).expect("load 16px");
        assert_eq!(model16.templates.len(), 4 * Hint::ALL.len());
    }

    #[test]
    fn round_trip_gzip_is_deterministic() {
        let bank = TemplateBank {
            format_version: BANK_FORMAT_VERSION,
            entries: vec![BankEntry {
                freetype_version: "2.13.2".into(),
                font_name: "Test.ttf".into(),
                font_sha256: "0".repeat(64),
                pixel_size: 20,
                ascent: 17,
                descent: 6,
                cell_width: 12,
                glyphs: vec![RecordedGlyph {
                    ch: 'A',
                    hint: Hint::Full,
                    left: 1,
                    top: 14,
                    w: 2,
                    h: 2,
                    cov_hex: encode_hex(&[0, 128, 255, 64]),
                }],
            }],
        };
        let encode = |b: &TemplateBank| {
            let json = serde_json::to_vec(b).unwrap();
            let mut enc = GzBuilder::new()
                .mtime(0)
                .write(Vec::new(), Compression::best());
            enc.write_all(&json).unwrap();
            enc.finish().unwrap()
        };
        let a = encode(&bank);
        let b = encode(&bank);
        assert_eq!(a, b);
        let decoded = decode_bank_gz(&a).expect("decode round-trip");
        assert_eq!(decoded.entries.len(), 1);
        assert_eq!(decoded.entries[0].glyphs[0].cov_hex, "0080ff40");
    }
}
