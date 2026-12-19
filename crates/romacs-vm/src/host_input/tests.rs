use super::*;

struct Keys(Vec<i64>);
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool { true }
    fn redisplay(&mut self, _: HostFrame) -> std::result::Result<Vec<crate::WindowEnd>, String> { Ok(Vec::new()) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> std::result::Result<HostEvent, String> {
        Ok(HostEvent::Key(CommandEvent::Character(self.0.remove(0))))
    }
}

/// Keys whose every redisplay takes the next of its durations.
struct SlowPaint(Vec<i64>, Vec<u64>);
impl HostInput for SlowPaint {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> std::result::Result<Vec<crate::WindowEnd>, String> {
        std::thread::sleep(std::time::Duration::from_millis(self.1.remove(0)));
        Ok(Vec::new())
    }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> std::result::Result<HostEvent, String> {
        Ok(HostEvent::Key(CommandEvent::Character(self.0.remove(0))))
    }
}

#[test]
fn a_current_frame_settles_a_mark_even_when_no_time_elapsed() {
    let mut vm = Vm::new();
    vm.redisplay_found_current(std::time::Duration::from_micros(3));
    assert_eq!(shown(&mut vm, "(romacs--redisplay-since-mark t)"), "nil");
    vm.redisplay_found_current(std::time::Duration::ZERO);
    vm.redisplay_found_current(std::time::Duration::from_micros(7));
    assert_eq!(shown(&mut vm, "(romacs--redisplay-since-mark)"), "0");
    // Resetting counters does not consume, renew or forget a profiling mark.
    vm.eval_source("(romacs--display-stats t)").unwrap();
    assert_eq!(shown(&mut vm, "(romacs--redisplay-since-mark t)"), "0");
    assert_eq!(shown(&mut vm, "(romacs--redisplay-since-mark)"), "nil");
}

/// `romacs--redisplay-since-mark` answers the first redisplay after its
/// mark, not a later one, and nil after a new mark until one runs. The
/// first paints for 100 ms and the second at once, so an answer of 100
/// ms or more is the first's.
#[test]
fn the_first_redisplay_after_a_mark_is_timed() {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_host_input(Some(Box::new(SlowPaint(vec![120, 121], vec![100, 0]))));
    let got = shown(&mut vm, "(list (romacs--redisplay-since-mark t) (romacs--redisplay-since-mark)
                            (progn (romacs--read-host-event) (romacs--read-host-event) (romacs--redisplay-since-mark t))
                            (romacs--redisplay-since-mark))");
    let words: Vec<&str> = got.trim_matches(|c| c == '(' || c == ')').split(' ').collect();
    assert_eq!((words[0], words[1], words[3]), ("nil", "nil", "nil"), "{got}");
    let first: u64 = words[2].parse().expect(&got);
    assert!(first >= 100_000, "{got}");
}

/// A read that waits for input redisplays inside the bracket
/// `romacs--display-stats` counts: a cycle a read, each visiting the
/// frame's windows.
#[test]
fn a_reads_redisplay_is_a_counted_cycle() {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_host_input(Some(Box::new(SlowPaint(vec![120, 121], vec![0, 0]))));
    let got = vm
        .eval_source("(progn (romacs--read-host-event) (romacs--read-host-event)
                             (let ((stats (romacs--display-stats)))
                               (list (cdr (assq 'cycles stats)) (> (cdr (assq 'windows-visited stats)) 1))))")
        .unwrap();
    assert_eq!(got.display().unwrap(), "(2 t)");
}

/// A collection in a prompt's redisplay runs with the host taken for the
/// read, so no key can be seen: its record says so rather than nothing.
#[test]
fn a_collection_in_a_prompts_redisplay_is_recorded_as_met() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_host_input(Some(Box::new(SlowPaint(vec![120], vec![0]))));
    vm.eval_source("(setq mode-line-format '(:eval (progn (garbage-collect) \"m\")))").unwrap();
    vm.take_collections();
    vm.ui.idle_since = Some(crate::host::monotonic());
    vm.eval_source("(romacs--read-host-event)").unwrap();
    let taken = vm.take_collections();
    let got = vm.display(taken).unwrap();
    assert!(got.contains(" redisplay "), "{got}");
}

