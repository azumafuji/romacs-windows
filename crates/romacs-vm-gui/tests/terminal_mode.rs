use romacs_vm_gui::{command, fonts, startup};
use romacs_vm::{CommandEvent, MOUSE_REPORT_CLICK, MOUSE_SGR, TerminalBatch, TerminalCursorShape, TerminalDelta, TerminalEdit, TerminalHost, TerminalInputState, TerminalPublication, TerminalSideband, TerminalStyle, TerminalStyleRun, Vm};
use std::{cell::RefCell, rc::Rc};
#[path = "support/home.rs"]
mod home;

thread_local! {
    /// The foreground of the first cell this thread's terminal shows.
    static FOREGROUND: std::cell::Cell<romacs_vm::TerminalColor> = const { std::cell::Cell::new(romacs_vm::TerminalColor::Rgb([200,30,20])) };
}
/// The fake terminal: what it shows and the bytes it was sent.
struct State { created: u64, text: String, cursor: usize, screen: usize, revision: u64, alternate: bool, screen_gen: u64, mouse_mode: u8, bracketed: bool, pending: bool, exited: bool, child: bool, title: Option<String>, bell: u64, clipboard: Option<String>, sent: Vec<Vec<u8>>, sent_by_session: Vec<(u64, Vec<u8>)> }
type Shared = Rc<RefCell<State>>;
impl State {
    /// Show TEXT with the cursor at its end, from SCREEN, as a publication.
    fn show(&mut self, text: &str, screen: usize) { self.text = text.into(); self.cursor = text.len(); self.screen = screen; self.revision += 1; self.pending = true; }
}
#[derive(Clone)]
struct Host(Shared);
impl TerminalHost for Host {
    fn create(&mut self, _: &str, _: &str, _: u16, _: u16) -> Result<u64,String> { let mut s = self.0.borrow_mut(); s.created += 1; Ok(s.created) }
    fn send(&mut self, id: u64, bytes: &[u8]) -> Result<(),String> { let mut s = self.0.borrow_mut(); s.sent.push(bytes.to_vec()); s.sent_by_session.push((id, bytes.to_vec())); Ok(()) }
    fn resize(&mut self, _: u64, _: u16, _: u16) -> Result<(),String> { Ok(()) }
    fn close(&mut self, _: u64) -> Result<(),String> { Ok(()) }
    fn input_state(&mut self, _: u64) -> Result<TerminalInputState,String> {
        let s = self.0.borrow();
        Ok(TerminalInputState { running:!s.exited, application_cursor:false, bracketed_paste:s.bracketed, alternate_screen:s.alternate, screen_gen:s.screen_gen, mouse_mode:s.mouse_mode, shell_foreground:!s.child, ..Default::default() })
    }
    fn changed_sessions(&mut self) -> Vec<u64> { let mut s = self.0.borrow_mut(); if std::mem::take(&mut s.pending) { (1..=s.created).collect() } else { vec![] } }
    fn publication(&mut self, _: u64) -> Result<TerminalPublication,String> {
        let mut s = self.0.borrow_mut();
        let style = TerminalStyle { foreground:FOREGROUND.get(), ..Default::default() };
        let styles = if s.text.is_empty() { vec![] } else { vec![TerminalStyleRun { bytes:0..1, style }] };
        let clipboard = s.clipboard.take();
        Ok(TerminalPublication::Delta(Box::new(TerminalBatch {
            base: 0, revision: s.revision, alternate_screen: s.alternate, screen_gen: s.screen_gen, cursor_shape: TerminalCursorShape::Block,
            default_colors: [None; 2], palette: std::sync::Arc::from([]), title: s.title.clone(), cwd: None, bell: s.bell, clipboard,
            sideband: TerminalSideband::default(), grids: vec![TerminalDelta {
                edits: vec![TerminalEdit { bytes: 0..0, text: s.text.clone() }],
                keep_styles: 0..0, styles, links: Vec::new(), cursor_byte: s.cursor, screen_start_byte: s.screen, alternate_screen: s.alternate,
            }],
        })))
    }
}
/// A host keyboard: each key, and what the terminal does while the key is
/// awaited, so it is live when the key arrives.
type Before = Option<Box<dyn Fn(&mut State)>>;
struct Keyboard(std::collections::VecDeque<(CommandEvent, Before)>, Shared);
impl romacs_vm::HostInput for Keyboard {
    fn input_pending(&mut self) -> bool { !self.0.is_empty() }
    fn redisplay(&mut self, _: romacs_vm::HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<romacs_vm::HostEvent, String> {
        let (key, before) = self.0.pop_front().ok_or("keys exhausted")?;
        if let Some(before) = before { before(&mut self.1.borrow_mut()); }
        Ok(romacs_vm::HostEvent::Key(key))
    }
}
fn setup() -> (Vm,Shared) {
    let state=Rc::new(RefCell::new(State { created:0, text:"$ ".into(), cursor:2, screen:0, revision:1, alternate:false, screen_gen:0, mouse_mode:0, bracketed:false, pending:false, exited:false, child:false, title:None, bell:0, clipboard:None, sent:vec![], sent_by_session:vec![] }));
    let mut vm=Vm::new();
    vm.set_collection_floor(1); vm.set_frame_geometry(1000,700,20,10).unwrap();
    vm.set_terminal_host(Some(Box::new(Host(state.clone())))).unwrap();
    startup::initialize_files(&mut vm,&[]).unwrap(); (vm,state)
}
fn printed(vm:&mut Vm,s:&str)->String {vm.eval_source(s).unwrap().display().unwrap()}
fn open(vm:&mut Vm) {
    assert_eq!(printed(vm,"(fboundp 'romacs-term)"),"t","TERMINAL_COMMAND_MUST_BE_AVAILABLE");
    // The terminal host here is a stand-in in this process: no keeper.
    vm.eval_source("(setq romacs-keeper-enabled nil)").unwrap();
    vm.eval_source("(romacs-term \"/bin/sh\")").unwrap(); vm.poll_terminal_output().unwrap();
}
const META: i64 = 0x0800_0000;
fn ch(c: char) -> CommandEvent { CommandEvent::Character(c as i64) }
fn named(name: &str) -> CommandEvent { CommandEvent::Named(name.into()) }
/// Type KEYS through the Lisp command loop, COMMANDS commands of them;
/// return what each command signalled.
fn type_keys(vm: &mut Vm, state: &Shared, keys: Vec<(CommandEvent, Before)>, commands: usize) -> Vec<Option<String>> {
    vm.set_host_input(Some(Box::new(Keyboard(keys.into(), state.clone()))));
    let out = (0..commands).map(|_| vm.host_command().unwrap().signal.map(|s| format!("{} {}", s.condition, s.data))).collect();
    vm.set_host_input(None);
    out
}
fn keys(events: &[CommandEvent]) -> Vec<(CommandEvent, Before)> { events.iter().map(|e| (e.clone(), None)).collect() }
fn sent(state: &Shared) -> Vec<Vec<u8>> { std::mem::take(&mut state.borrow_mut().sent) }

#[test]
fn keys_reach_the_program_through_the_command_loop() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(setq ran nil) (define-key global-map [24 ?t] (lambda () (interactive) (setq ran 'c-x-t)))").unwrap();
    let events = [ch('a'), CommandEvent::Character(1), CommandEvent::Character(META | 'f' as i64), named("up"), named("return"),
                  ch('λ'), named("escape"), CommandEvent::Character(9), CommandEvent::Character(127), named("C-left"), named("f5")];
    let signals = type_keys(&mut vm, &state, keys(&events), events.len());
    assert!(signals.iter().all(Option::is_none), "{signals:?}");
    assert_eq!(sent(&state), vec![b"a".to_vec(), vec![1], b"\x1bf".to_vec(), b"\x1b[A".to_vec(), b"\r".to_vec(), "λ".as_bytes().to_vec(),
                                  b"\x1b".to_vec(), b"\t".to_vec(), b"\x7f".to_vec(), b"\x1b[1;5D".to_vec(), b"\x1b[15~".to_vec()], "EVERY_KEY_SENDS_THE_TERMINAL_S_BYTES");
    // An exception keeps its Emacs binding; C-c C-c and C-c C-k interrupt.
    let signals = type_keys(&mut vm, &state, keys(&[CommandEvent::Character(24), ch('t'), CommandEvent::Character(3), CommandEvent::Character(3),
                                                    CommandEvent::Character(3), CommandEvent::Character(11)]), 3);
    assert!(signals.iter().all(Option::is_none), "{signals:?}");
    assert_eq!(printed(&mut vm, "ran"), "c-x-t", "C_X_IS_AN_EXCEPTION");
    assert_eq!(sent(&state), vec![vec![3], vec![3]], "C_C_C_C_AND_C_C_C_K_SEND_EXACTLY_ETX");
    // Outside a terminal, Escape is ESC: Escape f is M-f.
    vm.eval_source("(set-window-buffer (selected-window) (get-buffer-create \"plain\")) (set-buffer \"plain\") (insert \"one two\") (goto-char 1)").unwrap();
    type_keys(&mut vm, &state, keys(&[named("escape"), ch('f')]), 1);
    assert_eq!(printed(&mut vm, "(list (point) last-command)"), "(4 forward-word)", "ESCAPE_IS_ESC_OUTSIDE_A_TERMINAL");
    assert!(sent(&state).is_empty());
}

#[test]
fn keymaps_regenerated_before_the_first_terminal_still_route() {
    let (mut vm,state)=setup();
    vm.eval_source("(romacs-term-update-keymaps)").unwrap();
    open(&mut vm);
    type_keys(&mut vm, &state, keys(&[ch('a')]), 1);
    assert_eq!(sent(&state), vec![b"a".to_vec()], "THE_HOOKS_ARE_INSTALLED_ANYWAY");
}

#[test]
fn user_bindings_and_exceptions_choose_what_stays_with_emacs() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(setq ran nil)
      (define-key romacs-term-mode-map [1] (lambda () (interactive) (setq ran 'user-c-a)))
      (define-key global-map [2] (lambda () (interactive) (setq ran 'global-c-b)))
      (define-key global-map [5] (lambda () (interactive) (setq ran 'global-c-e)))
      (define-key global-map [?\\M-x] (lambda () (interactive) (setq ran 'global-m-x)))").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(1)]), 1);
    assert_eq!(printed(&mut vm, "ran"), "user-c-a", "A_USER_BINDING_ON_THE_MODE_MAP_WINS");
    vm.eval_source("(define-key global-map [?q] (lambda () (interactive) (setq ran 'global-q)))").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(2), CommandEvent::Character(5), ch('q')]), 3);
    assert_eq!(sent(&state), vec![vec![2], vec![5], b"q".to_vec()], "GLOBAL_BINDINGS_LOSE_TO_THE_PROGRAM");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(META | 'x' as i64)]), 1);
    assert_eq!(printed(&mut vm, "ran"), "global-m-x", "M_X_IS_AN_EXCEPTION");
    vm.eval_source("(setq romacs-term-keymap-exceptions (cons \"C-e\" romacs-term-keymap-exceptions)) (romacs-term-update-keymaps)").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(5)]), 1);
    assert_eq!(printed(&mut vm, "ran"), "global-c-e", "AN_ADDED_EXCEPTION_RUNS_ITS_EMACS_COMMAND");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(1)]), 1);
    assert_eq!(printed(&mut vm, "ran"), "user-c-a", "THE_USER_BINDING_SURVIVES_REGENERATION");
    assert!(sent(&state).is_empty(), "AN_ADDED_EXCEPTION_STAYS_WITH_EMACS");
    assert_eq!(printed(&mut vm, "(eq (current-local-map) romacs-term-mode-map)"), "t", "BETWEEN_SEQUENCES_THE_LOCAL_MAP_IS_THE_MODE_S");
}

#[test]
fn yank_sends_the_kill_as_a_paste() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(setq interprogram-paste-function nil kill-ring (list \"one\\ntwo\" \"a\\e[201~b\\003c\") kill-ring-yank-pointer kill-ring)").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(25)]), 1);
    assert_eq!(sent(&state), vec![b"one\rtwo".to_vec()], "AN_UNBRACKETED_PASTE_SENDS_LINE_ENDS_AS_RET");
    state.borrow_mut().bracketed = true;
    vm.eval_source("(setq kill-ring-yank-pointer kill-ring)").unwrap();
    // The second kill, bracketed, its ESC and ETX dropped.
    vm.eval_source("(romacs-term-yank 2)").unwrap();
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"$ \"", "NOTHING_IS_INSERTED_INTO_THE_TERMINAL");
    let got = sent(&state);
    assert_eq!(got.last().unwrap(), &b"\x1b[200~a[201~bc\x1b[201~".to_vec(), "A_BRACKETED_PASTE_CANNOT_END_ITSELF: {got:?}");
}

