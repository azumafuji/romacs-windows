//! Top-level frames against pinned GNU: making, selecting, cycling,
//! hiding and deleting them (`top_frames.el`), evaluated form by form in one
//! session over a host that shows more than one top-level frame, and
//! compared, as printed, with pinned GNU X11's answers (`top_frames.gnu`,
//! `child_frames_oracle.py --probe`).
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::collections::VecDeque;
include!("support/eval.rs");
#[path = "support/gui_probe.rs"]
#[expect(dead_code, reason = "uses a prelude-only VM for the probe")]
mod gui_probe;
#[path = "support/frame_session.rs"]
mod frame_session;
use frame_session::session;

#[path = "support/frame_cases.rs"]
mod frame_cases;
use gui_probe::forms;

#[test]
fn top_level_frames_match_pinned_gnu() {
    let probe = include_str!("top_frames.el");
    let expected: Vec<&str> = forms(include_str!("top_frames.gnu")).collect();
    let mut vm = session(true);
    let failures = frame_cases::differences(
        &mut vm,
        probe,
        &expected,
        None,
        "top_frames.gnu is stale: rerun child_frames_oracle.py --probe",
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A host showing one top-level frame keeps it the only one: `make-frame'
/// without a `parent-frame' is refused, as before a second window exists.
#[test]
fn a_host_with_one_window_refuses_a_second_top_level_frame() {
    let mut vm = session(false);
    let made = vm.eval_source("(condition-case e (romacs--create-frame '((name . \"two\"))) (error (car (cdr e))))").unwrap();
    assert_eq!(made.display().unwrap(), "\"This display shows one top-level frame; a new frame needs a `parent-frame' parameter\"");
    assert_eq!(vm.eval_source("(length (frame-list))").unwrap().display().unwrap(), "1");
}

/// Each top-level frame lays its windows out in its own size: making and
/// sizing a second frame leaves the first frame's windows where they were.
#[test]
fn a_second_frame_leaves_the_first_frames_windows_alone() {
    let mut vm = session(true);
    let edges = "(mapcar (lambda (w) (list (window-pixel-left w) (window-pixel-top w) (window-pixel-width w) (window-pixel-height w))) (window-list F t))";
    vm.eval_source("(setq F (selected-frame))").unwrap();
    let before = vm.eval_source(edges).unwrap().display().unwrap();
    vm.eval_source("(setq G (romacs--create-frame '((width . 30) (height . 8))))").unwrap();
    assert_eq!(vm.eval_source(edges).unwrap().display().unwrap(), before);
    assert_eq!(vm.eval_source("(list (frame-text-cols G) (frame-text-lines G) (frame-text-cols F) (frame-text-lines F))").unwrap().display().unwrap(),
               "(30 8 78 30)");
    vm.eval_source("(delete-frame G)").unwrap();
    assert_eq!(vm.eval_source(edges).unwrap().display().unwrap(), before);
}


/// A display of several top-level frames whose input comes from a script:
/// each event names the id of the frame whose window it came from.
struct Frames {
    events: VecDeque<(HostEvent, u64)>,
    last: Option<u64>,
}

impl HostInput for Frames {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        let (event, frame) = self.events.pop_front().ok_or("host script exhausted")?;
        self.last = Some(frame);
        Ok(event)
    }
    fn event_frame(&mut self) -> Option<u64> { self.last }
    fn top_level_frames(&mut self) -> bool { true }
}

fn key(c: char) -> HostEvent { HostEvent::Key(CommandEvent::Character(c as i64)) }

/// F, the initial frame, selected, and G, a second top-level frame; the
/// script's events then come from frames by id (`frame-id`).
fn two_frames(script: impl FnOnce(u64, u64) -> Vec<(HostEvent, u64)>) -> Vm {
    let mut vm = session(true);
    vm.eval_source("(setq F (selected-frame) G (romacs--create-frame '((name . \"two\"))))").unwrap();
    let g = vm.eval_source("(frame-id G)").unwrap().display().unwrap().parse().unwrap();
    vm.set_host_input(Some(Box::new(Frames { events: script(1, g).into(), last: None })));
    vm
}

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_display(vm, source).unwrap_or_else(|error| format!("VM-ERROR {error}"))
}

