//! The CPU decoder chain the display, the GUI host and the attach helper
//! share: encoded bytes or a file to realized RGBA pixels, GNU's metadata
//! and masks.  No GPU.

use romacs_display_protocol::image::EncodedBytes;
use romacs_display_protocol::image_diagnostic::{ImageDiagnostic, ImageLoadIdentity};
use romacs_display_protocol::px;
use romacs_display_protocol::{
    ImageColorContext, ImageEmbeddedMetadata, ImageFrameIndex, ImageHeuristicMask,
    ImageLayoutExtent, ImageMaskKind, ImageMaskPolicy, ImageNativeExtent, ImageRasterExtent,
    ImageRealization, ImageReportedExtent, ImageRotation, ImageSequenceId, ImageSequenceRetirement,
    ImageSizeSpec, ResolvedImageGeometry,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::image_sequence::{ImageSequenceCache, ImageSequenceResolution};

/// Decode image bytes without the `image` crate's 512 MiB default allocation cap.
fn decode_image_bytes(data: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    reader.limits(image::Limits::no_limits());
    reader.decode()
}

pub const MAX_TEXTURE_SIZE: u32 = 4096;

/// Clamp to the renderer's texture limit, preserving aspect ratio.
///
/// This is a GPU constraint only — GNU's `:max-width`/`:max-height` are applied
/// by `ImageSizeSpec::desired`, which knows the native size and so can keep the
/// aspect ratio against the right numbers.
#[must_use]
pub fn constrain_dimensions(width: u32, height: u32) -> (u32, u32) {
    let mut width = width;
    let mut height = height;
    let width_limit = MAX_TEXTURE_SIZE;
    let height_limit = MAX_TEXTURE_SIZE;

    if width > width_limit {
        height = px::extent64(f64::from(height) * f64::from(width_limit) / f64::from(width));
        width = width_limit;
    }
    if height > height_limit {
        width = px::extent64(f64::from(width) * f64::from(height_limit) / f64::from(height));
        height = height_limit;
    }

    (width.max(1), height.max(1))
}

#[must_use]
pub fn constrain_raster_extent(extent: ImageRasterExtent) -> ImageRasterExtent {
    let (width, height) = constrain_dimensions(extent.width(), extent.height());
    ImageRasterExtent::new(width, height)
}

/// The geometry a decode realizes to, raster clamped by the texture limit.
#[must_use]
pub fn realized_geometry(
    extent: ImageNativeExtent,
    size: ImageSizeSpec,
    realization: ImageRealization,
) -> ResolvedImageGeometry {
    let geometry = realization.resolve_geometry(size, extent, ImageRotation::None);
    geometry.with_raster(constrain_raster_extent(geometry.raster()))
}

/// Pixels directly emitted by a decoder before an image spec is realized.
pub struct NativePixels {
    pub extent: ImageNativeExtent,
    pub rgba: Vec<u8>,
    pub embedded: ImageEmbeddedMetadata,
}

/// Pixels whose layout, GNU-reported, and GPU extents were resolved together.
pub struct DecodedPixels {
    pub geometry: ResolvedImageGeometry,
    pub rgba: Vec<u8>,
    pub mask: ImageMaskKind,
    pub embedded: ImageEmbeddedMetadata,
}

impl NativePixels {
    #[must_use]
    pub fn raster(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            extent: ImageNativeExtent::new(width, height),
            rgba,
            embedded: ImageEmbeddedMetadata::default(),
        }
    }

    #[must_use]
    pub fn from_raster_tuple((width, height, rgba): (u32, u32, Vec<u8>)) -> Self {
        Self::raster(width, height, rgba)
    }

    /// Resolve the spec's requested size against the decoded native size, then
    /// realize to texture pixels.
    ///
    /// This is where GNU's `compute_image_size` lands: the size cannot be known
    /// before decoding, so `:width`/`:height`/`:max-*` are applied here rather
    /// than as a bounding box handed to the decoder. With `AxisSize::Native` on
    /// both axes this reduces to `layout_dimension`, the previous behavior.
    #[must_use]
    pub fn realize_bitmap(
        self,
        size: ImageSizeSpec,
        rotation: ImageRotation,
        realization: ImageRealization,
        mask_policy: ImageMaskPolicy,
    ) -> Option<DecodedPixels> {
        self.realize_bitmap_with_intrinsic_alpha(size, rotation, realization, mask_policy, false)
    }

    #[must_use]
    pub fn realize_bitmap_with_intrinsic_alpha(
        mut self,
        size: ImageSizeSpec,
        rotation: ImageRotation,
        realization: ImageRealization,
        mask_policy: ImageMaskPolicy,
        intrinsic_alpha: bool,
    ) -> Option<DecodedPixels> {
        let source_mask = classify_source_alpha(&self.rgba, intrinsic_alpha);
        let mask = apply_mask_policy_with_source(
            &mut self.rgba,
            self.extent.dimensions(),
            mask_policy,
            source_mask,
        );
        let geometry = realized_geometry(self.extent, size, realization);
        let (raster_width, raster_height) = geometry.raster().dimensions();
        let (native_width, native_height) = self.extent.dimensions();
        let rgba = if geometry.raster() == ImageRasterExtent::new(native_width, native_height) {
            self.rgba
        } else {
            let source = image::RgbaImage::from_raw(native_width, native_height, self.rgba)?;
            image::imageops::resize(
                &source,
                raster_width,
                raster_height,
                image::imageops::FilterType::Lanczos3,
            )
            .into_raw()
        };
        // GNU rotates AFTER sizing, so `:width` sizes the upright image and the
        // turn then exchanges the axes (src/image.c:3169-3201). Quarter turns
        // are lossless, which is exactly why GNU only offers multiples of 90.
        let rgba = match rotation {
            ImageRotation::None => rgba,
            turn => {
                let source = image::RgbaImage::from_raw(raster_width, raster_height, rgba)?;
                let turned = match turn {
                    ImageRotation::Quarter => image::imageops::rotate90(&source),
                    ImageRotation::Half => image::imageops::rotate180(&source),
                    ImageRotation::ThreeQuarter => image::imageops::rotate270(&source),
                    ImageRotation::None => unreachable!("handled above"),
                };
                turned.into_raw()
            }
        };
        Some(DecodedPixels {
            geometry: geometry.oriented(rotation),
            rgba,
            mask,
            embedded: self.embedded,
        })
    }
}

