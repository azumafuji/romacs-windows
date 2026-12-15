//! What a child is given: its environment by Lisp's precedence and
//! Windows's comparison, the plain names a working directory takes, and the
//! programs refused until their own rules come.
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
fn batch_files_and_cmd_are_refused_until_their_own_rules_come() {
    let wide = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
    for program in ["C:\\x\\run.BAT", "C:\\x\\run.cmd", "C:\\Windows\\System32\\CMD.EXE"] {
        assert!(refuse_interpreters(&wide(program)).is_err(), "{program}");
    }
    assert!(refuse_interpreters(&wide("C:\\x\\cmdline.exe")).is_ok());
}
