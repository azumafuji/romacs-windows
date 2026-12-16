use super::*;
use romacs_display_protocol::text_animation::{LogoColours, TextAnimationKind};

fn logo(moving: bool, epoch: u64) -> TextAnimation {
    TextAnimation { window: 1, top: 0, cols: 10, rows: 4, anchor: None, rise: None, row_byte: None, fps: 25, moving, still: false,
                    kind: TextAnimationKind::Logo { cell_aspect: 0.5, epoch, colours: LogoColours::default() } }
}

#[test]
fn motion_is_paced_capped_and_never_caught_up() {
    let mut animations = TextAnimations::default();
    let start = Instant::now();
    animations.replace(vec![(1, logo(true, 0))]);
    assert_eq!(animations.deadline(start), Some(start));
    assert!(animations.tick(start), "the first frame is a still one");
    assert_eq!(animations.running[&1].moved.abs().to_bits(), 0);
    assert!(!animations.tick(start + Duration::from_millis(10)), "not yet due");
    assert!(animations.tick(start + Duration::from_millis(40)));
    assert!((animations.running[&1].moved - 0.04).abs() < 1e-9);
    // A late frame advances at most 80ms.
    assert!(animations.tick(start + Duration::from_secs(5)));
    assert!((animations.running[&1].moved - 0.12).abs() < 1e-9);
    // Unfocused: no deadline; refocused: a still frame, then on.
    animations.focus(false);
    assert_eq!(animations.deadline(start + Duration::from_secs(6)), None);
    animations.focus(true);
    assert!(animations.tick(start + Duration::from_mins(1)));
    assert!((animations.running[&1].moved - 0.12).abs() < 1e-9);
}

#[test]
fn a_frame_keeps_motion_unless_it_starts_a_new_epoch_and_drops_what_it_omits() {
    let mut animations = TextAnimations::default();
    let start = Instant::now();
    animations.replace(vec![(1, logo(true, 0))]);
    animations.tick(start);
    animations.tick(start + Duration::from_millis(40));
    animations.replace(vec![(1, logo(false, 0))]);
    assert_eq!(animations.deadline(start), None, "paused");
    assert!((animations.running[&1].moved - 0.04).abs() < 1e-9);
    animations.replace(vec![(1, logo(true, 1))]);
    assert_eq!(animations.running[&1].moved.abs().to_bits(), 0);
    animations.replace(vec![]);
    assert!(animations.is_empty());
}

#[test]
fn an_animated_frame_promises_no_layout_identity() {
    let mut animations = TextAnimations::default();
    let mut frame = FrameGlyphBuffer::new();
    frame.layout_identity = 7;
    animations.paint(&mut frame);
    assert_eq!(frame.layout_identity, 7, "nothing painted over it");
    animations.replace(vec![(1, logo(true, 0))]);
    animations.paint(&mut frame);
    assert_eq!(frame.layout_identity, 0, "a retained root must not stand in for it");
}

fn thread(work: romacs_logo::working::Work, epoch: u64) -> TextAnimation {
    TextAnimation { window: 1, top: 0, cols: 12, rows: 1, anchor: Some(0), rise: None, row_byte: None, fps: 30, moving: true, still: false,
                    kind: TextAnimationKind::Working { work, beats: 0, epoch, colour: [0xd4, 0x8a, 0x20], bead: [0xff; 3] } }
}

#[test]
fn a_working_thread_moves_by_itself_and_keeps_its_motion_across_states() {
    use romacs_logo::working::Work;
    let mut animations = TextAnimations::default();
    let start = Instant::now();
    animations.replace(vec![(1, thread(Work::Running, 0))]);
    animations.tick(start);
    let first = animations.running[&1].animation.cells(0.0);
    for step in 1..=10 { animations.tick(start + Duration::from_millis(40 * step)); }
    let moved = animations.running[&1].moved;
    assert_ne!(animations.running[&1].animation.cells(moved), first, "the render thread alone moves it");
    // Its work changes: its motion goes on; a new epoch starts it over.
    animations.replace(vec![(1, thread(Work::Waiting, 0))]);
    assert!((animations.running[&1].moved - moved).abs() < 1e-9);
    animations.replace(vec![(1, thread(Work::Waiting, 1))]);
    assert_eq!(animations.running[&1].moved.abs().to_bits(), 0);
    // A thread is drawn as its cells, never a scene; the logo is a scene.
    assert!(!animations.running[&1].animation.kind.scened());
    assert!(logo(true, 0).kind.scened());
}

