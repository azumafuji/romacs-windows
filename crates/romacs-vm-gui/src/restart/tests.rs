use super::*;

fn example() -> Json {
    json!({"server": "s", "image": "/i/a.image", "keep": "/r/a.image", "record": "/r/a.json",
           "old": {"pid": 7, "exe": "/old/romacs-vm-gui", "flags": ["--loadup"]},
           "target": {"exe": "/new/romacs-vm-gui", "flags": ["--loadup"], "set": {"ROMACS_RUNTIME_ROOT": "/new"},
                      "unset": ["ROMACS_LISP_DIR"]},
           "deadlines": {"ready": 5}})
}

#[test]
fn a_plan_reads_its_sides_and_deadlines() {
    let plan = plan(&example()).unwrap();
    assert_eq!(plan.old_pid, 7);
    assert_eq!(plan.target.set, [("ROMACS_RUNTIME_ROOT".to_owned(), "/new".to_owned())]);
    assert_eq!(plan.target.unset, ["ROMACS_LISP_DIR"]);
    assert_eq!(plan.old.exe, Path::new("/old/romacs-vm-gui"));
    assert_eq!((plan.ready, plan.start), (Duration::from_secs(5), Duration::from_mins(3)));
    let mut bad = example();
    bad["old"]["pid"] = json!(null);
    assert!(super::plan(&bad).is_err());
}

#[test]
fn a_session_is_up_when_it_is_the_build_with_a_window_and_its_init_and_no_failed_restore() {
    let exe = std::env::current_exe().unwrap();
    let side = Side { exe: exe.clone(), flags: vec![], set: vec![], unset: vec![] };
    let up = json!({"exe": exe, "window": true, "init": true, "restore": "done"});
    assert_eq!(missing(&up, &side), None);
    let other = Side { exe: PathBuf::from("/nonexistent/romacs-vm-gui"), ..side.clone() };
    assert!(missing(&up, &other).unwrap().starts_with("identity"));
    let mut no_window = up.clone();
    no_window["window"] = json!(false);
    assert!(missing(&no_window, &side).unwrap().starts_with("window"));
    let mut pending = up.clone();
    // A restore going on: up, it goes on behind the progress bar.
    pending["restore"] = json!("running");
    assert_eq!(missing(&pending, &side), None);
    let mut failed = up;
    failed["restore"] = json!("failed");
    failed["restoreError"] = json!("Not a usable session image");
    assert_eq!(missing(&failed, &side).unwrap(), "restore: failed: Not a usable session image");
}

#[test]
fn what_up_waits_for_is_noted_each_time_it_changes() {
    let exe = std::env::current_exe().unwrap();
    let side = Side { exe: exe.clone(), flags: vec![], set: vec![], unset: vec![] };
    let answer = |health: Json| Ok((0, format!("{:?}", health.to_string())));
    let up = json!({"pid": 9, "exe": exe, "window": true, "init": true, "restore": "running"});
    let quick = Duration::from_millis(50);
    let mut no_init = up.clone();
    no_init["init"] = json!(false);
    let answers: Vec<(Answer, Duration)> = vec![
        (Err("no answer within 30s".into()), Duration::from_secs(30)),
        (Ok((1, "no server listens".into())), quick),
        (Ok((1, "no server listens".into())), quick),
        (answer(json!({"pid": 9, "exe": exe, "window": false})), quick),
        (answer(no_init.clone()), quick),
        (answer(no_init), Duration::from_millis(1500)),
        (answer(up.clone()), Duration::from_millis(1500)),
        (answer(up.clone()), Duration::from_millis(2500)),
        (answer(up.clone()), quick),
    ];
    let mut notes: Vec<String> = vec![];
    for (answer, took) in answers {
        let (health, why) = assess(answer, took, &side);
        match why {
            Some(why) if new_reason(notes.last().map(String::as_str), &why) => notes.push(why),
            Some(_) => {}
            None => assert_eq!(health.unwrap()["pid"], json!(9), "an up answer is the session's"),
        }
    }
    let kinds: Vec<&str> = notes.iter().map(|n| n.split_once(':').unwrap().0).collect();
    assert_eq!(kinds, ["no answer", "client", "window", "init", "answer"]);
    assert_eq!(notes[4], "answer: slower than 1 s: 1.5 s");
    let slow = waiting(&notes[4], Duration::from_millis(1500), Some(up.clone()));
    assert_eq!((slow["health"]["restore"].as_str(), slow["took"].as_f64()), (Some("running"), Some(1.5)), "a slow answer says what it answered");
    assert!(waiting("no answer: no answer within 30s", Duration::from_secs(30), None).get("health").is_none());
}

