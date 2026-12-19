use super::{ChildDraw, EXIT};
use crate::render_thread::child_frames::ChildFrameManager;
use crate::render_thread::child_frames::reveal::{REVEAL, Reveal, ease_out_cubic};
use romacs_display_protocol::PresentedClip;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::frame_time::{EventTime, FrameSample, observe_platform_now};
use std::time::Duration;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A frame drawn at AT, presented at once.
fn sample(at: EventTime) -> FrameSample {
    FrameSample::new(at, Duration::ZERO)
}

/// A frame drawn at AT, presented a 120 Hz frame later.
fn late(at: EventTime) -> FrameSample {
    FrameSample::new(at, ms(8))
}

const ROOT: u64 = u64::MAX;

fn placed(frame: &mut FrameGlyphBuffer, id: u64, parent: u64, (x, y, z): (f32, f32, i32)) {
    use romacs_display_protocol::{Color, DisplayFrameId};
    crate::render_thread::place_frame(frame, DisplayFrameId::new(id), DisplayFrameId::new(parent), x, y, z, 0.0, Color::BLACK, 1.0);
}

fn child_at(id: u64, parent: u64, (x, y, z): (f32, f32, i32)) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(100.0, 40.0);
    placed(&mut frame, id, parent, (x, y, z));
    frame
}

fn child(id: u64) -> FrameGlyphBuffer {
    child_at(id, ROOT, (10.0, 20.0, 0))
}

fn manager() -> ChildFrameManager {
    let mut frames = ChildFrameManager::new();
    let mut root = FrameGlyphBuffer::with_size(1000.0, 1000.0);
    placed(&mut root, ROOT, 0, (0.0, 0.0, i32::MIN));
    frames.set_root_frame(Some(&root));
    frames.set_motion(true);
    frames
}

/// The render pass at AT, presented a frame later: every frame and ghost
/// drawn where it shows, as `render_frame_content_overlays` records it.
fn pass(frames: &mut ChildFrameManager, at: EventTime) {
    let (mut drawn, mut unseen) = (Vec::new(), Vec::new());
    for item in frames.drawing_order() {
        let shows = frames.drawn(item, late(at)).is_some_and(|(entry, (alpha, dy))| alpha > 0.0 && entry.risen_clip(dy).is_some());
        if shows { drawn.push((item, None)) } else { unseen.push(item) }
    }
    frames.note_pass(late(at), drawn, &unseen);
}

/// The opacity and offset frame ID, live, was last drawn with.
fn last_look(frames: &ChildFrameManager, id: u64) -> Option<(f32, f32)> {
    frames.frames[&id].last_drawn.as_ref().map(|drawn| (drawn.alpha, drawn.offset_y))
}

/// A manager showing frame ID settled and drawn, the loop last passing at
/// the returned moment.
fn settled(id: u64) -> (ChildFrameManager, EventTime) {
    let mut frames = manager();
    frames.update_frame(child(id));
    let start = observe_platform_now();
    frames.advance_reveals(start);
    let now = start.plus(REVEAL);
    assert!(!frames.advance_reveals(now));
    pass(&mut frames, now);
    (frames, now)
}

fn ghost_look(frames: &ChildFrameManager, id: u64, at: FrameSample) -> (f32, f32) {
    frames.drawn(ChildDraw::Exiting(id), at).expect("a ghost").1
}

#[test]
fn a_dismissed_frame_is_gone_for_input_at_once_and_its_ghost_fades_down_then_drops() {
    let (mut frames, now) = settled(7);
    assert_eq!(frames.hit_test(20.0, 30.0).map(|hit| hit.0), Some(7));
    assert!(frames.remove_frame(7));
    // Gone for hit testing, the scene and presentations at once.
    assert_eq!(frames.hit_test(20.0, 30.0), None);
    assert!(!frames.frames.contains_key(&7) && frames.sorted_for_rendering().is_empty());
    // Drawn as it was last drawn until the loop starts its fade.
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Exiting(7)]);
    assert_eq!((frames.exiting[&7].start, frames.exiting[&7].from), (None, (1.0, 0.0)));
    assert_eq!(ghost_look(&frames, 7, sample(now)), (1.0, 0.0));
    assert!(frames.animating());
    let start = now.plus(ms(5));
    assert!(frames.advance_reveals(start));
    assert_eq!(frames.exiting[&7].start, Some(start));
    let (mut last_alpha, mut last_dy) = ghost_look(&frames, 7, sample(start));
    assert_eq!((last_alpha, last_dy), (1.0, 0.0));
    for step in 1..=9 {
        let (alpha, dy) = ghost_look(&frames, 7, sample(start.plus(ms(step * 10))));
        assert!(alpha < last_alpha && dy > last_dy, "fades and sinks at {step}");
        (last_alpha, last_dy) = (alpha, dy);
    }
    let (mid_alpha, mid_dy) = ghost_look(&frames, 7, sample(start.plus(ms(45))));
    assert!((mid_alpha - (1.0 - ease_out_cubic(0.5))).abs() < 1e-4 && mid_alpha < 0.15, "snappy: {mid_alpha}");
    assert!((mid_dy - 3.0 * ease_out_cubic(0.5)).abs() < 1e-4);
    assert_eq!(ghost_look(&frames, 7, sample(start.plus(EXIT))), (0.0, 3.0));
    assert!(frames.advance_reveals(start.plus(ms(89))), "still fading before its end");
    assert!(!frames.advance_reveals(start.plus(EXIT)), "no frames asked for once it ends");
    assert!(!frames.animating() && !frames.fading());
    assert!(frames.drawing_order().is_empty());
}