#[test]
fn a_window_moved_off_the_cursor_is_an_emacs_buffer_until_typing() {
    let (mut vm,state)=setup(); open(&mut vm);
    state.borrow_mut().show("one\ntwo\n$ ", 0); vm.poll_terminal_output().unwrap();
    vm.eval_source("(define-key global-map [24 ?g] (lambda () (interactive) (goto-char 1)))").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(24), ch('g')]), 1);
    assert_eq!(printed(&mut vm, "(list (point) (plist-get (romacs--term-state romacs-term-session) :following))"), "(1 nil)", "MOVING_POINT_LEAVES_THE_CURSOR");
    state.borrow_mut().show("one\ntwo\n$ ls\nthree\n$ ", 0); vm.poll_terminal_output().unwrap();
    assert_eq!(printed(&mut vm, "(point)"), "1", "OUTPUT_KEEPS_AN_AWAY_WINDOW_WHERE_IT_IS");
    // Emacs keys move and refuse edits there, and send nothing.
    let signals = type_keys(&mut vm, &state, keys(&[CommandEvent::Character(6), CommandEvent::Character(4)]), 2);
    assert_eq!(printed(&mut vm, "(point)"), "2");
    assert!(signals[1].as_deref().is_some_and(|s| s.starts_with("buffer-read-only")), "{signals:?}");
    assert!(sent(&state).is_empty(), "AN_AWAY_WINDOW_SENDS_NOTHING");
    // Typing puts it back on the cursor and sends the key.
    type_keys(&mut vm, &state, keys(&[ch('x')]), 1);
    assert_eq!(sent(&state), vec![b"x".to_vec()], "TYPING_SENDS");
    assert_eq!(printed(&mut vm, "(list (point) (plist-get (romacs--term-state romacs-term-session) :following))"), "(22 t)", "TYPING_SNAPS_BACK");
}

