use super::*;

fn root_key(emacs_frame_id: u64, ch: char) -> InputEvent {
    use romacs_display_runtime::host_types::FrontendKey;
    InputEvent::Key { key: FrontendKey::Character(ch), modifiers: 0, pressed: true, emacs_frame_id }
}

#[test]
fn peer_reads_pass_prompt_typeahead_without_taking_its_receipt() {
    use romacs_display_protocol::input_progress::InputDelivery;
    let delivery = InputDelivery::new();
    let receipt = delivery.receipt();
    let mut shared = Shared::default();
    shared.pending.extend([
        InputEvent::Tracked { event: Box::new(root_key(2, 'a')), delivery },
        InputEvent::WindowFocus { focused: true, emacs_frame_id: 2 },
        root_key(1, 'x'),
    ]);
    shared.reserve_prompt(2);
    let (sender, input) = crossbeam_channel::unbounded();
    sender.send(root_key(2, 'b')).unwrap();
    take_arrivals(&mut shared, &input, None);
    let shared = RefCell::new(shared);
    let read = || {
        let event = next_event(&shared, &input, None, &crossbeam_channel::never(), Some(Duration::ZERO), &[]).unwrap();
        (event, shared.borrow().event_frame)
    };
    let key = |byte: u8| HostEvent::Key(CommandEvent::Character(i64::from(byte)));
    assert_eq!(read(), (HostEvent::Focus(true), Some(2)));
    assert_eq!(read(), (key(b'x'), Some(1)));
    assert!(!input_waits(&shared.borrow()) && !key_waits(&shared.borrow()));
    // A peer's prefix read pulls the next key straight from the channel.
    sender.send(root_key(2, 'c')).unwrap();
    sender.send(root_key(1, 's')).unwrap();
    assert_eq!(read(), (key(b's'), Some(1)));
    assert_eq!(read(), (HostEvent::Timeout, None));
    assert!(!receipt.taken());
    shared.borrow_mut().release_input();
    assert!(!receipt.taken());
    assert_eq!(read(), (key(b'a'), Some(2)));
    assert!(receipt.taken());
    assert_eq!(read(), (key(b'b'), Some(2)));
    assert_eq!(read(), (key(b'c'), Some(2)));
}

#[test]
fn a_peer_discard_leaves_the_prompts_keys_and_quit_alone() {
    use romacs_display_protocol::input_progress::InputDelivery;
    let cutoff = InputCutoff::default();
    let mut shared = Shared::default();
    shared.reserve_prompt(2);
    let queued = |root, c| InputEvent::Tracked {
        event: Box::new(root_key(root, c)),
        delivery: InputDelivery::new().with_generation(cutoff.current()),
    };
    let delivery = InputDelivery::new().with_generation(cutoff.current());
    let receipt = delivery.receipt();
    shared.enqueue(InputEvent::Tracked { event: Box::new(root_key(2, 'a')), delivery });
    shared.enqueue(crate::quit::quit_key(2));
    shared.enqueue(queued(1, 'x'));
    let (sender, input) = crossbeam_channel::unbounded();
    sender.send(queued(2, 'b')).unwrap();
    sender.send(queued(1, 'y')).unwrap();
    let old = queued(2, 'd');
    assert_eq!(shared.reserved_roots(), &[0, 2]);
    cutoff.discard_except(shared.reserved_roots());
    let cut = cutoff.discard_except(shared.reserved_roots());
    sender.send(queued(2, 'c')).unwrap();
    discard_pending(&mut shared, &input, &cutoff, cut);
    assert!(!receipt.taken());
    assert!(shared.pending.is_empty());
    assert!(shared.prompt_quits(|root| root == 2));
    shared.release_input();
    assert!(!cutoff.is_discarded(&old));
    cutoff.discard_now();
    assert!(cutoff.is_discarded(&old));
    let keys: Vec<_> = shared.pending.drain(..).filter_map(crate::native::translate).collect();
    let key = |c: u8| CommandEvent::Character(i64::from(c));
    assert_eq!(keys, [key(b'a'), key(b'b'), key(b'c')]);
    assert!(receipt.taken());
}

