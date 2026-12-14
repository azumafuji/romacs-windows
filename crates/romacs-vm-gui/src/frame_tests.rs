use romacs_layout_input::{BandMarks, FaceHandle};
use romacs_vm::Vm;

fn workspace() -> Vm {
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    vm
}

fn frame(vm: &mut Vm) -> super::Frame {
    super::frame(vm, false, 1200, 800).unwrap()
}

/// The live loop skips a repaint whose frame equals the last one painted,
/// so equality must change exactly when the paint would.
#[test]
fn frames_differ_exactly_when_the_paint_would() {
    let mut vm = workspace();
    vm.eval_source("(insert \"(a b)\") (goto-char 1)").unwrap();
    let first = frame(&mut vm);
    assert!(first.selected.is_some());
    assert!(frame(&mut vm) == first, "an unchanged frame repaints");
    // A timer that changes nothing on screen, though restoring point
    // moves the VM's conservative display revision.
    let version = vm.display_version();
    vm.eval_source("(save-excursion (forward-char 1)) (setq romacs-test-probe (buffer-substring 1 3))").unwrap();
    assert!(vm.display_version() > version);
    assert!(frame(&mut vm) == first, "a timer that changes nothing repaints");
    vm.eval_source("(forward-char 1)").unwrap();
    let moved = frame(&mut vm);
    assert!(moved != first, "point motion must repaint");
    vm.eval_source("(select-window (next-window))").unwrap();
    let selected = frame(&mut vm);
    assert!(selected.selected != moved.selected && selected != moved, "selecting another window must repaint");
    // Opacity alone, the frame's or a child frame's, repaints.
    let mut translucent = frame(&mut vm);
    std::rc::Rc::make_mut(&mut translucent.snapshot).background_alpha = 0.8;
    assert!(translucent != selected, "a new `alpha-background' must repaint");
    vm.eval_source("(romacs--create-frame `((parent-frame . ,(selected-frame)) (width . 10) (height . 3)))").unwrap();
    let child = frame(&mut vm);
    let mut translucent = frame(&mut vm);
    std::rc::Rc::make_mut(&mut translucent.snapshot).children[0].background_alpha = 0.5;
    assert!(translucent != child, "a child's new `alpha-background' must repaint");
}

/// Lisp may select a window no paint shows: one on a hidden child
/// frame, or the minibuffer window while the child frame hosting it is
/// hidden. The frame then shows none selected, never failing the
/// redisplay, and shows the selection again once a shown window has it.
#[test]
fn a_selected_window_no_paint_shows_is_painted_unselected() {
    let mut vm = workspace();
    let selected = |vm: &mut romacs_vm::Vm| super::frame(vm, false, 1200, 800).map(|f| f.selected);
    let root = selected(&mut vm).unwrap();
    assert!(root.is_some());
    vm.eval_source("(setq probe-root (selected-window) \
                        probe-child (romacs--create-frame `((parent-frame . ,(selected-frame)) (width . 20) (height . 3) (visibility . nil))))").unwrap();
    vm.eval_source("(select-frame probe-child)").unwrap();
    assert_eq!(selected(&mut vm), Ok(None), "a window on a hidden child frame");
    vm.eval_source("(select-window probe-root)").unwrap();
    assert_eq!(selected(&mut vm), Ok(root));
    vm.eval_source("(romacs--host-minibuffer probe-child) (select-window (minibuffer-window))").unwrap();
    assert_eq!(selected(&mut vm), Ok(None), "a minibuffer hosted by a hidden child frame");
    vm.eval_source("(select-window probe-root)").unwrap();
    assert_eq!(selected(&mut vm), Ok(root));
}

/// A prompt read mid-command presents over the last paint; finishing it
/// without changing the editor (switching to the shown buffer) must still
/// repaint, or the prompt stays on screen.
#[test]
fn a_prompt_presented_since_the_last_paint_forces_the_next_one() {
    let mut vm = workspace();
    let shown = super::Shown { frame: frame(&mut vm), ends: vec![], presentation: 4, tab_bar: vec![] };
    let same = frame(&mut vm);
    assert!(super::changed_frame(&mut vm, &shown, same, 4, false).unwrap().is_none(), "an unchanged frame still on screen repaints");
    let same = frame(&mut vm);
    assert!(super::changed_frame(&mut vm, &shown, same, 5, false).unwrap().is_some(), "a prompt's presentation left the frame unrepainted");
}

/// A button over the painted tab bar runs its binding with the column
/// of the character under the pointer; anywhere else it is no tab bar
/// click.
#[test]
fn a_click_over_the_tab_bar_names_its_column() {
    use romacs_display_runtime::thread_comm::{InputEvent, PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
    let mut vm = workspace();
    let mut painted = frame(&mut vm);
    std::rc::Rc::make_mut(&mut painted.snapshot).tab_bar = Some(romacs_layout_input::TabBarSnapshot { height: 20, face: FaceHandle::default(), faces: vec![],
        text: romacs_layout_input::TextSlice { extends: vec![], utf8: "ab".into(), face_runs: vec![], raw: vec![] } });
    let shown = super::Shown { frame: painted, ends: vec![], presentation: 1, tab_bar: vec![(0.0, 10.0), (10.0, 12.0)] };
    let click = |x, y, button, pressed| super::tab_bar_click(&shown, &InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition { x, y, target_frame_id: 1 }, target: PointerTarget::Unpresented,
        action: PointerAction::Button { button, pressed, modifiers: 0 } }));
    assert_eq!(click(15.0, 5.0, 1, true).as_deref(), Some("(romacs--tab-bar-click 1 'down-mouse-1)"));
    assert_eq!(click(3.0, 5.0, 2, false).as_deref(), Some("(romacs--tab-bar-click 0 'mouse-2)"));
    assert_eq!(click(500.0, 5.0, 1, false).as_deref(), Some("(romacs--tab-bar-click 2 'mouse-1)"));
    assert_eq!(click(15.0, 25.0, 1, true), None, "below the tab bar");
}

