//! Typed coordinate spaces and their explicit conversion boundaries.
//!
//! A [`GeometryPoint`] carries signed coordinates in one space, while a
//! [`GeometrySize`] carries nonnegative extents.  A [`GeometryRect`] combines
//! them without erasing either distinction.  A translation is branded with
//! its source and destination, so parent-relative geometry cannot be passed
//! as root-surface geometry without the transform that owns that conversion.
//!
//! Layout stays in logical-pixel ([`LogicalPixels`]) coordinates, the one
//! unit geometry is measured in. Fractional display scale is applied only
//! when a sealed frame is adapted to device space.

use std::{fmt, marker::PhantomData};

use serde::ser::SerializeStruct;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FrameSpace {}

/// A child-frame origin measured in its immediate parent's content space.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ParentFrameSpace {}

/// Geometry resolved into the root compositor surface.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RootSurfaceSpace {}

/// Finite logical pixels used by the display protocol.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct LogicalPixels(f32);

impl LogicalPixels {
    /// A signed logical distance.
    ///
    /// # Errors
    ///
    /// Rejects NaN and infinite distances.
    pub fn new(value: f32) -> Result<Self, GeometryError> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(GeometryError::InvalidGeometry)
        }
    }

    #[must_use]
    pub const fn get(self) -> f32 {
        self.0
    }
}

impl<'de> serde::Deserialize<'de> for LogicalPixels {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <f32 as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// A finite point in `Space`, measured in `Unit`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryPoint<Space, Unit = LogicalPixels> {
    x: Unit,
    y: Unit,
    space: PhantomData<fn() -> Space>,
}

impl<Space> GeometryPoint<Space, LogicalPixels> {
    /// A point at the given logical coordinates.
    ///
    /// # Errors
    ///
    /// Rejects non-finite coordinates.
    pub fn from_px(x: f32, y: f32) -> Result<Self, GeometryError> {
        Ok(Self {
            x: LogicalPixels::new(x)?,
            y: LogicalPixels::new(y)?,
            space: PhantomData,
        })
    }

    /// The same point named in space `Other`, for two spaces that coincide.
    #[must_use]
    pub(crate) const fn retag<Other>(self) -> GeometryPoint<Other, LogicalPixels> {
        GeometryPoint { x: self.x, y: self.y, space: PhantomData }
    }

    #[must_use]
    pub const fn x(&self) -> f32 {
        self.x.get()
    }

    #[must_use]
    pub const fn y(&self) -> f32 {
        self.y.get()
    }
}

/// A finite, nonnegative extent measured in `Unit`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometrySize<Unit = LogicalPixels> {
    width: Unit,
    height: Unit,
}

impl GeometrySize<LogicalPixels> {
    /// A size in logical pixels, allowing zero on either axis.
    ///
    /// # Errors
    ///
    /// Rejects negative or non-finite dimensions.
    pub fn from_px(width: f32, height: f32) -> Result<Self, GeometryError> {
        let (width, height) = (LogicalPixels::new(width)?, LogicalPixels::new(height)?);
        if width.get() < 0.0 || height.get() < 0.0 {
            return Err(GeometryError::InvalidGeometry);
        }
        Ok(Self { width, height })
    }

    #[must_use]
    pub const fn width(&self) -> f32 {
        self.width.get()
    }

