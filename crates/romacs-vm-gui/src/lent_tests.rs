use super::*;
use crate::render::{changed_frame, frame};

/// Lisp the outer loop runs (a command, a timer) reads with the loop's
/// presentation state, and what its reads did comes back.
#[test]
fn a_read_inside_lisp_sees_and_returns_the_loops_presentation_state() {
    let host = std::rc::Rc::new(std::cell::RefCell::new(prompt::Shared::default()));
    host.borrow_mut().presentation = 7;
    let mut live = presentation::Presentation::default();
    live.submitted(7, Instant::now());
    let (mut width, mut height) = (10, 20);
    queue(&host).push_back(InputEvent::WindowClose { emacs_frame_id: 0 });
    let lent = Lent { live: &mut live, width: &mut width, height: &mut height };
    let (seen, closed) = lent.run(&host, |_| {
        let mut shared = host.borrow_mut();
        let seen = (shared.presentation, shared.in_flight.map(|(p, _)| p), shared.pending.len());
        // What a prompt's drawn redisplay does: settle the loop's frame, submit its own.
        shared.settled = shared.in_flight.take().map(|(p, _)| p);
        shared.presentation += 1;
        shared.size = Some((30, 40));
        shared.closed = true;
        seen
    });
    assert_eq!(seen, (7, Some(7), 1), "the read starts from the loop's state");
    assert!(closed);
    let queued = queue(&host).len();
    assert_eq!((queued, host.borrow().presentation, width, height), (1, 8, 30, 40));
    assert!(live.in_flight().is_none(), "the settled presentation is no longer in flight");
    assert_eq!(host.borrow().in_flight, None);
}

/// A key a read took from the channel outside any Lisp the loop runs
/// (an `input-pending-p` in a redisplay, the look at the host a
/// collection takes when it ends) stays queued: the next Lisp the loop
/// runs (`Lent`) reads it, and the loop then dispatches it. Each run
/// used to replace the host's queue with the loop's own, so keys typed
/// during a collection in a redisplay never reached the command loop.
#[test]
fn a_key_a_read_took_between_lisp_runs_stays_queued() {
    use romacs_display_runtime::host_types::FrontendKey;
    let host = std::rc::Rc::new(std::cell::RefCell::new(prompt::Shared::default()));
    let key = |c| InputEvent::Key { key: FrontendKey::Character(c), modifiers: 0, pressed: true, emacs_frame_id: 1 };
    queue(&host).push_back(key('a'));
    let (mut live, mut width, mut height) = (presentation::Presentation::default(), 10, 20);
    let lent = Lent { live: &mut live, width: &mut width, height: &mut height };
    let (seen, _) = lent.run(&host, |_| {
        let mut queue = queue(&host);
        let seen = queue.len();
        queue.push_back(key('b'));
        seen
    });
    assert_eq!(seen, 1, "the lent Lisp reads the key taken before it");
    let remaining: Vec<_> = queue(&host).drain(..).filter_map(crate::native::translate).collect();
    assert_eq!(remaining, [romacs_vm::CommandEvent::Character('a' as i64), romacs_vm::CommandEvent::Character('b' as i64)]);
}

/// A prompt settles the loop's paint and leaves its own undrawn: that
/// one is the loop's in flight, and its render retires it.
#[test]
fn a_prompts_undrawn_paint_becomes_the_loops_in_flight() {
    let host = std::rc::Rc::new(std::cell::RefCell::new(prompt::Shared::default()));
    let now = Instant::now();
    let mut live = presentation::Presentation::default();
    host.borrow_mut().presentation = 7;
    live.submitted(7, now);
    let (mut width, mut height) = (10, 20);
    let lent = Lent { live: &mut live, width: &mut width, height: &mut height };
    lent.run(&host, |_| {
        let mut shared = host.borrow_mut();
        shared.settled = shared.in_flight.take().map(|(p, _)| p);
        shared.presentation = 8;
        shared.in_flight = Some((8, now));
    });
    assert_eq!(live.in_flight(), Some((8, now)), "the prompt's undrawn paint is the loop's now");
    live.completed(8);
    assert!(live.in_flight().is_none());
}

/// A prompt that painted into a window the compositor does not draw
/// leaves the loop's undrawn paint in flight: the stall goes on counting,
/// and the prompt's render when the window shows settles it.
#[test]
fn an_undrawn_prompt_paint_leaves_the_loops_in_flight() {
    let host = std::rc::Rc::new(std::cell::RefCell::new(prompt::Shared::default()));
    let since = Instant::now();
    let mut live = presentation::Presentation::default();
    host.borrow_mut().presentation = 7;
    live.submitted(7, since);
    let (mut width, mut height) = (10, 20);
    let lent = Lent { live: &mut live, width: &mut width, height: &mut height };
    lent.run(&host, |_| {
        let mut shared = host.borrow_mut();
        shared.presentation += 1;
        shared.in_flight = Some((shared.presentation, shared.in_flight.unwrap().1));
    });
    assert_eq!(live.in_flight(), Some((7, since)));
    live.completed(8);
    assert!(live.in_flight().is_none(), "the prompt's render retired the loop's paint");
    assert!(live.ready(), "the prompt's paint leaves the frame to repaint");
}

/// A prompt read inside any Lisp the loop runs (a timer, a background
/// callback) and dismissed without changing anything still covered the
/// last paint: the loop must repaint, and compare against the prompt's
/// presentation, not a copy taken before it.
#[test]
fn a_prompt_inside_any_entry_leaves_the_frame_to_repaint() {
    let mut vm = romacs_vm::Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    crate::startup::initialize(&mut vm).unwrap();
    let host = std::rc::Rc::new(std::cell::RefCell::new(prompt::Shared::default()));
    host.borrow_mut().presentation = 3;
    let shown = Shown { frame: frame(&mut vm, false, 1200, 800).unwrap(), ends: vec![], presentation: 3, tab_bar: vec![] };
    let mut live = presentation::Presentation::default();
    let (mut width, mut height) = (10, 20);
    let lent = Lent { live: &mut live, width: &mut width, height: &mut height };
    // The callback's prompt: one presentation, then a dismissal that changes nothing.
    lent.run(&host, |_| host.borrow_mut().presentation += 1);
    assert!(live.ready(), "the prompt's presentation left no repaint scheduled");
    let next = frame(&mut vm, false, 1200, 800).unwrap();
    assert!(changed_frame(&mut vm, &shown, next, host.borrow().presentation, false).unwrap().is_some(),
        "the prompt-covered paint was kept");
}
