//! Cursor motion, scrolling and window position queries.
use super::*;

/// Goal overshoot on a continued or word-wrapped row lands on that row's
/// last character, never on the next row's first.
#[test]
fn goal_past_continued_or_word_wrapped_row_stays_on_that_row() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (setq truncate-lines nil truncate-partial-width-windows nil word-wrap t)
          (insert "the quick brown fox jumps over the lazy dog\n") (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    // Row 0 is "the quick brown fox jumps " (word-wrapped before "over").
    let row1 = h.eval("(save-excursion (goto-char 1) (vertical-motion 1) (point))").parse::<i64>().unwrap();
    assert!(row1 > 1 && row1 < 44, "word-wrapped into two rows: row1={row1}");
    // C-e / end-of-visual-line on Row 0 stays at Row 0's last char, not Row 1's first.
    assert_eq!(h.eval("(progn (goto-char 1) (vertical-motion (cons (window-body-width) 0)) (point))"), format!("{}", row1 - 1));
    // C-p from past Row 0's end on Row 1 moves up onto Row 0's last char.
    assert_eq!(h.eval(&format!("(progn (goto-char {row1}) (vertical-motion '(28.0 . -1)) (point))")), format!("{}", row1 - 1));
    // Clicking in the empty space right of Row 0 lands on Row 0's last char.
    let click_x = h.eval("(- (window-body-width nil t) 1)");
    assert_eq!(h.eval(&format!("(nth 1 (posn-at-x-y {click_x} 0))")), format!("{}", row1 - 1));
    // Plain character-wrapped row (including a multibyte last char) also stays on Row 0.
    let cols = h.eval("(window-body-width)").parse::<usize>().unwrap();
    h.eval(&format!(r#"(progn (erase-buffer) (setq truncate-lines nil truncate-partial-width-windows nil word-wrap nil)
          (insert (make-string {} ?a) "λ" (make-string 20 ?b) "\nshort\n") (goto-char 1) (set-window-start nil 1))"#, cols - 1));
    h.paint();
    let char_row1 = h.eval("(save-excursion (goto-char 1) (vertical-motion 1) (point))").parse::<i64>().unwrap();
    assert_eq!(h.eval("(progn (goto-char 1) (vertical-motion '(200 . 0)) (point))"), format!("{}", char_row1 - 1));
    // A non-continued row still lands on its newline.
    assert_eq!(h.eval("(progn (goto-char (- (point-max) 6)) (vertical-motion '(200 . 0)) (point))"),
               h.eval("(- (point-max) 1)"));
}

/// Goal past a truncated row's right edge stops at the first truncated
/// character, never jumping to the end of the line.
#[test]
fn goal_past_truncated_row_stops_at_first_truncated_char() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (setq truncate-lines t auto-hscroll-mode nil)
          (insert (make-string 200 ?a) "\n") (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    // `window-body-width' counts usable text columns (leaving one column for '$'),
    // so positions 1..=cols fit and pos (cols + 1) is the first truncated char.
    let edge = h.eval("(window-body-width)").parse::<i64>().unwrap() + 1;
    assert_eq!(h.eval("(progn (goto-char 1) (vertical-motion '(200 . 0)) (point))"), format!("{edge}"));
    // With a right fringe, clicking on the right fringe stops at the first truncated char
    // (and returns a valid posn with positive cursor dimensions, not EOL with 0x0).
    h.eval("(set-window-fringes nil 10 10)");
    h.paint();
    let fringe_edge = h.eval("(window-body-width)").parse::<i64>().unwrap() + 1;
    let fringe_x = h.eval("(window-body-width nil t)");
    assert_eq!(h.eval("(progn (goto-char 1) (vertical-motion '(200 . 0)) (point))"), format!("{fringe_edge}"));
    let fringe_posn = h.eval(&format!("(let ((p (posn-at-x-y {fringe_x} 0))) (list (nth 5 p) (> (car (nth 9 p)) 0) (> (cdr (nth 9 p)) 0)))"));
    assert_eq!(fringe_posn, format!("({fringe_edge} t t)"));
}

/// `display-line-numbers` never makes `vertical-motion` or
/// `line-number-display-width` error, and never shifts a column across a
/// digit-count boundary.
#[test]
fn display_line_numbers_motion_never_errors_or_shifts_across_digits() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (dotimes (_ 120) (insert "0123456789\n")) (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    // Unsupported line-number settings must not error in line-number-display-width or vertical-motion.
    for setup in [
        "(setq display-line-numbers 'visual)",
        "(setq display-line-numbers t display-line-numbers-offset 5)",
        "(setq display-line-numbers t display-line-numbers-widen t)",
        "(setq display-line-numbers t) (internal-set-lisp-face-attribute 'line-number :height 200 nil)",
    ] {
        h.eval(&format!("(progn (kill-all-local-variables) (setq truncate-lines t) (internal-set-lisp-face-attribute 'line-number :height 'unspecified nil) {setup})"));
        h.paint();
        assert_eq!(h.eval("(progn (goto-char 1) (list (line-number-display-width t) (vertical-motion '(5 . 1)) (- (point) (line-beginning-position))))"),
                   "(0 1 5)", "{setup}");
    }
    // Across the 2-digit / 3-digit boundary: window-start at line 70 (2 digits in a 20-line window),
    // target at line 85 (where Span::Lines from line 85 sizes 3 digits).
    h.eval(r"(progn (kill-all-local-variables) (setq truncate-lines t display-line-numbers t)
          (internal-set-lisp-face-attribute 'line-number :height 'unspecified nil)
          (goto-char (+ 1 (* 69 11))) (set-window-start nil (point)))");
    h.paint();
    assert_eq!(h.eval("(progn (goto-char (+ 1 (* 69 11) 5)) (vertical-motion '(5.0 . 15)) (- (point) (line-beginning-position)))"), "5");
    assert_eq!(h.eval("(progn (vertical-motion '(5.0 . -15)) (- (point) (line-beginning-position)))"), "5");
}

/// Positions scrolled off the left edge of a horizontally scrolled window
/// are not visible (`posn-at-point' and `pos-visible-in-window-p' are nil),
/// on both ordinary and cut long lines.
#[test]
fn positions_scrolled_off_left_edge_are_not_visible() {
    let mut h = hosted();
    for len in [200, 2000] {
        h.eval(&format!(r#"(progn (erase-buffer) (kill-all-local-variables)
              (setq truncate-lines t auto-hscroll-mode nil)
              (insert (make-string {len} ?x) "\n") (goto-char 1) (set-window-start nil 1)
              (set-window-hscroll nil 50))"#));
        h.paint();
        assert_eq!(h.eval("(list (posn-at-point 5) (pos-visible-in-window-p 5 nil t))"), "(nil nil)", "len={len} non-point");
        assert_eq!(h.eval("(progn (goto-char 5) (list (posn-at-point) (pos-visible-in-window-p 5) (< (car (pos-visible-in-window-p 5 nil t)) 0)))"), "(nil t t)", "len={len} point");
        assert_eq!(h.eval("(list (and (posn-at-point 55) t) (and (pos-visible-in-window-p 55 nil t) t))"), "(t t)", "len={len} visible");
    }
}

/// Clicking a short or empty line in a horizontally scrolled window while
/// point is on another line still reports that row's real row, col, dy and
/// glyph dimensions, while `posn-at-point' and `pos-visible-in-window-p'
/// stay nil for left-hidden non-point positions.
#[test]
fn posn_at_x_y_on_short_line_under_hscroll_keeps_row_and_size() {
    let mut h = hosted();
    for len in [200, 2000] {
        h.eval(&format!(r#"(progn (erase-buffer) (kill-all-local-variables)
              (setq truncate-lines t auto-hscroll-mode nil)
              (insert (make-string {len} ?x) "\na\n\nc\nd\n")
              (goto-char 150) (set-window-start nil 1) (set-window-hscroll nil 50))"#));
        h.paint();
        let short_nl = len + 6;
        let empty_nl = len + 4;
        let short_click = h.eval("(let ((p (posn-at-x-y 100 (+ 2 (* 3 (frame-char-height)))))) (list (nth 1 p) (nth 6 p) (nth 8 p) (> (car (nth 9 p)) 0) (> (cdr (nth 9 p)) 0)))");
        assert_eq!(short_click, format!("({short_nl} (1 . 3) (100 . 2) t t)"), "len={len} short line");
        let empty_click = h.eval("(let ((p (posn-at-x-y 100 (+ 3 (* 2 (frame-char-height)))))) (list (nth 1 p) (nth 6 p) (nth 8 p) (> (car (nth 9 p)) 0) (> (cdr (nth 9 p)) 0)))");
        assert_eq!(empty_click, format!("({empty_nl} (0 . 2) (100 . 3) t t)"), "len={len} empty line");
        assert_eq!(h.eval(&format!("(list (posn-at-point {short_nl}) (pos-visible-in-window-p {short_nl} nil t))")), "(nil nil)", "len={len} non-point left-hidden");
        assert_eq!(h.eval(&format!("(progn (goto-char {short_nl}) (list (posn-at-point) (pos-visible-in-window-p {short_nl}) (< (car (pos-visible-in-window-p {short_nl} nil t)) 0)))")), "(nil t t)", "len={len} point left-hidden");
    }
}

/// Clicking the line-number gutter or left fringe of a horizontally
/// scrolled window lands on the row's first visible character with real
/// row, col and dimensions, never off-screen to the left.
#[test]
fn posn_at_x_y_on_gutter_or_left_fringe_under_hscroll_lands_on_first_visible_char() {
    let mut h = hosted();
    h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
    assert!(h.vm.open_display());
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (setq truncate-lines t auto-hscroll-mode nil display-line-numbers t)
          (dotimes (_ 10) (insert (make-string 200 ?a) "\n"))
          (set-window-fringes nil 10 10)
          (goto-char 60) (set-window-start nil 1) (set-window-hscroll nil 50))"#);
    h.paint();
    // Row 5 (line 6) starts at 1 + 5 * 201 = 1006; hscroll 50 puts col 50 at 1056.
    let expected = 1 + 5 * 201 + 50;
    let gutter = h.eval("(let ((p (posn-at-x-y 10 (+ 2 (* 5 (frame-char-height)))))) (list (nth 1 p) (nth 6 p) (> (car (nth 9 p)) 0) (> (cdr (nth 9 p)) 0)))");
    assert_eq!(gutter, format!("({expected} (50 . 5) t t)"), "line-number gutter click");
    let fringe = h.eval("(let ((p (posn-at-x-y 2 (+ 2 (* 5 (frame-char-height))) nil t))) (list (nth 1 p) (nth 5 p) (cdr (nth 6 p)) (> (car (nth 9 p)) 0) (> (cdr (nth 9 p)) 0)))");
    assert_eq!(fringe, format!("(left-fringe {expected} 5 t t)"), "left-fringe click");
}

/// A window starting on invisible text (folded Org heading) still shows
/// `(window-start)` as visible at `(0 . 0)`.
#[test]
fn window_start_on_invisible_text_is_visible() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (insert (propertize "**" 'invisible t) " Heading\n")
          (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    assert_eq!(h.eval("(list (pos-visible-in-window-p 1) (pos-visible-in-window-p 1 nil t))"), "(t (0 0))");
    assert_eq!(h.eval("(let ((p (posn-at-point 1))) (list (nth 1 p) (nth 2 p)))"), "(1 (0 . 0))");
}

/// Queries mirror unibyte buffers before reading, both for the window's
/// buffer (`pos-visible-in-window-p', `posn-at-point') and another buffer
/// (`vertical-motion', `buffer-text-pixel-size').
#[test]
fn unibyte_buffer_queries_mirror_before_reading() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (set-buffer-multibyte nil)
          (insert "bytes\nline") (goto-char 1) (set-window-start nil 1))"#);
    assert_eq!(h.eval("(list (pos-visible-in-window-p 3) (and (posn-at-point 3) t))"), "(t t)");
    // Another unmirrored unibyte buffer (buffer != window's buffer).
    assert_eq!(h.eval(r#"(let ((u (get-buffer-create "uni-other")))
          (with-current-buffer u (erase-buffer) (set-buffer-multibyte nil) (insert "ab\ncd\n") (goto-char 1)
            (list (vertical-motion 1) (point) (> (cdr (buffer-text-pixel-size u)) 0))))"#), "(1 4 t)");
}

/// `window-text-pixel-size` clamps its width cap at 0 when a zero-width
/// window has no right fringe.
#[test]
fn window_text_pixel_size_clamps_negative_width_at_zero() {
    let mut h = hosted();
    let half = h.width / 4;
    h.eval(&format!(r#"(progn (erase-buffer) (kill-all-local-variables) (insert "abc\n")
          (goto-char 1) (set-window-start nil 1) (set-window-fringes nil 0 0)
          (set-window-margins nil 20 0) (set-window-new-pixel nil {half})
          (split-window-internal nil {half} t 0.5))"#));
    assert_eq!(h.eval("(window-text-pixel-size)"), "(0 . 0)");
}

/// `cut_span` polls quit in its line loop so C-g interrupts a long
/// truncated buffer.
#[test]
fn cut_span_polls_quit_in_its_loop() {
    struct QuittingHost { host: Host, signal: std::sync::Arc<romacs_vm::QuitSignal>, calls: Rc<std::cell::Cell<usize>> }
    impl romacs_vm::LayoutHost for QuittingHost {
        fn measure(&mut self, input: &romacs_layout_input::MeasureInput, columns: &dyn romacs_layout_input::Columns) -> Result<romacs_layout_input::Measured, String> {
            self.host.measure(input, columns)
        }
        fn lay_out(&mut self, frame: &romacs_layout_input::FrameSnapshot, columns: &dyn romacs_layout_input::Columns) -> Result<Vec<romacs_vm::WindowEnd>, String> {
            let n = self.calls.get() + 1;
            self.calls.set(n);
            if n == 1 { self.signal.interrupt(); }
            self.host.lay_out(frame, columns)
        }
        fn query(&mut self, view: &dyn romacs_layout_input::TextView, ctx: &romacs_layout_input::WindowCtx<'_>, columns: &dyn romacs_layout_input::Columns, query: romacs_layout_input::Query) -> Result<romacs_layout_input::Reply, String> {
            let n = self.calls.get() + 1;
            self.calls.set(n);
            if n == 1 { self.signal.interrupt(); }
            self.host.query(view, ctx, columns, query)
        }
    }
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (dotimes (_ 20) (insert (make-string 1000 ?x) "\n")) (goto-char 1) (set-window-start nil 1))"#);
    let calls = Rc::new(std::cell::Cell::new(0));
    let signal = h.vm.quit_signal();
    h.vm.set_layout_host(Some(Box::new(QuittingHost { host: Host { engine: h.engine.clone() }, signal, calls: calls.clone() })));
    h.vm.enter_busy();
    let result = h.vm.eval_source("(condition-case nil (window-text-pixel-size) (quit 'quitted))").unwrap().display().unwrap();
    h.vm.leave_busy();
    assert_eq!(result, "quitted");
    assert!(calls.get() < 5, "cut_span did not poll quit: {} calls", calls.get());
}

/// `cut_rows` uses `row_floor_of` for zoomed-out rows, `cut_span` bounds
/// width by `Y-LIMIT`, and keeps the trailing row for `IGNORE-LINE-AT-END`.
#[test]
fn cut_rows_and_cut_span_zoom_ylimit_and_ignore_end() {
    let mut h = hosted();
    // 1. Zoomed-out rows (`row_floor_of` < frame line height): bottom visible row must report visible.
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (set (make-local-variable 'face-remapping-alist) '((default (:height 0.5))))
          (insert (make-string 1000 ?x) "\n")
          (dotimes (i 40) (insert (format "r%02d\n" i)))
          (goto-char 1) (set-window-start nil 1))"#);
    let paint = h.paint();
    let frame_rows = (paint.window_height / h.eval("(frame-char-height)").parse::<u32>().unwrap()) as usize;
    assert!(paint.rows.len() > frame_rows + 2, "zoomed-out text shows more rows than frame lines: {} vs {frame_rows}", paint.rows.len());
    // Pick a row strictly beyond frame_rows that is still fully inside the window body.
    let deep_row = frame_rows + 2;
    assert!(paint.rows[deep_row].y + paint.rows[deep_row].height <= px::of(paint.window_height));
    let pos = 1002 + (deep_row - 1) * 4;
    assert_eq!(h.eval(&format!("(pos-visible-in-window-p {pos})")), "t", "zoomed-out row {deep_row} at pos {pos}");

    // 2. Y-LIMIT bounds the layout's height so a wide line below Y-LIMIT does not leak into width
    // (both with a long line beyond Y-LIMIT and inside cut_span's own bounded chunk).
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (dotimes (i 20) (insert (if (= i 9) (make-string 60 ?w) "abcde") "\n"))
          (insert (make-string 1000 ?x) "\n") (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    let line_h = h.eval("(frame-char-height)").parse::<i64>().unwrap();
    let col_w = h.eval("(frame-char-width)").parse::<i64>().unwrap();
    assert_eq!(h.eval(&format!("(window-text-pixel-size nil 1 (point-max) nil {})", 5 * line_h)),
               format!("({} . {})", 5 * col_w, 5 * line_h));
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (insert (propertize "ab\n" 'face 'hosted-big) "abcde\n" (make-string 60 ?w) "\n" (make-string 1000 ?x) "\n")
          (goto-char 1) (set-window-start nil 1))"#);
    assert_eq!(h.eval(&format!("(car (window-text-pixel-size nil 1 (point-max) nil {}))", 2 * line_h)),
               h.eval(&format!("(car (window-text-pixel-size nil 1 10 nil {}))", 2 * line_h)));

    // 3. IGNORE-LINE-AT-END keeps the trailing row at `to` (both after a short line and after a long line).
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines t)
          (insert (make-string 1000 ?x) "\nabc\ndef\n") (goto-char 1) (set-window-start nil 1))"#);
    assert_eq!(h.eval("(cdr (window-text-pixel-size nil 1 1006 nil nil nil t))"), format!("{}", 2 * line_h));
    assert_eq!(h.eval("(cdr (window-text-pixel-size nil 1 1002 nil nil nil t))"), format!("{line_h}"));
}

/// `posn-at-point` and `posn-at-x-y` carry a `display` image spec (text
/// property or overlay) in slot 7 with glyph-relative object x/y in
/// slot 8, and a single-row `display` string as `(STRING . POS)` in
/// slot 4; clicks beside or below the glyph leave both nil.
#[test]
fn posn_carries_display_image_and_string_objects() {
    let mut h = hosted();
    h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
    assert!(h.vm.open_display());
    let svg = r#"(image :type svg :data "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='70'><rect width='40' height='70'/></svg>")"#;
    h.eval(&format!(r#"(progn (erase-buffer) (kill-all-local-variables)
          (insert "a" (propertize "pic" 'display '{svg}) "b\n"
                  "x" "ov" "y\n"
                  "m" (propertize "d" 'display "DISP") "n")
          (overlay-put (make-overlay 8 10) 'display '{svg})
          (goto-char 1) (set-window-start nil 1))"#));
    h.paint();
    // Text-property image at pos 2 ("pic"): posn-at-point and posn-at-x-y.
    let left: i64 = h.eval("(car (nth 2 (posn-at-point 2)))").parse().unwrap();
    let top: i64 = h.eval("(cdr (nth 2 (posn-at-point 2)))").parse().unwrap();
    assert_eq!(h.eval("(let ((p (posn-at-point 2))) (list (car (nth 7 p)) (nth 8 p) (nth 9 p)))"),
               "(image (0 . 0) (40 . 70))", "posn-at-point on text-property image");
    assert_eq!(h.eval(&format!("(let ((p (posn-at-x-y {} {}))) (list (eq (nth 7 p) (get-text-property 2 'display)) (nth 8 p) (nth 9 p)))", left + 13, top + 29)),
               "(t (13 . 29) (40 . 70))", "posn-at-x-y inside text-property image");
    assert_eq!(h.eval(&format!("(nth 7 (posn-at-x-y {} {}))", left + 40 + 3, top + 10)),
               "nil", "posn-at-x-y beside text-property image");
    // Overlay image at pos 8 ("ov").
    let ov_left: i64 = h.eval("(car (nth 2 (posn-at-point 8)))").parse().unwrap();
    let ov_top: i64 = h.eval("(cdr (nth 2 (posn-at-point 8)))").parse().unwrap();
    assert_eq!(h.eval(&format!("(let ((p (posn-at-x-y {} {}))) (list (car (nth 7 p)) (nth 8 p)))", ov_left + 7, ov_top + 11)),
               "(image (7 . 11))", "posn-at-x-y inside overlay image");
    // Display string "DISP" at pos 13 ("d"): posn-at-point and posn-at-x-y.
    let ds_left: i64 = h.eval("(car (nth 2 (posn-at-point 13)))").parse().unwrap();
    let ds_top: i64 = h.eval("(cdr (nth 2 (posn-at-point 13)))").parse().unwrap();
    let col_w: i64 = h.eval("(frame-char-width)").parse().unwrap();
    assert_eq!(h.eval("(nth 4 (posn-at-point 13))"), "(\"DISP\" . 0)", "posn-at-point on display string");
    assert_eq!(h.eval(&format!("(nth 4 (posn-at-x-y {} {}))", ds_left + 2 * col_w + 1, ds_top + 2)),
               "(\"DISP\" . 2)", "posn-at-x-y inside display string");
    assert_eq!(h.eval(&format!("(nth 4 (posn-at-x-y {} {}))", ds_left - 2, ds_top + 2)),
               "nil", "posn-at-x-y before display string");
    assert_eq!(h.eval(&format!("(list (nth 4 (posn-at-x-y {} {})) (nth 7 (posn-at-x-y {} {})))", ds_left + 2, ds_top + 100, left + 10, ds_top + 100)),
               "(nil nil)", "posn-at-x-y below last row");
}

#[test]
fn posn_at_xy_ignores_blank_strip_above_short_image() {
    let mut h = hosted();
    h.vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
    assert!(h.vm.open_display());
    let svg = r#"(image :type svg :data "<svg xmlns='http://www.w3.org/2000/svg' width='12' height='10'><rect width='12' height='10'/></svg>")"#;
    h.eval(&format!(r#"(progn (erase-buffer) (kill-all-local-variables)
          (insert (propertize "BIG" 'face 'hosted-big) (propertize "p" 'display '{svg}) "end\n")
          (goto-char 1) (set-window-start nil 1))"#));
    h.paint();
    let left: i64 = h.eval("(car (nth 2 (posn-at-point 4)))").parse().unwrap();
    let top: i64 = h.eval("(cdr (nth 2 (posn-at-point 4)))").parse().unwrap();
    assert!(top > 4, "short image should sit below row top: top={top}");
    assert_eq!(h.eval(&format!("(nth 7 (posn-at-x-y {} {}))", left + 5, 1)), "nil", "click above short image");
    assert_eq!(h.eval(&format!("(car (nth 7 (posn-at-x-y {} {})))", left + 5, top + 5)), "image", "click inside short image");
}

#[test]
fn window_start_mid_row_anchors_visible_posn_and_motion() {
    let mut h = hosted();
    // Wrapped line: 200 chars -> set window-start mid-row at pos 15.
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines nil)
          (insert (make-string 200 ?a) "\n") (set-window-start nil 15) (goto-char 15))"#);
    h.paint();
    assert_eq!(h.eval("(pos-visible-in-window-p 15 nil t)"), "(0 0)");
    assert_eq!(h.eval("(nth 6 (posn-at-point 15))"), "(0 . 0)");
    assert_eq!(h.eval("(nth 1 (posn-at-x-y 0 0))"), "15");
    // Truncated line: mid-line window-start anchors (vertical-motion 0).
    h.eval("(progn (setq truncate-lines t) (set-window-start nil 15) (goto-char 30) (vertical-motion 0))");
    assert_eq!(h.eval("(point)"), "15");
}

#[test]
fn just_visible_keeps_start_across_invisible_fold_taller_than_window() {
    let mut h = hosted();
    // Noforce start + non-zero vscroll reaches `shown_just_visible`.
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (insert "header\n")
          (let ((s (point)))
            (dotimes (i 50) (insert (format "hidden %d\n" i)))
            (put-text-property s (point) 'invisible t))
          (insert "after fold\n")
          (set-window-start nil 1 t)
          (set-window-vscroll nil 1)
          (goto-char (1- (point-max))))"#);
    h.paint();
    assert_eq!(h.eval("(window-start)"), "1");
    assert_eq!(h.eval("(pos-visible-in-window-p (point))"), "t");
    // `to == point` with a 2-line fold: the first pass stops at `point`
    // (wanted = rows_held(body + vscroll) + 1 = R + 2 newlines: R visible +
    // 2 invisible), leaving a trailing `\n` whose phantom empty row sits on
    // the bottom visible row (`y + h == body`), where `point`'s real line fits.
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (let ((rows (/ (window-body-height nil t) (frame-char-height))))
            (insert "header\n")
            (let ((s (point)))
              (insert "hidden 0\nhidden 1\n")
              (put-text-property s (point) 'invisible t))
            (dotimes (i (1- rows)) (insert (format "row %d\n" i)))
            (let ((target (point)))
              (insert "target\nafter\n")
              (set-window-start nil 1 t)
              (set-window-vscroll nil 1)
              (goto-char target))))"#);
    h.paint();
    assert_eq!(h.eval("(window-start)"), "1");
    assert_eq!(h.eval("(pos-visible-in-window-p (point))"), "t");
}

#[test]
fn scroll_preserve_utf8_line_numbers_and_offscreen() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq scroll-preserve-screen-position t display-line-numbers t)
          (dotimes (i 160) (insert (propertize (format "L%03d café naïve résumé αβγδ 0123456789\n" i) 'face 'bold)))
          (goto-char 1) (forward-line 4) (forward-char 8) (set-window-start nil 1))"#);
    h.paint();
    assert_eq!(h.eval("(let ((c0 (- (point) (line-beginning-position)))) (scroll-up) (let ((c1 (- (point) (line-beginning-position)))) (scroll-down) (list c0 c1 (- (point) (line-beginning-position)))))"), "(8 8 8)");
    h.eval("(progn (goto-char 1) (set-window-start nil 5000 t))");
    assert_eq!(h.eval("(progn (scroll-up) (> (window-start) 1))"), "t");
}

#[test]
fn window_scroll_functions_fires_once_across_redisplay_and_paint() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (unless (fboundp 'run-hook-with-args) (fset 'run-hook-with-args (lambda (h &rest a) (mapc (lambda (f) (apply f a)) (symbol-value h)))))
          (dotimes (i 120) (insert (format "line %d\n" i))) (goto-char 1) (set-window-start nil 1)
          (defvar wsf-log nil) (setq wsf-log nil window-scroll-functions (list (lambda (_w s) (push s wsf-log)))))"#);
    h.paint();
    h.eval("(progn (setq wsf-log nil) (goto-char (point-max)) (redisplay))");
    let a = h.eval("(length wsf-log)");
    h.paint();
    assert_eq!((a.as_str(), h.eval("(length wsf-log)").as_str()), ("1", "1"), "redisplay + paint");
    h.eval("(progn (goto-char 1) (set-window-start nil 1))");
    h.paint();
    h.eval("(progn (setq wsf-log nil) (scroll-up 5) (redisplay))");
    let b = h.eval("(length wsf-log)");
    h.paint();
    assert_eq!((b.as_str(), h.eval("(length wsf-log)").as_str()), ("1", "1"), "explicit scroll + redisplay");
}

