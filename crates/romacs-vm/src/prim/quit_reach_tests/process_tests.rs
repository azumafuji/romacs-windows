use super::*;

#[test]
fn call_process_s_wait_quits_and_interrupts_the_child() {
    // The call runs through `eval', its wait made in place: the press comes
    // once it blocks, so the entry's poll cannot take it.
    let press_after = |signal: &Arc<QuitSignal>, ms| {
        let signal = signal.clone();
        std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(ms)); assert!(signal.interrupt()); })
    };
    let (mut vm, signal) = busy_vm();
    let presser = press_after(&signal, 200);
    let started = std::time::Instant::now();
    let outcome = eval(&mut vm, "(condition-case nil (romacs--call-process-run '(\"sleep\" \"30\") nil \"/\" \"/dev/null\" nil nil t (cons nil nil)) (quit 'quitted))");
    presser.join().unwrap();
    assert_eq!(outcome, vm.intern("quitted"), "the wait did not quit");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "the wait outlasted the press");
    // Under inhibit-quit the wait goes on, the press held, without spinning.
    vm.mutator.quit_unwinding = false;
    eval(&mut vm, "(setq inhibit-quit t)");
    let presser = press_after(&signal, 100);
    let outcome = eval(&mut vm, "(romacs--call-process-run '(\"sleep\" \"0.3\") nil \"/\" \"/dev/null\" nil nil t (cons nil nil))");
    presser.join().unwrap();
    assert!(Leaf::new(&mut vm).pair(outcome).is_some(), "the wait ended with the child");
    assert_ne!(vm.quit_variables()[0], Value::NIL, "inhibit-quit holds the press in quit-flag");
    vm.inside_quit_scope(|vm| assert_wait_reads_ready_fd(vm, true));
}

/// A ready fd distinguishes an actual kernel poll from an immediate, empty
/// wake for a quit or debugger event that the wait cannot take: a child's
/// wait, its debug events asked when `DEBUG_EVENTS` (not while stopping it).
fn assert_wait_reads_ready_fd(vm: &mut Vm, debug_events: bool) {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let (read, mut write) = std::os::unix::net::UnixStream::pair().unwrap();
    write.write_all(b"x").unwrap();
    let wait = crate::quit::WaitRecord::child(vec![(read.as_raw_fd(), libc::POLLIN)], Some(std::time::Duration::ZERO), crate::quit::Quit::Due, debug_events);
    assert_ne!(vm.block(&wait).unwrap()[0], 0);
}

/// The child acknowledges SIGINT and keeps waiting. On failure a watchdog
/// closes its stdin, so it exits without a third key or a surviving helper.
fn with_call_process_child(run: impl FnOnce(i32, &mut std::io::BufReader<std::process::ChildStdout>)) {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let script = "trap 'echo INT' INT; echo ready; while read -r line || test $? -gt 128; do :; done";
    let mut child = Command::new("sh").args(["-c", script]).process_group(0)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut ready = String::new();
    output.read_line(&mut ready).unwrap();
    assert_eq!(ready, "ready\n");
    let input = child.stdin.take().unwrap();
    let (finished, wait) = std::sync::mpsc::channel();
    let guard = std::thread::spawn(move || {
        let completed = wait.recv_timeout(std::time::Duration::from_secs(3)).is_ok();
        drop(input);
        completed
    });
    run(pid, &mut output);
    let _ = finished.send(());
    let unwatched = guard.join().unwrap();
    let _ = child.wait();
    assert!(unwatched, "the child needed the watchdog to end its wait");
}

fn assert_child_quits(vm: &mut Vm, pid: i32) {
    let outcome = run_in_place(vm, |cx| crate::prim::leaf::wait_child(cx, pid, None, Value::NIL));
    assert!(matches!(outcome, Err(crate::prim::Fault::Signal(condition, _)) if condition == vm.intern("quit")), "the wait quit");
    assert!(vm.subprocesses.deleted.is_empty());
    assert!(vm.subprocesses.is_empty(), "the quit took the child's wait");
}

