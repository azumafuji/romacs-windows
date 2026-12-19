use super::{CTRL, META, SHIFT, px, translate};
use romacs_display_runtime::thread_comm::{
    InputEvent, PointerAction, PointerPosition, PointerTarget, PositionedPointerInput, ScrollDelta,
};
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm, WindowEnd};
use std::{collections::VecDeque, time::Duration};

fn at(x: f32, y: f32, action: PointerAction) -> InputEvent {
    InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition {
            x,
            y,
            target_frame_id: 1,
        },
        target: PointerTarget::Presented { presentation: 1 },
        action,
    })
}

fn wheel(y: f32, modifiers: u32) -> PointerAction {
    PointerAction::Scroll {
        delta: ScrollDelta::Lines { x: 0.0, y },
        modifiers,
    }
}

fn button(button: u32, pressed: bool) -> PointerAction {
    PointerAction::Button {
        button,
        pressed,
        modifiers: 0,
    }
}

#[test]
fn pointer_wheel_retains_direction_and_position() {
    let down = translate(at(72.0, 33.0, wheel(-1.0, 0)));
    assert!(
        down.is_some(),
        "positioned downward detent must reach the evaluator as wheel-down"
    );
    assert_ne!(
        down,
        translate(at(72.0, 33.0, wheel(1.0, 0))),
        "wheel-up and wheel-down must differ"
    );
    assert_ne!(
        down,
        translate(at(80.0, 33.0, wheel(-1.0, 0))),
        "wheel events at different pixels must retain distinct positions"
    );
}

#[test]
fn pointer_wheel_retains_modifiers() {
    let down = translate(at(72.0, 33.0, wheel(-1.0, 0)));
    assert_ne!(
        down,
        translate(at(72.0, 33.0, wheel(-1.0, CTRL | META | SHIFT))),
        "C-M-S-wheel-down must differ from wheel-down"
    );
}

#[test]
fn pointer_wheel_retains_line_count() {
    let single = translate(at(72.0, 33.0, wheel(-1.0, 0)));
    assert_ne!(
        single,
        translate(at(72.0, 33.0, wheel(-3.0, 0))),
        "three coalesced detents must preserve their line count"
    );
}

#[test]
fn pointer_finger_steps_follow_the_same_binding_as_wheel_detents() {
    let finger = PointerAction::Scroll {
        delta: ScrollDelta::Pixels { x: 0.0, y: -90.0, lines: [0.0, -2.0] },
        modifiers: SHIFT,
    };
    let expected = translate(at(72.0, 33.0, wheel(-2.0, SHIFT)));
    assert!(expected.is_some());
    assert_eq!(translate(at(72.0, 33.0, finger)), expected);
}

#[test]
fn pointer_mouse_press_and_release_are_distinct() {
    let down = translate(at(72.0, 33.0, button(1, true)));
    let up = translate(at(72.0, 33.0, button(1, false)));
    assert!(
        down.is_some() && up.is_some(),
        "both edges of mouse-1 must reach the evaluator"
    );
    assert_ne!(
        down, up,
        "press and release must retain their distinct event kinds"
    );
}

#[test]
fn pointer_unsupported_actions_are_ignored() {
    for action in [
        button(2, true),
        button(3, false),
        wheel(0.0, 0),
        PointerAction::Scroll {
            delta: ScrollDelta::Pixels { x: 0.0, y: -12.0, lines: [0.0; 2] },
            modifiers: 0,
        },
    ] {
        assert!(
            translate(at(72.0, 33.0, action)).is_none(),
            "out-of-scope or empty input must not enqueue a Lisp event: {action:?}"
        );
    }
}

struct PointerInput(VecDeque<CommandEvent>);

impl HostInput for PointerInput {
    fn input_pending(&mut self) -> bool {
        !self.0.is_empty()
    }

    fn next_event(&mut self, _: Option<Duration>) -> Result<HostEvent, String> {
        Ok(self
            .0
            .pop_front()
            .map_or(HostEvent::Timeout, HostEvent::Key))
    }