/// keyboard.c `kbd_buffer_get_event`: a key from a frame neither the last
/// event's nor the selected one is read after a `switch-frame` to that
/// frame, and later keys from it are not.
#[test]
fn a_key_from_another_frame_is_read_after_its_switch_frame() {
    let mut vm = two_frames(|_, g| vec![(key('a'), g), (key('b'), g)]);
    assert_eq!(eval(&mut vm, "(let* ((e1 (read-event)) (e2 (read-event)) (e3 (read-event))) (list (car-safe e1) (eq (car (cdr e1)) G) e2 e3 (eq last-event-frame G) (eq (selected-frame) F)))"),
               "(switch-frame t 97 98 t t)");
}

fn select_child(vm: &mut Vm) {
    vm.eval_source("(setq C (romacs--create-frame `((parent-frame . ,F) (width . 20) (height . 4))))
                    (select-frame C)").unwrap();
}

/// Typing in the transcript selects its floating composer. Both receive
/// keys from F's native window. Only a key from G should switch frames.
#[test]
fn typing_continues_in_the_selected_child_of_the_host_window() {
    let mut vm = two_frames(|f, g| vec![(key('a'), f), (key('b'), f), (key('c'), g)]);
    assert_eq!(eval(&mut vm, "(read-event)"), "97");
    select_child(&mut vm);
    assert_eq!(eval(&mut vm, "(list (read-event) (eq last-event-frame F) (eq (selected-frame) C))"), "(98 t t)");
    assert_eq!(eval(&mut vm, "(let ((e (read-event))) (list (car-safe e) (eq (nth 1 e) G) (read-event)))"),
               "(switch-frame t 99)");
}

#[test]
fn explicit_focus_redirect_targets_the_parent_even_with_its_child_selected() {
    let mut vm = two_frames(|_, g| vec![(key('a'), g)]);
    vm.eval_source("(redirect-frame-focus G F)").unwrap();
    select_child(&mut vm);
    assert_eq!(eval(&mut vm, "(equal (read-event) (list 'switch-frame F))"), "t");
    assert_eq!(eval(&mut vm, "(read-event)"), "97");
}

#[test]
fn regaining_native_focus_keeps_the_selected_child() {
    let mut vm = two_frames(|_, _| vec![]);
    select_child(&mut vm);
    vm.eval_source("(internal-handle-focus-in (list 'focus-in F))").unwrap();
    assert_eq!(eval(&mut vm, "(list (romacs--take-unread-switch-frame) (eq last-event-frame F))"), "(nil t)");
}

#[test]
fn returning_focus_before_a_pending_switch_preserves_the_child() {
    let mut vm = two_frames(|_, _| vec![]);
    select_child(&mut vm);
    vm.eval_source("(internal-handle-focus-in (list 'focus-in G))
                    (internal-handle-focus-in (list 'focus-in F))").unwrap();
    assert_eq!(eval(&mut vm, "(let ((e (romacs--take-unread-switch-frame)))
                                (when e (handle-switch-frame e))
                                (eq (selected-frame) C))"), "t");
}

/// `read_filtered_event`'s NO-SWITCH-FRAME: `read-char` reads the key and
/// leaves the `switch-frame` for the next read.
#[test]
fn read_char_puts_off_the_switch_frame() {
    let mut vm = two_frames(|_, g| vec![(key('a'), g)]);
    assert_eq!(eval(&mut vm, "(let* ((c (read-char)) (e (read-event))) (list c (car-safe e) (eq (car (cdr e)) G)))"), "(97 switch-frame t)");
}

/// `read_key_sequence`: a `switch-frame` is the sequence when the caller can
/// take one, else it is delayed until after the sequence.
#[test]
fn a_key_sequence_returns_or_delays_the_switch_frame() {
    let mut vm = two_frames(|_, g| vec![(key('a'), g)]);
    assert_eq!(eval(&mut vm, "(let ((k (read-key-sequence nil nil nil t))) (list (length k) (car-safe (aref k 0)) (read-event)))"), "(1 switch-frame 97)");
    let mut vm = two_frames(|_, g| vec![(key('a'), g)]);
    assert_eq!(eval(&mut vm, "(let* ((k (read-key-sequence nil)) (e (read-event))) (list k (car-safe e)))"), "(\"a\" switch-frame)");
}

/// `Finternal_handle_focus_in`: the focus moving to another frame queues
/// its `switch-frame`, read before any host event.
#[test]
fn focus_in_another_frame_queues_its_switch_frame() {
    let mut vm = two_frames(|_, _| vec![]);
    assert_eq!(eval(&mut vm, "(progn (internal-handle-focus-in (list 'focus-in G)) (let ((e (read-event))) (list (car-safe e) (eq (car (cdr e)) G))))"), "(switch-frame t)");
    assert_eq!(eval(&mut vm, "(progn (internal-handle-focus-in (list 'focus-in G)) (romacs--take-unread-switch-frame))"), "nil");
}

/// `handle-switch-frame` selects the event's frame.
#[test]
fn handle_switch_frame_selects_the_frame() {
    let mut vm = two_frames(|_, _| vec![]);
    assert_eq!(eval(&mut vm, "(progn (handle-switch-frame (list 'switch-frame G)) (list (eq (selected-frame) G) (eq (window-frame (selected-window)) G)))"), "(t t)");
}

/// A resize names the frame whose window changed size: only its windows
/// are laid out anew.
#[test]
fn a_resize_lays_out_the_frame_it_names() {
    let mut vm = two_frames(|_, g| vec![(HostEvent::Resize { width: 500, height: 300, scale: 1.0 }, g), (key('x'), 1)]);
    let before = eval(&mut vm, "(list (frame-native-width F) (frame-native-height F))");
    assert_eq!(eval(&mut vm, "(read-event)"), "120");
    assert_eq!(eval(&mut vm, "(list (frame-native-width G) (frame-native-height G))"), "(500 300)");
    assert_eq!(eval(&mut vm, "(list (frame-native-width F) (frame-native-height F))"), before);
}

/// Closing the window of one of two visible frames is GNU's
/// `(delete-frame (FRAME))' event, which `handle-delete-frame' answers.
#[test]
fn closing_one_of_two_frames_is_a_delete_frame_event() {
    let mut vm = two_frames(|_, g| vec![(HostEvent::Closed, g)]);
    assert_eq!(eval(&mut vm, "(let ((e (romacs--read-host-event))) (list (car-safe e) (eq (car (car (cdr e))) G)))"), "(delete-frame t)");
}

/// A focus-in from the host for another frame, then a key from it: the
/// wait ends on the `switch-frame` the focus queued, which is read before
/// the key, so the key reaches the frame it was typed in.
#[test]
fn a_host_focus_in_is_read_as_a_switch_before_the_next_key() {
    let mut vm = two_frames(|_, g| vec![(HostEvent::Focus(true), g), (key('a'), g)]);
    vm.eval_source("(defun handle-focus-in (event) (interactive \"e\") (internal-handle-focus-in event))").unwrap();
    assert_eq!(eval(&mut vm, "(let* ((e1 (read-event)) (e2 (read-event))) (list (car-safe e1) (eq (car (cdr e1)) G) e2))"), "(switch-frame t 97)");
}

/// `do_switch_frame`: selecting another frame from Lisp forgets the last
/// event's frame, so the next key from the frame typed in brings its
/// `switch-frame` back.
#[test]
fn selecting_a_frame_makes_the_next_key_name_its_own() {
    let mut vm = two_frames(|f, _| vec![(key('a'), f), (key('b'), f)]);
    assert_eq!(eval(&mut vm, "(read-event)"), "97");
    assert_eq!(eval(&mut vm, "(progn (select-frame G) (let* ((e1 (read-event)) (e2 (read-event))) (list (car-safe e1) (eq (car (cdr e1)) F) e2)))"),
               "(switch-frame t 98)");
}

/// The key a `switch-frame` went before is pending input until it is read,
/// though the host has nothing more.
#[test]
fn a_key_behind_its_switch_frame_is_pending() {
    let mut vm = two_frames(|_, g| vec![(key('a'), g)]);
    assert_eq!(eval(&mut vm, "(let* ((e (read-event)) (p (input-pending-p)) (k (read-event))) (list (car-safe e) p k (input-pending-p)))"),
               "(switch-frame t 97 nil)");
}

/// Hiding or iconifying the selected top-level frame passes the selection
/// to another visible one, and leaving a minibuffer whose frame an exit
/// hook hid keeps that handoff rather than selecting a window of the
/// hidden frame.
#[test]
fn hiding_the_selected_top_level_frame_selects_another() {
    let mut vm = session(true);
    vm.eval_source("(setq F (selected-frame) G (romacs--create-frame '((width . 30) (height . 8))))").unwrap();
    assert_eq!(eval(&mut vm, "(eq (selected-frame) F)"), "t");
    vm.eval_source("(make-frame-invisible F)").unwrap();
    assert_eq!(eval(&mut vm, "(list (frame-visible-p F) (eq (selected-frame) G))"), "(nil t)");
    vm.eval_source("(make-frame-visible F) (select-frame F) (iconify-frame F)").unwrap();
    assert_eq!(eval(&mut vm, "(list (frame-visible-p F) (eq (selected-frame) G))"), "(icon t)");
    vm.eval_source("(make-frame-visible F) (select-frame F)").unwrap();
    let read = "(let ((minibuffer-exit-hook (list (lambda () (make-frame-invisible F)))) \
                      (executing-kbd-macro t) (unread-command-events (list 13))) \
                  (read-from-minibuffer \"P: \") \
                  (list (frame-visible-p F) (eq (selected-frame) G) (eq (selected-window) (frame-root-window G))))";
    assert_eq!(eval(&mut vm, read), "(nil t t)");
}

/// F, the initial frame, selected, and G, a second top-level frame, over
/// a host with no input; G's id.
fn roots() -> (Vm, u64) {
    let mut vm = session(true);
    vm.eval_source("(setq F (selected-frame) G (romacs--create-frame '((width . 30) (height . 8))))").unwrap();
    let g = eval(&mut vm, "(frame-id G)").parse().unwrap();
    (vm, g)
}

#[test]
fn cycling_frames_wraps_past_excluded_frames_and_honors_minibuffer_focus() {
    let (mut vm, _) = roots();
    vm.eval_source(
        "(setq H (romacs--create-frame '((no-other-frame . t)))
               I (romacs--create-frame '((visibility . icon))))
         (redirect-frame-focus G F)",
    ).unwrap();
    let choices = eval(&mut vm,
        "(list (eq (next-frame F 0) I)
               (eq (next-frame F 'visible) G)
               (eq (previous-frame G) I)
               (eq (previous-frame I) F)
               (eq (next-frame F (minibuffer-window F)) G)
               (eq (next-frame F (minibuffer-window H)) F))");
    assert_eq!(choices, "(t t t t t t)");
}

/// The native host's roots: every live top-level frame by id, hidden ones
/// listed without a window, iconified ones with a minimized one.
#[test]
fn native_roots_list_every_top_level_frame() {
    let vm = Vm::new();
    assert_eq!((vm.selected_root_id(), vm.has_multiple_roots()), (1, false));
    let (mut vm, g) = roots();
    assert_eq!((vm.selected_root_id(), vm.has_multiple_roots()), (1, true));
    let shown = |vm: &mut Vm| vm.native_roots().iter().map(|r| (r.id, r.visible, r.iconified)).collect::<Vec<_>>();
    assert_eq!(shown(&mut vm), [(g, true, false), (1, true, false)]);
    vm.eval_source("(make-frame-invisible G)").unwrap();
    assert_eq!(shown(&mut vm), [(g, false, false), (1, true, false)]);
    vm.eval_source("(iconify-frame G)").unwrap();
    assert_eq!(shown(&mut vm), [(g, true, true), (1, true, false)]);
    vm.eval_source("(make-frame-visible G) (select-frame G)").unwrap();
    assert_eq!(vm.selected_root_id(), g);
    vm.eval_source("(delete-frame G)").unwrap();
    assert_eq!((vm.selected_root_id(), vm.has_multiple_roots(), shown(&mut vm)), (1, false, vec![(1, true, false)]));
}

/// A resize names its frame: the selected one keeps its size and stays
/// selected; a child frame is not a root.
#[test]
fn resize_root_sizes_the_frame_it_names() {
    let (mut vm, g) = roots();
    let f = "(list (frame-native-width F) (frame-native-height F))";
    let before = eval(&mut vm, f);
    vm.resize_root(g, 500, 300).unwrap();
    assert_eq!(eval(&mut vm, "(list (frame-native-width G) (frame-native-height G) (frame-pixel-width G) (frame-pixel-height G) (eq (selected-frame) F))"), "(500 300 500 300 t)");
    assert_eq!(eval(&mut vm, f), before);
    let root = vm.native_roots().into_iter().find(|r| r.id == g).unwrap();
    assert_eq!((root.width, root.height), (500, 300));
    let child: u64 = eval(&mut vm, "(frame-id (romacs--create-frame (list (cons 'parent-frame F) '(width . 10) '(height . 2))))").parse().unwrap();
    assert!(vm.resize_root(child, 200, 100).is_err());
}

/// The focus moving to a root runs its focus event, as frame.el handles
/// it: `frame-focus-state' follows, the hooks run, and focus-in queues the
/// frame's `switch-frame' without selecting it yet.
#[test]
fn focus_root_runs_the_focus_event() {
    let (mut vm, g) = roots();
    vm.eval_source("(defun handle-focus-in (event) (interactive \"e\") (internal-handle-focus-in event)
                      (modify-frame-parameters (nth 1 event) '((last-focus-update . t))) (run-hooks 'focus-in-hook))
                    (defun handle-focus-out (event) (interactive \"e\")
                      (modify-frame-parameters (nth 1 event) '((last-focus-update))) (run-hooks 'focus-out-hook))
                    (setq seen nil focus-in-hook (list (lambda () (push 'in seen))) focus-out-hook (list (lambda () (push 'out seen))))").unwrap();
    vm.focus_root(1, false).unwrap();
    vm.focus_root(g, true).unwrap();
    assert_eq!(eval(&mut vm, "(let ((e (romacs--take-unread-switch-frame))) (list (frame-parameter F 'last-focus-update) (frame-parameter G 'last-focus-update) seen (eq (selected-frame) F) (car-safe e) (eq (nth 1 e) G)))"),
               "(nil t (in out) t switch-frame t)");
    let focused: Vec<(u64, bool)> = vm.native_roots().iter().map(|r| (r.id, r.focused)).collect();
    assert_eq!(focused, [(g, true), (1, false)]);
}

/// Closing one of two roots' windows is `handle-delete-frame`'s; closing
/// the last runs no Lisp and leaves the session's end to the host.
#[test]
fn close_root_deletes_one_of_several_frames() {
    let (mut vm, g) = roots();
    vm.eval_source("(defun handle-delete-frame (event) (interactive \"e\") (delete-frame (car (car (cdr event))) t))").unwrap();
    assert_eq!(vm.close_root(g), Ok(true));
    assert_eq!(eval(&mut vm, "(list (frame-live-p G) (length (frame-list)))"), "(nil 1)");
    assert_eq!(vm.close_root(1), Ok(false));
    assert_eq!(eval(&mut vm, "(frame-live-p F)"), "pgtk");
}

#[test]
fn deleting_a_root_retires_its_window_tree_and_runs_only_its_hooks() {
    let (mut vm, g) = roots();
    vm.eval_source(
        "(setq C (romacs--create-frame `((parent-frame . ,G)))
               D (romacs--create-frame `((parent-frame . ,C)))
               windows (list (frame-root-window G) (frame-root-window C)
                             (frame-root-window D) (minibuffer-window G)))
         (romacs--host-minibuffer D)
         (select-frame D)",
    ).unwrap();
    vm.set_gc_stress(1);
    let deleted = eval(&mut vm,
        "(let (seen)
           (let ((delete-frame-functions
                  (list (lambda (f) (garbage-collect) (push (list 'before (eq f G) (eq D (selected-frame))) seen))))
                 (after-delete-frame-functions
                  (list (lambda (f) (push (list 'after (eq f G) (eq F (selected-frame))) seen)))))
             (delete-frame G))
           (list (nreverse seen) (equal (frame-list) (list F))
                 (mapcar #'frame-live-p (list G C D)) (mapcar #'window-live-p windows)
                 (window-live-p (minibuffer-window F))))");
    assert_eq!(deleted, "(((before t t) (after t t)) t (nil nil nil) (nil nil nil nil) t)");
    assert_eq!(vm.root_size(g), None);
}

#[test]
fn queued_input_and_repeat_close_die_with_their_frame() {
    let mut vm = two_frames(|a, b| vec![
        (HostEvent::Closed, b), (key('x'), b), (HostEvent::Closed, b), (key('y'), a),
    ]);
    assert_eq!(eval(&mut vm, "(car (romacs--read-host-event))"), "delete-frame");
    assert_eq!(eval(&mut vm, "(progn (delete-frame G) (list (read-event) (eq F (selected-frame))))"), "(121 t)");
}

#[test]
fn a_peer_resize_during_a_read_changes_only_its_own_scale() {
    let mut vm = two_frames(|a, b| vec![
        (HostEvent::Resize { width: 800, height: 500, scale: 2.0 }, b), (key('z'), a),
    ]);
    assert_eq!(eval(&mut vm, "(read-event)"), "122");
    assert_eq!(eval(&mut vm, "(list (= (romacs-device-scale F) 1) (= (romacs-device-scale G) 2) (eq F (selected-frame)))"), "(t t t)");
}

#[test]
fn window_failure_during_a_prompt_is_never_a_request_to_quit() {
    let mut vm = two_frames(|f, g| vec![(HostEvent::WindowFailed, g), (key('q'), f)]);
    assert_eq!(eval(&mut vm, "(let ((e (read-event))) (list (car e) (eq (car (cdr e)) G) (eq (selected-frame) F)))"),
               "(romacs-window-failed t t)");
    assert_eq!(eval(&mut vm, "(read-event)"), "113");
}

#[test]
fn title_counts_visible_and_iconified_peers_only() {
    let (mut vm, g) = roots();
    vm.eval_source(r#"(setq noninteractive nil frame-title-format '(multiple-frames "many" "one"))"#).unwrap();
    let title = |vm: &mut Vm, frame| vm.frame_title_for(frame).unwrap().unwrap();
    let many = vm.frame_title_key().unwrap();
    assert_eq!(title(&mut vm, 1), "many");
    assert_eq!(title(&mut vm, g), "many");
    vm.eval_source("(make-frame-invisible G)").unwrap();
    let one = vm.frame_title_key().unwrap();
    assert_ne!(one, many);
    assert_eq!(title(&mut vm, 1), "one");
    vm.eval_source("(iconify-frame G)").unwrap();
    assert_eq!(title(&mut vm, 1), "many");
    vm.eval_source("(delete-frame G)").unwrap();
    assert_eq!(title(&mut vm, 1), "one");
}

#[test]
fn window_navigation_distinguishes_explicit_frames_and_excluded_minibuffers() {
    let mut vm = session(true);
    let result = eval(&mut vm,
        "(let* ((origin (selected-window))
                (away (romacs--create-frame '((width . 30) (height . 8))))
                (first (frame-first-window away))
                (mini (minibuffer-window away)))
           (list (eq (next-window origin t away) first)
                 (eq (previous-window origin t away) first)
                 (eq (previous-window first t away) mini)
                 (eq (next-window mini 'lambda away) first)
                 (eq (previous-window mini 'lambda away) first)
                 (equal (window-list away t mini) (list mini first))
                 (eq (previous-window origin nil t) first)
                 (eq (next-window first nil t) origin)))");
    assert_eq!(result, "(t t t t t t t t)");
}

#[test]
fn visible_neighbors_keep_the_position_of_a_hidden_frame() {
    let mut vm = session(true);
    let result = eval(&mut vm,
        "(let* ((oldest (selected-window))
                (hidden (romacs--create-frame nil))
                (middle (frame-first-window hidden))
                (newest (frame-first-window (romacs--create-frame nil))))
           (make-frame-invisible hidden)
           (list (eq (next-window middle nil 'visible) oldest)
                 (eq (previous-window middle nil 'visible) newest)
                 (eq (next-window middle) middle)
                 (eq (previous-window middle nil t) newest)))");
    assert_eq!(result, "(t t t t)");
}

#[test]
fn navigation_uses_the_starting_minibuffer_group_and_zero_includes_icons() {
    let mut vm = session(true);
    let result = eval(&mut vm,
        "(let* ((origin (selected-window))
                (away (romacs--create-frame nil))
                (first (frame-first-window away))
                (mini (minibuffer-window away))
                (borrower (romacs--create-frame (list (cons 'minibuffer mini)))))
           (list (eq (next-window first t) mini)
                 (eq (previous-window first t) mini)
                 (eq (next-window (frame-first-window borrower) t) first)
                 (progn (iconify-frame away)
                        (eq (previous-window origin nil 0) first))
                 (eq (previous-window origin nil 'visible) (frame-first-window borrower))))");
    assert_eq!(result, "(t t t t t)");
}

#[test]
fn active_minibuffer_follows_the_prompt_during_a_temporary_frame_switch() {
    let (mut vm, _) = roots();
    let result = eval(&mut vm,
        "(let ((minibuffer-setup-hook
                (list (lambda ()
                        (select-frame G)
                        (setq probe-order
                              (list (eq (next-window (frame-first-window F)) (minibuffer-window F))
                                    (eq (next-window (frame-first-window G)) (frame-first-window G))))
                        (select-frame F))))
               (executing-kbd-macro t) (unread-command-events (list 13)))
           (read-from-minibuffer \"P: \")
           probe-order)");
    assert_eq!(result, "(t t)");
}