#[test]
fn resuming_a_prompt_protects_two_peers_suffixes_and_their_receipts() {
    use romacs_display_protocol::input_progress::InputDelivery;
    let delivery = InputDelivery::new();
    let receipt = delivery.receipt();
    let mut shared = Shared::default();
    shared.reserve_prompt(2);
    shared.enqueue(InputEvent::Tracked { event: Box::new(root_key(1, 'b')), delivery });
    shared.enqueue(root_key(2, 'z'));
    shared.resume_prompt([3, 1].into_iter());
    let shared = RefCell::new(shared);
    let (sender, input) = crossbeam_channel::unbounded();
    sender.send(crate::quit::quit_key(3)).unwrap();
    sender.send(root_key(1, 'x')).unwrap();
    sender.send(root_key(0, 'y')).unwrap();
    let read = || {
        let event = next_event(&shared, &input, None, &crossbeam_channel::never(), Some(Duration::ZERO), &[]).unwrap();
        (event, shared.borrow().event_frame)
    };
    let key = |n: u8| HostEvent::Key(CommandEvent::Character(i64::from(n)));
    assert_eq!(read(), (key(b'z'), Some(2)));
    assert_eq!(read(), (key(b'y'), None));
    assert_eq!(read(), (HostEvent::Timeout, None));
    assert!(!shared.borrow_mut().prompt_quits(|_| panic!("peer quit went to the prompt")));
    shared.borrow_mut().release_input();
    assert!(!receipt.taken());
    assert_eq!(read(), (key(b'b'), Some(1)));
    assert!(receipt.taken());
    assert_eq!(read(), (key(7), Some(3)));
    assert_eq!(read(), (key(b'x'), Some(1)));
    assert_eq!(read(), (HostEvent::Timeout, None));
}

#[test]
fn a_prompt_discard_keeps_both_peers_suffixes_in_transit() {
    use romacs_display_protocol::input_progress::InputDelivery;
    let cutoff = InputCutoff::default();
    let mut shared = Shared::default();
    shared.resume_prompt([3, 1].into_iter());
    let old = |root| InputEvent::Tracked {
        delivery: InputDelivery::new().with_generation(cutoff.current()),
        event: Box::new(root_key(root, 'b')),
    };
    let (sender, input) = crossbeam_channel::unbounded();
    sender.send(old(1)).unwrap();
    sender.send(old(0)).unwrap();
    let late = old(3);
    let stale = old(2);
    let cut = cutoff.discard_except(shared.reserved_roots());
    discard_pending(&mut shared, &input, &cutoff, cut);
    sender.send(late).unwrap();
    sender.send(stale).unwrap();
    take_arrivals(&mut shared, &input, Some(&cutoff));
    assert!(shared.pending.is_empty());
    shared.release_input();
    let roots: Vec<_> = shared.pending.iter().map(crate::native::event_root).collect();
    assert_eq!(roots, [Some(1), Some(3)]);
}

#[test]
fn only_the_prompt_roots_quits_wake_it_once_per_press() {
    use crate::quit::{is_quit_char, quit_key};
    use romacs_display_protocol::input_progress::InputDelivery;
    let mut shared = Shared::default();
    shared.pending.extend([root_key(2, 'a'), quit_key(2), quit_key(1), root_key(2, 'b')]);
    shared.reserve_prompt(2);
    let delivery = InputDelivery::new();
    let receipt = delivery.receipt();
    shared.enqueue(InputEvent::Tracked { event: Box::new(quit_key(2)), delivery });
    let mut roots = vec![];
    assert!(shared.prompt_quits(|root| { roots.push(root); true }));
    assert_eq!(roots, [2, 2]);
    assert!(receipt.taken());
    assert!(!shared.prompt_quits(|_| panic!("replayed quit")));
    assert_eq!(shared.pending.len(), 1);
    let peer = shared.pending.front().unwrap();
    assert_eq!(crate::native::event_root(peer), Some(1));
    assert!(is_quit_char(peer));
    shared.release_input();
    let keys: Vec<_> = shared.pending.into_iter().filter_map(crate::native::translate).collect();
    assert_eq!(keys, [i64::from(b'a'), i64::from(b'b'), romacs_vm::QUIT_CHAR].map(CommandEvent::Character));
}