/// The mask identity of an RGBA buffer, as GNU's `:mask` reads it.
///
/// Continuous alpha is a different fact from a clipping mask, and the
/// distinction is made from the decoded source pixels rather than from
/// interpolated ones: the renderer may store both as RGBA, but storage must not
/// collapse them into one semantic state.
#[must_use]
pub fn classify_alpha(rgba: &[u8]) -> ImageMaskKind {
    let mut has_transparent = false;
    for alpha in rgba.iter().skip(3).step_by(4).copied() {
        match alpha {
            255 => {}
            0 => has_transparent = true,
            _ => return ImageMaskKind::AlphaChannel,
        }
    }
    if has_transparent {
        ImageMaskKind::Clipping
    } else {
        ImageMaskKind::None
    }
}

/// Intrinsic PNG alpha is an image channel, even if its samples are binary.
#[must_use]
pub fn png_intrinsic_alpha(info: &png::Info<'_>) -> bool {
    matches!(
        info.color_type,
        png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
    ) && info.trns.is_none()
}

#[must_use]
pub fn classify_source_alpha(rgba: &[u8], intrinsic_alpha: bool) -> ImageMaskKind {
    match classify_alpha(rgba) {
        ImageMaskKind::Clipping if intrinsic_alpha => ImageMaskKind::AlphaChannel,
        kind => kind,
    }
}

#[must_use]
pub fn most_frequent_corner_rgb(rgba: &[u8], (width, height): (u32, u32)) -> [u8; 3] {
    let pixel = |x: u32, y: u32| {
        let offset = ((y * width + x) * 4) as usize;
        [rgba[offset], rgba[offset + 1], rgba[offset + 2]]
    };
    let corners = [
        pixel(0, 0),
        pixel(width - 1, 0),
        pixel(width - 1, height - 1),
        pixel(0, height - 1),
    ];
    let mut best = corners[0];
    let mut best_count = 0;
    for candidate in corners {
        let count = corners
            .iter()
            .filter(|corner| **corner == candidate)
            .count();
        if count > best_count {
            best = candidate;
            best_count = count;
        }
    }
    best
}

#[must_use]
pub fn rgb16_to_rgb8(rgb: [u16; 3]) -> [u8; 3] {
    rgb.map(|component| u8::try_from((u32::from(component) + 128) / 257).unwrap_or(u8::MAX))
}

