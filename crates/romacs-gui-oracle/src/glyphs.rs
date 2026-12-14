//! Glyph templates rasterised independently with `FreeType`.
//!
//! romacs rasterises through swash into a wgpu atlas; GNU PGTK through cairo
//! and `FreeType` with its own hinting and gamma. Neither produces the bitmaps
//! here, so neither renderer can bless its own glyphs. Templates are compared
//! by correlation, never by pixel equality, because no two rasterisers agree
//! on antialiasing.

use std::path::Path;

use freetype::face::LoadFlag;

use crate::bank::{append_matching_templates, sha256_hex};
use crate::spec::FontSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Style {
    Regular,
    Bold,
    Italic,
}

/// `FreeType` hinting mode a template was rasterised with.
///
/// Each character gets one template per mode and a cell matches a character
/// if it matches any of them. Measured on `omega-hello`: GNU PGTK (cairo,
/// slight hinting) correlates 1.000 with `Light` on every cell, and romacs
/// (swash) 0.984-0.998 with `Full`; with a single mode, GNU's `H` matched
/// `Full` only one pixel up and its `e` lost to `c`. Variants of one
/// character never vote for another, so this widens legitimate rendering,
/// not the set of characters accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Hint {
    Light,
    Full,
    None,
}

impl Hint {
    pub const ALL: [Hint; 3] = [Hint::Light, Hint::Full, Hint::None];

    fn flag(self) -> LoadFlag {
        match self {
            Hint::Light => LoadFlag::TARGET_LIGHT,
            Hint::Full => LoadFlag::DEFAULT,
            Hint::None => LoadFlag::NO_HINTING,
        }
    }
}

/// One glyph's coverage, positioned relative to its cell's top-left pixel.
#[derive(Clone, Debug)]
pub struct Template {
    pub ch: char,
    pub style: Style,
    pub hint: Hint,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Coverage 0.0..=1.0, row-major `w * h`.
    pub cov: Vec<f32>,
}

impl Template {
    #[must_use]
    pub fn at(&self, i: i32, j: i32) -> f32 {
        self.cov[(j * self.w + i).cast_unsigned() as usize]
    }
}

#[derive(Clone, Debug)]
pub struct FontModel {
    pub cell_w: i32,
    pub ascent: i32,
    pub descent: i32,
    pub templates: Vec<Template>,
}

impl FontModel {
    #[must_use]
    pub fn line_h(&self) -> i32 {
        self.ascent + self.descent
    }
}

/// The candidate alphabet a cell is classified over: printable ASCII, the
/// basic Greek block, and every character the scene declares. Read-back is an
/// argmax over this set, so a wrong glyph reads as the glyph it is.
pub fn alphabet(extra: impl IntoIterator<Item = char>) -> Vec<char> {
    let mut v: Vec<char> = ('!'..='~').collect();
    v.extend('\u{0386}'..='\u{03ce}');
    v.extend(extra);
    v.retain(|c| !c.is_whitespace());
    v.sort_unstable();
    v.dedup();
    v
}

pub(crate) struct RawGlyph {
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
    pub bitmap: Vec<u8>,
}

fn round26(v: impl Into<i64>) -> i32 {
    let value = v.into();
    let rounded = value.saturating_add(32 * value.signum()) / 64;
    i32::try_from(rounded).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

pub(crate) fn load_face_bytes(
    lib: &freetype::Library,
    path: &Path,
    px: u32,
) -> Result<(freetype::Face, String), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sha256 = sha256_hex(&bytes);
    let f = lib
        .new_memory_face(bytes, 0)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.set_pixel_sizes(0, px)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((f, sha256))
}

pub(crate) fn derived_metrics(regular: &freetype::Face) -> Result<(i32, i32, i32), String> {
    let m = regular.size_metrics().ok_or("font has no size metrics")?;
    let ascent = round26(m.ascender);
    let descent = round26(-m.descender);
    regular
        .load_char('0' as usize, LoadFlag::DEFAULT)
        .map_err(|e| format!("advance of 0: {e}"))?;
    let cell_w = round26(regular.glyph().advance().x);
    Ok((ascent, descent, cell_w))
}

