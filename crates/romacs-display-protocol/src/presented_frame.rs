//! Immutable frame ancestry and parent-relative child placement.

use std::collections::{HashMap, HashSet};

use crate::{
    DisplayFrameId, GeometryRect, LogicalPixels, ParentFrameSpace,
    RootSurfaceSpace, SpaceTranslation,
};

/// Identifies the immutable evaluator presentation that produced a frame.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PresentationId(u64);

impl PresentationId {
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A frame rectangle in placement coordinates.
///
/// A child frame's origin is relative to its parent
/// and may be negative when the child is clipped at the parent's top or left
/// edge.
pub type ParentFrameRect = GeometryRect<ParentFrameSpace, LogicalPixels>;

/// A derived frame rectangle in root-surface coordinates.
pub type RootSurfaceRect = GeometryRect<RootSurfaceSpace, LogicalPixels>;

/// Explicit placement of one presented frame in its immediate parent's content
/// coordinate space. Root placement is always `(0, 0)` and never includes
/// desktop/window-manager offsets or frame chrome adjustments.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct PresentedFramePlacement {
    frame: DisplayFrameId,
    presentation: PresentationId,
    parent: Option<DisplayFrameId>,
    outer_in_parent: ParentFrameRect,
    z_order: i32,
}

impl Default for PresentedFramePlacement {
    fn default() -> Self {
        Self::new(
            DisplayFrameId::new(0),
            PresentationId::default(),
            None,
            ParentFrameRect::new(0.0, 0.0, 0.0, 0.0).expect("zero placement is valid"),
            0,
        )
    }
}

impl PresentedFramePlacement {
    #[must_use]
    pub const fn new(
        frame: DisplayFrameId,
        presentation: PresentationId,
        parent: Option<DisplayFrameId>,
        outer_in_parent: ParentFrameRect,
        z_order: i32,
    ) -> Self {
        Self {
            frame,
            presentation,
            parent,
            outer_in_parent,
            z_order,
        }
    }

    fn in_root(self, parent_x: f32, parent_y: f32) -> Result<RootSurfaceRect, PlaceChildError> {
        SpaceTranslation::<ParentFrameSpace, RootSurfaceSpace>::from_px(parent_x, parent_y)
            .and_then(|offset| offset.map_rect(&self.outer_in_parent))
            .map_err(|_| PlaceChildError::InvalidDerivedPlacement(self.frame))
    }

    #[must_use]
    pub const fn frame(self) -> DisplayFrameId {
        self.frame
    }
    #[must_use]
    pub const fn presentation(self) -> PresentationId {
        self.presentation
    }
    #[must_use]
    pub const fn parent(self) -> Option<DisplayFrameId> {
        self.parent
    }
    #[must_use]
    pub const fn outer_in_parent(self) -> ParentFrameRect {
        self.outer_in_parent
    }
    #[must_use]
    pub const fn z_order(self) -> i32 {
        self.z_order
    }
}

