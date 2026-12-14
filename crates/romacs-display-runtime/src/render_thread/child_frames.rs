//! Child frame management for the render thread.
//!
//! Manages child frames (posframe, which-key-posframe, etc.) as floating
//! overlays composited on top of the parent frame within a single winit window.
//!
//! A child frame is drawn whole and in place from the frame it arrives on,
//! easing in from transparent and a few pixels below where motion is
//! allowed (`reveal`).  Removed, it is gone at once for input and focus;
//! where motion is allowed its last picture fades out briefly as a ghost
//! (`exit`), else it is gone on the frame after.  A layer's glow too shows
//! whole on its first frame.

mod exit;
mod reveal;

pub(crate) use exit::ChildDraw;

use std::collections::HashMap;

use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::{
    PlaceChildQuery, PresentedClip, PresentedFramePlacement, PresentedFrameScene,
};

/// State for one child frame.
pub(crate) struct ChildFrameEntry {
    pub frame_id: u64,
    pub frame: FrameGlyphBuffer,
    /// Last applied native opacity; GNU nil retains this across payloads.
    pub applied_frame_alpha: f32,
    /// Computed absolute position on screen (from `parent_x`/`parent_y`)
    pub abs_x: f32,
    pub abs_y: f32,
    pub clip_in_root: PresentedClip,
    pub z_path: Vec<i32>,
    /// Frame counter when this entry was last updated
    pub last_updated: u64,
    /// How far its first appearance has eased in.
    pub reveal: reveal::Reveal,
    /// What the render pass last drew of it; None when its last pass did
    /// not.  Its ghost is that, and a frame shown again eases in from its
    /// ghost's.
    pub last_drawn: Option<DrawnSnapshot>,
}

/// What a render pass drew of a child frame: its picture, where, and how.
pub(crate) struct DrawnSnapshot {
    /// The picture drawn where it is not its entry's frame: its animations
    /// painted over a copy (`TextAnimations::painted_child`), or a payload
    /// replaced since.
    pub frame: Option<FrameGlyphBuffer>,
    /// Its place in the root (`ChildFrameEntry::abs_x`, `abs_y`).
    pub position: (f32, f32),
    pub clip: PresentedClip,
    /// Its opacity: its own times its reveal's or fade's.
    pub alpha: f32,
    /// How far below its place it was drawn.
    pub offset_y: f32,
}

impl ChildFrameEntry {
    /// It as last drawn, its picture its frame, at the place and clip it
    /// was drawn at; None when its last pass did not draw it.
    fn into_drawn(mut self) -> Option<Self> {
        let drawn = self.last_drawn.as_mut()?;
        if let Some(frame) = drawn.frame.take() {
            self.frame = frame;
        }
        (self.abs_x, self.abs_y) = drawn.position;
        self.clip_in_root = drawn.clip;
        Some(self)
    }

    /// What was last drawn of it, its picture in it.
    fn into_snapshot(self) -> Option<DrawnSnapshot> {
        let mut drawn = self.last_drawn?;
        drawn.frame = Some(drawn.frame.unwrap_or(self.frame));
        Some(drawn)
    }

    /// What drawing it at LOOK, PAINTED the picture drawn when not its
    /// frame, leaves.
    fn snapshot(&self, (alpha, offset_y): reveal::Look, painted: Option<FrameGlyphBuffer>) -> DrawnSnapshot {
        DrawnSnapshot { frame: painted, position: (self.abs_x, self.abs_y), clip: self.clip_in_root, alpha, offset_y }
    }
}

/// Manages all child frames for the render thread.
pub(crate) struct ChildFrameManager {
    pub frames: HashMap<u64, ChildFrameEntry>,
    /// Frame IDs sorted by `z_order` for rendering (lowest first = back-most)
    render_order: Vec<u64>,
    /// Monotonic counter incremented once per render-loop wake
    frame_counter: u64,
    root: Option<PresentedFramePlacement>,
    /// Whether a frame appearing anew reveals (`reveal`) and one removed
    /// fades out (`exit`).
    motion: bool,
    /// Ghosts of removed frames fading out, by frame ID: drawn only.
    exiting: HashMap<u64, exit::ExitingChildFrame>,
    /// Ghosts left so far, numbering each in the order it was left.
    exits: u64,
}

impl ChildFrameManager {
    pub fn new() -> Self {
        Self {
            frames: HashMap::new(),
            render_order: Vec::new(),
            frame_counter: 0,
            root: None,
            motion: false,
            exiting: HashMap::new(),
            exits: 0,
        }
    }