#[test]
fn a_thread_is_placed_on_its_laid_row_and_never_over_other_text() {
    use romacs_display_protocol::face::BoxVerticalEdges;
    use romacs_display_protocol::frame_glyphs::GlyphRowRole;
    use romacs_display_protocol::text_animation::located;
    use romacs_display_protocol::types::{DisplayWindowId, FaceId};
    use romacs_logo::working::Work;
    // A blank row, a double-height row (two grid rows), a wrapped line,
    // the thread; the blank row emits no glyph.
    let rows: [(&str, u32, f32); 4] = [("a tall heading", 1, 16.0), ("a long reply line", 3, 48.0),
                                       ("that wrapped once", 4, 64.0), ("⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤⠤ running", 5, 80.0)];
    let mut frame = FrameGlyphBuffer::new();
    frame.char_width = 8.0;
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    for (line, grid_row, y) in rows {
        for (c, ch) in line.chars().enumerate() {
            frame_b.add_char(ch, (romacs_display_protocol::px::count(c) * 8.0, 100.0 + y, grid_row), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
        }
    }
    // The layout's rows, the text area's top at 100 px in the frame.
    let laid = [(0, 0.0, 16.0), (1, 16.0, 32.0), (16, 48.0, 16.0), (33, 64.0, 16.0), (51, 80.0, 16.0)];
    let mut animation = thread(Work::Running, 0);
    animation.anchor = Some(51);
    let placed = animation.placed(&laid, 90, 100.0).expect("on a laid row");
    assert_eq!((placed.top, placed.rise), (4, Some((180.0, 16.0))));
    // Found by its height: grid row 5 (4 from the first with glyphs),
    // past the blank and double-height rows.
    assert_eq!(located(&frame, &placed).map(|a| a.top), Some(4));
    // Scrolled past: no laid row shows it.
    animation.anchor = Some(3);
    assert_eq!(animation.placed(&[(10, 0.0, 16.0), (20, 16.0, 16.0)], 40, 100.0), None);
    // A row that is not its braille is never painted over.
    let wrong = TextAnimation { rise: Some((148.0, 16.0)), ..placed.clone() };
    assert_eq!(located(&frame, &wrong), None);
    // A taller glyph on the thread's own line moves its text down within
    // the laid row: still found.
    let tall = TextAnimation { rise: Some((176.0, 24.0)), ..placed.clone() };
    assert_eq!(located(&frame, &tall).map(|a| a.top), Some(4));
    // Motion off: the still frame shows alone.
    let still = TextAnimation { still: true, ..placed };
    assert_eq!(located(&frame, &still), None);
}

fn overlaid(window: u64, kind: TextAnimationKind) -> TextAnimation {
    TextAnimation { window, top: 0, cols: 2, rows: 1, anchor: Some(3), rise: Some((100.0, 16.0)), row_byte: Some(3), fps: 30,
                    moving: true, still: false, kind }
}

/// Window WINDOW's text "ab R cd" on a row at Y 100, its bytes from its row's start.
fn window_text(window: u64) -> FrameGlyphBuffer {
    use romacs_display_protocol::face::BoxVerticalEdges;
    use romacs_display_protocol::frame_glyphs::GlyphRowRole;
    use romacs_display_protocol::types::{DisplayWindowId, FaceId};
    let mut frame = FrameGlyphBuffer::new();
    frame.char_width = 8.0;
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(window.try_into().unwrap()), GlyphRowRole::Text, None);
    for (c, ch) in (0u16..).zip("ab R cd".chars()) {
        frame_b.add_char(ch, (f32::from(c) * 8.0, 100.0, 3), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
        frame_b.edit_last_glyph(|glyph| if let FrameGlyph::Char { byte, .. } = glyph { *byte = Some(u32::from(c)); });
    }
    frame
}

fn chars(frame: &FrameGlyphBuffer) -> String {
    frame.glyph_list().iter().filter_map(|g| match g { FrameGlyph::Char { char, .. } => Some(*char), _ => None }).collect()
}

#[test]
fn a_settled_one_shot_stops_asking_for_frames() {
    let mut animations = TextAnimations::default();
    let start = Instant::now();
    let flash = TextAnimationKind::Flash { epoch: 1, colour: [255; 3], duration_ms: 100 };
    animations.replace(vec![(1, overlaid(1, flash))]);
    animations.tick(start);
    let mut now = start;
    for _ in 0..20 {
        now += Duration::from_millis(17);
        animations.tick(now);
    }
    assert!(animations.running[&1].moved >= 0.1);
    assert_eq!(animations.deadline(now), None, "settled: no more frames");
    assert!(!animations.tick(now + Duration::from_secs(1)));
}

#[test]
fn a_glitching_mark_sleeps_through_its_hold() {
    use romacs_display_protocol::text_animation::MarkStyle;
    let mut animations = TextAnimations::default();
    let start = Instant::now();
    let mark = TextAnimationKind::Mark { style: MarkStyle::Glitch, epoch: 1, colour: [255; 3], accent: [0; 3] };
    animations.replace(vec![(1, overlaid(1, mark))]);
    animations.tick(start);
    let next = animations.deadline(start).unwrap();
    assert!(next - start > Duration::from_millis(100), "a calm hold is one wait, not a frame each 16 ms");
}

#[test]
fn an_overlay_is_painted_over_its_anchor_and_covers_its_block() {
    use romacs_display_protocol::text_animation::MarkStyle;
    let mut animations = TextAnimations::default();
    let mark = TextAnimationKind::Mark { style: MarkStyle::Fade, epoch: 1, colour: [255; 3], accent: [0; 3] };
    animations.replace(vec![(1, overlaid(1, mark))]);
    let mut frame = window_text(1);
    animations.paint(&mut frame);
    assert!(frame.motion_overlays.is_empty(), "no GPU: its text shows");
    assert_eq!(chars(&frame), "ab R cd");
    animations.dynamic = true;
    animations.paint(&mut frame);
    assert_eq!(frame.motion_overlays.len(), 1);
    let rect = frame.motion_overlays[0].rect;
    assert_eq!((rect.x, rect.y, rect.width, rect.height), (24.0, 100.0, 16.0, 16.0));
    assert!(!chars(&frame).contains('R'), "the block's text is taken out under the mark");
    assert_eq!(animations.drawn(1), Some(Drawn::Overlay(kurbo::Rect::new(24.0, 100.0, 40.0, 116.0))));
}

#[test]
fn a_child_frame_is_painted_on_a_copy_and_the_root_skips_its_window() {
    let mut animations = TextAnimations { dynamic: true, ..Default::default() };
    animations.replace(vec![(1, overlaid(2, TextAnimationKind::Beacon { epoch: 1, colour: [255; 3] }))]);
    let mut root = window_text(1);
    animations.paint(&mut root);
    assert!(root.motion_overlays.is_empty(), "the root does not show window 2");
    assert_eq!(animations.painted_child(&root), None);
    let child = window_text(2);
    let painted = animations.painted_child(&child).expect("the child shows window 2");
    assert_eq!(painted.motion_overlays.len(), 1);
    assert!(child.motion_overlays.is_empty(), "the retained child is untouched");
}

#[test]
fn a_halted_overlay_shows_its_still_form() {
    let mut animations = TextAnimations { dynamic: true, ..Default::default() };
    let flash = TextAnimationKind::Flash { epoch: 1, colour: [255; 3], duration_ms: 240 };
    animations.replace(vec![(1, overlaid(1, flash))]);
    let start = Instant::now();
    animations.tick(start);
    animations.tick(start + Duration::from_millis(50));
    let mut frame = window_text(1);
    animations.paint(&mut frame);
    assert!(!frame.motion_overlays[0].still, "mid-flash, moving");
    animations.focus(false);
    let mut frame = window_text(1);
    animations.paint(&mut frame);
    assert!(frame.motion_overlays[0].still, "unfocused: its still form, not a frozen wash");
}

/// Its anchor laid out of a horizontally scrolled or clipped row: it is
/// hidden and asks for no frames, its motion kept, until a frame shows it.
#[test]
fn a_clipped_overlay_stops_asking_for_frames_until_it_shows_again() {
    let mut animations = TextAnimations { dynamic: true, ..Default::default() };
    animations.replace(vec![(1, overlaid(1, TextAnimationKind::Beacon { epoch: 1, colour: [255; 3] }))]);
    let start = Instant::now();
    animations.tick(start);
    animations.tick(start + Duration::from_millis(40));
    let moved = animations.running[&1].moved;
    // Its row placed, but its anchor's glyph cut off the window's side.
    let mut clipped = window_text(1);
    clipped.retain_glyphs(|g| !matches!(g, FrameGlyph::Char { byte: Some(3), .. }));
    animations.paint(&mut clipped);
    assert_eq!(animations.drawn(1), Some(Drawn::Hidden));
    let later = start + Duration::from_secs(2);
    assert_eq!(animations.deadline(later), None, "hidden: no redraws");
    assert!(!animations.tick(later));
    assert!((animations.running[&1].moved - moved).abs() < 1e-9, "its motion held");
    // Scrolled back: a still first frame, then on.
    let mut frame = window_text(1);
    animations.paint(&mut frame);
    assert_eq!(animations.deadline(later), Some(later));
    assert!(animations.tick(later));
    assert!((animations.running[&1].moved - moved).abs() < 1e-9, "never caught up");
}

/// A child frame moved wholly off its parent is skipped before painting:
/// its spinning mark is out of view and asks for no frames until a frame
/// draws the child again.
#[test]
fn a_skipped_child_frame_stops_its_overlays_until_it_is_drawn_again() {
    use romacs_display_protocol::text_animation::MarkStyle;
    let mut animations = TextAnimations { dynamic: true, ..Default::default() };
    let mark = TextAnimationKind::Mark { style: MarkStyle::Spin, epoch: 1, colour: [255; 3], accent: [0; 3] };
    animations.replace(vec![(1, overlaid(2, mark))]);
    let child = window_text(2);
    let start = Instant::now();
    animations.painted_child(&child).expect("the child shows window 2");
    animations.tick(start);
    assert!(animations.deadline(start).is_some(), "drawn: it spins");
    animations.hide_child(&window_text(1));
    assert!(animations.deadline(start).is_some(), "another window's child leaves it be");
    animations.hide_child(&child);
    assert_eq!(animations.drawn(1), Some(Drawn::Hidden));
    let later = start + Duration::from_secs(1);
    assert_eq!(animations.deadline(later), None, "offscreen: no 60 Hz frames");
    assert!(!animations.tick(later));
    animations.painted_child(&child).expect("drawn again");
    assert_eq!(animations.deadline(later), Some(later), "back in view: a still first frame, then on");
}

#[test]
fn the_braille_entrance_respects_pause_and_reduced_motion() {
    let mut animation = logo(true, 0);
    animation.cols = 80;
    animation.rows = 28;
    let sparks = animation.cells(0.35);
    animation.moving = false;
    assert_eq!(animation.cells(0.35), sparks);
    animation.still = true;
    let view = romacs_logo::View { cols: 80, rows: 28, cell_aspect: 0.5 };
    assert_eq!(animation.cells(0.35), romacs_logo::frame(view, 0.0));
    assert_ne!(animation.cells(0.35), sparks);
}

#[test]
fn the_launch_logo_has_no_fallback_clock_and_retires_at_handoff() {
    let mut animations = TextAnimations::default();
    let now = Instant::now();
    let mut launch = logo(true, 0);
    launch.kind = TextAnimationKind::LaunchLogo { colours: LogoColours::default() };
    launch.fps = 0;
    animations.replace(vec![(0, launch)]);
    assert_eq!(animations.deadline(now), None, "no GPU placement, no frame demand");
    let mut scene = PageScene::new();
    scene.shown = Some(kurbo::Rect::new(0.0, 0.0, 200.0, 180.0));
    animations.running.get_mut(&0).unwrap().scene = Some(scene);
    assert!(animations.tick(now));
    animations.occlude(true);
    assert_eq!(animations.deadline(now), None);
    animations.occlude(false);
    assert!(animations.tick(now));
    animations.replace(vec![]);
    assert_eq!(animations.deadline(now), None);
    assert_eq!(animations.take_retired().len(), 1);
}
