use super::*;
use romacs_display_protocol::face::{BoxVerticalEdges, Face};
use romacs_display_protocol::font::{ResolvedCharGlyph, ResolvedFontId, ResolvedGlyphId};
use romacs_display_protocol::types::DisplayWindowId;

const MS: Duration = Duration::from_millis(1);
const DURATION: Duration = Duration::from_millis(90);

const GREY: Color = Color::rgb(0.4, 0.4, 0.4);
const BLUE: Color = Color::rgb(0.1, 0.2, 0.9);
const RED: Color = Color::rgb(0.9, 0.1, 0.1);
const DARK: Color = Color::rgb(0.0, 0.0, 0.0);
const LIGHT: Color = Color::rgb(0.2, 0.2, 0.2);

/// Faces: 1 grey, 2 blue, 3 grey and bold, 4 grey on another background,
/// 5 red; all but 4 on DARK.
fn faces(frame: &mut FrameGlyphBuffer) {
    for (id, fg, bg, weight) in [(1, GREY, DARK, 400), (2, BLUE, DARK, 400), (3, GREY, DARK, 700), (4, GREY, LIGHT, 400), (5, RED, DARK, 400)] {
        let mut face = Face::new(FaceId::new(id));
        face.foreground = fg;
        face.background = bg;
        face.font_weight = weight;
        frame.faces.insert(face.id, face);
    }
}

/// A frame of window WINDOW's ROWS, each text in a face per character.
fn frame(window: i64, rows: &[(&str, u32)]) -> Arc<FrameGlyphBuffer> {
    let mut frame = FrameGlyphBuffer::new();
    frame.char_width = 8.0;
    frame.layout_identity = 7;
    faces(&mut frame);
    let mut build = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    build.set_draw_context(DisplayWindowId::new(window), GlyphRowRole::Text, None);
    for (row, (text, face)) in (0u16..).zip(rows) {
        for (col, ch) in (0u16..).zip(text.chars()) {
            let at = (f32::from(col) * 8.0, f32::from(row) * 16.0, u32::from(row));
            build.add_char(ch, at, (8.0, 16.0, 12.0), FaceId::new(*face), BoxVerticalEdges::Both);
        }
    }
    Arc::new(frame)
}

fn observed(frames: &[(Arc<FrameGlyphBuffer>, Instant)]) -> FaceTransitions {
    let mut transitions = FaceTransitions::default();
    for (frame, at) in frames {
        transitions.observe(frame, *at, DURATION);
    }
    transitions
}

/// The foreground each character of FRAME is drawn in.
fn inks(frame: &FrameGlyphBuffer) -> Vec<Color> {
    frame.glyph_list().iter().filter_map(|glyph| match glyph {
        FrameGlyph::Char { face_id, .. } => Some(frame.faces[face_id].foreground),
        _ => None,
    }).collect()
}

fn close(a: Color, b: Color) -> bool {
    [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a].iter().all(|d| d.abs() < 1e-3)
}

#[test]
fn a_recoloured_word_eases_into_its_new_colour_and_settles() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("let x", 1)]), t0), (frame(1, &[("let x", 2)]), t0)]);
    assert!(transitions.is_active());

    let mut drawn = frame(1, &[("let x", 2)]);
    assert!(transitions.paint(&mut drawn, t0 + 45 * MS));
    let mid = inks(&drawn);
    assert!(mid.iter().all(|ink| *ink == mid[0]), "one word shares one eased face");
    assert!(!close(mid[0], GREY) && !close(mid[0], BLUE), "{:?}", mid[0]);
    assert!(mid[0].b > GREY.b && mid[0].b < BLUE.b, "on its way to blue: {:?}", mid[0]);
    assert_eq!(drawn.faces.len(), 6, "one extra face for the five cells");
    assert_eq!(drawn.layout_identity, 0, "a retained picture must not stand in for it");

    let settled = frame(1, &[("let x", 2)]);
    let mut drawn = Arc::clone(&settled);
    assert!(!transitions.paint(&mut drawn, t0 + 90 * MS));
    assert!(Arc::ptr_eq(&drawn, &settled), "a settled frame is drawn without a copy");
    assert!(!transitions.is_active());
}

#[test]
fn the_ease_is_cubic_out_in_linear_colour() {
    let t = Transition { ch: 'a', from: DARK, to: Color::rgb(1.0, 1.0, 1.0), start: Instant::now(), duration: DURATION };
    let at = |ms: u32| t.color(t.start + ms * MS).r;
    assert!((at(0) - 0.0).abs() < 1e-6);
    assert!((at(45) - 0.875).abs() < 1e-3, "{}", at(45));
    assert!((at(90) - 1.0).abs() < 1e-6);
    assert!((at(500) - 1.0).abs() < 1e-6, "clamped");
}

