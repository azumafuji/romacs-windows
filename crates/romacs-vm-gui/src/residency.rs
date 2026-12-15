//! Image residency: the decoded pixels of every image the VM's cache holds
//! (fonts.rs's `decode_image' keeps them by the image's id), and which of
//! them the renderer has.  An image goes to the renderer the first time a
//! frame about to be submitted draws it, ahead of that frame on the same
//! channel; one the VM's cache releases is retired there, which the
//! renderer defers until no presented frame draws it.  One the renderer
//! evicted, or lost with its GPU, goes again the next time a frame draws it.
//! The channel is the frame's too: a publication sends at most
//! `ASSETS_PER_PUBLICATION` loads and retirements, none while the channel
//! is full, and the frame goes again with the rest.  Native surfaces (a
//! model, a browser page's) that Lisp freed retire after the frame that no
//! longer draws them, as many at a time, so a full channel never loses one.
//! Each top-level frame (root) keeps its own debt: the epoch its scene last
//! sent all its images at.  A device reset or landed pixels start a new
//! epoch, so whichever root's publication drains the reset, every other
//! root still goes again, and one root's publication never clears another's
//! unsent loads.
use romacs_display_protocol::{FrameGlyph, FrameGlyphBuffer};
use romacs_display_runtime::paint_host::PaintSender;
use romacs_imaging::decode::SemanticImageDecoded;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Most loads and retirements one publication sends: the paint channel
/// (64 commands) keeps room for the frame that draws them.
const ASSETS_PER_PUBLICATION: usize = 16;

/// Where images go: the renderer, through the paint channel.  `load' and
/// `retire' answer false, sending nothing, while the channel is full.
pub trait Sink {
    /// Queue the pixels for an upload attempt.
    ///
    /// # Errors
    /// Returns an error when the render thread has stopped.
    fn load(&self, id: u32, attempt: u64, decoded: Arc<SemanticImageDecoded>) -> Result<bool, String>;
    /// Queue retirement of the renderer's copy.
    ///
    /// # Errors
    /// Returns an error when the render thread has stopped.
    fn retire(&self, id: u32) -> Result<bool, String>;
    /// Free native surface ID once no presented frame draws it: false
    /// while the channel is full.
    ///
    /// # Errors
    /// The render thread is gone.
    fn free_surface(&self, id: u32) -> Result<bool, String>;
    /// The images it lost since the last call, and whether it lost them all.
    fn lost(&self) -> (Vec<u32>, bool);
    /// Whether it lost them all since the last call, without taking that.
    fn reset_pending(&self) -> bool;
}

impl Sink for PaintSender {
    fn load(&self, id: u32, attempt: u64, decoded: Arc<SemanticImageDecoded>) -> Result<bool, String> {
        self.load_image(id, attempt, decoded)
    }
    fn retire(&self, id: u32) -> Result<bool, String> { self.retire_image(id) }
    fn free_surface(&self, id: u32) -> Result<bool, String> { PaintSender::free_surface(self, id) }
    fn lost(&self) -> (Vec<u32>, bool) { self.take_lost_images() }
    fn reset_pending(&self) -> bool { self.images_reset_pending() }
}

#[derive(Default)]
pub struct Images {
    decoded: HashMap<u32, Arc<SemanticImageDecoded>>,
    /// The images the renderer has, by the attempt that sent each.
    resident: HashMap<u32, u64>,
    /// The last attempt sent for each image the VM still holds.
    attempts: HashMap<u32, u64>,
    released: Vec<u32>,
    /// A publication left retirements unsent: the next one sends them.
    retiring: bool,
    /// Native surfaces Lisp freed, still to retire in the renderer.
    surfaces: VecDeque<u32>,
    /// Advanced when pixels land or the renderer loses every image it had:
    /// a scene published before may lack images it draws.
    epoch: u64,
    /// Each top-level frame's last publication: the epoch it sent all its
    /// frames' images at, or none when it left some unsent.  Durable, so
    /// that one root's publication never answers for another's.
    roots: HashMap<u64, Option<u64>>,
}

