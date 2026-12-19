//! Fontification of displayed rows and text just beyond the viewport.
use super::*;

/// Redisplay fontifies the rows a window shows as the host continues
/// them: lines several screen rows long fill the window before as many
/// logical lines as it has rows, and those past its end stay unfontified.
#[test]
fn redisplay_fontifies_the_screen_rows_a_window_shows() {
    let mut h = hosted();
    h.eval(r#"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
          (let ((i 0)) (while (< i 40) (insert (make-string 200 ?x) "\n") (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1)
          (setq hosted-fontified nil)
          (setq fontification-functions
                (list (lambda (pos)
                        (setq hosted-fontified (cons pos hosted-fontified))
                        (put-text-property pos (save-excursion (goto-char pos) (forward-line 1) (point)) 'fontified t)))))"#);
    h.paint();
    let called = h.eval("(reverse hosted-fontified)");
    let shown = h.eval("(let ((p 1) starts) (while (< p (window-end)) (setq starts (cons p starts) p (+ p 201))) (reverse starts))");
    assert_eq!(called, shown, "fontified line starts against the window's end");
    let rows = h.eval("(window-body-height)").parse::<usize>().unwrap();
    assert!(called.split(' ').count() < rows, "{called}: fewer lines than the window's {rows} rows");
}

/// Fontification that swaps a tall face for a small one shows more of a
/// continued line than the walk measured with the tall face, so
/// redisplay fontifies what comes into view, for as many passes as that
/// takes: every position it paints is fontified.
#[test]
fn redisplay_fontifies_what_a_shrinking_face_brings_into_view() {
    let mut h = hosted();
    for chunk in [300, 50] {
        h.eval(&format!(r"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
              (insert (propertize (make-string 3000 ?x) 'face 'hosted-big))
              (goto-char 1) (set-window-start nil 1)
              (setq fontification-functions
                    (list (lambda (pos)
                            (let ((end (min (point-max) (+ pos {chunk}))))
                              (remove-text-properties pos end '(face nil))
                              (put-text-property pos end 'fontified t))))))"));
        h.paint();
        let end = h.eval("(window-end)").parse::<i64>().unwrap();
        // Past 300 characters: six 50-character chunks, more passes
        // than the retry bound.
        assert!(end > 301, "{chunk}: the window shows past 300 characters: {end}");
        assert_eq!(h.eval("(text-property-not-all 1 (window-end) 'fontified t)"), "nil", "{chunk}: unfontified text before the window end {end}");
    }
}

/// A function that shrinks faces but never sets `fontified`: redisplay
/// walks only the text each pass brings into view, so it calls the
/// function at ever later positions and stops once the view stops
/// growing.
#[test]
fn redisplay_stops_when_a_shrinking_fontifier_never_fontifies() {
    let mut h = hosted();
    h.eval(r"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
          (insert (propertize (make-string 3000 ?x) 'face 'hosted-big))
          (goto-char 1) (set-window-start nil 1)
          (setq hosted-calls nil)
          (setq fontification-functions
                (list (lambda (pos)
                        (setq hosted-calls (cons pos hosted-calls))
                        (remove-text-properties pos (min (point-max) (+ pos 50)) '(face nil))))))");
    h.paint();
    let calls = h.eval("(reverse hosted-calls)");
    let calls: Vec<i64> = calls.trim_matches(['(', ')']).split(' ').map(|n| n.parse().unwrap()).collect();
    assert!(calls.len() > 1, "{calls:?}: a pass for the text the first one brought into view");
    assert!(calls.windows(2).all(|w| w[0] < w[1]), "{calls:?}: each pass walks only text newly in view");
}

/// A window fontified ahead of its layout, through where its last
/// layout from the same start ended, shows text past that once its
/// faces shrink: redisplay walks on from there, not again from the
/// start, so a function that never sets `fontified` is called at ever
/// later positions.
#[test]
fn redisplay_walks_on_from_what_it_fontified_ahead() {
    let mut h = hosted();
    h.eval(r"(progn (setq truncate-partial-width-windows nil) (erase-buffer)
          (insert (propertize (make-string 3000 ?x) 'face 'hosted-big))
          (goto-char 1) (set-window-start nil 1))");
    h.paint();
    h.eval(r"(progn (put-text-property 1 (point-max) 'fontified nil)
          (setq hosted-calls nil)
          (setq fontification-functions
                (list (lambda (pos)
                        (setq hosted-calls (cons pos hosted-calls))
                        (remove-text-properties pos (min (point-max) (+ pos 1000)) '(face nil))))))");
    h.paint();
    let calls = h.eval("(reverse hosted-calls)");
    let calls: Vec<i64> = calls.trim_matches(['(', ')']).split(' ').map(|n| n.parse().unwrap()).collect();
    assert!(calls.len() > 1, "{calls:?}: a pass for the text past what was fontified ahead");
    assert!(calls.windows(2).all(|w| w[0] < w[1]), "{calls:?}: no text is walked twice");
}

/// A window fontified ahead of its layout through where its last layout
/// ended, which a character typed before it leaves inside a multibyte
/// character: that end is taken at the character's start, and
/// redisplay goes on.
#[test]
fn fontifying_ahead_takes_a_stale_end_at_a_character() {
    let mut h = hosted();
    h.eval(r"(progn (erase-buffer) (insert (make-string 3000 ?α)) (goto-char 1) (set-window-start nil 1)
          (setq fontification-functions (list (lambda (pos) (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)))))");
    h.paint();
    h.eval(r"(progn (goto-char 1) (insert ?a) (put-text-property 1 (point-max) 'fontified nil))");
    h.paint();
    assert_eq!(h.eval("(get-text-property 1 'fontified)"), "t");
}

/// A function that, fontifying ahead of a layout, shows another buffer
/// in the window: that buffer is walked from the window's start, not
/// from where the first buffer's walk ended.
#[test]
fn a_buffer_shown_while_fontifying_ahead_is_walked_from_its_start() {
    let mut h = hosted();
    h.eval(r#"(progn (erase-buffer) (insert (make-string 3000 ?x)) (goto-char 1) (set-window-start nil 1)
          (with-current-buffer (get-buffer-create "other") (insert (make-string 3000 ?y)))
          (set-default 'fontification-functions (list (lambda (pos) (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)))))"#);
    h.paint();
    h.eval(r#"(progn (put-text-property 1 (point-max) 'fontified nil)
          (setq hosted-calls nil)
          (set-default 'fontification-functions
            (list (lambda (pos)
                    (push (cons (buffer-name) pos) hosted-calls)
                    (if (equal (buffer-name) "other")
                        (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)
                      (set-window-buffer (selected-window) "other" t)
                      (set-window-start (selected-window) 1 t))))))"#);
    h.paint();
    let calls = h.eval("(reverse hosted-calls)");
    assert!(calls.contains(r#"("other" . 1)"#), "{calls}");
}

/// A function that, fontifying ahead of a layout, inserts text before
/// what that walk fontified: the range shown is walked again from the
/// start, so the new text is fontified.
#[test]
fn text_inserted_while_fontifying_ahead_is_fontified() {
    let mut h = hosted();
    h.eval(r"(progn (erase-buffer) (insert (make-string 3000 ?x)) (goto-char 1) (set-window-start nil 1)
          (setq fontification-functions (list (lambda (pos) (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)))))");
    h.paint();
    h.eval(r#"(progn (put-text-property 1 (point-max) 'fontified nil)
          (setq hosted-inserted nil)
          (setq fontification-functions
            (list (lambda (pos)
                    (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)
                    (unless hosted-inserted
                      (setq hosted-inserted t)
                      (save-excursion (goto-char 1) (insert "zz")))))))"#);
    h.paint();
    assert_eq!(h.eval("(get-text-property 1 'fontified)"), "t");
}

/// A collection while fontifying ahead of a layout: redisplay goes on
/// from the window's traced copy, wherever the collection moved it.
#[test]
fn a_collection_while_fontifying_ahead_leaves_the_window_current() {
    let mut h = hosted();
    h.eval(r"(progn (erase-buffer) (insert (make-string 3000 ?x)) (goto-char 1) (set-window-start nil 1)
          (setq fontification-functions (list (lambda (pos) (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)))))");
    h.paint();
    h.eval(r"(progn (put-text-property 1 (point-max) 'fontified nil)
          (setq fontification-functions
            (list (lambda (pos)
                    (dotimes (_ 2000) (make-string 16 ?g))
                    (garbage-collect)
                    (put-text-property pos (min (point-max) (+ pos 100)) 'fontified t)))))");
    h.paint();
    assert_eq!(h.eval("(get-text-property 1 'fontified)"), "t");
}

/// A's font-lock face is local to the lower buffer. B names the same
/// face directly and C is plain. Line numbers make redisplay convert
/// the text afresh even if checking point already walked these rows.
#[test]
fn each_window_paints_font_lock_faces_with_its_own_buffers_aliases() {
    let mut h = hosted();
    h.eval(r##"(progn
          (defface hosted-ink '((t :foreground "#a01020" :height 280)) "Tall and red.")
          (let ((half (/ (window-pixel-height) 2)))
            (set-window-new-pixel nil (- (window-pixel-height) half))
            (setq lower (split-window-internal nil half nil 0.5)))
          (with-current-buffer (get-buffer-create "lower")
            (insert (propertize "A" 'font-lock-face 'hosted-ink)
                    (propertize "B" 'face 'hosted-ink) "C" (make-string 8192 ?x))
            (goto-char 1))
          (set-window-buffer lower "lower" t))"##);
    let aliases = "'((face font-lock-face))";
    for (upper, lower, numbers) in [("nil", aliases, "nil"), ("nil", aliases, "t"), (aliases, "nil", "nil")] {
        h.eval(&format!(r#"(progn
              (set (make-local-variable 'char-property-alias-alist) {upper})
              (with-current-buffer "lower"
                (set (make-local-variable 'char-property-alias-alist) {lower})
                (set (make-local-variable 'display-line-numbers) {numbers}))
              (set-window-start lower 1))"#));
        let snapshot = h.vm.frame_snapshot(h.width, h.height).unwrap();
        let lower_window = snapshot.windows.iter().find(|w| w.snapshot.text.utf8.starts_with("ABC")).unwrap();
        let id = lower_window.snapshot.id.cast_signed();
        let (frame, ends) = h.engine.borrow_mut().layout_frame(&Rc::new(snapshot), 1, None).unwrap();
        h.vm.display_apply_layout(&ends).unwrap();
        let face = |ch| frame.glyphs().find_map(|glyph| match glyph {
            FrameGlyph::Char { window_id, char, face_id, row_role: GlyphRowRole::Text, .. } if window_id.get() == id && char == ch => {
                let ink = frame.resolved_face(face_id);
                Some((ink.fg, ink.font_size.to_bits()))
            }
            _ => None,
        }).unwrap();
        let (direct, plain) = (face('B'), face('C'));
        assert_ne!(direct.0, plain.0);
        assert_ne!(direct.1, plain.1);
        assert_eq!(face('A'), if lower == aliases { direct } else { plain }, "upper {upper}, lower {lower}, line numbers {numbers}");
    }
}