/// Apply GNU's image-mask policy at the decoder boundary.
///
/// This runs before bitmap scaling so mask identity describes the decoded
/// source, rather than alpha values introduced by interpolation. The renderer
/// may store each variant in RGBA, but storage must not collapse clipping masks
/// and continuous alpha into one semantic state.
pub fn apply_mask_policy(
    rgba: &mut [u8],
    dimensions: (u32, u32),
    policy: ImageMaskPolicy,
) -> ImageMaskKind {
    let source_mask = classify_alpha(rgba);
    apply_mask_policy_with_source(rgba, dimensions, policy, source_mask)
}

pub fn apply_mask_policy_with_source(
    rgba: &mut [u8],
    dimensions: (u32, u32),
    policy: ImageMaskPolicy,
    source_mask: ImageMaskKind,
) -> ImageMaskKind {
    match policy {
        ImageMaskPolicy::Preserve => source_mask,
        ImageMaskPolicy::Suppress => {
            let mask = source_mask;
            if mask.has_clipping_mask() {
                for alpha in rgba.iter_mut().skip(3).step_by(4) {
                    *alpha = 255;
                }
                ImageMaskKind::None
            } else {
                // GNU's `:mask nil` clears only `img->mask`; it does not
                // discard continuous alpha represented by the image itself.
                mask
            }
        }
        ImageMaskPolicy::Heuristic(heuristic) => {
            let background = match heuristic {
                ImageHeuristicMask::FourCorners => most_frequent_corner_rgb(rgba, dimensions),
                ImageHeuristicMask::Rgb16(rgb) => rgb16_to_rgb8(rgb),
            };
            for pixel in rgba.chunks_exact_mut(4) {
                pixel[3] = if pixel[..3] == background { 0 } else { 255 };
            }
            ImageMaskKind::Clipping
        }
    }
}

/// Facts published with a completed decoded image realization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageMetadata {
    pub layout: ImageLayoutExtent,
    pub reported: ImageReportedExtent,
    /// GNU's four-corner background guess, encoded as 0x00RRGGBB.
    pub background: u32,
    /// Whether GNU's four-corner mask heuristic classifies the background as transparent.
    pub background_transparent: bool,
    /// The decoded alpha representation, independent of its RGBA storage.
    pub mask: ImageMaskKind,
    /// Decoder-owned metadata returned by GNU's `image-metadata`.
    pub embedded: ImageEmbeddedMetadata,
}

/// CPU-only semantic decode source. No GPU or render-command capability.
pub enum SemanticImageSource {
    File(String),
    Data {
        data: EncodedBytes,
        resources: crate::svg::SvgResourceContext,
    },
}

/// Immutable inputs required for a complete semantic decode, not a header probe.
pub struct SemanticImageRequest {
    pub source: SemanticImageSource,
    pub size: ImageSizeSpec,
    pub rotation: ImageRotation,
    pub realization: ImageRealization,
    pub colors: ImageColorContext,
    pub mask: ImageMaskPolicy,
    pub frame: ImageFrameIndex,
    pub sequence: ImageSequenceId,
    pub limit: romacs_display_protocol::ImageSizeLimit,
    pub identity: ImageLoadIdentity,
}

/// Fully decoded immutable pixels, reusable for residency without re-reading
/// sources or re-evaluating SVG resources after semantic admission.
#[derive(Debug)]
pub struct SemanticImageDecoded {
    pub metadata: ImageMetadata,
    pub geometry: ResolvedImageGeometry,
    pub data: Vec<u8>,
}

impl SemanticImageDecoded {
    fn from_pixels(pixels: DecodedPixels) -> Self {
        Self {
            metadata: Decode::metadata_from_rgba(
                pixels.geometry,
                &pixels.rgba,
                pixels.mask,
                pixels.embedded,
            ),
            geometry: pixels.geometry,
            data: pixels.rgba,
        }
    }

    #[must_use]
    pub fn metadata(&self) -> &ImageMetadata {
        &self.metadata
    }
    #[must_use]
    pub fn size_bytes(&self) -> usize {
        self.data.len()
    }
}

/// Decoder-owned sequence state for synchronous semantic queries. Its lifetime
/// and retirement are independent of renderer residency and GPU reset.
pub struct SemanticImageDecoder {
    pub sequences: Arc<ImageSequenceCache>,
    pub sequence_bytes: AtomicU64,
}