pub type Shared = std::rc::Rc<std::cell::RefCell<Images>>;

impl Images {
    /// Keep ID's pixels for the renderer.
    pub fn hold(&mut self, id: u32, decoded: SemanticImageDecoded) {
        self.decoded.insert(id, Arc::new(decoded));
    }

    /// Keep ID's pixels, decoded after a frame may have drawn it: every
    /// frame published before goes again.
    pub fn land(&mut self, id: u32, decoded: SemanticImageDecoded) {
        self.hold(id, decoded);
        self.epoch += 1;
    }

    /// Drop ID's pixels; the renderer's copy goes at the next publication.
    pub fn release(&mut self, id: u32) {
        self.decoded.remove(&id);
        self.attempts.remove(&id);
        if self.resident.remove(&id).is_some() { self.released.push(id); }
    }

    /// Retire native surface ID at the next publication: the loop paints
    /// again to send it.
    pub fn free_surface(&mut self, id: u32) {
        self.surfaces.push_back(id);
    }

    /// Forget top-level frame ROOT, whose window is gone: it owes no paint.
    pub fn forget(&mut self, root: u64) {
        self.roots.remove(&root);
    }

    /// Whether ROOT's frame must be submitted again though it is unchanged:
    /// pixels it may lack landed since its publication, that publication
    /// left images unsent, a GPU rebuild lost images (drained by another
    /// root's publication or not yet), or retirements or freed surfaces
    /// wait for any publication.  (An image the renderer evicts is one no
    /// presented frame draws, so a frame that draws it again is a changed
    /// one.)  A root never published owes only once some epoch passed.
    pub fn must_repaint(&self, sink: &impl Sink, root: u64) -> bool {
        let owes = self.roots.get(&root).map_or(self.epoch != 0, |&done| done != Some(self.epoch));
        owes || self.queued() || self.reset_unseen(sink)
    }

    /// Whether some frame published before must be submitted again
    /// (`must_repaint`): what wakes the loop for a peer as for the selected.
    pub fn behind(&self, sink: &impl Sink) -> bool {
        self.roots.values().any(|&done| done != Some(self.epoch)) || self.queued() || self.reset_unseen(sink)
    }

    fn queued(&self) -> bool { self.retiring || !self.surfaces.is_empty() }

    fn reset_unseen(&self, sink: &impl Sink) -> bool { !self.resident.is_empty() && sink.reset_pending() }