/// S2: a frame last drawn mid-reveal and dismissed after a late redraw
/// fades from the look it was drawn with, never from where its reveal
/// would have reached since.
#[test]
fn a_ghost_starts_from_the_look_last_drawn_never_brighter() {
    let mut frames = manager();
    frames.update_frame(child(3));
    let start = observe_platform_now();
    frames.advance_reveals(start);
    pass(&mut frames, start.plus(ms(30)));
    let drawn = last_look(&frames, 3).expect("drawn");
    let reveal = ease_out_cubic(38.0 / 120.0);
    assert!((drawn.0 - reveal).abs() < 1e-4 && (drawn.1 - 4.0 * (1.0 - reveal)).abs() < 1e-4);
    // The loop runs on while the next draw is late; then it is dismissed.
    let at = start.plus(ms(80));
    assert!(frames.advance_reveals(at));
    assert!(frames.frames[&3].drawn(late(at)).0 > drawn.0, "its reveal has gone on undrawn");
    frames.remove_frame(3);
    assert_eq!(frames.exiting[&3].from, drawn);
    assert_eq!(ghost_look(&frames, 3, late(at)), drawn, "its first ghost frame is its last frame");
    assert!(frames.advance_reveals(at));
    let mut last = drawn.0;
    for step in 0..=9 {
        let (alpha, dy) = ghost_look(&frames, 3, late(at.plus(ms(step * 10))));
        assert!(alpha <= last && alpha <= drawn.0, "never brighter than it was seen at {step}");
        assert!(dy >= drawn.1);
        last = alpha;
    }
}

/// S2: a frame never drawn leaves no ghost, however far its reveal ran.
#[test]
fn a_frame_never_drawn_leaves_no_ghost() {
    // Its reveal never started.
    let mut frames = manager();
    frames.update_frame(child(4));
    assert_eq!(frames.frames[&4].reveal, Reveal::appearing(true));
    frames.remove_frame(4);
    assert!(!frames.fading() && !frames.animating());
    // Its reveal started and ran, but no pass drew it.
    let mut frames = manager();
    frames.update_frame(child(4));
    let start = observe_platform_now();
    assert!(frames.advance_reveals(start));
    assert!(frames.advance_reveals(start.plus(ms(60))));
    assert!(frames.frames[&4].last_drawn.is_none());
    frames.remove_frame(4);
    assert!(!frames.fading(), "first seen as a ghost");
    // Clipped wholly outside the root: its last pass drew nothing.
    let (mut frames, now) = settled(5);
    frames.update_frame(child_at(5, ROOT, (5000.0, 5000.0, 0)));
    assert_eq!(frames.frames[&5].clip_in_root, PresentedClip::Empty);
    pass(&mut frames, now);
    assert!(frames.frames[&5].last_drawn.is_none());
    frames.remove_frame(5);
    assert!(!frames.fading());
    // Last drawn transparent.
    let (mut frames, _) = settled(6);
    frames.frames.get_mut(&6).unwrap().applied_frame_alpha = 0.0;
    pass(&mut frames, now);
    frames.remove_frame(6);
    assert!(!frames.fading());
    assert!(!frames.advance_reveals(now));
}

