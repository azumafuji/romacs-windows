//! Message toasts (lisp/ui/romacs-layer.el) across commands on the real
//! --loadup chain with a window system, keys read by the Lisp command loop
//! as the GUI reads them (`Presentation::host_command`): a command that
//! leaves the shown message again (eldoc's pre-command refresh) keeps its
//! toast, neither hidden nor rebuilt, and up longer; other faces or text
//! replace it; no message, C-g and a minibuffer hide it; the same text of
//! another kind is another toast; a claimed message hides its toast.
use romacs_vm_gui::{echo, fonts, measure, presentation, startup};
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
#[path = "support/home.rs"]
mod home;

const LINE: u32 = 20;
const META: i64 = 1 << 27;

/// Keys a test queues as it goes.
struct Keys(Rc<RefCell<VecDeque<i64>>>);
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.borrow_mut().pop_front().map(|code| HostEvent::Key(CommandEvent::Character(code)))
            .ok_or_else(|| "echo toasts key script exhausted".into())
    }
}

fn printed(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).and_then(romacs_vm::Local::display).unwrap_or_else(|e| format!("VM-ERROR {e}"))
}

type Engine = Rc<RefCell<romacs_layout::LayoutEngine>>;

struct Session {
    vm: Vm,
    engine: Engine,
    keys: Rc<RefCell<VecDeque<i64>>>,
    presentation: presentation::Presentation,
}

impl Session {
    /// Lay the frame out as the GUI does, so toasts are placed.
    fn paint(&mut self) {
        let snapshot = self.vm.frame_snapshot(1280, 800).unwrap();
        let (_, ends) = self.engine.borrow_mut().layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, None).unwrap();
        self.vm.display_apply_layout(&ends).unwrap();
    }

    /// The frame laid out and accepted, as the GUI publishes it: the frame
    /// on screen and what it stood for (`Vm::display_acceptance`).
    fn publish(&mut self) -> (romacs_layout_input::FrameSnapshot, romacs_vm::DisplayAcceptance) {
        self.paint();
        let shown = self.vm.frame_snapshot(1280, 800).unwrap();
        let accepted = self.vm.display_acceptance().unwrap();
        (shown, accepted)
    }

    /// One command, its keys CODES, with RESENT the message the buffer's
    /// pre-command refresh sends again (nil: none); then what shows.
    fn command(&mut self, codes: &[i64], resent: &str) -> String {
        printed(&mut self.vm, &format!("(setq toast-resent {resent} toast-calls nil)"));
        self.keys.borrow_mut().extend(codes);
        self.paint();
        self.presentation.host_command(&mut self.vm, Some(&CommandEvent::Character(codes[0]))).unwrap();
        self.paint();
        printed(&mut self.vm, STATE)
    }
}