/// The T2 continuation path (`t2_dispatch`) also routes the read to engine
/// control: a T2 primitive's callback `apply`s it with no arguments.
#[test]
fn t2_continuation_reaches_the_read_as_engine_control() {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_collection_floor(1);
    vm.set_host_input(Some(Box::new(Keys(vec![120]))));
    let got = shown(&mut vm, "(let ((keep (list 5 6))) (list (romacs--t2-assoc nil '((romacs--read-host-event)) #'apply) keep))");
    assert_eq!(got, "((romacs--read-host-event) (5 6))");
}

/// A host that answers with EVENTS in turn, no input ever pending, so
/// every read redisplays first.
struct Events(std::collections::VecDeque<HostEvent>);
impl HostInput for Events {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> std::result::Result<Vec<crate::WindowEnd>, String> { Ok(Vec::new()) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> std::result::Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "host script exhausted".into())
    }
}
fn waiting(events: Vec<HostEvent>) -> Vm {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_host_input(Some(Box::new(Events(events.into()))));
    vm
}
fn shown(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).map_or_else(|e| format!("VM-ERROR {e}"), |v| v.display().unwrap())
}

#[test]
fn pending_input_with_current_echo_skips_the_display_calls() {
    let mut vm = Vm::new();
    vm.set_host_input(Some(Box::new(Keys(vec![120]))));
    assert_eq!(shown(&mut vm, "(progn
        (setq romacs--echo-shown (current-message) echo-calls 0 state-calls 0)
        (defun romacs--wait-state () (setq state-calls (1+ state-calls)) nil)
        (defun romacs--echo-sync () (setq echo-calls (1+ echo-calls)) nil)
        (list (romacs--read-host-event) echo-calls state-calls))"), "(120 0 0)");
}

/// The stand-in exposes only the quit. The native events in HELD stay
/// outside both the readiness and event operations.
struct HeldKeys(
    Vec<HostEvent>,
    // CELL(Plain)
    std::rc::Rc<std::cell::Cell<usize>>,
);

impl HostInput for HeldKeys {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame<'_>) -> std::result::Result<Vec<crate::WindowEnd>, String> {
        self.1.set(self.1.get() + 1);
        Ok(Vec::new())
    }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> std::result::Result<HostEvent, String> {
        assert_eq!(self.0.len(), 2);
        assert_eq!(self.1.get(), 1, "paint before taking C-g");
        Ok(HostEvent::Key(CommandEvent::Character(QUIT_CHAR)))
    }
}

#[test]
fn hidden_keys_do_not_prevent_a_paint_before_quit() {
    use romacs_display_protocol::frame_time::observe_platform_now;
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    let keys = [97, 98].map(|key| HostEvent::NativeKey(CommandEvent::Character(key), observe_platform_now()));
    let paints = std::rc::Rc::new(std::cell::Cell::new(0));
    vm.set_host_input(Some(Box::new(HeldKeys(keys.into(), paints.clone()))));
    assert_eq!(shown(&mut vm, "(romacs--read-host-event)"), "7");
    assert_eq!(paints.get(), 1);
    assert!(vm.take_typing_outcomes().is_empty());
}