#[test]
fn bold_in_the_same_colour_settles_in_from_its_background() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("*bold*", 1)]), t0), (frame(1, &[("*bold*", 3)]), t0)]);
    let mut drawn = frame(1, &[("*bold*", 3)]);
    assert!(transitions.paint(&mut drawn, t0));
    let start = inks(&drawn)[0];
    assert!(close(start, lerp(GREY, DARK, RESTYLE_SOFTEN)), "{start:?}");
    let glyph_face = drawn.glyph_list().iter().find_map(|g| match g { FrameGlyph::Char { face_id, .. } => Some(*face_id), _ => None }).unwrap();
    assert_eq!(drawn.faces[&glyph_face].font_weight, 700, "drawn bold, only its ink eased");
}

#[test]
fn a_background_change_or_another_character_is_instant() {
    let t0 = Instant::now();
    let hl_line = observed(&[(frame(1, &[("text", 1)]), t0), (frame(1, &[("text", 4)]), t0)]);
    assert!(!hl_line.is_active(), "hl-line, region and isearch stay instant");
    let typed = observed(&[(frame(1, &[("abcd", 1)]), t0), (frame(1, &[("abce", 2)]), t0)]);
    assert_eq!(typed.active.len(), 3, "only the characters that stayed ease");
}

#[test]
fn a_window_whose_text_moved_is_not_recoloured() {
    let t0 = Instant::now();
    // Scrolled one row: "abcd" lands where another "abcd" was, in another face.
    let scrolled = observed(&[(frame(1, &[("abcd", 1), ("abcd", 2)]), t0), (frame(1, &[("abcd", 2), ("wxyz", 1)]), t0)]);
    assert!(!scrolled.is_active());
}

#[test]
fn a_bulk_change_is_instant() {
    let t0 = Instant::now();
    let text = "x".repeat(MAX_BULK_CELLS + 1);
    let theme = observed(&[(frame(1, &[(&text, 1)]), t0), (frame(1, &[(&text, 2)]), t0)]);
    assert!(!theme.is_active());
    let text = "x".repeat(MAX_BULK_CELLS);
    let word = observed(&[(frame(1, &[(&text, 1)]), t0), (frame(1, &[(&text, 2)]), t0)]);
    assert!(word.is_active());
}

#[test]
fn a_retarget_starts_from_the_colour_on_screen() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    let shown = transitions.active[&(1, 0f32.to_bits(), 0f32.to_bits())].color(t0 + 30 * MS);
    transitions.observe(&frame(1, &[("ab", 5)]), t0 + 30 * MS, DURATION);
    let t = transitions.active[&(1, 0f32.to_bits(), 0f32.to_bits())];
    assert!(close(t.from, shown) && t.to == RED && t.start == t0 + 30 * MS);
}

#[test]
fn an_unchanged_frame_keeps_running_transitions_and_a_deleted_cell_drops_its_own() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("abcd", 1)]), t0), (frame(1, &[("abcd", 2)]), t0)]);
    transitions.observe(&frame(1, &[("abcd", 2)]), t0 + 10 * MS, DURATION);
    assert_eq!(transitions.active.len(), 4);
    transitions.observe(&frame(1, &[("abc", 2)]), t0 + 20 * MS, DURATION);
    assert_eq!(transitions.active.len(), 3);
}

#[test]
fn redraws_are_paced_and_one_lands_the_settled_colour() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    assert_eq!(transitions.deadline(), Some(t0 + FRAME), "the commit itself draws the first frame");
    assert!(!transitions.tick(t0 + 5 * MS), "not yet due");
    assert!(transitions.tick(t0 + FRAME));
    assert_eq!(transitions.deadline(), Some(t0 + FRAME * 2));
    assert!(transitions.tick(t0 + 95 * MS), "the settled colour is drawn once");
    assert_eq!(transitions.deadline(), None, "no idle wakeups");
    assert!(!transitions.tick(t0 + 200 * MS));
}

#[test]
fn off_reduced_or_unfocused_nothing_eases() {
    let t0 = Instant::now();
    let mut transitions = FaceTransitions::default();
    transitions.observe(&frame(1, &[("ab", 1)]), t0, Duration::ZERO);
    transitions.observe(&frame(1, &[("ab", 2)]), t0, Duration::ZERO);
    assert!(!transitions.is_active() && transitions.cells.is_empty(), "0 ms is off");
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    transitions.settle();
    assert!(!transitions.is_active() && transitions.cells.is_empty(), "turned off, it settles at once");
    assert!(transitions.tick(t0 + FRAME), "and the settled colour is drawn");
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    transitions.focus(false);
    assert!(!transitions.is_active());
    assert!(transitions.tick(t0 + FRAME), "the settled colour is still drawn");
    transitions.observe(&frame(1, &[("ab", 5)]), t0 + FRAME, DURATION);
    assert!(!transitions.is_active());
    transitions.focus(true);
    transitions.observe(&frame(1, &[("ab", 5)]), t0 + FRAME, DURATION);
    transitions.observe(&frame(1, &[("ab", 1)]), t0 + FRAME, DURATION);
    assert!(transitions.is_active(), "focused again, it eases again");
}