    fn redisplay(&mut self, _: HostFrame<'_>) -> Result<Vec<WindowEnd>, String> {
        Ok(vec![])
    }
}

fn with_display(check: impl FnOnce(&mut Vm, &crate::measure::Host) + Send + 'static) {
    crate::evaluator::on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(960, 800, 20, 10).unwrap();
        vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
        crate::test_home::private_home(&mut vm, "wheel");
        crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None)
            .unwrap();
        let engine = std::rc::Rc::new(std::cell::RefCell::new(
            romacs_layout::LayoutEngine::new().unwrap(),
        ));
        vm.set_layout_host(Some(Box::new(crate::measure::Host {
            engine: engine.clone(),
        })));
        vm.eval_source(include_str!("../harness/wheel_fixture.el"))
            .unwrap();
        check(&mut vm, &crate::measure::Host { engine });
    });
}

fn printed(vm: &mut Vm, form: &str) -> String {
    vm.eval_source(form)
        .and_then(romacs_vm::Local::display)
        .unwrap_or_else(|error| format!("VM-ERROR {error}"))
}

fn oracle(section: &str) -> serde_json::Value {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../harness/wheel_oracle.json")).unwrap();
    data[section].clone()
}

fn paint(vm: &mut Vm, host: &crate::measure::Host) {
    let snapshot = vm.frame_snapshot(960, 800).unwrap();
    let (_, ends) = host
        .engine
        .borrow_mut()
        .layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, None)
        .unwrap();
    vm.display_apply_layout(&ends).unwrap();
}

fn setup(vm: &mut Vm, host: &crate::measure::Host, layout: &str) {
    vm.eval_source(&format!("(wheel-fixture-setup '{layout})"))
        .unwrap();
    paint(vm, host);
    assert_eq!(
        printed(vm, "(wheel-fixture-state)"),
        "(origin 1 1 1)",
        "{layout} fixture"
    );
}

fn send(vm: &mut Vm, site: &str, actions: &[PointerAction]) {
    let coordinates = printed(vm, &format!("(wheel-fixture-coordinates '{site})"));
    let mut pixels = coordinates
        .trim_matches(['(', ')'])
        .split_whitespace()
        .map(str::parse::<f32>);
    let x = pixels
        .next()
        .unwrap()
        .unwrap_or_else(|_| panic!("{site} coordinates: {coordinates}"));
    let y = pixels.next().unwrap().unwrap();
    let events: VecDeque<_> = actions
        .iter()
        .filter_map(|&action| translate(at(x, y, action)))
        .collect();
    let count = events.len();
    vm.set_host_input(Some(Box::new(PointerInput(events))));
    for _ in 0..count {
        if vm.eval_source("(input-pending-p)").unwrap().is_nil() {
            break;
        }
        let outcome = vm.host_command().unwrap();
        assert!(
            outcome.signal.is_none(),
            "{site} pointer binding signalled: {outcome:?}"
        );
    }
    vm.set_host_input(None);
}

#[derive(Default)]
struct Differences(Vec<String>);

impl Differences {
    fn compare(&mut self, case: &str, got: &str, expected: &serde_json::Value) {
        let expected = expected.as_str().unwrap();
        if got != expected {
            self.0
                .push(format!("{case}: expected GNU {expected}, got {got}"));
        }
    }

    fn assert_match(self) {
        assert!(self.0.is_empty(), "{}", self.0.join("\n"));
    }
}

#[test]
fn pointer_posn_at_xy_agrees_with_gnu_display() {
    with_display(|vm, host| {
        let expected = oracle("hits");
        let mut differences = Differences::default();
        for layout in ["single", "below", "right"] {
            setup(vm, host, layout);
            for site in ["plain", "past-eol", "tab", "wide", "invisible", "wrapped"] {
                for system in ["frame", "text", "whole"] {
                    let actual = printed(vm, &format!("(wheel-fixture-hit '{site} '{system})"));
                    differences.compare(
                        &format!("posn-at-x-y at {layout}/{site}, {system} coordinates"),
                        &actual,
                        &expected[layout][site],
                    );
                }
            }
        }
        differences.assert_match();
    });
}