#[test]
fn call_process_counts_a_second_press_already_in_the_wait() {
    for (held, presses) in [(false, 2), (true, 4)] {
        let (mut vm, signal) = busy_vm();
        if held { eval(&mut vm, "(setq inhibit-quit t)"); }
        with_call_process_child(|pid, _| {
            for _ in 0..presses { assert!(signal.interrupt()); }
            assert_child_quits(&mut vm, pid);
        });
        assert!(!signal.pressed());
        assert_eq!(vm.quit_variables()[1], Value::NIL);
    }
}

/// Pending signals and the deadline generation belong to the process.
#[test]
fn call_process_deadlines_and_debug_events_wake_their_own_waits() {
    use crate::host::call_deadline;
    use std::time::Duration;
    const CHILD: &str = "ROMACS_TEST_CALL_PROCESS_EVENTS";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        assert!(result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed;"), "{result:?}");
        return;
    }
    crate::host::catch_user_signals().unwrap();
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(setq debug-on-event nil)");
    with_call_process_child(|pid, _| {
        call_deadline::arm(signal.clone(), 1, Duration::from_millis(50));
        assert_child_quits(&mut vm, pid);
        call_deadline::disarm(&signal);
    });

    // One held C-g, a debugger event while the child is silent, then a
    // second debugger event and the call budget during SIGINT cleanup.
    vm.mutator.quit_unwinding = false;
    eval(&mut vm, "(setq inhibit-quit t debug-on-event 'sigusr1)");
    with_call_process_child(|pid, output| {
        use std::io::BufRead;
        assert!(signal.interrupt());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let end = std::time::Instant::now() + Duration::from_secs(3);
                while signal.pressed() {
                    assert!(std::time::Instant::now() < end, "the inhibited press was never latched");
                    std::thread::sleep(Duration::from_millis(1));
                }
                let this = i32::try_from(std::process::id()).unwrap();
                crate::host::kill(this, libc::SIGUSR1).unwrap();
                let mut interrupted = String::new();
                output.read_line(&mut interrupted).unwrap();
                assert_eq!(interrupted, "INT\n");
                crate::host::kill(this, libc::SIGUSR1).unwrap();
                call_deadline::arm(signal.clone(), 2, Duration::from_millis(50));
            });
            assert_child_quits(&mut vm, pid);
        });
        call_deadline::disarm(&signal);
    });

    // With the second debug event pending, the stop still asks the kernel
    // for ready FDs. An unconditional wake would have returned zero here.
    assert_wait_reads_ready_fd(&mut vm, false);
    assert_eq!(vm.quit_variables()[1], Value::NIL, "the first debugger event cleared inhibition");
    assert!(vm.take_debug_event(), "the second debugger event is pending for Lisp");
    assert!(!vm.take_debug_event(), "each debugger event was delivered once");
}