#[derive(Clone, Debug, Default)]
pub struct PresentedFrameScene {
    frames: HashMap<DisplayFrameId, PresentedFramePlacement>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaceChildQuery {
    frame: DisplayFrameId,
    presentation: PresentationId,
}

impl PlaceChildQuery {
    #[must_use]
    pub const fn new(frame: DisplayFrameId, presentation: PresentationId) -> Self {
        Self {
            frame,
            presentation,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlacedFrame {
    frame: DisplayFrameId,
    root: DisplayFrameId,
    root_relative: RootSurfaceRect,
    clip_in_root: PresentedClip,
    z_path: Vec<i32>,
}

impl PlacedFrame {
    #[must_use]
    pub const fn frame(&self) -> DisplayFrameId {
        self.frame
    }
    #[must_use]
    pub const fn root(&self) -> DisplayFrameId {
        self.root
    }
    #[must_use]
    pub const fn root_relative(&self) -> RootSurfaceRect {
        self.root_relative
    }
    #[must_use]
    pub const fn clip_in_root(&self) -> PresentedClip {
        self.clip_in_root
    }
    #[must_use]
    pub fn z_path(&self) -> &[i32] {
        &self.z_path
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PresentedClip {
    Empty,
    Rect(RootSurfaceRect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceChildError {
    MissingFrame(DisplayFrameId),
    MissingParent {
        frame: DisplayFrameId,
        parent: DisplayFrameId,
    },
    StalePresentation {
        frame: DisplayFrameId,
        requested: PresentationId,
        available: PresentationId,
    },
    AncestryCycle(DisplayFrameId),
    InvalidRootOrigin(DisplayFrameId),
    InvalidDerivedPlacement(DisplayFrameId),
}

impl PresentedFrameScene {
    /// Index the frames in a presentation and validate their ancestry.
    ///
    /// # Errors
    ///
    /// Rejects duplicate frame IDs, missing parents, cycles and roots away
    /// from the origin.
    pub fn from_placements(
        placements: impl IntoIterator<Item = PresentedFramePlacement>,
    ) -> Result<Self, PlaceChildError> {
        let mut frames = HashMap::new();
        for placement in placements {
            if placement.parent.is_none()
                && (placement.outer_in_parent.x() != 0.0 || placement.outer_in_parent.y() != 0.0)
            {
                return Err(PlaceChildError::InvalidRootOrigin(placement.frame));
            }
            if frames.insert(placement.frame, placement).is_some() {
                return Err(PlaceChildError::AncestryCycle(placement.frame));
            }
        }
        let scene = Self { frames };
        for placement in scene.frames.values() {
            scene.ancestry(*placement)?;
        }
        Ok(scene)
    }

    /// Place the requested frame in root coordinates, clipped by all its ancestors.
    ///
    /// # Errors
    ///
    /// Reports missing or stale frames, invalid ancestry, or overflow while
    /// translating or clipping a rectangle.
    pub fn place(&self, query: PlaceChildQuery) -> Result<PlacedFrame, PlaceChildError> {
        let placement = *self
            .frames
            .get(&query.frame)
            .ok_or(PlaceChildError::MissingFrame(query.frame))?;
        if placement.presentation != query.presentation {
            return Err(PlaceChildError::StalePresentation {
                frame: query.frame,
                requested: query.presentation,
                available: placement.presentation,
            });
        }
        let (root, descendants) = self.ancestry(placement)?;
        let mut outer = root.in_root(0.0, 0.0)?;
        let mut clip = PresentedClip::Rect(outer);
        let mut z_path = Vec::with_capacity(descendants.len() + 1);
        z_path.push(root.z_order);
        for child in descendants.into_iter().rev() {
            outer = child.in_root(outer.x(), outer.y())?;
            if let PresentedClip::Rect(visible) = clip {
                clip = visible
                    .try_intersection(outer)
                    .map_err(|_| PlaceChildError::InvalidDerivedPlacement(child.frame))?
                    .map_or(PresentedClip::Empty, PresentedClip::Rect);
            }
            z_path.push(child.z_order);
        }
        Ok(PlacedFrame {
            frame: placement.frame,
            root: root.frame,
            root_relative: outer,
            clip_in_root: clip,
            z_path,
        })
    }

    /// Return the root and the path up to it, starting at the requested frame.
    fn ancestry(
        &self,
        mut current: PresentedFramePlacement,
    ) -> Result<(PresentedFramePlacement, Vec<PresentedFramePlacement>), PlaceChildError> {
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        while let Some(parent) = current.parent {
            if !seen.insert(current.frame) {
                return Err(PlaceChildError::AncestryCycle(current.frame));
            }
            path.push(current);
            current = *self.frames.get(&parent).ok_or(PlaceChildError::MissingParent {
                frame: current.frame,
                parent,
            })?;
        }
        Ok((current, path))
    }
}

#[cfg(test)]
mod tests;