#[test]
fn a_startup_prompt_releases_the_launcher_before_reading_its_answer() {
    let replies = Rc::new(std::cell::Cell::new(0));
    let sent = replies.clone();
    let mut shared = Shared {
        launch_reply: Some(Box::new(move || { sent.set(sent.get() + 1); Ok(()) })),
        in_flight: Some((7, std::time::Instant::now())),
        ..Shared::default()
    };
    shared.settled = Some(7);
    shared.in_flight = Some((8, std::time::Instant::now()));
    assert_eq!(shared.launch_wait().unwrap(), None);
    assert_eq!(replies.get(), 1);
    shared.report_ready().unwrap();
    assert_eq!(replies.get(), 1, "the outer loop cannot announce twice");
}

#[test]
fn a_closed_frame_answers_every_later_read_at_once() {
    let mut shared = Shared::default();
    shared.pending.push_back(InputEvent::WindowClose { emacs_frame_id: 0 });
    shared.pending.push_back(InputEvent::WindowClose { emacs_frame_id: 0 });
    let Next::Event(event) = next_queued(&mut shared) else { panic!("queued event first") };
    assert_eq!(classify(&event, None, false), Some(HostEvent::Closed));
    shared.closed = true; // what GuiHost::note records for that event
    for _ in 0..3 {
        assert!(matches!(next_queued(&mut shared), Next::Closed), "a later read must not wait");
    }
    assert_eq!(shared.pending.len(), 1, "nothing more is consumed once closed");
    assert!(matches!(next_queued(&mut Shared::default()), Next::Wait));
}

/// Looking for input leaves every event queued, in order: a click on
/// a pane header is the loop's though no read returns it, and a key
/// release stays ahead of the key after it. Only what a read returns
/// is input. The look used to drop every event a prompt ignores.
#[test]
fn looking_for_input_keeps_every_event() {
    use romacs_display_runtime::host_types::FrontendKey;
    use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
    let click = InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition { x: 17.0, y: 765.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
        action: PointerAction::Button { button: 1, pressed: false, modifiers: 0 } });
    let key = |pressed| InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed, emacs_frame_id: 1 };
    let (sender, input) = crossbeam_channel::unbounded();
    let mut shared = Shared::default();
    sender.send(click).unwrap();
    sender.send(key(false)).unwrap();
    take_arrivals(&mut shared, &input, None);
    assert!(!input_waits(&shared) && !key_waits(&shared), "a click and a release are no input");
    sender.send(key(true)).unwrap();
    take_arrivals(&mut shared, &input, None);
    assert!(input_waits(&shared) && key_waits(&shared));
    let kinds: Vec<_> = shared.pending.iter().map(|event| match event {
        InputEvent::PositionedPointer(_) => "click",
        InputEvent::Key { pressed: false, .. } => "release",
        InputEvent::Key { pressed: true, .. } => "key",
        _ => "other",
    }).collect();
    assert_eq!(kinds, ["click", "release", "key"]);
}

