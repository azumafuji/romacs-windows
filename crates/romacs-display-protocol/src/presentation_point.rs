//! A surface point witnessed as belonging to one presentation.
//!
//! A glyph hit test takes a [`PresentationFramePoint`], and one can only be
//! built from a [`RootSurfaceSpace`] point and the presentation it is resolved
//! against. There is no constructor that takes two `f32`s, so a hit test always
//! names the presentation its point belongs to.

use crate::PresentationId;
use crate::geometry::{FrameSpace, GeometryPoint, LogicalPixels, RootSurfaceSpace};

/// A point known to be in the frame space of `presentation`.
///
/// The compositor draws every pane where the presentation puts it, so a root
/// surface point and the frame point it lands on are the same point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentationFramePoint {
    presentation: PresentationId,
    point: GeometryPoint<FrameSpace, LogicalPixels>,
}

impl PresentationFramePoint {
    /// Where POINT on the root surface lands in PRESENTATION's frame.
    #[must_use]
    pub const fn on_root_surface(
        presentation: PresentationId,
        point: GeometryPoint<RootSurfaceSpace, LogicalPixels>,
    ) -> Self {
        Self { presentation, point: point.retag() }
    }

    #[must_use]
    pub const fn presentation(self) -> PresentationId {
        self.presentation
    }

    #[must_use]
    pub const fn x(self) -> f32 {
        self.point.x()
    }

    #[must_use]
    pub const fn y(self) -> f32 {
        self.point.y()
    }

    /// The same point, named in the space the glyph buffer was laid out in.
    #[must_use]
    pub const fn in_frame_space(self) -> GeometryPoint<FrameSpace, LogicalPixels> {
        self.point
    }
}

#[cfg(test)]
mod tests;
