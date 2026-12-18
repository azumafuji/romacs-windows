use super::*;
use super::screen::{rgb, wrapped};
use romacs_layout_input::FaceHandle;

/// The screen's face in the default face's font, 14 points of Iosevka
/// (lisp/romacs/session/romacs-startup.el; `world::LaunchFont` without a launch
/// font), with Romacs's fonts registered as the GUI registers them.
fn face() -> Face {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| assert_eq!(crate::fonts::register_bundled_fonts(), Vec::<String>::new()));
    screen_face("Iosevka".into(), 14.0 * 96.0 / 72.0)
}

#[test]
fn screen_face_matches_bare_vm_default_face() {
    let size = 14.0 * 96.0 / 72.0;
    let expected = Face { family: "Iosevka".into(), pixel_size: size, ..romacs_vm::Vm::new().display_default_face().unwrap() };
    assert_eq!(screen_face("Iosevka".into(), size), expected);
}

#[test]
fn stop_wakes_sleeping_waiter_immediately() {
    let stop = Stop::default();
    let waiter = stop.clone();
    let started = Instant::now();
    let handle = std::thread::spawn(move || waiter.wait_timeout(Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(5));
    stop.signal();
    assert!(handle.join().unwrap());
    assert!(started.elapsed() < Duration::from_secs(1), "waiter did not wake promptly");
}

fn profile(events: &[(&str, f64)]) -> Profile {
    Profile { events: events.iter().map(|(k, t)| ((*k).to_owned(), *t)).collect() }
}

fn seen(events: &[(&str, f64)]) -> Vec<(String, f64)> { profile(events).events }

#[test]
fn the_bar_moves_with_the_clock_between_the_events_it_reached() {
    let last = profile(&[("world-open", 1.0), ("init", 2.0), ("init#2", 3.0), ("first-frame", 4.0)]);
    assert_eq!(fraction(&last, &[], 0.5).to_bits(), 0.125_f64.to_bits(), "before any event: the clock, up to the first");
    assert_eq!(fraction(&last, &[], 3.0).to_bits(), 0.25_f64.to_bits(), "and no further than the first event's time");
    assert_eq!(fraction(&last, &seen(&[("world-open", 0.2)]), 0.2).to_bits(), 0.25_f64.to_bits(), "an event early: its place at once");
    assert_eq!(fraction(&last, &seen(&[("world-open", 1.0), ("init", 1.5)]), 2.5).to_bits(), 0.625_f64.to_bits());
    assert_eq!(fraction(&last, &seen(&[("world-open", 1.0), ("init", 1.5)]), 9.0).to_bits(), 0.75_f64.to_bits(), "late: held at the next event");
}

#[test]
fn an_event_the_last_launch_lacked_holds_the_bar_and_it_never_fills() {
    let last = profile(&[("a", 1.0), ("b", 2.0)]);
    let before = fraction(&last, &seen(&[("a", 1.0)]), 1.5);
    assert_eq!(fraction(&last, &seen(&[("a", 1.0), ("new", 1.5)]), 1.5).to_bits(), before.to_bits());
    assert_eq!(fraction(&last, &seen(&[("a", 1.0), ("b", 2.0)]), 60.0).to_bits(), CAP.to_bits());
    let first = |elapsed| fraction(&Profile::default(), &[], elapsed);
    assert_eq!(first(FIRST_GUESS).to_bits(), 0.5_f64.to_bits(), "a first launch paces by a guess");
    assert!(first(20.0) < first(40.0) && first(40.0) < CAP, "and never fills");
}

#[test]
fn repeated_stages_count_and_a_profile_round_trips() {
    let mut taken = Report::new(Profile::default());
    taken.step("init", "Loading your init: org", None, false);
    taken.step("init", "", None, false);
    taken.step("restore", "Restoring buffers 1/4", Some((1, 4)), false);
    taken.step("restore", "Restoring buffers 2/4", Some((2, 4)), false);
    taken.phase("user-init");
    assert_eq!(taken.seen.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["init", "init#2", "restore", "restore#2", "user-init"]);
    assert_eq!(taken.steps, [Step { stage: "restore".into(), label: "Restoring buffers 2/4".into(), count: Some((2, 4)), failed: false }]);
    assert_eq!(taken.label, "Finishing startup");
    let dir = std::env::temp_dir().join(format!("romacs-loading-{}", std::process::id()));
    let path = dir.join("launch-profile.json");
    let written = profile(&[("world-open", 0.25), ("first-frame", 1.5)]);
    written.write(&path).expect("written");
    assert_eq!(Profile::read(&path), written);
    let _ = std::fs::remove_dir_all(dir);
}

fn loading_steps() -> [Step; 2] {
    [
        Step { stage: "agents".into(), label: "Agents".into(), count: Some((3, 12)), failed: false },
        Step { stage: "restore".into(), label: "Restoring buffers".into(), count: None, failed: true },
    ]
}

#[test]
fn the_screen_says_what_startup_does_over_its_bar() {
    let face = face();
    let steps = loading_steps();
    let (frame, _) = snapshot(&face, (800, 600), (20, 10), &Shown { reduced: false, scale: 1.0, label: "Loading your init: org", filled: 0.5, steps: &steps, error: None });
    let text = &frame.windows[0].snapshot.text.utf8;
    assert!(text.contains("Loading your init: org"));
    let width = BAR as usize;
    let short = (width / 3).max(4);
    let agents_lit = short / 4;
    assert_eq!(text.matches('━').count(), width / 2 + agents_lit);
    assert_eq!(text.matches('─').count(), width - width / 2 + short - agents_lit);
    assert!(text.contains("Agents") && text.contains("3/12") && text.contains("✗ Restoring buffers"));
    let cell = romacs_layout::LayoutEngine::new().unwrap().frame_metrics(&face).unwrap();
    let long = format!("{}\n{}", "e".repeat(600), "f".repeat(20));
    for (width, height) in [(1280, 900), (800, 600), (1600, 1000), (640, 1400)] {
        for (steps, error) in [(&[][..], None), (&steps[..], Some(long.as_str()))] {
            let (frame, _) = snapshot(&face, (width, height), cell, &Shown { reduced: false, scale: 1.0, label: "x", filled: 0.0, steps, error });
            let rows = frame.windows[0].snapshot.text.utf8.lines().count();
            assert!(u32::try_from(rows).expect("rows") * cell.0 <= height, "{width}x{height}: {rows} rows of {} px", cell.0);
        }
    }
}

/// The screen draws every character, the logo's braille, the bar's and
/// the words', in its face's own font: none waits for a platform
/// fallback.
#[test]
fn the_screen_draws_every_character_in_its_faces_own_font() {
    let face = face();
    let mut engine = romacs_layout::LayoutEngine::new().unwrap();
    let cell = engine.frame_metrics(&face).unwrap();
    let steps = loading_steps();
    let (screen, _) = snapshot(&face, (1280, 900), cell, &Shown { reduced: false, scale: 1.0, label: "Loading your init: org", filled: 0.5,
                                                           steps: &steps, error: None });
    let (frame, _) = engine.layout_frame(&std::rc::Rc::new(screen.clone()), 1, None).unwrap();
    let drawn: Vec<(char, bool)> = frame.char_fonts.iter().flat_map(|(id, chars)| {
        let own = frame.faces.get(id).and_then(|face| face.default_resolved_font_id);
        chars.iter().map(move |(&ch, glyph)| (ch, Some(glyph.resolved_font_id) == own))
    }).collect();
    assert!(drawn.iter().any(|&(ch, _)| ('\u{2800}'..='\u{28FF}').contains(&ch)), "the logo's braille is laid out");
    let fallen: Vec<char> = drawn.iter().filter(|(_, own)| !own).map(|&(ch, _)| ch).collect();
    assert!(fallen.is_empty(), "drawn in another font: {fallen:?}");
}

#[test]
fn a_failed_startup_says_where_and_why_and_its_bar_stops() {
    let mut report = Report::new(Profile::default());
    report.phase("world-restored");
    let first = report.now();
    std::thread::sleep(Duration::from_millis(20));
    assert!(report.now().filled > first.filled, "a first launch's bar moves with the clock");
    report.fail("lisp/romacs/session/romacs-loadup-bootstrap.el: No such file or directory", None);
    let failed = report.now();
    assert_eq!(failed.label, FAILED);
    assert_eq!(failed.steps, [Step { stage: FAILED_STAGE.into(), label: "Starting Lisp".into(), count: None, failed: true }]);
    assert_eq!(failed.error.as_deref(), Some("lisp/romacs/session/romacs-loadup-bootstrap.el: No such file or directory"));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(report.now(), failed, "nothing moves once startup failed");
    let face = face();
    let (frame, _) = snapshot(&face, (800, 600), (20, 10), &Shown { reduced: false, scale: 1.0, label: &failed.label, filled: failed.filled,
                                                               steps: &failed.steps, error: failed.error.as_deref() });
    let text = &frame.windows[0].snapshot.text.utf8;
    let (failed_at, error_at) = (text.find("✗ Starting Lisp").expect("the failed step"), text.find("lisp/romacs/session/").expect("the error"));
    assert!(text.contains(FAILED) && failed_at < error_at, "{text}");
    let red = frame.windows[0].snapshot.faces.iter().position(|f| f.foreground == rgb(FAILED_COLOUR)).expect("a red face");
    let red = FaceHandle(u32::try_from(red).expect("a face index"));
    assert!(frame.windows[0].snapshot.text.face_runs.iter().any(|run| run.face == red
        && text[run.bytes.clone()] == *"✗ Starting Lisp"), "the failed step is red");
}

#[test]
fn a_failure_after_a_noted_lisp_error_shows_that_error_first() {
    let mut report = Report::new(Profile::default());
    report.fail("void-function romacs-gui-split", Some("romacs/session/romacs-startup.el: line 1 form 1: broken on purpose"));
    assert_eq!(report.now().error.as_deref(),
               Some("romacs/session/romacs-startup.el: line 1 form 1: broken on purpose\n\nThen: void-function romacs-gui-split"));
    let mut alone = Report::new(Profile::default());
    alone.fail("x.el: line 1 form 1: gone", Some("x.el: line 1 form 1: gone"));
    assert_eq!(alone.now().error.as_deref(), Some("x.el: line 1 form 1: gone"), "a failure that is the noted error says it once");
}

#[test]
fn a_short_window_shows_a_failure_s_words_before_the_logo() {
    let face = face();
    let cell = romacs_layout::LayoutEngine::new().unwrap().frame_metrics(&face).unwrap();
    let steps = [Step { stage: "agents".into(), label: "Agents".into(), count: Some((3, 12)), failed: false },
                 Step { stage: "init".into(), label: "Loading your init".into(), count: None, failed: true },
                 Step { stage: FAILED_STAGE.into(), label: "Starting Lisp".into(), count: None, failed: true }];
    let error = format!("{}\nNo such file or directory", "x".repeat(300));
    for lines in [4, 5, 8, 10] {
        let height = lines * cell.0;
        let (frame, _) = snapshot(&face, (800, height), cell, &Shown { reduced: false, scale: 1.0, label: FAILED, filled: 0.1, steps: &steps,
                                                                 error: Some(&error) });
        let text = &frame.windows[0].snapshot.text.utf8;
        let rows = text.lines().count();
        assert!(u32::try_from(rows).expect("rows") * cell.0 <= height, "{lines} lines: {rows} rows\n{text}");
        assert!(text.trim_start().starts_with(FAILED), "no logo above the words: {text}");
        assert!(text.contains("✗ Starting Lisp") && text.contains("xxx"), "{lines} lines: {text}");
        assert_eq!(text.contains("Agents"), lines >= 6, "{lines} lines: the other steps, where they fit: {text}");
        assert_eq!(text.contains("Loading your init"), lines >= 6, "{lines} lines: an earlier failed step too: {text}");
    }
}

#[test]
fn an_error_wraps_to_the_screen_and_stops_at_its_rows() {
    assert_eq!(wrapped("abcdef\n\nxyz", 4, 8), ["abcd", "ef", "", "xyz"]);
    assert_eq!(wrapped(&"x".repeat(25), 10, 2), ["x".repeat(10), format!("{}…", "x".repeat(9))]);
    assert_eq!(wrapped("ab\ncd\nef", 4, 2), ["ab", "cd…"]);
    assert_eq!(wrapped("abc", 0, 8), ["a", "b", "c"]);
}

#[test]
fn the_launch_scene_covers_only_the_logo_and_stops_for_reduced_motion_or_failure() {
    let face = face();
    let mut shown = Shown { reduced: false, scale: 1.0, label: "Loading your init", filled: 0.25, steps: &[], error: None };
    let (screen, logo) = snapshot(&face, (800, 600), (20, 10), &shown);
    let logo = logo.expect("the logo fits");
    assert!(logo.kind.scened() && logo.moving && !logo.still);
    assert_eq!(logo.fps, 0, "software and GPU refusal keep the laid-out still");
    let text = &screen.windows[0].snapshot.text.utf8;
    assert_eq!(text.lines().nth(logo.rows as usize + 1).unwrap().trim(), shown.label);
    shown.label = "Restoring buffers";
    shown.scale = 0.8;
    let (_, resized) = snapshot(&face, (600, 400), (20, 10), &shown);
    assert!(logo.continues(&resized.unwrap()), "resize and progress keep the clock");
    for (reduced, error) in [(true, None), (false, Some("Startup error"))] {
        shown.reduced = reduced;
        shown.error = error;
        let (_, frozen) = snapshot(&face, (800, 600), (20, 10), &shown);
        let frozen = frozen.unwrap();
        assert!(frozen.still && !frozen.moving);
    }
    assert!(snapshot(&face, (800, 80), (20, 10), &shown).1.is_none());
}