fn command(
    vm: &mut Vm,
    host: &crate::measure::Host,
    site: &str,
    actions: &[PointerAction],
) -> String {
    send(vm, site, actions);
    paint(vm, host);
    printed(vm, "(wheel-fixture-result)")
}

#[test]
fn pointer_default_mouse_and_wheel_bindings_match_gnu() {
    with_display(|vm, host| {
        let mut differences = Differences::default();
        let expected = oracle("commands");
        let click = [button(1, true), button(1, false)];
        let detent = [wheel(-1.0, 0)];
        for layout in ["single", "below", "right"] {
            for (name, actions) in [
                ("click", click.as_slice()),
                ("wheel-down", detent.as_slice()),
            ] {
                setup(vm, host, layout);
                let case = format!("{layout}/{name}");
                differences.compare(
                    &case,
                    &command(vm, host, "plain", actions),
                    &expected[&case],
                );
            }
        }
        setup(vm, host, "single");
        differences.compare(
            "single/three-lines",
            &command(vm, host, "plain", &[wheel(-3.0, 0)]),
            &expected["single/three-lines"],
        );
        differences.assert_match();
    });
}

#[test]
fn pointer_drag_updates_region_before_release() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        send(vm, "plain", &[button(1, true)]);
        let region = "(and (region-active-p) (list (region-beginning) (region-end)))";
        let motion = PointerAction::Move { modifiers: 0 };
        send(vm, "past-eol", &[motion]);
        assert_eq!(printed(vm, region), "(4 7)");
        send(vm, "fringe", &[motion]);
        assert_ne!(printed(vm, "track-mouse"), "nil");
        send(vm, "wide", &[motion]);
        assert_eq!(printed(vm, region), "(4 12)");
        send(vm, "wide", &[button(1, false)]);
        assert_eq!(printed(vm, region), "(4 12)");
        assert_eq!(printed(vm, "track-mouse"), "nil");
    });
}

fn check_logged(
    vm: &mut Vm,
    host: &crate::measure::Host,
    cases: &[(&str, &str, &[PointerAction])],
) {
    let mut differences = Differences::default();
    let expected = oracle("commands");
    for (index, &(case, site, actions)) in cases.iter().enumerate() {
        // Transport currently carries no event time. Keep independent
        // gestures outside GNU's default 500 ms multi-click interval.
        if index > 0 {
            std::thread::sleep(Duration::from_millis(550));
        }
        setup(vm, host, "single");
        vm.eval_source("(wheel-fixture-bind-log)").unwrap();
        differences.compare(case, &command(vm, host, site, actions), &expected[case]);
    }
    differences.assert_match();
}

#[test]
fn pointer_lisp_binding_receives_both_positions_and_counts() {
    with_display(|vm, host| {
        let mods = CTRL | META | SHIFT;
        let plain = [button(1, true), button(1, false)];
        let modified = [true, false].map(|pressed| PointerAction::Button {
            button: 1,
            pressed,
            modifiers: mods,
        });
        check_logged(
            vm,
            host,
            &[
                (
                    "logged/double-click",
                    "plain",
                    &[plain[0], plain[1], plain[0], plain[1]],
                ),
                ("logged/C-M-S-click", "plain", &modified),
                ("logged/C-M-S-wheel", "plain", &[wheel(-1.0, mods)]),
                ("logged/three-lines", "plain", &[wheel(-3.0, 0)]),
            ],
        );
    });
}

#[test]
fn pointer_lisp_area_prefixes_match_gnu() {
    with_display(|vm, host| {
        let click = [button(1, true), button(1, false)];
        // GNU's mode lines: no pane header owns them.
        vm.eval_source("(modify-frame-parameters nil '((romacs-pane-header . nil)))").unwrap();
        check_logged(
            vm,
            host,
            &[
                ("logged/fringe/1", "fringe", &click),
                ("logged/mode-line/1", "mode-line", &click),
                ("logged/plain/4", "plain", &[wheel(1.0, 0)]),
            ],
        );
    });
}