#[test]
fn a_key_taken_behind_a_click_meets_the_stall() {
    use romacs_display_protocol::{frame_time::observe_platform_now, input_progress::InputDelivery};
    use romacs_display_runtime::host_types::FrontendKey;
    use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
    // This starts the process-wide watchdog. Other prompt tests wait
    // for input too, so run with its own queue and watchdog thread.
    const CHILD: &str = "ROMACS_PROMPT_STALL_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "prompt::tests::a_key_taken_behind_a_click_meets_the_stall", "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    let watchdog = std::time::Instant::now();
    romacs_vm_gui::watchdog::start(Duration::from_millis(1), watchdog);
    let ingress = observe_platform_now();
    let (keys, input) = crossbeam_channel::unbounded();
    keys.send(InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition { x: 17.0, y: 17.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
        action: PointerAction::Button { button: 1, pressed: true, modifiers: 0 },
    })).unwrap();
    keys.send(InputEvent::Tracked {
        event: Box::new(InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed: true, emacs_frame_id: 1 }),
        delivery: InputDelivery::with_ingress(Some(ingress)),
    }).unwrap();
    std::thread::sleep(Duration::from_millis(2));
    let event = next_event(&RefCell::new(Shared::default()), &input, None, &crossbeam_channel::never(), Some(Duration::ZERO), &[]);
    assert!(matches!(event, Ok(HostEvent::NativeKey(_, at)) if at == ingress), "{event:?}");
    let (lines, _) = romacs_vm::host::take_stalls(true);
    let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(line["met"], "key", "{lines:?}");
    assert!(line["met_ms"].as_u64().unwrap() >= 2, "{line}");
}

/// A queued special event is not input: only an event a read returns is.
#[test]
fn special_events_are_not_pending_input() {
    let model = InputEvent::Model { id: 3, event: romacs_display_protocol::model::ModelEvent::Readiness { current: true, rev: 1, req: 0 } };
    let focus = InputEvent::WindowFocus { focused: true, emacs_frame_id: 0 };
    assert!(special(&model) && special(&focus));
    assert!(!special(&InputEvent::WindowClose { emacs_frame_id: 0 }));
}

/// A read that first gets an event a prompt ignores (a key release)
/// goes on watching its processes: output that arrives next ends the
/// read at once, not at its time limit.
#[test]
fn an_ignored_event_keeps_the_processes_watched() {
    use romacs_display_runtime::host_types::FrontendKey;
    use std::os::fd::AsRawFd;
    // poll.h's POLLIN, as `Vm::process_wait_fds' gives it for output.
    const POLLIN: i16 = 0x1;
    let (keys, input) = crossbeam_channel::unbounded::<InputEvent>();
    let (_terminals, terminal) = crossbeam_channel::bounded::<()>(1);
    keys.send(InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed: false, emacs_frame_id: 0 }).unwrap();
    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    let wrote = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        std::io::Write::write_all(&mut writer, b"output").unwrap();
        writer
    });
    let shared = RefCell::new(Shared::default());
    let start = std::time::Instant::now();
    let event = next_event(&shared, &input, None, &terminal, Some(Duration::from_secs(3)), &[(reader.as_raw_fd(), POLLIN)]);
    assert!(matches!(event, Ok(HostEvent::Process)), "{event:?}");
    assert!(start.elapsed() < Duration::from_secs(1), "the read waited {:?}", start.elapsed());
    drop(wrote.join());
}

/// A focus change during a Lisp read reaches the read as GNU's special
/// event instead of being dropped (keyboard.el runs its binding).
#[test]
fn focus_changes_reach_a_lisp_read() {
    for focused in [true, false] {
        let event = InputEvent::WindowFocus { focused, emacs_frame_id: 0 };
        assert_eq!(classify(&event, None, false), Some(HostEvent::Focus(focused)));
    }
}

