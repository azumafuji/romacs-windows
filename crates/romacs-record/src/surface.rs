//! The `surface-frames` class: pictures another process paints for a
//! Romacs surface.
//!
//! A peer (a game, a video player, an emulator) connects to Romacs's
//! display and sends each picture it paints, as pixels in a shared memory
//! region or as a DMA-BUF. Each paint names the peer's own PRODUCER (one
//! per picture it keeps: a view, a layer), which Lisp binds to a surface;
//! a paint of a producer no surface is bound to is dropped. Every paint is
//! acked, dropped or not, so a producer that waits for its ack never
//! deadlocks.
//!
//! Records, little-endian ([`crate::flat`]):
//!
//! | kind | name | from | descriptors | payload |
//! |---|---|---|---|---|
//! | 1 | [`REGION_MAP`] | peer | 1 | region u64, size u64 |
//! | 2 | [`REGION_UNMAP`] | peer | 0 | region u64 |
//! | 3 | [`SHM_PAINT`] | peer | 0 | [`ShmPaint`] |
//! | 4 | [`DMABUF_PAINT`] | peer | one a plane | [`DmabufPaint`] |
//! | 5 | [`ACK`] | Romacs | 0 | producer u64, seq u64 |
//!
//! A region's descriptor is a memfd sealed against shrinking and growing
//! (`F_SEAL_SHRINK | F_SEAL_GROW`) at least SIZE bytes long: reading a
//! mapping whose file shrank would kill the reader, so an unsealed one is
//! refused. `doc/external-surfaces.org` describes the class byte for byte.

use crate::{ClassRange, Error, Reader, Span, Writer};

pub const SURFACE_CLASS: u16 = 5;
pub const SURFACE_NAME: &str = "surface-frames";
pub const SURFACE_VERSION: u16 = 1;

/// Peer: map region REGION, SIZE bytes of the descriptor beside it.
pub const REGION_MAP: u16 = 1;
/// Peer: forget region REGION.
pub const REGION_UNMAP: u16 = 2;
/// Peer: a picture in a mapped region, a [`ShmPaint`].
pub const SHM_PAINT: u16 = 3;
/// Peer: a picture in a DMA-BUF, a [`DmabufPaint`]; its plane descriptors
/// ride beside it, in plane order.
pub const DMABUF_PAINT: u16 = 4;
/// Romacs: paint SEQ of PRODUCER is done with; its buffer may be reused.
pub const ACK: u16 = 5;

/// The largest region a peer may map.
pub const MAX_REGION: u64 = 64 << 20;
/// At most this many planes in a DMA-BUF paint.
pub const MAX_PLANES: usize = 4;
/// Bytes of a pixel in every [`PixelFormat`].
pub const PIXEL_BYTES: u32 = 4;

/// This class as Romacs speaks it.
#[must_use]
pub fn surface_class() -> ClassRange { ClassRange::new(SURFACE_CLASS, SURFACE_NAME, SURFACE_VERSION..=SURFACE_VERSION) }

/// What a peer's surface record can get wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceError {
    /// The payload ended inside a field.
    Truncated,
    /// A pixel format no [`PixelFormat`] names.
    Format(u32),
    /// More planes than [`MAX_PLANES`], or none.
    Planes(u8),
    /// A region size outside `1..=MAX_REGION`.
    RegionSize(u64),
    /// A picture whose size or stride is impossible, or whose rows
    /// overflow 64 bits.
    Geometry,
}

impl From<Error> for SurfaceError {
    fn from(_: Error) -> Self { SurfaceError::Truncated }
}

impl std::fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SurfaceError::Truncated => write!(f, "surface record ends inside a field"),
            SurfaceError::Format(format) => write!(f, "pixel format {format} is unknown"),
            SurfaceError::Planes(count) => write!(f, "{count} planes, not 1 to {MAX_PLANES}"),
            SurfaceError::RegionSize(size) => write!(f, "region of {size} bytes, not 1 to {MAX_REGION}"),
            SurfaceError::Geometry => write!(f, "picture size or stride is impossible"),
        }
    }
}

impl std::error::Error for SurfaceError {}

/// How a shared-memory picture's pixels are laid out: 4 bytes each, colour
/// premultiplied by alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PixelFormat {
    Rgba8Srgb = 1,
    Bgra8Srgb = 2,
    Rgba8Unorm = 3,
    Bgra8Unorm = 4,
}

impl PixelFormat {
    /// The format numbered CODE on the wire.
    ///
    /// # Errors
    /// [`SurfaceError::Format`] for a number no format has.
    pub fn from_wire(code: u32) -> Result<Self, SurfaceError> {
        match code {
            1 => Ok(Self::Rgba8Srgb),
            2 => Ok(Self::Bgra8Srgb),
            3 => Ok(Self::Rgba8Unorm),
            4 => Ok(Self::Bgra8Unorm),
            other => Err(SurfaceError::Format(other)),
        }
    }
}

/// A region to map: REGION's id, and how many bytes of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionMap {
    pub region: u64,
    pub size: u64,
}

impl RegionMap {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> { Writer::default().u64(self.region).u64(self.size).finish() }