#[test]
fn pointer_bars_and_child_frames_are_not_windows() {
    with_display(|vm, _| {
        vm.eval_source("(modify-frame-parameters nil '((romacs-pane-header . pill) (tab-bar-lines . 1)))").unwrap();
        let frame = vm.frame_snapshot(960, 800).unwrap();
        let on = |x, y, action, frame_id| {
            let InputEvent::PositionedPointer(mut input) = at(x, y, action) else { unreachable!() };
            input.position.target_frame_id = frame_id;
            super::on_window(&InputEvent::PositionedPointer(input), Some(&frame))
        };
        // A pane header is its window's tab line: Lisp's, as GNU's is.
        let header = &frame.pane_headers.as_ref().expect("pane headers").headers[0];
        let tab = frame.tab_bar.as_ref().expect("a tab bar");
        for action in [button(1, true), button(1, false), wheel(-1.0, 0)] {
            assert!(on(100.0, 300.0, action, 1), "text: {action:?}");
            assert!(on(100.0, px::of(header.y + header.height / 2), action, 1), "pane header: {action:?}");
            assert!(!on(100.0, px::of(tab.height) / 2.0, action, 1), "tab bar: {action:?}");
            assert!(!on(100.0, 300.0, action, 2), "a child frame: {action:?}");
        }
        assert!(!super::on_window(&at(100.0, 300.0, button(1, true)), None), "before the first paint");
    });
}

#[test]
fn pointer_unbound_repeat_wheel_events_match_gnu() {
    with_display(|vm, host| {
        let mut differences = Differences::default();
        let expected = oracle("regressions");
        vm.eval_source("(add-hook 'post-command-hook #'wheel-fixture-note-input)").unwrap();
        for count in [2, 3] {
            setup(vm, host, "single");
            vm.eval_source("(setq romacs--pointer-last nil)").unwrap();
            let actual = command(vm, host, "plain", &vec![wheel(-1.0, 0); count]);
            let case = format!("single/{count}-notches");
            differences.compare(&case, &actual, &expected[&case]);
        }
        differences.assert_match();
    });
}

#[test]
fn pointer_unbound_repeat_click_events_match_gnu() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        vm.eval_source("(progn
            (global-set-key [down-mouse-1] #'wheel-fixture-log)
            (global-set-key [mouse-1] #'wheel-fixture-log)
            (add-hook 'post-command-hook #'wheel-fixture-note-input))").unwrap();
        let actions = [button(1, true), button(1, false)].repeat(2);
        let actual = command(vm, host, "plain", &actions);
        let mut differences = Differences::default();
        differences.compare("click-fallback", &actual, &oracle("regressions")["click-fallback"]);
        differences.assert_match();
    });
}