impl Default for SemanticImageDecoder {
    fn default() -> Self {
        Self {
            sequences: Arc::new(ImageSequenceCache::new()),
            sequence_bytes: AtomicU64::default(),
        }
    }
}

/// Reservation made before submission, so retirement fences even queued jobs.
pub use crate::image_sequence::ImageSequenceReservation as SemanticImageSequenceReservation;

impl SemanticImageDecoder {
    pub fn reserve_sequence(&self, sequence: ImageSequenceId) -> SemanticImageSequenceReservation {
        self.sequences.reserve(sequence)
    }

    pub fn retire(&self, retirement: ImageSequenceRetirement) {
        self.sequences.retire(retirement);
        self.sequences.publish_size_snapshot(&self.sequence_bytes);
    }

    pub fn cached_size_bytes(&self) -> usize {
        usize::try_from(self.sequence_bytes.load(Ordering::Acquire)).unwrap_or(usize::MAX)
    }

    /// Fully decode and realize pixels using the production decoder chain.
    /// Admission and decoding use the same byte snapshot. Metadata is computed
    /// only after the whole decode finishes; a header is not an answer.
    ///
    /// # Errors
    /// Returns the source, size or decoding diagnostic from [`Self::decode_pixels`].
    pub fn decode(&self, request: SemanticImageRequest) -> Result<ImageMetadata, ImageDiagnostic> {
        self.decode_pixels(request).map(|decoded| decoded.metadata)
    }

    /// Decode the admitted source and return both pixels and metadata.
    ///
    /// # Errors
    /// Reports unreadable sources, inadmissible dimensions or a failed decode.
    pub fn decode_pixels(
        &self,
        request: SemanticImageRequest,
    ) -> Result<SemanticImageDecoded, ImageDiagnostic> {
        let identity = &request.identity;
        let (failure, data, resources) = match request.source {
            SemanticImageSource::File(path) => {
                let failure = DecodeFailureSource::File { path: path.clone() };
                let data = std::fs::read(&path)
                    .map(EncodedBytes::new)
                    .map_err(|_| failure.diagnostic(identity))?;
                (failure, data, crate::svg::SvgResourceContext::BaseUri(path))
            }
            SemanticImageSource::Data { data, resources } => (
                DecodeFailureSource::Bytes { data: data.clone() },
                data,
                resources,
            ),
        };
        if crate::image_probe::admit(
            crate::image_probe::ImageProbeSource::Data(&data),
            request.limit,
        )
        .is_err()
        {
            return Err(ImageDiagnostic::InvalidSize);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            Decode::decode_data(
                data,
                request.size,
                request.rotation,
                request.colors,
                request.realization,
                request.mask,
                request.frame,
                resources,
                &self.sequences,
                request.sequence,
            )
        }));
        self.sequences.publish_size_snapshot(&self.sequence_bytes);
        match result {
            Ok(Some(pixels)) => Ok(SemanticImageDecoded::from_pixels(pixels)),
            Ok(None) | Err(_) => Err(failure.diagnostic(identity)),
        }
    }
}

/// What a decode job can still say about a source once the decode chain has
/// collapsed every reason to `None`.
///
/// The chain that answers `Option` — raster decode, XPM, XBM, SVG — loses its
/// reason at every fallback: each format that cannot read the bytes hands them
/// to the next. GNU does not have this problem because each of its loaders
/// checks its own signature and reports its own decoder's message, so the
/// reason is recovered here from the two facts that survive: which source was
/// asked for, and what its bytes turned out to be.
pub enum DecodeFailureSource {
    /// A `:file` source, named by the path a load command was given.
    File { path: String },
    /// A `:data` source, whose bytes are already in hand.
    Bytes { data: EncodedBytes },
}

impl DecodeFailureSource {
    #[must_use]
    pub fn diagnostic(&self, identity: &ImageLoadIdentity) -> ImageDiagnostic {
        // A source that arrived without a specification has no declared type
        // and no printed spec, so there is no GNU sentence that is true of it.
        if identity.is_unspecified() {
            return ImageDiagnostic::NotDrawable;
        }
        match self {
            // GNU asks `emacs_open` first and only then checks the signature
            // (`src/image.c:8282-8303`), so "the file is not there" and "the
            // file is not a PNG" are different sentences. Re-reading on the
            // failure path is what recovers that distinction: it happens once,
            // only when the decode has already failed.
            Self::File { path } => match std::fs::read(path) {
                Err(_) => identity.not_found(),
                Ok(bytes) => Self::from_bytes(identity, &bytes),
            },
            Self::Bytes { data } => Self::from_bytes(identity, data.as_slice()),
        }
    }

