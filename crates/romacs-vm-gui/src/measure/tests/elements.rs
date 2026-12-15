//! Display strings, overlay text and the rows the host paints.
use super::*;

/// Under `word-wrap` an element is whitespace by the text under it
/// (`IT_DISPLAYING_WHITESPACE`): a space over a letter is no wrap point,
/// a letter over a space is one. The host breaks the rows where the
/// motion does, so every position shows where the VM places it.
#[test]
fn word_wrap_classes_elements_by_the_text_under_them() {
    let mut h = hosted();
    let (ds, bs) = ("d".repeat(25), "b".repeat(25));
    for (insert, rows) in [
        (r#"(insert "abc" (propertize "X" 'display '(space :width 1)) (make-string 30 ?d) " tail")"#, vec![format!("abc\t{ds}\\"), "ddddd tail".to_owned()]),
        (r#"(insert (make-string 10 ?a) (propertize " " 'display "Y") (make-string 25 ?b) " tail")"#, vec!["aaaaaaaaaaY\\".to_owned(), format!("{bs} \\"), "tail".to_owned()]),
    ] {
        h.eval(&format!("(progn (erase-buffer) (kill-all-local-variables) (setq truncate-partial-width-windows nil word-wrap t) {insert} (goto-char 1) (set-window-start nil 1))"));
        let paint = h.paint();
        let (painted, _) = painted_rows(&paint, |role| role == GlyphRowRole::Text);
        assert_eq!(painted.iter().filter(|r| !r.is_empty()).collect::<Vec<_>>(), rows.iter().collect::<Vec<_>>(), "{insert}: painted rows");
        let last = h.eval("(point-max)").parse::<usize>().unwrap();
        for pos in 1..=last {
            h.eval(&format!("(goto-char {pos})"));
            let Some((x, y, _, _)) = h.paint().cursor else { continue };
            assert_eq!(h.eval(&format!("(pos-visible-in-window-p {pos} nil t)")), visible_at(x, y), "{insert}: visible {pos}");
        }
    }
}

fn painted_rows(paint: &Paint, include: impl Fn(GlyphRowRole) -> bool) -> (Vec<String>, Vec<f32>) {
    let mut glyphs: Vec<_> = paint.glyphs.iter().filter(|g| include(g.5)).collect();
    glyphs.sort_by(|a, b| (a.2, a.1).partial_cmp(&(b.2, b.1)).unwrap());
    let mut rows = vec![String::new(); paint.rows.len()];
    let mut right = vec![0.0f32; paint.rows.len()];
    for glyph in glyphs {
        let row = paint.rows.iter().position(|r| same_row(r.y, glyph.2)).unwrap();
        rows[row].push(glyph.0);
        right[row] = right[row].max(glyph.1 + glyph.3);
    }
    (rows, right)
}

fn agree_painted(h: &mut Hosted, insert: &str, rows: &[&str]) {
    // GNU's kill-all-local-variables resets the invisibility spec
    // (buffer.c:1163); Romacs's keeps the last case's.
    h.eval(&format!("(progn (erase-buffer) (delete-all-overlays) (kill-all-local-variables) (setq buffer-invisibility-spec t truncate-partial-width-windows nil) {insert} (goto-char 1) (set-window-start nil 1))"));
    let paint = h.paint();
    // A row as it shows, its line number's gutter first.
    let (painted, right) = painted_rows(&paint, GlyphRowRole::is_text_row);
    assert_eq!(painted, rows, "{insert}: painted rows");
    let last = h.eval("(point-max)").parse::<usize>().unwrap();
    let line_ends: Vec<usize> = h.eval("(let (ends) (save-excursion (goto-char 1) (while (search-forward \"\\n\" nil t) (push (1- (point)) ends))) (nreverse ends))")
        .trim_matches(['(', ')']).split(' ').filter(|n| !n.is_empty() && *n != "nil").map(|n| n.parse().unwrap()).collect();
    let mut start = 1;
    for (row, &end) in line_ends.iter().chain([last].iter()).enumerate() {
        let size = cons(right[row], paint.rows[row].height);
        if end > start { assert_eq!(h.eval(&format!("(window-text-pixel-size nil {start} {end})")), size, "{insert}: line {row}"); }
        start = end + 1;
    }
    let whole = cons(right.iter().copied().fold(0.0, f32::max), paint.rows.iter().map(|r| r.height).sum());
    assert_eq!(h.eval(&format!("(window-text-pixel-size nil nil {last})")), whole, "{insert}: whole");
    assert_eq!(h.eval("(buffer-text-pixel-size)"), whole, "{insert}: buffer");
    for pos in 1..=last {
        h.eval(&format!("(goto-char {pos})"));
        let Some((x, y, width, height)) = h.paint().cursor else { continue };
        let visible = h.eval(&format!("(pos-visible-in-window-p {pos} nil t)"));
        // Around an ellipsis pos_visible_p answers where the text before
        // it ends, not where the cursor shows (harness/wtps_live.py
        // `ellipsis').
        if h.eval(&format!("(and (or (invisible-p {pos}) (invisible-p (max 1 (1- {pos})))) t)")) == "t" { continue; }
        assert_eq!(visible, visible_at(x, y), "{insert}: visible {pos}");
        let posn = h.eval(&format!("(let ((p (posn-at-point {pos}))) (list (nth 2 p) (nth 9 p)))"));
        // Its size is the painted cursor's (GNU: the glyph's).
        assert_eq!(posn, format!("({} {})", cons(x, y), cons(width, height)), "{insert}: posn-at-point {pos}");
    }
}

/// `display` strings and spaces, invisible text, overlay strings and
/// faces, face lists: the host paints what GNU's iterator delivers in
/// the faces GNU merges, and the VM answers from that layout.
#[test]
fn display_elements_answer_as_the_host_paints_them() {
    let mut h = hosted();
    for (insert, rows) in [
        (r#"(insert "a" (propertize "b" 'display "DISP") "c\nnext")"#, &["aDISPc", "next"][..]),
        (r#"(insert "ab" (propertize "hid" 'invisible t) "cd\nx")"#, &["abcd", "x"]),
        (r#"(insert "a" (propertize " " 'display '(space :width 3)) "b\nx" (propertize " " 'display '(space :align-to 12)) "y")"#, &["a\tb", "x\ty"]),
        (r#"(insert "abc" (propertize " " 'display '(space :align-to right)) "\nz")"#, &["abc\t", "z"]),
        (r#"(insert (propertize " " 'display '(space :width text)) "\nz")"#, &["\t", "z"]),
        (r#"(insert "abc\ndef") (overlay-put (make-overlay 2 3) 'before-string "BEF") (overlay-put (make-overlay 5 6) 'after-string (propertize "AFT" 'face 'hosted-big))"#, &["aBEFbc", "dAFTef"]),
        (r#"(insert "abc\ndef") (overlay-put (make-overlay 2 3) 'face 'hosted-big)"#, &["abc", "def"]),
        (r#"(insert "a" (propertize "b" 'display (propertize "WIDE" 'face 'hosted-big)) "c")"#, &["aWIDEc"]),
        (r#"(setq buffer-invisibility-spec '((hide . t))) (insert "ab" (propertize "xyz" 'invisible 'hide) "cd")"#, &["ab...cd"]),
        (r#"(insert (propertize " " 'display '(space :width 2) 'face 'hosted-small) " " (propertize "Run" 'face 'hosted-sans) " 1s" (propertize " " 'display '(space :align-to right)))"#, &["\t Run 1s\t"]),
        (r#"(insert (propertize "abc" 'face '(hosted-big bold)) "\n" (propertize "xyz" 'font-lock-face 'hosted-big))"#, &["abc", "xyz"]),
        (r#"(insert "a" (propertize "b" 'display "") "c")"#, &["ac"]),
        (r#"(insert "a" (propertize "bc" 'invisible t) "\nd")"#, &["a", "d"]),
        // Org's table separators: a space as wide as the glyph it covers.
        (r#"(insert "a" (propertize "-" 'display '(space :relative-width 1)) "b" (propertize "W" 'display '(space :relative-width 2) 'face 'hosted-sans) "c")"#, &["a\tb\tc"]),
        // Line numbers start every row, before its TAB stops and
        // alignments; point's line shows its own number.
        (r#"(setq display-line-numbers t) (insert "a\tb\nc" (propertize " " 'display '(space :align-to 6)) "d")"#, &["  1 a\tb", "  2 c\td"]),
        (r#"(setq display-line-numbers 'relative) (insert "one\ntwo\nthree")"#, &["  1 one", "  1 two", "  2 three"]),
    ] { agree_painted(&mut h, insert, rows); }
    // A line after hidden ones shows its own, longer number.
    h.eval(r#"(progn (erase-buffer) (setq buffer-invisibility-spec t display-line-numbers t) (insert "a\n" (propertize (make-string 120 ?\n) 'invisible t) "b") (goto-char 1) (set-window-start nil 1))"#);
    let paint = h.paint();
    let mut glyphs: Vec<_> = paint.glyphs.iter().filter(|g| g.5.is_text_row()).collect();
    glyphs.sort_by(|a, b| (a.2, a.1).partial_cmp(&(b.2, b.1)).unwrap());
    let second: String = glyphs.iter().filter(|g| g.2 > 0.0).map(|g| g.0).collect();
    assert_eq!(second, "122 b");
    let b = glyphs.iter().find(|g| g.0 == 'b').unwrap().1;
    assert_eq!(h.eval("(car (pos-visible-in-window-p (point-max) nil t))"), (px::truncate(b) + 10).to_string());
    // A continued row's gutter is blanks in the line numbers' face.
    h.eval(r"(progn (erase-buffer) (setq truncate-partial-width-windows nil display-line-numbers t) (insert (make-string 40 ?x)) (goto-char 1) (set-window-start nil 1))");
    let paint = h.paint();
    let mut glyphs: Vec<_> = paint.glyphs.iter().filter(|g| g.5.is_text_row()).collect();
    glyphs.sort_by(|a, b| (a.2, a.1).partial_cmp(&(b.2, b.1)).unwrap());
    let second: String = glyphs.iter().filter(|g| g.2 > 0.0).map(|g| g.0).collect();
    assert!(second.starts_with("    x"), "{second:?}");
    // With line numbers, vertical motion moves to the next line's start.
    h.eval(r#"(progn (erase-buffer) (setq display-line-numbers t) (insert "first\nsecond\nthird") (goto-char 3) (set-window-start nil 1))"#);
    h.paint();
    assert_eq!(h.eval("(list (vertical-motion 1) (point) (line-number-display-width) (line-number-display-width 'columns))"), "(1 7 2 4.0)");
    // A row's first text glyph stays on it though it does not fit, a
    // TAB after the line number too; the text after it continues.
    h.eval(r#"(progn (erase-buffer) (setq truncate-partial-width-windows nil word-wrap t tab-width 40) (insert "\tafter\nnext") (goto-char 1) (set-window-start nil 1))"#);
    let paint = h.paint();
    let a = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::Text && g.0 == 'a').unwrap();
    assert!(a.2 > 0.0, "the text after the TAB continues on the next row");
    assert_eq!(h.eval("(list (progn (goto-char 2) (vertical-motion 0)) (point) (progn (goto-char 1) (vertical-motion 1)) (point) (cdr (nth 2 (posn-at-point 2))))"),
               format!("(0 2 1 2 {})", px::truncate(a.2)));
    h.eval("(setq display-line-numbers nil word-wrap nil) (kill-local-variable 'tab-width)");
    // The face lists and overlay faces GNU merges size the glyphs.
    h.eval(r#"(progn (erase-buffer) (insert "abc") (goto-char 1))"#);
    let plain = h.eval("(window-text-pixel-size)");
    h.eval("(overlay-put (make-overlay 2 3) 'face 'hosted-big)");
    assert_ne!(h.eval("(window-text-pixel-size)"), plain, "an overlay's face makes its text bigger");
}

/// A window publishes the elements its rows show: past lines it hides,
/// with the strings an overlay ending at its start shows there.
#[test]
fn publication_reaches_what_the_rows_show() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (setq buffer-invisibility-spec t) (insert (propertize (make-string 100 ?\n) 'invisible t) "VISIBLE\nend") (goto-char 1) (set-window-start nil 1))"#);
    let paint = h.paint();
    let text: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text).map(|g| g.0).collect();
    assert_eq!(text, "VISIBLEend");
    assert_eq!(h.eval("(window-end)"), h.eval("(window-end nil t)"));
    h.eval(r#"(progn (erase-buffer) (insert "old\nnew\nend") (overlay-put (make-overlay 1 5) 'after-string "AFTER") (goto-char 5) (set-window-start nil 5))"#);
    let paint = h.paint();
    let first: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.2 == 0.0).map(|g| g.0).collect();
    assert_eq!(first, "AFTERnew");
    let x = paint.glyphs.iter().find(|g| g.0 == 'n').unwrap().1;
    assert_eq!(h.eval("(car (pos-visible-in-window-p 5 nil t))"), px::truncate(x).to_string());
    // An empty buffer still shows an overlay's string, before point.
    h.eval(r#"(progn (delete-all-overlays) (erase-buffer) (overlay-put (make-overlay 1 1) 'before-string "BEFORE") (set-window-start nil 1))"#);
    let paint = h.paint();
    let shown: String = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text).map(|g| g.0).collect();
    assert_eq!(shown, "BEFORE");
    assert_eq!(h.eval("(car (pos-visible-in-window-p 1 nil t))"), px::truncate(paint.cursor.unwrap().0).to_string());
    // An overlay string's space is no text point shows on.
    h.eval(r#"(progn (delete-all-overlays) (insert "ab") (overlay-put (make-overlay 1 1) 'before-string (propertize " " 'display '(space :relative-width 2))) (goto-char 1) (set-window-start nil 1))"#);
    let paint = h.paint();
    let a = paint.glyphs.iter().find(|g| g.0 == 'a').unwrap().1;
    assert!(a > 0.0);
    assert_eq!(paint.cursor.unwrap().0.to_bits(), a.to_bits());
    assert_eq!(h.eval("(car (pos-visible-in-window-p 1 nil t))"), px::truncate(a).to_string());
    h.eval("(delete-all-overlays)");
}

/// The approximations stay within what the window shows: a measure
/// ending before it starts is empty, a vertically scrolled window's end
/// answers, a position rows below the text area is not visible, the
/// recorded end stays within the text, a refusal counts the queried
/// buffer's mode, and a unibyte buffer measures by its lines.
#[test]
fn approximations_stay_within_what_the_window_shows() {
    let mut h = hosted();
    let ok = |h: &mut Hosted, form: &str| h.eval(&format!("(condition-case e {form} (error (list 'error (car (cdr e)))))"));
    h.eval("(progn (erase-buffer) (kill-all-local-variables) (insert \"a\\n\\n\") (setq selective-display t) (set-window-start nil 1))");
    assert!(!ok(&mut h, "(window-text-pixel-size nil (point-max) t)").starts_with("(error"), "FROM after TO");
    h.eval("(progn (erase-buffer) (kill-all-local-variables) (insert (propertize \"x\" 'display '(when (bobp) . \"y\")) (make-string 3000 ?w) \"\\nend\") (goto-char 1) (set-window-start nil 1))");
    h.paint();
    assert_eq!(ok(&mut h, "(pos-visible-in-window-p 2900)"), "nil", "a position right of a truncated line's text area");
    assert_eq!(ok(&mut h, "(window-text-pixel-size nil nil nil 50 30)"), "(50 . 30)", "X-LIMIT and Y-LIMIT bound the answer");
    h.eval("(set (make-local-variable (quote truncate-partial-width-windows)) nil)");
    assert_eq!(ok(&mut h, "(pos-visible-in-window-p 2900)"), "nil", "a position many rows below the text area");
    assert_eq!(ok(&mut h, "(pos-visible-in-window-p 20)"), "t", "a position on the first row");
    assert_eq!(ok(&mut h, "(progn (set-window-vscroll nil 1 t) (prog1 (integerp (window-end nil t)) (set-window-vscroll nil 0 t)))"), "t", "vscroll");
    assert_eq!(ok(&mut h, "(progn (delete-region 100 (point-max)) (let ((end (window-end nil t))) (and (<= (window-start) end) (<= end (point-max)))))"), "t",
               "the recorded end within the text");
    ok(&mut h, "(with-temp-buffer (pos-visible-in-window-p 2 (selected-window)))");
    h.eval("(progn (erase-buffer) (kill-all-local-variables) (set-buffer-multibyte nil) (insert \"bytes\\nline\") (goto-char 1) (set-window-start nil 1))");
    for form in ["(window-text-pixel-size)", "(window-text-pixel-size nil t t)", "(window-text-pixel-size nil nil t)",
                 "(pos-visible-in-window-p 3)", "(posn-at-point 3)"] {
        let answer = ok(&mut h, form);
        assert!(!answer.starts_with("(error"), "unibyte {form}: {answer}");
    }
    h.eval("(progn (erase-buffer) (set-buffer-multibyte t))");
}

/// Over text the iterator refuses (a `(when FORM ...)` display spec)
/// motion goes to the end past the last line: a line scroll near the end
/// still advances the start, and the last line ends the motion.
#[test]
fn motion_over_refused_text_ends_past_the_last_line() {
    let mut h = hosted();
    h.eval("(progn (erase-buffer) (kill-all-local-variables) (insert \"ab\\ncd\\nlast\") (put-text-property 1 2 'display '(when (bobp) . \"x\")) (goto-char 1) (set-window-start nil 1))");
    assert_eq!(h.eval("(condition-case e (consp (window-text-pixel-size)) (error (car (cdr e))))"), "t");
    assert_eq!(h.eval("(progn (goto-char 4) (list (vertical-motion 5) (point)))"), "(1 11)", "TO_THE_END_PAST_THE_LAST_LINE");
    assert_eq!(h.eval("(progn (goto-char (point-max)) (set-window-start nil 1) (scroll-up 1) (window-start))"), "4", "SCROLL_NEAR_THE_END");
    // The refusal is what these answers come from: another line's
    // `display' string shows as its characters while the refused
    // spec is in view, and as itself once it is gone.
    let shown = |h: &mut Hosted| h.vm.frame_snapshot(h.width, h.height).unwrap().windows[0].snapshot.text.utf8.clone();
    h.eval("(progn (put-text-property 4 6 'display \"ZZ\") (goto-char 1) (set-window-start nil 1))");
    assert!(shown(&mut h).starts_with("ab\ncd\n"), "REFUSED_WINDOW_SHOWS_ITS_CHARACTERS: {:?}", shown(&mut h));
    h.eval("(remove-text-properties 1 2 '(display nil))");
    assert!(shown(&mut h).starts_with("ab\nZZ\n"), "ORDINARY_LAYOUT_SHOWS_THE_STRING: {:?}", shown(&mut h));
}

/// Composed text (a `composition` property, in the buffer or in a
/// display string) shows as its characters (VM2-COMPOSITE1), and the
/// window's other display and invisible properties still show: one
/// composition never turns the whole window back into its characters.
#[test]
fn composed_text_keeps_the_windows_display_elements() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (insert "1 foo\n2 [hidden] seen\n3 lambda\n4 " (propertize "[-]" 'display (propertize "ab" 'composition '((2)))) "\n")
          (put-text-property 3 6 'display "BAR")
          (put-text-property 9 18 'invisible t)
          (compose-region-internal 25 31 ?λ)
          (goto-char 1) (set-window-start nil 1))"#);
    let frame = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let shown = &frame.windows[0].snapshot.text.utf8;
    assert!(shown.starts_with("1 BAR\n2 seen\n3 lambda\n4 ab\n"), "{shown:?}");
    let paint = h.paint();
    let mut first: Vec<_> = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.2 == 0.0).collect();
    first.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert_eq!(first.iter().map(|g| g.0).collect::<String>(), "1 BAR");
    let width = first.last().map_or(0.0, |g| g.1 + g.3);
    assert_eq!(h.eval("(window-text-pixel-size nil 1 6)"), cons(width, paint.rows[0].height), "measured as painted");
}

/// GNU shows a control character as ^X (`ctl-arrow`), a C1 control or
/// a raw byte as an octal (or `display-raw-bytes-as-hex`) escape, a
/// no-break character as an escape (`nobreak-char-display`), a display
/// table's glyphs for a character, and a glyphless character as a box
/// of its pixels: the host paints those glyphs, and every position's
/// place and the line's size measure as painted.
#[test]
fn escapes_glyphless_and_display_table_glyphs_measure_as_painted() {
    let mut h = hosted();
    h.eval("(put 'display-table 'char-table-extra-slots 18) (put 'glyphless-char-display 'char-table-extra-slots 1)");
    for (setup, insert, glyphs) in [
        ("", "(insert \"a\\fb\")", "a^Lb"),
        ("", "(insert \"a\\u0085b\")", "a\\205b"),
        ("(setq ctl-arrow nil)", "(insert \"a\\fb\")", "a\\014b"),
        ("", "(insert \"a\" (string (unibyte-char-to-multibyte #x80)) \"b\")", "a\\200b"),
        ("(setq display-raw-bytes-as-hex t)", "(insert \"a\" (string (unibyte-char-to-multibyte #x80)) \"b\")", "a\\x80b"),
        ("(setq nobreak-char-display 'escape)", "(insert \"a\\u00a0b\")", "a\\ b"),
        ("(setq buffer-display-table (make-char-table 'display-table)) (aset buffer-display-table ?b [?B ?B])", "(insert \"abc\")", "aBBc"),
        ("(setq glyphless-char-display (make-char-table 'glyphless-char-display)) (aset glyphless-char-display #x200b 'thin-space)", "(insert \"a\\u200bb\")", "a\tb"),
        ("(setq glyphless-char-display (make-char-table 'glyphless-char-display)) (aset glyphless-char-display #x200b 'hex-code)", "(insert \"a\\u200bb\")", "a\tb"),
        // (GRAPHICAL . TEXT): the window-system frame's thin space.
        ("(setq glyphless-char-display (make-char-table 'glyphless-char-display)) (aset glyphless-char-display #x200b '(thin-space . zero-width))", "(insert \"a\\u200bb\")", "a\tb"),
    ] {
        h.eval(&format!("(progn (erase-buffer) (kill-all-local-variables) (setq ctl-arrow t display-raw-bytes-as-hex nil nobreak-char-display t glyphless-char-display (make-char-table 'glyphless-char-display)) {setup} {insert} (goto-char 1) (set-window-start nil 1))"));
        let paint = h.paint();
        let mut row: Vec<_> = paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && g.2 == 0.0).collect();
        row.sort_by(|a, b| a.1.total_cmp(&b.1));
        let painted: String = row.iter().map(|g| g.0).collect();
        assert_eq!(painted, glyphs, "{setup} {insert}: painted");
        let width = row.last().map_or(0.0, |g| g.1 + g.3);
        let end = h.eval("(point-max)").parse::<i64>().unwrap();
        assert_eq!(h.eval(&format!("(window-text-pixel-size nil 1 {end})")), cons(width, paint.rows[0].height), "{setup} {insert}: size");
        for pos in 1..=end {
            h.eval(&format!("(goto-char {pos})"));
            let cursor = h.paint().cursor.unwrap();
            assert_eq!(h.eval(&format!("(pos-visible-in-window-p {pos} nil t)")), visible_at(cursor.0, cursor.1), "{setup} {insert}: {pos}");
        }
    }
}

/// A string's escape shows in `escape-glyph` over the string's face, as
/// GNU merges a display vector's face over the face it is in.
#[test]
fn a_strings_escape_merges_escape_glyph_over_the_strings_face() {
    let mut h = hosted();
    h.eval("(progn (erase-buffer) (delete-all-overlays) (internal-set-lisp-face-attribute 'escape-glyph :foreground \"#a01020\" nil) (insert \"ab\") (overlay-put (make-overlay 2 2) 'before-string (propertize \"\\f\" 'face '(:background \"#123456\"))) (goto-char 1) (set-window-start nil 1))");
    let frame = h.vm.frame_snapshot(h.width, h.height).unwrap();
    let text = &frame.windows[0].snapshot.text;
    let caret = text.utf8.find('^').expect("the escape's caret is published");
    let face = text.face_runs.iter().find(|run| run.bytes.contains(&caret)).unwrap().face;
    let face = &frame.windows[0].snapshot.faces[face.0 as usize];
    assert_eq!((face.foreground, face.background), ([0xa0, 0x10, 0x20], [0x12, 0x34, 0x56]));
    h.eval("(delete-all-overlays)");
}

/// `redisplay' inside a command settles each window's start and end as
/// the next layout will, so Lisp that asks after it (`sit-for', then
/// `window-start' and `window-end', as isearch's lazy highlighting does)
/// sees the display the command will leave; the layout keeps them.
#[test]
fn redisplay_settles_the_start_and_end_the_next_layout_shows() {
    let mut h = hosted();
    h.eval("(progn (erase-buffer) (kill-all-local-variables) (dotimes (i 200) (insert (format \"line %d\\n\" i))) (goto-char 1) (set-window-start nil 1))");
    h.paint();
    h.eval("(goto-char (- (point-max) 300))");
    assert_eq!(h.eval("(window-start)"), "1", "NOT_BEFORE_REDISPLAY");
    // Nothing under `inhibit-redisplay', as GNU's.
    let end_before = h.eval("(window-end)");
    assert_eq!(h.eval("(let ((inhibit-redisplay t)) (list (redisplay) (window-start) (window-end)))"), format!("(t 1 {end_before})"), "INHIBITED");
    assert_eq!(h.eval("(redisplay)"), "t");
    let (start, end) = (h.eval("(window-start)"), h.eval("(window-end)"));
    assert_ne!(start, "1", "REDISPLAY_SCROLLS_TO_POINT");
    assert_eq!(end, h.eval("(window-end nil t)"), "THE_END_IS_THE_NEW_DISPLAY_S");
    assert_eq!(h.eval("(and (pos-visible-in-window-p (point)) t)"), "t");
    h.paint();
    assert_eq!((h.eval("(window-start)"), h.eval("(window-end)")), (start, end), "THE_LAYOUT_KEEPS_THEM");
}

/// A package's `make-display-table' leaves `standard-display-table' an
/// empty table; vertical motion (next-line) still runs on the host's
/// layout rather than refusing.
#[test]
fn an_empty_standard_display_table_leaves_motion_to_the_host() {
    let mut h = hosted();
    // disp-table.el's display tables, which this VM has not loaded.
    h.eval("(put 'display-table 'char-table-extra-slots 18)");
    h.eval("(progn (erase-buffer) (insert \"ab\\ncd\\n\") (goto-char 1) (set-window-start nil 1))");
    assert_eq!(h.eval("(let ((standard-display-table (make-char-table 'display-table))) (list (vertical-motion 1) (point)))"), "(1 4)");
}

/// What the host does not lay out as GNU displays it answers as the
/// host paints it, as its plain twin does.
#[test]
fn displayed_window_answers_what_the_host_paints() {
    let mut h = hosted();
    h.eval("(put 'display-table 'char-table-extra-slots 18)");
    for (unlike, twin) in [
        ("(setq line-prefix \"> \") (insert \"abc\")".to_owned(), "(insert \"abc\")".to_owned()),
        ("(insert \"a\" (propertize \" \" 'display '(space :width 2 :height 2)) \"c\")".into(), "(insert \"a\" (propertize \" \" 'display '(space :width 2)) \"c\")".into()),
        // The host draws a display table's continuation and truncation
        // glyphs that are characters, in the default face, not a
        // glyph code's own face.
        ("(setq buffer-display-table (make-char-table 'display-table)) (set-char-table-extra-slot buffer-display-table 1 (logior ?| (ash 1 22))) (insert \"abc\")".into(),
         "(setq buffer-display-table (make-char-table 'display-table)) (set-char-table-extra-slot buffer-display-table 1 ?|) (insert \"abc\")".into()),
    ] {
        for (form, unlike_gnu) in [(unlike.as_str(), true), (twin.as_str(), false)] {
            // Hosted since setup's paint.
            h.eval(&format!("(progn (erase-buffer) (delete-all-overlays) (kill-all-local-variables) {form} (goto-char 1) (set-window-start nil 1))"));
            for call in ["(window-text-pixel-size)", "(posn-at-point 2)", "(pos-visible-in-window-p 2)", "(window-end nil t)"] {
                let answer = h.eval(&format!("(condition-case e {call} (error (car (cdr e))))"));
                assert!(!answer.starts_with('"'), "{form} {call}: {answer}");
            }
            // Motion, and recentering and scrolling built on it.
            assert_eq!(h.eval("(progn (goto-char 1) (list (vertical-motion 0) (point)))"), "(0 1)", "{form}");
            assert!(h.eval("(condition-case e (progn (recenter) 'ok) (error e))") == "ok", "{form}: recenter");
            // Near the end, a line scroll still advances the start.
            if unlike_gnu {
                assert_eq!(h.eval("(progn (goto-char (point-max)) (insert \"\\n2\\n3\\n4\") (goto-char (point-max)) (set-window-start nil 1) (scroll-up 1) (window-start))"),
                           h.eval("(save-excursion (goto-char 1) (vertical-motion 1) (point))"), "{form}: scroll-up near the end");
            }
            for scroll in ["(scroll-up 1)", "(scroll-down 1)", "(move-to-window-line nil)", "(line-pixel-height)"] {
                assert_eq!(h.eval(&format!("(condition-case e (progn {scroll} 'ok) ((beginning-of-buffer end-of-buffer) 'ok) (error e))")), "ok", "{form}: {scroll}");
            }
        }
    }
}