#[test]
fn pointer_mode_line_string_and_local_map_match_gnu() {
    with_display(|vm, host| {
        vm.eval_source("(modify-frame-parameters nil '((romacs-pane-header . nil)))").unwrap();
        setup(vm, host, "single");
        vm.eval_source("(with-current-buffer (window-buffer) (setq mode-line-format '(\" \" \"rest\")) (force-mode-line-update t))").unwrap();
        paint(vm, host);
        vm.eval_source("(progn
          (global-set-key [mode-line down-mouse-1] #'ignore)
          (global-set-key [down-mouse-1] #'ignore)
          (global-set-key [left-fringe down-mouse-1] #'ignore)
          (global-set-key [mode-line mouse-1] #'wheel-fixture-mode-click)
          (global-set-key [mouse-1] #'wheel-fixture-mode-click)
          (global-set-key [left-fringe mouse-1] #'wheel-fixture-mode-click))").unwrap();
        for site in ["mode-line", "plain", "fringe"] {
            vm.eval_source("(setq romacs--pointer-last nil)").unwrap();
            send(vm, site, &[button(1, true), button(1, false)]);
        }
        // GNU's own line starts with a space; the string is the whole line,
        // as GNU's clicks give it.
        let actual = printed(vm, "(mapcar (lambda (slot) (and slot (cons (substring (car slot) (cdr slot) (1+ (cdr slot))) (cdr slot)))) (reverse wheel-fixture-events))");
        setup(vm, host, "single");
        vm.eval_source("(progn
          (global-unset-key [mode-line mouse-1])
          (setq wheel-fixture-events nil romacs--pointer-last nil)
          (wheel-fixture-bind-mode-click))").unwrap();
        paint(vm, host);
        let mapped = command(vm, host, "mode-click", &[button(1, true), button(1, false)]);
        let expected = oracle("regressions");
        let mut differences = Differences::default();
        differences.compare("mode-line local-map", &mapped, &expected["mode-line-local-map"]);
        differences.compare("mode-line, text and fringe string slots", &actual, &expected["string-slots"]);
        differences.assert_match();
    });
}

#[test]
fn pointer_release_after_deleting_press_window_matches_gnu() {
    with_display(|vm, host| {
        setup(vm, host, "below");
        vm.eval_source("(wheel-fixture-bind-log)").unwrap();
        let route = printed(vm, "(wheel-fixture-coordinates 'plain)");
        send(vm, "plain", &[button(1, true)]);
        vm.eval_source("(progn (delete-window wheel-fixture-target)
          (setq wheel-fixture-target wheel-fixture-origin wheel-fixture-events nil))").unwrap();
        paint(vm, host);
        // Release at the original frame pixel, now inside the surviving window.
        let pixels: Vec<f32> = route.trim_matches(['(', ')'])
            .split_whitespace().map(|value| value.parse().unwrap()).collect();
        let event = translate(at(pixels[0], pixels[1], button(1, false))).unwrap();
        vm.set_host_input(Some(Box::new(PointerInput(VecDeque::from([
            event, CommandEvent::Character(7),
        ])))));
        let _ = vm.host_command().unwrap();
        let actual = printed(vm, "(mapcar #'car wheel-fixture-events)");
        let mut differences = Differences::default();
        differences.compare("release after deleting press window", &actual, &oracle("regressions")["deleted-press-window"]);
        differences.assert_match();
    });
}

struct StampedInput(VecDeque<(HostEvent, Duration)>);

impl HostInput for StampedInput {
    fn input_pending(&mut self) -> bool {
        !self.0.is_empty()
    }

    fn next_event(&mut self, _: Option<Duration>) -> Result<HostEvent, String> {
        let Some((event, delay)) = self.0.pop_front() else {
            return Ok(HostEvent::Timeout);
        };
        std::thread::sleep(delay);
        Ok(event)
    }

    fn redisplay(&mut self, _: HostFrame<'_>) -> Result<Vec<WindowEnd>, String> {
        Ok(vec![])
    }
}

#[test]
fn pointer_click_counts_use_ingress_instead_of_read_time() {
    use romacs_display_protocol::frame_time::{EventTime, observe_platform_now};

    with_display(|vm, host| {
        setup(vm, host, "single");
        let mut differences = Vec::new();
        for (ingress_ms, read_ms, expected) in [(2000, 0, "(1 1)"), (100, 2000, "(1 2)")] {
            vm.eval_source("(setq romacs--pointer-last nil double-click-time 500)").unwrap();
            let second = observe_platform_now();
            let first = EventTime::from_observed_instant(
                second.into_instant().checked_sub(Duration::from_millis(ingress_ms)).unwrap(),
            );
            let event = translate(at(40.0, 25.0, wheel(-1.0, 0))).unwrap();
            vm.set_host_input(Some(Box::new(StampedInput(VecDeque::from([
                (HostEvent::NativeKey(event.clone(), first), Duration::ZERO),
                (HostEvent::NativeKey(event, second), Duration::from_millis(read_ms)),
            ])))));
            let actual = printed(vm, "(list (event-click-count (read-event nil nil 4))
                                            (event-click-count (read-event nil nil 4)))");
            if actual != expected {
                differences.push(format!(
                    "{ingress_ms} ms ingress / {read_ms} ms read delay: expected GNU {expected}, got {actual}"
                ));
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    });
}

/// Frame pixels over WINDOW's pane header: the first on PIECE, a
/// segment's or the tab's name, or with PIECE nil one on no text.
const HEADER_AT: &str = "(defun header-test-at (window piece)
  (let* ((edges (window-pixel-edges window))
         (x (cl-loop for x from 0 below (window-pixel-width window)
                     for hit = (romacs--pane-header-string-at window x)
                     when (if piece (and hit (eq (get-text-property (cdr hit) 'romacs-pane-header-piece (car hit)) piece)) (null hit))
                     return x)))
    (and x (list (+ (nth 0 edges) x 1) (+ (nth 1 edges) (/ (window-tab-line-height window) 2))))))";

/// Press and release mouse-1 at the frame pixels FORM gives, through the
/// command loop as the host delivers them, then paint.
fn click_header(vm: &mut Vm, host: &crate::measure::Host, form: &str) {
    let place = printed(vm, form);
    let pixels: Vec<f32> = place.trim_matches(['(', ')']).split_whitespace()
        .map(|part| part.parse().unwrap_or_else(|_| panic!("{form}: {place}"))).collect();
    let events: VecDeque<_> = [button(1, true), button(1, false)].into_iter()
        .filter_map(|action| translate(at(pixels[0], pixels[1], action))).collect();
    let count = events.len();
    vm.set_host_input(Some(Box::new(PointerInput(events))));
    for _ in 0..count {
        if vm.eval_source("(input-pending-p)").unwrap().is_nil() { break; }
        let outcome = vm.host_command().unwrap();
        assert!(outcome.signal.is_none(), "{form}: {outcome:?}");
    }
    vm.set_host_input(None);
    paint(vm, host);
}

/// A click on a pane header (its window's tab line) selects its pane and
/// acts on the piece under it: on a blank stretch, only the selection; on
/// the buffer's name, its action once the pane was focused; on the
/// diagnostics count, theirs from any pane.
#[test]
fn pointer_tab_line_clicks_select_and_act() {
    with_display(|vm, host| {
        setup(vm, host, "right");
        vm.eval_source("(progn (romacs-pane-header-mode 1) (modify-frame-parameters nil '((romacs-pane-header . pill)))
            (setq header-test-ran nil header-test-diagnostics \" E1\"
                  romacs-pane-header-segments '(tab right-align (diagnostics :var header-test-diagnostics))
                  romacs-pane-header-inactive-segments romacs-pane-header-segments
                  romacs-pane-header-click-actions '((buffer-name header-test-name focused) (diagnostics header-test-diagnostics)))
            (defun header-test-name () (interactive) (push (list 'name (buffer-name)) header-test-ran))
            (defun header-test-diagnostics () (interactive) (push (list 'diagnostics (buffer-name)) header-test-ran)))").unwrap();
        vm.eval_source(HEADER_AT).unwrap();
        paint(vm, host);
        assert_eq!(printed(vm, "(eq (selected-window) wheel-fixture-origin)"), "t");
        let state = |vm: &mut Vm| printed(vm, "(list (eq (selected-window) wheel-fixture-target) (reverse header-test-ran))");
        // A blank stretch of the other pane's header: that pane, nothing more.
        click_header(vm, host, "(header-test-at wheel-fixture-target nil)");
        assert_eq!(state(vm), "(t nil)", "a blank header selects its pane");
        // Its buffer's name, the pane focused now: the name's action, there.
        click_header(vm, host, "(header-test-at wheel-fixture-target 'buffer-name)");
        assert_eq!(state(vm), "(t ((name \"wheel-target\")))");
        // The other pane's name while it is not focused: the selection only.
        click_header(vm, host, "(header-test-at wheel-fixture-origin 'buffer-name)");
        assert_eq!(state(vm), "(nil ((name \"wheel-target\")))");
        // The diagnostics of an unfocused pane: it, and their action there.
        click_header(vm, host, "(header-test-at wheel-fixture-target 'diagnostics)");
        assert_eq!(state(vm), "(t ((name \"wheel-target\") (diagnostics \"wheel-target\")))");
    });
}

fn queue_at_plain(vm: &mut Vm, actions: &[PointerAction]) {
    let coordinates = printed(vm, "(wheel-fixture-coordinates 'plain)");
    let pixels: Vec<f32> = coordinates.trim_matches(['(', ')']).split_whitespace()
        .map(|part| part.parse().unwrap()).collect();
    vm.set_host_input(Some(Box::new(PointerInput(actions.iter()
        .map(|&action| translate(at(pixels[0], pixels[1], action)).unwrap())
        .collect()))));
}

#[test]
fn pointer_readers_preserve_raw_repeat_and_skip_unbound_press() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        vm.eval_source("(progn (global-unset-key [wheel-down])
          (global-unset-key [down-mouse-1]))").unwrap();
        let expected = oracle("regressions");
        let mut differences = Differences::default();
        for (name, form) in [
            ("read-event", "(read-event nil nil 1)"),
            ("read-key-sequence", "(aref (read-key-sequence-vector \"\") 0)"),
        ] {
            vm.eval_source("(setq romacs--pointer-last nil)").unwrap();
            queue_at_plain(vm, &[wheel(-1.0, 0); 2]);
            let actual = printed(vm, &format!(
                "(progn (read-event nil nil 1) (wheel-fixture-event {form}))"
            ));
            differences.compare(name, &actual, &expected[name]);
        }
        queue_at_plain(vm, &[button(1, true), button(1, false)]);
        let actual = printed(vm, "(mapcar (lambda (event) (and event (car-safe event)))
          (list (read-key \"\") (read-event nil nil .35)))");
        differences.compare("read-key followed by read-event", &actual, &expected["read-key"]);
        differences.assert_match();
    });
}

#[test]
fn pointer_unbound_press_does_not_end_macro_recording() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        vm.eval_source("(progn (global-unset-key [down-mouse-1])
          (global-set-key [mouse-1] #'wheel-fixture-log)
          (start-kbd-macro nil))").unwrap();
        queue_at_plain(vm, &[button(1, true), button(1, false)]);
        let _ = vm.host_command().unwrap();
        let actual = printed(vm, "(list defining-kbd-macro (mapcar #'car wheel-fixture-events))");
        let mut differences = Differences::default();
        differences.compare(
            "macro after unbound down", &actual, &oracle("regressions")["macro-after-unbound-down"],
        );
        differences.assert_match();
    });
}

#[test]
fn pointer_coalesced_repeat_wheel_keeps_its_lines() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        vm.eval_source("(progn (wheel-fixture-bind-log) (setq romacs--pointer-last nil))").unwrap();
        send(vm, "plain", &[wheel(-1.0, 0), wheel(-3.0, 0)]);
        let lines = printed(vm, "(mapcar (lambda (event) (list (nth 0 event) (nth 4 event))) (reverse wheel-fixture-events))");
        assert_eq!(lines, "((wheel-down 1) (wheel-down 3))", "a double turn's line count survives its reduction");
    });
}

#[test]
fn pointer_key_ends_a_run_of_clicks() {
    with_display(|vm, host| {
        setup(vm, host, "single");
        vm.eval_source("(setq romacs--pointer-last nil)").unwrap();
        let turn = translate(at(40.0, 25.0, wheel(-1.0, 0))).unwrap();
        vm.set_host_input(Some(Box::new(PointerInput(VecDeque::from([
            turn.clone(), CommandEvent::Character(97), turn,
        ])))));
        let counts = printed(vm, "(list (event-click-count (read-event nil nil 1)) (read-event nil nil 1) (event-click-count (read-event nil nil 1)))");
        assert_eq!(counts, "(1 97 1)", "GNU's button_down_time is zero after a key (keyboard.c:6345)");
    });
}