#[test]
fn window_scroll_functions_error_and_reentry() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (unless (fboundp 'run-hook-with-args) (fset 'run-hook-with-args (lambda (h &rest a) (mapc (lambda (f) (apply f a)) (symbol-value h)))))
          (dotimes (i 120) (insert (format "line %d\n" i))) (goto-char 1) (set-window-start nil 1)
          (defvar wsf-calls 0))"#);
    h.paint();
    h.eval(r#"(progn (setq wsf-calls 0 window-scroll-functions (list (lambda (_w _s) (setq wsf-calls (1+ wsf-calls)) (error "boom"))))
          (goto-char (point-max)))"#);
    assert_eq!(h.eval("(list (redisplay) wsf-calls)"), "(t 1)", "hook error must not abort redisplay");
    h.eval("(progn (setq window-scroll-functions nil) (goto-char 1) (set-window-start nil 1))");
    h.paint();
    h.eval("(progn (setq wsf-calls 0 window-scroll-functions \
            (list (lambda (w s) (setq wsf-calls (1+ wsf-calls)) (set-window-start w (max 1 (1- s))) (redisplay)))) \
          (goto-char (point-max)))");
    assert_eq!(h.eval("(list (redisplay) wsf-calls)"), "(t 1)", "hook calling redisplay must not recurse");
    h.eval("(progn (setq window-scroll-functions nil) (goto-char 1) (set-window-start nil 1))");
    h.paint();
    h.eval("(progn (setq wsf-calls 0 window-scroll-functions \
            (list (lambda (w s) (setq wsf-calls (1+ wsf-calls)) (set-window-start w (max 1 (1- s))) (redisplay)))) \
          (goto-char (point-max)))");
    h.paint();
    assert_eq!(h.eval("wsf-calls"), "1", "paint scroll hook calling redisplay must not recurse");
}