    pub(crate) fn set_root_frame(&mut self, root: Option<&FrameGlyphBuffer>) {
        self.root = root.map(|root| root.frame_placement);
        self.rebuild_presented_scene();
    }

    /// Increment the frame counter. Call once per render-loop wake.
    pub fn tick(&mut self) {
        self.frame_counter += 1;
    }

    /// Insert or update a child frame, recompute absolute position, rebuild render order.
    ///
    /// Returns true only when the rendered payload changed. Repeated delivery of
    /// an identical child-frame snapshot still refreshes liveness, but it must
    /// not look like a new frame install to face-cache and dirty-redraw logic.
    pub(crate) fn update_frame(&mut self, buf: FrameGlyphBuffer) -> bool {
        let frame_id = buf.frame_placement.frame();
        let outer = buf.frame_placement.outer_in_parent();
        let abs_x = outer.x();
        let abs_y = outer.y();
        let z_order = buf.frame_placement.z_order();
        let existing = self.frames.get_mut(&frame_id.get());

        let glyph_count = buf.len();
        if let Some(entry) = existing
            && entry.frame == buf
        {
            entry.last_updated = self.frame_counter;
            tracing::debug!(
                frame_id = frame_id.get(),
                abs_x,
                abs_y,
                width = buf.width,
                height = buf.height,
                z_order,
                glyphs = glyph_count,
                "child_frame_lifecycle: render_thread_child_buffer_unchanged"
            );
            return false;
        }

        let Some((scene, placed)) = self.placed(&buf) else { return false };
        let existed = self.frames.contains_key(&frame_id.get());
        tracing::debug!(
            frame_id = frame_id.get(),
            abs_x,
            abs_y,
            width = buf.width,
            height = buf.height,
            z_order,
            glyphs = glyph_count,
            existed,
            "child_frame_lifecycle: render_thread_child_buffer"
        );

        self.install(buf, &placed);
        self.apply_presented_scene(&scene);
        true
    }

    /// The scene with BUF in it and BUF placed in it; None, logged, when
    /// its ancestry or placement is incoherent.
    fn placed(&self, buf: &FrameGlyphBuffer) -> Option<(PresentedFrameScene, romacs_display_protocol::PlacedFrame)> {
        let frame_id = buf.frame_placement.frame().get();
        let Ok(scene) = self.scene_with_replacement(buf) else {
            tracing::error!(frame_id, "rejecting incoherent child-frame ancestry update");
            return None;
        };
        let query = PlaceChildQuery::new(buf.frame_placement.frame(), buf.frame_placement.presentation());
        let Ok(placed) = scene.place(query) else {
            tracing::error!(frame_id, "rejecting child frame with invalid derived placement");
            return None;
        };
        Some((scene, placed))
    }

    /// Put BUF in as its frame's entry, PLACED in the root, keeping what
    /// its old entry or its ghost carries (`carried`).
    fn install(&mut self, buf: FrameGlyphBuffer, placed: &romacs_display_protocol::PlacedFrame) {
        let id = buf.frame_placement.frame().get();
        let carried = self.carried(id);
        let entry = ChildFrameEntry {
            frame_id: id,
            frame: buf,
            applied_frame_alpha: carried.applied_frame_alpha,
            abs_x: placed.root_relative().x(),
            abs_y: placed.root_relative().y(),
            clip_in_root: placed.clip_in_root(),
            z_path: placed.z_path().to_vec(),
            last_updated: self.frame_counter,
            reveal: carried.reveal,
            last_drawn: carried.last_drawn,
        };
        self.frames.insert(id, entry);
    }

    /// Remove a child frame by ID and its descendants, leaving their ghosts
    /// to fade out (`exit`).
    pub fn remove_frame(&mut self, frame_id: u64) -> bool {
        if self.frames.contains_key(&frame_id) {
            let removed = self.subtree_frame_ids(frame_id);
            self.dismiss(&removed);
            self.rebuild_presented_scene();
            tracing::info!(
                frame_id,
                "child_frame_lifecycle: render_thread_child_removed"
            );
            true
        } else {
            tracing::debug!(
                frame_id,
                "child_frame_lifecycle: render_thread_child_remove_missing"
            );
            false
        }
    }

