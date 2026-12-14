//! Rust tokens needed for declaration and variable discovery. Borrow text
//! from the source file and decode only ordinary and raw string literals.
use super::{Path, primitive_error};

#[derive(Debug)]
pub(super) struct Token<'a> {
    pub text: &'a str,
    pub string: Option<String>,
    pub line: usize,
}

pub(super) fn tokens<'a>(path: &Path, mut source: &'a str) -> Vec<Token<'a>> {
    let mut result = Vec::new();
    let mut line = 1;
    while let Some(first) = source.chars().next() {
        let n = if first.is_ascii_whitespace() {
            first.len_utf8()
        } else if source.starts_with("//") {
            source.find('\n').unwrap_or(source.len())
        } else if source.starts_with("/*") {
            comment_len(source.as_bytes())
                .unwrap_or_else(|| primitive_error(path, line, "unterminated comment"))
        } else {
            let (n, string) = token(source, first)
                .unwrap_or_else(|message| primitive_error(path, line, message));
            result.push(Token { text: &source[..n], string, line });
            n
        };
        line += source[..n].bytes().filter(|&b| b == b'\n').count();
        source = &source[n..];
    }
    result
}

fn comment_len(bytes: &[u8]) -> Option<usize> {
    let (mut depth, mut pos) = (1, 2);
    while pos < bytes.len() {
        match &bytes[pos..] {
            [b'/', b'*', ..] => { depth += 1; pos += 2; }
            [b'*', b'/', ..] => {
                depth -= 1;
                pos += 2;
                if depth == 0 { return Some(pos); }
            }
            _ => pos += 1,
        }
    }
    None
}

fn token(s: &str, first: char) -> Result<(usize, Option<String>), &'static str> {
    let prefixed = matches!(first, 'b' | 'c');
    let body = &s[usize::from(prefixed)..];
    if let Some(raw) = body.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        if let Some(text) = raw[hashes..].strip_prefix('"') {
            let close = format!("\"{}", &raw[..hashes]);
            let end = text.find(&close).ok_or("unterminated raw string")?;
            let n = s.len() - text.len() + end + close.len();
            return Ok((n, (!prefixed).then(|| text[..end].to_owned())));
        }
    }
    if let Some(text) = body.strip_prefix('"') {
        let end = string_end(text).ok_or("unterminated string")?;
        let decoded = if prefixed { None } else {
            Some(decode(&text[..end]).ok_or("invalid string escape")?)
        };
        return Ok((s.len() - text.len() + end + 1, decoded));
    }
    // A lifetime like 'static is one token, distinct from a static item.
    let n = if let Some(tail) = s.strip_prefix("b'").or_else(|| s.strip_prefix('\'')) {
        s.len() - tail.len() + char_or_lifetime(tail)
    } else if first.is_alphabetic() || first == '_' {
        word_len(s)
    } else {
        first.len_utf8()
    };
    Ok((n, None))
}

fn word_len(s: &str) -> usize {
    s.find(|c: char| c != '_' && !c.is_alphanumeric()).unwrap_or(s.len())
}

fn char_or_lifetime(tail: &str) -> usize {
    let len = match tail.as_bytes() {
        [b'\\', b'u', b'{', ..] => tail.find('}').map_or(tail.len(), |i| i + 1),
        [b'\\', b'x', ..] => 4,
        [b'\\', ..] => 1 + tail[1..].chars().next().map_or(0, char::len_utf8),
        _ => tail.chars().next().map_or(0, char::len_utf8),
    };
    if tail.as_bytes().get(len) == Some(&b'\'') { len + 1 } else { word_len(tail) }
}

fn string_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some(i),
            '\\' => { chars.next()?; }
            _ => {}
        }
    }
    None
}

fn decode(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let escape = chars.next()?;
        if escape == '\n' || (escape == '\r' && chars.next()? == '\n') {
            chars = chars.as_str().trim_start().chars();
            continue;
        }
        out.push(match escape {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '0' => '\0',
            '\\' | '\'' | '"' => escape,
            'x' => {
                let b = chars.next()?.to_digit(16)? * 16 + chars.next()?.to_digit(16)?;
                if b > 127 { return None; }
                char::from_u32(b)?
            }
            'u' => unicode_escape(&mut chars)?,
            _ => return None,
        });
    }
    Some(out)
}

fn unicode_escape(chars: &mut std::str::Chars<'_>) -> Option<char> {
    let (digits, rest) = chars.as_str().strip_prefix('{')?.split_once('}')?;
    let digits = digits.replace('_', "");
    if digits.len() > 6 { return None; }
    *chars = rest.chars();
    char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
}

#[test]
fn literals_and_nested_comments_cannot_invent_declarations() {
    let source = r##"/* α /* defsubr! */ static */
        b'"' 'λ' '\u{27}' 'static r#"a"b"# br"static" cr"static"
        "n\x61\u{6d}e" // defsubr!
        defsubr!"##;
    let ts = tokens(Path::new("probe.rs"), source);
    assert_eq!(ts.iter().map(|t| t.text).collect::<Vec<_>>(), [
        "b'\"'", "'λ'", "'\\u{27}'", "'static", "r#\"a\"b\"#", "br\"static\"", "cr\"static\"",
        r#""n\x61\u{6d}e""#, "defsubr", "!",
    ]);
    let strings: Vec<_> = ts.iter().filter_map(|t| t.string.as_deref()).collect();
    assert_eq!(strings, ["a\"b", "name"]);
    assert_eq!(ts[8].line, 4);
}
