//! What a child is given: its environment by Lisp's precedence and
//! Windows's comparison, the plain names a working directory takes, and the
//! program and line each kind of program gets.
use super::*;

fn block(entries: &[&str]) -> Vec<String> {
    let entries: Vec<Vec<u8>> = entries.iter().map(|e| e.as_bytes().to_vec()).collect();
    let units = environment(&entries).unwrap();
    String::from_utf16(&units).unwrap().split('\0').filter(|e| !e.is_empty()).map(str::to_owned).collect()
}

#[test]
fn a_names_first_entry_wins_whatever_its_case() {
    let got = block(&["PATH=C:\\first", "Path=C:\\old", "romacs_x=1", "ROMACS_X=2", "=C:=C:\\here", "Empty=", "LONE"]);
    assert_eq!(got, ["=C:=C:\\here", "Empty=", "PATH=C:\\first", "romacs_x=1"]);
}

#[test]
fn an_empty_environment_is_two_nuls() {
    assert_eq!(environment(&[]).unwrap(), [0, 0]);
    assert!(environment(&[b"A=\0".to_vec()]).is_err(), "NUL is refused");
}

#[test]
fn a_plain_name_is_given_only_where_it_names_the_same_file() {
    let plain_text = |name: &str| plain(name.as_bytes()).map(|units| String::from_utf16(&units).unwrap());
    assert_eq!(plain_text("c:/Users/x/工作 dir").as_deref(), Some("C:\\Users\\x\\工作 dir"));
    assert_eq!(plain_text("//server/share/dir").as_deref(), Some("\\\\server\\share\\dir"));
    assert_eq!(plain_text("c:/dir/trailing./x"), None);
    assert_eq!(plain_text("c:/dir/nul/x"), None);
    assert_eq!(plain_text("c:/dir/file:stream"), None);
    assert_eq!(plain_text(&format!("c:/{}", "a".repeat(300))), None);
}

#[test]
fn each_kind_of_program_gets_its_own_line() {
    let text = |units: &[u16]| String::from_utf16(units.strip_suffix(&[0]).unwrap_or(units)).unwrap();
    let run = |name: &str, verbatim: bool| {
        let (application, line) = command(name.as_bytes(), plain(name.as_bytes()).unwrap(), &[b"/c".map(u16::from).to_vec(), "echo \"a b\"".encode_utf16().collect()], verbatim).unwrap();
        (text(&application), text(&line))
    };
    // A batch file, whatever case its suffix has: this system's cmd.exe, by std's rule.
    for name in ["c:/x/run.BAT", "c:/x/run.cmd"] {
        let (application, line) = run(name, false);
        assert!(application.to_ascii_lowercase().ends_with("\\system32\\cmd.exe"), "{application}");
        assert!(line.starts_with("cmd.exe /e:ON /v:OFF /d /c \"\"C:\\x\\run."), "{line}");
    }
    // A shell Lisp names: its command verbatim; the same program not named, by the C runtime's rule.
    assert_eq!(run("c:/Windows/System32/CMD.EXE", true).1, r#""C:\Windows\System32\CMD.EXE" /s /c "echo "a b"""#);
    assert_eq!(run("c:/Windows/System32/CMD.EXE", false).1, r#""C:\Windows\System32\CMD.EXE" /c "echo \"a b\"""#);
    assert_eq!(run("c:/x/cmdline.exe", false).0, "C:\\x\\cmdline.exe");
    // A shell given more than a switch and a command: each argument whole, never joined into one line.
    let (_, line) = command(b"c:/Windows/System32/CMD.EXE", plain(b"c:/Windows/System32/CMD.EXE").unwrap(),
                            &[b"/c".map(u16::from).to_vec(), "dir".encode_utf16().collect(), r"C:\Program Files".encode_utf16().collect(), Vec::new()], true).unwrap();
    assert_eq!(text(&line), r#""C:\Windows\System32\CMD.EXE" /c dir "C:\Program Files" """#);
}
