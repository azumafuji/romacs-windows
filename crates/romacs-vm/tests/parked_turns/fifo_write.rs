//! A visiting write of a large buffer into a FIFO whose reader is slow
//! parks its turn. An unrelated edit runs meanwhile, an edit of the text
//! being written queues for its claim, and only a completed write visits.
use super::{ClaimKey, Step, TurnId, Vm, Wait, Woke, bootstrap, own_test, quoted, text};
use std::fmt::Write as _;
use std::io::Read as _;
use std::os::fd::RawFd;
use std::os::unix::fs::OpenOptionsExt as _;
use std::time::{Duration, Instant};

const SAVE: TurnId = TurnId(1);
/// Far more than a pipe holds.
const SIZE: usize = 4 << 20;

/// End this test's own process, failed, should a step hang it.
fn rescue(after: Duration) -> std::sync::mpsc::Sender<()> {
    let (done, running) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if running.recv_timeout(after) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("the FIFO write hung past {after:?}");
            std::process::exit(2);
        }
    });
    done
}

/// The descriptors STEP parks on.
#[track_caller]
fn parked(vm: &mut Vm, step: &Step) -> Vec<(RawFd, i16)> {
    let Step::Waiting(Wait::Poll { fds, .. }) = step else {
        panic!("the write held the VM until it ended: {step:?}, {}", text(vm, "t-result"))
    };
    fds.clone()
}

/// A slow reader's one read: at most 64 KiB of what the FIFO holds.
fn read_some(reader: &mut std::fs::File) -> usize {
    match reader.read(&mut vec![0; 64 << 10]) {
        Ok(n) => n,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => 0,
        Err(e) => panic!("reading the FIFO: {e}"),
    }
}

/// The FIFO's remaining bytes, once its writer has closed it.
fn read_to_close(reader: &mut std::fs::File) -> usize {
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut chunk, mut total) = (vec![0; 64 << 10], 0);
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return total,
            Ok(n) => total += n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {
                assert!(Instant::now() < deadline, "the quit left the FIFO open");
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("reading the FIFO: {e}"),
        }
    }
}

/// Open the reader first so the writer can open without blocking.
fn open_fifo(fifo: &std::path::Path) -> std::fs::File {
    rustix::fs::mknodat(rustix::fs::CWD, fifo, rustix::fs::FileType::Fifo, rustix::fs::Mode::from_raw_mode(0o600), 0).unwrap();
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(fifo).unwrap()
}