/// A failed target's inspect reply, read: a fresh one names its stack;
/// a busy one says its snapshot is older; none says why.
#[test]
fn an_inspection_says_what_the_target_ran() {
    let fresh = r#"{"v":1,"status":"ok","generation":7,"age_ms":3,"snapshot":{"frames":[{"fn":"romacs-agent--drain","args":"x"},{"fn":{"type":"function"}},{"fn":"timer-event-handler"}],"depth":3}}"#;
    let said = inspection(&format!("{fresh}\n"));
    assert_eq!(said["status"], "ok");
    assert_eq!((said["generation"].as_u64(), said["age_ms"].as_u64(), said["depth"].as_u64()), (Some(7), Some(3), Some(3)));
    assert_eq!(said["frames"], json!(["romacs-agent--drain", "<function>", "timer-event-handler"]));
    let busy = r#"{"v":1,"status":"busy","detail":"no safe point","generation":2,"age_ms":290000,"snapshot":{"frames":[{"fn":"string-match"}],"depth":1}}"#;
    let said = inspection(busy);
    assert_eq!((said["status"].as_str(), said["age_ms"].as_u64()), (Some("busy"), Some(290_000)), "a busy reply's snapshot is an older one");
    let deep = json!({"status": "ok", "snapshot": {"frames": vec![json!({"fn": "f"}); 40]}}).to_string();
    assert_eq!(inspection(&deep)["frames"].as_array().unwrap().len(), INSPECT_FRAMES);
    assert!(inspection("romacs-mcp: Connection refused").get("error").is_some());
}