/// The stock theme's own faces reach a launch without Custom, the bare
/// workspace, as they reach one with it.
#[test]
fn the_workspace_has_the_stock_theme_s_own_faces() {
    let mut vm = workspace();
    let attribute = |vm: &mut romacs_vm::Vm, face: &str, key: &str| {
        vm.eval_source(&format!("(internal-get-lisp-face-attribute '{face} {key})")).unwrap().display().unwrap()
    };
    assert_eq!(attribute(&mut vm, "mode-line-active", ":overline"), "\"#2e2922\"");
    assert_eq!(attribute(&mut vm, "mode-line", ":background"), "\"#1b1814\"");
    assert_eq!(attribute(&mut vm, "font-lock-variable-use-face", ":foreground"), "\"#d4c5a0\"");
    assert_eq!(attribute(&mut vm, "org-document-title", ":weight"), "bold");
}

/// A frame differing only in one chrome value paints differently, for
/// the paint and the prompt host alike: its cursor's colour, a pane's
/// corners or dimming, or a token of its style.
#[test]
fn a_chrome_value_alone_repaints() {
    let mut vm = workspace();
    let painted = frame(&mut vm);
    assert!(super::render::frames_alike(&painted.snapshot, &painted.snapshot.clone()));
    let changes: [fn(&mut romacs_layout_input::FrameChrome); 5] = [
        |c| c.cursor = Some([1, 2, 3]), |c| c.radius += 1, |c| c.dim += 0.01,
        |c| c.style.band_radius += 1.0, |c| c.style.layer_radius += 1.0,
    ];
    for change in changes {
        let mut other = (*painted.snapshot).clone();
        change(&mut other.chrome);
        assert!(!super::render::frames_alike(&painted.snapshot, &other));
    }
    vm.eval_source("(let ((r (selected-frame))) (setq c (romacs--create-frame `((parent-frame . ,r) (cursor-color . \"#dc8a78\") (width . 30) (height . 2) (left . 10) (top . 10)))) (select-frame c))").unwrap();
    let before = frame(&mut vm);
    vm.eval_source("(modify-frame-parameters c '((cursor-color . \"#8839ef\")))").unwrap();
    let after = frame(&mut vm);
    assert!(!super::render::frames_alike(&before.snapshot, &after.snapshot));
}

/// A frame differing only in a pane header or its tab bar paints
/// differently: a band's text alone repaints.
#[test]
fn a_frame_band_alone_repaints() {
    use romacs_layout_input::{PaneHeaderSnapshot, PaneHeaders, TabBarSnapshot, TextSlice};
    let mut vm = workspace();
    let painted = frame(&mut vm);
    let text = |utf8: &str| TextSlice { extends: vec![], utf8: utf8.into(), face_runs: vec![], raw: vec![] };
    let bar = |utf8: &str| Some(PaneHeaders { faces: vec![], headers: vec![PaneHeaderSnapshot { window: 1, x: 0, y: 0, width: 1200, height: 20,
        text: text(utf8), face: FaceHandle::default(), marks: BandMarks::default(), shape: romacs_layout_input::HeaderShape::Pill, rule: None, accent: None }] });
    let tabs = |utf8: &str| Some(TabBarSnapshot { height: 20, text: text(utf8), face: FaceHandle::default(), faces: vec![] });
    let mut base = (*painted.snapshot).clone();
    (base.pane_headers, base.tab_bar) = (bar(" main.rs  L1"), tabs("*scratch*"));
    let changes: [fn(&mut romacs_layout_input::FrameSnapshot); 4] = [
        |f| f.pane_headers.as_mut().unwrap().headers[0].text.utf8 = " main.rs  L2".into(),
        |f| f.pane_headers = None,
        |f| f.tab_bar.as_mut().unwrap().text.utf8 = "*Messages*".into(),
        |f| f.tab_bar = None,
    ];
    assert!(super::render::frames_alike(&base, &base.clone()));
    for change in changes {
        let mut other = base.clone();
        change(&mut other);
        assert!(!super::render::frames_alike(&base, &other));
    }
}

/// Selecting the buffer a window already shows resets its end, though its
/// frame stays equal; keeping the paint must keep `window-end` too.
#[test]
fn a_kept_paint_keeps_its_window_ends() {
    let mut vm = workspace();
    vm.eval_source("(erase-buffer) (let ((i 0)) (while (< i 300) (insert \"a long line of text\\n\") (setq i (1+ i)))) (goto-char 1)").unwrap();
    let painted = frame(&mut vm);
    let cursor = painted.selected.map(|id| (id, romacs_vm::cursor_colour(&painted.snapshot)));
    let (_, ends) = romacs_layout::LayoutEngine::new().unwrap().layout_frame(&painted.snapshot, 1, cursor).unwrap();
    vm.display_apply_layout(&ends).unwrap();
    let end = vm.eval_source("(window-end)").unwrap().display().unwrap();
    assert_ne!(end, vm.eval_source("(point-max)").unwrap().display().unwrap(), "the window shows part of the buffer");
    let shown = super::Shown { frame: painted, ends, presentation: 1, tab_bar: vec![] };
    vm.eval_source("(romacs-select-buffer (current-buffer))").unwrap();
    let next = frame(&mut vm);
    assert!(super::changed_frame(&mut vm, &shown, next, 1, false).unwrap().is_none(), "the frame did not change");
    assert_eq!(vm.eval_source("(window-end)").unwrap().display().unwrap(), end);
}
