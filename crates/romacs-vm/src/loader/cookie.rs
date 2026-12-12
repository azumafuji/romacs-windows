//! Source loads read bytes without a buffer, including during bootstrap.
//! Match the file header read by romacs-lexical-cookie in a Lisp buffer.

/// GNU `lread.c` `lisp_file_lexical_cookie`: only a first-line comment
/// (after an optional shebang) can select a dialect.
pub(super) fn lexical(source: &[u8]) -> Option<bool> {
    let mut lines = source.split(|&byte| byte == b'\n');
    let first = lines.next()?;
    let header = if first.starts_with(b"#!") { lines.next()? } else { first };
    let comment = header.strip_prefix(b";")?;
    let marker = |bytes: &[u8]| bytes.windows(3).position(|w| w == b"-*-");
    let fields = &comment[marker(comment)? + 3..];
    let fields = &fields[..marker(fields).unwrap_or(fields.len())];
    fields.split(|&byte| byte == b';').rev().find_map(|field| {
        let colon = field.iter().position(|&byte| byte == b':')?;
        (field[..colon].trim_ascii() == b"lexical-binding")
            .then(|| field[colon + 1..].trim_ascii() != b"nil")
    })
}

#[cfg(test)]
mod tests {
    use super::lexical;

    #[test]
    fn only_a_header_variable_selects_dynamic_binding() {
        assert_eq!(lexical(b"#!/bin/emacs\n;; -*- coding: utf-8; lexical-binding :\tnil; -*-"), Some(false));
        assert_eq!(lexical(b";; -*- lexical-binding: t -*-\n"), Some(true));
        assert_eq!(lexical(b";; -*- lexical-binding: nilpotent -*-"), Some(true));
        assert_eq!(lexical(b";; -*- other-lexical-binding: nil -*-"), None);
        assert_eq!(lexical(b";; -*- mode: lisp -*- lexical-binding: nil"), None);
        assert_eq!(lexical(b";; note\n;; -*- lexical-binding: nil -*-"), None);
        assert_eq!(lexical(b"\"-*- lexical-binding: nil -*-\""), None);
    }
}
