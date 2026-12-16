//! Window starts, clipped rows, text bands and continuation glyphs.
use super::*;

/// The row the window's bottom cuts answers as it does in a taller
/// window, and every later position not at all: a tall row, a wrapped
/// line, a run of invisible text and overlay strings there.
#[test]
fn a_row_the_bottom_cuts_answers_as_in_a_taller_window() {
    let cases = [
        ("wrapped", r#"(dotimes (i 12) (insert (format "line %d\n" i)) (insert (make-string 150 ?w) "\n"))"#),
        ("truncated", r#"(progn (setq truncate-lines t) (dotimes (i 40) (insert (format "line %d " i) (make-string 80 ?t) "\n")))"#),
        ("tall", r#"(dotimes (i 40) (insert (format "line %d " i) (if (= (% i 3) 1) (propertize "BIG" 'face 'hosted-big) "") (make-string 70 ?x) "\n"))"#),
        ("invisible", r#"(progn (setq buffer-invisibility-spec '((hid . t)))
               (dotimes (i 40) (insert (format "line %d " i) (propertize (make-string 90 ?h) 'invisible (if (= (% i 2) 0) 'hid 'shown)) "\nnext\n")))"#),
        ("hidden-lines", r#"(progn (setq buffer-invisibility-spec '(hid))
               (dotimes (i 12) (insert (format "line %d\n" i)))
               (insert (propertize (let ((s "")) (dotimes (n 400) (setq s (concat s (format "%d\n" n)))) s) 'invisible 'hid))
               (dotimes (i 30) (insert (format "after %d\n" i))))"#),
        ("strings", r#"(dotimes (i 40) (insert (format "line %d text\n" i))
               (let ((o (make-overlay (- (point) 5) (- (point) 3))))
                 (overlay-put o (if (= (% i 2) 0) 'before-string 'after-string) "mark ")))"#),
        ("image", r#"(dotimes (i 40) (insert (format "line %d " i)
               (propertize "pic" 'display '(image :type svg :data "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='70'><rect width='40' height='70'/></svg>"))
               (make-string 70 ?x) "\n"))"#),
        ("replaced", r#"(dotimes (i 40) (insert (format "line %d " i) (propertize "gone" 'display (if (= (% i 3) 0) "a\nb" "shown")) "end\n"))"#),
    ];
    let mut wrong = vec![];
    for (name, insert) in cases {
        let mut answers: Vec<Vec<String>> = vec![];
        let mut body = 0;
        for extra in [0, 400] {
            let (line, column) = { let h = hosted(); (h.height / 20, h.width / 60) };
            let mut h = hosted_with(Some((column * 60, line * 13 + 9 + extra)));
            if name == "image" {
                h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
                assert!(h.vm.open_display());
            }
            h.eval(&format!("(progn (setq auto-hscroll-mode nil truncate-partial-width-windows nil truncate-lines nil buffer-invisibility-spec t) (mapc #'delete-overlay (overlays-in 1 (point-max))) (erase-buffer) {insert} (goto-char 1) (set-window-start nil 1))"));
            h.paint();
            if name == "image" { assert_eq!(h.eval("(cdr (image-size (get-text-property (1- (search-forward \"pic\")) 'display) t))"), "70"); h.eval("(goto-char 1)"); }
            if extra == 0 { body = h.eval("(window-body-height nil t)").parse().unwrap(); }
            answers.push((1..2600).map(|pos| h.eval(&format!("(and (<= {pos} (point-max)) (pos-visible-in-window-p {pos} nil t))"))).collect());
        }
        let place = |answer: &str| -> Option<(i64, i64)> {
            let mut fields = answer.trim_matches(['(', ')']).split(' ').map(|n| n.parse::<i64>().ok());
            Some((fields.next()??, fields.next()??))
        };
        let (tall, mut cut) = (&answers[1], 0);
        for (pos, (short, tall)) in answers[0].iter().zip(tall).enumerate().map(|(i, p)| (i + 1, p)) {
            match (place(short), place(tall)) {
                (Some(s), t) => {
                    if Some(s) != t { wrong.push(format!("{name}: {pos}: {short}, taller {tall}")); }
                    cut += usize::from(short.split(' ').count() > 2);
                }
                (None, Some((_, y))) if y < body => wrong.push(format!("{name}: {pos}: not shown at {y} of {body}: {tall}")),
                (None, _) => {}
            }
        }
        if cut == 0 { wrong.push(format!("{name}: no position is in the cut row")); }
    }
    assert!(wrong.is_empty(), "{}", wrong.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}

/// A line longer than a measurement's batch is measured in parts, but
/// never cut inside a sequence the layout composes into one glyph: a
/// flag across the cut measures as the one glyph it paints.
#[test]
fn a_long_line_is_never_measured_apart_inside_a_composed_glyph() {
    let mut h = hosted();
    let width = |h: &mut Hosted, text: &str| h.eval(&format!(
        "(progn (setq truncate-lines t) (erase-buffer) (insert {text}) (car (window-text-pixel-size nil 1 nil 100000000)))"))
        .parse::<i64>().unwrap();
    // A flag; and a man, ZWJ and an indicator that compose, then a flag
    // of the next two, which the layout pairs past the first's run.
    for (n, composed) in [(16384, "\"\u{1F1EC}\u{1F1F7}\""), (16381, "\"\u{1F468}\u{200D}\u{1F1E6}\u{1F1EC}\u{1F1E7}\"")] {
        let long = format!("(make-string {n} ?a)");
        let (alone, cluster) = (width(&mut h, &long), width(&mut h, composed));
        // The batches of the line after "x\n" put their cut inside it.
        for lead in ["\"x\\n\"", "\"\""] {
            assert_eq!(width(&mut h, &format!("{lead} {long} {composed} \"\\n\"")), alone + cluster, "{n} after {lead}");
        }
    }
}

/// With the pane gap's bottom divider and internal border
/// (VM2-PANE-CHROME), moving point down a line at a time keeps the
/// cursor on a whole row above the mode line: the visibility check lays
/// the window out at the height the painted snapshot has, its bottom
/// divider excluded, and so scrolls when the painted window does.
#[test]
fn point_below_a_window_with_a_bottom_divider_scrolls_it() {
    let mut h = hosted();
    h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
    assert!(h.vm.open_display());
    // A body 3 pixels short of 20 whole rows: with its 6-pixel divider
    // counted, it would seem to hold 20.
    let [line, column] = ["(frame-char-height)", "(frame-char-width)"].map(|form| h.eval(form).parse::<u32>().unwrap());
    h.height = 22 * line + 15;
    h.vm.set_frame_geometry(h.width, h.height, line, column).unwrap();
    h.eval(r#"(progn (modify-frame-parameters nil '((bottom-divider-width . 6) (internal-border-width . 6)))
          (erase-buffer) (let ((i 0)) (while (< i 100) (insert (format "line %d\n" i)) (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    assert_eq!(h.eval("(list (window-bottom-divider-width) (- (window-body-height nil t) (* 20 (frame-char-height))))"), "(6 -3)");
    h.paint();
    let mut scrolled = false;
    for step in 0..30 {
        h.eval("(forward-line 1)");
        let paint = h.paint();
        let band = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map(|g| g.2).unwrap();
        let (_, y, _, height) = paint.cursor.unwrap_or_else(|| panic!("step {step}: no cursor on a whole row"));
        assert!(y + height <= band, "step {step}: cursor at {y}+{height} past the mode line at {band}");
        scrolled |= h.eval("(window-start)") != "1";
    }
    assert!(scrolled, "the window scrolled");
}

/// A default face shrunk live, with no frame resize, makes rows shorter
/// than the frame's line: the window still fills with text, and point
/// moved below its last whole row still scrolls it, the text it has
/// not shown being no end of the buffer.
#[test]
fn a_shrunk_default_face_fills_and_scrolls_the_window() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer)
          (let ((i 0)) (while (< i 300) (insert (format "line %d\n" i)) (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    h.eval("(internal-set-lisp-face-attribute 'default :height 60 (selected-frame))");
    let paint = h.paint();
    let band = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map(|g| g.2).unwrap();
    let text = || paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text);
    let row = text().map(|g| g.4).fold(f32::MAX, f32::min);
    let bottom = text().map(|g| g.2 + g.4).fold(0.0, f32::max);
    assert!(row < h.eval("(frame-char-height)").parse::<f32>().unwrap(), "rows of {row}px are shorter than the frame's line");
    assert!(bottom + row > band, "text fills the window: its last row ends at {bottom}, the band starts at {band}");
    // Down a line at a time: the start moves once point passes the last whole row.
    let mut scrolled = false;
    for step in 0..(px::cells((band / row).trunc()) + 5) {
        h.eval("(forward-line 1)");
        let paint = h.paint();
        let (_, y, _, height) = paint.cursor.unwrap_or_else(|| panic!("step {step}: no cursor on a whole row"));
        assert!(y + height <= band, "step {step}: cursor at {y}+{height} past {band}");
        scrolled |= h.eval("(window-start)") != "1";
    }
    assert!(scrolled, "the window scrolled");
}

/// A mode line enabled while point is on the window's bottom whole row
/// takes that row: redisplay scrolls so point shows above the band, as
/// pinned GNU does (start 1 -> 8 at its geometry). Removing the band, or
/// adding a header line, which Romacs does not paint, keeps the cursor
/// on a whole row.
#[test]
fn a_mode_line_enabled_over_points_row_scrolls_the_window() {
    let mut h = hosted();
    h.eval(r#"(progn (setq mode-line-format nil) (erase-buffer)
          (let ((i 0)) (while (< i 100) (insert (format "line %d\n" i)) (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    // Point to the last whole row.
    h.eval("(while (let ((v (pos-visible-in-window-p (line-beginning-position 2) nil t))) (and v (= (length v) 2))) (forward-line 1))");
    let paint = h.paint();
    assert_eq!(h.eval("(window-start)"), "1", "point on the bottom whole row keeps the start");
    let (_, y, _, height) = paint.cursor.expect("cursor on the bottom row");
    assert!(y + height <= px::of(paint.window_height) && y + 2.0 * height > px::of(paint.window_height), "point is on the bottom row: {y}+{height}");
    let cursor_in_text = |h: &mut Hosted, what: &str| {
        let paint = h.paint();
        let bottom = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map_or(px::of(paint.window_height), |g| g.2);
        let (_, y, _, height) = paint.cursor.unwrap_or_else(|| panic!("{what}: the cursor is clipped"));
        assert!(y + height <= bottom, "{what}: cursor at {y}+{height} past {bottom}");
    };
    h.eval("(setq mode-line-format '(\"%b\"))");
    cursor_in_text(&mut h, "mode line enabled");
    assert_eq!(h.eval("(window-start)"), "8", "the band took point's row: the window scrolls as GNU does");
    h.eval("(setq mode-line-format nil)");
    cursor_in_text(&mut h, "mode line removed");
    h.eval("(setq header-line-format \"header\")");
    cursor_in_text(&mut h, "header line set");
    h.eval("(setq mode-line-format '(\"%b\"))");
    cursor_in_text(&mut h, "mode line again, with a header line");
}

/// A window that starts on a continuation row: the host's glyphs and
/// the VM's answers agree there, TABs stopping as from the line start.
#[test]
fn a_window_starting_on_a_continuation_row_agrees() {
    let mut h = hosted();
    // 29 columns before the `\'; the second row starts at 30.
    h.eval("(progn (setq truncate-partial-width-windows nil) (erase-buffer) (insert (make-string 34 ?a) \"\\tz\\nnext\") (goto-char 36) (set-window-start nil 30))");
    let paint = h.paint();
    let z = paint.glyphs.iter().find(|g| g.0 == 'z').unwrap();
    let first = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.0 != '\\').map(|g| g.2).fold(f32::MAX, f32::min);
    assert_eq!((h.eval("(window-start)").as_str(), first), ("30", 0.0), "starts on the continuation row");
    assert_eq!(h.eval("(pos-visible-in-window-p 36 nil t)"), visible_at(z.1, z.2));
    assert_eq!(h.eval("(car (nth 2 (posn-at-point 36)))"), px::truncate(z.1).to_string());
    // From the line start z stands past a TAB stop counted over both rows.
    assert_eq!(px::truncate(z.1), 110);
}

/// A row a plain newline starts measures alone, whatever the line
/// before holds: gnosis's review centres each line with an overlay
/// string, then measures the next line.  The line holding the string
/// measures as the host paints it: the space, aligned past the window's
/// edge, stretches to a pixel short of the continuation glyph, and its
/// text continues on the next row, where pinned GNU's measure starts
/// (`move_it_by_lines` 0 to the screen line showing FROM; `harness/wtps_live.py`
/// `own-row-before-string`).
#[test]
fn a_row_after_a_plain_newline_measures_without_the_line_before() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (insert "first line\nwhich fuse") (goto-char 1) (set-window-start nil 1))"#);
    let plain = h.eval("(window-text-pixel-size nil 12 22 1000)");
    h.eval(r#"(overlay-put (make-overlay 1 11) 'before-string (propertize " " 'display '(space :align-to 30)))"#);
    assert_eq!(h.eval("(window-text-pixel-size nil 12 22 1000)"), plain);
    h.eval("(setq truncate-partial-width-windows nil)");
    let paint = h.paint();
    let column = h.eval("(frame-char-width)").parse::<f32>().unwrap();
    let first: Vec<_> = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.2 == 0.0).collect();
    assert_eq!((first[0].0, first[0].1, first[0].1 + first[0].3), ('\t', 0.0, px::of(paint.window_width) - first.last().unwrap().3 - 1.0),
               "the space stretches to a pixel short of the continuation glyph, column {column}");
}

/// `window-end` with UPDATE lays the window out from its start as
/// `Fwindow_end` (window.c:1782) does: the end the host's paint then
/// records, asked before that paint catches up with the edit.
#[test]
fn window_end_update_answers_the_end_the_host_paints() {
    let mut h = hosted();
    for insert in [
        r#"(dotimes (i 40) (insert (format "line %d\n" i)))"#,
        r#"(insert "short\nno newline")"#,
        r#"(insert "short\n")"#,
        r#"(insert "")"#,
        r#"(dotimes (i 18) (insert "x\n")) (insert (propertize "BIG\n" 'face 'hosted-big) "after\nmore\n")"#,
        r#"(dotimes (i 40) (insert (format "line %d\n" i))) (narrow-to-region 20 60)"#,
    ] {
        h.eval(&format!("(progn (widen) (erase-buffer) {insert} (goto-char (point-min)) (set-window-start nil (point-min)))"));
        let update = h.eval("(window-end nil t)");
        h.paint();
        assert_eq!(update, h.eval("(window-end)"), "{insert}");
    }
    h.eval("(widen)");
}

/// A header line's `(space ...)` displays land where pinned GNU X11's
/// do (`tests/header_line_stretch.el` and .gnu): its text from the
/// window's left edge, over the fringe; an `:align-to` target, columns,
/// pixels or a window element, counted from the text area's left edge,
/// a left margin included; a `:width` in pixels; a target the text
/// passed, no room. tabulated-list.el's columns land over its rows'.
#[test]
fn header_line_stretches_land_where_gnus_do() {
    // GNU's frame: 1216 by 876 pixels.
    let mut h = hosted_with(Some((1216, 876)));
    let probes: Vec<&str> = include_str!("../../../tests/header_line_stretch.el").lines()
        .filter(|l| !l.is_empty() && !l.starts_with(';')).collect();
    let gnu: Vec<&str> = include_str!("../../../tests/header_line_stretch.gnu").lines().filter(|l| !l.starts_with(';')).collect();
    assert_eq!(probes.len(), gnu.len());
    // GNU's metrics: 10-pixel columns and 8-pixel fringes (the rows'
    // height is not compared).
    assert_eq!(gnu[2], "(10 25 (8 8 nil nil))");
    // A window system's frame, whose windows have fringes.
    h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
    assert!(h.vm.open_display());
    h.eval("(modify-frame-parameters nil '((left-fringe . 8) (right-fringe . 8)))");
    assert_eq!(h.eval("(list (frame-char-width) (window-fringes))"), "(10 (8 8 nil nil))");
    // posn-at-x-y is GNU's only: the band is read from the paint.
    // One window across the frame, as GNU's.
    h.eval("(delete-other-windows-internal)");
    assert_eq!(h.eval("(window-pixel-width)"), "1216");
    // No GNU faces.el: the header line's face is the default's, no box.
    h.eval("(progn (defun probe-header (_) nil) (unless (fboundp (quote posn-x-y)) (defun posn-x-y (position) (nth 2 position))))");
    // Each GNU entry `("C" X)': its character and x, but a stretch's
    // (` '), which paints no glyph here.
    let glyphs_of = |answer: &str| -> Vec<(char, i64)> {
        answer.split("(\"").skip(1).filter_map(|entry| {
            let (ch, rest) = entry.split_once("\" ")?;
            let x = rest.split(')').next()?.parse().ok()?;
            Some((ch.chars().next()?, x)).filter(|(c, _)| *c != ' ')
        }).collect()
    };
    for (index, probe) in probes.iter().enumerate() {
        // The real tabulated-list.el needs GNU's Lisp; its explicit twin follows it.
        if index < 3 || probe.contains("(tabulated-list-mode)") { continue; }
        let answer = h.eval(probe);
        let painted: Vec<(char, i64)> = h.paint().glyphs.iter().filter(|g| g.5 == GlyphRowRole::HeaderLine)
            .map(|g| (g.0, px::truncate(g.1))).collect();
        assert_eq!(painted, glyphs_of(gnu[index]), "{probe}");
        // A tabulated list's rows: their columns, which posn-at-point
        // gives from the text area as GNU's does.
        if gnu[index].starts_with("(((") {
            let rows = &gnu[index][gnu[index].rfind('(').unwrap()..gnu[index].len() - 1];
            assert_eq!(answer, format!("(nil {rows})"), "{probe}");
        }
    }
}

/// A header line paints above the text, and pos-visible-in-window-p
/// counts from the window's top as GNU's does (`window_top_y`), and
/// posn-at-point from the text area: the text starts below the band,
/// whose height the body loses.
#[test]
fn a_header_line_paints_above_the_text_and_shrinks_the_body() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (dotimes (i 40) (insert (format "line %d\n" i)))
                         (setq header-line-format "Header") (goto-char 1) (set-window-start nil 1))"#);
    let update = h.eval("(window-end nil t)");
    let paint = h.paint();
    let header: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::HeaderLine).map(|g| g.0).collect();
    assert_eq!(header, "Header");
    let band = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::HeaderLine).map(|g| (g.2, g.4)).unwrap();
    let first = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::Text).unwrap();
    assert_eq!((band.0, first.0, first.2), (0.0, 'l', band.1), "the text starts below the band");
    let mode_y = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map(|g| g.2).unwrap();
    let body = px::truncate(mode_y - band.1);
    assert_eq!(h.eval("(list (window-header-line-height) (window-body-height nil t))"), format!("({} {body})", px::truncate(band.1)));
    assert_eq!(h.eval("(pos-visible-in-window-p 1 nil t)"), format!("(0 {})", px::truncate(band.1)));
    // posn-at-point's (X . Y) counts from the text area (harness/wtps_live.py `tabulated-list').
    assert_eq!(h.eval("(nth 2 (posn-at-point 1))"), "(0 . 0)");
    assert_eq!(update, h.eval("(window-end)"));
    h.eval("(setq header-line-format nil)");
}

/// `recenter` and `scroll-up` move by the host's screen lines:
/// M->'s `(recenter -3)` paints point three lines up from the bottom
/// row, and `scroll-up` paints from the start it set, keeping
/// `next-screen-context-lines` of the old page.
#[test]
fn recenter_and_scroll_up_set_the_start_the_host_paints() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (dotimes (i 100) (insert (format "line %d\n" i))) (goto-char (point-max)) (recenter -3))"#);
    let paint = h.paint();
    let line = h.eval("(frame-char-height)").parse::<f32>().unwrap();
    let rows = h.eval("(window-body-height)").parse::<f32>().unwrap();
    let cursor = paint.cursor.expect("cursor");
    assert_eq!(cursor.1.to_bits(), ((rows - 3.0) * line).to_bits(), "point on the third row from the bottom");
    let first: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text).take_while(|g| g.2 == 0.0).map(|g| g.0).collect();
    let start = h.eval("(save-excursion (goto-char (window-start)) (buffer-substring-no-properties (point) (line-end-position)))");
    assert_eq!(format!("{first:?}"), start);
    h.eval("(progn (goto-char 1) (set-window-start nil 1) (scroll-up))");
    let paint = h.paint();
    let first: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text).take_while(|g| g.2 == 0.0).map(|g| g.0).collect();
    let expected = h.eval("(format \"line %d\" (- (window-body-height) next-screen-context-lines))");
    assert_eq!(format!("{first:?}"), expected, "scroll-up keeps the old page's last lines");
}

/// `recenter` in a window not painted in the current faces (an agent
/// chat shown in a reused window) chooses from the rows the
/// coming paint lays out, as in a window painted now: over rows of
/// mixed heights, for each form of its argument, both start alike, the
/// paint keeps that start and shows point's row whole. A point row too
/// tall for the rows that must fit below it keeps the start, as GNU.
#[test]
fn recentring_a_window_not_painted_in_these_faces_uses_the_rows_it_paints() {
    let mut h = hosted();
    let text = r#"(progn (defface rp-big '((t :height 1.8)) "") (defvar rp-n 0) (erase-buffer)
            (dotimes (i 120) (insert (if (= (% i 7) 0) (propertize (format "%03d heading\n" i) 'face 'rp-big)
                                       (format "%03d line %s\n" i (make-string (* 13 (% i 9)) ?x))))))"#;
    h.eval(text);
    // A new face: what faces realize may change, and no window is painted in them.
    let flip = "(eval (list 'defface (intern (format \"rp-flip-%d\" (setq rp-n (1+ rp-n)))) ''((t :foreground \"red\")) \"\"))";
    for (point, arg) in [("(point-max)", "-1"), ("(point-max)", "nil"), ("2000", "-3"), ("2000", "3"), ("2000", "0"), ("2000", "'(4)"), ("1500", "-1")] {
        let recentred = format!("(progn (goto-char {point}) (recenter {arg}) (window-start))");
        h.eval("(progn (set-window-start nil 1) (goto-char 1))");
        h.paint();
        let painted = h.eval(&recentred);
        h.eval("(progn (set-window-start nil 1) (goto-char 1))");
        h.paint();
        h.eval(flip);
        let refaced = h.eval(&recentred);
        assert_eq!(refaced, painted, "{point} {arg}: the rows before a paint are the paint's");
        h.paint();
        assert_eq!(h.eval("(window-start)"), refaced, "{point} {arg}: the paint keeps the start");
        assert_eq!(h.eval("(length (pos-visible-in-window-p (point) nil t))"), "2", "{point} {arg}: point's row whole");
    }
    // Two lines tall, point on a heading 1.8 lines tall: the rows below it
    // do not fit, and the start stays.
    let (line, column) = (h.eval("(frame-char-height)").parse::<u32>().unwrap(), h.eval("(frame-char-width)").parse::<u32>().unwrap());
    let lines = 2 + h.eval("(- (window-total-height) (window-body-height))").parse::<u32>().unwrap() + h.eval("(window-total-height (minibuffer-window))").parse::<u32>().unwrap();
    let mut small = hosted_with(Some((column * 60, line * lines)));
    small.eval(text);
    small.paint();
    small.eval(flip);
    assert_eq!(small.eval("(progn (goto-char (point-min)) (search-forward \"070 heading\") (let ((start (window-start))) (recenter -2) (list (eq start (window-start)) (window-body-height))))"), "(t 2)");
}

/// The display elements GNU's iterator delivers, as the host paints
/// them: each row's glyphs and stretches, and the VM's answers over
/// them. ROWS is each painted row's text, a stretch as a TAB; each
/// logical line is one row, measured to its newline, and where the host
/// shows the cursor for a position, pos-visible-in-window-p and
/// posn-at-point answer its place and glyph.
/// The mini-window keeps room at a row's end for its continuation
/// glyph as the host advances it: `ɛ` is one column by its Unicode
/// width but two in the pinned dual-width Japanese fixture font, so 59
/// columns take two rows of 58.
#[test]
fn the_mini_window_reserves_its_continuation_glyphs_advance() {
    assert!(romacs_font::register_font_file(romacs_test_fonts::plemol_jp_console_nf_regular()));
    let mut h = hosted_in(None, Some("PlemolJP Console NF"));
    h.eval("(progn (put 'display-table 'char-table-extra-slots 18) (setq resize-mini-windows t)
          (with-current-buffer (window-buffer (minibuffer-window))
            (erase-buffer) (insert (make-string 59 ?y))))");
    h.paint();
    let line = h.eval("(frame-char-height)").parse::<i64>().unwrap();
    assert_eq!(h.eval("(window-pixel-height (minibuffer-window))"), line.to_string(), "59 columns beside `\\'");
    h.eval("(with-current-buffer (window-buffer (minibuffer-window))
          (setq buffer-display-table (make-char-table 'display-table)) (set-char-table-extra-slot buffer-display-table 1 ?ɛ))");
    h.paint();
    assert_eq!(h.eval("(window-pixel-height (minibuffer-window))"), (2 * line).to_string(), "a two-column `ɛ' leaves 58");
}

/// A window can publish only the first few rows of this line after
/// checking the faces on the rest. Mutating a face list changes that
/// decision without changing the property or editing the buffer.
#[test]
fn an_offscreen_face_list_can_change_wrapped_row_metrics_in_place() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer)
          (setq truncate-lines nil truncate-partial-width-windows nil word-wrap nil)
          (insert (make-string 65536 ?x) (propertize "Z" 'face (list 'default)))
          (goto-char 1) (set-window-start nil 1))"#);
    let before = h.paint();
    assert!(!before.glyphs.iter().any(|g| g.5 == GlyphRowRole::Text && g.0 == 'Z'));
    h.eval("(setcar (get-text-property (1- (point-max)) 'face) 'hosted-big)");
    // The host checks a reused publication against a fresh conversion.
    h.paint();
    h.eval("(goto-char (1- (point-max)))");
    let after = h.paint();
    let z = after.glyphs.iter().find(|g| g.5 == GlyphRowRole::Text && g.0 == 'Z').unwrap();
    assert!(z.4 > before.rows[0].height);
}