/// The wait's own Lisp (the wait-state probe, echo-sync) and a
/// redisplay's run as requests and may collect: the read still answers.
#[test]
fn the_waits_lisp_may_collect() {
    let mut vm = waiting(vec![HostEvent::Key(CommandEvent::Character(120))]);
    shown(&mut vm, "(progn (defun romacs--wait-state () (garbage-collect) (format \"%S\" (list 1 2)))
                           (defun romacs--echo-sync () (garbage-collect) nil)
                           (setq mode-line-format '(:eval (progn (garbage-collect) \"m\"))))");
    vm.set_gc_stress(0);
    let before = vm.heap_stats().collections;
    assert_eq!(shown(&mut vm, "(list (romacs--read-host-event) (make-string 2 ?k))"), "(120 \"kk\")");
    assert!(vm.heap_stats().collections > before, "the wait's Lisp collected");
    assert!(vm.ui.has_keyboard(), "the host is back after the read");
}

/// A resize while waiting resizes the root window (Lisp, a request) and
/// the frame, then redisplays and goes on waiting.
#[test]
fn a_resize_during_the_wait_resizes_and_waits_on() {
    let mut vm = waiting(vec![HostEvent::Resize { width: 1000, height: 700, scale: 1.0 }, HostEvent::Key(CommandEvent::Character(120))]);
    vm.set_gc_stress(0);
    assert_eq!(shown(&mut vm, "(romacs--read-host-event)"), "120");
    let native = vm.top_geometry(vm.selected_top_frame()).unwrap();
    assert_eq!((native.width, native.height), (1000, 700));
}

/// A closed frame ends the wait with `quit`, its data telling it from a
/// C-g's, and the host is back afterwards.
#[test]
fn a_closed_frame_quits_the_wait() {
    let mut vm = waiting(vec![HostEvent::Closed]);
    assert_eq!(shown(&mut vm, "(condition-case e (romacs--read-host-event) (quit e))"), "(quit . frame-closed)");
    assert!(vm.ui.has_keyboard(), "the host is back after the quit");
}

/// A read from a redisplay's Lisp, inside a wait, sees no host and reads
/// nil; the outer read still gets its key.
#[test]
fn a_nested_read_sees_no_host() {
    let mut vm = waiting(vec![HostEvent::Key(CommandEvent::Character(120))]);
    shown(&mut vm, "(setq nested 'unread mode-line-format '(:eval (progn (setq nested (list (romacs--read-host-event))) \"m\")))");
    assert_eq!(shown(&mut vm, "(list (romacs--read-host-event) nested)"), "(120 (nil))");
    assert!(vm.ui.has_keyboard(), "the host is back after the read");
}

/// A wait holds the UI's last host: a detach of the keyboard then keeps
/// the key, and dropping the wait (as a panic in it does) is the detach
/// that removes it.
#[test]
fn a_wait_keeps_the_ui_through_a_detach() {
    let mut vm = Vm::new();
    vm.set_host_input(Some(Box::new(Keys(vec![]))));
    assert!(vm.ui.begin_wait(None));
    vm.set_host_input(None);
    assert!(!vm.ui.detached() && !vm.ui.has_keyboard(), "the waiting host keeps the UI");
    vm.ui.set(None, |ui| &mut ui.host_wait);
    assert!(vm.ui.detached(), "the wait held the last host");
}

#[test]
fn a_pending_quit_precedes_the_deferred_key_and_keeps_its_frame() {
    let key = |n| HostEvent::Key(CommandEvent::Character(n));
    let mut vm = waiting(vec![key(122)]);
    vm.ui.deferred_key = Some((key(120), 17));
    assert!(vm.ui.input_pending());
    assert!(vm.ui.begin_wait(None));
    assert!(!vm.ui.begin_wait(None));
    let quit = key(QUIT_CHAR);
    assert_eq!(vm.ui.read_key(Some(quit.clone()), None), (Ok(quit), None));
    assert_eq!(vm.ui.read_key(None, None), (Ok(key(120)), Some(17)));
    assert_eq!(vm.ui.read_key(None, None), (Ok(key(122)), None));
    assert_eq!(vm.ui.restore_keyboard(Err("cancelled".into())), Err("cancelled".into()));
    assert!(vm.ui.has_keyboard());
    vm.ui.deferred_key = Some((key(121), 18));
    vm.ui.discard_input(&[18]);
    assert!(vm.ui.deferred_key.is_some());
    vm.ui.discard_input(&[]);
    assert!(!vm.ui.input_pending());
}

#[test]
fn prompt_redisplay_rechecks_deadlines_and_requeued_input() {
    for edit in [
        "(aset tm 2 7)",
        "(aset tm 0 t)",
        "(setq timer-idle-list (list tm))",
        "(setq unread-command-events '(42))",
    ] {
        let mut vm = waiting(vec![HostEvent::Key(CommandEvent::Character(120))]);
        vm.install_lisp_prelude().unwrap();
        let source = format!("(progn
             (setq tm (vector nil 0 42 0 nil 'ignore nil nil 0 nil)
                   timer-list (romacs--timer-insert tm nil nil nil)
                   timer-idle-list nil
                   mode-line-format '(:eval (progn {edit} \"m\")))
             (list (romacs--read-host-event) (romacs--read-host-event)))");
        assert_eq!(shown(&mut vm, &source), "(nil 120)", "{edit}");
    }
}
