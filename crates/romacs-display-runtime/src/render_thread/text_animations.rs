//! The text animations a window draws over its evaluator frame
//! (`romacs_display_protocol::text_animation`): their clock, their motion
//! time and the cells of the frame they reached.  Nothing here runs Lisp
//! or waits for the evaluator; a tick only asks for a redraw, and every
//! draw paints the cells over its copy of the current frame.
//!
//! An animation moves only while Lisp says it may (`moving`) and the
//! window has focus and is not occluded.  Motion stops at once, and starts
//! again with a still first frame: a pause, a hidden workspace or a lost
//! focus costs nothing and is never caught up.
//!
//! Where the renderer allows dynamic effects (a GPU), an animation is drawn
//! as a page scene (`page_scenes.rs`) over its blanked cells, at the display's
//! rate; elsewhere, and if the GPU refuses the scene, as its cells.  An
//! overlaid kind (a mark, a sweep, a flash, a beacon) is drawn by the GPU
//! over the frame that shows its window, the root frame or a child frame
//! (`MotionOverlay`), and elsewhere not at all: its text shows.  A one-shot
//! kind that has settled asks for no more frames.
//! Under `ROMACS_DIAGNOSTICS=1` each change of how an animation is drawn
//! (scene and where, cells, or out of view) is a line on stderr.
use romacs_display_protocol::display_rows::{FrameRow, RowKind};
use romacs_display_protocol::face::FaceAttributes;
use romacs_display_protocol::{FaceId, FrameGlyph, FrameGlyphBuffer, Rect};
use romacs_display_protocol::text_animation::{TextAnimation, clear, paint};
use romacs_renderer_wgpu::{WgpuGlyphAtlas, WgpuRenderer};
use rustc_hash::FxHashSet;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::page_scenes::{self, PageScene};

/// Most motion one frame advances, however late it is.
const MAX_STEP: Duration = Duration::from_millis(80);

/// Frames a second of an animation drawn as a page scene.
const SCENE_FPS: u32 = 60;

struct Running {
    animation: TextAnimation,
    /// Seconds of motion so far.
    moved: f64,
    /// When the last moving frame was due; None after a stop.
    last: Option<Instant>,
    /// The cells for `moved`, computed once per frame reached.
    cells: Option<(f64, Vec<romacs_logo::Cell>)>,
    /// The scene drawing it on the GPU.
    scene: Option<PageScene>,
    /// How the last painted frame drew it.
    drawn: Option<Drawn>,
}

/// How a frame draws an animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Drawn {
    /// As its scene's placement, at this frame rectangle.
    Scene(kurbo::Rect),
    /// As an overlay over this frame rectangle.
    Overlay(kurbo::Rect),
    /// As its cells.
    Cells,
    /// Not at all: its block is out of its window's view.
    Hidden,
}

impl Running {
    fn drawn_as_scene(&self) -> bool {
        self.scene.as_ref().is_some_and(|s| s.shown.is_some() && !s.failed)
    }

    fn fps(&self) -> u32 {
        if self.drawn_as_scene() || self.animation.kind.overlaid() { SCENE_FPS } else { self.animation.fps }
    }

    /// How long until its next frame after its last; None once it has
    /// settled.
    fn wait(&self) -> Option<Duration> {
        let fps = self.fps();
        if fps == 0 { return None; }
        self.animation.kind.next_frame(self.moved, fps).map(Duration::from_secs_f64)
    }

    /// Whether it would move now, HALTED or not: Lisp lets it, and it has
    /// not settled.
    fn runs(&self, halted: bool) -> bool {
        self.animation.moving && !halted && self.wait().is_some()
    }

    /// Whether the last painted frame drew it so a tick shows: not out of
    /// view, nor an overlaid kind left to its text.  Before any frame was
    /// painted, it may.
    fn drawable(&self) -> bool {
        match self.drawn {
            Some(Drawn::Hidden) => false,
            Some(Drawn::Cells) => !self.animation.kind.overlaid(),
            _ => true,
        }
    }

    /// Whether it moves now: it runs (`Self::runs`) and is drawn.  One out
    /// of view asks for no frames until a frame shows it again.
    fn moves(&self, halted: bool) -> bool {
        self.drawable() && self.runs(halted)
    }
}

#[derive(Default)]
pub(crate) struct TextAnimations {
    running: BTreeMap<u64, Running>,
    unfocused: bool,
    occluded: bool,
    /// Scenes of animations that ended, for the renderer to free.
    retired: Vec<PageScene>,
    /// Whether the renderer draws motion (a GPU), as the last scenes
    /// prepared said: else an overlaid kind is not drawn.
    dynamic: bool,
}