/// A prompt's redisplay of the frame the loop just painted submits
/// nothing: the read after a prefix key repaints no copy of the screen.
/// A changed frame, another selected window or a presentation since
/// does submit.
#[test]
fn the_loops_unchanged_frame_is_not_repainted() {
    let mut vm = romacs_vm::Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    let painted = crate::render::frame(&mut vm, false, 1200, 800).unwrap();
    let selected = painted.selected.unwrap();
    let mut shared = Shared { presentation: 7, in_flight: Some((7, std::time::Instant::now())), ..Shared::default() };
    crate::render::record_painted(&mut shared, crate::render::Shown { frame: painted, ends: vec![], presentation: 7, tab_bar: vec![] });
    let again = crate::render::frame(&mut vm, false, 1200, 800).unwrap();
    assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), Some(vec![]));
    assert_eq!(shared.unchanged(&again.snapshot, selected + 1, &again.animations), None, "another selected window");
    vm.eval_source("(insert \"x\")").unwrap();
    let changed = crate::render::frame(&mut vm, false, 1200, 800).unwrap();
    assert_eq!(shared.unchanged(&changed.snapshot, selected, &changed.animations), None, "a changed frame");
    shared.presentation = 8;
    assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), None, "a presentation since");
}

/// A paint showing no window selected (Lisp selected one on a hidden
/// frame) still records the frame on screen, so clicks over it reach a
/// read; no prompt redisplay takes it for unchanged.
#[test]
fn a_paint_with_none_selected_stays_on_screen() {
    let mut vm = romacs_vm::Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    let mut painted = crate::render::frame(&mut vm, false, 1200, 800).unwrap();
    let selected = painted.selected.take().unwrap();
    let again = crate::render::frame(&mut vm, false, 1200, 800).unwrap();
    let mut shared = Shared { presentation: 7, in_flight: Some((7, std::time::Instant::now())), ..Shared::default() };
    crate::render::record_painted(&mut shared, crate::render::Shown { frame: painted, ends: vec![], presentation: 7, tab_bar: vec![] });
    assert!(shared.on_screen().is_some_and(|frame| crate::render::frames_alike(frame, &again.snapshot)));
    assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), None);
}

/// A native model's event during a Lisp read reaches the read, which
/// runs it as the special event `romacs-model`, instead of being dropped.
#[test]
fn model_events_reach_a_lisp_read() {
    let event = romacs_display_protocol::model::ModelEvent::Readiness { current: true, rev: 2, req: 1 };
    assert_eq!(classify(&InputEvent::Model { id: 3, event: event.clone() }, None, false), Some(HostEvent::Model { id: 3, event }));
}

/// A surface stream's end reaches a Lisp read as its special event, and
/// is no pending input.
#[test]
fn a_surface_stream_end_reaches_a_lisp_read() {
    let reason = romacs_display_protocol::SurfaceStreamEnd::Closed;
    let event = InputEvent::SurfaceStreamEnded { stream_id: 5, reason };
    assert_eq!(classify(&event, None, false), Some(HostEvent::SurfaceStreamEnded { stream_id: 5, reason }));
    assert!(special(&event) && surface_special(&event));
}