#[test]
fn c_c_c_j_leaves_the_cursor_and_returns() {
    let (mut vm,state)=setup(); open(&mut vm);
    state.borrow_mut().show("one\ntwo\n$ ", 0); vm.poll_terminal_output().unwrap();
    let cursor = printed(&mut vm, "(point)");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(3), CommandEvent::Character(10)]), 1);
    assert_eq!(printed(&mut vm, "(list (point) (plist-get (romacs--term-state romacs-term-session) :following) (current-message))"),
               format!("({cursor} nil \"Free mode: type or C-c C-j to return to input\")"), "C_C_C_J_LEAVES_AT_THE_CURSOR");
    assert!(sent(&state).is_empty(), "LEAVING_SENDS_NOTHING");
    // Emacs keys move there; C-c C-j again returns to the cursor.
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(16)]), 1);
    assert_ne!(printed(&mut vm, "(point)"), cursor, "C_P_MOVES_IN_THE_SCROLLBACK");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(3), CommandEvent::Character(10)]), 1);
    assert_eq!(printed(&mut vm, "(list (point) (plist-get (romacs--term-state romacs-term-session) :following))"), format!("({cursor} t)"), "C_C_C_J_RETURNS");
    // Leaving, then typing, also returns and sends the key.
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(3), CommandEvent::Character(10), ch('x')]), 2);
    assert_eq!(sent(&state), vec![b"x".to_vec()], "TYPING_AFTER_LEAVING_SENDS");
    assert_eq!(printed(&mut vm, "(plist-get (romacs--term-state romacs-term-session) :following)"), "t", "TYPING_RETURNS");
    // An exited terminal's buffer is plain already: no mode to switch.
    { let mut s = state.borrow_mut(); s.exited = true; s.show("$ exit", 0); }
    vm.poll_terminal_output().unwrap();
    assert_eq!(printed(&mut vm, "(condition-case e (romacs-term-leave) (user-error (car (cdr e))))"), "\"The terminal has exited\"",
               "NO_LEAVING_AN_EXITED_TERMINAL");
}

/// Input mode and free mode: C-c and C-x stay Emacs prefixes on every
/// screen, C-q gives the program the next key whatever it is, and C-c C-j
/// frees the window (search, select, copy) and returns, on the alternate
/// screen too.
#[test]
fn input_and_free_modes_hold_on_every_screen() {
    let (mut vm,state)=setup(); open(&mut vm);
    let following = |vm: &mut Vm| printed(vm, "(list (plist-get (romacs--term-state romacs-term-session) :following) (romacs-term-input-mode))");
    let c = CommandEvent::Character;
    for alternate in [false, true] {
        { let mut s = state.borrow_mut(); s.alternate = alternate; s.show(if alternate { "nano\nline two\n" } else { "one\ntwo\n$ " }, 0); }
        vm.poll_terminal_output().unwrap();
        sent(&state);
        // C-c is a prefix: a quit, an undefined suffix and C-c C-c leak no byte but ETX.
        assert!(!vm.terminal_passthrough_key(&c(3)).unwrap() && !vm.terminal_passthrough_key(&c(17)).unwrap(), "C_C_AND_C_Q_GO_THROUGH_THE_LOOP {alternate}");
        type_keys(&mut vm, &state, keys(&[c(3), c(7), c(3), ch('z'), c(3), c(3)]), 3);
        assert_eq!(sent(&state), vec![vec![3]], "ONLY_C_C_C_C_REACHES_THE_PROGRAM {alternate}");
        // C-q sends the next key raw: C-x and C-c for nano, C-q itself.
        type_keys(&mut vm, &state, keys(&[c(17), c(24), c(17), c(3), c(17), c(17)]), 3);
        assert_eq!(sent(&state), vec![vec![24], vec![3], vec![17]], "C_Q_QUOTES_THE_NEXT_KEY {alternate}");
        assert_eq!(following(&mut vm), "(t input)", "INPUT_MODE {alternate}");
        // C-c C-j frees the window: output leaves it where it is, Emacs keys move it.
        type_keys(&mut vm, &state, keys(&[c(3), c(10)]), 1);
        assert_eq!(following(&mut vm), "(nil free)", "C_C_C_J_FREES {alternate}");
        type_keys(&mut vm, &state, keys(&[c(META | '<' as i64)]), 1);
        { let mut s = state.borrow_mut(); let text = format!("{}x", s.text); s.show(&text, 0); }
        vm.poll_terminal_output().unwrap();
        assert_eq!(printed(&mut vm, "(list (point) (romacs-term-input-mode))"), "(1 free)", "OUTPUT_KEEPS_A_FREE_WINDOW {alternate}");
        assert!(!vm.terminal_passthrough_key(&ch('a')).unwrap(), "A_FREE_WINDOW_TAKES_NO_FAST_PATH {alternate}");
        assert!(sent(&state).is_empty(), "FREEING_SENDS_NOTHING {alternate}");
        type_keys(&mut vm, &state, keys(&[c(3), c(10)]), 1);
        assert_eq!(following(&mut vm), "(t input)", "C_C_C_J_RETURNS_TO_INPUT {alternate}");
        assert!(sent(&state).is_empty());
    }
    // A switch of screens (a program starts or leaves) returns a free window
    // to input: the text it was freed over is gone.
    type_keys(&mut vm, &state, keys(&[c(3), c(10)]), 1);
    assert_eq!(following(&mut vm), "(nil free)");
    { let mut s = state.borrow_mut(); s.alternate = false; s.show("$ ", 0); }
    vm.poll_terminal_output().unwrap();
    assert_eq!(following(&mut vm), "(t input)", "A_SCREEN_SWITCH_RETURNS_TO_INPUT");
    // C-q in an exited terminal says so before it reads a key.
    { let mut s = state.borrow_mut(); s.exited = true; s.show("$ exit", 0); }
    vm.poll_terminal_output().unwrap();
    assert_eq!(printed(&mut vm, "(condition-case e (romacs-term-send-next-key) (user-error (car (cdr e))))"), "\"The terminal has exited\"", "C_Q_IN_AN_EXITED_TERMINAL");
    // An exited terminal is plain text already.
    { let mut s = state.borrow_mut(); s.alternate = false; s.exited = true; s.show("$ exit", 0); }
    vm.poll_terminal_output().unwrap();
    assert_eq!(printed(&mut vm, "(romacs-term-input-mode)"), "nil", "AN_EXITED_TERMINAL_HAS_NO_MODE");
}

