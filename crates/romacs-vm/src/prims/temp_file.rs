//! File creation and name retries run as one worker job. After creation
//! starts a user quit waits for the name to reach the caller. A terminal
//! stop can abandon a running job and leave the new file behind.
//! The turn builds the Lisp name and calls `write-region`.
//! A world build, an isolate or a call that cannot park creates in place.
use super::file_error::errno;
use super::filename::utf8_file_names;
use super::filesave::TEMP_LETTERS;
use super::{Fault, Leaf, Next, Step, Value};
use crate::host;
use std::io;

/// gnulib `gen_tempname`'s attempts: 62 to the power 3.
const ATTEMPTS: u32 = 238_328;

/// What DIR-FLAG asks to create.
#[derive(Clone, Copy)]
enum Kind {
    File,
    Directory,
    Name,
}

impl Kind {
    fn of(dir_flag: Value) -> Self {
        if dir_flag == Value::NIL {
            Kind::File
        } else if dir_flag.integer_value() == Some(0) {
            Kind::Name
        } else {
            Kind::Directory
        }
    }

    fn operation(self) -> &'static str {
        match self {
            Kind::File => "Creating file with prefix",
            Kind::Directory => "Creating directory with prefix",
            Kind::Name => "Creating file name with prefix",
        }
    }

    /// PATH created, or for a name only, found missing.
    fn make(self, path: &str) -> io::Result<()> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        match self {
            Kind::File => host::open_output(
                path,
                host::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600),
            )
            .map(drop),
            Kind::Directory => host::create_dir(path, 0o700),
            Kind::Name => match host::symlink_metadata(path) {
                Ok(_) => Err(host::c_error(libc::EEXIST)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            },
        }
    }
}

/// gnulib `gen_tempname`'s six random filename characters, from the
/// kernel's entropy as gnulib draws them (getrandom), read through the host
/// boundary.
fn letters() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    host::random_source()?.read_exact(&mut bytes)?;
    let mut bits = u64::from_le_bytes(bytes);
    Ok((0..6)
        .map(|_| {
            let c = TEMP_LETTERS[(bits % 62) as usize];
            bits /= 62;
            c as char
        })
        .collect())
}

/// HEAD, six letters, TAIL, made as KIND, drawing again on EEXIST.
fn create(head: &str, tail: &str, kind: Kind) -> io::Result<String> {
    let mut attempt = 0;
    loop {
        let path = format!("{head}{}{tail}", letters()?);
        attempt += 1;
        match kind.make(&path) {
            Ok(()) => return Ok(path),
            Err(e) if host::c_number(&e) == Some(libc::EEXIST) && attempt < ATTEMPTS => {}
            Err(e) => return Err(e),
        }
    }
}

/// A creation's outcome, plain data: None when its worker failed.
pub(crate) struct Created {
    kind: Kind,
    made: Option<io::Result<String>>,
}

impl Created {
    pub(crate) fn failed() -> Self {
        Self {
            kind: Kind::File,
            made: None,
        }
    }

    /// The name, or its file error. ARGS: PREFIX, SUFFIX, TEXT.
    pub(crate) fn resume(self, cx: &mut Leaf<'_>, args: &[Value]) -> Next {
        let [prefix, suffix, text] = args[..3] else {
            unreachable!()
        };
        let path = match self.made {
            Some(Ok(path)) => path,
            Some(Err(e)) => return Err(errno(cx, self.kind.operation(), &[prefix], &e)),
            None => {
                return Err(Fault::Error(
                    "Creating temporary file: the worker failed".into(),
                ));
            }
        };
        let multibyte =
            cx.string_view(prefix)?.is_multibyte() || cx.string_view(suffix)?.is_multibyte();
        let file = cx.make_string(path.into_bytes(), multibyte);
        if cx
            .string_view(text)
            .is_ok_and(|view| !view.bytes().is_empty())
        {
            let write = cx.intern("write-region");
            // Deliver the press held during creation after the caller
            // gets its name. The call's activation unwinds the binding
            // on both success and error.
            let flag = cx.known_symbol(crate::Known::QuitFlag);
            if cx.known_value(crate::Known::QuitFlag)? == Some(Value::TRUE) {
                cx.bind_for_step(flag, Value::NIL)?;
            }
            return Ok(Step::Call {
                f: write,
                args: vec![text, Value::NIL, file],
                then: super::RETURN_SAVED,
                saved: vec![file],
            });
        }
        Ok(Step::Done(file))
    }
}

/// ARGS: PREFIX, SUFFIX, TEXT; all checked before anything is created.
pub(super) fn make_temp(cx: &mut Leaf<'_>, args: [Value; 3], dir_flag: Value) -> Next {
    let (head, tail) = (cx.string_text(args[0])?, cx.string_text(args[1])?);
    utf8_file_names(cx, "filesave")?;
    let kind = Kind::of(dir_flag);
    if cx.can_park_file_io() {
        return cx.temp_file_job(
            move |stop| {
                #[cfg(all(test, unix))]
                super::directory::wait_tests::hold(
                    std::path::Path::new(&head)
                        .parent()
                        .unwrap_or(std::path::Path::new("")),
                    stop,
                );
                #[cfg(not(all(test, unix)))]
                let _ = stop;
                Created {
                    kind,
                    made: Some(create(&head, &tail, kind)),
                }
            },
            &[args[0], args[1], args[2], dir_flag],
        );
    }
    Created {
        kind,
        made: Some(create(&head, &tail, kind)),
    }
    .resume(cx, &args)
}

