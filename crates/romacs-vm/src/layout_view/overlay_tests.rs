//! Regression tests for conservative overlay range checks in `ViewFaces::matches_default`
//! and wrapped plain ASCII projection when unrelated overlays live on other logical lines.
use super::{BufferView, Known, Query, QueryOpts, Reply, TextView, ViewFaces, Vm, WindowCtx};
use std::ops::Range;

struct ProjectProbe;

impl crate::LayoutHost for ProjectProbe {
    fn measure(
        &mut self,
        _: &romacs_layout_input::MeasureInput,
        _: &dyn romacs_layout_input::Columns,
    ) -> std::result::Result<romacs_layout_input::Measured, String> {
        Err("unused".into())
    }

    fn lay_out(
        &mut self,
        _: &romacs_layout_input::FrameSnapshot,
        _: &dyn romacs_layout_input::Columns,
    ) -> std::result::Result<Vec<romacs_layout_input::WindowEnd>, String> {
        Err("unused".into())
    }

    fn query(
        &mut self,
        view: &dyn TextView,
        _: &WindowCtx<'_>,
        _: &dyn romacs_layout_input::Columns,
        query: Query,
    ) -> std::result::Result<Reply, String> {
        let Query::Project { start, limit, .. } = query else {
            return Err("unexpected query".into());
        };
        let end = view.newline_after(start, limit).unwrap_or(limit);
        let ok = view.plain_ascii(start..end)?;
        Ok(Reply::Projection(ok.then_some(start..end.min(start + 160))))
    }
}

/// Three-line ASCII fixture:
/// line 0: `"header\n"` (bytes 0..7, positions 1..8)
/// line 1: 512 `'x'` + `"\n"` (bytes 7..520, content 7..519, positions 8..521)
/// line 2: `"footer\n"` (bytes 520..527, positions 521..528)
fn three_line_vm() -> (Vm, crate::Value, crate::Value) {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.eval_source(
        r#"(progn
             (setq truncate-lines nil truncate-partial-width-windows nil word-wrap nil)
             (insert "header\n" (make-string 512 ?x) "\nfooter\n"))"#,
    )
    .unwrap();
    let win = vm.selected_window_value().unwrap();
    let buf = vm.window(win).unwrap().buffer;
    (vm, win, buf)
}

fn plain_ascii_check(vm: &mut Vm, range: Range<usize>) -> bool {
    let win = vm.selected_window_value().unwrap();
    let buf = vm.window(win).unwrap().buffer;
    let table = vm.window_faces(win).unwrap();
    let keys = [vm.known_symbol(Known::Face), vm.intern("window"), vm.intern("priority")];
    let text = vm.shown_text(buf).unwrap();
    let mut view = BufferView::new(text);
    view.faces = Some(ViewFaces::new(vm, text, vm.face_table(&table), win, buf, keys, None).unwrap());
    view.plain_ascii(range).unwrap()
}

fn redisplay_projects(vm: &mut Vm, win: crate::Value, buf: crate::Value, start: usize, limit: usize) -> bool {
    vm.set_layout_host(Some(Box::new(ProjectProbe)));
    let reply = vm
        .query_redisplay(win, buf, QueryOpts::default(), Query::Project { start, limit, rows: 4 })
        .unwrap();
    vm.set_layout_host(None);
    matches!(reply, Some(Reply::Projection(Some(_))))
}

#[test]
fn unrelated_face_overlays_on_separate_lines_keep_plain_ascii_projection() {
    let (mut vm, win, buf) = three_line_vm();
    // Flush boundary face-only overlays on line 0 (bytes 0..7) and line 2 (bytes 520..527),
    // even with tall faces, must not disable plain ASCII projection of line 1 (bytes 7..519).
    vm.eval_source(
        r"(progn
            (overlay-put (make-overlay 1 8) 'face '(:height 240))
            (overlay-put (make-overlay 521 528) 'face '(:height 240)))",
    )
    .unwrap();
    assert!(vm.is_plain_for_query(win, buf).unwrap());
    assert!(plain_ascii_check(&mut vm, 7..519));
    assert!(redisplay_projects(&mut vm, win, buf, 7, 520));
    assert!(!plain_ascii_check(&mut vm, 0..6));
    assert!(!plain_ascii_check(&mut vm, 520..526));

    // Text properties on line 1 still govern geometry alongside unrelated overlays.
    vm.eval_source("(put-text-property 20 40 'face '(:height 240))").unwrap();
    assert!(!redisplay_projects(&mut vm, win, buf, 7, 520));
    vm.eval_source("(remove-text-properties 20 40 '(face nil))").unwrap();
    assert!(redisplay_projects(&mut vm, win, buf, 7, 520));
}

