//! A window deep inside one long line. Compare a slice with the whole
//! line and a layout engine that kept earlier versions with a fresh one.
use super::*;
use romacs_layout_input::{Face, WindowSnapshot};
use std::ops::Range;

fn counted(indexed: bool) -> (Hosted, Rc<std::cell::Cell<usize>>) {
    let mut h = hosted();
    let reads = scaling::count_view(&mut h.vm, h.engine.clone(), indexed);
    (h, reads)
}

fn line_view(h: &mut Hosted, edit: &str) -> (WindowSnapshot, Paint) {
    h.eval(edit);
    let frame = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let window = frame.windows.into_iter().next().unwrap().snapshot;
    let paint = h.paint();
    let (x, y, ..) = paint.cursor.expect("point on a visible row");
    assert_eq!(h.eval("(pos-visible-in-window-p (point) nil t)"), visible_at(x, y), "{edit}");
    (window, paint)
}

/// Handles belong to a frame. Compare the faces they name, clipped to
/// the same bytes in both publications.
fn colors(snapshot: &WindowSnapshot, span: Range<usize>) -> Vec<(Range<usize>, &Face)> {
    snapshot.text.face_runs.iter().filter_map(|run| {
        let start = span.start.max(run.bytes.start);
        let end = span.end.min(run.bytes.end);
        (start < end).then(|| (start - span.start..end - span.start, &snapshot.faces[run.face.0 as usize]))
    }).collect()
}

/// Snapshot and `WindowEnd` bytes count from the published slice. Only
/// the VM's answers count from the buffer, here one byte per character.
fn compare_line(h: &mut Hosted, control: &mut Hosted, edit: &str) -> usize {
    let (view, mut paint) = line_view(h, edit);
    let (full, expected) = line_view(control, edit);
    assert_eq!(control.eval("(list (buffer-size) (window-start) (point))"),
               format!("({} {} {})", full.text.utf8.len(), full.start_byte + 1, full.point_byte + 1), "{edit}");
    let base = full.start_byte - view.start_byte;
    assert!(full.text.utf8[base..].starts_with(&view.text.utf8), "{edit}: published text");
    assert_eq!(base + view.point_byte, full.point_byte, "{edit}");
    let len = view.text.utf8.len();
    assert_eq!(colors(&view, 0..len), colors(&full, base..base + len), "{edit}: face runs");
    let row_bytes = expected.rows[1].start - expected.rows[0].start;
    assert!(view.start_byte >= row_bytes, "{edit}: missing preceding row");
    for row in &mut paint.rows { row.start += base; }
    assert_eq!(paint.rows, expected.rows, "{edit}");
    assert_eq!(paint.cursor, expected.cursor, "{edit}");
    assert!(paint.glyphs == expected.glyphs, "{edit}: painted glyphs");
    let positions = "(list (window-start) (window-end) (point) (cdr (posn-at-point (point))))";
    assert_eq!(h.eval(positions), control.eval(positions), "{edit}");
    view.text.utf8.len()
}