/// Input mode is the program's at the shell's prompt too: C-p, C-n, M-<,
/// M-> and M-p reach bash (its history and line motion), by the fast path;
/// they move point only in free mode.
#[test]
fn motion_keys_reach_the_shell_in_input_mode() {
    let (mut vm,state)=setup(); open(&mut vm);
    state.borrow_mut().show("one\ntwo\n$ ", 0); vm.poll_terminal_output().unwrap();
    let cursor = printed(&mut vm, "(point)");
    let motion = [CommandEvent::Character(16), CommandEvent::Character(14), CommandEvent::Character(META | '<' as i64),
                  CommandEvent::Character(META | '>' as i64), CommandEvent::Character(META | 'p' as i64)];
    let bytes = vec![vec![16], vec![14], b"\x1b<".to_vec(), b"\x1b>".to_vec(), b"\x1bp".to_vec()];
    type_keys(&mut vm, &state, keys(&motion), motion.len());
    assert_eq!(sent(&state), bytes, "MOTION_KEYS_REACH_THE_SHELL");
    assert_eq!(printed(&mut vm, "(list (point) (romacs-term-input-mode))"), format!("({cursor} input)"), "AND_THE_WINDOW_STAYS_IN_INPUT");
    for key in &motion { assert!(vm.terminal_passthrough_key(key).unwrap(), "THE_SHELL_S_MOTION_TAKES_THE_FAST_PATH {key:?}"); }
    assert_eq!(sent(&state), bytes);
    // In free mode they are Emacs's.
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(3), CommandEvent::Character(10), CommandEvent::Character(16)]), 2);
    assert!(sent(&state).is_empty(), "FREE_MODE_SENDS_NOTHING");
    assert_eq!(printed(&mut vm, &format!("(list (< (point) {cursor}) (romacs-term-input-mode))")), "(t free)", "C_P_MOVES_IN_FREE_MODE");
}

#[test]
fn the_prefix_argument_chooses_the_terminal_buffer() {
    let (mut vm,state)=setup();
    let run = |vm: &mut Vm, prefix: &str| printed(vm, &format!("(let ((current-prefix-arg {prefix})) (call-interactively 'romacs-term) (buffer-name))")).trim_matches('"').to_string();
    assert_eq!(run(&mut vm, "nil"), "*romacs-term*", "THE_FIRST_TERMINAL_HAS_THE_PLAIN_NAME");
    assert_eq!(run(&mut vm, "2"), "*romacs-term*<2>", "A_NUMBER_NAMES_ITS_TERMINAL");
    assert_eq!(run(&mut vm, "4"), "*romacs-term*<4>", "NUMBERS_NEED_NO_ORDER");
    assert_eq!(state.borrow().created, 3);
    assert_eq!(run(&mut vm, "nil"), "*romacs-term*", "NO_PREFIX_SWITCHES_BACK");
    assert_eq!(run(&mut vm, "2"), "*romacs-term*<2>", "A_NUMBER_SWITCHES_BACK");
    assert_eq!(state.borrow().created, 3, "SWITCHING_STARTS_NOTHING");
    assert_eq!(run(&mut vm, "'(4)"), "*romacs-term*<3>", "C_U_MAKES_A_NEW_TERMINAL");
    assert_eq!(state.borrow().created, 4);
    // An exited terminal starts afresh under its own name.
    state.borrow_mut().exited = true;
    assert_eq!(run(&mut vm, "nil"), "*romacs-term*", "AN_EXITED_TERMINAL_KEEPS_ITS_NAME");
    assert_eq!(state.borrow().created, 5, "AND_STARTS_AGAIN");
    state.borrow_mut().exited = false;
    assert_eq!(run(&mut vm, "nil"), "*romacs-term*");
    assert_eq!(state.borrow().created, 5);
    assert_eq!(printed(&mut vm, "(length (delq nil (mapcar (lambda (b) (string-match \"\\`\\*romacs-term\\*\" (buffer-name b))) (buffer-list))))"), "4", "ONE_BUFFER_PER_TERMINAL");
}

#[test]
fn a_binding_in_the_mode_map_wins_over_the_program() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(define-key romacs-term-mode-map [?\\M-p] 'ignore) (romacs-term-update-keymaps)").unwrap();
    let m_p = CommandEvent::Character(META | 'p' as i64);
    type_keys(&mut vm, &state, keys(std::slice::from_ref(&m_p)), 1);
    assert!(sent(&state).is_empty(), "THE_USER_S_M_P_WINS_IN_INPUT_MODE");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(3), CommandEvent::Character(10), m_p]), 2);
    assert!(sent(&state).is_empty(), "AND_IN_FREE_MODE");
}

#[test]
fn a_buffer_that_is_no_terminal_keeps_its_name_and_text() {
    let (mut vm,state)=setup();
    vm.eval_source("(with-current-buffer (get-buffer-create \"*romacs-term*<9>\") (insert \"notes\"))").unwrap();
    assert_eq!(printed(&mut vm, "(condition-case err (let ((current-prefix-arg 9)) (call-interactively 'romacs-term)) (t (car (cdr err))))"),
               "\"Buffer *romacs-term*<9> is not a terminal\"", "A_FOREIGN_BUFFER_REFUSES");
    assert_eq!(printed(&mut vm, "(with-current-buffer (get-buffer \"*romacs-term*<9>\") (buffer-string))"), "\"notes\"", "AND_KEEPS_ITS_TEXT");
    assert_eq!(state.borrow().created, 0, "NOTHING_STARTS");
}

#[test]
fn a_restart_from_the_exited_terminal_keeps_its_directory() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(setq default-directory \"/tmp/\")").unwrap();
    state.borrow_mut().exited = true;
    assert_eq!(printed(&mut vm, "(progn (romacs-term) default-directory)"), "\"/tmp/\"", "THE_NEW_TERMINAL_STARTS_WHERE_THE_OLD_ONE_WAS");
    assert_eq!(state.borrow().created, 2);
}

#[test]
fn the_hint_waits_for_the_echo_area() {
    let (mut vm,state)=setup(); open(&mut vm);
    state.borrow_mut().show("one\ntwo\n$ ", 0); vm.poll_terminal_output().unwrap();
    vm.eval_source("(define-key global-map [24 ?g] (lambda () (interactive) (goto-char 1) (message \"Moved\")))").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(24), ch('g')]), 1);
    assert_eq!(printed(&mut vm, "(current-message)"), "\"Moved\"", "A_COMMAND_KEEPS_ITS_MESSAGE");
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(14)]), 1);
    assert_eq!(printed(&mut vm, "(current-message)"), "\"Free mode: type or C-c C-j to return to input\"", "THE_HINT_COMES_NEXT");
}

#[test]
fn the_alternate_screen_takes_every_key_but_its_exceptions() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(setq ran nil) (define-key global-map [24 ?t] (lambda () (interactive) (setq ran 'c-x-t)))").unwrap();
    { let mut s = state.borrow_mut(); s.alternate = true; s.show("vim", 0); }
    vm.poll_terminal_output().unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(25), CommandEvent::Character(22), named("escape"),
                                      CommandEvent::Character(24), ch('t')]), 4);
    assert_eq!(sent(&state), vec![vec![25], vec![22], vec![27]], "C_Y_C_V_AND_ESCAPE_REACH_THE_PROGRAM_AT_ONCE");
    assert_eq!(printed(&mut vm, "ran"), "c-x-t", "C_X_STAYS_WITH_EMACS");
}