/// Text faces and overlay faces read as the query asks (L3-3) answer as
/// the copied text does: every motion, visibility and position query
/// over text in taller, shorter, proportional, bold and colour faces,
/// as text properties, face lists and overlays, with the region shown,
/// matches the same queries once an overlay sends the window to
/// `ShownText`; the plain view copies nothing, and makes a face it met
/// for the first time once; a face overlay that comes to hide text
/// sends the window back to `ShownText`.
#[test]
fn read_time_faces_answer_as_the_copied_text_does() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines nil) (delete-other-windows-internal)
          (dotimes (i 90)
            (insert (propertize (format "w%d " i) 'face (nth (% i 7) '(hosted-big bold hosted-small hosted-sans font-lock-keyword-face (bold hosted-small) nil)))
                    (make-string (* 7 (% i 11)) ?x) "\n"))
          (dotimes (i 30) (overlay-put (make-overlay (+ 3 (* i 97)) (+ 9 (* i 97))) 'face (if (= (% i 2) 0) 'hosted-big 'italic)))
          (setq transient-mark-mode t) (goto-char 200) (set-mark 400) (goto-char 1) (set-window-start nil 1)
          (defun l3-probe ()
            (let (out)
              (dolist (p '(1 150 900 2000 3100))
                (goto-char p) (set-window-start nil 1)
                (push (list (vertical-motion 3) (point)) out)
                (goto-char p) (push (list (vertical-motion '(4 . -5)) (point)) out)
                (goto-char p) (recenter) (redisplay) (push (list (window-start) (window-end nil t)) out)
                (push (pos-visible-in-window-p p nil t) out)
                (push (nth 2 (posn-at-point p)) out)
                (goto-char p) (recenter 2) (redisplay) (push (window-start) out)
                (condition-case nil (scroll-up 4) (error nil)) (redisplay) (push (list (window-start) (point)) out))
              (nreverse out)))
          (defun l3-count (name) (or (nth 2 (assq name (romacs--host-calls))) 0)))"#);
    h.paint();
    let counts = |h: &mut Hosted| h.eval("(list (l3-count 'layout.shown-query) (l3-count 'layout.face-miss))");
    let before = counts(&mut h);
    let plain = h.eval("(l3-probe)");
    let cold = counts(&mut h);
    assert_eq!(h.eval("(l3-probe)"), plain, "a warm view answers as the cold one");
    assert_eq!(counts(&mut h), cold, "a warm view copies nothing and misses no face");
    let parse = |s: &str| s.trim_matches(|c| c == '(' || c == ')').split(' ').map(|n| n.parse::<u64>().unwrap()).collect::<Vec<_>>();
    let (before, cold) = (parse(&before), parse(&cold));
    assert_eq!(cold[0], before[0], "the plain view copied text");
    assert!(cold[1] > before[1], "a cold view met no face to make: {cold:?}");
    h.eval("(progn (setq l3-empty (make-overlay 1 2)) (overlay-put l3-empty 'before-string \"\"))");
    let shown = h.eval("(l3-probe)");
    assert!(parse(&counts(&mut h))[0] > cold[0], "the overlay did not send the window to ShownText");
    assert_eq!(plain, shown);
    // An overlay that came to hide text sends the window back.
    h.eval("(delete-overlay l3-empty)");
    let face_only = parse(&counts(&mut h));
    h.eval("(l3-probe)");
    assert_eq!(parse(&counts(&mut h))[0], face_only[0], "face overlays alone copied text");
    h.eval("(overlay-put (car (overlays-in 3 4)) 'invisible t)");
    h.eval("(l3-probe)");
    assert!(parse(&counts(&mut h))[0] > face_only[0], "an overlay made invisible stayed on the plain view");
}

/// On a cold table each round of a row-bounded query makes narrow
/// faces, so lines that wrapped fit a row, the next round reaches
/// further and meets faces no round met before; the reply waits for
/// every face, as `ShownText`'s does (motion's L3-3 review).
#[test]
fn a_cold_table_meeting_new_faces_each_round_answers_as_shown_text() {
    let mut h = hosted();
    h.eval(r##"(progn (erase-buffer) (kill-all-local-variables) (setq truncate-lines nil) (delete-other-windows-internal)
          (dotimes (i 600)
            (insert (propertize (concat (format "l%d " i) (make-string 140 ?x) "\n")
                                'face (list :height (+ 0.4 (* 0.03 (% i 5))) :foreground (format "#00%04x" i)))))
          (defun l3-count (name) (or (nth 2 (assq name (romacs--host-calls))) 0))
          (defun l3-probe () (goto-char 1) (list (vertical-motion 300) (point))))"##);
    let misses = |h: &mut Hosted| h.eval("(l3-count 'layout.face-miss)").parse::<u64>().unwrap();
    let before = misses(&mut h);
    let plain = h.eval("(l3-probe)");
    let rounds = misses(&mut h) - before;
    h.eval("(overlay-put (make-overlay 1 2) 'before-string \"\")");
    assert_eq!(plain, h.eval("(l3-probe)"), "the plain view answered unlike ShownText");
    assert!(rounds >= 5, "the query met its faces in {rounds} rounds, not 5 or more");
}

#[test]
fn non_plain_upward_jump_wrapped_boundary() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (kill-all-local-variables)
          (setq truncate-lines nil truncate-partial-width-windows nil scroll-conservatively 0 scroll-margin 0)
          (let ((rows (/ (window-body-height nil t) (frame-char-height))))
            (dotimes (i 15) (insert (format "pad %d\n" i)))
            (let ((wrap-start (point)))
              (insert (propertize (make-string 100 ?a) 'face 'bold) "\n")
              (dotimes (i (- rows 3)) (insert (format "mid %d\n" i)))
              (let ((ws (point))) (dotimes (i 30) (insert (format "tail %d\n" i))) (set-window-start nil ws t) (goto-char (+ wrap-start 20))))))"#);
    h.paint();
    let (ws, pt_line): (i64, i64) = (h.eval("(window-start)").parse().unwrap(), h.eval("(line-beginning-position)").parse().unwrap());
    assert!(ws < pt_line, "wrapped upward jump > body_rows must centre ({ws} vs {pt_line})");
}

/// C-n near the window's bottom in an Org buffer, over tall headings,
/// wrapped lines and folded subtrees, moves point on every key and
/// signals nothing.
#[test]
fn next_line_near_the_bottom_over_tall_and_wrapped_rows() {
    crate::evaluator::on_evaluator(|| {
        let mut vm = Vm::new();
        vm.set_frame_geometry(600, 410, 20, 10).unwrap();
        vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
        crate::test_home::private_home(&mut vm, "next-line-near-bottom");
        crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None).unwrap();
        let engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
        vm.set_layout_host(Some(Box::new(Host { engine })));
        vm.eval_source(r#"(progn (switch-to-buffer (get-buffer-create "notes.org"))
              (setq noninteractive nil truncate-partial-width-windows nil)
              (org-mode)
              (setq truncate-lines nil)
              (face-remap-add-relative 'org-level-1 :height 1.6)
              (insert "* A first heading long enough that it wraps onto a second screen row of this window, and on\n")
              (dotimes (i 40)
                (insert (format "* Heading %d\n" i) "A body line long enough to wrap " (make-string (* 9 (1+ (% i 5))) ?w) " onto the next screen rows\n"
                        "** Folded\nfolded body\nmore folded body\n"))
              (font-lock-ensure)
              (goto-char 1)
              (while (re-search-forward "^\\*\\* Folded" nil t) (org-fold-subtree t))
              (goto-char 1) (set-window-start nil 1))"#).unwrap();
        vm.display_apply_layout(&[]).unwrap();
        let point = |vm: &mut Vm| vm.eval_source("(point)").unwrap().display().unwrap().parse::<i64>().unwrap();
        let mut at = point(&mut vm);
        for _ in 0..60 {
            vm.set_host_input(Some(Box::new(Keys([14].into()))));
            let step = vm.host_command().unwrap();
            assert!(step.signal.is_none(), "{step:?}");
            let next = point(&mut vm);
            assert!(next > at, "C-n moved from {at} to {next}");
            at = next;
        }
        vm.set_host_input(None);
        assert_eq!(vm.eval_source("last-command").unwrap().display().unwrap(), "next-line");
    });
}