#[test]
fn plain_long_line_publishes_a_bounded_slice_and_paints_like_the_whole_line() {
    use std::fmt::Write;
    let mut text = String::new();
    for i in 0..10_000 { write!(text, "~{i:06} ").unwrap(); }
    let setup = format!(r#"(progn (erase-buffer) (delete-all-overlays)
      (setq noninteractive nil truncate-partial-width-windows nil)
      (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
      (insert "{text}\n") major-mode)"#);
    let mut h = hosted();
    let (mut control, _) = counted(false);
    for host in [&mut h, &mut control] { assert_eq!(host.eval(&setup), "fundamental-mode"); }
    for edit in [
        "(goto-char (1- (point-max)))",
        // A loaded GUI enables face aliases even in unpropertized text.
        "(set (make-local-variable 'char-property-alias-alist) '((face font-lock-face)))",
        "(goto-char 40713)",
        "(put-text-property 1 2 'help-echo t)",
        "(put-text-property 40701 40711 'read-only t)",
        "(put-text-property 70001 70002 'syntax-table '(2))",
        "(forward-char 7)",
        r#"(insert "near point")"#,
        r#"(save-excursion (goto-char 91) (insert "above the window"))"#,
        "(save-excursion (goto-char 132) (delete-char 5))",
        "(goto-char (1- (point-max)))",
    ] {
        let len = compare_line(&mut h, &mut control, edit);
        assert!(len < 16 * 1024, "{edit}: published {len} bytes");
    }
    let tab = r#"(save-excursion (goto-char 91) (insert "\t"))"#;
    let len = compare_line(&mut h, &mut control, tab);
    assert_eq!(len.to_string(), h.eval("(buffer-size)"), "TAB before the viewport");
}

const INK: &str = r##"(progn (erase-buffer) (delete-all-overlays)
  (setq noninteractive nil truncate-partial-width-windows nil)
  (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
  (set (make-local-variable 'char-property-alias-alist) '((face font-lock-face)))
  (defface hosted-ink '((t :foreground "#b21c63")) "Colour without a font change.")
  (insert (make-string 36000 ?x) "\n")
  (put-text-property 17000 19000 'font-lock-face 'hosted-ink)
  (goto-char 18000))"##;

#[test]
fn color_aliases_keep_their_ink_and_measure_only_local_rows() {
    let (mut h, reads) = counted(true);
    let (mut control, full) = counted(false);
    assert!(compare_line(&mut h, &mut control, INK) < 8192);
    let frame = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let window = &frame.windows[0].snapshot;
    let span = window.point_byte..window.point_byte + 1;
    assert_eq!(colors(window, span)[0].1.foreground, [0xb2, 0x1c, 0x63]);
    for edit in [
        "(put-text-property 11 123 'face 'hosted-ink)",
        "(put-text-property 17992 18008 'face nil)",
        "(put-text-property 29000 31000 'face '(:foreground \"blue\"))",
        "(save-excursion (goto-char 50) (insert \"earlier\"))",
        "(goto-char 31001)",
        "(goto-char 18000)",
        // More inert runs than a row can hold, one constant face.
        "(progn (set-text-properties 1 (point-max) '(face hosted-ink))
           (dotimes (i 100) (put-text-property (+ 1 (* 30 i)) (+ 2 (* 30 i)) 'read-only t)))",
    ] {
        let len = compare_line(&mut h, &mut control, edit);
        assert!(len < 8192, "{edit}: published {len} bytes");
        reads.set(0);
        full.set(0);
        let motion = "(save-excursion (goto-char 12001) (list (vertical-motion -2) (point)))";
        assert_eq!(h.eval(motion), control.eval(motion), "{edit}");
        assert!((1..4096).contains(&reads.get()), "{edit}: measured {} bytes", reads.get());
        assert!(full.get() >= 36000, "{edit}: control measured {} bytes", full.get());
    }
}

/// Use the one-word dictionary from the VM's spell frame tests. A
/// synchronous check lands real marks before either host measures them.
fn check_spelling(h: &mut Hosted, control: &mut Hosted) {
    let dir = tempfile::tempdir().unwrap();
    let aff = dir.path().join("t.aff");
    let dic = dir.path().join("t.dic");
    std::fs::write(&aff, "SET UTF-8\n").unwrap();
    std::fs::write(&dic, "1\nhello\n").unwrap();
    let setup = format!(r#"(progn (erase-buffer) (delete-all-overlays)
      (setq noninteractive nil truncate-partial-width-windows nil)
      (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
      (set (make-local-variable 'face-remapping-alist) '((flyspell-incorrect (:underline t))))
      (insert (make-string 12000 ?0) " hello helo typo zzzz "
              (make-string 16000 ?0) " hello wrod " (make-string 8000 ?0) "\n")
      (romacs-spell-set-languages (list (list "t" {:?} {:?} nil)))
      (romacs-spell-check-region (point-min) (point-max)))"#,
      aff.display().to_string(), dic.display().to_string());
    for host in [h, control] {
        assert_eq!(host.eval(&setup), "((12008 . 12012) (12013 . 12017) (12018 . 12022) (28030 . 28034))");
    }
}

/// Read underlines from the glyph faces the renderer receives.
fn underlined(h: &mut Hosted) -> String {
    let snapshot = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let id = snapshot.windows[0].snapshot.id;
    let cursor = Some((id, romacs_display_protocol::Color::from_pixel(0xff_ff_ff)));
    let (frame, _) = h.engine.borrow_mut().layout_frame(&Rc::new(snapshot), 1, cursor).unwrap();
    frame.glyphs().filter_map(|glyph| match glyph {
        FrameGlyph::Char { window_id, char, face_id, row_role: GlyphRowRole::Text, byte: Some(_), .. }
            if window_id.get() == id.cast_signed()
                && frame.resolved_face(face_id).underline != romacs_display_protocol::UnderlineStyle::None => Some(char),
        _ => None,
    }).collect()
}

fn check_tall_spelling(h: &mut Hosted, control: &mut Hosted, marked: &str) {
    let tall = "(setq face-remapping-alist '((flyspell-incorrect (:underline t :height 280))))";
    compare_line(h, control, tall);
    assert_eq!(underlined(h), marked);
    assert_eq!(h.eval("(> (cdr (nth 9 (posn-at-point (point)))) (frame-char-height))"), "t");
}

#[test]
fn spelling_marks_follow_long_jumps_and_middle_edits_in_a_bounded_slice() {
    let (mut h, reads) = counted(true);
    let (mut control, full) = counted(false);
    check_spelling(&mut h, &mut control);
    for (edit, marked) in [
        ("(goto-char 12010)", "helotypozzzz"),
        ("(goto-char 28031)", "wrod"),
        (r#"(save-excursion (goto-char 16000) (insert " hello "))"#, "wrod"),
        ("(goto-char 12010)", "helotypozzzz"),
        (r#"(insert "l")"#, "typozzzz"),
    ] {
        let bytes = compare_line(&mut h, &mut control, edit);
        assert_eq!(underlined(&mut h), marked, "{edit}");
        assert!(bytes < 8192, "{edit}: published {bytes} bytes");
        reads.set(0);
        full.set(0);
        // Start above the window so the control walks from the line's beginning.
        let motion = "(save-excursion (goto-char 6010) (list (vertical-motion -2) (point)))";
        assert_eq!(h.eval(motion), control.eval(motion), "{edit}");
        assert!((1..4096).contains(&reads.get()), "{edit}: measured {} bytes", reads.get());
        assert!(full.get() >= 36000, "{edit}: control measured {} bytes", full.get());
    }
    // Spelling alone can change geometry even without a single text property.
    compare_line(&mut h, &mut control, "(goto-char 12016)");
    check_tall_spelling(&mut h, &mut control, "typozzzz");
}

#[test]
fn spelling_filters_respect_face_aliases_and_remapped_height() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    check_spelling(&mut h, &mut control);
    let filter = "(progn
      (set (make-local-variable 'char-property-alias-alist) '((face font-lock-face)))
      (set (make-local-variable 'romacs-spell-include-faces) '(font-lock-comment-face))
      (set (make-local-variable 'romacs-spell-exclude-faces) '(font-lock-keyword-face))
      (put-text-property 12008 12012 'font-lock-face 'font-lock-comment-face)
      (put-text-property 12013 12017 'font-lock-face '(font-lock-keyword-face font-lock-comment-face))
      (goto-char 12010))";
    assert!(compare_line(&mut h, &mut control, filter) < 8192);
    assert_eq!(underlined(&mut h), "helo");
    check_tall_spelling(&mut h, &mut control, "helo");
}

#[test]
fn distant_face_changes_skip_unrelated_seams_but_keep_their_ink() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    assert!(compare_line(&mut h, &mut control, INK) < 8192);
    for edit in [
        "(dotimes (i 1024) (let ((p (1+ (* 32 i)))) (put-text-property p (+ p 32) 'tag i)))",
        "(put-text-property 7 11 'face 'hosted-ink)",
        "(put-text-property 17992 18008 'face nil)",
        "(remove-text-properties 17992 18008 '(face nil))",
        "(save-excursion (goto-char 4) (insert \"x\"))",
        "(save-excursion (goto-char 4) (delete-char 1))",
    ] {
        let n = compare_line(&mut h, &mut control, edit);
        assert!(n < 8192, "{edit} published {n} bytes");
    }
    // A changed input inside the same span still reaches the layout guard.
    let tall = "(put-text-property 27777 27778 'font-lock-face 'hosted-big)";
    assert_eq!(compare_line(&mut h, &mut control, tall), 36001);
    let restore = "(remove-text-properties 27777 27778 '(font-lock-face nil))";
    assert!(compare_line(&mut h, &mut control, restore) < 8192);
}

#[test]
fn metrics_overlays_and_selection_keep_the_whole_line() {
    let mut h = hosted();
    let (mut control, _) = counted(false);
    assert!(compare_line(&mut h, &mut control, INK) < 8192);
    for edit in [
        "(put-text-property 10 11 'font-lock-face 'hosted-big)",
        "(progn (set-text-properties 10 11 nil) (put-text-property 36001 36002 'face 'hosted-big))",
        "(progn (set-text-properties 36001 36002 nil) (overlay-put (make-overlay 17995 18010) 'face 'hosted-big))",
        "(progn (delete-all-overlays) (set-mark 17980) (setq transient-mark-mode t mark-active t))",
        // The last font change lies past the direct lookup budget.
        "(progn (setq mark-active nil) (set-text-properties 1 (point-max) nil)
           (dotimes (i 100) (put-text-property (+ 1 (* 30 i)) (+ 2 (* 30 i)) 'face 'hosted-ink))
           (put-text-property 35000 35001 'face 'hosted-big))",
    ] {
        assert_eq!(compare_line(&mut h, &mut control, edit), 36001, "{edit}");
    }
}

/// GNU's glyphless substitutions and cursor positions are independent
/// of the character outside the viewport that selected the iterator.
fn glyph_width(tail: &str, setup: &str, ch: char, columns: i64) {
    let mut h = hosted();
    h.eval(&format!(r#"(progn (erase-buffer) (delete-all-overlays)
      (setq noninteractive nil truncate-partial-width-windows nil)
      (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
      (put 'glyphless-char-display 'char-table-extra-slots 1)
      (set (make-local-variable 'glyphless-char-display) (make-char-table 'glyphless-char-display))
      {setup}
      (insert "Xa" {tail})
      (goto-char 2) (set-window-start nil 1))"#));
    let paint = h.paint();
    let first = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.2 == 0.0)
        .min_by(|a, b| a.1.total_cmp(&b.1)).expect("first row of text");
    assert_eq!(first.0, ch, "glyph {setup} {tail}");
    let (x, y, ..) = paint.cursor.expect("cursor on the first a");
    assert_eq!(px::truncate(x) - px::truncate(first.1), columns * 10, "{setup} {tail}");
    assert_eq!(h.eval("(pos-visible-in-window-p 2 nil t)"), visible_at(x, y), "{setup} {tail}");
}

const OVERRIDE: &str = "(aset glyphless-char-display ?X 'zero-width)";
const TAILS: [&str; 3] = [r#""""#, r#"(make-string 36000 ?a) "\n\C-a""#, r#"(make-string 60 ?\n) "\C-a""#];

#[test]
fn ascii_glyphless_override_agrees_with_motion() {
    for tail in TAILS { glyph_width(tail, OVERRIDE, 'a', 0); }
}

#[test]
fn ascii_glyphless_parent_agrees_with_motion() {
    let parent = "(let ((p (make-char-table 'glyphless-char-display)))
                   (aset p ?X 'zero-width)
                   (set-char-table-parent glyphless-char-display p))";
    for tail in TAILS { glyph_width(tail, parent, 'a', 0); }
}

#[test]
fn cleared_ascii_glyphless_entry_restores_one_cell() {
    let clear = format!("{OVERRIDE} (aset glyphless-char-display ?X nil)");
    for tail in TAILS { glyph_width(tail, &clear, 'X', 1); }
}

#[test]
fn ascii_display_vector_wins_over_glyphless() {
    let vector = format!("{OVERRIDE}
      (put 'display-table 'char-table-extra-slots 18)
      (set (make-local-variable 'buffer-display-table) (make-char-table 'display-table))
      (aset buffer-display-table ?X [?c ?c])");
    for tail in TAILS { glyph_width(tail, &vector, 'c', 2); }
}

/// A hosted window on a line of WORDS words, word-wrapped, with point at
/// the line's end.
fn long_line(words: usize) -> Hosted {
    let mut h = hosted();
    h.eval(&format!(r#"(progn (erase-buffer) (delete-all-overlays)
      (setq noninteractive nil truncate-partial-width-windows nil)
      (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) t)
      (dotimes (i {words}) (insert (format "word%d " i))) (insert "\n") (goto-char (1- (point-max))))"#));
    h.paint();
    h
}

/// Run EDIT, then lay the frame out with the hosted engine (whose
/// `romacs-display-check` finds no window shown stale) and with a fresh
/// one, and expect the same glyphs and window ends.
fn agrees(h: &mut Hosted, edit: &str) {
    h.eval(edit);
    h.paint();
    let snapshot = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let id = snapshot.windows[0].snapshot.id;
    let color = romacs_display_protocol::Color::from_pixel(0x00ff_ffff);
    let (warm, warm_ends) = h.engine.borrow_mut().layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, Some((id, color))).unwrap();
    let (fresh, fresh_ends) = romacs_layout::LayoutEngine::new().unwrap().layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, Some((id, color))).unwrap();
    assert_eq!(warm_ends, fresh_ends, "{edit}");
    assert!(warm.rows == fresh.rows, "{edit}: the kept engine's glyphs differ from a fresh one's");
}

/// Text appended a few words at a time, with the window shown far into
/// the line.
#[test]
fn streamed_appends_lay_out_as_a_fresh_engine_does() {
    let mut h = long_line(800);
    assert_ne!(h.eval("(window-start)"), "1", "the window shows the line's tail");
    for _ in 0..6 {
        agrees(&mut h, r#"(progn (goto-char (1- (point-max))) (insert "streamed words more "))"#);
    }
}

/// Edits before the window's start, in the middle of the line, change
/// the rows the window shows.
#[test]
fn middle_of_line_edits_lay_out_as_a_fresh_engine_does() {
    let mut h = long_line(800);
    agrees(&mut h, r#"(save-excursion (goto-char 40) (insert "early "))"#);
    agrees(&mut h, r#"(save-excursion (goto-char 3000) (insert "a much longer middle insertion "))"#);
    agrees(&mut h, r"(save-excursion (goto-char 3000) (delete-char 12))");
    agrees(&mut h, r#"(progn (goto-char 2500) (insert "x"))"#);
    agrees(&mut h, r"(goto-char (1- (point-max)))");
}

/// Faces, overlays and characters the ASCII set does not cover, at the
/// line's start, middle and tail.
#[test]
fn faces_overlays_and_odd_characters_lay_out_as_a_fresh_engine_does() {
    let mut h = long_line(800);
    let tail = "(- (point-max) 200)";
    agrees(&mut h, &format!("(put-text-property {tail} (- (point-max) 150) 'face 'hosted-big)"));
    agrees(&mut h, "(put-text-property 100 3000 'face 'bold)");
    agrees(&mut h, &format!("(overlay-put (make-overlay {tail} (- (point-max) 100)) 'face 'hosted-sans)"));
    agrees(&mut h, "(delete-all-overlays)");
    agrees(&mut h, &format!("(save-excursion (goto-char {tail}) (insert \"\\C-a\"))"));
    agrees(&mut h, &format!("(save-excursion (goto-char {tail}) (insert (string-to-multibyte \"\\310\")))"));
    agrees(&mut h, &format!("(save-excursion (goto-char {tail}) (insert \"é e\\u0301 漢字 \"))"));
    agrees(&mut h, r#"(progn (goto-char (1- (point-max))) (insert "streamed tail "))"#);
}

/// More color changes than there are columns in a window. A write to an
/// unrelated property, a replacement and a text splice each leave just a
/// small hole in the proof. A height change cannot use the same shortcut.
#[test]
fn alternating_ink_keeps_both_colors_but_never_assumes_height() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    assert!(compare_line(&mut h, &mut control, INK) < 8192);
    let bands = r##"(progn
      (setq russet (list :foreground "#b21c63") blue (list :foreground "#344f91"))
      (dotimes (i 300)
        (let ((p (1+ (* 120 i))))
          (put-text-property p (+ p 120) 'font-lock-face
                             (if (= (% i 2) 0) russet blue)))))"##;
    for edit in [
        bands,
        "(put-text-property 14001 14020 'help-echo t)",
        "(put-text-property 17992 18008 'font-lock-face russet)",
        "(save-excursion (goto-char 5000) (insert \"x\"))",
        "(save-excursion (goto-char 5000) (delete-char 1))",
        "(setcar (cdr russet) \"#74c73b\")",
    ] {
        let bytes = compare_line(&mut h, &mut control, edit);
        assert!(bytes < 8192, "{edit}: published {bytes} bytes");
    }
    let change = "(put-text-property 27901 27902 'face 'hosted-big)";
    assert_eq!(compare_line(&mut h, &mut control, change), 36001);
    let remove = "(remove-text-properties 27901 27902 '(face nil))";
    assert!(compare_line(&mut h, &mut control, remove) < 8192);
    let grow = "(progn (setcar blue :height) (setcar (cdr blue) 300))";
    assert_eq!(compare_line(&mut h, &mut control, grow), 36001);
}

#[test]
fn an_unrelated_tall_line_does_not_disable_local_color_runs() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    assert!(compare_line(&mut h, &mut control, INK) < 8192);
    // A few input changes fit in the local budget. The nearby rows
    // are still uniform even if the buffer as a whole is not.
    let bands = r#"(progn
      (dotimes (i 4)
        (let ((p (1+ (* 2000 i))))
          (put-text-property p (+ p 1000) 'font-lock-face 'hosted-ink)))
      (save-excursion (goto-char (point-max)) (insert "A\n")
                      (put-text-property 36002 36003 'face 'hosted-big)))"#;
    let bytes = compare_line(&mut h, &mut control, bands);
    assert!(bytes < 8192, "one tall letter on another line published {bytes} bytes");
}

#[test]
fn starting_at_the_accessible_end_of_an_unterminated_line_preserves_the_full_walk() {
    let (mut indexed, _) = counted(true);
    let (mut full, _) = counted(false);
    for (body, last) in [("?a", ""), ("?α", ""), ("?a", "(insert \"\\t\")"),
                        ("?a", "(insert \"tail\") (narrow-to-region 1 (- (point-max) 4))")] {
        let setup = format!(r"(progn (widen) (erase-buffer) (delete-all-overlays)
          (setq noninteractive nil truncate-partial-width-windows nil)
          (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
          (insert (make-string 36001 {body})) {last}
          (goto-char (point-max)) (set-window-start nil (point))
          (= (point-max) (window-start)))");
        for h in [&mut indexed, &mut full] { assert_eq!(h.eval(&setup), "t"); }
        let a = indexed.paint();
        let b = full.paint();
        assert_eq!(a.cursor, b.cursor, "{setup}");
        assert_eq!(a.rows, b.rows, "{setup}");
        assert!(a.glyphs == b.glyphs, "{setup}");
        let state = "(list (point) (window-start) (window-end) (pos-visible-in-window-p (point) nil t))";
        assert_eq!(indexed.eval(state), full.eval(state), "{setup}");
    }
}

fn truncated_view(h: &mut Hosted, edit: &str) -> (Paint, usize, (String, Option<romacs_layout_input::PointPlace>)) {
    h.eval(edit);
    let paint = h.paint();
    let snapshot = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let bytes = snapshot.windows[0].snapshot.text.utf8.len();
    let id = snapshot.windows[0].snapshot.id;
    let (_, ends) = h.engine.borrow_mut().layout_frame(&Rc::new(snapshot), 2, None).unwrap();
    let place = ends.iter().find(|e| e.id == id).unwrap().point;
    let positions = h.eval(r#"(list (window-start) (window-end) (window-end nil t) (window-hscroll)
        (point) (pos-visible-in-window-p (point) nil t) (cdr (posn-at-point (point)))
        (nth 1 (posn-at-x-y 48 (+ (frame-char-height) 3))))"#);
    (paint, bytes, (positions, place))
}

#[test]
fn truncated_publication_keeps_overflow_and_maps_real_newlines() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    let setup = r#"(progn (erase-buffer) (setq noninteractive nil truncate-lines t auto-hscroll-mode nil)
        (insert "λ\t" (make-string 12000 ?λ) "\nnext\trow\n" (make-string 48000 ?x))
        (goto-char 4) (set-window-start nil 1))"#;
    for edit in [
        setup,
        "(progn (forward-line 1) (forward-char 3))",
        "(progn (setq auto-hscroll-mode 'current-line nobreak-char-display t) (goto-char 501))",
        "(progn (goto-char 60) (set-window-hscroll nil 40))",
        "(progn (setq auto-hscroll-mode t) (goto-char 501))",
        "(progn (goto-char 6) (insert \"a\"))",
        "(progn (goto-char 1) (forward-line 1) (set-window-start nil (point)))",
        "(progn (narrow-to-region 12100 53456) (goto-char (point-min)) (set-window-start nil (point)))",
    ] {
        let (paint, bytes, positions) = truncated_view(&mut h, edit);
        let (full, size, expected) = truncated_view(&mut control, edit);
        if edit.contains("current-line") {
            let adjacent = "(list (window-hscroll) (pos-visible-in-window-p (1+ (point)) nil t) (cdr (posn-at-point (1+ (point)))))";
            assert_ne!(control.eval("(pos-visible-in-window-p (1+ (point)))"), "nil");
            assert_eq!(h.eval(adjacent), control.eval(adjacent), "{edit}");
        }
        assert!(bytes < 4096 && size > 32768, "{edit}: published {bytes} vs {size}");
        assert_eq!(positions, expected, "{edit}");
        assert_eq!(paint.cursor, full.cursor, "{edit}");
        assert!(paint.glyphs == full.glyphs, "{edit}: painted glyphs");
    }
}

#[test]
fn truncated_publication_falls_back_for_hidden_point_and_substitutions() {
    let (mut h, _) = counted(true);
    let (mut control, _) = counted(false);
    let setup = r#"(progn (erase-buffer) (setq noninteractive nil truncate-lines t auto-hscroll-mode nil
        nobreak-char-display t) (insert (make-string 48000 ?x)) (goto-char 1) (set-window-start nil 1))"#;
    for host in [&mut h, &mut control] { host.eval(setup); host.paint(); }
    for edit in ["(goto-char 9000)", "(goto-char (point-max))", "(progn (insert 10) (backward-char 1))",
                 "(progn (goto-char 2) (insert 160))",
                 "(progn (goto-char 1) (put-text-property 1 4 'display \"different\"))"] {
        let (paint, bytes, positions) = truncated_view(&mut h, edit);
        let (full, size, expected) = truncated_view(&mut control, edit);
        assert_eq!(bytes, size, "{edit}");
        assert_eq!(positions, expected, "{edit}");
        assert_eq!(paint.cursor, full.cursor, "{edit}");
        assert!(paint.glyphs == full.glyphs, "{edit}: painted glyphs");
    }
}