    #[must_use]
    pub fn from_bytes(identity: &ImageLoadIdentity, data: &[u8]) -> ImageDiagnostic {
        if image::guess_format(data).is_err() {
            return identity.wrong_format();
        }
        // The format was recognised and the decode failed inside it, which is
        // GNU's `PNG error: %s` / `Error reading JPEG image ...` arm.
        let format = identity.format().clone();
        match decode_image_bytes(data) {
            // Map UnexpectedEof to libpng's `Read error`; keep other messages verbatim (image.c:8184).
            Err(image::ImageError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                ImageDiagnostic::FormatError {
                    format,
                    detail: "Read error".to_owned(),
                }
            }
            Err(error) => ImageDiagnostic::FormatError {
                format,
                detail: error.to_string(),
            },
            Ok(_) => ImageDiagnostic::NotDrawable,
        }
    }
}

/// The CPU decoder chain: every format to realized pixels.
pub struct Decode;

impl Decode {
    /// Decode image data with size constraints
    #[allow(clippy::too_many_arguments)]
    pub fn decode_data(
        data: impl AsRef<[u8]>,
        size: ImageSizeSpec,
        rotation: ImageRotation,
        colors: ImageColorContext,
        realization: ImageRealization,
        mask: ImageMaskPolicy,
        frame: ImageFrameIndex,
        resources: crate::svg::SvgResourceContext,
        sequence_cache: &ImageSequenceCache,
        sequence: ImageSequenceId,
    ) -> Option<DecodedPixels> {
        let data = data.as_ref();
        let animation = sequence_cache.resolve(sequence, data, frame);
        if let Some(pixels) =
            Self::decode_raster_data(data, animation, size, rotation, realization, mask)
        {
            return Some(pixels);
        }
        // Only frame zero can use a static XPM or XBM fallback.
        if frame.is_first()
            && let Some(bitmap) =
                crate::xpm::decode_xpm_data(data, colors.frame_foreground().rgb8()).or_else(|| {
                    crate::xbm::decode_xbm_data(
                        data,
                        colors.foreground().rgba8(),
                        colors.background_rgba8(),
                    )
                })
        {
            return NativePixels::from_raster_tuple(bitmap).realize_bitmap(
                size,
                rotation,
                realization,
                mask,
            );
        }
        Self::decode_svg_data(data, size, rotation, realization, colors, mask, resources)
    }

    /// Decode a raster source while preserving multi-frame semantics.
    ///
    /// `DynamicImage` intentionally represents one still image and therefore
    /// drops both frame selection and animation metadata. Route animated
    /// formats through `AnimationDecoder` first, then use the still-image path
    /// only for frame zero.
    fn decode_raster_data(
        data: &[u8],
        animation: ImageSequenceResolution,
        size: ImageSizeSpec,
        rotation: ImageRotation,
        realization: ImageRealization,
        mask_policy: ImageMaskPolicy,
    ) -> Option<DecodedPixels> {
        match animation {
            ImageSequenceResolution::Frame(frame) => {
                let (width, height) = frame.dimensions();
                let (rgba, embedded) = frame.into_parts();
                NativePixels {
                    extent: ImageNativeExtent::new(width, height),
                    rgba,
                    embedded,
                }
                .realize_bitmap(size, rotation, realization, mask_policy)
            }
            ImageSequenceResolution::MissingFrame => None,
            ImageSequenceResolution::NotAnimated => {
                Self::decode_still_image(data, size, rotation, realization, mask_policy)
            }
        }
    }

    /// Decode a still raster source whole, then realize it.
    #[must_use]
    pub fn decode_still_image(
        data: impl AsRef<[u8]>,
        size: ImageSizeSpec,
        rotation: ImageRotation,
        realization: ImageRealization,
        mask_policy: ImageMaskPolicy,
    ) -> Option<DecodedPixels> {
        let data = data.as_ref();
        let intrinsic_alpha = data.starts_with(b"\x89PNG\r\n\x1a\n")
            && png::Decoder::new(std::io::Cursor::new(data))
                .read_info()
                .is_ok_and(|reader| png_intrinsic_alpha(reader.info()));
        Self::decode_whole(data)?.realize_bitmap_with_intrinsic_alpha(
            size,
            rotation,
            realization,
            mask_policy,
            intrinsic_alpha,
        )
    }

