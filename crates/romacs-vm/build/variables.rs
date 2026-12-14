//! Source locations of the variables declared in Rust, for Lisp navigation.
use super::{Path, PathBuf, Token, fs, tokens, write_if_changed};
use std::fmt::Write as _;

/// Keep the first site per name, including the literal for navigation when
/// the source has moved since the build.
pub(crate) fn generate_variable_sites(root: &Path, out: &Path, files: &[PathBuf]) {
    let mut seen = std::collections::HashSet::new();
    let mut rows = String::from("pub(crate) static VARIABLE_SITES: &[(&str, &str, u32, &str)] = &[\n");
    for path in files {
        if path.file_name().unwrap().to_string_lossy().contains("test") { continue; }
        let src = fs::read_to_string(path).unwrap();
        if !src.contains("CVariable") && !src.contains("declare_special_raw") { continue; }
        let relative = format!("crates/romacs-vm/{}", path.strip_prefix(root).unwrap().display());
        let all = tokens(path, &src);
        visit_names(&production_tokens(&all), |name, line| {
            if seen.insert(name.to_owned()) {
                let literal = format!("{name:?}");
                let _ = writeln!(rows, "    ({name:?}, {relative:?}, {line}, {literal:?}),");
            }
        });
    }
    rows.push_str("];\n");
    write_if_changed(&out.join("variable_sites.rs"), &rows);
}

fn production_tokens<'a>(mut tokens: &'a [Token<'a>]) -> Vec<&'a Token<'a>> {
    let mut kept = Vec::new();
    while let Some((token, rest)) = tokens.split_first() {
        let attr = |pattern: &[&str]| rest.iter().take(pattern.len()).map(|t| t.text).eq(pattern.iter().copied());
        if token.text == "#" && (attr(&["[", "test", "]"]) || attr(&["[", "cfg", "(", "test", ")", "]"])) {
            tokens = &rest[item_len(rest)..];
        } else {
            kept.push(token);
            tokens = rest;
        }
    }
    kept
}

/// Through the semicolon or matching brace of a test item and its attributes.
fn item_len(tokens: &[Token]) -> usize {
    let mut depth = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" => depth += 1,
            "}" if depth == 1 => return i + 1,
            ")" | "]" | "}" => depth -= 1,
            ";" if depth == 0 => return i + 1,
            _ => {}
        }
    }
    tokens.len()
}

/// A `CVariable` row or `declare_special_raw` call. A loop over tuples declares
/// the first element of each tuple, even if later fields are also strings.
fn visit_names(toks: &[&Token], mut add: impl FnMut(&str, usize)) {
    let text = |i: usize| toks.get(i).map_or("", |t| t.text);
    for (i, token) in toks.iter().enumerate() {
        let arg = match token.text {
            "CVariable" if (text(i + 1), text(i + 2), text(i + 3)) == ("{", "name", ":") => i + 4,
            "declare_special_raw" if text(i + 1) == "(" => i + 2,
            _ => continue,
        };
        if let Some(t) = toks.get(arg) && let Some(name) = &t.string {
            add(name, t.line);
        } else if token.text == "declare_special_raw"
            && let Some((open, tuples)) = loop_list(toks, i, text(arg))
        {
            let mut depth = 0;
            for (j, t) in toks.iter().enumerate().skip(open) {
                match t.text {
                    "[" | "(" => depth += 1,
                    "]" | ")" => { depth -= 1; if depth == 0 { break; } }
                    _ => {}
                }
                let first = if tuples { depth == 2 && text(j - 1) == "(" } else { depth == 1 };
                if first && let Some(name) = &t.string { add(name, t.line); }
            }
        }
    }
}

/// Find the array in a preceding for loop, following an upper-case name
/// to the initializer of a const or static declared in the same file.
fn loop_list(toks: &[&Token], call: usize, var: &str) -> Option<(usize, bool)> {
    let text = |i: usize| toks.get(i).map_or("", |t| t.text);
    let head = (0..call).rev().find(|&j| text(j) == "for"
        && (text(j + 1) == var || (text(j + 1) == "(" && text(j + 2) == var)))?;
    let after = (head..call).find(|&j| text(j) == "in")? + 1;
    let open = match text(after) {
        "[" => after,
        name if name.starts_with(char::is_uppercase) => {
            let decl = (0..toks.len()).find(|&i| matches!(text(i), "const" | "static") && text(i + 1) == name)?;
            let init = (decl..toks.len()).find(|&i| text(i) == "=")?;
            (init..toks.len()).find(|&i| text(i) == "[")?
        }
        _ => return None,
    };
    Some((open, text(head + 1) == "("))
}
