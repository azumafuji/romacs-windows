//! Durable font file/memory assets and replay descriptors.

use super::ResolvedFontIdentity;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Durable instructions for reopening one exact resolved font on the render
/// thread. Process-local font handles never cross the display protocol.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct FontFileAsset {
    path: String,
    face_index: u32,
}

impl<'de> serde::Deserialize<'de> for FontFileAsset {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct WireAsset {
            path: String,
            face_index: u32,
        }

        let wire = WireAsset::deserialize(deserializer)?;
        Self::new(wire.path, wire.face_index)
            .ok_or_else(|| serde::de::Error::custom("font file asset path must not be empty"))
    }
}

impl FontFileAsset {
    /// Describe one exact collection face in a non-empty local font file.
    pub fn new(path: impl Into<String>, face_index: u32) -> Option<Self> {
        let path = path.into();
        (!path.is_empty()).then_some(Self { path, face_index })
    }

    /// Build the parser-facing asset for a file-backed platform identity.
    ///
    /// This deliberately applies [`ResolvedFontIdentity::file_face_index`]:
    /// Fontconfig's selector may also contain `FreeType` named-instance bits,
    /// which are not part of a font-file collection index.
    #[must_use]
    pub fn from_identity(identity: &ResolvedFontIdentity) -> Option<Self> {
        Self::new(identity.file_path.clone()?, identity.file_face_index())
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub const fn face_index(&self) -> u32 {
        self.face_index
    }
}

/// Immutable font bytes shared by layout, frame snapshots, and rendering.
///
/// The key names the native catalog entity and participates in renderer-cache
/// identity. Bytes are reference-counted so publishing a frame never copies a
/// system font. Native platform handles remain confined to their adapter.
#[derive(Clone, serde::Serialize)]
pub struct FontMemoryAsset {
    key: String,
    bytes: Arc<Vec<u8>>,
    face_index: u32,
}

impl<'de> serde::Deserialize<'de> for FontMemoryAsset {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct WireAsset {
            key: String,
            bytes: Arc<Vec<u8>>,
            face_index: u32,
        }

        let wire = WireAsset::deserialize(deserializer)?;
        Self::new(wire.key, wire.bytes, wire.face_index).ok_or_else(|| {
            serde::de::Error::custom("font memory asset key and bytes must not be empty")
        })
    }
}

impl FontMemoryAsset {
    pub fn new(key: impl Into<String>, bytes: Arc<Vec<u8>>, face_index: u32) -> Option<Self> {
        let key = key.into();
        (!key.is_empty() && !bytes.is_empty()).then_some(Self {
            key,
            bytes,
            face_index,
        })
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    #[must_use]
    pub fn shared_bytes(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.bytes)
    }

    #[must_use]
    pub const fn face_index(&self) -> u32 {
        self.face_index
    }
}

impl fmt::Debug for FontMemoryAsset {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FontMemoryAsset")
            .field("key", &self.key)
            .field("byte_len", &self.bytes.len())
            .field("face_index", &self.face_index)
            .finish()
    }
}

impl PartialEq for FontMemoryAsset {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.face_index == other.face_index
            && (Arc::ptr_eq(&self.bytes, &other.bytes) || self.bytes == other.bytes)
    }
}

impl Eq for FontMemoryAsset {}

impl Hash for FontMemoryAsset {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Native keys are unique within one font-catalog generation. Avoid
        // hashing megabytes of immutable data for every glyph/cache lookup;
        // equality still compares bytes if two keys ever collide.
        self.key.hash(state);
        self.face_index.hash(state);
    }
}

/// The exact bytes of one outline face: a file or a native memory payload,
/// which the renderer hands to Swash and `HarfRust` with no font database
/// in between.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FontOutlineAsset {
    File(FontFileAsset),
    Memory(FontMemoryAsset),
}

impl FontOutlineAsset {
    #[must_use]
    pub const fn face_index(&self) -> u32 {
        match self {
            Self::File(asset) => asset.face_index(),
            Self::Memory(asset) => asset.face_index(),
        }
    }

    #[must_use]
    pub fn file(&self) -> Option<&FontFileAsset> {
        match self {
            Self::File(asset) => Some(asset),
            Self::Memory(_) => None,
        }
    }

    #[must_use]
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::File(_) => None,
            Self::Memory(asset) => Some(asset.bytes()),
        }
    }
}

/// Durable, valid-by-construction instructions for reopening one exact
/// resolved font on the render thread: the outline bytes Swash rasterizes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FontReplay {
    Swash { asset: FontOutlineAsset },
}
