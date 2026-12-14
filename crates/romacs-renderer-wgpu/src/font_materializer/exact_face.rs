//! Exact outline faces, read once and handed to Swash and `HarfRust` as bytes.
//!
//! Layout has already chosen the face (file path or native memory payload,
//! plus face index). The renderer needs nothing but that face's bytes: it
//! builds a Swash [`swash::FontRef`] for scaling and a `HarfRust` font for
//! shaping straight from them, with no font database in between.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use romacs_display_protocol::font::{FontMemoryAsset, FontOutlineAsset};

use super::sources::{FontSourceError, OutlineSource, outline_source};

/// One exact outline face: its bytes, its index in them, and what Swash and
/// synthetic emboldening need to know about it.
#[derive(Clone, Debug)]
pub struct ExactFace {
    source: OutlineSource,
    /// Swash's table offset and cache key, minted once per face: a key made
    /// per glyph would defeat the scale context's per-font caches.
    offset: u32,
    key: swash::CacheKey,
    /// The face's own `OS/2` weight class.
    weight: u16,
    /// `HarfRust`'s tables for the face, read on its first shaping and
    /// shared by every clone.
    shaper_data: SharedShaperData,
}

/// `HarfRust`'s per-face shaping tables, read once.
#[derive(Clone, Default)]
struct SharedShaperData(Arc<OnceLock<harfrust::ShaperData>>);

impl std::fmt::Debug for SharedShaperData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("SharedShaperData").field(&self.0.get().is_some()).finish()
    }
}

impl ExactFace {
    fn open(source: OutlineSource, name: &str) -> Result<Self, FontSourceError> {
        let rejected = || FontSourceError::Rejected { path: name.to_owned() };
        let data = swash::FontDataRef::new(&source.bytes).ok_or_else(rejected)?;
        let font = data.get(source.index as usize).ok_or_else(|| FontSourceError::MissingFace {
            path: name.to_owned(),
            face_index: source.index,
        })?;
        let weight = ttf_parser::Face::parse(&source.bytes, source.index)
            .map_err(|_| rejected())?
            .weight()
            .to_number();
        Ok(Self { offset: font.offset, key: font.key, weight, source, shaper_data: SharedShaperData::default() })
    }

    /// The face as Swash reads it.
    #[must_use]
    pub fn swash(&self) -> swash::FontRef<'_> {
        swash::FontRef { data: &self.source.bytes, offset: self.offset, key: self.key }
    }

    /// The SFNT bytes holding the face.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.source.bytes
    }

    /// The face's index in [`Self::bytes`].
    #[must_use]
    pub fn index(&self) -> u32 {
        self.source.index
    }

    /// The face as `HarfRust` reads it, with its shaping tables.
    #[must_use]
    pub fn shaper_font(&self) -> Option<(harfrust::FontRef<'_>, &harfrust::ShaperData)> {
        let font = harfrust::FontRef::from_index(self.bytes(), self.index()).ok()?;
        let data = self.shaper_data.0.get_or_init(|| harfrust::ShaperData::new(&font));
        Some((font, data))
    }

    /// The face's own weight class.
    #[must_use]
    pub fn weight(&self) -> u16 {
        self.weight
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum ExactFaceKey {
    File { path: String, face_index: u32 },
    Memory(FontMemoryAsset),
}

impl ExactFaceKey {
    fn from_asset(asset: &FontOutlineAsset) -> Self {
        match asset {
            FontOutlineAsset::File(asset) => Self::File {
                path: asset.path().to_owned(),
                face_index: asset.face_index(),
            },
            FontOutlineAsset::Memory(asset) => Self::Memory(asset.clone()),
        }
    }
}

/// Exact outline faces by durable identity.
///
/// A file is read once however many of its collection faces are used.
/// Failures are cached too, so a bad platform answer costs a hash lookup per
/// glyph rather than file I/O; [`Self::retry_failed`] makes them retryable at
/// a font-generation boundary.
#[derive(Debug, Default)]
pub struct ExactFaceCache {
    files: HashMap<String, Arc<Vec<u8>>>,
    faces: HashMap<ExactFaceKey, Result<ExactFace, FontSourceError>>,
}

impl ExactFaceCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The exact face ASSET names, opening it on first use.
    ///
    /// # Errors
    /// Returns the cached or newly encountered error if the asset cannot be
    /// read or decoded, or its requested face cannot be opened.
    pub fn load(&mut self, asset: &FontOutlineAsset) -> Result<&ExactFace, FontSourceError> {
        let key = ExactFaceKey::from_asset(asset);
        if !self.faces.contains_key(&key) {
            let opened = self.open(asset);
            if let Err(error) = &opened {
                tracing::warn!(target: "font_boundary", %error, "exact outline face is unavailable");
            }
            self.faces.insert(key.clone(), opened);
        }
        match self.faces.get(&key) {
            Some(Ok(face)) => Ok(face),
            Some(Err(error)) => Err(error.clone()),
            None => Err(FontSourceError::Rejected { path: asset_name(asset).to_owned() }),
        }
    }

    /// Forget failed opens, keeping the faces that opened.
    pub fn retry_failed(&mut self) {
        self.faces.retain(|_, result| result.is_ok());
    }

    fn open(&mut self, asset: &FontOutlineAsset) -> Result<ExactFace, FontSourceError> {
        let source = match asset {
            FontOutlineAsset::File(asset) => self.file_source(asset.path(), asset.face_index())?,
            FontOutlineAsset::Memory(asset) => OutlineSource {
                bytes: asset.shared_bytes(),
                index: asset.face_index(),
            },
        };
        ExactFace::open(source, asset_name(asset))
    }

    fn file_source(&mut self, path: &str, face_index: u32) -> Result<OutlineSource, FontSourceError> {
        let bytes = match self.files.get(path) {
            Some(bytes) => Arc::clone(bytes),
            None => Arc::new(std::fs::read(path).map_err(|error| FontSourceError::Read {
                path: path.to_owned(),
                reason: error.to_string(),
            })?),
        };
        let source = outline_source(path, Arc::clone(&bytes), face_index)?;
        // Keep the file only when its faces read straight from it; a decoded
        // webfont face holds its own bytes.
        if Arc::ptr_eq(&source.bytes, &bytes) {
            self.files.insert(path.to_owned(), bytes);
        }
        Ok(source)
    }
}

fn asset_name(asset: &FontOutlineAsset) -> &str {
    match asset {
        FontOutlineAsset::File(asset) => asset.path(),
        FontOutlineAsset::Memory(asset) => asset.key(),
    }
}

#[cfg(test)]
#[path = "exact_face/tests/exact_face_test.rs"]
mod tests;
