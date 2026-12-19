//! A prompt's own wait at depth one: a sleep in its minibuffer, with the
//! minibuffer window selected and no window excursion, parks the turn with
//! the wait it made and resumes into the same read. Turn 1 waits in t-A,
//! then tries the minibuffer as an unrelated peer.
use super::{Keys, events_turn, host_in_a, polled_until, rescue_prompt, step_of, text, typed, waiting_in_a};
use romacs_core::{TurnId, Wait, Woke};
use romacs_vm::{CommandEvent, CommandStep, QuitSignal, Vm};
use std::sync::Arc;
use std::time::{Duration, Instant};

const OWNED: &str = "Another command owns the minibuffer";

const PEER: &str = r#"(sleep-for 0.02)
    (setq t-peer (list (minibuffer-depth) (window-live-p (active-minibuffer-window))
                       (condition-case err (read-string "Steal: ") (error (cadr err)))
                       (condition-case err (read-event) (error (cadr err)))))"#;

/// What a peer sees of the parked prompt between turns.
const PARKED_STATE: &str = "(list (minibuffer-depth) (window-live-p (active-minibuffer-window))
    (with-current-buffer (window-buffer (active-minibuffer-window))
      (buffer-substring-no-properties (point-min) (point-max)))
    t-dynamic (assq 'minibuffer (romacs-turn-blocks)) t-slept t-after)";

/// Turn 1 waits with `PEER`. In t-B, F11 reads "Keep: " with `t-dynamic`
/// bound to `inside`, F10 reads "Again: ", and HOOK naps SECONDS once,
/// in the minibuffer holding CONTENTS, noting in `t-after` what it woke to.
fn prompt_host(hook: &str, seconds: &str, contents: &str) -> (Vm, Keys, Arc<QuitSignal>) {
    let (mut vm, keys, signal) = waiting_in_a(PEER);
    text(&mut vm, &format!(r#"(progn (defvar t-dynamic 'outer)
        (setq t-slept nil t-after nil t-other nil t-again nil t-peer nil)
        (defun t-nap ()
          (when (and (minibufferp) (not t-slept) (equal (minibuffer-contents-no-properties) {contents:?}))
            (setq t-slept t)
            (sleep-for {seconds})
            (setq t-after (list (minibuffer-depth) (eq (selected-window) (active-minibuffer-window))
                                (minibuffer-contents-no-properties) t-dynamic))))
        (add-hook '{hook} #'t-nap)
        (switch-to-buffer (get-buffer-create "t-B"))
        (global-set-key [f11] (lambda () (interactive)
          (let ((t-dynamic 'inside))
            (setq t-other (list (read-string "Keep: ") t-dynamic (buffer-name))))))
        (global-set-key [f10] (lambda () (interactive) (setq t-again (read-string "Again: ")))))"#));
    (vm, keys, signal)
}

/// Turn 1 resumed past its sleep: it ends, refused the minibuffer and the
/// next key while the prompt is parked.
fn peer_refused(vm: &mut Vm, keys: &Keys) {
    let queued = keys.0.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(step_of(vm.resume_command_turn(TurnId(1), Woke::Polled(Vec::new())).unwrap()), Err(None));
    assert_eq!(text(vm, "t-peer"), format!(r#"(1 t "{OWNED}" "{OWNED}")"#));
    assert_eq!(keys.0.lock().unwrap().len(), queued, "the peer took no key");
}

/// A later prompt reads at once: nothing of the parked one is left.
fn fresh_prompt_reads(vm: &mut Vm, keys: &Keys, id: u64) {
    keys.0.lock().unwrap().clear();
    let mut again = vec![CommandEvent::Named("f10".into())];
    again.extend(typed("z\r"));
    assert!(events_turn(vm, keys, id, again), "a later prompt ends without parking");
    assert_eq!(text(vm, "(list t-again (minibuffer-depth))"), r#"("z" 0)"#);
}

/// F11 q RET with HOOK's 0.3 s nap: the prompt parks at the nap with its own
/// deadline, CONTENTS typed so far, and the rest of the keys queued.
fn sleeping_prompt_parks_and_resumes(hook: &str, contents: &str) {
    let (mut vm, keys, signal) = prompt_host(hook, "0.3", contents);
    keys.press(CommandEvent::Named("f11".into()));
    for key in typed("q\r") { keys.press(key); }
    let (send, rescue) = rescue_prompt(&keys);
    let step = vm.run_command_turn(TurnId(2)).unwrap();
    let CommandStep::Waiting(Wait::Poll { deadline: Some(at), .. }) = &step else {
        panic!("the prompt's nap parks its turn: {step:?}");
    };
    assert!(*at >= Instant::now() + Duration::from_millis(100), "its own wait, not a zero-deadline read handoff");
    assert_eq!(keys.0.lock().unwrap().len(), 2 - contents.len(), "unread keys stay queued");
    assert_eq!(text(&mut vm, PARKED_STATE), format!(r#"(1 t "Keep: {contents}" outer nil t nil)"#),
        "parked mid-nap, its minibuffer still active and its binding left with it");
    peer_refused(&mut vm, &keys);
    let end = polled_until(&mut vm, 2, step, |_| false);
    assert_eq!(step_of(end), Err(None), "the prompt reads on to its answer");
    send.send(()).unwrap();
    rescue.join().unwrap();
    assert_eq!(text(&mut vm, "(list t-after t-other (minibuffer-depth) t-dynamic (assq 'minibuffer (romacs-turn-blocks)))"),
        format!(r#"((1 t "{contents}" inside) ("q" inside "t-B") 0 outer nil)"#),
        "resumed in its minibuffer, selected, under its binding");
    assert_eq!(vm.parked_prompt(), None);
    assert!(signal.busy_owners().is_empty());
    fresh_prompt_reads(&mut vm, &keys, 3);
}

#[test]
fn a_sleep_in_minibuffer_setup_parks_the_prompt_with_its_wait() {
    sleeping_prompt_parks_and_resumes("minibuffer-setup-hook", "");
}

#[test]
fn a_sleep_in_a_prompt_s_post_command_hook_parks_with_its_input() {
    sleeping_prompt_parks_and_resumes("post-command-hook", "q");
}

/// Depth two stays in place: the nested read naps in its setup and the
/// turn ends without parking, counted at `minibuffer`.
#[test]
fn a_wait_inside_a_nested_minibuffer_blocks_in_place() {
    let (mut vm, keys, _) = host_in_a("nil");
    text(&mut vm, r#"(progn (setq enable-recursive-minibuffers t t-inner nil)
        (add-hook 'minibuffer-setup-hook
                  (lambda () (cond ((= (minibuffer-depth) 1) (setq t-inner (read-string "Inner: ")))
                                   ((= (minibuffer-depth) 2) (sleep-for 0.05)))))
        (global-set-key [f11] (lambda () (interactive) (setq t-other (read-string "Outer: ")))))"#);
    let mut events = vec![CommandEvent::Named("f11".into())];
    events.extend(typed("a\rb\r"));
    assert!(events_turn(&mut vm, &keys, 1, events), "the prompt's turn ends without parking");
    assert_eq!(text(&mut vm, "(list t-inner t-other (minibuffer-depth) (assq 'minibuffer (romacs-turn-blocks)))"),
        r#"("a" "b" 0 (minibuffer . 1))"#);
}

/// A window excursion stays in place: its restore must not outlive a park.
#[test]
fn a_prompt_wait_under_save_window_excursion_blocks_in_place() {
    let (mut vm, keys, _) = host_in_a("nil");
    text(&mut vm, r#"(progn (add-hook 'minibuffer-setup-hook (lambda () (save-window-excursion (sleep-for 0.05))))
        (global-set-key [f11] (lambda () (interactive) (setq t-other (read-string "Keep: ")))))"#);
    let mut events = vec![CommandEvent::Named("f11".into())];
    events.extend(typed("q\r"));
    assert!(events_turn(&mut vm, &keys, 1, events), "the prompt's turn ends without parking");
    assert_eq!(text(&mut vm, "(list t-other (minibuffer-depth) (apply #'+ (mapcar #'cdr (romacs-turn-blocks))))"),
        r#"("q" 0 1)"#, "one wait blocked in place");
}

mod blocked_prompt {
    use super::{fresh_prompt_reads, peer_refused, prompt_host, rescue_prompt, step_of, text};
    use romacs_core::{TurnId, Wait, Woke};
    use romacs_vm::{CommandEvent, CommandStep};
    use std::time::Instant;

    /// C-g in the prompt's frame queues one quit for the prompt alone; one in
    /// another frame is ignored; nothing of the prompt is left after it.
    #[test]
    fn a_quit_reaches_only_the_blocked_prompt_of_its_frame() {
        let (mut vm, keys, signal) = prompt_host("minibuffer-setup-hook", "30", "");
        text(&mut vm, "(setq t-home (selected-frame) t-far (romacs--create-frame nil))");
        text(&mut vm, "(select-frame t-far)");
        let far = vm.selected_root_id();
        text(&mut vm, "(select-frame t-home)");
        let root = vm.selected_root_id();
        assert_ne!(far, root);
        keys.press(CommandEvent::Named("f11".into()));
        keys.press(CommandEvent::Character(13));
        let (send, rescue) = rescue_prompt(&keys);
        let step = vm.run_command_turn(TurnId(2)).unwrap();
        assert!(matches!(step, CommandStep::Waiting(Wait::Poll { .. })), "{step:?}");
        assert_eq!(vm.blocked_prompt(), Some((TurnId(2), root)));
        assert!(!vm.quit_prompt_wait(far), "another frame's C-g is not the prompt's");
        assert!(vm.take_turn_quits().is_empty());
        assert!(vm.quit_prompt_wait(root));
        assert_eq!(vm.take_turn_quits(), vec![TurnId(2)], "one quit, for the prompt alone");
        assert!(vm.take_turn_quits().is_empty());
        peer_refused(&mut vm, &keys);
        let end = vm.resume_command_turn(TurnId(2), Woke::Quit).unwrap();
        assert_eq!(step_of(end), Err(Some("quit".into())));
        send.send(()).unwrap();
        rescue.join().unwrap();
        assert_eq!((vm.blocked_prompt(), vm.parked_prompt()), (None, None));
        assert!(!vm.quit_prompt_wait(root), "nothing left to quit");
        assert!(vm.take_turn_quits().is_empty());
        assert_eq!(text(&mut vm, "(list t-after t-other (minibuffer-depth) t-dynamic)"), "(nil nil 0 outer)");
        assert!(signal.busy_owners().is_empty());
        fresh_prompt_reads(&mut vm, &keys, 3);
    }

    /// The ordinary hand-off to a ready peer is not a blocked prompt.
    #[test]
    fn an_immediate_prompt_handoff_is_no_blocked_prompt() {
        let (mut vm, keys, _) = prompt_host("minibuffer-setup-hook", "0.1", "");
        text(&mut vm, "(setq t-slept t)");
        keys.press(CommandEvent::Named("f11".into()));
        keys.press(CommandEvent::Character(113));
        let (send, rescue) = rescue_prompt(&keys);
        let step = vm.run_command_turn(TurnId(2)).unwrap();
        assert!(matches!(step, CommandStep::Waiting(Wait::Poll { deadline: Some(at), .. }) if at <= Instant::now()),
            "a zero-deadline hand-off: {step:?}");
        assert_eq!((vm.parked_prompt(), vm.blocked_prompt()), (Some(TurnId(2)), None));
        let root = vm.selected_root_id();
        peer_refused(&mut vm, &keys);
        keys.press(CommandEvent::Character(13));
        let end = vm.resume_command_turn(TurnId(2), Woke::Polled(Vec::new())).unwrap();
        assert_eq!(step_of(end), Err(None));
        send.send(()).unwrap();
        rescue.join().unwrap();
        assert!(!vm.quit_prompt_wait(root), "an ended prompt takes no quit");
        assert!(vm.take_turn_quits().is_empty());
        assert_eq!(text(&mut vm, "t-other"), r#"("q" inside "t-B")"#);
    }
}

/// A peer's unfinished `C-x` while the prompt naps in its setup. The host
/// routes each root's keys and selects the root a key came from; here one
/// keyboard queue holds them and the test selects the root (`select_root`).
mod peer_prefix {
    use super::{Keys, events_turn, fresh_prompt_reads, peer_refused, polled_until, prompt_host, step_of, text, typed};
    use romacs_core::{TurnId, Wait, Woke};
    use romacs_vm::{CommandEvent, CommandStep, QuitSignal, Vm};
    use std::sync::{Arc, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// Each sequence hook logged, and a second frame t-far showing t-C,
    /// whose fresh local map binds `C-x b` to note its keys and where it ran.
    const SETUP: &str = r#"(progn (setq t-log nil t-suffix nil)
        (add-hook 'romacs--key-read-functions (lambda (key) (push (list 'read key) t-log)))
        (add-hook 'romacs--sequence-start-functions (lambda () (push '(start) t-log)))
        (add-hook 'romacs--sequence-end-functions (lambda () (push '(end) t-log)))
        (setq t-home (selected-frame) t-far (romacs--create-frame nil))
        (select-frame t-far) (switch-to-buffer (get-buffer-create "t-C"))
        (use-local-map (make-sparse-keymap))
        (define-key (current-local-map) [24 98] (lambda () (interactive)
          (push (list (this-command-keys-vector) (eq (selected-frame) t-far) (minibufferp)) t-suffix)))
        (select-frame t-home))"#;

    struct Scene {
        vm: Vm,
        keys: Keys,
        signal: Arc<QuitSignal>,
        prompt: CommandStep,
        home: u64,
        far: u64,
    }

    type Rescue = (mpsc::Sender<()>, JoinHandle<()>);

    /// KEY pressed unless disarmed in time: a read that blocks in place
    /// instead of parking ends instead of hanging the test.
    fn rescue(keys: &Keys, key: u8) -> Rescue {
        let keys = keys.clone();
        let (send, receive) = mpsc::channel();
        let thread = thread::spawn(move || {
            if receive.recv_timeout(Duration::from_secs(20)).is_err() {
                keys.press(CommandEvent::Character(i64::from(key)));
            }
        });
        (send, thread)
    }

    fn disarm((send, thread): Rescue) {
        send.send(()).unwrap();
        thread.join().unwrap();
    }

    /// RUN under a collection at every allocation, moving.
    fn stressed<T>(vm: &mut Vm, run: impl FnOnce(&mut Vm) -> T) -> T {
        vm.set_gc_stress(1);
        let out = run(vm);
        vm.set_gc_stress(0);
        out
    }

    /// Turn 2's "Keep: " naps 0.3 s in its setup, blocked at home with its
    /// own deadline; then the peer's root is selected.
    fn blocked_prompt() -> Scene {
        let (mut vm, keys, signal) = prompt_host("minibuffer-setup-hook", "0.3", "");
        text(&mut vm, SETUP);
        text(&mut vm, "(select-frame t-far)");
        let far = vm.selected_root_id();
        text(&mut vm, "(select-frame t-home)");
        let home = vm.selected_root_id();
        assert_ne!(far, home);
        keys.press(CommandEvent::Named("f11".into()));
        let armed = rescue(&keys, b'\r');
        let prompt = vm.run_command_turn(TurnId(2)).unwrap();
        disarm(armed);
        assert!(matches!(prompt, CommandStep::Waiting(Wait::Poll { deadline: Some(_), .. })), "the nap parks the prompt: {prompt:?}");
        assert_eq!(vm.blocked_prompt(), Some((TurnId(2), home)));
        text(&mut vm, "(setq t-log nil)");
        vm.select_root(far).unwrap();
        Scene { vm, keys, signal, prompt, home, far }
    }

    /// C-x as turn 3 parks for its suffix with no deadline and no
    /// descriptor, its sequence started and not ended, the prompt untouched.
    /// Checked moving collections follow.
    fn peer_parks(s: &mut Scene) {
        s.keys.press(CommandEvent::Character(24));
        let step = stressed(&mut s.vm, |vm| vm.run_command_turn(TurnId(3)).unwrap());
        let CommandStep::Waiting(Wait::Poll { fds, deadline: None }) = &step else {
            panic!("the peer parks for its suffix with no deadline: {step:?}");
        };
        assert!(fds.is_empty(), "only the next key wakes it");
        assert!(s.keys.0.lock().unwrap().is_empty(), "the peer took its C-x");
        assert_eq!(s.vm.parked_prefixes().collect::<Vec<_>>(), [(TurnId(3), s.far)], "on its own root");
        assert_eq!(s.vm.blocked_prompt(), Some((TurnId(2), s.home)), "the prompt keeps its keys");
        assert_eq!(text(&mut s.vm, "(list (reverse t-log) t-suffix (minibuffer-depth))"), "(((read 24) (start)) nil 1)");
        s.vm.set_gc_verify(true);
        text(&mut s.vm, r#"(progn (garbage-collect) (setq t-junk (make-list 4000 (copy-sequence "junk")))
                             (garbage-collect) (setq t-junk nil) (garbage-collect) nil)"#);
        s.vm.set_gc_verify(false);
    }

    /// Turn 3 ended for good: it neither waits nor resumes again.
    fn peer_gone(vm: &mut Vm) {
        assert_eq!(vm.parked_prefixes().count(), 0, "no peer waits for a suffix");
        assert!(vm.resume_command_turn(TurnId(3), Woke::Quit).is_err(), "the peer ended once");
    }

    /// No prefix is left: a lone `b` in t-far self-inserts. Then the
    /// prompt reads its own `b RET` at home and ends, and a later prompt is fresh.
    fn prompt_reads_on(s: Scene, suffixed: &str) {
        let Scene { mut vm, keys, signal, prompt, home, far } = s;
        assert_eq!(vm.blocked_prompt(), Some((TurnId(2), home)));
        text(&mut vm, "(setq t-log nil)");
        vm.select_root(far).unwrap();
        assert!(events_turn(&mut vm, &keys, 4, typed("b")), "a lone key runs at once");
        assert_eq!(text(&mut vm, r#"(list (with-current-buffer "t-C" (buffer-string)) t-suffix (reverse t-log))"#),
            format!(r#"("b" {suffixed} ((read 98) (start) (end)))"#), "no C-x was left to prefix it");
        vm.select_root(home).unwrap();
        peer_refused(&mut vm, &keys);
        for key in typed("b\r") { keys.press(key); }
        let armed = rescue(&keys, b'\r');
        let end = polled_until(&mut vm, 2, prompt, |_| false);
        disarm(armed);
        assert_eq!(step_of(end), Err(None), "the prompt reads on to its answer");
        assert_eq!(text(&mut vm, "(list t-after t-other (minibuffer-depth) t-suffix)"),
            format!(r#"((1 t "" inside) ("b" inside "t-B") 0 {suffixed})"#), "its own keys in its own minibuffer");
        assert_eq!((vm.parked_prompt(), vm.blocked_prompt()), (None, None));
        assert!(signal.busy_owners().is_empty());
        fresh_prompt_reads(&mut vm, &keys, 5);
    }

    /// The suffix completes the peer's sequence once, in t-far, each hook
    /// once. The host resumes it as `take_prefix` does, the key queued.
    #[test]
    fn a_peer_prefix_beside_a_blocked_prompt_resumes_with_its_suffix() {
        let mut s = blocked_prompt();
        let armed = rescue(&s.keys, b'b');
        peer_parks(&mut s);
        s.keys.press(CommandEvent::Character(i64::from(b'b')));
        let end = stressed(&mut s.vm, |vm| vm.resume_command_turn(TurnId(3), Woke::Polled(Vec::new())).unwrap());
        disarm(armed);
        assert_eq!(step_of(end), Err(None), "the suffix completes the peer's command");
        assert!(s.keys.0.lock().unwrap().is_empty());
        assert_eq!(text(&mut s.vm, "(list (reverse t-log) t-suffix quit-flag (minibuffer-depth))"),
            "(((read 24) (start) (read 98) (end)) (([24 98] t nil)) nil 1)", "one sequence, one command, outside the prompt");
        peer_gone(&mut s.vm);
        prompt_reads_on(s, "(([24 98] t nil))");
    }

    /// A quit at the parked prefix ends the peer alone, once: its started
    /// sequence ends, its command never runs, and no quit reaches the prompt.
    #[test]
    fn a_quit_at_a_peer_prefix_unwinds_only_the_peer_once() {
        let mut s = blocked_prompt();
        let armed = rescue(&s.keys, b'b');
        peer_parks(&mut s);
        let end = stressed(&mut s.vm, |vm| vm.resume_command_turn(TurnId(3), Woke::Quit).unwrap());
        disarm(armed);
        assert_eq!(step_of(end), Err(Some("quit".into())));
        assert!(s.vm.take_turn_quits().is_empty(), "the quit was the peer's alone");
        assert_eq!(text(&mut s.vm, "(list (reverse t-log) t-suffix quit-flag (minibuffer-depth))"),
            "(((read 24) (start) (end)) nil nil 1)", "the started sequence ends once; the prompt stays");
        peer_gone(&mut s.vm);
        prompt_reads_on(s, "nil");
    }
}