/// The child's pid, as it wrote it to FILE.
fn child_pid(file: &std::path::Path) -> i32 {
    let started = std::time::Instant::now();
    loop {
        if let Some(pid) = std::fs::read_to_string(file).ok().and_then(|text| text.trim().parse().ok()) { return pid; }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the child never wrote its pid");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// GNU's call-process: "If you quit, the process is killed with SIGINT, or
/// SIGKILL if you quit again." After the quit no child is left running: one
/// that dies of SIGINT, and one that ignores it and takes a second C-g.
#[test]
fn a_quit_in_call_process_leaves_no_child_running() {
    let dir = std::env::temp_dir().join(format!("quit-call-process-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, script, presses) in [("plain", "echo $$ > {F}; exec sleep 30", 1), ("ignoring", "trap '' INT; echo $$ > {F}; exec sleep 30", 2)] {
        let file = dir.join(name);
        let script = script.replace("{F}", &file.display().to_string());
        let (mut vm, signal) = busy_vm();
        let call = prepare(&mut vm, "romacs--call-process-run", &format!("(list '(\"sh\" \"-c\" {script:?}) nil \"/\" \"/dev/null\" nil nil t (cons nil nil))"));
        let presser = {
            let (signal, file) = (signal.clone(), file.clone());
            std::thread::spawn(move || {
                let pid = child_pid(&file);
                for _ in 0..presses {
                    assert!(signal.interrupt());
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
                pid
            })
        };
        let outcome = invoke(&mut vm, call);
        let pid = presser.join().unwrap();
        assert!(quit_signalled(&mut vm, &outcome), "{name}: the wait did not quit");
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "{name}: child {pid} still exists after the quit");
    }
}

/// The process group of /proc's PID: the third field after its name's
/// closing parenthesis.
#[cfg(target_os = "linux")]
fn process_group(pid: &str) -> i32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let after = &stat[stat.rfind(')').expect("a stat names its process") + 1..];
    after.split_whitespace().nth(2).and_then(|f| f.parse().ok()).expect("a stat gives its group")
}

/// call-process's child leads a session, so a group of its own: the quit's
/// SIGINT goes to that group alone. A process in this one's group, as a
/// sibling Romacs started, lives on through the quit.
// Linux's: it reads the processes' groups from /proc.
#[cfg(target_os = "linux")]
#[test]
fn a_quit_in_call_process_signals_only_the_child_s_group() {
    let dir = std::env::temp_dir().join(format!("quit-call-process-group-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ids");
    let mut sibling = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let ours = process_group("self");
    assert_eq!(process_group(&sibling.id().to_string()), ours, "the sibling shares this process's group");
    // The child's pid and its process group (field 5 of its stat; sh's name has no space).
    let script = format!("read -r _ _ _ _ group _ < /proc/$$/stat; echo $$ $group > {}; exec sleep 30", file.display());
    let (mut vm, signal) = busy_vm();
    let call = prepare(&mut vm, "romacs--call-process-run", &format!("(list '(\"sh\" \"-c\" {script:?}) nil \"/\" \"/dev/null\" nil nil t (cons nil nil))"));
    let presser = {
        let (signal, file) = (signal.clone(), file.clone());
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let ids: Vec<i32> = loop {
                let ids: Vec<i32> = std::fs::read_to_string(&file).unwrap_or_default().split_whitespace().filter_map(|w| w.parse().ok()).collect();
                if ids.len() == 2 { break ids; }
                assert!(started.elapsed() < std::time::Duration::from_secs(10), "the child never wrote its ids");
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            assert!(signal.interrupt());
            ids
        })
    };
    let outcome = invoke(&mut vm, call);
    let ids = presser.join().unwrap();
    assert!(quit_signalled(&mut vm, &outcome), "the wait did not quit");
    assert_eq!(ids[1], ids[0], "the child leads its own group");
    assert_ne!(ids[1], ours, "the child's group is not this process's");
    let alive = sibling.try_wait().unwrap().is_none();
    let _ = sibling.kill();
    let _ = sibling.wait();
    assert!(alive, "the sibling in this process's group died with the quit");
}

/// call-process's stop without a pidfd (as when `pidfd_open` fails): it asks
/// the child's end every tick, so a second C-g still kills a child that
/// ignores SIGINT, and the child is reaped, not left running; one that dies
/// of SIGINT is reaped with no press.
#[test]
fn call_process_s_stop_without_a_pidfd_hears_the_second_press() {
    use std::os::unix::process::CommandExt;
    for (script, presses) in [("trap '' INT; exec sleep 30", 1), ("exec sleep 30", 0)] {
        let (mut vm, signal) = busy_vm();
        let child = std::process::Command::new("sh").args(["-c", script]).process_group(0).spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        // The shell's trap in place before the SIGINT.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let presser = { let signal = signal.clone(); std::thread::spawn(move || {
            for _ in 0..presses { std::thread::sleep(std::time::Duration::from_millis(300)); assert!(signal.interrupt()); }
        }) };
        let started = std::time::Instant::now();
        crate::prim::leaf::call_process_stop(&mut Leaf::new(&mut vm), pid, None, None);
        presser.join().unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{script}: the stop outlasted the press");
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "{script}: child {pid} still exists after the stop");
        assert!(vm.subprocesses.deleted.is_empty(), "{script}: the child was reaped, not handed on");
        drop(child);
    }
}

