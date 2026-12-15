//! romacs-term over GNU's Lisp (`--loadup`): the keys a terminal routes
//! through the command loop, with GNU's minibuffer, keymaps and commands.
#[path = "support/evaluator.rs"]
mod evaluator;
use evaluator::on_evaluator;
use romacs_display_runtime::backend::wgpu::{ROMACS_CTRL_MASK as C, ROMACS_META_MASK as M};
use romacs_vm_gui::startup;
use romacs_vm::{CommandEvent, TerminalBatch, TerminalCursorShape, TerminalDelta, TerminalEdit, TerminalHost, TerminalInputState, TerminalPublication, TerminalSideband, Vm};
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};
#[path = "support/home.rs"]
mod home;

#[derive(Default)]
struct State { sent: Vec<Vec<u8>>, alternate: bool, bracketed: bool }
#[derive(Clone)]
struct Host(Rc<RefCell<State>>);
impl TerminalHost for Host {
    fn create(&mut self, _: &str, _: &str, _: u16, _: u16) -> Result<u64, String> { Ok(1) }
    fn send(&mut self, _: u64, bytes: &[u8]) -> Result<(), String> { self.0.borrow_mut().sent.push(bytes.to_vec()); Ok(()) }
    fn resize(&mut self, _: u64, _: u16, _: u16) -> Result<(), String> { Ok(()) }
    fn close(&mut self, _: u64) -> Result<(), String> { Ok(()) }
    fn input_state(&mut self, _: u64) -> Result<TerminalInputState, String> {
        let s = self.0.borrow();
        Ok(TerminalInputState { running: true, application_cursor: false, bracketed_paste: s.bracketed, alternate_screen: s.alternate, shell_foreground: true, ..Default::default() })
    }
    fn changed_sessions(&mut self) -> Vec<u64> { vec![] }
    fn publication(&mut self, _: u64) -> Result<TerminalPublication, String> {
        let s = self.0.borrow();
        Ok(TerminalPublication::Delta(Box::new(TerminalBatch {
            base: 0, revision: 1, alternate_screen: s.alternate, screen_gen: 0, cursor_shape: TerminalCursorShape::Block,
            default_colors: [None; 2], palette: std::sync::Arc::from([]), title: None, cwd: None, bell: 0, clipboard: None,
            sideband: TerminalSideband::default(), grids: vec![TerminalDelta {
                edits: vec![TerminalEdit { bytes: 0..0, text: "$ ".into() }],
                keep_styles: 0..0, styles: Vec::new(), links: Vec::new(), cursor_byte: 2, screen_start_byte: 0, alternate_screen: s.alternate,
            }],
        })))
    }
}
struct Keyboard(std::collections::VecDeque<CommandEvent>);
impl romacs_vm::HostInput for Keyboard {
    fn top_level_frames(&mut self) -> bool { true }
    fn input_pending(&mut self) -> bool { !self.0.is_empty() }
    fn redisplay(&mut self, _: romacs_vm::HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<romacs_vm::HostEvent, String> {
        self.0.pop_front().map(romacs_vm::HostEvent::Key).ok_or_else(|| "keys exhausted".into())
    }
}
fn printed(vm: &mut Vm, s: &str) -> String { vm.eval_source(s).unwrap().display().unwrap() }
fn chars(text: &str) -> Vec<CommandEvent> { text.chars().map(|c| CommandEvent::Character(c as i64)).collect() }
/// Type KEYS through the command loop, COMMANDS commands of them.
fn type_keys(vm: &mut Vm, keys: Vec<CommandEvent>, commands: usize) -> Vec<Option<String>> {
    vm.set_host_input(Some(Box::new(Keyboard(keys.into()))));
    let out = (0..commands).map(|_| vm.host_command().unwrap().signal.map(|s| format!("{} {}", s.condition, s.data))).collect();
    vm.set_host_input(None);
    out
}

#[test]
fn a_terminal_over_gnu_lisp_routes_keys_and_keeps_the_minibuffer_s() {
    on_evaluator(|| {
        let state = Rc::new(RefCell::new(State::default()));
        let mut vm = Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        vm.set_terminal_host(Some(Box::new(Host(state.clone())))).unwrap();
        home::private_home(&mut vm, "terminal-loadup");
        let started = startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        vm.eval_source("(setq inhibit-startup-screen t)").unwrap();
        startup::finish_loadup(&mut vm, &started).unwrap();
        // The terminal host here is a stand-in in this process: no keeper.
        vm.eval_source("(setq romacs-keeper-enabled nil)").unwrap();
        vm.eval_source("(romacs-term \"/bin/sh\")").unwrap();
        vm.poll_terminal_output().unwrap();
        let signals = type_keys(&mut vm, chars("ab"), 2);
        assert!(signals.iter().all(Option::is_none), "{signals:?}");
        assert_eq!(std::mem::take(&mut state.borrow_mut().sent), vec![b"a".to_vec(), b"b".to_vec()], "KEYS_REACH_THE_PROGRAM");
        vm.eval_source("(romacs-complete-mode -1) (fido-vertical-mode 1)").unwrap();
        let mut keys = vec![CommandEvent::Character(24), CommandEvent::Character(6)];
        keys.extend(chars("ls"));
        keys.push(CommandEvent::Character(7));
        // C-x C-f in the terminal, then C-g in GNU's minibuffer.
        let signals = type_keys(&mut vm, keys, 1);
        assert_eq!(signals, vec![Some("minibuffer-quit nil".into())]);
        assert_eq!(printed(&mut vm, "(list (buffer-name) (minibuffer-depth) (eq (current-local-map) romacs-term-mode-map) romacs-term--latches)"),
                   "(\"*romacs-term*\" 0 t nil)", "THE_MINIBUFFER_S_KEYS_ARE_EMACS_S");
        assert_eq!(printed(&mut vm, "(list (featurep 'romacs-term-events) romacs-term--mode-line-cue-function (lookup-key romacs-term-mode-map [3 16]))"),
                   "(t romacs-term--status-cue romacs-term-previous-prompt)", "THE_SHELL_INTEGRATION_LAYER_LOADS");
        // Plain passthrough keys skip the command loop under GNU's Lisp too.
        assert!(vm.terminal_passthrough_key(&CommandEvent::Character('c' as i64)).unwrap(), "GNU_LISP_S_DEFAULTS_KEEP_THE_FAST_PATH");
        assert!(!vm.terminal_passthrough_key(&CommandEvent::Character(25)).unwrap());
        // An init's global command hooks are skipped; a buffer-local one is a
        // package watching this buffer, so its keys go through the loop.
        vm.eval_source("(add-hook 'pre-command-hook #'ignore) (add-hook 'post-command-hook #'ignore)").unwrap();
        assert!(vm.terminal_passthrough_key(&CommandEvent::Character('c' as i64)).unwrap(), "GLOBAL_HOOKS_KEEP_THE_FAST_PATH");
        vm.eval_source("(add-hook 'post-command-hook #'identity nil t)").unwrap();
        assert!(!vm.terminal_passthrough_key(&CommandEvent::Character('c' as i64)).unwrap(), "A_BUFFER_LOCAL_HOOK_DECLINES_IT");
        vm.eval_source("(remove-hook 'post-command-hook #'identity t)").unwrap();
        assert!(vm.terminal_passthrough_key(&CommandEvent::Character('c' as i64)).unwrap(), "ONLY_OUR_LOCAL_HOOK_LEFT");
        state.borrow_mut().sent.clear();
        // The GUI's own control keys (VM2-GUI-KEYS) take the fast path and
        // reach the program as the control characters a terminal has for
        // them, as the Tab key does; through the command loop too.
        let key = |c: char, modifiers: u32| romacs_vm_gui::native::translate(romacs_display_runtime::thread_comm::InputEvent::Key {
            key: romacs_display_runtime::host_types::FrontendKey::Character(c), modifiers, pressed: true, emacs_frame_id: 0 }).unwrap();
        let keys = vec![key('m', C), key('i', C), key('[', C), key('m', C | M), key(' ', C), key('?', C),
                        CommandEvent::Named("tab".into())];
        let bytes = [&b"\r"[..], b"\t", b"\x1b", b"\x1b\r", b"\0", b"\x7f", b"\t"].map(<[u8]>::to_vec);
        for event in &keys {
            assert!(vm.terminal_passthrough_key(event).unwrap(), "GUI_KEY_ON_THE_FAST_PATH {event:?}");
        }
        assert_eq!(std::mem::take(&mut state.borrow_mut().sent), bytes, "GUI_KEYS_SEND_THEIR_CONTROL_CHARACTERS");
        let signals = type_keys(&mut vm, keys, 7);
        assert!(signals.iter().all(Option::is_none), "{signals:?}");
        assert_eq!(std::mem::take(&mut state.borrow_mut().sent), bytes, "AND_THROUGH_THE_COMMAND_LOOP");
        // An exception keeps a key with Emacs by either spelling: "TAB" the
        // Tab key and Ctrl+i, "C-<m>" Ctrl+m alone.
        vm.eval_source("(let ((romacs-term-keymap-exceptions (append '(\"TAB\" \"C-<m>\") romacs-term-keymap-exceptions)))
                      (romacs-term-update-keymaps))").unwrap();
        for (event, sent) in [("tab", false), ("C-i", false), ("C-m", false), ("return", true)] {
            assert_eq!(vm.terminal_passthrough_key(&CommandEvent::Named(event.into())).unwrap(), sent, "EXCEPTION_BY_EITHER_SPELLING {event}");
        }
        vm.eval_source("(romacs-term-update-keymaps)").unwrap();
        state.borrow_mut().sent.clear();
        // While a minibuffer reads, even with the terminal's window selected,
        // the keys are the minibuffer's.
        vm.eval_source("(setq romacs--minibuf-level 1)").unwrap();
        assert!(!vm.terminal_passthrough_key(&CommandEvent::Character('c' as i64)).unwrap(), "A_MINIBUFFER_READ_KEEPS_ITS_KEYS");
        vm.eval_source("(setq romacs--minibuf-level 0)").unwrap();
        // M-x reads its command in the minibuffer, whose keys are Emacs's.
        vm.eval_source("(setq ran nil) (defun tl-run () (interactive) (setq ran (list (buffer-name) romacs-term--latches)))").unwrap();
        let mut keys = vec![CommandEvent::Character(0x0800_0000 | 'x' as i64)];
        keys.extend(chars("tl-run"));
        keys.push(CommandEvent::Named("return".into()));
        let signals = type_keys(&mut vm, keys, 1);
        assert!(signals[0].is_none(), "{signals:?}");
        assert_eq!(printed(&mut vm, "ran"), "(\"*romacs-term*\" nil)", "M_X_RUNS_ITS_COMMAND");
        assert!(state.borrow().sent.is_empty(), "THE_MINIBUFFER_S_KEYS_ARE_NOT_SENT");
    });
}




fn real_terminal() -> Vm {
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    vm.set_terminal_host(Some(Box::new(romacs_vm_gui::terminal::service::Service::new()))).unwrap();
    let home = home::private_home(&mut vm, "terminal-publication");
    startup::initialize_files(&mut vm, &[]).unwrap();
    let directory = serde_json::to_string(&format!("{}/", home.display())).unwrap();
    vm.eval_source(&format!("(setq romacs-keeper-enabled nil default-directory {directory}) (setq terminal (romacs-term \"/bin/sh\"))")).unwrap();
    vm
}

fn send(vm: &mut Vm, bytes: &[u8]) {
    vm.terminal_send(1, bytes).unwrap();
}

fn terminal_has(vm: &mut Vm, buffer: &str, text: &str) -> bool {
    let text = serde_json::to_string(text).unwrap();
    printed(vm, &format!("(with-current-buffer {buffer} (save-excursion (goto-char (point-min)) (search-forward {text} nil t)))")) != "nil"
}

fn wait_for_terminal(vm: &mut Vm, buffer: &str, text: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let repaint = vm.poll_terminal_output().unwrap();
        if terminal_has(vm, buffer, text) { return repaint; }
        assert!(Instant::now() < deadline, "PTY did not publish {text}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn alternate_screen_preserves_buffer_identity_and_routes_keys() {
    let mut vm = real_terminal();
    send(&mut vm, br#"stty raw -echo; printf '\033[?1049h\033[HALT_%s\r\n' LIVE; key=$(dd bs=1 count=1 2>/dev/null); printf 'KEY_%s\r\n' "$key"; read done
"#);
    let active = "(window-buffer (selected-window))";
    wait_for_terminal(&mut vm, active, "ALT_LIVE");
    assert_eq!(printed(&mut vm, "(eq (window-buffer (selected-window)) terminal)"), "t");
    assert_eq!(printed(&mut vm, "(eq (romacs-term) terminal)"), "t");
    assert_eq!(type_keys(&mut vm, chars("h"), 1), vec![None]);
    wait_for_terminal(&mut vm, active, "KEY_h");
}

#[test]
fn pending_screen_change_blocks_keys_until_the_screen_is_shown() {
    let mut vm = real_terminal();
    send(&mut vm, br#"stty raw -echo; printf 'KEY_%s\r\n' READY; read first; printf '\033[?1049h\033[HALT_%s\r\n' OPEN; key=$(dd bs=1 count=1 2>/dev/null); printf 'SEEN_%s\r\n' "$key"; read last
"#);
    wait_for_terminal(&mut vm, "terminal", "KEY_READY");
    // The shell's read uses raw mode, so a literal LF ends it.
    send(&mut vm, b"go\n");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !vm.terminal_input_state(1).unwrap().alternate_screen {
        assert!(Instant::now() < deadline, "helper did not publish the alternate mode");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(printed(&mut vm, "(eq (current-buffer) terminal)"), "t");
    // Editor prefixes still enter the command loop. A data key already
    // classified as terminal input is consumed without sending it.
    assert!(!vm.terminal_passthrough_key(&CommandEvent::Character(24)).unwrap());
    assert!(vm.terminal_passthrough_key(&CommandEvent::Character('g' as i64)).unwrap());
    assert_eq!(printed(&mut vm, "(condition-case nil (romacs-term-interrupt) (user-error 'cancelled))"), "cancelled");
    let active = "(window-buffer (selected-window))";
    wait_for_terminal(&mut vm, active, "ALT_OPEN");
    assert_eq!(type_keys(&mut vm, chars("h"), 1), vec![None]);
    wait_for_terminal(&mut vm, active, "SEEN_h");
}

#[test]
fn terminal_input_rechecks_the_window_after_reading_or_transforming() {
    let mut vm = real_terminal();
    vm.eval_source(r#"(setq other (romacs-term "/bin/sh" 2))
                      (defvar yank-transform-functions nil)
                      (switch-to-buffer terminal)"#).unwrap();
    assert_eq!(printed(&mut vm, r"
        (let ((original (symbol-function 'read-event)))
          (unwind-protect
              (progn
                (fset 'read-event (lambda (&rest _) (switch-to-buffer other) ?g))
                (condition-case nil (romacs-term-send-next-key) (user-error 'cancelled)))
            (fset 'read-event original)))"), "cancelled");
    vm.eval_source("(switch-to-buffer terminal)").unwrap();
    assert_eq!(printed(&mut vm, r#"
        (let ((yank-transform-functions (list (lambda (text) (switch-to-buffer other) text))))
          (condition-case nil (romacs-term--paste "x" (romacs-term--input-origin)) (user-error 'cancelled)))"#), "cancelled");
}

#[test]
fn terminal_publication_respects_scrollback_in_another_frame() {
    let mut vm = real_terminal();
    vm.set_host_input(Some(Box::new(Keyboard(std::collections::VecDeque::new()))));
    vm.eval_source("(setq first (selected-frame) second (romacs--create-frame nil))
                    (setq pane (frame-first-window second))
                    (set-window-buffer pane terminal) (select-frame first)").unwrap();
    send(&mut vm, br"stty -echo; seq -f 'FRAME_%04g' 250; read first; printf 'FRAME_%s\n' NEXT; read last
");
    wait_for_terminal(&mut vm, "terminal", "FRAME_0250");
    // Like mwheel: move the other frame's pane, restore the selection, then
    // let the terminal's post-command tracker run in the selected frame.
    vm.eval_source(r#"
        (unwind-protect
            (progn (select-window pane) (goto-char (point-min))
                   (search-forward "FRAME_0030") (beginning-of-line)
                   (set-window-start pane (point)))
          (select-frame first))
        (romacs-term--track)
    "#).unwrap();
    let row = "(with-current-buffer terminal (save-excursion (goto-char (window-start pane))
                  (buffer-substring-no-properties (point) (+ (point) 10))))";
    assert_eq!(printed(&mut vm, row), "\"FRAME_0030\"");
    send(&mut vm, b"go\n");
    wait_for_terminal(&mut vm, "terminal", "FRAME_NEXT");
    assert_eq!(printed(&mut vm, row), "\"FRAME_0030\"");
}

#[test]
fn alternate_refresh_keeps_the_dormant_primary_places() {
    let mut vm = real_terminal();
    send(&mut vm, br"stty -echo; seq -f 'ROW_%04g' 500; read first; printf '\033[?1049h\033[HALT_%s\n' SHOW; read second; printf 'ALT_%s\n' REFRESH; read third; printf '\033[?1049l'; read last
");
    wait_for_terminal(&mut vm, "terminal", "ROW_0500");
    vm.eval_source(r#"
        (romacs--term-follow 1 nil)
        (goto-char (point-min)) (search-forward "ROW_0250") (beginning-of-line)
        (set-window-start (selected-window) (point))
        (setq retained (copy-marker (point)))
        (let ((inhibit-read-only t))
          (put-text-property (point) (+ 8 (point)) 'help-echo "kept"))
    "#).unwrap();
    send(&mut vm, b"go\n");
    let active = "(window-buffer (selected-window))";
    wait_for_terminal(&mut vm, active, "ALT_SHOW");
    assert_eq!(printed(&mut vm, "(eq (window-buffer (selected-window)) terminal)"), "t");
    vm.eval_source("(let ((inhibit-read-only t)) (goto-char (point-min)) (insert \"x\"))").unwrap();
    send(&mut vm, b"go\n");
    wait_for_terminal(&mut vm, active, "ALT_REFRESH");
    send(&mut vm, b"go\n");
    wait_for_terminal(&mut vm, "terminal", "ROW_0250");
    assert_eq!(printed(&mut vm, r"
        (list (= (window-start) (marker-position retained))
              (get-text-property (marker-position retained) 'help-echo)
              (buffer-substring-no-properties (marker-position retained)
                                              (+ (marker-position retained) 8)))"),
        "(t \"kept\" \"ROW_0250\")");
}

#[test]
fn terminal_refresh_publishes_complete_history() {
    let mut vm = real_terminal();
    send(&mut vm, br"stty -echo; seq -f 'ROW_%04g' 500; read first; printf 'REFRESH_%s\n' DONE; read last
");
    wait_for_terminal(&mut vm, "terminal", "ROW_0500");
    vm.eval_source("(let ((inhibit-read-only t)) (goto-char (point-min)) (insert \"x\"))").unwrap();
    send(&mut vm, b"go\n");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        vm.poll_terminal_output().unwrap();
        assert!(terminal_has(&mut vm, "terminal", "ROW_0250"), "refresh briefly removed retained history");
        if terminal_has(&mut vm, "terminal", "REFRESH_DONE") { break; }
        assert!(Instant::now() < deadline, "PTY did not refresh");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn terminal_publication_repaints_a_visible_clone_once_and_leaves_hidden_text_alone() {
    let mut vm = real_terminal();
    send(&mut vm, br"stty -echo; printf 'CLONE_%s\n' READY; read first; printf 'CLONE_%s\n' NEXT; read second; printf 'CLONE_%s\n' HIDDEN; read last
");
    wait_for_terminal(&mut vm, "terminal", "CLONE_READY");
    vm.set_host_input(Some(Box::new(Keyboard(std::collections::VecDeque::new()))));
    vm.eval_source(r#"
        (setq first (selected-frame) other (romacs--create-frame nil)
              clone (make-indirect-buffer terminal "clone" t))
        (set-window-buffer (frame-first-window other) clone)
        (set-window-buffer (selected-window) (get-buffer-create "control"))
        (select-frame first)
    "#).unwrap();
    send(&mut vm, b"go\n");
    assert!(wait_for_terminal(&mut vm, "clone", "CLONE_NEXT"), "clone is visible in the second frame");
    assert!(!vm.poll_terminal_output().unwrap(), "the batch already asked for a repaint");

    vm.eval_source(r#"(set-window-buffer (frame-first-window other) (get-buffer "control"))"#).unwrap();
    send(&mut vm, b"go\n");
    assert!(!wait_for_terminal(&mut vm, "clone", "CLONE_HIDDEN"), "no window shows the shared text");
}

#[test]
fn returning_from_alternate_screen_restores_horizontal_scroll() {
    let mut vm = real_terminal();
    send(&mut vm, br"stty -echo; printf 'SCROLL_%s\n' READY; read first; printf '\033[?1049h\033[HALT_%s\n' SHOW; read second; printf '\033[?1049lBACK_%s\n' HERE; read last
");
    wait_for_terminal(&mut vm, "terminal", "SCROLL_READY");
    vm.eval_source("(setq pane (selected-window)) (romacs--term-follow 1 nil) (set-window-hscroll pane 17)").unwrap();
    send(&mut vm, b"go\n");
    wait_for_terminal(&mut vm, "(window-buffer pane)", "ALT_SHOW");
    assert_eq!(printed(&mut vm, "(window-hscroll pane)"), "0");
    send(&mut vm, b"go\n");
    wait_for_terminal(&mut vm, "terminal", "BACK_HERE");
    assert_eq!(printed(&mut vm, "(window-hscroll pane)"), "17");
}

#[test]
fn alternate_screen_keeps_buffer_locals_intact() {
    let mut vm = real_terminal();
    vm.eval_source("(set (make-local-variable 'pre-redisplay-functions) '(ignore))").unwrap();
    send(&mut vm, br"stty -echo; printf '\033[?1049h\033[HALT_%s\n' READY; read first
");
    wait_for_terminal(&mut vm, "(window-buffer (selected-window))", "ALT_READY");
    assert_eq!(printed(&mut vm, "(eq (window-buffer (selected-window)) terminal)"), "t");
    assert_eq!(printed(&mut vm, "(buffer-local-value 'pre-redisplay-functions terminal)"), "(ignore)");
}