#[cfg(all(test, unix))]
mod tests {
    //! A held creation parks its turn; a peer runs and the heap moves; a
    //! press waits for the committed create and is taken after it.
    use super::super::directory::wait_tests::{appears, text, vm};
    use romacs_core::{Step, TurnId, Wait, Woke};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// TMP marked for holding, with the empty directory TMP/held.
    fn held(tmp: &Path) -> String {
        std::fs::write(tmp.join("test-hold"), "").unwrap();
        std::fs::create_dir(tmp.join("held")).unwrap();
        format!("{:?}", format!("{}/held/t-", tmp.display()))
    }

    fn parked(vm: &mut crate::Vm, id: TurnId, form: &str, tmp: &Path) -> Step {
        let step = vm.run_turn(id, form).unwrap();
        assert!(
            matches!(step, Step::Waiting(Wait::Poll { .. })),
            "the create ran in place: {step:?}"
        );
        appears(&tmp.join("held.holding"));
        step
    }

    fn entries(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    /// Resume ID until it ends, collecting between wakes.
    fn resumed(vm: &mut crate::Vm, id: TurnId, mut step: Step) {
        while let Step::Waiting(Wait::Poll { fds, .. }) = &step {
            let woke =
                crate::subprocess::poll(fds, Some(std::time::Duration::from_secs(10))).unwrap();
            text(vm, "(garbage-collect)");
            step = vm.resume_turn(id, Woke::Polled(woke)).unwrap();
        }
        assert_eq!(step, Step::Done);
        assert!(vm.temp_file_jobs.is_empty(), "no residual ticket");
    }

    #[test]
    fn a_held_create_parks_and_writes_its_text_after_a_peer_and_a_collection() {
        let tmp = tempfile::TempDir::new().unwrap();
        let prefix = held(tmp.path());
        let mut vm = vm();
        let form = format!(
            "(setq r (make-temp-file-internal (concat {prefix}) nil (concat \".t\" \"xt\") (make-string 3 ?x)))"
        );
        let step = parked(&mut vm, TurnId(1), &form, tmp.path());
        assert_eq!(
            vm.run_turn(TurnId(2), "(setq peer (+ 1 2))").unwrap(),
            Step::Done,
            "a peer ran"
        );
        assert_eq!(
            text(&mut vm, "(progn (garbage-collect) (list peer (boundp 'r)))"),
            "(3 nil)"
        );
        assert_eq!(
            entries(&tmp.path().join("held")),
            0,
            "nothing created while held"
        );
        std::fs::write(tmp.path().join("release"), "").unwrap();
        resumed(&mut vm, TurnId(1), step);
        let name = text(&mut vm, "r");
        let file = name.trim_matches('"');
        let extension = std::path::Path::new(file).extension();
        assert!(file.starts_with(prefix.trim_matches('"')) && extension == Some(std::ffi::OsStr::new("txt")));
        assert_eq!(file.len(), prefix.len() - 2 + 6 + 4);
        assert_eq!(std::fs::read(file).unwrap(), b"xxx");
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_press_waits_for_the_committed_directory_and_quits_after() {
        let tmp = tempfile::TempDir::new().unwrap();
        let prefix = held(tmp.path());
        let mut vm = vm();
        let form = format!("(setq q (condition-case nil (progn (setq made (make-temp-file-internal {prefix} t \"\" nil))
                                                                (dotimes (_ 100000) (ignore)) 'ran)
                                       (quit 'quit)))");
        parked(&mut vm, TurnId(1), &form, tmp.path());
        let step = vm.resume_turn(TurnId(1), Woke::Quit).unwrap();
        assert!(
            matches!(step, Step::Waiting(Wait::Poll { .. })),
            "a press gave up the create: {step:?}"
        );
        std::fs::write(tmp.path().join("release"), "").unwrap();
        resumed(&mut vm, TurnId(1), step);
        assert_eq!(
            text(&mut vm, "(list q (file-directory-p made))"),
            "(quit t)"
        );
        assert_eq!(
            entries(&tmp.path().join("held")),
            1,
            "exactly the one directory"
        );
    }

    #[test]
    fn rejections_create_nothing_and_name_only_creates_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let prefix = held(tmp.path());
        std::fs::write(tmp.path().join("release"), "").unwrap();
        let mut vm = vm();
        assert_eq!(
            text(
                &mut vm,
                &format!(
                    "(condition-case e (make-temp-file-internal {prefix} nil 'x \"text\") (error (car e)))"
                )
            ),
            "wrong-type-argument"
        );
        let missing = format!("{:?}", format!("{}/held/none/t-", tmp.path().display()));
        let step = vm.run_turn(TurnId(1), &format!("(setq e (condition-case e (make-temp-file-internal {missing} nil \"\" \"text\") (error e)))")).unwrap();
        resumed(&mut vm, TurnId(1), step);
        assert_eq!(
            text(&mut vm, "(list (car e) (nth 1 e))"),
            "(file-missing \"Creating file with prefix\")"
        );
        let step = vm
            .run_turn(
                TurnId(2),
                &format!("(setq n (make-temp-file-internal {prefix} 0 \"\" nil))"),
            )
            .unwrap();
        resumed(&mut vm, TurnId(2), step);
        assert_eq!(
            text(
                &mut vm,
                &format!(
                    "(list (equal (substring n 0 (length {prefix})) {prefix}) (file-exists-p n))"
                )
            ),
            "(t nil)"
        );
        assert_eq!(entries(&tmp.path().join("held")), 0, "nothing created");
    }

    /// TMP/NAME, an empty directory, as a Lisp prefix inside it.
    fn under(tmp: &Path, name: &str) -> String {
        std::fs::create_dir(tmp.join(name)).unwrap();
        format!("{:?}", format!("{}/{name}/t-", tmp.display()))
    }

    #[test]
    fn a_create_queued_behind_a_held_one_quits_alone_and_never_runs() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (first, queued, plain) = (
            held(tmp.path()),
            under(tmp.path(), "held2"),
            under(tmp.path(), "plain"),
        );
        let mut vm = vm();
        let step = parked(
            &mut vm,
            TurnId(1),
            &format!("(setq a (make-temp-file-internal {first} nil \"\" nil))"),
            tmp.path(),
        );
        let form = format!(
            "(setq b (condition-case nil (make-temp-file-internal {queued} nil \"\" nil) (quit 'quit)))"
        );
        let behind = vm.run_turn(TurnId(2), &form).unwrap();
        assert!(
            matches!(behind, Step::Waiting(Wait::Poll { .. })),
            "the queued create ran in place: {behind:?}"
        );
        assert_eq!(
            vm.resume_turn(TurnId(2), Woke::Quit).unwrap(),
            Step::Done,
            "a queued create quits"
        );
        assert_eq!(text(&mut vm, "b"), "quit");
        std::fs::write(tmp.path().join("release"), "").unwrap();
        resumed(&mut vm, TurnId(1), step);
        assert_eq!(
            text(&mut vm, "(file-regular-p a)"),
            "t",
            "the quit was turn 2's alone"
        );
        // The one worker takes jobs in order: once a later one answers, the
        // given-up job has been skipped.
        let step = vm
            .run_turn(
                TurnId(3),
                &format!("(setq c (make-temp-file-internal {plain} nil \"\" nil))"),
            )
            .unwrap();
        resumed(&mut vm, TurnId(3), step);
        assert_eq!(text(&mut vm, "(file-regular-p c)"), "t");
        assert!(
            !tmp.path().join("held2.holding").exists(),
            "the given-up job started"
        );
        assert_eq!(
            entries(&tmp.path().join("held2")),
            0,
            "the given-up job created a file"
        );
    }

    #[test]
    fn a_held_name_only_create_quits() {
        let tmp = tempfile::TempDir::new().unwrap();
        let prefix = held(tmp.path());
        let mut vm = vm();
        let form = format!(
            "(setq q (condition-case nil (make-temp-file-internal {prefix} 0 \"\" nil) (quit 'quit)))"
        );
        parked(&mut vm, TurnId(1), &form, tmp.path());
        assert_eq!(
            vm.resume_turn(TurnId(1), Woke::Quit).unwrap(),
            Step::Done,
            "a name-only create commits nothing"
        );
        assert_eq!(text(&mut vm, "q"), "quit");
        appears(&tmp.path().join("held.stopped"));
        assert!(vm.temp_file_jobs.is_empty(), "no residual ticket");
        assert_eq!(entries(&tmp.path().join("held")), 0);
    }

    #[test]
    fn a_press_during_a_held_file_with_text_writes_it_once_then_quits() {
        let tmp = tempfile::TempDir::new().unwrap();
        let prefix = held(tmp.path());
        let mut vm = vm();
        let form = format!("(setq q (condition-case nil (progn (setq made (make-temp-file-internal {prefix} nil \"\" \"abc\"))
                                                                (dotimes (_ 100000) (ignore)) 'ran)
                                       (quit 'quit)))");
        parked(&mut vm, TurnId(1), &form, tmp.path());
        let step = vm.resume_turn(TurnId(1), Woke::Quit).unwrap();
        assert!(
            matches!(step, Step::Waiting(Wait::Poll { .. })),
            "a press gave up the committed create: {step:?}"
        );
        std::fs::write(tmp.path().join("release"), "").unwrap();
        resumed(&mut vm, TurnId(1), step);
        assert_eq!(
            text(&mut vm, "(list q (stringp made))"),
            "(quit t)",
            "the name came back before the quit"
        );
        let made = text(&mut vm, "made");
        assert_eq!(std::fs::read(made.trim_matches('"')).unwrap(), b"abc");
        assert_eq!(entries(&tmp.path().join("held")), 1, "exactly the one file");
    }
}
