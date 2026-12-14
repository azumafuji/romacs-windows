//! The VM's answers for a displayed window against the host's real
//! layout of it: every position's glyph and cursor, every row's width
//! and height, and the mode-line band, for text in several fonts,
//! sizes and widths. What the host does not lay out as GNU displays
//! it answers as the host paints it.
use super::*;
use romacs_display_protocol::{px, FrameGlyph, frame_glyphs::GlyphRowRole};
use romacs_vm::Vm;

mod elements;
mod fontification;
mod line_move;
mod motion;
mod rows;
mod scaling;
mod long_line;

struct Hosted { vm: Vm, engine: Rc<RefCell<romacs_layout::LayoutEngine>>, width: u32, height: u32 }

fn hosted() -> Hosted { hosted_with(None) }

fn hosted_with(size: Option<(u32, u32)>) -> Hosted { hosted_in(size, None) }

/// `hosted`, on a frame of SIZE pixels where given, else 60 columns by
/// 20 lines, its default face's font FAMILY's where given. Romacs's own
/// fonts are registered first, as the GUI registers them before its
/// first frame: Fontconfig's application fonts are the process's, so
/// no answer depends on whether a test before this one registered them.
fn hosted_in(size: Option<(u32, u32)>, family: Option<&str>) -> Hosted {
    static FONTS: std::sync::Once = std::sync::Once::new();
    FONTS.call_once(|| assert_eq!(crate::fonts::register_bundled_fonts(), Vec::<String>::new()));
    let engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
    let mut vm = Vm::new();
    crate::startup::initialize(&mut vm).unwrap();
    if let Some(family) = family {
        vm.eval_source(&format!("(internal-set-lisp-face-attribute 'default :family {family:?} (selected-frame))")).unwrap();
    }
    // As the GUI does after startup Lisp chose the default face.
    let (line, column) = romacs_layout::frame_metrics(&vm.display_default_face().unwrap()).unwrap();
    let (width, height) = size.unwrap_or((column * 60, line * 20));
    vm.set_frame_geometry(width, height, line, column).unwrap();
    vm.set_layout_host(Some(Box::new(Host { engine: engine.clone() })));
    vm.eval_source(r#"(progn
          (defface hosted-big '((t :height 280)) "Taller.")
          (defface hosted-small '((t :height 90)) "Shorter.")
          (defface hosted-sans '((t :family "Sans")) "Proportional.")
          (set-buffer (get-buffer-create "hosted")) (set-window-buffer nil (current-buffer))
          (setq romacs-display-check t))"#).unwrap();
    let mut hosted = Hosted { vm, engine, width, height };
    hosted.paint();
    hosted
}

/// The host's layout of the frame, the selected window's cursor and
/// that window's id and height.
struct Paint { glyphs: Vec<(char, f32, f32, f32, f32, GlyphRowRole)>, cursor: Option<Cursor>, window_width: u32, window_height: u32,
    rows: Vec<romacs_layout_input::Row> }

impl Hosted {
    fn eval(&mut self, source: &str) -> String {
        let probe = format!("(condition-case e {source} (error (list 'signal e)))");
        let value = self.vm.eval_source(&probe).unwrap_or_else(|e| panic!("{source}: {e}")).display().unwrap();
        assert!(!value.starts_with("(signal "), "{source}: {value}");
        value
    }
    fn paint(&mut self) -> Paint {
        let snapshot = self.vm.frame_snapshot(self.width, self.height).unwrap();
        // `romacs-display-check': each window the snapshot reused shows what a full build would.
        assert_eq!(self.eval("(cdr (assq 'check-mismatches (romacs--display-stats)))"), "0", "{:?}", self.vm.take_display_diagnostics());
        let window = &snapshot.windows[0];
        let (id, window_width, window_height) = (window.snapshot.id, window.snapshot.width, window.snapshot.height);
        let color = romacs_display_protocol::Color::from_pixel(0xff_ff_ff);
        let (frame, ends) = self.engine.borrow_mut().layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, Some((id, color))).unwrap();
        self.vm.display_apply_layout(&ends).unwrap();
        // A TAB's stretch stands for it as '\t'.
        let glyphs = frame.glyph_list().iter().filter_map(|g| match g {
            FrameGlyph::Char { window_id, char, x, y, width, height, row_role, .. } if window_id.get() == id.cast_signed() =>
                Some((*char, *x, *y, *width, *height, *row_role)),
            FrameGlyph::Stretch { window_id, x, y, width, height, row_role, .. } if window_id.get() == id.cast_signed() =>
                Some(('\t', *x, *y, *width, *height, *row_role)),
            _ => None,
        }).collect();
        let cursor = frame.window_cursors.iter().find(|c| c.window_id.get() == id.cast_signed()).map(|c| (c.x, c.y, c.width, c.height));
        let rows = ends.iter().find(|e| e.id == id).map(|e| e.rows.clone()).unwrap_or_default();
        Paint { glyphs, cursor, window_width, window_height, rows }
    }
}

/// Keys from a queue, with no host events.
struct Keys(std::collections::VecDeque<i64>);
impl romacs_vm::HostInput for Keys {
    fn input_pending(&mut self) -> bool { !self.0.is_empty() }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<romacs_vm::HostEvent, String> {
        Ok(self.0.pop_front().map_or(romacs_vm::HostEvent::Timeout, |c| romacs_vm::HostEvent::Key(romacs_vm::CommandEvent::Character(c))))
    }
    fn redisplay(&mut self, _: romacs_vm::HostFrame<'_>) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
}


fn cons(x: f32, y: f32) -> String { format!("({} . {})", px::truncate(x), px::truncate(y)) }

fn visible_at(x: f32, y: f32) -> String { format!("({} {})", px::truncate(x), px::truncate(y)) }

// Distinct rows can be adjacent coordinates. Require exact equality, including ±0.
fn same_row(a: f32, b: f32) -> bool {
    a.partial_cmp(&b) == Some(std::cmp::Ordering::Equal)
}

type Cursor = (f32, f32, f32, f32);

struct Position {
    pos: usize,
    ch: char,
    cursor: Option<Cursor>,
    glyph: bool,
}

fn continuation(ch: char) -> bool {
    matches!(ch, '\\' | '$' | '»' | '…')
}

/// Evaluate INSERT, which inserts the text under test (without `\\'
/// or `$', the continuation and truncation glyphs), add a sentinel
/// line, and compare the VM's answers with the host's layout, which
/// automatic hscrolling does not move as point goes along.
fn agree(h: &mut Hosted, insert: &str) {
    let text = h.eval(&format!("(progn (setq auto-hscroll-mode nil) (erase-buffer) {insert} (prog1 (buffer-string) (insert \"\\n#\") (goto-char 1) (set-window-start nil 1)))"));
    let text: String = h.vm.eval_source(&format!("(substring-no-properties {text})")).unwrap().display().unwrap();
    let text: String = serde_json::from_str(&text).unwrap();
    assert!(!text.contains(['\\', '$', '»', '…']), "{text:?}");
    let paint = h.paint();
    let last_visible = px::of(paint.window_width) - h.eval("(frame-char-width)").parse::<f32>().unwrap();
    let at = positions(h, &text, &paint);
    let mixed = text.chars().any(|c| c >= '\u{2e80}');
    check_positions(h, &text, &at, mixed);
    // Cursors say where rows are only on rows of one ascent.
    if !mixed { check_lines(h, &text, &at, &paint, last_visible); }
}

fn positions(h: &mut Hosted, text: &str, paint: &Paint) -> Vec<Position> {
    let mut painted = paint.glyphs.iter()
        .filter(|g| g.5 == GlyphRowRole::Text && !continuation(g.0)).peekable();
    // Each position's cursor, if the host shows it, and the painted
    // glyph of each character.
    let (mut at, mut previous) = (vec![], None);
    for (index, ch) in text.chars().chain("\n#".chars()).enumerate() {
        let pos = index + 1;
        h.eval(&format!("(goto-char {pos})"));
        // Past a truncation the cursor stays where the row's last
        // glyph ends (GNU's glyph_after): that position is not shown.
        let painted_cursor = h.paint().cursor;
        let cursor = painted_cursor.filter(|c| previous.is_none_or(|p: Cursor| (p.0, p.1) != (c.0, c.1)));
        previous = painted_cursor;
        let glyph = match cursor {
            Some((x, y, ..)) if ch != '\n' => painted.next_if(|g| (g.1, g.2) == (x, y)),
            _ => None,
        };
        if let Some(g) = glyph { assert_eq!(g.0, ch, "{text:?}: glyph {pos}"); }
        at.push(Position { pos, ch, cursor, glyph: glyph.is_some() });
    }
    assert!(painted.next().is_none(), "{text:?}: every painted glyph is a character's");
    at
}

fn check_positions(h: &mut Hosted, text: &str, at: &[Position], mixed: bool) {
    let mut rows: Vec<f32> = at.iter().filter_map(|a| a.cursor.map(|c| c.1)).collect();
    rows.sort_by(f32::total_cmp);
    rows.dedup();
    for (index, &Position { pos, ch, cursor, glyph }) in at.iter().enumerate() {
        let posn = h.eval(&format!("(let ((p (posn-at-point {pos}))) (list (eq (car p) (selected-window)) (cdr p)))"));
        let visible = h.eval(&format!("(pos-visible-in-window-p {pos} nil t)"));
        // Past a truncation glyph the host shows nothing; GNU's
        // iterator still places the position (not compared).
        let Some((x, y, cursor_width, cursor_height)) = cursor else { continue };
        // On a row of fonts of several ascents the cursor sits on its
        // glyph and pos_visible_p reads the last glyph produced: those
        // answers are GNU's in fallback_rows_live.py.
        if mixed {
            assert!(visible.starts_with(&format!("({} ", px::truncate(x))), "{text:?}: visible {pos}: {visible}");
            continue;
        }
        assert_eq!(visible, visible_at(x, y), "{text:?}: visible {pos}");
        // A truncated row's last character is under its `$'.
        if !glyph && ch != '\n' { continue; }
        // Its size is the painted cursor's (GNU: the glyph's).
        let row = rows.iter().position(|&r| same_row(r, y)).unwrap();
        let col = at[..index].iter().filter(|a| a.cursor.is_some_and(|c| same_row(c.1, y))).count();
        let want = format!("(t ({pos} {} 0 nil {pos} ({col} . {row}) nil (0 . 0) {}))", cons(x, y), cons(cursor_width, cursor_height));
        assert_eq!(posn, want, "{text:?}: posn-at-point {pos} {ch:?}");
    }
}

fn check_lines(h: &mut Hosted, text: &str, at: &[Position], paint: &Paint, last_visible: f32) {
    let end = text.chars().count() + 1;
    // A line is as wide as its newline's x, its widest row's glyphs when
    // continued (GNU: the last visible x under word-wrap too), or the
    // last visible x when truncated, and as tall as the next line's y
    // less its own.
    let y_at = |pos: usize| at[pos - 1].cursor.unwrap().1;
    let (mut start, mut widest) = (1, 0.0f32);
    for &Position { pos, cursor, .. } in at.iter().filter(|a| a.ch == '\n') {
        let (x, y) = cursor.map_or((0.0, f32::NAN), |c| (c.0, c.1));
        let truncated = at[start - 1..pos].iter().any(|a| a.cursor.is_none() || !a.glyph && a.ch != '\n');
        let pen = || paint.glyphs.iter().filter(|g| g.5 == GlyphRowRole::Text && !continuation(g.0) && (y_at(start)..=y).contains(&g.2)).map(|g| g.1 + g.3).fold(x, f32::max);
        let x = if truncated { last_visible } else if same_row(y, y_at(start)) { x } else { pen() };
        widest = widest.max(x);
        // A truncated line measures its row alone (GNU's
        // window_text_pixel_size counts the row after it too).
        let height = y_at(pos + 1) - y_at(start);
        // An empty range measures nothing (GNU, and the batch cases).
        if pos != start { assert_eq!(h.eval(&format!("(window-text-pixel-size nil {start} {pos})")), cons(x, height), "{text:?}: line from {start}"); }
        start = pos + 1;
    }
    let whole = cons(widest, y_at(end + 1));
    assert_eq!(h.eval(&format!("(window-text-pixel-size nil nil {})", end + 1)), whole, "{text:?}: whole");
    assert_eq!(h.eval(&format!("(buffer-text-pixel-size nil nil nil nil nil {})", end + 1)), whole, "{text:?}: buffer");
    let band_y = paint.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map(|g| g.2).unwrap();
    let band = px::of(paint.window_height) - band_y;
    assert_eq!(h.eval(&format!("(window-text-pixel-size nil nil {} nil nil t)", end + 1)), cons(widest, y_at(end + 1) + band), "{text:?}: mode line");
}

#[test]
fn displayed_window_answers_agree_with_the_host_layout() {
    let mut h = hosted();
    h.eval("(put 'display-table 'char-table-extra-slots 18)");
    h.eval("(defun romacs-test-line-glyphs () (let ((table (make-char-table 'display-table))) (set-char-table-extra-slot table 0 ?…) (set-char-table-extra-slot table 1 ?») table))");
    for insert in [
        r#"(insert "abc\n\nde fgh\n  x")"#,
        r#"(insert "λx é → ü\n日本語テキスト\nmixed 日本 abc")"#,
        r#"(insert "")"#,
        r#"(insert "one\n")"#,
        r#"(insert "a" (propertize "BIG" 'face 'hosted-big) "b\nplain\n" (propertize "tiny" 'face 'hosted-small) "\nx")"#,
        r#"(insert (propertize "Proportional iiii WWWW" 'face 'hosted-sans) "\nmono iiii WWWW")"#,
        r#"(insert (propertize "x" 'face '(hosted-big)) "\n" (propertize "日本" 'face 'hosted-big))"#,
        // TABs stop at multiples of `tab-width' spaces of their face,
        // counted from the line start in pixels.
        r#"(insert "\ta\tbc\n12345678\tz\n1234567\tq\n\t\t")"#,
        r#"(setq tab-width 3) (insert "ab\tc\t\td\nλ\t日本\tx")"#,
        r#"(insert (propertize "iii\tW\tx" 'face 'hosted-sans) "\n" (propertize "a\tb" 'face 'hosted-big) "\tc")"#,
        // Lines wider than the window continue on the next row, from
        // its left edge; TABs stop as from the line's start. The window
        // is half the frame: 29 columns of text before the `\\'.
        r#"(setq truncate-partial-width-windows nil) (insert (make-string 150 ?x) "\nshort\n" (make-string 28 ?y) "\n" (make-string 29 ?z) "\n" (make-string 30 ?w))"#,
        r#"(insert "λόγος " (make-string 30 ?a) "\t" (make-string 20 ?b) "\tc\td")"#,
        r#"(insert (propertize (make-string 50 ?i) 'face 'hosted-sans) (propertize "WWW" 'face 'hosted-big) (make-string 40 ?m))"#,
        r#"(insert (make-string 57 ?q) "\t\t" (make-string 5 ?r))"#,
        // `word-wrap' breaks a row at its last whitespace, or at the
        // edge when a word fills it, as GNU's word wrap does.
        r#"(setq truncate-partial-width-windows nil word-wrap t) (insert "the quick brown fox jumps over the lazy dog and keeps running far away\n" (make-string 40 ?x) " tail\nshort line\n")"#,
        r#"(setq truncate-partial-width-windows nil word-wrap t) (insert "a  b   c    words  with  runs  of  spaces  between  them  all  the  way\tand\ttabs\ttoo here")"#,
        r#"(setq truncate-partial-width-windows nil word-wrap t) (insert "λόγος and 日本語 mixed " (propertize "BIG words" 'face 'hosted-big) " then plain words to wrap the row again and again")"#,
        // Truncated lines show to their `$' and hide the rest, here as
        // `truncate-partial-width-windows' asks of this window.
        r#"(setq truncate-partial-width-windows 50) (insert (make-string 40 ?t) "\nnext\n" (make-string 25 ?u) "\t" (make-string 3 ?v))"#,
        r#"(setq truncate-partial-width-windows nil truncate-lines t) (insert (make-string 33 ?t) "\nend")"#,
        // A display table's continuation and truncation characters
        // show in their place, word-wrapped or not.
        r#"(setq buffer-display-table (romacs-test-line-glyphs) truncate-partial-width-windows nil) (insert (make-string 70 ?x) "\nshort\n" (make-string 29 ?z))"#,
        r#"(setq buffer-display-table (romacs-test-line-glyphs) truncate-partial-width-windows nil word-wrap t) (insert "the quick brown fox jumps over the lazy dog and keeps running far away")"#,
        r#"(setq buffer-display-table (romacs-test-line-glyphs) truncate-partial-width-windows nil truncate-lines t) (insert (make-string 33 ?t) "\nend")"#,
    ] { agree(&mut h, &format!("(kill-local-variable 'tab-width) (kill-local-variable 'truncate-lines) (kill-local-variable 'buffer-display-table) (setq word-wrap nil) {insert}")); }
    // Not a cell grid: proportional advances differ per glyph, and a
    // taller face makes its row taller than the frame's line.
    h.eval(r#"(progn (erase-buffer) (insert (propertize "iW" 'face 'hosted-sans) "\n" (propertize "B" 'face 'hosted-big)))"#);
    h.paint();
    let i = h.eval("(car (nth 9 (posn-at-point 1)))");
    let w = h.eval("(car (nth 9 (posn-at-point 2)))");
    assert_ne!(i, w, "Sans advances");
    let line = h.eval("(frame-char-height)").parse::<i64>().unwrap();
    let tall = h.eval("(cdr (window-text-pixel-size nil 4 5))").parse::<i64>().unwrap();
    assert!(tall > line, "{tall} > {line}");
}

/// Redisplay keeps the window start exactly when point is on a row the
/// start shows whole, as the iterator measures it over the host's
/// layout (`pos-visible-in-window-p`), whether point moved or text
/// changed; every paint then shows the cursor on a whole row.
#[test]
fn the_start_stays_exactly_while_point_shows_on_a_whole_row() {
    let mut h = hosted();
    h.eval(r#"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
          (let ((i 0))
            (while (< i 50)
              (insert (format "line %d " i) (make-string (* 13 (% i 5)) ?x)
                      (if (= (% i 7) 3) (propertize "BIG" 'face 'hosted-big) "") "\n")
              (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    let first = h.paint();
    let band = first.glyphs.iter().find(|g| g.5 == GlyphRowRole::ModeLine).map(|g| g.2).unwrap();
    let steps = ["(forward-char 1)", "(forward-char 1)", "(forward-line 1)", "(insert \"abc\")",
                 "(insert \"\\n\")", "(delete-char -1)", "(insert (make-string 40 ?y))", "(backward-char 3)"];
    let (mut kept, mut moved) = (0, 0);
    for step in 0..400 {
        let form = steps[step % steps.len()];
        let start = h.eval(&format!("(progn (if (eobp) (goto-char 1) {form}) (window-start))"));
        let visible = h.eval("(pos-visible-in-window-p (point) nil t)");
        let whole = visible != "nil" && visible.split(' ').count() == 2;
        let paint = h.paint();
        let (_, y, _, height) = paint.cursor.expect("the selected window's cursor");
        assert!(y >= 0.0 && y + height <= band, "step {step} {form}: cursor at {y}+{height} past the text area {band}");
        let after = h.eval("(window-start)");
        assert_eq!(after == start, whole, "step {step} {form}: start {start} -> {after}, point visible {visible}");
        if whole { kept += 1 } else { moved += 1 }
    }
    assert!(kept > 300 && moved > 3, "kept {kept}, moved {moved}");
}

/// A start redisplay chooses from the painted rows puts point where
/// GNU's do, as the display iterator measures them: with
/// `scroll-conservatively` 101 on the last whole row going down and the
/// first going up, and one row more would not show it whole; with 0,
/// on the row GNU's recentring moves back to.
#[test]
fn a_new_start_puts_point_where_gnus_rules_do() {
    let mut h = hosted();
    h.eval(r#"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
          (let ((i 0))
            (while (< i 120)
              (insert (format "line %d " i) (make-string (* 17 (% i 4)) ?x)
                      (if (= (% i 9) 4) (propertize "BIG" 'face 'hosted-big) "") "\n")
              (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    let whole = |h: &mut Hosted, form: &str| {
        let visible = h.eval(&format!("(pos-visible-in-window-p {form} nil t)"));
        visible != "nil" && visible.split(' ').count() == 2
    };
    let line = h.eval("(frame-char-height)").parse::<i64>().unwrap();
    let body = h.eval("(window-body-height nil t)").parse::<i64>().unwrap();
    let mut scrolls = 0;
    for (conservative, far, step) in [(101, false, "(forward-line 1)"), (101, false, "(forward-line -1)"),
                                       (0, false, "(forward-line 7)"), (0, false, "(forward-line -9)"),
                                       (0, true, "(forward-line 25)"), (0, true, "(forward-line -27)")] {
        h.eval(&format!("(setq scroll-conservatively {conservative})"));
        for _ in 0..60 {
            let start = h.eval(&format!("(progn {step} (window-start))"));
            h.paint();
            if h.eval("(window-start)") == start { continue; }
            scrolls += 1;
            assert!(whole(&mut h, "(point)"), "{step}: point shows whole after the scroll");
            let row = h.eval("(save-excursion (vertical-motion 0) (point))");
            if far {
                let y = h.eval("(nth 1 (pos-visible-in-window-p (point) nil t))").parse::<i64>().unwrap();
                assert!((body / 2 - line * 2 / 3 <= y && y < body / 2 + 3 * line) || h.eval("(window-start)") == "1",
                    "{step}: row {row} at y {y} of {body}");
            } else if step.contains(" -") {
                assert_eq!(h.eval("(window-start)"), row, "{step}: point on the first row");
            } else if h.eval("(text-property-any (window-start) (window-end nil t) 'face 'hosted-big)") == "nil" {
                let up = h.eval("(save-excursion (goto-char (window-start)) (vertical-motion -1) (point))");
                let shown = h.eval(&format!("(let ((s (window-start))) (set-window-start nil {up} t) (prog1 (pos-visible-in-window-p (point) nil t) (set-window-start nil s t)))"));
                assert!(shown == "nil" || shown.split(' ').count() != 2, "{step}: start {up} shows point too: {shown}");
            }
        }
    }
    assert!(scrolls > 20, "{scrolls} scrolls");
}