/// S1: a frame shown again mid-fade eases in from the look its ghost was
/// last drawn with: no jump in opacity or offset, then steadily in.
#[test]
fn a_frame_shown_again_eases_in_from_its_ghosts_last_look() {
    // Shown again before its fade started: it stays as it was.
    let (mut frames, now) = settled(8);
    frames.remove_frame(8);
    assert!(frames.update_frame(child(8)));
    assert!(!frames.fading());
    assert_eq!(frames.frames[&8].reveal, Reveal::Settled);
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Live(8)]);
    // Shown again mid-fade, the loop's last pass well before the ghost's
    // last frame.
    frames.remove_frame(8);
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(ms(20)));
    let ghost = frames.exiting[&8].entry.last_drawn.as_ref().map(|d| (d.alpha, d.offset_y)).expect("the ghost was drawn");
    assert!(ghost.0 > 0.0 && ghost.0 < 0.5 && ghost.1 > 0.0, "{ghost:?}");
    frames.update_frame(child(8));
    assert!(!frames.fading(), "never drawn twice");
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Live(8)]);
    assert_eq!(frames.frames[&8].reveal, Reveal::resuming(ghost));
    assert_eq!(frames.frames[&8].drawn(late(now.plus(ms(25)))), ghost, "its first frame is the ghost's last");
    let resumed = now.plus(ms(30));
    assert!(frames.advance_reveals(resumed));
    let (mut alpha, mut dy) = ghost;
    for step in 0..=16 {
        let (a, d) = frames.frames[&8].drawn(late(resumed.plus(ms(step * 8))));
        assert!(a >= alpha && d <= dy, "steadily in at {step}: {a} {d}");
        assert!(a - alpha < 0.35, "no jump at {step}: {alpha} to {a}");
        (alpha, dy) = (a, d);
    }
    assert_eq!((alpha, dy), (1.0, 0.0));
    assert!(!frames.advance_reveals(resumed.plus(REVEAL)));
}

#[test]
fn reduced_motion_drops_every_ghost_and_leaves_none() {
    let (mut frames, now) = settled(9);
    frames.remove_frame(9);
    frames.advance_reveals(now);
    assert!(frames.fading());
    frames.set_motion(false);
    assert!(!frames.fading() && !frames.animating());
    assert!(frames.drawing_order().is_empty());
    frames.update_frame(child(9));
    pass(&mut frames, now);
    frames.remove_frame(9);
    assert!(!frames.fading(), "without motion a frame vanishes at once");
}

#[test]
fn ghosts_draw_at_their_depth_below_a_live_frame_at_theirs() {
    let mut frames = manager();
    frames.update_frame(child_at(1, ROOT, (0.0, 0.0, 0)));
    frames.update_frame(child_at(2, ROOT, (0.0, 0.0, 1)));
    frames.update_frame(child_at(3, 2, (5.0, 5.0, 0)));
    let now = observe_platform_now();
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(ms(30)));
    // Its subtree leaves ghosts, in order, above the frame below them.
    frames.remove_frame(2);
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Live(1), ChildDraw::Exiting(2), ChildDraw::Exiting(3)]);
    // A frame newly at a ghost's depth draws over it.
    frames.update_frame(child_at(4, ROOT, (0.0, 0.0, 1)));
    let order = frames.drawing_order();
    let at = |item| order.iter().position(|drawn| *drawn == item);
    assert!(at(ChildDraw::Exiting(2)) < at(ChildDraw::Live(4)));
    assert_eq!(frames.all_drawn(sample(observe_platform_now())).count(), 4);
}

/// S3: ghosts stay below the live frame that was drawn above them, though
/// the stack is renumbered once they are gone from it.
#[test]
fn ghosts_stay_below_a_surviving_layer_renumbered_under_them() {
    let mut frames = manager();
    for (id, z) in [(11, 0), (12, 1), (13, 2)] {
        frames.update_frame(child_at(id, ROOT, (0.0, 0.0, z)));
    }
    let now = observe_platform_now();
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(REVEAL));
    frames.remove_frame(11);
    frames.remove_frame(12);
    // The producer ranks what is left from zero.
    frames.update_frame(child_at(13, ROOT, (0.0, 0.0, 0)));
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Exiting(11), ChildDraw::Exiting(12), ChildDraw::Live(13)]);
    // Renumbered between the dismissals too.
    let mut frames = manager();
    for (id, z) in [(11, 0), (12, 1), (13, 2)] {
        frames.update_frame(child_at(id, ROOT, (0.0, 0.0, z)));
    }
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(REVEAL));
    frames.remove_frame(12);
    frames.update_frame(child_at(13, ROOT, (0.0, 0.0, 1)));
    frames.remove_frame(11);
    frames.update_frame(child_at(13, ROOT, (0.0, 0.0, 0)));
    let order = frames.drawing_order();
    assert_eq!(order.last(), Some(&ChildDraw::Live(13)), "{order:?}");
}