/// `discard-input` drops queued keys and clicks at or before the cutoff
/// while preserving window notifications and post-cutoff user input in order.
#[test]
fn discard_pending_drops_user_input_and_keeps_system_events() {
    use romacs_display_protocol::input_progress::InputDelivery;
    use romacs_display_runtime::host_types::FrontendKey;
    use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
    let (sender, input) = crossbeam_channel::unbounded();
    let mut shared = Shared::default();
    let cutoff = InputCutoff::default();
    let cc = InputEvent::Tracked {
        delivery: InputDelivery::new().with_generation(cutoff.current()),
        event: Box::new(InputEvent::Key { key: FrontendKey::Character('c'), modifiers: 2, pressed: true, emacs_frame_id: 1 }),
    };
    let late_cc = InputEvent::Tracked {
        delivery: InputDelivery::new().with_generation(cutoff.current()),
        event: Box::new(InputEvent::Key { key: FrontendKey::Character('c'), modifiers: 2, pressed: true, emacs_frame_id: 1 }),
    };
    let click = InputEvent::PositionedPointer(PositionedPointerInput {
        position: PointerPosition { x: 10.0, y: 10.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
        action: PointerAction::Button { button: 1, pressed: true, modifiers: 0 },
    });
    shared.pending.push_back(cc);
    shared.pending.push_back(InputEvent::WindowResize { width: 800, height: 600, scale_factor: 1.0, emacs_frame_id: 1 });
    sender.send(click).unwrap();
    sender.send(InputEvent::WindowFocus { focused: true, emacs_frame_id: 1 }).unwrap();
    let cut = cutoff.discard_now();
    let post_x = InputEvent::Tracked {
        delivery: InputDelivery::new().with_generation(cutoff.current()),
        event: Box::new(InputEvent::Key { key: FrontendKey::Character('x'), modifiers: 0, pressed: true, emacs_frame_id: 1 }),
    };
    sender.send(post_x).unwrap();
    sender.send(InputEvent::WindowClose { emacs_frame_id: 1 }).unwrap();
    discard_pending(&mut shared, &input, &cutoff, cut);
    // A stale pre-cutoff key arriving late off the channel is still dropped.
    sender.send(late_cc).unwrap();
    take_arrivals(&mut shared, &input, Some(&cutoff));
    let kept: Vec<_> = shared.pending.iter().map(|e| match e {
        InputEvent::WindowResize { .. } => "resize",
        InputEvent::WindowFocus { .. } => "focus",
        InputEvent::WindowClose { .. } => "close",
        InputEvent::Tracked { event, .. } if matches!(&**event, InputEvent::Key { key: FrontendKey::Character('x'), .. }) => "post-x",
        _ => "other",
    }).collect();
    assert_eq!(kept, ["resize", "focus", "post-x", "close"]);
}

/// `next_event` records the top-level frame id for tracked keys and window
/// events, and clears it on non-frame events, sentinel 0, and timeouts.
#[test]
fn next_event_records_and_clears_event_frame() {
    use romacs_display_protocol::input_progress::InputDelivery;
    use romacs_display_runtime::host_types::FrontendKey;
    let (_tx, input) = crossbeam_channel::unbounded();
    let native = crossbeam_channel::never();
    let shared = RefCell::new(Shared::default());
    let tracked_key = InputEvent::Tracked {
        delivery: InputDelivery::new(),
        event: Box::new(InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed: true, emacs_frame_id: 2 }),
    };
    shared.borrow_mut().pending.extend([
        tracked_key,
        InputEvent::WindowFocus { focused: true, emacs_frame_id: 3 },
        InputEvent::WindowResize { width: 640, height: 480, scale_factor: 2.0, emacs_frame_id: 4 },
        InputEvent::Model { id: 1, event: romacs_display_protocol::model::ModelEvent::Readiness { current: true, rev: 1, req: 0 } },
        InputEvent::Key { key: FrontendKey::Character('b'), modifiers: 0, pressed: true, emacs_frame_id: 0 },
        InputEvent::WindowClose { emacs_frame_id: 5 },
    ]);
    let step = || {
        let ev = next_event(&shared, &input, None, &native, Some(Duration::ZERO), &[]).unwrap();
        (ev, shared.borrow().event_frame)
    };
    assert_eq!(step(), (HostEvent::Key(CommandEvent::Character(i64::from(b'a'))), Some(2)));
    assert_eq!(step(), (HostEvent::Focus(true), Some(3)));
    assert_eq!(step(), (HostEvent::Resize { width: 640, height: 480, scale: 2.0 }, Some(4)));
    assert!(matches!(step(), (HostEvent::Model { id: 1, .. }, None)));
    assert_eq!(step(), (HostEvent::Key(CommandEvent::Character(i64::from(b'b'))), None));
    assert_eq!(step(), (HostEvent::Closed, Some(5)));
    // Sticky closed clears stale event_frame.
    assert_eq!(step(), (HostEvent::Closed, None));
    // Timeout clears stale event_frame too.
    shared.borrow_mut().closed = false;
    shared.borrow_mut().event_frame = Some(9);
    assert_eq!(step(), (HostEvent::Timeout, None));
}

