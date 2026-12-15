//! A command line for `CreateProcessW`, by one of three rules, as the
//! program reads its line:
//! - a program that splits it as the Microsoft C runtime does: std's
//!   `Command`'s rule (`command_line`);
//! - a batch file, which cmd.exe reads: std's rule for one (`batch_line`,
//!   `BatBadBut`), refusing what it cannot carry;
//! - a shell Lisp names (`w32-system-shells`) given a switch and one
//!   command: that command verbatim, as the user wrote it (`verbatim_line`).
use std::io;

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;

/// ARG appended to LINE: quoted when it is empty or holds a space or a tab;
/// a run of backslashes doubled only before a quote it escapes or the
/// closing quote; a quote escaped. NUL is refused: no line can hold it.
fn append_arg(line: &mut Vec<u16>, arg: &[u16]) -> io::Result<()> {
    if arg.contains(&0) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "an argument holds NUL")); }
    let quoted = arg.is_empty() || arg.iter().any(|&unit| unit == SPACE || unit == TAB);
    if quoted { line.push(QUOTE); }
    let mut backslashes = 0;
    for &unit in arg {
        if unit == BACKSLASH {
            backslashes += 1;
        } else {
            if unit == QUOTE { line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1)); }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quoted {
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
    Ok(())
}

/// PROGRAM, always quoted (one holding a quote or NUL is refused, as std
/// refuses it), then ARGS, NUL-terminated.
pub(super) fn command_line(program: &[u16], args: &[Vec<u16>]) -> io::Result<Vec<u16>> {
    if program.contains(&QUOTE) || program.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a program name holds a quote or NUL"));
    }
    let mut line = Vec::with_capacity(program.len() + 3 + args.iter().map(|arg| arg.len() + 3).sum::<usize>());
    line.push(QUOTE);
    line.extend_from_slice(program);
    line.push(QUOTE);
    for arg in args {
        line.push(SPACE);
        append_arg(&mut line, arg)?;
    }
    line.push(0);
    Ok(line)
}

/// A batch file SCRIPT (its plain name) with ARGS, as std runs one: through
/// `cmd.exe /e:ON /v:OFF /d /c` (no `AutoRun`, no delayed expansion), the
/// script quoted, each argument by `batch_arg`. A name holding a quote or
/// ending in a backslash, and an argument holding CR, LF or NUL, which
/// would cut the line short, are refused.
pub(super) fn batch_line(script: &[u16], args: &[Vec<u16>]) -> io::Result<Vec<u16>> {
    if script.contains(&QUOTE) || script.last() == Some(&BACKSLASH) || script.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a batch file's name holds a quote or ends in a backslash"));
    }
    let mut line: Vec<u16> = "cmd.exe /e:ON /v:OFF /d /c \"\"".encode_utf16().collect();
    line.extend_from_slice(script);
    line.push(QUOTE);
    for arg in args {
        if arg.iter().any(|&unit| unit == u16::from(b'\r') || unit == u16::from(b'\n') || unit == 0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a batch file's argument holds a line break or NUL"));
        }
        line.push(SPACE);
        batch_arg(&mut line, arg);
    }
    line.extend([QUOTE, 0]);
    Ok(line)
}