/// S1: a frame shown again whose opacity changed while it was hidden eases
/// from its ghost's last drawn opacity to its new one: no jump.
#[test]
fn a_frame_shown_again_eases_to_an_opacity_changed_while_hidden() {
    let (mut frames, now) = settled(8);
    frames.remove_frame(8);
    frames.advance_reveals(now);
    pass(&mut frames, now);
    let last = ghost_look(&frames, 8, late(now));
    let ghost = last.0;
    assert!(ghost > 0.5 && ghost < 1.0, "{ghost}");
    frames.update_frame(child(8));
    // Its opacity, applied once it is live again (`apply_surface_frame_opacity`).
    frames.frames.get_mut(&8).unwrap().applied_frame_alpha = 0.5;
    assert_eq!(frames.frames[&8].drawn(late(now)), last, "its first frame is the ghost's last");
    let resumed = now.plus(ms(10));
    frames.advance_reveals(resumed);
    let mut alpha = ghost;
    for step in 0..=16 {
        let a = frames.frames[&8].drawn(late(resumed.plus(ms(step * 8)))).0;
        assert!(a <= alpha && a >= 0.5 && alpha - a < 0.15, "steadily to its own at {step}: {alpha} to {a}");
        alpha = a;
    }
    assert_eq!(frames.frames[&8].drawn(late(resumed.plus(REVEAL))), (0.5, 0.0));
}

/// S2: a ghost is what was drawn, not what arrived since: a payload, a
/// move and an opacity no pass drew never show in it, and the picture
/// drawn stays resident until then.
#[test]
fn a_ghost_never_shows_what_no_pass_drew() {
    let (mut frames, _) = settled(7);
    let drawn = child(7);
    let mut wider = child_at(7, ROOT, (50.0, 60.0, 0));
    wider.width = 140.0;
    assert!(frames.update_frame(wider));
    frames.frames.get_mut(&7).unwrap().applied_frame_alpha = 0.3;
    let widths = |frames: &ChildFrameManager| frames.drawable_frames().map(|frame| frame.width).collect::<Vec<_>>();
    assert_eq!(widths(&frames), vec![140.0, 100.0], "the payload drawn stays fenced");
    frames.remove_frame(7);
    let ghost = &frames.exiting[&7];
    assert!(ghost.entry.frame == drawn, "the payload drawn");
    assert_eq!((ghost.entry.abs_x, ghost.entry.abs_y), (10.0, 20.0), "where it was drawn");
    assert_eq!(ghost.from, (1.0, 0.0), "as opaque as it was drawn");
    assert_eq!(widths(&frames), vec![100.0]);
}

/// S3: ghosts left one after another keep the order they were drawn in
/// below the layer left over, however the producer ranks it.
#[test]
fn ghosts_left_in_turn_keep_their_order_below_what_stays() {
    let mut frames = manager();
    let stack = |frames: &mut ChildFrameManager, ids: &[u64]| {
        for (z, &id) in (0..).zip(ids) {
            frames.update_frame(child_at(id, ROOT, (0.0, 0.0, z)));
        }
    };
    let (l, a, b, c) = (21, 22, 23, 24);
    stack(&mut frames, &[l, a, b, c]);
    let now = observe_platform_now();
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(REVEAL));
    frames.remove_frame(a);
    stack(&mut frames, &[l, b, c]);
    frames.remove_frame(l);
    stack(&mut frames, &[b, c]);
    frames.remove_frame(b);
    stack(&mut frames, &[c]);
    let ghosts = [ChildDraw::Exiting(l), ChildDraw::Exiting(a), ChildDraw::Exiting(b)];
    assert_eq!(frames.drawing_order(), [ghosts.as_slice(), &[ChildDraw::Live(c)]].concat());
    // Drawn and ended in turn, the rest keep their order.
    pass(&mut frames, now.plus(REVEAL));
    frames.exiting.remove(&a);
    frames.reanchor(a, Some(b));
    assert_eq!(frames.drawing_order(), vec![ChildDraw::Exiting(l), ChildDraw::Exiting(b), ChildDraw::Live(c)]);
}

/// S4: a frame shown again and hidden before any pass draws it leaves the
/// ghost it took the place of: its frozen picture, as last drawn.
#[test]
fn a_frame_shown_and_hidden_again_before_a_draw_keeps_its_frozen_picture() {
    let mut frames = manager();
    frames.update_frame(child(9));
    let start = observe_platform_now();
    frames.advance_reveals(start);
    let now = start.plus(REVEAL);
    frames.advance_reveals(now);
    let mut painted = child(9);
    painted.width = 77.0;
    frames.note_pass(late(now), vec![(ChildDraw::Live(9), Some(painted.clone()))], &[]);
    frames.remove_frame(9);
    assert!(frames.exiting[&9].entry.frame == painted, "its animations frozen in it");
    frames.advance_reveals(now);
    pass(&mut frames, now.plus(ms(10)));
    let last = ghost_look(&frames, 9, late(now.plus(ms(10))));
    frames.update_frame(child(9));
    frames.remove_frame(9);
    let ghost = &frames.exiting[&9];
    assert!(ghost.entry.frame == painted, "still its frozen picture");
    assert_eq!(ghost.from, last, "from where its last ghost was drawn");
}