    #[must_use]
    pub const fn height(&self) -> f32 {
        self.height.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryRect<Space, Unit = LogicalPixels> {
    origin: GeometryPoint<Space, Unit>,
    size: GeometrySize<Unit>,
}

impl<Space> GeometryRect<Space, LogicalPixels> {
    /// A rectangle at a signed origin with nonnegative dimensions.
    ///
    /// # Errors
    ///
    /// Rejects non-finite inputs and negative dimensions.
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Result<Self, GeometryError> {
        Ok(Self {
            origin: GeometryPoint::from_px(x, y)?,
            size: GeometrySize::from_px(width, height)?,
        })
    }

    #[must_use]
    pub const fn origin(&self) -> &GeometryPoint<Space, LogicalPixels> {
        &self.origin
    }

    #[must_use]
    pub const fn size(&self) -> &GeometrySize<LogicalPixels> {
        &self.size
    }

    #[must_use]
    pub const fn x(&self) -> f32 {
        self.origin.x()
    }

    #[must_use]
    pub const fn y(&self) -> f32 {
        self.origin.y()
    }

    #[must_use]
    pub const fn width(&self) -> f32 {
        self.size.width()
    }

    #[must_use]
    pub const fn height(&self) -> f32 {
        self.size.height()
    }

    /// Compute the far edges before clipping so overflow on either
    /// rectangle is reported even if the other rectangle hides it.
    fn far_edges(self) -> Result<(f32, f32), GeometryError> {
        let right = self.x() + self.width();
        let bottom = self.y() + self.height();
        if right.is_finite() && bottom.is_finite() {
            Ok((right, bottom))
        } else {
            Err(GeometryError::InvalidGeometry)
        }
    }

    /// The common area of two rectangles, or `None` if they only touch or miss.
    ///
    /// # Errors
    ///
    /// Returns an error if an edge or the size of the intersection overflows.
    pub fn try_intersection(self, other: Self) -> Result<Option<Self>, GeometryError> {
        let left = self.x().max(other.x());
        let top = self.y().max(other.y());
        let (self_right, self_bottom) = self.far_edges()?;
        let (other_right, other_bottom) = other.far_edges()?;
        let right = self_right.min(other_right);
        let bottom = self_bottom.min(other_bottom);
        if right <= left || bottom <= top {
            Ok(None)
        } else {
            Self::new(left, top, right - left, bottom - top).map(Some)
        }
    }
}

impl<Space> serde::Serialize for GeometryRect<Space, LogicalPixels> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut rect = serializer.serialize_struct("GeometryRect", 4)?;
        rect.serialize_field("x", &self.x())?;
        rect.serialize_field("y", &self.y())?;
        rect.serialize_field("width", &self.width())?;
        rect.serialize_field("height", &self.height())?;
        rect.end()
    }
}

impl<'de, Space> serde::Deserialize<'de> for GeometryRect<Space, LogicalPixels> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct Rect {
            x: f32,
            y: f32,
            width: f32,
            height: f32,
        }

        let rect = Rect::deserialize(deserializer)?;
        Self::new(rect.x, rect.y, rect.width, rect.height).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeometryError {
    InvalidGeometry,
}

impl fmt::Display for GeometryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid geometry")
    }
}

impl std::error::Error for GeometryError {}

/// A translation that is only applicable from `From` coordinates to `To`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpaceTranslation<From, To, Unit = LogicalPixels> {
    dx: Unit,
    dy: Unit,
    spaces: PhantomData<fn(From) -> To>,
}

impl<From, To> SpaceTranslation<From, To, LogicalPixels> {
    /// Translate from the source space by the given logical offsets.
    ///
    /// # Errors
    ///
    /// Rejects non-finite offsets.
    pub fn from_px(dx: f32, dy: f32) -> Result<Self, GeometryError> {
        Ok(Self {
            dx: LogicalPixels::new(dx)?,
            dy: LogicalPixels::new(dy)?,
            spaces: PhantomData,
        })
    }

    /// RECT moved into `To`, its size unchanged.
    pub(crate) fn map_rect(
        self,
        rect: &GeometryRect<From, LogicalPixels>,
    ) -> Result<GeometryRect<To, LogicalPixels>, GeometryError> {
        let origin = GeometryPoint::from_px(rect.x() + self.dx.get(), rect.y() + self.dy.get())?;
        Ok(GeometryRect { origin, size: rect.size })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidDeviceScale;

/// Fractional logical-to-device scale, validated once at the adapter boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceScale(f32);

impl DeviceScale {
    pub const ONE: Self = Self(1.0);

    /// The number of device pixels in one logical pixel.
    ///
    /// # Errors
    ///
    /// Rejects zero, negative and non-finite scales.
    pub fn new(scale: f32) -> Result<Self, InvalidDeviceScale> {
        if scale.is_finite() && scale > 0.0 {
            Ok(Self(scale))
        } else {
            Err(InvalidDeviceScale)
        }
    }

    #[must_use]
    pub const fn get(self) -> f32 {
        self.0
    }
}

#[cfg(test)]
mod tests;