/// ARG appended as std appends a batch file's argument: quoted when empty,
/// ending in a backslash, or holding any ASCII character but a letter, a
/// digit or one of `#$*+-./:?@\_`, or a control character; a quote doubled,
/// the backslashes before it doubled; `%` written `%%cd:~,%`, which cmd
/// expands to nothing, so no `%VAR%` in it is expanded.
fn batch_arg(line: &mut Vec<u16>, arg: &[u16]) {
    // By character, as std reads it: a lone surrogate decides nothing.
    let special = |c: char| (c.is_ascii() && !(c.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(c))) || c.is_control();
    let quoted = arg.is_empty() || arg.last() == Some(&BACKSLASH)
        || char::decode_utf16(arg.iter().copied()).filter_map(Result::ok).any(special);
    if quoted { line.push(QUOTE); }
    let mut backslashes = 0;
    for &unit in arg {
        if unit == BACKSLASH {
            backslashes += 1;
        } else {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                line.push(QUOTE);
            } else if unit == u16::from(b'%') {
                line.extend("%%cd:~,".encode_utf16());
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quoted {
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
}

/// PROGRAM, a shell, quoted, then its SWITCH (`shell-command-switch`) and
/// COMMAND as the shell's user wrote them: `"PROGRAM" /s SWITCH "COMMAND"`,
/// `/s` making cmd strip exactly the outer quotes. A line break, which ends
/// cmd's line and would drop the rest of the command, and NUL are refused.
pub(super) fn verbatim_line(program: &[u16], switch: &[u16], command: &[u16]) -> io::Result<Vec<u16>> {
    if program.contains(&QUOTE) || program.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a program name holds a quote or NUL"));
    }
    if switch.iter().chain(command).any(|&unit| unit == u16::from(b'\r') || unit == u16::from(b'\n') || unit == 0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a shell's command holds a line break or NUL: cmd runs one line"));
    }
    let mut line = vec![QUOTE];
    line.extend_from_slice(program);
    line.push(QUOTE);
    line.extend(" /s ".encode_utf16());
    line.extend_from_slice(switch);
    line.extend([SPACE, QUOTE]);
    line.extend_from_slice(command);
    line.extend([QUOTE, 0]);
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::{batch_line, command_line, verbatim_line};

    fn line(args: &[&str]) -> String {
        let args: Vec<Vec<u16>> = args.iter().map(|arg| arg.encode_utf16().collect()).collect();
        let units = command_line(&"C:\\p q\\x.exe".encode_utf16().collect::<Vec<_>>(), &args).unwrap();
        String::from_utf16(&units[..units.len() - 1]).unwrap()
    }

    #[test]
    fn arguments_are_quoted_as_the_c_runtime_splits_them() {
        assert_eq!(line(&[]), r#""C:\p q\x.exe""#);
        assert_eq!(line(&["", "a b", "\t"]), r#""C:\p q\x.exe" "" "a b" "	""#);
        assert_eq!(line(&[r#"a"b"#, r"a\b", r#"a\"b"#, r"tail\\", r"sp ace\"]), r#""C:\p q\x.exe" a\"b a\b a\\\"b tail\\ "sp ace\\""#);
        assert_eq!(line(&["& | < > ^ %PATH% !x!", "值 ✓"]), r#""C:\p q\x.exe" "& | < > ^ %PATH% !x!" "值 ✓""#);
    }

    #[test]
    fn nul_and_a_quoted_program_are_refused() {
        assert!(command_line(&[u16::from(b'"')], &[]).is_err());
        assert!(command_line(&[u16::from(b'x')], &[vec![u16::from(b'a'), 0]]).is_err());
    }

    fn text(units: &[u16]) -> String { String::from_utf16(&units[..units.len() - 1]).unwrap() }
    fn wide(args: &[&str]) -> Vec<Vec<u16>> { args.iter().map(|arg| arg.encode_utf16().collect()).collect() }

    #[test]
    fn a_batch_file_gets_std_s_line() {
        let script: Vec<u16> = r"C:\p q\run.bat".encode_utf16().collect();
        assert_eq!(text(&batch_line(&script, &[]).unwrap()), r#"cmd.exe /e:ON /v:OFF /d /c ""C:\p q\run.bat"""#);
        let line = batch_line(&script, &wide(&["plain", "", "a b", "say \"hi\"", "%PATH%", "x&y|z", r"tail\", "值"])).unwrap();
        assert_eq!(text(&line), r#"cmd.exe /e:ON /v:OFF /d /c ""C:\p q\run.bat" plain "" "a b" "say ""hi""" "%%cd:~,%PATH%%cd:~,%" "x&y|z" "tail\\" 值""#);
        assert!(batch_line(&script, &wide(&["a\nb"])).is_err());
        assert!(batch_line(&script, &wide(&["a\rb"])).is_err());
        assert!(batch_line(&r"C:\x\".encode_utf16().collect::<Vec<_>>(), &[]).is_err());
    }

    #[test]
    fn a_shell_s_command_is_one_verbatim_line() {
        let cmd: Vec<u16> = r"C:\Windows\system32\cmd.exe".encode_utf16().collect();
        let line = |switch: &str, command: &str| verbatim_line(&cmd, &wide(&[switch])[0], &wide(&[command])[0]).map(|l| text(&l));
        assert_eq!(line("/c", r#""C:\Program Files\x.exe" "a b" & echo %PATH% ^| more"#).unwrap(),
                   r#""C:\Windows\system32\cmd.exe" /s /c ""C:\Program Files\x.exe" "a b" & echo %PATH% ^| more""#);
        assert_eq!(line("/d /c", "echo a").unwrap(), r#""C:\Windows\system32\cmd.exe" /s /d /c "echo a""#);
        assert!(line("/c", "one\ntwo").is_err());
    }
}
