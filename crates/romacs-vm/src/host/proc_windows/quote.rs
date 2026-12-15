//! A command line for `CreateProcessW`, for programs that split it as the
//! Microsoft C runtime does: the rule std's `Command` follows for programs
//! that are no batch file. Batch files and cmd.exe read their line by other
//! rules, and are refused before a line is made (`spawn`).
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

#[cfg(test)]
mod tests {
    use super::command_line;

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
}