#[test]
fn intersecting_overlays_still_reject_plain_ascii() {
    for (label, setup) in [
        ("interior face", "(overlay-put (make-overlay 50 100) 'face 'bold)"),
        ("property-less interior", "(make-overlay 50 100)"),
        ("crossing start", "(overlay-put (make-overlay 5 10) 'face 'bold)"),
        ("crossing end", "(overlay-put (make-overlay 515 524) 'face 'bold)"),
        ("newline only", "(overlay-put (make-overlay 520 521) 'face 'bold)"),
        ("exact line and newline", "(overlay-put (make-overlay 8 521) 'face 'bold)"),
        ("enclosing whole buffer", "(overlay-put (make-overlay 1 528) 'face 'bold)"),
        ("empty interior", "(make-overlay 200 200)"),
    ] {
        let (mut vm, win, buf) = three_line_vm();
        vm.eval_source(setup).unwrap();
        assert!(vm.is_plain_for_query(win, buf).unwrap(), "{label}");
        assert!(!plain_ascii_check(&mut vm, 7..519), "{label}: must reject plain_ascii");
        assert!(!redisplay_projects(&mut vm, win, buf, 7, 520), "{label}: must decline projection");
    }
}

#[test]
fn structural_effects_boundary_strings_and_alias_guards_remain_safe() {
    for (key, val) in [
        ("before-string", "\"<<\""),
        ("after-string", "\">>\""),
        ("display", "\"rep\""),
        ("invisible", "t"),
        ("line-prefix", "\"> \""),
        ("wrap-prefix", "\"| \""),
        ("line-height", "2"),
        ("line-spacing", "3"),
    ] {
        for (where_label, span) in [("line0 flush", "1 8"), ("line2 flush", "521 528"), ("empty at start", "8 8"), ("empty at end", "521 521")] {
            let (mut vm, win, buf) = three_line_vm();
            vm.eval_source(&format!("(overlay-put (make-overlay {span}) '{key} {val})")).unwrap();
            assert!(!vm.is_plain_for_query(win, buf).unwrap(), "{key} {where_label}");
            assert!(!plain_ascii_check(&mut vm, 7..519), "{key} {where_label}");
            assert!(!redisplay_projects(&mut vm, win, buf, 7, 520), "{key} {where_label}");
        }
    }

    // Category (symbol and nil), non-symbol keys, and non-nil char-property-alias-alist
    // keep their conservative guards intact.
    for (label, setup, reject_direct) in [
        ("category symbol", "(overlay-put (make-overlay 1 8) 'category 'c)", true),
        ("category nil", "(overlay-put (make-overlay 1 8) 'category nil)", true),
        ("non-symbol key", "(overlay-put (make-overlay 1 8) (cons 1 2) 'v)", true),
        ("alias alist with overlay", "(progn (overlay-put (make-overlay 1 8) 'face 'bold) (setq char-property-alias-alist '((face font-lock-face))))", false),
    ] {
        let (mut vm, win, buf) = three_line_vm();
        vm.eval_source(setup).unwrap();
        assert!(!vm.is_plain_for_query(win, buf).unwrap(), "{label}");
        assert!(!redisplay_projects(&mut vm, win, buf, 7, 520), "{label}");
        if reject_direct {
            assert!(!plain_ascii_check(&mut vm, 7..519), "{label}");
        }
    }
}

#[test]
fn narrowed_and_indirect_buffers_keep_overlay_range_isolation() {
    let (mut vm, win, buf) = three_line_vm();
    vm.eval_source(
        r"(progn
            (overlay-put (make-overlay 1 8) 'face 'bold)
            (overlay-put (make-overlay 521 528) 'face 'bold)
            (narrow-to-region 8 520))",
    )
    .unwrap();
    assert!(vm.is_plain_for_query(win, buf).unwrap());
    assert!(plain_ascii_check(&mut vm, 7..519));
    vm.eval_source("(save-restriction (widen) (overlay-put (make-overlay 1 528) 'face 'bold))").unwrap();
    assert!(!plain_ascii_check(&mut vm, 7..519));

    let (mut vm, _, _) = three_line_vm();
    vm.eval_source(
        r#"(progn
             (overlay-put (make-overlay 50 100) 'face 'bold)
             (setq ind (make-indirect-buffer (current-buffer) "ind-layout-ov"))
             (set-window-buffer (selected-window) ind)
             (with-current-buffer ind
               (setq truncate-lines nil truncate-partial-width-windows nil word-wrap nil)
               (overlay-put (make-overlay 1 8 ind) 'face 'bold)))"#,
    )
    .unwrap();
    let win = vm.selected_window_value().unwrap();
    let ind = vm.window(win).unwrap().buffer;
    assert!(vm.is_plain_for_query(win, ind).unwrap());
    assert!(plain_ascii_check(&mut vm, 7..519));
    assert!(redisplay_projects(&mut vm, win, ind, 7, 520));
    vm.eval_source("(overlay-put (make-overlay 50 100 ind) 'face 'bold)").unwrap();
    assert!(!plain_ascii_check(&mut vm, 7..519));
}