impl TextAnimations {
    /// The animations a new frame names, by key: these and no others.
    /// One that continues its motion keeps its motion time; one under the
    /// same key keeps its scene, which starts its motion over by itself.
    pub(crate) fn replace(&mut self, animations: Vec<(u64, TextAnimation)>) {
        let mut previous = std::mem::take(&mut self.running);
        for (id, animation) in animations {
            let (scene, drawn, before) = match previous.remove(&id) {
                Some(mut r) => (r.scene.take(), r.drawn, Some(r).filter(|r| r.animation.continues(&animation))),
                None => (None, None, None),
            };
            let moved = before.as_ref().map_or(0.0, |r| r.moved);
            let last = before.as_ref().and_then(|r| r.last).filter(|_| animation.moving);
            let cells = before.filter(|r| r.animation == animation).and_then(|r| r.cells);
            self.running.insert(id, Running { animation, moved, last, cells, scene, drawn });
        }
        self.retired.extend(previous.into_values().filter_map(|r| r.scene));
    }

    /// Scenes to free.
    /// Whether any animation runs: whether `paint` changes a frame.
    pub(crate) fn is_running(&self) -> bool {
        !self.running.is_empty()
    }

    pub(crate) fn take_retired(&mut self) -> Vec<PageScene> {
        std::mem::take(&mut self.retired)
    }

    /// Bring the scene of every animation to its motion time in FRAME, where
    /// GPU allows it; the others are drawn as cells.
    pub(crate) fn prepare_scenes(&mut self, frame: &FrameGlyphBuffer, gpu: bool,
                                 pointer: Option<romacs_display_protocol::types::Point>, renderer: &mut WgpuRenderer) {
        self.dynamic = gpu;
        for running in self.running.values_mut() {
            if !gpu || !running.animation.kind.scened() {
                if let Some(scene) = running.scene.take() { self.retired.push(scene); }
                continue;
            }
            let scene = running.scene.get_or_insert_with(PageScene::new);
            if !scene.failed { scene.prepare(frame, &running.animation, running.moved, pointer, renderer); }
        }
    }

    /// Draw the scenes [`Self::prepare_scenes`] left to draw.
    pub(crate) fn draw_scenes(&mut self, renderer: &mut WgpuRenderer, atlas: &mut WgpuGlyphAtlas) {
        for scene in self.running.values_mut().filter_map(|r| r.scene.as_mut()) {
            if !scene.failed { scene.draw(renderer, atlas); }
        }
    }

    pub(crate) fn focus(&mut self, focused: bool) { self.halt_if(!focused, |s| &mut s.unfocused); }

    pub(crate) fn occlude(&mut self, occluded: bool) { self.halt_if(occluded, |s| &mut s.occluded); }

    fn halt_if(&mut self, halted: bool, flag: impl Fn(&mut Self) -> &mut bool) {
        *flag(self) = halted;
        if halted { for running in self.running.values_mut() { running.last = None; } }
    }

    fn halted(&self) -> bool { self.unfocused || self.occluded }

    /// When the next moving frame is due, if any moves.
    pub(crate) fn deadline(&self, now: Instant) -> Option<Instant> {
        let halted = self.halted();
        self.running.values().filter(|r| r.moves(halted))
            .map(|r| r.last.map_or(now, |last| last + r.wait().unwrap_or_default()))
            .min()
    }

