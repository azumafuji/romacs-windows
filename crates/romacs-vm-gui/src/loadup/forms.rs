//! Find top-level forms and literal load sites without evaluating any Lisp.
use super::{Site, Span};

pub(super) fn scan_forms(source: &str, collect_loads: bool) -> Result<(Vec<Span>, Vec<Site>), String> {
    let bytes = source.as_bytes();
    let mut spans = vec![];
    let mut sites = vec![];
    let mut depth = 0usize;
    let mut start = (0, 1);
    let mut line = 1;
    let mut i = 0;
    let mut at_token_start = true;
    while i < bytes.len() {
        let byte = bytes[i];
        let offset = i;
        i += 1;
        at_token_start = match byte {
            b'\n' => { line += 1; true }
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' { i += 1; }
                at_token_start
            }
            b'"' => {
                if depth == 0 { return Err(format!("loadup.el line {line}: top-level string")); }
                i = after_string(bytes, i, &mut line);
                true
            }
            b'?' if at_token_start => { i = after_character(source, i, &mut line); false }
            b'\\' => { i += 1; false }
            b'(' => {
                if depth == 0 { start = (offset, line); }
                depth += 1;
                if collect_loads && let Some(name) = load_name(&source[i..], line)? {
                    sites.push(Site { index: sites.len() + 1, name, line, form: spans.len(), byte: offset });
                }
                true
            }
            b')' => {
                depth = depth.checked_sub(1).ok_or_else(|| format!("loadup.el line {line}: unbalanced )"))?;
                if depth == 0 { spans.push((start.0, i, start.1)); }
                true
            }
            b' ' | b'\t' | b'\r' | b'\x0c' | b'\'' | b'`' | b',' | b'#' => true,
            _ if depth == 0 => return Err(format!("loadup.el line {line}: top-level atom")),
            _ => false,
        };
    }
    if depth != 0 { return Err("loadup.el: unbalanced (".into()); }
    Ok((spans, sites))
}

fn load_name(rest: &str, line: usize) -> Result<Option<String>, String> {
    let Some(arg) = rest.strip_prefix("load").filter(|s| s.starts_with(|c: char| c.is_ascii_whitespace())) else {
        return Ok(None);
    };
    let name = arg.trim_start().strip_prefix('"').and_then(|a| a.split_once('"'))
        .ok_or_else(|| format!("loadup.el line {line}: load site without a literal file name"))?;
    Ok(Some(name.0.to_owned()))
}

fn after_string(bytes: &[u8], mut i: usize, line: &mut usize) -> usize {
    while i < bytes.len() && bytes[i] != b'"' {
        if bytes[i] == b'\\' { i += 1; }
        if bytes.get(i) == Some(&b'\n') { *line += 1; }
        i += 1;
    }
    i + 1
}

fn after_character(source: &str, mut i: usize, line: &mut usize) -> usize {
    let bytes = source.as_bytes();
    while bytes.get(i) == Some(&b'\\') {
        i += 1;
        if bytes.get(i) == Some(&b'^') {
            i += 1;
        } else if bytes.get(i).is_some_and(|c| b"CMSHsA".contains(c)) && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
        } else {
            break;
        }
    }
    if let Some(ch) = source[i..].chars().next() {
        if ch == '\n' { *line += 1; }
        i += ch.len_utf8();
    }
    i
}