#[test]
fn an_eased_face_keeps_its_id_and_its_characters_fonts() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("a", 1)]), t0), (frame(1, &[("a", 2)]), t0)]);
    let font = ResolvedCharGlyph { resolved_font_id: ResolvedFontId(3), glyph_id: ResolvedGlyphId::new(9), advance_px: 8.0 };
    let with_font = || {
        let mut frame = frame(1, &[("a", 2)]);
        Arc::make_mut(&mut frame).char_fonts.entry(FaceId::new(2)).or_default().insert('a', font);
        frame
    };
    let (mut first, mut second) = (with_font(), with_font());
    transitions.paint(&mut first, t0 + 40 * MS);
    transitions.paint(&mut second, t0 + 40 * MS);
    let eased = |frame: &FrameGlyphBuffer| match frame.glyphs().next() { Some(FrameGlyph::Char { face_id, .. }) => face_id, _ => unreachable!() };
    let id = eased(&first);
    assert!(id.get() >= SYNTHETIC_FACES);
    assert_eq!(id, eased(&second), "the same ink is the same face in every frame");
    assert_eq!(first.faces[&id], second.faces[&id]);
    assert_eq!(first.char_fonts[&id][&'a'], font, "drawn in the font layout chose");
}

#[test]
fn a_draw_that_lands_the_settled_colour_owes_no_more_redraws() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    assert!(transitions.tick(t0 + 83 * MS));
    let mut drawn = frame(1, &[("ab", 2)]);
    assert!(!transitions.paint(&mut drawn, t0 + 95 * MS), "a platform redraw after the end draws it settled");
    assert!(!transitions.tick(t0 + 100 * MS), "so no tick asks for it again");
    assert_eq!(transitions.deadline(), None);
}

#[test]
fn a_transition_keeps_the_duration_it_started_with() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    transitions.observe(&frame(1, &[("ab", 2)]), t0 + 10 * MS, 400 * MS);
    let t = transitions.active[&(1, 0f32.to_bits(), 0f32.to_bits())];
    assert_eq!(t.duration, DURATION, "a live change applies to the next transition");
    assert!(close(t.color(t0 + 90 * MS), BLUE));
}

#[test]
fn a_bulk_refontification_keeps_at_most_the_cap_of_candidates() {
    let t0 = Instant::now();
    let text = "x".repeat(200);
    let rows: Vec<(&str, u32)> = (0..200).map(|_| (text.as_str(), 1)).collect();
    let mut transitions = observed(&[(frame(1, &rows), t0)]);
    let recoloured: Vec<(&str, u32)> = (0..200).map(|_| (text.as_str(), 2)).collect();
    snapshot(&frame(1, &recoloured), &mut transitions.scratch);
    let changes = transitions.compare(t0, DURATION);
    assert!(changes.bulk);
    assert_eq!(changes.started.len(), MAX_BULK_CELLS + 1, "40000 cells changed; the candidates stop past the cap");
    transitions.observe(&frame(1, &recoloured), t0, DURATION);
    assert!(!transitions.is_active());
}

#[test]
fn a_settled_scene_drawn_after_observe_owes_no_more_redraws() {
    let t0 = Instant::now();
    let mut transitions = observed(&[(frame(1, &[("ab", 1)]), t0), (frame(1, &[("ab", 2)]), t0)]);
    assert!(transitions.tick(t0 + 83 * MS));
    // An unchanged scene arrives after the end: observing it settles the
    // transition, and drawing it shows the settled colours.
    transitions.observe(&frame(1, &[("ab", 2)]), t0 + 95 * MS, DURATION);
    assert!(!transitions.is_active());
    let scene = frame(1, &[("ab", 2)]);
    let mut drawn = Arc::clone(&scene);
    assert!(!transitions.paint(&mut drawn, t0 + 95 * MS));
    assert!(Arc::ptr_eq(&drawn, &scene), "drawn without a copy");
    assert!(!transitions.tick(t0 + 100 * MS));
    assert_eq!(transitions.deadline(), None);
}

/// One frame of window 1's ROWS beside window 2's OTHER.
fn panes(rows: &[(&str, u32)], other: &[(&str, u32)]) -> Arc<FrameGlyphBuffer> {
    let mut both = frame(1, rows);
    let second = frame(2, other);
    Arc::make_mut(&mut both).rows.extend(second.glyph_list().iter().cloned());
    both
}