/// The toasts' texts and the first's face, whether the newest shows, the
/// layer calls the command made (`stack` a placement, `hide` a layer
/// hidden), and the echo area's message.
const STATE: &str = "(let* ((toast (car romacs-layer--toasts)) (buffer (car toast)))
  (list (mapcar (lambda (toast) (substring-no-properties (nth 3 toast))) romacs-layer--toasts)
        (and toast (get-text-property 0 'face (nth 3 toast)))
        (and buffer (frame-visible-p (romacs-layer--frame-of buffer)) t)
        (reverse toast-calls)
        (and (current-message) (substring-no-properties (current-message)))))";

/// The newest toast's buffer's modification tick: its text rewritten.
const TICK: &str = "(buffer-modified-tick (car (car romacs-layer--toasts)))";

fn session() -> Session {
    let mut vm = Vm::new();
    vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
    vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
    home::private_home(&mut vm, "echo-toasts");
    startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
    let engine: Engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
    vm.set_layout_host(Some(Box::new(measure::Host { engine: engine.clone() })));
    vm.set_echo_area_host(true);
    let keys = Rc::new(RefCell::new(VecDeque::new()));
    vm.set_host_input(Some(Box::new(Keys(keys.clone()))));
    vm.eval_source("(progn (switch-to-buffer (get-buffer-create \"toasts\"))
        (defvar toast-resent nil) (defvar toast-calls nil) (defvar toast-minibuffer nil)
        (add-hook 'pre-command-hook
                  (lambda () (when toast-resent (let ((message-log-max nil)) (message \"%s\" (format \"%s\" toast-resent))))))
        (advice-add 'romacs-layer--toast-stack :before (lambda (&rest _) (push 'stack toast-calls)))
        (advice-add 'romacs-layer-hide :before (lambda (&rest _) (push 'hide toast-calls)))
        (add-hook 'minibuffer-setup-hook (lambda () (push (length romacs-layer--toasts) toast-minibuffer)) 90))").unwrap();
    Session { vm, engine, keys, presentation: presentation::Presentation::default() }
}

/// The newest toast's timer, as seconds.
const DUE: &str = "(float-time (timer--time (nth 2 (car romacs-layer--toasts))))";

#[test]
fn a_message_a_command_leaves_again_keeps_its_toast() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let mut s = session();
        let mut report = vec![printed(&mut s.vm, "(list romacs-complete-mode romacs-layer-toast-max)")];
        let sig = "\"sig: (A B)\"";
        report.push(s.command(&[97], sig));
        let tick = printed(&mut s.vm, TICK);
        // Typing with the message shown: the same toast, untouched, up longer.
        for _ in 0..3 {
            let due = printed(&mut s.vm, DUE);
            let state = s.command(&[97], sig);
            assert_eq!(state, "((\"sig: (A B)\") nil t nil \"sig: (A B)\")", "THE_TOAST_STAYS_UNBUILT");
            assert_eq!(printed(&mut s.vm, TICK), tick, "ITS_TEXT_IS_NOT_REWRITTEN");
            assert_eq!(printed(&mut s.vm, &format!("(> {DUE} {due})")), "t", "ITS_TIMER_IS_RENEWED");
        }
        // Expired while the message stays current: the next key shows it again.
        printed(&mut s.vm, "(romacs-layer--toast-expire (car (car romacs-layer--toasts)))");
        report.push(s.command(&[97], sig));
        // Faces moved (eldoc's argument highlight): updated.
        report.push(s.command(&[97], "(propertize \"sig: (A B)\" 'face 'bold)"));
        report.push(s.command(&[97], "\"other\""));
        report.push(s.command(&[97], "nil"));
        // C-g: no toast, and "Quit" is none.
        s.command(&[97], sig);
        report.push(s.command(&[7], "nil"));
        // A minibuffer replaces the message: no toast while it reads.
        s.command(&[97], sig);
        printed(&mut s.vm, "(setq toast-minibuffer nil)");
        s.command(&[META | 'x' as i64, 7], sig);
        report.push(printed(&mut s.vm, "toast-minibuffer"));
        // More toasts at once: still only the command's message.
        printed(&mut s.vm, "(setq romacs-layer-toast-max 3)");
        s.command(&[97], "\"one\"");
        report.push(s.command(&[97], "\"two\""));
        // A toast shown directly: the next command without a message hides it.
        printed(&mut s.vm, "(romacs-layer-toast \"direct\")");
        report.push(s.command(&[97], "nil"));
        // The same text as an error is another toast, drawn as one.
        report.push(printed(&mut s.vm, "(progn (romacs-layer-toast \"X\") (romacs-layer-toast \"X\" 'error)
            (prog1 (list (length romacs-layer--toasts) (nth 5 (car romacs-layer--toasts))
                         (frame-parameter (romacs-layer--frame-of (caar romacs-layer--toasts)) 'romacs-layer-glow-face))
              (romacs-layer-toast-clear)))"));
        // A message another layer claims hides its toast of the same text.
        printed(&mut s.vm, "(setq romacs-layer-toast-max 1)");
        s.command(&[97], "\"42\"");
        printed(&mut s.vm, "(add-hook 'romacs-layer-echo-claim-functions (lambda (text) (equal text \"42\")))");
        report.push(s.command(&[97], "\"42\""));
        // The idle pass (`echo::sync_current_message'), as a timer sends the
        // message again (eldoc's idle refresh): the toast and the echo area
        // as they were, so the frame on screen stays current and no cycle
        // runs; once the toast expired, the message sent again brings it
        // back, and the frame is stale.
        s.command(&[97], sig);
        let resend = "(message \"%s\" (format \"%s\" \"sig: (A B)\"))";
        let echo_tick = "(buffer-modified-tick (window-buffer (minibuffer-window)))";
        let (shown, accepted) = s.publish();
        let (toast, echo) = (printed(&mut s.vm, TICK), printed(&mut s.vm, echo_tick));
        printed(&mut s.vm, resend);
        echo::sync_current_message(&mut s.vm).unwrap();
        report.push(format!("stale {} {} {}", s.vm.display_stale(&shown, &accepted).unwrap().is_stale(),
                            printed(&mut s.vm, TICK) == toast, printed(&mut s.vm, echo_tick) == echo));
        printed(&mut s.vm, "(romacs-layer--toast-expire (car (car romacs-layer--toasts)))");
        let (shown, accepted) = s.publish();
        printed(&mut s.vm, "(setq toast-calls nil)");
        printed(&mut s.vm, resend);
        echo::sync_current_message(&mut s.vm).unwrap();
        report.push(format!("stale {} {}", s.vm.display_stale(&shown, &accepted).unwrap().is_stale(), printed(&mut s.vm, STATE)));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        "(t 1)",
        "((\"sig: (A B)\") nil t (stack) \"sig: (A B)\")",
        "((\"sig: (A B)\") nil t (stack) \"sig: (A B)\")",
        "((\"sig: (A B)\") bold t (hide stack) \"sig: (A B)\")",
        "((\"other\") nil t (hide stack) \"other\")",
        "(nil nil nil (hide) nil)",
        "(nil nil nil (hide) \"Quit\")",
        "(0)",
        "((\"two\") nil t (hide stack) \"two\")",
        "(nil nil nil (hide hide) nil)",
        "(2 error romacs-layer-toast-error)",
        "(nil nil nil (hide stack) \"42\")",
        "stale false true true",
        "stale true ((\"sig: (A B)\") nil t (stack) \"sig: (A B)\")",
    ]);
}