    /// Advance every animation whose frame is due at NOW; whether one did,
    /// so the window must be redrawn.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        let mut advanced = false;
        let halted = self.halted();
        for running in self.running.values_mut() {
            if !running.moves(halted) { continue; }
            let period = running.wait().unwrap_or_default();
            match running.last {
                Some(last) if now < last + period => {}
                Some(last) => {
                    // A wait it asked for is motion, not lateness.
                    running.moved += now.saturating_duration_since(last).min(MAX_STEP.max(period)).as_secs_f64();
                    running.last = Some(now);
                    advanced = true;
                }
                // The first frame after a stop is the one it stopped at.
                None => { running.last = Some(now); advanced = true; }
            }
        }
        advanced
    }

    /// Paint every animation over FRAME, the root frame's copy about to be
    /// drawn: a scene's surface over its block, its cells taken out, its
    /// cells, or an overlay where FRAME shows its window.  Its glyphs then
    /// differ from the producer's, so it no longer promises to paint as
    /// another frame of its layout identity does (a retained root picture
    /// would show a still animation).
    pub(crate) fn paint(&mut self, frame: &mut FrameGlyphBuffer) {
        self.paint_over(frame, true);
    }

    /// CHILD, a child frame, with the overlaid animations of the windows it
    /// shows painted over a copy of it; None when it shows none.  Scenes and
    /// cells stay the root frame's.
    pub(crate) fn painted_child(&mut self, child: &FrameGlyphBuffer) -> Option<FrameGlyphBuffer> {
        let windows = visible_windows(child);
        if !self.running.values().any(|r| r.animation.kind.overlaid() && windows.contains(&r.animation.window)) {
            return None;
        }
        let mut painted = child.clone();
        self.paint_over_with(&mut painted, false, &windows);
        Some(painted)
    }

    /// CHILD, a child frame, is not drawn this frame (clipped away, faded
    /// out or stale): the overlaid animations of the windows it shows are
    /// out of view, and ask for no frames until a frame shows them again.
    pub(crate) fn hide_child(&mut self, child: &FrameGlyphBuffer) {
        if !self.running.values().any(|r| r.animation.kind.overlaid()) { return; }
        let windows = visible_windows(child);
        for running in self.running.values_mut() {
            if running.animation.kind.overlaid() && windows.contains(&running.animation.window) {
                running.report(Drawn::Hidden);
            }
        }
    }

    fn paint_over(&mut self, frame: &mut FrameGlyphBuffer, root: bool) {
        if self.running.is_empty() { return; }
        let windows = if self.running.values().any(|r| r.animation.kind.overlaid()) {
            visible_windows(frame)
        } else {
            FxHashSet::default()
        };
        self.paint_over_with(frame, root, &windows);
    }

    fn paint_over_with(&mut self, frame: &mut FrameGlyphBuffer, root: bool, windows: &FxHashSet<u64>) {
        let (dynamic, halted) = (self.dynamic, self.halted());
        let mut changed = false;
        for running in self.running.values_mut() {
            let overlaid = running.animation.kind.overlaid();
            if (overlaid && !windows.contains(&running.animation.window)) || (!overlaid && !root) { continue; }
            changed |= if overlaid {
                running.paint_overlay(frame, dynamic, halted)
            } else {
                running.paint_cells(frame);
                true
            };
        }
        if changed { frame.layout_identity = 0; }
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool { self.running.is_empty() }

    /// How the last painted frame drew animation ID.
    #[cfg(test)]
    pub(crate) fn drawn(&self, id: u64) -> Option<Drawn> { self.running.get(&id).and_then(|r| r.drawn) }
}

impl Running {
    /// Paint a scene's surface or its cells over FRAME.
    fn paint_cells(&mut self, frame: &mut FrameGlyphBuffer) {
        // A thread's block, confirmed on this frame's rows.
        let Some(placed) = romacs_display_protocol::text_animation::located(frame, &self.animation) else {
            self.report(Drawn::Hidden);
            return;
        };
        let block = page_scenes::block(frame, &placed);
        let shown = self.scene.as_ref().filter(|_| self.drawn_as_scene())
            .zip(block)
            .and_then(|(scene, block)| scene.glyph(&block));
        self.report(match (&shown, block) {
            (Some(FrameGlyph::Surface { x, y, width, height, .. }), _) =>
                Drawn::Scene(kurbo::Rect::new(f64::from(*x), f64::from(*y), f64::from(x + width), f64::from(y + height))),
            (_, Some(_)) => Drawn::Cells,
            (_, None) => Drawn::Hidden,
        });
        if let Some(glyph) = shown {
            // The scene covers the block: its cells are taken out, not
            // blanked, so a tick draws the scene and the rest alone.
            clear(frame, &self.animation);
            frame.rows.push(glyph);
            return;
        }
        let moved = self.moved;
        if self.cells.as_ref().map(|(at, _)| *at) != Some(moved) {
            self.cells = Some((moved, self.animation.cells(moved)));
        }
        if let Some((_, cells)) = &self.cells { paint(frame, &placed, cells); }
    }