#[test]
fn a_scrolling_pane_does_not_stop_a_stable_one_easing() {
    let t0 = Instant::now();
    // Window 1 scrolled: a long run of the same character lands recoloured
    // where it was (170 of 270 cells kept, under three quarters), past the
    // cap on its own.  Window 2 recoloured one word.
    let run = "x".repeat(170);
    let before = panes(&[(&run, 1), (&"a".repeat(100), 1)], &[("let", 1)]);
    let after = panes(&[(&run, 2), (&"b".repeat(100), 1)], &[("let", 2)]);
    let transitions = observed(&[(before, t0), (after, t0)]);
    assert_eq!(transitions.active.len(), 3);
    assert!(transitions.active.keys().all(|(window, ..)| *window == 2));
}

#[test]
fn back_to_back_batches_never_ease_more_than_the_cap() {
    let t0 = Instant::now();
    let (x, y) = ("x".repeat(MAX_BULK_CELLS), "y".repeat(MAX_BULK_CELLS));
    let mut transitions = observed(&[(frame(1, &[(&x, 1), (&y, 1)]), t0), (frame(1, &[(&x, 2), (&y, 1)]), t0)]);
    assert_eq!(transitions.active.len(), MAX_BULK_CELLS);
    transitions.observe(&frame(1, &[(&x, 2), (&y, 2)]), t0 + 10 * MS, DURATION);
    assert!(transitions.active.len() <= MAX_BULK_CELLS, "{}", transitions.active.len());
}

#[test]
fn finished_transitions_do_not_count_towards_the_cap() {
    let t0 = Instant::now();
    let (x, word) = ("x".repeat(MAX_BULK_CELLS), "recolours");
    let mut transitions = observed(&[(frame(1, &[(&x, 1), (word, 1)]), t0), (frame(1, &[(&x, 2), (word, 1)]), t0)]);
    assert_eq!(transitions.active.len(), MAX_BULK_CELLS);
    // Past their end, before a tick pruned them, a word is recoloured.
    transitions.observe(&frame(1, &[(&x, 2), (word, 2)]), t0 + 95 * MS, DURATION);
    assert_eq!(transitions.active.len(), word.len(), "the word eases");
}

#[test]
fn duplicate_coord_hex_glyphs_preserve_bulk_cap_multiplicity() {
    use romacs_display_protocol::display_rows::{DisplayRow, Look, RowGlyph, RowInk, RowKind};
    use romacs_display_protocol::face::BoxVerticalEdges;
    let (grey, blue) = (Color::rgb(0.4, 0.4, 0.4), Color::rgb(0.1, 0.2, 0.9));
    // Two pairs of stacked 'F' glyphs sharing identical (x, y) coords (like U+FFFF hex escape).
    let hex_glyphs: Vec<RowGlyph> = [(0.0, 12.0), (0.0, 6.0), (8.0, 12.0), (8.0, 6.0)].into_iter().map(|(x, ascent)| RowGlyph {
        x, y: 0.0, dy: 0.0, width: 8.0, height: 16.0, ascent, ch: 'F' as u32, byte: 0, slot: 0,
        kind: RowKind::Char, look: Look::new(BoxVerticalEdges::Both, RowInk::Face),
    }).collect();
    let mut shared: Vec<Arc<DisplayRow>> = (0..10).map(|_| placed_row_tests::make_row(&"a".repeat(157))).collect();
    shared[0] = Arc::new(DisplayRow::new(hex_glyphs, vec![]).lasting());
    let f1 = placed_row_tests::make_frame(1, &shared.iter().map(|r| (Arc::clone(r), 1)).collect::<Vec<_>>(), grey, blue);
    let mut r2: Vec<_> = shared.iter().map(|r| (Arc::clone(r), 1)).collect();
    r2[0].1 = 2; // Recolour the 4 stacked hex glyphs (2 distinct keys, 4 cells).
    let f2 = placed_row_tests::make_frame(1, &r2, grey, blue);
    let mut r3 = r2.clone();
    r3[1].1 = 2; // Recolour 157 ordinary chars: 4 retained + 157 started = 161 > 160 -> bulk cancel!
    let f3 = placed_row_tests::make_frame(1, &r3, grey, blue);
    let (t0, dur) = (Instant::now(), Duration::from_millis(100)); // CLOCK: unit test synthetic base instant
    let (mut fast, mut slow) = (FaceTransitions::default(), FaceTransitions::default());
    for (i, frame) in [&f1, &f2, &f3].into_iter().enumerate() {
        let at = t0 + Duration::from_millis(10 * i as u64);
        fast.observe(frame, at, dur);
        slow.observe(&placed_row_tests::to_loose(frame), at, dur);
        assert_eq!(fast.active.len(), slow.active.len(), "frame {i}");
    }
    assert!(fast.active.is_empty(), "4 + 157 = 161 > MAX_BULK_CELLS must cancel bulk");
}