    /// # Errors
    /// A short payload, or a size outside `1..=MAX_REGION`.
    pub fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        let mut r = Reader(payload);
        let (region, size) = (r.u64()?, r.u64()?);
        if size == 0 || size > MAX_REGION {
            return Err(SurfaceError::RegionSize(size));
        }
        Ok(Self { region, size })
    }
}

/// The payload of a [`REGION_UNMAP`] of REGION.
#[must_use]
pub fn region_unmap(region: u64) -> Vec<u8> { Writer::default().u64(region).finish() }

/// # Errors
/// A payload shorter than an unmap.
pub fn read_region_unmap(payload: &[u8]) -> Result<u64, SurfaceError> { Ok(Reader(payload).u64()?) }

/// A picture of PRODUCER, its paint SEQ: WIDTH × HEIGHT pixels in FORMAT,
/// rows STRIDE bytes apart from OFFSET in REGION.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShmPaint {
    pub producer: u64,
    pub seq: u64,
    pub region: u64,
    pub offset: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
}

impl ShmPaint {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        Writer::default().u64(self.producer).u64(self.seq).u64(self.region).u64(self.offset)
            .u32(self.width).u32(self.height).u32(self.stride).u32(self.format as u32).finish()
    }

    /// # Errors
    /// A short payload or an unknown format. The geometry is checked by
    /// [`Self::span`].
    pub fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        let mut r = Reader(payload);
        let (producer, seq, region, offset) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
        let (width, height, stride) = (r.u32()?, r.u32()?, r.u32()?);
        let format = PixelFormat::from_wire(r.u32()?)?;
        Ok(Self { producer, seq, region, offset, width, height, stride, format })
    }

    /// The bytes of the region the picture covers: from OFFSET to the end
    /// of its last row's pixels, `(height - 1) * stride + width * 4`.
    ///
    /// # Errors
    /// [`SurfaceError::Geometry`] for an empty picture, a stride shorter
    /// than a row, or a span past 64 bits.
    pub fn span(&self) -> Result<Span, SurfaceError> { picture_span(self.offset, (self.width, self.height), self.stride) }
}

/// The span of a WIDTH × HEIGHT picture at OFFSET with rows STRIDE apart.
fn picture_span(offset: u64, (width, height): (u32, u32), stride: u32) -> Result<Span, SurfaceError> {
    let row = width.checked_mul(PIXEL_BYTES).ok_or(SurfaceError::Geometry)?;
    if width == 0 || height == 0 || stride < row {
        return Err(SurfaceError::Geometry);
    }
    let len = u64::from(height - 1).checked_mul(u64::from(stride)).and_then(|rows| rows.checked_add(u64::from(row)));
    let len = len.filter(|len| offset.checked_add(*len).is_some()).ok_or(SurfaceError::Geometry)?;
    Ok(Span { offset, len })
}

/// One plane of a DMA-BUF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plane {
    pub stride: u32,
    pub offset: u64,
    pub size: u64,
}

/// A picture of PRODUCER, its paint SEQ: WIDTH × HEIGHT pixels of DRM
/// format FOURCC with MODIFIER, in PLANES.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmabufPaint {
    pub producer: u64,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<Plane>,
}

impl DmabufPaint {
    /// Its payload, of its first [`MAX_PLANES`] planes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let count = self.planes.iter().take(MAX_PLANES).fold(0_u8, |n, _| n + 1);
        let mut w = Writer::default().u64(self.producer).u64(self.seq).u32(self.width).u32(self.height)
            .u32(self.fourcc).u64(self.modifier).u8(count);
        for plane in self.planes.iter().take(MAX_PLANES) {
            w = w.u32(plane.stride).u64(plane.offset).u64(plane.size);
        }
        w.finish()
    }

    /// # Errors
    /// A short payload, or a plane count outside `1..=MAX_PLANES`.
    pub fn decode(payload: &[u8]) -> Result<Self, SurfaceError> {
        let mut r = Reader(payload);
        let (producer, seq, width, height) = (r.u64()?, r.u64()?, r.u32()?, r.u32()?);
        let (fourcc, modifier, count) = (r.u32()?, r.u64()?, r.u8()?);
        if count == 0 || usize::from(count) > MAX_PLANES {
            return Err(SurfaceError::Planes(count));
        }
        let planes = (0..count).map(|_| Ok(Plane { stride: r.u32()?, offset: r.u64()?, size: r.u64()? })).collect::<Result<_, Error>>()?;
        Ok(Self { producer, seq, width, height, fourcc, modifier, planes })
    }
}

/// The payload of an [`ACK`] of PRODUCER's paint SEQ.
#[must_use]
pub fn ack(producer: u64, seq: u64) -> Vec<u8> { Writer::default().u64(producer).u64(seq).finish() }

/// # Errors
/// A payload shorter than an ack.
pub fn read_ack(payload: &[u8]) -> Result<(u64, u64), SurfaceError> {
    let mut r = Reader(payload);
    Ok((r.u64()?, r.u64()?))
}

#[cfg(test)]
mod tests;