    /// Put its overlay over FRAME where the GPU draws motion (DYNAMIC), the
    /// text it covers taken out, in its still form while it does not move
    /// (HALTED, paused or settled); whether FRAME changed.  A settled flash
    /// shows nothing.
    fn paint_overlay(&mut self, frame: &mut FrameGlyphBuffer, dynamic: bool, halted: bool) -> bool {
        let animation = &self.animation;
        let settled = animation.kind.settles_after().is_some_and(|end| self.moved >= end);
        if !dynamic || (settled && !animation.kind.covers()) {
            self.report(Drawn::Cells);
            return false;
        }
        let still = animation.still || !self.runs(halted);
        let Some(overlay) = animation.overlay(frame, self.moved, still) else {
            self.report(Drawn::Hidden);
            return false;
        };
        if animation.kind.covers() { clear_within_pruned(frame, animation.window, overlay.rect); }
        let r = overlay.rect;
        self.report(Drawn::Overlay(kurbo::Rect::new(f64::from(r.x), f64::from(r.y), f64::from(r.right()), f64::from(r.bottom()))));
        frame.motion_overlays.push(overlay);
        true
    }

    /// Keep how this frame draws it; say so when that changed.  Once it is
    /// no longer drawn its clock stops: it keeps its motion and starts
    /// again with a still first frame when a frame shows it again.
    fn report(&mut self, drawn: Drawn) {
        if self.drawn == Some(drawn) { return; }
        self.drawn = Some(drawn);
        if !self.drawable() { self.last = None; }
        if !super::diagnostics() { return; }
        let window = self.animation.window;
        match drawn {
            Drawn::Scene(r) | Drawn::Overlay(r) => eprintln!("romacs-text-animation: window={window} drawn={} x={} y={} width={} height={}",
                                         if matches!(drawn, Drawn::Scene(_)) { "scene" } else { "overlay" }, r.x0, r.y0, r.width(), r.height()),
            Drawn::Cells => eprintln!("romacs-text-animation: window={window} drawn=cells"),
            Drawn::Hidden => eprintln!("romacs-text-animation: window={window} drawn=hidden"),
        }
    }
}

/// Windows whose text rows show at least one character in FRAME, without
/// unpacking `PlacedRow` glyphs.
fn visible_windows(frame: &FrameGlyphBuffer) -> FxHashSet<u64> {
    let mut windows = FxHashSet::default();
    for row in frame.rows.rows() {
        match row {
            FrameRow::Placed(placed) if placed.role.is_text_row() => {
                let id = placed.window.get().cast_unsigned();
                if !windows.contains(&id)
                    && placed.row.glyphs.iter().any(|g| matches!(g.kind, RowKind::Char | RowKind::Composed))
                {
                    windows.insert(id);
                }
            }
            FrameRow::Loose { glyphs, .. } => {
                for glyph in glyphs.iter() {
                    if let FrameGlyph::Char { slot_id, row_role, .. } = glyph && row_role.is_text_row() {
                        windows.insert(slot_id.window_id.get().cast_unsigned());
                    }
                }
            }
            FrameRow::Placed(_) => {}
        }
    }
    windows
}

/// Whether ROW may contain a text character of WINDOW whose vertical centre
/// lies strictly inside RECT.
fn row_intersects_rect(row: &FrameRow, window: u64, rect: Rect) -> bool {
    let FrameRow::Placed(placed) = row else { return true };
    placed.role.is_text_row()
        && placed.window.get().cast_unsigned() == window
        && placed.origin.1 + placed.row.extent.1 > rect.y
        && placed.origin.1 + placed.row.extent.0 < rect.bottom()
}

/// Take WINDOW's text cells inside RECT out of FRAME, pruning to rows whose
/// window and Y-extent intersect RECT without unpacking non-overlapping rows.
fn clear_within_pruned(frame: &mut FrameGlyphBuffer, window: u64, rect: Rect) {
    if !frame.rows.rows().any(|row| row_intersects_rect(row, window, rect)) {
        return;
    }
    let decorated = FaceAttributes::UNDERLINE | FaceAttributes::OVERLINE | FaceAttributes::STRIKE_THROUGH
        | FaceAttributes::INVERSE | FaceAttributes::BOX;
    let background = frame.background;
    let plain: FxHashSet<FaceId> = frame.faces.iter()
        .filter(|(_, face)| face.background == background && !face.attributes.intersects(decorated))
        .map(|(id, _)| *id)
        .collect();
    let inside = |glyph: &FrameGlyph| match glyph {
        FrameGlyph::Char { slot_id, row_role, x, y, width, height, .. } => {
            row_role.is_text_row() && slot_id.window_id.get().cast_unsigned() == window
                && x + width / 2.0 > rect.x && x + width / 2.0 < rect.right()
                && y + height / 2.0 > rect.y && y + height / 2.0 < rect.bottom()
        }
        _ => false,
    };
    frame.rows.retain_rows(
        |row| row_intersects_rect(row, window, rect),
        |glyph| !(inside(glyph) && matches!(glyph, FrameGlyph::Char { face_id, .. } if plain.contains(face_id))),
    );
    frame.rows.update_rows(
        |row| row_intersects_rect(row, window, rect),
        |_, glyph| if inside(glyph) && let FrameGlyph::Char { char, .. } = glyph { *char = ' '; },
    );
}