    pub(crate) fn subtree_frame_ids(&self, frame_id: u64) -> std::collections::HashSet<u64> {
        let mut subtree = std::collections::HashSet::from([frame_id]);
        loop {
            let before = subtree.len();
            for (&id, entry) in &self.frames {
                if entry
                    .frame
                    .frame_placement
                    .parent()
                    .is_some_and(|parent| subtree.contains(&parent.get()))
                {
                    subtree.insert(id);
                }
            }
            if subtree.len() == before {
                return subtree;
            }
        }
    }

    /// Remove child frames not updated in the last `max_age` poll cycles.
    #[cfg(test)]
    pub(crate) fn prune_stale(&mut self, max_age: u64) {
        let threshold = self.frame_counter.saturating_sub(max_age);
        let before = self.frames.len();
        self.frames
            .retain(|_, entry| entry.last_updated >= threshold);
        if self.frames.len() != before {
            self.rebuild_presented_scene();
        }
    }

    /// Get the z_order-sorted list of frame IDs for rendering.
    pub(crate) fn sorted_for_rendering(&self) -> &[u64] {
        &self.render_order
    }

    /// Hit test: find the topmost child frame at the given point.
    /// Returns `(frame_id: frame_id.get(), local_x, local_y)` if hit, None otherwise.
    /// Iterates in reverse render order (topmost first).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<(u64, f32, f32)> {
        for &frame_id in self.render_order.iter().rev() {
            if let Some(entry) = self.frames.get(&frame_id) {
                let local_x = x - entry.abs_x;
                let local_y = y - entry.abs_y;
                if local_x >= 0.0
                    && local_y >= 0.0
                    && local_x < entry.frame.width
                    && local_y < entry.frame.height
                    && match entry.clip_in_root {
                        PresentedClip::Empty => false,
                        PresentedClip::Rect(clip) => {
                            x >= clip.x()
                                && y >= clip.y()
                                && x < clip.x() + clip.width()
                                && y < clip.y() + clip.height()
                        }
                    }
                {
                    return Some((frame_id, local_x, local_y));
                }
            }
        }
        None
    }

    /// The offset shared by the IME preedit panel and platform cursor area.
    pub(super) fn ime_offset(&self, root: u64, target: u64) -> (f32, f32) {
        if target == root {
            return (0.0, 0.0);
        }
        self.frames.get(&target).map_or((0.0, 0.0), |entry| (entry.abs_x, entry.abs_y))
    }

    /// Whether there are any child frames.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Rebuild the render order from `z_order` values.
    fn rebuild_render_order(&mut self) {
        self.render_order.clear();
        self.render_order.extend(self.frames.keys());
        // Sort by z_order ascending (lowest z = rendered first = behind)
        let z_path = |id: &u64| self.frames.get(id).map_or(&[][..], |entry| entry.z_path.as_slice());
        self.render_order.sort_by(|a, b| z_path(a).cmp(z_path(b)).then(a.cmp(b)));
    }

    fn rebuild_presented_scene(&mut self) {
        let mut placements = self.root.into_iter().collect::<Vec<_>>();
        placements.extend(
            self.frames
                .values()
                .map(|entry| entry.frame.frame_placement),
        );
        let Ok(scene) = PresentedFrameScene::from_placements(placements) else {
            tracing::error!("rejecting incoherent child-frame ancestry");
            return;
        };
        self.apply_presented_scene(&scene);
    }

    fn scene_with_replacement(
        &self,
        replacement: &FrameGlyphBuffer,
    ) -> Result<PresentedFrameScene, romacs_display_protocol::PlaceChildError> {
        let replacement_id = replacement.frame_placement.frame().get();
        let mut placements = self.root.into_iter().collect::<Vec<_>>();
        placements.extend(
            self.frames
                .iter()
                .filter(|(id, _)| **id != replacement_id)
                .map(|(_, entry)| entry.frame.frame_placement),
        );
        placements.push(replacement.frame_placement);
        PresentedFrameScene::from_placements(placements)
    }

    fn apply_presented_scene(&mut self, scene: &PresentedFrameScene) {
        for entry in self.frames.values_mut() {
            let Ok(placed) = scene.place(PlaceChildQuery::new(
                entry.frame.frame_placement.frame(),
                entry.frame.frame_placement.presentation(),
            )) else {
                continue;
            };
            entry.abs_x = placed.root_relative().x();
            entry.abs_y = placed.root_relative().y();
            entry.clip_in_root = placed.clip_in_root();
            entry.z_path = placed.z_path().to_vec();
        }
        self.rebuild_render_order();
    }
}

#[cfg(test)]
mod tests;