/// Pointer clicks on a non-initial top-level frame route with its frame id;
/// child overlays are ignored for presses and release at `(-1, -1)` with
/// no `event_frame`.
#[test]
fn pointer_events_route_by_frame_and_exclude_child_overlays() {
    use romacs_display_protocol::input_progress::InputDelivery;
    use romacs_display_runtime::thread_comm::{
        PointerAction as DisplayPointerAction, PointerPosition, PointerTarget, PositionedPointerInput,
    };
    let mut vm = romacs_vm::Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    let mut painted = crate::render::frame(&mut vm, false, 800, 600).unwrap();
    Rc::make_mut(&mut painted.snapshot).id = 2;
    let shared = RefCell::new(Shared::default());
    crate::render::record_painted(&mut shared.borrow_mut(), crate::render::Shown { frame: painted, ends: vec![], presentation: 1, tab_bar: vec![] });
    let click = |fid, pressed| InputEvent::Tracked {
        delivery: InputDelivery::new(),
        event: Box::new(InputEvent::PositionedPointer(PositionedPointerInput {
            position: PointerPosition { x: 40.0, y: 50.0, target_frame_id: fid },
            target: PointerTarget::Presented { presentation: 1 },
            action: DisplayPointerAction::Button { button: 1, pressed, modifiers: 0 },
        })),
    };
    let (_tx, input) = crossbeam_channel::unbounded();
    let native = crossbeam_channel::never();
    shared.borrow_mut().pending.extend([click(3, true), click(2, true), click(3, false)]);
    let press = next_event(&shared, &input, None, &native, Some(Duration::ZERO), &[]).unwrap();
    assert_eq!(press, HostEvent::Key(CommandEvent::Pointer(romacs_vm::PointerEvent {
        x: 40, y: 50, modifiers: String::new(), action: PointerAction::Press(1),
    })));
    assert_eq!(shared.borrow().event_frame, Some(2));
    assert!(shared.borrow().pressed);
    let release = next_event(&shared, &input, None, &native, Some(Duration::ZERO), &[]).unwrap();
    assert_eq!(release, HostEvent::Key(CommandEvent::Pointer(romacs_vm::PointerEvent {
        x: -1, y: -1, modifiers: String::new(), action: PointerAction::Release(1),
    })));
    assert_eq!(shared.borrow().event_frame, None);
    assert!(!shared.borrow().pressed);
}

/// `pointer` follows the active on-screen frame's id.
#[test]
fn pointer_follows_the_painted_root_including_on_a_server() {
    let mut vm = romacs_vm::Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    let mut shared = Shared::default();
    assert!(shared.window_shown());
    assert_eq!(pointer_at(&shared, Some((1, (10, 20)))), Some((10, 20)));
    assert_eq!(pointer_at(&shared, Some((2, (10, 20)))), None);
    let mut painted = crate::render::frame(&mut vm, false, 800, 600).unwrap();
    Rc::make_mut(&mut painted.snapshot).id = 2;
    crate::render::record_painted(&mut shared, crate::render::Shown { frame: painted, ends: vec![], presentation: 1, tab_bar: vec![] });
    assert_eq!(pointer_at(&shared, Some((2, (30, 40)))), Some((30, 40)));
    assert_eq!(pointer_at(&shared, Some((1, (30, 40)))), None);
    assert_eq!(pointer_at(&shared, Some((0, (30, 40)))), None);
    assert_eq!(pointer_at(&shared, None), None);
    shared.server = Some(ServerWindow { shown: true, size: (800, 600), title: "romacs".into() });
    assert!(shared.window_shown());
    assert_eq!(shared.painted_id(), 2);
}