    /// Send SINK the images FRAMES draw that it lacks, then retire the
    /// released ones, at most `ASSETS_PER_PUBLICATION` in all; what does
    /// not go waits for the next publication, the scene's root (that of
    /// the first frame) marked to go again.  A frame drawing an image the
    /// renderer lacks draws nothing there.
    ///
    /// # Errors
    /// Propagates a sink error while uploading or retiring images.
    pub fn publish<'a>(&mut self, sink: &impl Sink, frames: impl IntoIterator<Item = &'a FrameGlyphBuffer>) -> Result<(), String> {
        self.take_lost(sink);
        let mut frames = frames.into_iter().peekable();
        let root = frames.peek().map(|frame| frame.frame_placement.frame().get());
        let mut budget = ASSETS_PER_PUBLICATION;
        let loaded = self.load_drawn(sink, frames, &mut budget)?;
        self.retiring = !self.retire_released(sink, &mut budget)?;
        if let Some(root) = root { self.roots.insert(root, loaded.then_some(self.epoch)); }
        Ok(())
    }

    /// What SINK lost since the last publication: a GPU rebuild that lost
    /// images starts a new epoch, so every root's scene goes again.
    fn take_lost(&mut self, sink: &impl Sink) {
        let (evicted, reset) = sink.lost();
        if reset && !self.resident.is_empty() {
            self.resident.clear();
            self.epoch += 1;
        }
        for id in evicted { self.resident.remove(&id); }
    }

    /// Send SINK the images FRAMES draw that it lacks, spending BUDGET:
    /// false when the budget or a full channel left some unsent.  Without
    /// images held, no frame draws one: a session without images scans no
    /// glyphs.
    fn load_drawn<'a>(&mut self, sink: &impl Sink, frames: impl Iterator<Item = &'a FrameGlyphBuffer>, budget: &mut usize) -> Result<bool, String> {
        if self.decoded.is_empty() { return Ok(true); }
        for frame in frames {
            for glyph in frame.rows.glyphs_where(|flags| flags.images) {
                let FrameGlyph::Image { image_id, .. } = &*glyph else { continue };
                let id = image_id.get();
                if self.resident.contains_key(&id) { continue; }
                let Some(decoded) = self.decoded.get(&id) else { continue };
                let attempt = self.attempts.get(&id).map_or(1, |a| a + 1);
                if *budget == 0 || !sink.load(id, attempt, decoded.clone())? { return Ok(false); }
                *budget -= 1;
                self.attempts.insert(id, attempt);
                self.resident.insert(id, attempt);
            }
        }
        Ok(true)
    }

    /// Retire the released images in SINK, spending BUDGET: false when the
    /// budget or a full channel left some, kept in order for later.
    fn retire_released(&mut self, sink: &impl Sink, budget: &mut usize) -> Result<bool, String> {
        let released = std::mem::take(&mut self.released);
        for (i, &id) in released.iter().enumerate() {
            if *budget == 0 || !sink.retire(id)? {
                self.released.extend_from_slice(&released[i..]);
                return Ok(false);
            }
            *budget -= 1;
        }
        Ok(true)
    }

    /// Free the surfaces Lisp freed, once the frame that no longer draws
    /// them has gone (after `publish` and its paint): no scene the renderer
    /// holds draws a freed surface.  At most `ASSETS_PER_PUBLICATION`; the
    /// rest, and those a full channel refused, go after the next frame.
    ///
    /// # Errors
    /// The render thread is gone.
    pub fn retire_surfaces(&mut self, sink: &impl Sink) -> Result<(), String> {
        for _ in 0..ASSETS_PER_PUBLICATION {
            let Some(&id) = self.surfaces.front() else { break };
            if !sink.free_surface(id)? { break; }
            self.surfaces.pop_front();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A renderer that records what it is sent and loses what it is told,
    /// its channel full after `room` commands when that is set.
    #[derive(Default)]
    struct Renderer { sent: RefCell<Vec<String>>, lost: RefCell<(Vec<u32>, bool)>, room: std::cell::Cell<Option<usize>> }

    impl Renderer {
        fn take(&self) -> bool {
            match self.room.get() {
                Some(0) => false,
                Some(n) => { self.room.set(Some(n - 1)); true }
                None => true,
            }
        }
    }

    impl Sink for Renderer {
        fn load(&self, id: u32, attempt: u64, _: Arc<SemanticImageDecoded>) -> Result<bool, String> {
            if !self.take() { return Ok(false) }
            self.sent.borrow_mut().push(format!("load {id}/{attempt}"));
            Ok(true)
        }
        fn retire(&self, id: u32) -> Result<bool, String> {
            if !self.take() { return Ok(false) }
            self.sent.borrow_mut().push(format!("retire {id}"));
            Ok(true)
        }
        fn free_surface(&self, id: u32) -> Result<bool, String> {
            if !self.take() { return Ok(false) }
            self.sent.borrow_mut().push(format!("free {id}"));
            Ok(true)
        }
        fn lost(&self) -> (Vec<u32>, bool) { std::mem::take(&mut *self.lost.borrow_mut()) }
        fn reset_pending(&self) -> bool { self.lost.borrow().1 }
    }

    fn decoded() -> SemanticImageDecoded {
        use romacs_display_protocol::image_diagnostic::{ImageDiagnosticSubject, ImageFormatName, ImageLoadIdentity};
        use romacs_display_protocol::*;
        use romacs_imaging::decode::{SemanticImageDecoder, SemanticImageRequest, SemanticImageSource};
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"/>"#.to_vec();
        SemanticImageDecoder::default().decode_pixels(SemanticImageRequest {
            source: SemanticImageSource::Data { data: EncodedBytes::new(svg), resources: romacs_imaging::SvgResourceContext::Isolated },
            size: ImageSizeSpec::new(AxisSize::resolve(None, None), AxisSize::resolve(None, None)), rotation: ImageRotation::None,
            realization: ImageRealization::new(1.0, 1.0, 1.0), colors: ImageColorContext::from_pixels(0, 0xff_ff_ff),
            mask: ImageMaskPolicy::Preserve, frame: ImageFrameIndex::new(0),
            sequence: ImageSequenceId::new(1).unwrap(), limit: ImageSizeLimit::UNLIMITED,
            identity: ImageLoadIdentity::new(ImageFormatName::from_lisp_type("svg"), ImageDiagnosticSubject::Spec("test".into())),
        }).unwrap()
    }

    fn drawing(ids: &[u32]) -> FrameGlyphBuffer {
        let mut frame = FrameGlyphBuffer::new();
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        for &id in ids { frame_b.add_image((romacs_display_protocol::ImageId::new(id), romacs_display_protocol::image::ImageSourceRect::FULL), (0.0, 0.0, frame_b.slot_row(0.0)), (4.0, 3.0), romacs_display_protocol::Rect::new(0.0, 0.0, 4.0, 3.0), romacs_display_protocol::FaceId::new(0)); }
        frame
    }

    /// ROOT's top-level frame drawing IDS, or its child frame when CHILD.
    fn on(root: u64, child: Option<u64>, ids: &[u32]) -> FrameGlyphBuffer {
        use romacs_display_protocol::{DisplayFrameId, ParentFrameRect, PresentedFramePlacement};
        let mut frame = drawing(ids);
        let (id, parent) = child.map_or((root, None), |child| (child, Some(DisplayFrameId::new(root))));
        frame.frame_placement = PresentedFramePlacement::new(DisplayFrameId::new(id), frame.presentation_id, parent,
                                                             ParentFrameRect::new(0.0, 0.0, 4.0, 3.0).unwrap(), 0);
        frame
    }

    /// One pass of the loop over ROOTS, unchanged, in its order (peers
    /// first, the selected last): each painted only when residency asks.
    /// The roots it painted.
    fn cycle(images: &mut Images, renderer: &Renderer, roots: &[(u64, &[u32])]) -> Vec<u64> {
        let mut painted = Vec::new();
        for &(root, ids) in roots {
            if !images.must_repaint(renderer, root) { continue }
            images.publish(renderer, [&on(root, None, ids)]).unwrap();
            images.retire_surfaces(renderer).unwrap();
            painted.push(root);
        }
        painted
    }

    /// Cycles until no root owes a paint, at most ten: the roots each painted.
    fn settle(images: &mut Images, renderer: &Renderer, roots: &[(u64, &[u32])]) -> Vec<Vec<u64>> {
        let mut cycles = Vec::new();
        while images.behind(renderer) {
            assert!(cycles.len() < 10, "residency never settles: {cycles:?}");
            cycles.push(cycle(images, renderer, roots));
        }
        cycles
    }

    /// The loads the renderer was sent, sorted.
    fn loads(renderer: &Renderer) -> Vec<String> {
        let mut loads: Vec<_> = renderer.sent.borrow().iter().filter(|s| s.starts_with("load")).cloned().collect();
        loads.sort();
        loads
    }

    #[test]
    fn an_image_goes_once_when_drawn_and_retires_when_released() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        images.hold(1, decoded());
        images.hold(2, decoded());
        images.publish(&renderer, [&drawing(&[])]).unwrap();
        images.publish(&renderer, [&drawing(&[1])]).unwrap();
        images.publish(&renderer, [&drawing(&[1])]).unwrap();
        // Released before it was ever drawn: nothing to retire.
        images.release(2);
        images.release(1);
        images.publish(&renderer, [&drawing(&[1])]).unwrap();
        assert_eq!(*renderer.sent.borrow(), ["load 1/1", "retire 1"]);
    }

    #[test]
    fn an_evicted_image_goes_again_from_the_vms_pixels() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        images.hold(1, decoded());
        images.hold(2, decoded());
        images.publish(&renderer, [&drawing(&[1, 2])]).unwrap();
        renderer.lost.borrow_mut().0.push(1);
        images.publish(&renderer, [&drawing(&[1, 2])]).unwrap();
        // A GPU rebuild loses both: the unchanged frame on screen is submitted again.
        assert!(!images.must_repaint(&renderer, 0));
        renderer.lost.borrow_mut().1 = true;
        assert!(images.must_repaint(&renderer, 0));
        images.publish(&renderer, [&drawing(&[2]), &drawing(&[1])]).unwrap();
        assert_eq!(*renderer.sent.borrow(), ["load 1/1", "load 2/1", "load 1/2", "load 2/2", "load 1/3"]);
    }

    /// Forty new images in one frame go sixteen at a time, the frame marked
    /// to go again until all are sent; a full channel sends nothing more
    /// and keeps the retirements for later.
    #[test]
    fn a_frame_of_many_images_goes_in_bounded_publications() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        let ids: Vec<u32> = (1..=40).collect();
        for &id in &ids { images.hold(id, decoded()); }
        let mut publications = 0;
        loop {
            images.publish(&renderer, [&drawing(&ids)]).unwrap();
            publications += 1;
            if !images.must_repaint(&renderer, 0) { break }
        }
        assert_eq!((publications, renderer.sent.borrow().len()), (3, 40));
        images.release(1);
        images.release(2);
        images.hold(41, decoded());
        // Full: nothing goes, and the frame goes again.
        renderer.room.set(Some(0));
        images.publish(&renderer, [&drawing(&[41])]).unwrap();
        assert!(images.must_repaint(&renderer, 0));
        // Room for one: the image; the retirements wait, and go next.
        renderer.room.set(Some(1));
        images.publish(&renderer, [&drawing(&[41])]).unwrap();
        assert!(images.must_repaint(&renderer, 0));
        renderer.room.set(None);
        images.publish(&renderer, [&drawing(&[41])]).unwrap();
        assert!(!images.must_repaint(&renderer, 0));
        assert_eq!(renderer.sent.borrow()[40..], ["load 41/1", "retire 1", "retire 2"]);
        // Forty retirements go sixteen at a time too.
        for id in 3..=41 { images.release(id); }
        let mut publications = 0;
        loop {
            images.publish(&renderer, [&drawing(&[])]).unwrap();
            publications += 1;
            if !images.must_repaint(&renderer, 0) { break }
        }
        assert_eq!((publications, renderer.sent.borrow().len()), (3, 43 + 39));
    }


    /// A freed surface the full channel refused stays to retire: the frame
    /// goes again, and the next publication with room frees it once.
    #[test]
    fn a_freed_surface_survives_a_full_channel() {
        let renderer = Renderer::default();
        let mut images = Images::default();
        images.free_surface(5);
        assert!(images.must_repaint(&renderer, 0));
        renderer.room.set(Some(0));
        images.publish(&renderer, std::iter::empty()).unwrap();
        images.retire_surfaces(&renderer).unwrap();
        assert!(images.must_repaint(&renderer, 0), "refused: it goes again");
        assert!(renderer.sent.borrow().is_empty());
        renderer.room.set(None);
        for _ in 0..2 {
            images.publish(&renderer, std::iter::empty()).unwrap();
            images.retire_surfaces(&renderer).unwrap();
        }
        assert_eq!(*renderer.sent.borrow(), ["free 5"]);
        assert!(!images.must_repaint(&renderer, 0));
    }

    /// Many freed surfaces go in order, at most one batch after each frame,
    /// each once.
    #[test]
    fn freed_surfaces_go_in_batches_after_each_frame() {
        let renderer = Renderer::default();
        let mut images = Images::default();
        for id in 0..40 { images.free_surface(id); }
        let mut frames = 0;
        while images.must_repaint(&renderer, 0) {
            images.publish(&renderer, std::iter::empty()).unwrap();
            images.retire_surfaces(&renderer).unwrap();
            frames += 1;
        }
        let expected: Vec<_> = (0..40).map(|id| format!("free {id}")).collect();
        assert_eq!((frames, renderer.sent.borrow().clone()), (3, expected));
    }

    /// A freed surface (a browser page's among them) waits for the frame
    /// that no longer draws it, survives a full channel, and keeps its
    /// order with the others.
    #[test]
    fn a_freed_surface_goes_after_the_frame_and_survives_a_full_channel() {
        let renderer = Renderer::default();
        let mut images = Images::default();
        images.free_surface(9);
        images.free_surface(3);
        assert!(renderer.sent.borrow().is_empty(), "nothing goes before the frame");
        renderer.room.set(Some(0));
        images.publish(&renderer, std::iter::empty()).unwrap();
        images.retire_surfaces(&renderer).unwrap();
        assert!(images.must_repaint(&renderer, 0), "refused: it goes again");
        renderer.room.set(None);
        images.publish(&renderer, std::iter::empty()).unwrap();
        images.retire_surfaces(&renderer).unwrap();
        assert_eq!(*renderer.sent.borrow(), ["free 9", "free 3"]);
        assert!(!images.must_repaint(&renderer, 0));
    }

    /// A device reset reaches every root, whichever publication drains it:
    /// unchanged peers and the selected frame each go once, then none.
    #[test]
    fn a_reset_repaints_every_root_once() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        for id in [10, 20, 30] { images.hold(id, decoded()); }
        let roots: [(u64, &[u32]); 3] = [(1, &[10]), (2, &[20]), (3, &[30])];
        for &(root, ids) in &roots { images.publish(&renderer, [&on(root, None, ids)]).unwrap(); }
        assert!(!images.behind(&renderer));
        renderer.lost.borrow_mut().1 = true;
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1, 2, 3]]);
        assert_eq!(loads(&renderer), ["load 10/1", "load 10/2", "load 20/1", "load 20/2", "load 30/1", "load 30/2"]);
    }

    /// The selected frame, changed, drains a reset after the peers were
    /// passed over: the peers still owe, and go on the next pass.
    #[test]
    fn a_reset_the_selected_frame_drains_still_reaches_the_peers() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        for id in [10, 20] { images.hold(id, decoded()); }
        let roots: [(u64, &[u32]); 2] = [(1, &[10]), (2, &[20])];
        for &(root, ids) in &roots { images.publish(&renderer, [&on(root, None, ids)]).unwrap(); }
        renderer.lost.borrow_mut().1 = true;
        images.publish(&renderer, [&on(2, None, &[20])]).unwrap();
        assert!(images.must_repaint(&renderer, 1) && !images.must_repaint(&renderer, 2));
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1]]);
        assert_eq!(loads(&renderer), ["load 10/1", "load 10/2", "load 20/1", "load 20/2"]);
    }

    /// Forty images on one peer go sixteen at a time though other roots
    /// publish in between, each once; after a reset, each once more, the
    /// other roots once.
    #[test]
    fn a_peers_many_images_survive_other_roots_publishing() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        for id in 1..=41 { images.hold(id, decoded()); }
        let many: Vec<u32> = (1..=40).collect();
        let roots: [(u64, &[u32]); 3] = [(1, &many[..]), (2, &[41]), (3, &[])];
        for &(root, ids) in &roots { images.publish(&renderer, [&on(root, None, ids)]).unwrap(); }
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1], vec![1]]);
        let once: Vec<_> = (1..=41).map(|id| format!("load {id}/1")).collect();
        let mut expected = once.clone();
        expected.sort();
        assert_eq!(loads(&renderer), expected);
        renderer.lost.borrow_mut().1 = true;
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1, 2, 3], vec![1], vec![1]]);
        let mut expected: Vec<_> = once.into_iter().chain((1..=41).map(|id| format!("load {id}/2"))).collect();
        expected.sort();
        assert_eq!(loads(&renderer), expected);
    }

    /// A load the full channel refused on a peer goes again though another
    /// root published since; a root forgotten with its window owes nothing.
    #[test]
    fn a_refused_load_survives_another_roots_publication() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        for id in [1, 2] { images.hold(id, decoded()); }
        let roots: [(u64, &[u32]); 2] = [(1, &[1]), (2, &[2])];
        renderer.room.set(Some(0));
        images.publish(&renderer, [&on(1, None, &[1])]).unwrap();
        renderer.room.set(None);
        images.publish(&renderer, [&on(2, None, &[2])]).unwrap();
        assert!(images.must_repaint(&renderer, 1) && !images.must_repaint(&renderer, 2));
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1]]);
        assert_eq!(*renderer.sent.borrow(), ["load 2/1", "load 1/1"]);
        renderer.room.set(Some(0));
        images.hold(3, decoded());
        images.publish(&renderer, [&on(1, None, &[3])]).unwrap();
        assert!(images.behind(&renderer));
        images.forget(1);
        assert!(!images.behind(&renderer));
    }

    /// A reset whose first repaint the full channel refuses: that peer goes
    /// again, the other roots once, every image reloaded once.
    #[test]
    fn a_reset_with_a_refused_retry_reloads_each_image_once() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        for id in [1, 2, 3] { images.hold(id, decoded()); }
        let roots: [(u64, &[u32]); 3] = [(1, &[1]), (2, &[2]), (3, &[3])];
        for &(root, ids) in &roots { images.publish(&renderer, [&on(root, None, ids)]).unwrap(); }
        renderer.lost.borrow_mut().1 = true;
        renderer.room.set(Some(0));
        images.publish(&renderer, [&on(1, None, &[1])]).unwrap();
        renderer.room.set(None);
        assert_eq!(cycle(&mut images, &renderer, &roots[1..]), [2, 3]);
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1]]);
        assert_eq!(loads(&renderer), ["load 1/1", "load 1/2", "load 2/1", "load 2/2", "load 3/1", "load 3/2"]);
    }

    /// Pixels landing reach each root published before; a scene's child
    /// frames count for the root that leads it.
    #[test]
    fn landed_pixels_reach_every_root_and_children_count_for_their_root() {
        let (mut images, renderer) = (Images::default(), Renderer::default());
        images.hold(1, decoded());
        for root in [1, 2] { images.publish(&renderer, [&on(root, None, &[]), &on(root, Some(root + 10), &[1])]).unwrap(); }
        assert!(!images.behind(&renderer));
        images.land(5, decoded());
        assert!(images.must_repaint(&renderer, 1) && images.must_repaint(&renderer, 2));
        let roots: [(u64, &[u32]); 2] = [(1, &[5]), (2, &[])];
        assert_eq!(settle(&mut images, &renderer, &roots), [vec![1, 2]]);
        assert_eq!(*renderer.sent.borrow(), ["load 1/1", "load 5/1"]);
    }
}
