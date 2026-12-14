//! Resolve SVG image references within the source's explicit base directory.

use resvg::usvg;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::bounded_svg_data;

/// Filesystem authority available while parsing an in-memory SVG.
///
/// The isolated variant deliberately has no ambient current-directory
/// fallback.  A base URI is an explicit capability originating in GNU's image
/// spec and is the only way relative raster references can reach the filesystem.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SvgResourceContext {
    #[default]
    Isolated,
    BaseUri(String),
}

pub(super) fn restricted_image_href_resolver(
    resources: &SvgResourceContext,
) -> usvg::ImageHrefResolver<'static> {
    let base_directory = match resources {
        SvgResourceContext::Isolated => None,
        SvgResourceContext::BaseUri(uri) => explicit_base_directory(uri),
    };
    usvg::ImageHrefResolver {
        resolve_data: Box::new(resolve_embedded_image),
        resolve_string: Box::new(move |href, _| {
            resolve_relative_raster(href, base_directory.as_deref())
        }),
    }
}

fn explicit_base_directory(uri: &str) -> Option<PathBuf> {
    // Network base URIs are never fetched. `file://` and ordinary local paths
    // are the filesystem forms GNU packages use here.
    let path = PathBuf::from(uri.strip_prefix("file://").unwrap_or(uri));
    let directory = if path.is_dir() || uri.ends_with(['/', '\\']) {
        path
    } else {
        path.parent()?.to_path_buf()
    };
    directory.canonicalize().ok()
}

fn resolve_relative_raster(href: &str, base_directory: Option<&Path>) -> Option<usvg::ImageKind> {
    let base_directory = base_directory?;
    let relative = Path::new(href);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let candidate = base_directory.join(relative).canonicalize().ok()?;
    if !candidate.starts_with(base_directory) {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(candidate)
        .ok()?
        .read_to_end(&mut data)
        .ok()?;
    validate_embedded_raster(&data)?;
    let raster = raster_image_from_magic(&data)?;
    Some(raster(Arc::new(data)))
}

type Raster = fn(Arc<Vec<u8>>) -> usvg::ImageKind;

pub fn resolve_embedded_image(
    mime: &str,
    data: Arc<Vec<u8>>,
    options: &usvg::Options<'_>,
) -> Option<usvg::ImageKind> {
    let raster: Option<Raster> = match mime {
        "image/jpg" | "image/jpeg" => Some(usvg::ImageKind::JPEG),
        "image/png" => Some(usvg::ImageKind::PNG),
        "image/gif" => Some(usvg::ImageKind::GIF),
        "image/webp" => Some(usvg::ImageKind::WEBP),
        "text/plain" => raster_image_from_magic(&data),
        _ => None,
    };
    if let Some(raster) = raster {
        validate_embedded_raster(&data)?;
        return Some(raster(data));
    }

    let data = bounded_svg_data(&data)?;
    usvg::Tree::from_data_nested(data.as_ref(), options)
        .ok()
        .map(usvg::ImageKind::SVG)
}

fn raster_image_from_magic(data: &[u8]) -> Option<Raster> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(usvg::ImageKind::PNG)
    } else if data.starts_with(&[0xff, 0xd8]) {
        Some(usvg::ImageKind::JPEG)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(usvg::ImageKind::GIF)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some(usvg::ImageKind::WEBP)
    } else {
        None
    }
}

fn validate_embedded_raster(data: &[u8]) -> Option<()> {
    let size = imagesize::blob_size(data).ok()?;
    size.width.checked_mul(size.height)?.checked_mul(4)?;
    Some(())
}