pub(crate) fn render_glyph(
    f: &freetype::Face,
    ch: char,
    hint: Hint,
) -> Result<Option<RawGlyph>, String> {
    if f.get_char_index(ch as usize).is_none() {
        return Ok(None);
    }
    f.load_char(ch as usize, LoadFlag::RENDER | hint.flag())
        .map_err(|e| format!("render {ch:?}: {e}"))?;
    let g = f.glyph();
    let bm = g.bitmap();
    let (w, h, pitch) = (bm.width(), bm.rows(), bm.pitch());
    if w == 0 || h == 0 {
        return Ok(None);
    }
    let buf = bm.buffer();
    let stride = usize::try_from(pitch.abs()).map_err(|_| "negative pitch".to_string())?;
    let w_u = usize::try_from(w).map_err(|_| "negative bitmap width".to_string())?;
    let h_u = usize::try_from(h).map_err(|_| "negative bitmap height".to_string())?;
    let mut bitmap = Vec::with_capacity(w_u * h_u);
    for j in 0..h_u {
        bitmap.extend_from_slice(&buf[j * stride..j * stride + w_u]);
    }
    Ok(Some(RawGlyph {
        left: g.bitmap_left(),
        top: g.bitmap_top(),
        w,
        h,
        bitmap,
    }))
}

fn render_face_templates(
    f: &freetype::Face,
    style: Style,
    ascent: i32,
    alphabet: &[char],
    out: &mut Vec<Template>,
) -> Result<(), String> {
    for hint in Hint::ALL {
        for &ch in alphabet {
            let Some(raw) = render_glyph(f, ch, hint)? else {
                continue;
            };
            let cov = raw
                .bitmap
                .into_iter()
                .map(|b| f32::from(b) / 255.0)
                .collect();
            out.push(Template {
                ch,
                style,
                hint,
                x: raw.left,
                y: ascent - raw.top,
                w: raw.w,
                h: raw.h,
                cov,
            });
        }
    }
    Ok(())
}

impl FontModel {
    /// Metrics follow GNU's cairo driver: `ftcrfont.c` sets
    /// `font->ascent = lround (extents.ascent)` and
    /// `font->descent = lround (extents.descent)`, and cairo-ft takes those
    /// extents from the hinted `size->metrics`. The cell width is the
    /// hinted advance of `0`. A spec may override any of the three.
    ///
    /// # Errors
    /// Reports font, metric, glyph rendering or template bank failures.
    pub fn load(spec: &FontSpec, alphabet: &[char]) -> Result<FontModel, String> {
        let lib = freetype::Library::init().map_err(|e| format!("freetype: {e}"))?;
        let (regular, regular_sha) = load_face_bytes(&lib, &spec.regular, spec.pixel_size)?;
        let (def_ascent, def_descent, def_cell_w) = derived_metrics(&regular)?;
        let ascent = spec.ascent.unwrap_or(def_ascent);
        let descent = spec.descent.unwrap_or(def_descent);
        let cell_w = spec.cell_width.unwrap_or(def_cell_w);
        let mut faces = vec![(Style::Regular, regular, regular_sha)];
        if let Some(p) = &spec.bold {
            let (f, sha) = load_face_bytes(&lib, p, spec.pixel_size)?;
            faces.push((Style::Bold, f, sha));
        }
        if let Some(p) = &spec.italic {
            let (f, sha) = load_face_bytes(&lib, p, spec.pixel_size)?;
            faces.push((Style::Italic, f, sha));
        }
        let mut templates = Vec::new();
        for (style, f, _) in &faces {
            render_face_templates(f, *style, ascent, alphabet, &mut templates)?;
        }
        for (style, _, sha) in &faces {
            append_matching_templates(
                sha,
                spec.pixel_size,
                *style,
                ascent,
                alphabet,
                &mut templates,
            )?;
        }
        Ok(FontModel {
            cell_w,
            ascent,
            descent,
            templates,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::round26;

    #[test]
    fn fixed_point_metrics_round_half_pixels_away_from_zero() {
        for (value, nearest) in [(0, 0), (31, 0), (32, 1), (64, 1), (95, 1), (96, 2)] {
            assert_eq!(round26(value), nearest);
            assert_eq!(round26(-value), -nearest);
        }
        assert_eq!(round26(i64::MAX), i32::MAX);
        assert_eq!(round26(i64::MIN), i32::MIN);
    }
}