    /// Whole-image decode through the `image` crate.
    #[must_use]
    pub fn decode_whole(data: impl AsRef<[u8]>) -> Option<NativePixels> {
        Self::process_image(decode_image_bytes(data.as_ref()).ok()?)
    }

    #[must_use]
    pub fn metadata_from_rgba(
        geometry: ResolvedImageGeometry,
        rgba: &[u8],
        mask_kind: ImageMaskKind,
        embedded: ImageEmbeddedMetadata,
    ) -> ImageMetadata {
        let (raster_width, raster_height) = geometry.raster().dimensions();
        let pixel = |x: u32, y: u32| {
            let offset = ((y * raster_width + x) * 4) as usize;
            [
                rgba[offset],
                rgba[offset + 1],
                rgba[offset + 2],
                rgba[offset + 3],
            ]
        };
        let corners = [
            pixel(0, 0),
            pixel(raster_width - 1, 0),
            pixel(raster_width - 1, raster_height - 1),
            pixel(0, raster_height - 1),
        ];
        let most_frequent = |values: [[u8; 4]; 4], key: fn([u8; 4]) -> u32| {
            let mut best = values[0];
            let mut best_count = 0;
            for candidate in values {
                let count = values
                    .iter()
                    .filter(|value| key(**value) == key(candidate))
                    .count();
                if count > best_count {
                    best = candidate;
                    best_count = count;
                }
            }
            best
        };
        let background = most_frequent(corners, |pixel| {
            (u32::from(pixel[0]) << 16) | (u32::from(pixel[1]) << 8) | u32::from(pixel[2])
        });
        let mask = most_frequent(corners, |pixel| u32::from(pixel[3] == 0));
        ImageMetadata {
            layout: geometry.layout(),
            reported: geometry.reported(),
            background: (u32::from(background[0]) << 16)
                | (u32::from(background[1]) << 8)
                | u32::from(background[2]),
            background_transparent: mask[3] == 0,
            mask: mask_kind,
            embedded,
        }
    }

    /// Decode SVG data through the platform SVG backend, returning RGBA pixels.
    #[must_use]
    pub fn decode_svg_data(
        data: &[u8],
        size: ImageSizeSpec,
        rotation: ImageRotation,
        realization: ImageRealization,
        colors: ImageColorContext,
        mask_policy: ImageMaskPolicy,
        resources: crate::svg::SvgResourceContext,
    ) -> Option<DecodedPixels> {
        let mut decoded = crate::svg::decode(data, size, rotation, realization, colors, resources)?;
        let mask = apply_mask_policy(
            &mut decoded.rgba,
            decoded.geometry.raster().dimensions(),
            mask_policy,
        );
        Some(DecodedPixels {
            geometry: decoded.geometry,
            rgba: decoded.rgba,
            mask,
            embedded: ImageEmbeddedMetadata::default(),
        })
    }

    /// Decode to NATIVE pixels. Sizing happens in `realize_bitmap`, which is
    /// the only place that knows both the native size and the requested one.
    #[must_use]
    pub fn process_image(img: image::DynamicImage) -> Option<NativePixels> {
        let rgba = img.into_rgba8();
        Some(NativePixels::raster(
            rgba.width(),
            rgba.height(),
            rgba.into_raw(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_TEXTURE_SIZE, constrain_dimensions, rgb16_to_rgb8};

    #[test]
    fn texture_limits_scale_each_axis_before_clamping_to_one() {
        let limit = MAX_TEXTURE_SIZE;
        assert_eq!(constrain_dimensions(u32::MAX, 1), (limit, 1));
        assert_eq!(constrain_dimensions(1, u32::MAX), (1, limit));
        assert_eq!(constrain_dimensions(u32::MAX, u32::MAX), (limit, limit));
        assert_eq!(
            constrain_dimensions(limit * 2, limit + 1),
            (limit, limit / 2)
        );
        assert_eq!(constrain_dimensions(0, 0), (1, 1));
    }

    #[test]
    fn sixteen_bit_channels_round_to_the_nearest_byte() {
        assert_eq!(rgb16_to_rgb8([0, 128, 129]), [0, 0, 1]);
        assert_eq!(rgb16_to_rgb8([65406, 65407, 65535]), [254, 255, 255]);
    }
}