fn peer_edits(vm: &mut Vm) -> ClaimKey {
    assert_eq!(vm.run_turn(TurnId(2), r#"(with-current-buffer "t-other" (insert "Y"))"#).unwrap(), Step::Done,
               "an unrelated edit runs while the write waits");
    let queued = vm.run_turn(TurnId(3), r#"(with-current-buffer "t-big" (goto-char (point-max)) (insert "X"))"#).unwrap();
    let Step::Waiting(Wait::Claim(key)) = queued else { panic!("an edit of the text being written waits: {queued:?}") };
    key
}

/// Its own process: no concurrent test forks a copy of the writer, which
/// would keep the FIFO open after the quit.
#[test]
fn a_write_to_a_slow_fifo_parks_beside_a_peer_and_quits_unsaved() {
    const TEST: &str = "a_write_to_a_slow_fifo_parks_beside_a_peer_and_quits_unsaved";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let mut reader = open_fifo(&fifo);
    let mut vm = bootstrap(true, true, 0);
    text(&mut vm, &format!(r#"(progn
      (setq create-lockfiles nil write-region-inhibit-fsync t)
      (defvar t-fifo {fifo:?})
      (defvar t-result 'unset)
      (with-current-buffer (get-buffer-create "t-big") (insert (make-string {SIZE} ?x)))
      (get-buffer-create "t-other"))"#));
    let _rescue = rescue(Duration::from_secs(30));
    let step = vm.run_turn(SAVE, r#"(setq t-result (condition-case err
        (with-current-buffer "t-big" (write-region nil nil t-fifo nil t) 'written)
      (quit 'quit) (error err)))"#).unwrap();
    let fds = parked(&mut vm, &step);
    let key = peer_edits(&mut vm);
    let mut read = read_some(&mut reader);
    text(&mut vm, "(garbage-collect)");
    let step = vm.resume_turn(SAVE, Woke::Polled(romacs_vm::poll_now(&fds).unwrap())).unwrap();
    parked(&mut vm, &step);
    read += read_some(&mut reader);
    assert_eq!(vm.resume_turn(SAVE, Woke::Quit).unwrap(), Step::Done);
    read += read_to_close(&mut reader);
    assert!(read < SIZE, "the quit stopped the write: {read} bytes");
    assert_eq!(text(&mut vm, r#"(list t-result quit-flag
        (with-current-buffer "t-big" (list buffer-file-name (buffer-modified-p) (buffer-size))))"#),
        format!("(quit nil (nil t {SIZE}))"), "the quit left the text unsaved and unvisited");
    assert_eq!(vm.take_handed_turns(), [(TurnId(3), key)]);
    assert_eq!(vm.resume_turn(TurnId(3), Woke::Claimed(key)).unwrap(), Step::Done);
    assert_eq!(text(&mut vm, r#"(list (with-current-buffer "t-big" (buffer-size)) (with-current-buffer "t-other" (buffer-string)))"#),
        format!(r#"({} "Y")"#, SIZE + 1));
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// The test is the only reader. Each drain makes room for one more page.
fn drain_write(vm: &mut Vm, reader: &mut std::fs::File, mut step: Step, expected: &[u8]) {
    let mut bytes = Vec::new();
    let mut waits = 0;
    while step != Step::Done {
        let fds = parked(vm, &step);
        assert!(vm.take_handed_turns().is_empty(), "the writer still owns its text");
        if waits == 0 || waits == 3 { text(vm, "(garbage-collect)"); }
        let before = bytes.len();
        assert_eq!(reader.read_to_end(&mut bytes).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        assert!(bytes.len() > before && bytes.len() <= expected.len(), "progress at wait {waits}");
        let ready = romacs_vm::poll_now(&fds).unwrap();
        assert!(ready.iter().any(|events| events & libc::POLLOUT != 0), "the FIFO is writable: {fds:?}");
        step = vm.resume_turn(SAVE, Woke::Polled(ready)).unwrap();
        waits += 1;
    }
    assert!(waits >= 4, "only {waits} short writes");
    reader.read_to_end(&mut bytes).expect("the completed writer closed the FIFO");
    assert_eq!(bytes.len(), expected.len());
    assert_eq!(bytes.iter().zip(expected).position(|(a, b)| a != b), None, "first differing byte");
}

#[test]
fn a_slow_fifo_resumes_the_encoded_write_and_visits_once_complete() {
    const TEST: &str = "a_slow_fifo_resumes_the_encoded_write_and_visits_once_complete";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let (fifo, file) = (dir.path().join("fifo"), dir.path().join("regular"));
    let mut reader = open_fifo(&fifo);
    rustix::pipe::fcntl_setpipe_size(&reader, 4096).unwrap();
    let mut vm = bootstrap(true, true, 0);
    text(&mut vm, &format!(r#"(progn
      (setq create-lockfiles nil write-region-inhibit-fsync t t-fifo {fifo:?} t-result 'unset)
      (get-buffer-create "t-other")
      (with-current-buffer (get-buffer-create "t-big")
        (let ((coding-system-for-write 'utf-8-with-signature-dos) (pad (make-string 1024 ?x)))
          (dotimes (i 512) (insert (number-to-string i) "λ" pad "\n"))
          (write-region nil nil {file:?} nil 'silent))))"#));
    let mut expected = String::from("\u{feff}");
    let pad = "x".repeat(1024);
    for i in 0..512 { writeln!(expected, "{i}λ{pad}\r").unwrap(); }
    assert!(std::fs::read(file).unwrap() == expected.as_bytes(), "ordinary write with one BOM and CRLF rows");
    let _rescue = rescue(Duration::from_secs(30));
    let step = vm.run_turn(SAVE, r#"(setq t-result (with-current-buffer "t-big"
        (let ((coding-system-for-write 'utf-8-with-signature-dos))
          (write-region nil nil t-fifo nil t) last-coding-system-used)))"#).unwrap();
    let key = peer_edits(&mut vm);
    assert_eq!(text(&mut vm, r#"(with-current-buffer "t-big" (list t-result buffer-file-name (buffer-modified-p)))"#),
               "(unset nil t)");
    drain_write(&mut vm, &mut reader, step, expected.as_bytes());
    assert_eq!(text(&mut vm, r#"(with-current-buffer "t-big"
        (list t-result (equal buffer-file-name t-fifo) (buffer-modified-p)
              (equal (visited-file-modtime) (nth 5 (file-attributes t-fifo))) (verify-visited-file-modtime)))"#),
               "(utf-8-with-signature-dos t nil t t)");
    assert_eq!(vm.take_handed_turns(), [(TurnId(3), key)]);
    assert_eq!(vm.resume_turn(TurnId(3), Woke::Claimed(key)).unwrap(), Step::Done);
    assert_eq!(text(&mut vm, r#"(list (with-current-buffer "t-big" (and (buffer-modified-p) (eq (char-before (point-max)) ?X)))
                                     (with-current-buffer "t-other" (buffer-string)))"#), r#"(t "Y")"#);
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// Drain the first page without waking A. Both contenders could now write
/// immediately, even though A still has a page left to send.
#[test]
fn fifo_writers_queue_across_hard_links_and_skip_a_quit_waiter() {
    const TEST: &str = "fifo_writers_queue_across_hard_links_and_skip_a_quit_waiter";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let (fifo, alias) = (dir.path().join("fifo"), dir.path().join("alias"));
    let mut reader = open_fifo(&fifo);
    std::fs::hard_link(&fifo, &alias).unwrap();
    let page = rustix::pipe::fcntl_setpipe_size(&reader, 4096).unwrap();
    let mut vm = bootstrap(true, true, 0);
    text(&mut vm, &format!(r#"(progn
      (setq create-lockfiles nil write-region-inhibit-fsync t t-fifo {fifo:?} t-alias {alias:?})
      (with-current-buffer (get-buffer-create "t-A") (insert (make-string (* 2 {page}) ?A)))
      (with-current-buffer (get-buffer-create "t-C") (insert "C")))"#));
    for cancel in [false, true] {
        let a = vm.run_turn(SAVE, r#"(progn (setq t-result nil t-b nil t-c nil)
            (with-current-buffer "t-A" (write-region nil nil t-fifo nil 'silent) (setq t-result t)))"#).unwrap();
        let fds = parked(&mut vm, &a);
        assert!(romacs_vm::poll_now(&fds).unwrap().iter().all(|&event| event == 0));
        let mut bytes = vec![0; 2 * page];
        reader.read_exact(&mut bytes[..page]).unwrap();
        let b = vm.run_turn(TurnId(2), r#"(setq t-b (condition-case nil
            (progn (write-region "B" nil t-alias nil 'silent) 'done) (quit 'quit)))"#).unwrap();
        let Step::Waiting(Wait::Claim(key)) = b else { panic!("the alias bypassed the writer: {b:?}") };
        let c = vm.run_turn(TurnId(3), r#"(with-current-buffer "t-C"
            (write-region nil nil t-fifo nil 'silent) (setq t-c t))"#).unwrap();
        assert_eq!(c, Step::Waiting(Wait::Claim(key)));
        if cancel { assert_eq!(vm.resume_turn(TurnId(2), Woke::Quit).unwrap(), Step::Done); }
        assert_eq!(text(&mut vm, "(list t-result t-b t-c)"), if cancel { "(nil quit nil)" } else { "(nil nil nil)" });
        assert!(vm.take_handed_turns().is_empty());
        let ready = romacs_vm::poll_now(&fds).unwrap();
        assert!(ready.iter().any(|event| event & libc::POLLOUT != 0));
        assert_eq!(vm.resume_turn(SAVE, Woke::Polled(ready)).unwrap(), Step::Done);
        reader.read_exact(&mut bytes[page..]).unwrap();
        assert!(bytes.iter().all(|&byte| byte == b'A'));
        let next = if cancel { 3 } else { 2 };
        for id in next..=3 {
            assert_eq!(vm.take_handed_turns(), [(TurnId(id), key)]);
            assert_eq!(vm.resume_turn(TurnId(id), Woke::Claimed(key)).unwrap(), Step::Done);
        }
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, if cancel { &b"C"[..] } else { b"BC" });
        assert_eq!(text(&mut vm, "(list t-result t-b t-c)"), if cancel { "(t quit t)" } else { "(t done t)" });
        assert!(vm.take_handed_turns().is_empty());
        assert!(vm.quit_signal().busy_owners().is_empty());
    }
}

/// A locked, visiting write of SIZE bytes into a one-page FIFO its reader
/// never drains: the VM, the reader, the parked step and its rescue.
fn stalled_write(fifo: &std::path::Path) -> (Vm, std::fs::File, Step, std::sync::mpsc::Sender<()>) {
    let reader = open_fifo(fifo);
    rustix::pipe::fcntl_setpipe_size(&reader, 4096).unwrap();
    let mut vm = bootstrap(true, true, 0);
    let fifo = quoted(fifo);
    text(&mut vm, &format!(r#"(progn
      (setq create-lockfiles t write-region-inhibit-fsync t t-fifo {fifo} t-result 'unset)
      (with-current-buffer (get-buffer-create "t-big") (insert (make-string {SIZE} ?x))))"#));
    let guard = rescue(Duration::from_secs(30));
    let step = vm.run_turn(SAVE, r#"(setq t-result (condition-case err
        (with-current-buffer "t-big" (write-region nil nil t-fifo nil t) 'written)
      (error err)))"#).unwrap();
    (vm, reader, step, guard)
}

#[track_caller]
fn holds_lock(vm: &mut Vm) {
    assert_eq!(text(vm, "(file-locked-p t-fifo)"), "t", "the parked write holds its lock");
}

/// The write failed with ERRNO, unlocked, unvisited and still modified.
#[track_caller]
fn failed_unsaved(vm: &mut Vm, fifo: &std::path::Path, errno: i32) {
    let message = std::io::Error::from_raw_os_error(errno).to_string();
    let message = message.split(" (os error").next().unwrap();
    let fifo = quoted(fifo);
    assert_eq!(text(vm, r#"(list t-result quit-flag (file-locked-p t-fifo)
        (with-current-buffer "t-big" (list buffer-file-name (buffer-modified-p))))"#),
        format!(r#"((file-error "Write error" "{message}" {fifo}) nil nil (nil t))"#));
    assert!(vm.quit_signal().busy_owners().is_empty());
}

#[test]
fn a_stalled_fifo_write_keeps_its_deadline_through_a_spurious_wake_then_times_out() {
    const TEST: &str = "a_stalled_fifo_write_keeps_its_deadline_through_a_spurious_wake_then_times_out";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, _reader, step, _rescue) = stalled_write(&fifo);
    let Step::Waiting(Wait::Poll { fds, deadline: Some(end) }) = step.clone() else {
        panic!("a stalled write waits until a deadline: {step:?}")
    };
    let ready = romacs_vm::poll_now(&fds).unwrap();
    assert!(ready.iter().all(|events| events & libc::POLLOUT == 0), "the full FIFO is not writable: {ready:?}");
    assert_eq!(vm.resume_turn(SAVE, Woke::Polled(ready)).unwrap(), step,
               "a wake without progress keeps the descriptor and the absolute deadline");
    holds_lock(&mut vm);
    std::thread::sleep(end.saturating_duration_since(Instant::now()));
    let ready = romacs_vm::poll_now(&fds).unwrap();
    assert_eq!(vm.resume_turn(SAVE, Woke::Polled(ready)).unwrap(), Step::Done);
    failed_unsaved(&mut vm, &fifo, libc::ETIMEDOUT);
}

#[test]
fn a_fifo_write_whose_reader_closes_fails_with_epipe() {
    const TEST: &str = "a_fifo_write_whose_reader_closes_fails_with_epipe";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, reader, step, _rescue) = stalled_write(&fifo);
    let fds = parked(&mut vm, &step);
    holds_lock(&mut vm);
    drop(reader);
    let ready = romacs_vm::poll_now(&fds).unwrap();
    assert!(ready.iter().any(|events| events & libc::POLLERR != 0), "no reader is left: {ready:?}");
    assert_eq!(vm.resume_turn(SAVE, Woke::Polled(ready)).unwrap(), Step::Done);
    failed_unsaved(&mut vm, &fifo, libc::EPIPE);
}

/// Each call of `unlock-file`, as Lisp sees it, pushed onto `t-unlocks`.
fn record_unlocks(vm: &mut Vm) {
    text(vm, "(progn (defvar t-b nil) (defvar t-unlocks nil) (advice-add 'unlock-file :before (lambda (file) (push file t-unlocks))))");
}

/// Turn 2 writes the string EXPR evaluates to into the FIFO the parked,
/// locked write holds, and queues for it. A quit while queued is caught.
fn queue_second_writer(vm: &mut Vm, expr: &str) -> ClaimKey {
    let b = vm.run_turn(TurnId(2), &format!(r"(setq t-b (condition-case nil
        (progn (write-region {expr} nil t-fifo nil 'silent) 'done) (quit 'quit)))")).unwrap();
    let Step::Waiting(Wait::Claim(key)) = b else { panic!("the second writer bypassed the locked one: {b:?}") };
    holds_lock(vm);
    key
}

#[test]
fn a_writer_queued_behind_a_locked_fifo_write_quits_without_unlocking_it() {
    const TEST: &str = "a_writer_queued_behind_a_locked_fifo_write_quits_without_unlocking_it";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, reader, step, _rescue) = stalled_write(&fifo);
    let fds = parked(&mut vm, &step);
    record_unlocks(&mut vm);
    queue_second_writer(&mut vm, r#""B""#);
    assert_eq!(vm.resume_turn(TurnId(2), Woke::Quit).unwrap(), Step::Done);
    assert_eq!(text(&mut vm, "(list t-b t-result t-unlocks)"), "(quit unset nil)",
               "the queued writer quit without unlocking the file it never locked");
    holds_lock(&mut vm);
    assert!(vm.take_handed_turns().is_empty(), "the quit writer withdrew");
    drop(reader);
    assert_eq!(vm.resume_turn(SAVE, Woke::Polled(romacs_vm::poll_now(&fds).unwrap())).unwrap(), Step::Done);
    failed_unsaved(&mut vm, &fifo, libc::EPIPE);
    assert_eq!(text(&mut vm, "(length t-unlocks)"), "1", "only the owner unlocked");
    assert!(vm.take_handed_turns().is_empty());
}

#[test]
fn a_queued_fifo_writer_takes_the_lock_once_the_owner_hands_off() {
    const TEST: &str = "a_queued_fifo_writer_takes_the_lock_once_the_owner_hands_off";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, mut reader, step, _rescue) = stalled_write(&fifo);
    let size = 4 * rustix::pipe::fcntl_getpipe_size(&reader).unwrap();
    record_unlocks(&mut vm);
    let key = queue_second_writer(&mut vm, &format!("(make-string {size} ?B)"));
    drain_write(&mut vm, &mut reader, step, &vec![b'x'; SIZE]);
    assert_eq!(text(&mut vm, "(list t-result t-b (file-locked-p t-fifo) (length t-unlocks))"), "(written nil nil 1)",
               "the owner finished and unlocked before the hand-off ran");
    assert_eq!(vm.take_handed_turns(), [(TurnId(2), key)]);
    let mut step = vm.resume_turn(TurnId(2), Woke::Claimed(key)).unwrap();
    let mut bytes = Vec::new();
    let mut waits = 0;
    while step != Step::Done {
        let fds = parked(&mut vm, &step);
        assert_eq!(text(&mut vm, "(list (file-locked-p t-fifo) (length t-unlocks))"), "(t 1)",
                   "the second writer holds its own lock at wait {waits}");
        assert_eq!(reader.read_to_end(&mut bytes).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        step = vm.resume_turn(TurnId(2), Woke::Polled(romacs_vm::poll_now(&fds).unwrap())).unwrap();
        waits += 1;
    }
    assert!(waits >= 2, "a write larger than the pipe waited only {waits} times");
    reader.read_to_end(&mut bytes).expect("the second writer closed the FIFO");
    assert!(bytes.len() == size && bytes.iter().all(|&byte| byte == b'B'), "{} bytes of B", bytes.len());
    assert_eq!(text(&mut vm, "(list t-b (file-locked-p t-fifo) (length t-unlocks))"), "(done nil 2)");
    assert!(vm.take_handed_turns().is_empty());
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// A locking VM whose `lock-file`, once it has locked, acts once on
/// `t-lock-hook`: `park' sleeps and `fail' signals. Unlocks are recorded.
fn hooked_vm(fifo: &std::path::Path) -> (Vm, std::fs::File, std::sync::mpsc::Sender<()>) {
    let reader = open_fifo(fifo);
    rustix::pipe::fcntl_setpipe_size(&reader, 4096).unwrap();
    let mut vm = bootstrap(true, true, 0);
    let fifo = quoted(fifo);
    text(&mut vm, &format!(r#"(progn
      (defvar t-lock-hook nil)
      (setq create-lockfiles t write-region-inhibit-fsync t t-fifo {fifo} t-result 'unset t-b nil t-c nil t-b-ended nil)
      (advice-add 'lock-file :after (lambda (_file)
        (let ((hook t-lock-hook))
          (setq t-lock-hook nil)
          (cond ((eq hook 'park) (sleep-for 0.01)) ((eq hook 'fail) (error "Lock hook failed")))))))"#));
    record_unlocks(&mut vm);
    (vm, reader, rescue(Duration::from_secs(30)))
}

#[test]
fn a_writer_parked_in_its_lock_hook_keeps_the_lock_through_a_queued_writers_quit() {
    const TEST: &str = "a_writer_parked_in_its_lock_hook_keeps_the_lock_through_a_queued_writers_quit";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, mut reader, _rescue) = hooked_vm(&fifo);
    let a = vm.run_turn(SAVE, r#"(progn (setq t-lock-hook 'park)
        (write-region "A" nil t-fifo nil 'silent) (setq t-result 'written))"#).unwrap();
    assert!(matches!(a, Step::Waiting(Wait::Poll { .. })), "the lock hook's sleep parks the first writer: {a:?}");
    holds_lock(&mut vm);
    queue_second_writer(&mut vm, r#""B""#);
    assert_eq!(vm.resume_turn(TurnId(2), Woke::Quit).unwrap(), Step::Done);
    assert_eq!(text(&mut vm, "(list t-b t-result t-unlocks)"), "(quit unset nil)",
               "the queued writer quit without unlocking the first writer's file");
    holds_lock(&mut vm);
    assert_eq!(reader.read(&mut [0; 1]).unwrap(), 0, "the first writer has not opened the FIFO yet");
    assert!(vm.take_handed_turns().is_empty(), "the quit writer withdrew");
    assert_eq!(vm.resume_turn(SAVE, super::host_wait(&a)).unwrap(), Step::Done);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).expect("the first writer closed the FIFO");
    assert_eq!(bytes, b"A");
    assert_eq!(text(&mut vm, "(list t-result (file-locked-p t-fifo) (length t-unlocks))"), "(written nil 1)");
    assert!(vm.take_handed_turns().is_empty());
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// B is handed the FIFO, its lock hook escapes into its own handler and
/// B sleeps on. A third writer must not queue behind B's unfinished turn.
#[test]
fn a_lock_hook_escape_after_a_hand_off_frees_the_fifo_while_its_turn_waits() {
    const TEST: &str = "a_lock_hook_escape_after_a_hand_off_frees_the_fifo_while_its_turn_waits";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, mut reader, _rescue) = hooked_vm(&fifo);
    let page = rustix::pipe::fcntl_getpipe_size(&reader).unwrap();
    let a = vm.run_turn(SAVE, &format!(r"(progn (write-region (make-string {} ?A) nil t-fifo nil 'silent)
        (setq t-result 'written))", 2 * page)).unwrap();
    let fds = parked(&mut vm, &a);
    text(&mut vm, "(setq t-lock-hook 'fail)");
    let b = vm.run_turn(TurnId(2), r#"(progn (setq t-b (condition-case err
        (progn (write-region "B" nil t-fifo nil 'silent) 'done) (error (cadr err))))
      (sleep-for 0.01) (setq t-b-ended t))"#).unwrap();
    let Step::Waiting(Wait::Claim(key)) = b else { panic!("the second writer bypassed the first: {b:?}") };
    let mut bytes = vec![0; 2 * page];
    reader.read_exact(&mut bytes[..page]).unwrap();
    assert_eq!(vm.resume_turn(SAVE, Woke::Polled(romacs_vm::poll_now(&fds).unwrap())).unwrap(), Step::Done);
    reader.read_exact(&mut bytes[page..]).unwrap();
    assert!(bytes.iter().all(|&byte| byte == b'A'));
    assert_eq!(vm.take_handed_turns(), [(TurnId(2), key)]);
    let b = vm.resume_turn(TurnId(2), Woke::Claimed(key)).unwrap();
    assert!(matches!(b, Step::Waiting(Wait::Poll { .. })), "the second writer caught its escape and sleeps: {b:?}");
    assert_eq!(text(&mut vm, "(list t-b t-b-ended)"), r#"("Lock hook failed" nil)"#);
    assert_eq!(vm.run_turn(TurnId(3), r#"(progn (write-region "C" nil t-fifo nil 'silent) (setq t-c t))"#).unwrap(),
               Step::Done, "the escaped writer released the FIFO before its turn ended");
    assert!(vm.take_handed_turns().is_empty());
    let mut tail = Vec::new();
    reader.read_to_end(&mut tail).expect("the third writer closed the FIFO");
    assert_eq!(tail, b"C");
    super::finish(&mut vm, TurnId(2), b);
    assert_eq!(text(&mut vm, "(list t-result t-b t-c t-b-ended (file-locked-p t-fifo))"),
               r#"(written "Lock hook failed" t t nil)"#);
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// The body's FIFO claim ends with its write, not with its caller's turn.
#[test]
fn a_direct_write_region_body_frees_its_fifo_while_its_turn_sleeps() {
    const TEST: &str = "a_direct_write_region_body_frees_its_fifo_while_its_turn_sleeps";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let (mut vm, mut reader, _rescue) = hooked_vm(&fifo);
    let a = vm.run_turn(SAVE, r#"(progn (romacs--write-region-body "A" nil t-fifo nil 'silent t-fifo nil t-fifo)
        (sleep-for 0.05) (setq t-result 'written))"#).unwrap();
    assert!(matches!(a, Step::Waiting(Wait::Poll { .. })), "the turn sleeps after its write: {a:?}");
    assert_eq!(vm.run_turn(TurnId(2), r#"(progn (write-region "B" nil t-fifo nil 'silent) (setq t-b 'done))"#).unwrap(),
               Step::Done, "the finished write left the FIFO free");
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).expect("both writers closed the FIFO");
    assert_eq!(bytes, b"AB");
    assert_eq!(text(&mut vm, "(list t-result t-b (file-locked-p t-fifo))"), "(unset done nil)");
    super::finish(&mut vm, SAVE, a);
    assert_eq!(text(&mut vm, "t-result"), "written");
    assert!(vm.take_handed_turns().is_empty());
    assert!(vm.quit_signal().busy_owners().is_empty());
}

/// The outer FIFO's lock hook writes an inner FIFO, then sleeps in the hook.
#[test]
fn a_write_nested_in_a_lock_hook_frees_its_fifo_but_the_outer_waits_for_the_hook() {
    const TEST: &str = "a_write_nested_in_a_lock_hook_frees_its_fifo_but_the_outer_waits_for_the_hook";
    if !own_test::alone(module_path!(), TEST) { return; }
    let dir = tempfile::tempdir().unwrap();
    let (fifo, inner) = (dir.path().join("fifo"), dir.path().join("inner"));
    let (mut vm, mut reader, _rescue) = hooked_vm(&fifo);
    let mut inner_reader = open_fifo(&inner);
    text(&mut vm, &format!(r#"(progn (setq t-inner {inner:?} t-nest t)
      (advice-add 'lock-file :after (lambda (_file)
        (when t-nest (setq t-nest nil) (write-region "I" nil t-inner nil 'silent) (sleep-for 0.05)))))"#));
    let a = vm.run_turn(SAVE, r#"(progn (write-region "O" nil t-fifo nil 'silent) (setq t-result 'written))"#).unwrap();
    assert!(matches!(a, Step::Waiting(Wait::Poll { .. })), "the hook's sleep parks the outer writer: {a:?}");
    assert_eq!(vm.run_turn(TurnId(2), r#"(progn (write-region "J" nil t-inner nil 'silent) (setq t-b 'done))"#).unwrap(),
               Step::Done, "the finished inner write left its FIFO free");
    let c = vm.run_turn(TurnId(3), r#"(progn (write-region "C" nil t-fifo nil 'silent) (setq t-c t))"#).unwrap();
    let Step::Waiting(Wait::Claim(key)) = c else { panic!("the peer bypassed the outer writer's hook: {c:?}") };
    let mut bytes = Vec::new();
    inner_reader.read_to_end(&mut bytes).expect("both inner writers closed the FIFO");
    assert_eq!(bytes, b"IJ");
    holds_lock(&mut vm);
    assert_eq!(reader.read(&mut [0; 1]).unwrap(), 0, "the outer writer has not opened its FIFO yet");
    super::finish(&mut vm, SAVE, a);
    assert_eq!(vm.take_handed_turns(), [(TurnId(3), key)]);
    assert_eq!(vm.resume_turn(TurnId(3), Woke::Claimed(key)).unwrap(), Step::Done);
    bytes.clear();
    reader.read_to_end(&mut bytes).expect("both outer writers closed the FIFO");
    assert_eq!(bytes, b"OC");
    assert_eq!(text(&mut vm, "(list t-result t-b t-c (file-locked-p t-fifo) (file-locked-p t-inner))"),
               "(written done t nil nil)");
    assert!(vm.take_handed_turns().is_empty());
    assert!(vm.quit_signal().busy_owners().is_empty());
}
