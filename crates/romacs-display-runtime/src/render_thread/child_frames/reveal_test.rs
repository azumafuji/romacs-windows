use super::{REVEAL, Reveal, ease_out_cubic, reveal_demand};
use crate::render_thread::frame_sched::{DemandReason, FrameCoordinator, LoopWake, NativeWindowId, PacingAction};
use crate::render_thread::child_frames::{ChildDraw, ChildFrameManager};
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

const ROOT: u64 = u64::MAX;

fn placed(frame: &mut FrameGlyphBuffer, id: u64, parent: u64, (x, y, z): (f32, f32, i32)) {
    use romacs_display_protocol::{Color, DisplayFrameId};
    crate::render_thread::place_frame(frame, DisplayFrameId::new(id), DisplayFrameId::new(parent), x, y, z, 0.0, Color::BLACK, 1.0);
}

fn child(id: u64, width: f32) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(width, 40.0);
    placed(&mut frame, id, ROOT, (10.0, 20.0, 0));
    frame
}

fn manager() -> ChildFrameManager {
    let mut frames = ChildFrameManager::new();
    let mut root = FrameGlyphBuffer::with_size(1000.0, 1000.0);
    placed(&mut root, ROOT, 0, (0.0, 0.0, i32::MIN));
    frames.set_root_frame(Some(&root));
    frames
}

#[test]
fn a_reveal_eases_out_from_transparent_and_below_to_in_place() {
    let start = observe_platform_now();
    let reveal = Reveal::appearing(true).at(start);
    assert_eq!(reveal, Reveal::Since { start, from: (0.0, 4.0) });
    assert_eq!(reveal.look(sample(start), 1.0), (0.0, 4.0));
    let (mid_alpha, mid_dy) = reveal.look(sample(start.plus(ms(60))), 1.0);
    assert!((mid_alpha - ease_out_cubic(0.5)).abs() < 1e-4 && mid_alpha > 0.85, "eased out: {mid_alpha}");
    assert!((mid_dy - 4.0 * (1.0 - mid_alpha)).abs() < 1e-4);
    let mut last = 0.0;
    for step in 0..=12 {
        let (alpha, _) = reveal.look(sample(start.plus(ms(step * 10))), 1.0);
        assert!(alpha >= last, "monotonic at {step}");
        last = alpha;
    }
    assert_eq!(reveal.look(sample(start.plus(REVEAL)), 1.0), (1.0, 0.0));
    assert_eq!(reveal.at(start.plus(ms(119))), reveal, "still running before its end");
    assert_eq!(reveal.at(start.plus(REVEAL)), Reveal::Settled);
    assert_eq!(Reveal::Settled.look(sample(start), 1.0), (1.0, 0.0));
}

#[test]
fn only_a_new_appearance_reveals_and_updates_keep_the_reveal() {
    let mut frames = manager();
    frames.set_motion(true);
    assert!(frames.update_frame(child(7, 100.0)));
    assert_eq!(frames.frames[&7].reveal, Reveal::appearing(true));
    let start = observe_platform_now();
    assert!(frames.advance_reveals(start));
    // A resize or new content mid-reveal neither restarts nor settles it.
    assert!(frames.update_frame(child(7, 140.0)));
    assert_eq!(frames.frames[&7].reveal, Reveal::Since { start, from: (0.0, 4.0) });
    assert!(!frames.advance_reveals(start.plus(REVEAL)));
    assert_eq!(frames.frames[&7].reveal, Reveal::Settled);
    // Updates of a frame already shown never reveal it again.
    assert!(frames.update_frame(child(7, 90.0)));
    assert_eq!(frames.frames[&7].reveal, Reveal::Settled);
    assert!(!frames.animating());
    // Removed, faded out and shown again, it is new.
    frames.note_drawn(ChildDraw::Live(7), sample(start.plus(REVEAL)), None);
    frames.remove_frame(7);
    let dismissed = start.plus(REVEAL.mul_f32(2.0));
    assert!(frames.advance_reveals(dismissed), "its ghost fades");
    assert!(!frames.advance_reveals(dismissed.plus(super::super::exit::EXIT)));
    frames.update_frame(child(7, 90.0));
    assert_eq!(frames.frames[&7].reveal, Reveal::appearing(true));
}

#[test]
fn without_motion_a_frame_shows_at_once_and_running_reveals_settle() {
    let mut frames = manager();
    frames.set_motion(false);
    frames.update_frame(child(3, 100.0));
    assert_eq!(frames.frames[&3].reveal, Reveal::Settled);
    assert!(!frames.advance_reveals(observe_platform_now()));
    frames.set_motion(true);
    frames.update_frame(child(4, 100.0));
    assert!(frames.animating());
    frames.set_motion(false);
    assert!(!frames.animating(), "reduced motion settles a reveal at once");
    let entry = &frames.frames[&4];
    assert_eq!(entry.drawn(sample(observe_platform_now())), (entry.applied_frame_alpha, 0.0));
}

#[test]
fn the_drawn_opacity_is_the_frames_own_times_its_reveal() {
    let mut frames = manager();
    frames.set_motion(true);
    frames.update_frame(child(5, 100.0));
    let start = observe_platform_now();
    frames.advance_reveals(start);
    let entry = frames.frames.get_mut(&5).unwrap();
    entry.applied_frame_alpha = 0.5;
    let (alpha, dy) = entry.drawn(sample(start.plus(ms(60))));
    assert!((alpha - 0.5 * ease_out_cubic(0.5)).abs() < 1e-4);
    assert!(dy > 0.0 && dy < 4.0);
    assert!(entry.drawn(sample(start)).0 <= 0.0, "a reveal's first instant shows nothing");
}

#[test]
fn a_reveal_asks_for_frames_while_it_runs_and_retracts_once_settled() {
    let start = observe_platform_now();
    let id = NativeWindowId(1);
    let rate = std::num::NonZeroU16::new(120);
    let mut coordinator = FrameCoordinator::new();
    assert_eq!(reveal_demand(&mut coordinator, id, rate, start), PacingAction::RequestRedraw);
    assert!(coordinator.active_reasons(id).contains(&DemandReason::FiniteEffect));
    // Still running a frame later: its next frame is scheduled at the rate.
    reveal_demand(&mut coordinator, id, rate, start.plus(ms(1)));
    assert!(coordinator.has_deadline(id, DemandReason::FiniteEffect));
    // Settled: no standing demand, and nothing wakes the loop for it.
    assert_eq!(reveal_demand(&mut coordinator, id, None, start.plus(REVEAL)), PacingAction::Sleep);
    assert!(!coordinator.has_deadline(id, DemandReason::FiniteEffect));
    assert_eq!(coordinator.service_deadlines(start.plus(ms(500))).wake, LoopWake::Idle);
}