/// call-process's reap after its quit's SIGKILL hands a child still alive at
/// the deadline to the reaper of deleted children, with no status made up
/// for it (`ChildEnd::HandedOff` carries none). The reaper then owns it
/// alone, and reports its death by no longer owning it once it is reaped.
// Linux's: it reads whether the child exists from /proc.
#[cfg(target_os = "linux")]
#[test]
fn call_process_s_reap_hands_a_live_child_on_at_its_deadline() {
    use std::os::unix::process::CommandExt;
    let (mut vm, _signal) = busy_vm();
    let child = std::process::Command::new("sleep").arg("30").process_group(0).spawn().unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let handed_off = crate::prim::leaf::call_process_reap(&mut Leaf::new(&mut vm), pid, &[], std::time::Duration::from_millis(50))
        == crate::prim::leaf::ChildEnd::HandedOff;
    assert!(handed_off, "a live child at the deadline is handed on");
    assert!(vm.subprocesses.owns(pid), "the reaper owns the handed-off child");
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists(), "the child still runs");
    let _ = crate::host::kill(pid, libc::SIGKILL);
    let started = std::time::Instant::now();
    while vm.subprocesses.owns(pid) {
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the reaper never took the child");
        std::thread::sleep(std::time::Duration::from_millis(10));
        vm.subprocesses.reap_deleted();
    }
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "the child was reaped, its death noticed");
    drop(child);
}

/// `romacs--call-process-quit` raises C-g's quit only for its wait's own
/// token, outstanding, which it takes: a fresh cons known by `eq`, so no
/// number or look-alike cons stands for it. Called with none, as from a
/// macro, or with any other value, it signals a plain quit, which an
/// expansion treats as any error: the form in the branch not taken is never
/// reached. `romacs--call-process-retire` ends a token not raised.
#[test]
fn call_process_quit_is_c_g_s_only_for_its_wait_s_token() {
    let (mut vm, _signal) = busy_vm();
    eval(&mut vm, "(setq quit-test-mine (cons nil nil) quit-test-other (cons nil nil))");
    let (slot_mine, slot_other) = (vm.slot("quit-test-mine"), vm.slot("quit-test-other"));
    let (mine, other) = (vm.var(slot_mine), vm.var(slot_other));
    { let mut cx = Leaf::new(&mut vm); cx.issue_requit(mine); cx.issue_requit(other); }
    for call in ["(romacs--call-process-quit)", "(romacs--call-process-quit 1)", "(romacs--call-process-quit 2)",
                 "(romacs--call-process-quit (cons nil nil))", "(romacs--call-process-quit (cons (car quit-test-mine) (cdr quit-test-mine)))"] {
        eval(&mut vm, &format!("(defmacro m () {call})"));
        assert_eq!(vm.eval_source("(eval '(if nil (m) 'else) t)").unwrap().display().unwrap(), "else", "{call}");
    }
    // The VM's own list, which no Lisp name reaches, handed in.
    let quits = vm.slot("#:vm2-call-process-quits");
    vm.declare_special_raw("quit-test-quits", Value::reference(quits + 1, 7));
    let outstanding = "(length (symbol-value quit-test-quits))";
    assert_eq!(vm.eval_source(outstanding).unwrap().display().unwrap(), "2", "no forged call took a token");
    assert_eq!(vm.eval_source("(condition-case nil (romacs--call-process-quit quit-test-mine) (quit 'quit))").unwrap().display().unwrap(), "quit");
    vm.mutator.quit_unwinding = false;
    assert_eq!(vm.eval_source(outstanding).unwrap().display().unwrap(), "1", "the quit took its own token, and only it");
    eval(&mut vm, "(romacs--call-process-retire quit-test-other)");
    assert_eq!(vm.eval_source(outstanding).unwrap().display().unwrap(), "0", "a retired token is gone");
}