impl super::state::RenderApp {
    /// Advance the primary window's due animations and redraw it if one
    /// moved; when the next frame is due.
    pub(super) fn service_text_animations(&mut self, now: Instant) -> Option<Instant> {
        let window = self.frame_windows.primary_window_mut()?;
        let compositor = &mut window.render.compositor;
        let root = compositor.text_animations.tick(now);
        let due = compositor.text_animations.deadline(now);
        if root { redraw(window); }
        due
    }
}

/// Redraw WINDOW whole: its scene changed with no new frame.
fn redraw(window: &mut super::frame_windows::GuiFrameWindowState) {
    let compositor = &mut window.render.compositor;
    compositor.current_scene_generation = super::frame_state::next_scene_generation();
    window.render.mark_dirty();
    window.request_redraw();
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pruning_tests {
    use super::*;
    use romacs_display_protocol::display_rows::{DisplayRow, Look, PlacedRow, RowGlyph, RowInk};
    use romacs_display_protocol::face::{BoxVerticalEdges, Face};
    use romacs_display_protocol::frame_glyphs::GlyphRowRole;
    use romacs_display_protocol::text_animation::{MarkStyle, TextAnimationKind, clear_within};
    use romacs_display_protocol::types::{Color, DisplayWindowId};
    use std::sync::Arc;

    #[test]
    fn visible_windows_and_clear_within_pruned_match_reference_and_preserve_untouched_rows() {
        let mut frame = FrameGlyphBuffer::new();
        frame.char_width = 8.0;
        frame.background = Color::BLACK;
        let mut f = Face::new(FaceId::new(1));
        f.background = Color::BLACK;
        frame.faces.insert(f.id, f);
        for r in 0..30u16 {
            let glyphs: Vec<RowGlyph> = (0u16..).zip("ab R cd".chars()).map(|(c, ch)| RowGlyph {
                x: f32::from(c) * 8.0, y: 0.0, dy: 0.0, width: 8.0, height: 16.0, ascent: 12.0,
                ch: ch as u32, byte: u32::from(c), slot: 0, kind: RowKind::Char,
                look: Look::new(BoxVerticalEdges::Both, RowInk::Face),
            }).collect();
            frame.rows.place(PlacedRow {
                origin: (0.0, f32::from(r) * 16.0), window: DisplayWindowId::new(1),
                role: GlyphRowRole::Text, clip: None, ink_clip: None, cell: (8.0, 16.0),
                palette: Arc::from([FaceId::new(1); 3]),
                row: Arc::new(DisplayRow::new(glyphs, vec![]).lasting()),
            });
        }
        assert!(visible_windows(&frame).contains(&1));
        assert!(!visible_windows(&frame).contains(&2));
        let mut expected = frame.clone();
        let rect = Rect::new(24.0, 160.0, 16.0, 16.0);
        clear_within(&mut expected, 1, rect);
        let mut actual = frame.clone();
        clear_within_pruned(&mut actual, 1, rect);
        assert_eq!(actual.glyphs().collect::<Vec<_>>(), expected.glyphs().collect::<Vec<_>>());
        let placed = actual.rows.rows().filter(|r| matches!(r, FrameRow::Placed(_))).count();
        assert_eq!(placed, 29, "only the 1 overlapping row should be unpacked");
        let mut anims = TextAnimations { dynamic: true, ..Default::default() };
        let mark = TextAnimationKind::Mark { style: MarkStyle::Fade, epoch: 1, colour: [255; 3], accent: [0; 3] };
        anims.replace(vec![(1, TextAnimation {
            window: 1, top: 10, cols: 2, rows: 1, anchor: Some(3), rise: Some((160.0, 16.0)),
            row_byte: Some(3), fps: 30, moving: true, still: false, kind: mark,
        })]);
        anims.paint(&mut frame);
        assert_eq!(frame.motion_overlays.len(), 1);
        assert_eq!(frame.rows.rows().filter(|r| matches!(r, FrameRow::Placed(_))).count(), 29);
    }
}