/// A reply past a pipe's 64 KiB comes back whole and at once: the
/// child's output is read while it runs, not once it ends.
#[test]
fn a_large_reply_is_read_while_the_client_writes_it() {
    let mut command = std::process::Command::new("sh");
    command.args(["-c", r#"printf '{"v":1,"status":"ok","generation":1,"age_ms":0,"snapshot":{"depth":0,"frames":[],"pad":"'
                               head -c 72000 /dev/zero | tr '\0' a; printf '"}}\n'"#]);
    let begun = Instant::now();
    let (code, out) = run(command, Duration::from_secs(10)).unwrap();
    assert!(begun.elapsed() < Duration::from_secs(5), "took {:?}", begun.elapsed());
    assert_eq!(code, 0);
    assert!(out.len() > 72_000, "{} bytes", out.len());
    assert_eq!(inspection(&out)["status"], "ok");
}

/// A client that never answers is killed and reaped at its limit; one
/// whose descendant holds its streams open is done when it ends, its
/// output what it wrote by then.
#[test]
fn a_hung_client_is_killed_at_its_limit() {
    let mut hung = std::process::Command::new("sh");
    hung.args(["-c", "echo started; exec sleep 30"]);
    let begun = Instant::now();
    assert_eq!(run(hung, Duration::from_millis(300)), Err("no answer within 0s".into()));
    assert!(begun.elapsed() < Duration::from_secs(3), "took {:?}", begun.elapsed());
    let mut held = std::process::Command::new("sh");
    held.args(["-c", "sleep 3 & echo done"]);
    let begun = Instant::now();
    assert_eq!(run(held, Duration::from_secs(10)), Ok((0, "done\n".into())), "what it wrote, kept");
    assert!(begun.elapsed() < Duration::from_millis(200), "took {:?}", begun.elapsed());
}

/// macOS sockets need a larger send buffer to hold more than two turns.
#[cfg(target_os = "macos")]
fn roomy(writer: &std::os::unix::net::UnixStream) {
    rustix::net::sockopt::set_socket_send_buffer_size(writer, 256 << 10).unwrap();
}

#[cfg(target_os = "linux")]
fn roomy(_writer: &std::os::unix::net::UnixStream) {}

/// One turn reads a pipe's worth at most, however much more is there:
/// the other stream, the child's end and the deadline come round.
#[test]
fn a_turn_reads_a_pipes_worth_at_most() {
    use std::io::Write;
    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    writer.set_nonblocking(true).unwrap();
    roomy(&writer);
    let mut written = 0;
    while let Ok(n) = writer.write(&[b'y'; 4096]) { written += n; }
    assert!(written > 64 << 10, "only {written} bytes fit");
    let mut stream = Stream::new(reader).unwrap();
    assert_eq!(stream.take(TURN), TURN, "one turn");
    assert_eq!(stream.kept.len(), TURN);
    stream.take(TURN);
    assert_eq!(stream.kept.len(), (128 << 10).min(written));
    assert!(stream.open);
}

/// Once the child ended, all its stream holds is read, past a turn,
/// and nothing written after: a writer going on is not read to its end.
#[test]
fn an_ended_childs_stream_is_read_to_what_it_held() {
    use std::io::Write;
    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    writer.set_nonblocking(true).unwrap();
    roomy(&writer);
    let mut written = 0;
    while let Ok(n) = writer.write(&[b'y'; 4096]) { written += n; }
    assert!(written > 2 * TURN, "only {written} bytes fit");
    let mut stream = Stream::new(reader).unwrap();
    stream.finish();
    assert_eq!(stream.kept.len(), written, "all it held, past a turn");
    writer.write_all(b"after").unwrap();
    stream.kept.clear();
    stream.finish();
    assert_eq!(stream.kept, b"after");
}

/// The bytes a descendant writes after the count was read stay unread,
/// however soon after they come.
#[test]
fn an_ended_childs_stream_is_read_to_its_count_and_no_further() {
    use std::io::Write;
    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    writer.write_all(b"the reply").unwrap();
    writer.write_all(b"and more!").unwrap();
    let mut stream = Stream::new(reader).unwrap();
    stream.finish_to(9);
    assert_eq!(stream.kept, b"the reply");
    assert_eq!(stream.take(TURN), 9, "the later bytes left unread");
    assert_eq!(&stream.kept[9..], b"and more!");
}

/// A client's >3*TURN reply is read whole (enlarging the pipe on Linux when permitted).
#[test]
fn a_reply_queued_in_an_enlarged_pipe_is_read_whole() {
    let mut command = std::process::Command::new("python3");
    command.args(["-I", "-c", concat!(
        "import errno, fcntl, sys\n",
        "try:\n    fcntl.fcntl(1, 1031, 262144)\n",
        "except OSError as e:\n    if e.errno != errno.EPERM and sys.platform == 'linux': raise\n",
        "sys.stdout.buffer.write(b'a' * 196608 + b'END'); sys.stdout.buffer.flush()",
    )]);
    let (code, out) = run(command, Duration::from_secs(10)).unwrap();
    assert_eq!((code, out.len(), out.ends_with("aEND")), (0, 196_611, true));
}

/// A client writing without end meets its deadline all the same; a
/// descendant writing without end after the client ended is not read
/// to its end.
#[test]
fn endless_output_keeps_no_deadline_or_end_waiting() {
    let mut endless = std::process::Command::new("sh");
    endless.args(["-c", "exec yes"]);
    let begun = Instant::now();
    assert_eq!(run(endless, Duration::from_millis(150)), Err("no answer within 0s".into()));
    assert!(begun.elapsed() < Duration::from_millis(500), "took {:?}", begun.elapsed());
    let mut writing = std::process::Command::new("sh");
    writing.args(["-c", "yes >&2 & echo done"]);
    let begun = Instant::now();
    let (code, out) = run(writing, Duration::from_secs(10)).unwrap();
    assert!(begun.elapsed() < Duration::from_millis(200), "took {:?}", begun.elapsed());
    assert_eq!(code, 0);
    assert!(out.starts_with("done\n"), "{:?}", &out[..out.len().min(20)]);
}

/// A reply is kept whole and private, over a link without following it.
#[test]
fn a_reply_is_kept_private_and_whole() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("romacs-restart-keep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (keep, target) = (dir.join("r1.inspect.json"), dir.join("elsewhere"));
    std::fs::write(&target, "untouched").unwrap();
    std::os::unix::fs::symlink(&target, &keep).unwrap();
    std::os::unix::fs::symlink(&target, keep.with_extension("json.tmp")).unwrap();
    keep_private(&keep, "{\"v\":1}\n").unwrap();
    assert_eq!(std::fs::read_to_string(&keep).unwrap(), "{\"v\":1}\n");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched", "no link followed");
    assert_eq!(std::fs::symlink_metadata(&keep).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!keep.with_extension("json.tmp").exists());
    assert!(keep_private(&dir.join("no/such/dir.json"), "x").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_server_is_found_by_its_name_and_image_alone() {
    assert_eq!(server_pid("no-such-server", "/no/such.image"), None);
}

#[test]
fn a_printed_lisp_string_reads_back() {
    assert_eq!(lisp_string(r#""{\"pid\":1,\"a\\\\b\":true}""#).as_deref(), Some(r#"{"pid":1,"a\\b":true}"#));
    assert_eq!(lisp_string("nil"), None);
}
