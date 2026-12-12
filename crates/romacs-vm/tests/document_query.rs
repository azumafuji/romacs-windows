//! `romacs-document-query` off the VM's thread (`document_host.rs`): a
//! turn asking parks until a document worker answers, other turns running
//! meanwhile; a quit gives the question up, the engine's error signals
//! `document-error`, and outside a turn the same wait is made in place.
//! The engine is a gated stand-in, the process's one document host.
use romacs_core::{Step, TurnId, Wait, Woke};
use romacs_display_protocol::document::{DocumentAnswer, DocumentQuery};
use romacs_vm::{DocumentHost, DocumentHostError, Vm};
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Questions on `gate:NAME` wait until NAME is released or the question
/// is given up; `fail` fails; any other answers at once.
#[derive(Default)]
struct Gated {
    state: Mutex<Seen>,
    changed: Condvar,
}

#[derive(Default)]
struct Seen {
    released: BTreeSet<String>,
    started: BTreeSet<String>,
    cancelled: BTreeSet<String>,
}

impl DocumentHost for Gated {
    fn query(&self, path: &str, _: Option<&str>, _: DocumentQuery, cancelled: &dyn Fn() -> bool) -> Result<DocumentAnswer, DocumentHostError> {
        if path == "fail" { return Err(DocumentHostError::Failed("Broken document".into())); }
        if let Some(name) = path.strip_prefix("gate:") {
            let mut seen = self.state.lock().unwrap();
            seen.started.insert(name.to_owned());
            self.changed.notify_all();
            while !seen.released.contains(name) {
                if cancelled() {
                    seen.cancelled.insert(name.to_owned());
                    self.changed.notify_all();
                    return Err(DocumentHostError::Cancelled);
                }
                seen = self.changed.wait_timeout(seen, Duration::from_millis(2)).unwrap().0;
            }
        }
        Ok(DocumentAnswer::Info { pages: 7, title: Some(path.to_owned()) })
    }
}

fn host() -> &'static Gated {
    static HOST: std::sync::OnceLock<&'static Gated> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let gated: &'static Gated = Box::leak(Box::default());
        romacs_vm::set_document_host(Box::new(Shared(gated)));
        gated
    })
}

struct Shared(&'static Gated);
impl DocumentHost for Shared {
    fn query(&self, path: &str, password: Option<&str>, query: DocumentQuery, cancelled: &dyn Fn() -> bool) -> Result<DocumentAnswer, DocumentHostError> {
        self.0.query(path, password, query, cancelled)
    }
}

impl Gated {
    fn release(&self, name: &str) {
        self.state.lock().unwrap().released.insert(name.to_owned());
        self.changed.notify_all();
    }

    fn until(&self, what: &str, f: impl Fn(&Seen) -> bool) {
        let seen = self.state.lock().unwrap();
        let (_seen, waited) = self.changed.wait_timeout_while(seen, Duration::from_secs(10), |s| !f(s)).unwrap();
        assert!(!waited.timed_out(), "the engine never saw {what}");
    }
}

/// The tests share the process's table of questions: one at a time.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn vm() -> Vm {
    host();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.share_quit_signal(Arc::new(romacs_vm::QuitSignal::new()));
    vm.enter_busy();
    text(&mut vm, "(put 'document-error 'error-conditions '(document-error error))");
    vm
}

fn text(vm: &mut Vm, form: &str) -> String {
    vm.eval_source(form).and_then(romacs_vm::Local::display).unwrap()
}

/// The host's side of a parked turn's wait: its descriptor polled, with
/// no deadline of its own.
fn host_wait(step: &Step) -> Woke {
    let Step::Waiting(Wait::Poll { fds, deadline: None }) = step else { panic!("a turn waits on a descriptor: {step:?}") };
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let polled = romacs_vm::poll_now(fds).unwrap();
        if polled.iter().any(|&r| r != 0) || std::time::Instant::now() > end { return Woke::Polled(polled); }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_turn_asking_parks_and_other_turns_run_meanwhile() {
    let _serial = serial();
    let mut vm = vm();
    let asking = TurnId(1);
    let step = vm.run_turn(asking, r#"(setq t-a (romacs-document-query "gate:resp" nil '(info)))"#).unwrap();
    assert!(matches!(step, Step::Waiting(Wait::Poll { .. })), "the question parked its turn: {step:?}");
    host().until("the question", |s| s.started.contains("resp"));
    // The engine is still busy with it: another turn edits another buffer.
    let other = vm.run_turn(TurnId(2), r#"(with-current-buffer (get-buffer-create "other") (insert "typed"))"#).unwrap();
    assert_eq!(other, Step::Done, "an unrelated turn ran to its end");
    assert_eq!(text(&mut vm, r#"(with-current-buffer "other" (buffer-string))"#), "\"typed\"");
    assert_eq!(text(&mut vm, "(boundp 't-a)"), "nil");
    host().release("resp");
    let mut step = step;
    while step != Step::Done {
        text(&mut vm, "(garbage-collect)");
        step = vm.resume_turn(asking, host_wait(&step)).unwrap();
    }
    assert_eq!(text(&mut vm, "t-a"), "(:pages 7 :title \"gate:resp\")");
}

#[test]
fn a_quit_at_the_wait_gives_the_question_up() {
    let _serial = serial();
    let mut vm = vm();
    let id = TurnId(3);
    let step = vm.run_turn(id, r#"(setq t-q (condition-case nil (romacs-document-query "gate:quit" nil '(outline)) (quit 'quit)))"#).unwrap();
    assert!(matches!(step, Step::Waiting(_)), "{step:?}");
    host().until("the question", |s| s.started.contains("quit"));
    assert_eq!(vm.resume_turn(id, Woke::Quit).unwrap(), Step::Done);
    assert_eq!(text(&mut vm, "(list t-q quit-flag)"), "(quit nil)");
    host().until("the question given up", |s| s.cancelled.contains("quit"));
}

/// A turn the host never resumes goes with its VM: the question is given
/// up, not left running or kept.
#[test]
fn a_vm_dropped_with_a_turn_parked_gives_its_question_up() {
    let _serial = serial();
    let mut vm = vm();
    let step = vm.run_turn(TurnId(5), r#"(romacs-document-query "gate:dropped" nil '(labels))"#).unwrap();
    assert!(matches!(step, Step::Waiting(_)), "{step:?}");
    host().until("the question", |s| s.started.contains("dropped"));
    drop(vm);
    host().until("the question given up", |s| s.cancelled.contains("dropped"));
}

#[test]
fn the_engine_s_failure_signals_document_error() {
    let _serial = serial();
    let mut vm = vm();
    let id = TurnId(4);
    let mut step = vm.run_turn(id, r#"(setq t-e (condition-case err (romacs-document-query "fail" nil '(info)) (document-error (list 'caught (car (cdr err))))))"#).unwrap();
    while step != Step::Done { step = vm.resume_turn(id, host_wait(&step)).unwrap(); }
    assert_eq!(text(&mut vm, "t-e"), "(caught \"Broken document\")");
}

#[test]
fn outside_a_turn_the_wait_is_made_in_place() {
    let _serial = serial();
    let mut vm = vm();
    assert_eq!(text(&mut vm, r#"(romacs-document-query "plain" nil '(info))"#), "(:pages 7 :title \"plain\")");
    let refused = vm.eval_source(r#"(condition-case err (romacs-document-query "plain" nil '(bogus)) (error 'refused))"#)
        .and_then(romacs_vm::Local::display).unwrap();
    assert_eq!(refused, "refused", "a malformed query is refused before any question");
}