#[test]
fn a_sequence_keeps_the_route_it_started_with() {
    let (mut vm,state)=setup(); open(&mut vm);
    // vim takes the screen between C-c and C-k: still the interrupt, which
    // waits for the screen to be shown rather than reach a screen the
    // user has not seen.
    vm.eval_source("(setq ran nil pre-command-hook (cons (lambda () (setq ran (cons this-command ran))) pre-command-hook))").unwrap();
    let vim: Before = Some(Box::new(|s: &mut State| { s.alternate = true; s.show("vim", 0); }));
    let signals = type_keys(&mut vm, &state, vec![(CommandEvent::Character(3), None), (CommandEvent::Character(11), vim)], 1);
    assert_eq!(signals, vec![Some("user-error (\"Wait for the active terminal screen\")".to_owned())]);
    assert_eq!(printed(&mut vm, "(list ran (plist-get (romacs--term-state romacs-term-session) :alternate))"), "((romacs-term-interrupt) t)",
               "A_PREFIX_STARTED_ON_THE_NORMAL_SCREEN_KEEPS_ITS_MAPS");
    assert!(sent(&state).is_empty(), "nothing reaches the screen being switched to");
    // A sequence started in another buffer gets Emacs maps in the terminal.
    assert_eq!(printed(&mut vm, "(let ((term (current-buffer)) (other (get-buffer-create \"other\")))
        (set-buffer other) (romacs-term--sequence-start)
        (prog1 (with-current-buffer term (list (eq (current-local-map) romacs-term-mode-map) (key-binding [?a])))
          (romacs-term--sequence-end)))"), "(t self-insert-command)", "ANOTHER_BUFFER_S_SEQUENCE_IS_NOT_THE_TERMINAL_S");
}

#[test]
fn a_window_scrolled_from_another_stops_following() {
    let (mut vm,state)=setup(); open(&mut vm);
    state.borrow_mut().show("one\ntwo\n$ ", 4); vm.poll_terminal_output().unwrap();
    vm.eval_source("(setq term-window (selected-window) term (current-buffer))
      (setq file-window (let* ((w (selected-window)) (h (window-pixel-height w))) (set-window-new-pixel w (- h 300)) (split-window-internal w 300 nil 0.5)))
      (set-window-buffer file-window (get-buffer-create \"file\")) (select-window file-window) (set-buffer \"file\")
      (define-key global-map [24 ?s] (lambda () (interactive) (set-window-start term-window 1)))").unwrap();
    type_keys(&mut vm, &state, keys(&[CommandEvent::Character(24), ch('s')]), 1);
    state.borrow_mut().show("one\ntwo\n$ ls\nthree\n$ ", 4); vm.poll_terminal_output().unwrap();
    vm.frame_snapshot(1000,700).unwrap();
    assert_eq!(printed(&mut vm, "(list (window-start term-window) (window-point term-window))"), "(1 11)", "A_SCROLLED_WINDOW_KEEPS_ITS_PLACE");
    // Back to it, typing snaps back.
    vm.eval_source("(select-window term-window) (set-buffer term)").unwrap();
    type_keys(&mut vm, &state, keys(&[ch('y')]), 1);
    assert_eq!(printed(&mut vm, "(list (window-start term-window) (point))"), "(5 22)");
}

#[test]
fn plain_passthrough_keys_skip_the_command_loop_when_the_keymaps_agree() {
    let (mut vm,state)=setup(); open(&mut vm);
    let fast = |vm: &mut Vm, key: CommandEvent| vm.terminal_passthrough_key(&key).unwrap();
    for key in [ch('a'), ch('λ'), CommandEvent::Character(1), CommandEvent::Character(META | 'f' as i64), named("up"), named("return"), named("escape")] {
        assert!(fast(&mut vm, key.clone()), "{key:?} IS_PLAIN_PASSTHROUGH");
    }
    assert_eq!(sent(&state), vec![b"a".to_vec(), "λ".as_bytes().to_vec(), vec![1], b"\x1bf".to_vec(), b"\x1b[A".to_vec(), b"\r".to_vec(), b"\x1b".to_vec()]);
    // Exceptions, the mode map's own keys and anything a user binds go through the loop.
    for key in [CommandEvent::Character(3), CommandEvent::Character(25), CommandEvent::Character(24), CommandEvent::Character(META | 'x' as i64)] {
        assert!(!fast(&mut vm, key.clone()), "{key:?} IS_NOT_PASSTHROUGH");
    }
    vm.eval_source("(define-key romacs-term-mode-map [2] 'ignore)").unwrap();
    assert!(!fast(&mut vm, CommandEvent::Character(2)), "A_USER_BINDING_WINS");
    vm.eval_source("(define-key romacs-term-mode-map [remap romacs-term-send-key] 'ignore)").unwrap();
    assert!(!fast(&mut vm, ch('a')), "A_REMAPPED_SEND_GOES_THROUGH_THE_LOOP");
    vm.eval_source("(define-key romacs-term-mode-map [remap romacs-term-send-key] nil)").unwrap();
    assert!(fast(&mut vm, ch('a')), "AND_BACK_ONCE_REMOVED");
    vm.eval_source("(setq competing-mode t competing-map (make-sparse-keymap)) (define-key competing-map [?z] 'ignore)
      (setq minor-mode-map-alist (list (cons 'competing-mode competing-map)))").unwrap();
    assert!(!fast(&mut vm, ch('z')) && fast(&mut vm, ch('y')), "A_MINOR_MODE_BINDING_GOES_THROUGH_THE_LOOP");
    for (setup, undo) in [("(setq defining-kbd-macro t)", "(setq defining-kbd-macro nil)"),
                          ("(setq overriding-terminal-local-map (make-sparse-keymap))", "(setq overriding-terminal-local-map nil)"),
                          ("(make-local-variable 'post-command-hook) (setq post-command-hook (cons 'ignore post-command-hook))", "(kill-local-variable 'post-command-hook)"),
                          ("(make-local-variable 'pre-command-hook) (setq pre-command-hook '(ignore t))", "(kill-local-variable 'pre-command-hook)"),
                          ("(setq input-method-function 'ignore)", "(setq input-method-function 'list)"),
                          ("(romacs--term-follow romacs-term-session nil)", "(romacs--term-follow romacs-term-session t)"),
                          ("(romacs-gui-confirm 'quit)", "(romacs-gui-answer-no)"),
                          ("(let ((inhibit-read-only t)) (put-text-property 1 3 'keymap (make-sparse-keymap)))", "(let ((inhibit-read-only t)) (remove-text-properties 1 3 '(keymap nil)))")] {
        vm.eval_source(setup).unwrap();
        assert!(!fast(&mut vm, ch('a')), "{setup} SENDS_THROUGH_THE_LOOP");
        vm.eval_source(undo).unwrap();
        assert!(fast(&mut vm, ch('a')), "{undo} RESTORES_THE_FAST_PATH");
    }
    // A translation the reader would make, a default binding, another
    // global map that remaps the command: the loop decides.
    for (setup, undo) in [("(define-key key-translation-map [t] [?b])", "(define-key key-translation-map [t] nil)"),
                          ("(define-key key-translation-map [?a] [?b])", "(define-key key-translation-map [?a] nil)"),
                          ("(narrow-to-region 1 2)", "(widen)"),
                          ("(define-key input-decode-map [?a] [?b])", "(define-key input-decode-map [?a] nil)"),
                          ("(define-key romacs-term-mode-map [t] 'ignore)", "(define-key romacs-term-mode-map [t] nil)"),
                          ("(setq saved-global (current-global-map) other-global (make-sparse-keymap)) (set-keymap-parent other-global saved-global)
                            (define-key other-global [remap romacs-term-send-key] 'ignore) (use-global-map other-global)", "(use-global-map saved-global)")] {
        assert!(fast(&mut vm, ch('a')), "{setup}: WARM");
        vm.eval_source(setup).unwrap();
        assert!(!fast(&mut vm, ch('a')), "{setup} SENDS_THROUGH_THE_LOOP");
        vm.eval_source(undo).unwrap();
        assert!(fast(&mut vm, ch('a')), "{undo} RESTORES_THE_FAST_PATH");
    }
    // A keymap on the character at point, even one an insertion there
    // would not inherit.
    { let mut st = state.borrow_mut(); st.text = "$ ab".into(); st.cursor = 2; st.revision += 1; st.pending = true; }
    vm.poll_terminal_output().unwrap();
    vm.eval_source("(let ((inhibit-read-only t)) (put-text-property 3 4 'keymap (make-sparse-keymap)))").unwrap();
    assert_eq!(printed(&mut vm, "(list (point) (get-pos-property (point) 'keymap) (keymapp (get-char-property (point) 'keymap)))"), "(3 nil t)");
    assert!(!fast(&mut vm, ch('a')), "A_KEYMAP_ON_THE_CHARACTER_AT_POINT_SENDS_THROUGH_THE_LOOP");
    vm.eval_source("(let ((inhibit-read-only t)) (remove-text-properties 3 4 '(keymap nil)))").unwrap();
    assert!(fast(&mut vm, ch('a')));
    // Global command hooks, as every real init has, keep it.
    vm.eval_source("(set-default 'pre-command-hook '(ignore)) (set-default 'post-command-hook (cons 'ignore (default-value 'post-command-hook)))").unwrap();
    assert!(fast(&mut vm, ch('a')), "GLOBAL_COMMAND_HOOKS_ARE_SKIPPED");
    state.borrow_mut().alternate = true; state.borrow_mut().show("vim", 0); vm.poll_terminal_output().unwrap();
    assert!(fast(&mut vm, CommandEvent::Character(25)) && !fast(&mut vm, CommandEvent::Character(3)) && !fast(&mut vm, CommandEvent::Character(24)),
            "THE_ALTERNATE_SCREEN_S_MAP_DECIDES");
}

#[test]
fn terminal_c_g_cancels_prefix_and_does_not_send_interrupt() {
    let (mut vm,state)=setup(); open(&mut vm); let mut commands=command::Commands::default();
    commands.dispatch(&mut vm,CommandEvent::Character(3)).unwrap();
    let quit=commands.dispatch(&mut vm,CommandEvent::Character(7)).unwrap().unwrap();
    assert_eq!(quit.signal.unwrap().condition,"quit","C_G_IS_EDITOR_QUIT_EVEN_DURING_PREFIX");
    assert!(!commands.in_prefix()); assert!(sent(&state).is_empty());
    assert_eq!(printed(&mut vm,"(buffer-string)"),"\"$ \"");
}

#[test]
fn a_confirmation_in_the_terminal_takes_its_answer_keys() {
    let (mut vm,state)=setup(); open(&mut vm);
    vm.eval_source("(romacs-gui-confirm 'quit)").unwrap();
    type_keys(&mut vm, &state, keys(&[ch('n')]), 1);
    assert_eq!(printed(&mut vm, "(list romacs-gui-pending (eq (current-local-map) romacs-term-mode-map))"), "(nil t)", "N_ANSWERS_THE_CONFIRMATION");
    assert!(sent(&state).is_empty(), "AN_ANSWER_IS_NOT_SENT");
    type_keys(&mut vm, &state, keys(&[ch('n')]), 1);
    assert_eq!(sent(&state), vec![b"n".to_vec()], "AFTER_THE_ANSWER_KEYS_REACH_THE_PROGRAM_AGAIN");
}

#[test]
fn terminal_close_protects_running_sessions_and_confirmed_kill_closes() {
    let (mut vm,_state)=setup(); open(&mut vm);
    vm.eval_source("(romacs-gui-quit)").unwrap();
    assert_eq!(printed(&mut vm,"(list romacs-gui-quit-requested (car romacs-gui-pending))"),"(nil quit)","RUNNING_TERMINAL_REQUIRES_CLOSE_CONSENT");
    vm.eval_source("(romacs-gui-answer-no)").unwrap();
    assert_eq!(printed(&mut vm,"(romacs--term-running-p romacs-term-session)"),"t");
    vm.eval_source("(romacs-gui-kill-buffer)").unwrap();
    assert_eq!(printed(&mut vm,"(car romacs-gui-pending)"),"kill");
    vm.eval_source("(romacs-gui-answer-yes)").unwrap();
    assert!(!vm.has_terminals(),"CONFIRMED_KILL_RETIRES_SESSION");
}

#[test]
fn an_away_window_copies_searches_and_shows_the_region() {
    let (mut vm,state)=setup(); open(&mut vm);
    assert_eq!(printed(&mut vm,"(require 'romacs-term)"),"romacs-term","BUNDLED_TERMINAL_IS_THE_LOADED_AUTHORITY");
    vm.eval_source("(romacs--term-follow romacs-term-session nil) (goto-char 1) (set-mark 1) (goto-char 3) (copy-region-as-kill (region-beginning) (region-end))").unwrap();
    assert_eq!(printed(&mut vm,"(list (car kill-ring) (buffer-string) (point) buffer-read-only (buffer-modified-p))"),"(\"$ \" \"$ \" 3 t nil)","COPY_NEVER_EDITS_TERMINAL");
    vm.eval_source("(goto-char 1) (search-forward \"$\")").unwrap();
    assert_eq!(printed(&mut vm,"(point)"),"2","SEARCH_MOVES_ONLY_EDITOR_POINT");
    assert!(sent(&state).is_empty(),"COPY_AND_SEARCH_SEND_NO_CHILD_INPUT");
    vm.eval_source("(set-mark 3) (goto-char 1)").unwrap();
    let frame = vm.frame_snapshot(1000,700).unwrap();
    let terminal = frame.windows.iter().find(|window| window.snapshot.text.utf8 == "$ ").unwrap();
    let face = terminal.snapshot.text.face_runs.iter().find(|run| run.bytes.contains(&0)).unwrap().face;
    assert_eq!(terminal.snapshot.faces[face.0 as usize].foreground,[200,30,20],"REGION_PRESERVES_TERMINAL_ANSI_FOREGROUND");
    assert_eq!(terminal.snapshot.faces[face.0 as usize].background,[62,68,81],"SHARED_REGION_OVERRIDES_TERMINAL_BACKGROUND");
}

#[test]
fn terminal_base_colours_follow_the_ansi_color_faces() {
    use romacs_vm::TerminalColor;
    let foreground = |vm: &mut Vm| {
        let frame = vm.frame_snapshot(1000,700).unwrap();
        let terminal = frame.windows.iter().find(|window| window.snapshot.text.utf8 == "$ ").unwrap();
        let face = terminal.snapshot.text.face_runs.iter().find(|run| run.bytes.contains(&0)).unwrap().face;
        terminal.snapshot.faces[face.0 as usize].foreground
    };
    FOREGROUND.set(TerminalColor::Ansi(1));
    let (mut vm,_)=setup(); open(&mut vm);
    assert_eq!(printed(&mut vm,"(internal-get-lisp-face-attribute 'ansi-color-red :foreground nil)"),"\"#ff5f59\"");
    assert_eq!(foreground(&mut vm),[0xff,0x5f,0x59],"BASE_COLOUR_IS_THE_FACE_S");
    vm.eval_source("(internal-set-lisp-face-attribute 'ansi-color-red :foreground \"#604020\" nil)").unwrap();
    assert_eq!(foreground(&mut vm),[0x60,0x40,0x20],"A_FACE_CHANGE_RECOLOURS_THE_TERMINAL");
}

#[test]
fn terminal_commands_declare_their_mode_and_its_hints_show_real_keys() {
    let (mut vm,_)=setup(); open(&mut vm);
    assert_eq!(printed(&mut vm,"(mapcar #'command-modes '(romacs-term-interrupt romacs-term-send-key romacs-term-send-next-key romacs-term-yank romacs-term))"),
               "((romacs-term-mode) (romacs-term-mode) (romacs-term-mode) (romacs-term-mode) nil)","ENTRY_POINT_STAYS_GLOBAL");
    assert_eq!(printed(&mut vm,"(equal (substring-no-properties (romacs-term--hint)) \"C-c C-c interrupt  C-q quote  C-c C-j free\")"),"t");
    assert_eq!(printed(&mut vm,"(substring-no-properties (romacs-term--hint 'free))"),"\"C-c C-j input\"","FREE_MODE_NAMES_ITS_WAY_BACK");
    assert_eq!(printed(&mut vm,"(let ((text (romacs-term--hint))) (list (get-text-property 0 'face text) (get-text-property 8 'face text)))"),
               "(help-key-binding romacs-term-dim)","KEYS_IN_THEIR_FACE_OVER_THE_DIM_TEXT");
    assert_eq!(printed(&mut vm,"(let ((first (romacs-term--hint))) (eq first (romacs-term--hint)))"),"t","NO_LOOKUP_PER_REDISPLAY");
    vm.eval_source("(define-key romacs-term-mode-map [3 3] nil) (define-key romacs-term-mode-map [3 11] nil)
                    (define-key romacs-term-mode-map [3 105] 'romacs-term-interrupt)").unwrap();
    assert_eq!(printed(&mut vm,"(equal (substring-no-properties (romacs-term--hint)) \"C-c i interrupt  C-q quote  C-c C-j free\")"),"t","A_REBINDING_SHOWS");
    assert_eq!(printed(&mut vm,"(equal (substring-no-properties (romacs-term--away-keys)) \"type or C-c C-j to return to input\")"),"t");
    assert_eq!(printed(&mut vm,"(get-text-property 8 'face (romacs-term--away-keys))"),"help-key-binding");
}

/// Each pane's header (VM2-PANE-HEADER) describes its own buffer: a
/// terminal's shows its name and state in its own pane only, and output
/// arriving there leaves the other pane's header as it was.
#[test]
fn a_terminal_shows_in_its_own_pane_s_header() {
    std::thread::Builder::new().stack_size(64 << 20).spawn(terminal_header_is_its_pane_s).unwrap().join().unwrap();
}
/// The `--loadup' GUI session, its chrome and pane headers, with the fake terminal.
fn terminal_header_is_its_pane_s() {
    let state=Rc::new(RefCell::new(State { created:0, text:"$ ".into(), cursor:2, screen:0, revision:1, alternate:false, screen_gen:0, mouse_mode:0, bracketed:false, pending:false, exited:false, child:false, title:None, bell:0, clipboard:None, sent:vec![], sent_by_session:vec![] }));
    let mut vm=Vm::new();
    vm.set_frame_geometry(1000,700,20,10).unwrap();
    vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
    vm.set_terminal_host(Some(Box::new(Host(state.clone())))).unwrap();
    home::private_home(&mut vm, "terminal-mode");
    startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
    open(&mut vm);
    // Every header's text, the frame wide enough that nothing is dropped to fit.
    let headers = |vm: &mut Vm| -> Vec<String> {
        vm.frame_snapshot(3000, 700).unwrap().pane_headers.expect("pane headers").headers.into_iter().map(|h| h.text.utf8).collect()
    };
    let one = |texts: Vec<String>, needle: &str| texts.into_iter().find(|t| t.contains(needle)).unwrap_or_else(|| panic!("no header shows {needle}"));
    assert_eq!(printed(&mut vm, "(local-variable-p 'mode-line-format)"), "nil", "TERMINAL_USES_NATIVE_ROMACS_MODE_LINE");
    // The mode's name and its process state, each its own piece.
    let terminal = |text: &str| text.contains(" Term ") && text.contains(":input");
    let term = one(headers(&mut vm), "*romacs-term*");
    assert!(terminal(&term), "THE_TERMINAL_S_HEADER: {term:?}");
    vm.eval_source("(setq term-window (selected-window)) (select-window (split-window-right)) (switch-to-buffer (get-buffer-create \"notes\"))").unwrap();
    let texts = headers(&mut vm);
    assert_eq!(texts.len(), 2, "{texts:?}");
    let notes = one(texts.clone(), "notes");
    for text in ["*romacs-term*", ":input", " Term "] {
        assert!(!notes.contains(text), "THE_TERMINAL_STAYS_OUT_OF_ANOTHER_PANE_S_HEADER: {notes:?}");
    }
    assert!(terminal(&one(texts, "*romacs-term*")), "AN_UNSELECTED_TERMINAL_KEEPS_ITS_HEADER");
    // Output in the unselected terminal leaves the other header as it was.
    state.borrow_mut().show("$ ls\nfile\n$ ", 0);
    vm.poll_terminal_output().unwrap();
    assert_eq!(printed(&mut vm, "(with-current-buffer \"*romacs-term*\" (equal (buffer-string) \"$ ls\nfile\n$ \"))"), "t", "THE_OUTPUT_ARRIVED");
    assert_eq!(one(headers(&mut vm), "notes"), notes, "OUTPUT_ELSEWHERE_DOES_NOT_REACH_ANOTHER_HEADER");
    vm.eval_source("(select-window term-window)").unwrap();
    let selected = one(headers(&mut vm), "*romacs-term*");
    assert!(terminal(&selected) && !selected.contains("notes"), "SELECTED_AGAIN: {selected:?}");
}

#[test]
fn screen_generation_guards_prompted_input_and_mouse_routes_follow_negotiated_mode() {
    let (mut vm, state) = setup();
    open(&mut vm);
    // B3: a screen generation change during a prompt refuses delivery.
    vm.eval_source("(setq saved-origin (romacs-term--input-origin))").unwrap();
    {
        let mut s = state.borrow_mut();
        s.screen_gen = 2;
        s.show("$ ", 0);
    }
    vm.poll_terminal_output().unwrap();
    assert_eq!(
        printed(&mut vm, "(condition-case err (progn (romacs-term--snap saved-origin) 'ok) (user-error (car (cdr err))))"),
        "\"The terminal view changed while reading input\"",
        "PROMPT_ORIGIN_REJECTS_CHANGED_SCREEN_GENERATION"
    );
    // B8: SGR bit alone never activates mouse routing; tracking bits do, and pixel coordinates convert identically.
    assert_eq!(printed(&mut vm, "(romacs-term--route)"), "passthrough");
    state.borrow_mut().mouse_mode = MOUSE_SGR;
    assert_eq!(printed(&mut vm, "(romacs-term--route)"), "passthrough", "SGR_ONLY_MUST_NOT_CONSUME_CLICKS");
    vm.eval_source("(romacs-term--sequence-start)").unwrap();
    assert_eq!(printed(&mut vm, "(key-binding [down-mouse-1])"), "nil", "SGR_ONLY_MUST_NOT_BIND_MOUSE_MAP");
    vm.eval_source("(romacs-term--sequence-end)").unwrap();

    state.borrow_mut().mouse_mode = MOUSE_REPORT_CLICK | MOUSE_SGR;
    assert_eq!(printed(&mut vm, "(romacs-term--route)"), "passthrough-mouse");
    vm.eval_source("(romacs-term--sequence-start)").unwrap();
    assert_eq!(printed(&mut vm, "(list (key-binding [down-mouse-1]) (key-binding [mouse-1]))"),
        "(romacs-term-mouse-down romacs-term-mouse-up)");
    // Frame geometry is 10px wide x 20px tall cells: pixel (45, 42) -> 0-based (4, 2) -> 1-based (5, 3).
    vm.eval_source("(funcall (key-binding [down-mouse-1]) (list 'down-mouse-1 (list (selected-window) 1 '(45 . 42))))").unwrap();
    vm.eval_source("(funcall (key-binding [mouse-1]) (list 'mouse-1 (list (selected-window) 1 '(45 . 42))))").unwrap();
    vm.eval_source("(romacs-term--sequence-end)").unwrap();
    assert_eq!(sent(&state), vec![b"\x1b[<0;5;3M".to_vec(), b"\x1b[<0;5;3m".to_vec()]);
    state.borrow_mut().mouse_mode = MOUSE_REPORT_CLICK;
    vm.eval_source("(romacs-term-mouse-down (list 'down-mouse-1 (list (selected-window) 1 '(45 . 42))))").unwrap();
    assert_eq!(sent(&state), vec![vec![0x1b, b'[', b'M', 32, 37, 35]]);
    // Clear recorded press before testing cross-pane drag.
    vm.eval_source("(romacs-term-mouse-up (list 'mouse-1 (list (selected-window) 1 '(45 . 42))))").unwrap();
    sent(&state);
    state.borrow_mut().sent_by_session.clear();
    // Cross-pane drag: press in terminal A (session 1), release in terminal B (session 2).
    // Release must go to terminal A, never terminal B.
    state.borrow_mut().mouse_mode = MOUSE_REPORT_CLICK | MOUSE_SGR;
    vm.eval_source(r#"
        (setq win-a (selected-window))
        (set-window-new-pixel win-a (- (window-pixel-height win-a) 300))
        (setq win-b (split-window-internal win-a 300 nil 0.5))
        (select-window win-b)
        (romacs-term "/bin/sh" 2)
        (select-window win-a)
    "#).unwrap();
    state.borrow_mut().show("$ ", 0);
    vm.poll_terminal_output().unwrap();
    vm.eval_source("(romacs-term-mouse-down (list 'down-mouse-1 (list win-a 1 '(45 . 42))))").unwrap();
    vm.eval_source("(romacs-term-mouse-up (list 'drag-mouse-1 (list win-a 1 '(45 . 42)) (list win-b 1 '(15 . 22))))").unwrap();
    assert_eq!(
        std::mem::take(&mut state.borrow_mut().sent_by_session),
        vec![(1, b"\x1b[<0;5;3M".to_vec()), (1, b"\x1b[<0;5;3m".to_vec())],
        "CROSS_PANE_DRAG_RELEASE_MUST_GO_TO_PRESS_SESSION_NOT_RELEASE_PANE"
    );
    // Screen generation change between press and release drops the stale release.
    vm.eval_source("(romacs-term-mouse-down (list 'down-mouse-1 (list win-a 1 '(45 . 42))))").unwrap();
    {
        let mut s = state.borrow_mut();
        s.screen_gen = 5;
        s.show("$ ", 0);
    }
    vm.poll_terminal_output().unwrap();
    vm.eval_source("(romacs-term-mouse-up (list 'mouse-1 (list win-a 1 '(45 . 42))))").unwrap();
    assert_eq!(
        std::mem::take(&mut state.borrow_mut().sent_by_session),
        vec![(1, b"\x1b[<0;5;3M".to_vec())],
        "SCREEN_GEN_CHANGE_MUST_DROP_STALE_MOUSE_RELEASE"
    );
    // Orphan release with no recorded press sends nothing.
    vm.eval_source("(romacs-term-mouse-up (list 'drag-mouse-1 (list win-a 1 '(45 . 42)) (list win-b 1 '(15 . 22))))").unwrap();
    assert!(state.borrow().sent_by_session.is_empty(), "ORPHAN_RELEASE_MUST_NOT_SEND");
}

#[test]
fn metadata_event_callback_errors_do_not_drop_other_effects() {
    let (mut vm, state) = setup();
    open(&mut vm);
    vm.eval_source("(setq bell-seen nil romacs-term-title-functions (list (lambda (_t) (error \"boom\"))) romacs-term-bell-function (lambda () (setq bell-seen t)))").unwrap();
    {
        let mut s = state.borrow_mut();
        s.title = Some("broken".into());
        s.bell = 1;
        s.clipboard = Some("copied".into());
        s.show("$ ", 0);
    }
    vm.poll_terminal_output().unwrap();
    vm.eval_source("(romacs-term--on-events)").unwrap();
    assert_eq!(printed(&mut vm, "(list romacs-term-title bell-seen (current-kill 0 t))"), "(\"broken\" t \"copied\")");
}

#[test]
fn the_session_loads_the_shell_integration_layer() {
    let (mut vm, _state) = setup();
    open(&mut vm);
    assert_eq!(
        printed(&mut vm, "(list (featurep 'romacs-term-events) romacs-term--mode-line-cue-function (lookup-key romacs-term-mode-map [3 16]) (lookup-key romacs-term-mode-map [3 15]))"),
        "(t romacs-term--status-cue romacs-term-previous-prompt romacs-term-copy-last-output)"
    );
}
