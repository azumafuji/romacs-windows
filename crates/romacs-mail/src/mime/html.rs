//! Lightweight HTML-to-plain-text converter for indexing and `show`.

#[derive(Clone, Copy)]
enum SkipKind {
    Script,
    Style,
    Head,
}

impl SkipKind {
    const fn end_tag(self) -> &'static [u8] {
        match self {
            Self::Script => b"</script>",
            Self::Style => b"</style>",
            Self::Head => b"</head>",
        }
    }

    const fn eof_flag(self) -> u8 {
        match self {
            Self::Script => EofCache::NO_END_SCRIPT,
            Self::Style => EofCache::NO_END_STYLE,
            Self::Head => EofCache::NO_END_HEAD,
        }
    }
}

/// Per-delimiter EOF memoization: once a forward scan reaches EOF without a
/// match, any later scan from a further offset cannot match either.
#[derive(Default)]
struct EofCache(u8);

impl EofCache {
    const NO_GT: u8 = 1 << 0;
    const NO_COMMENT_END: u8 = 1 << 1;
    const NO_END_SCRIPT: u8 = 1 << 2;
    const NO_END_STYLE: u8 = 1 << 3;
    const NO_END_HEAD: u8 = 1 << 4;
    const NO_BODY: u8 = 1 << 5;

    fn find_gt(&mut self, rest: &[u8]) -> Option<usize> {
        if self.0 & Self::NO_GT != 0 {
            return None;
        }
        let found = memchr::memchr(b'>', rest);
        if found.is_none() {
            self.0 |= Self::NO_GT;
        }
        found
    }

    fn find_comment_end(&mut self, rest: &[u8]) -> Option<usize> {
        if self.0 & Self::NO_COMMENT_END != 0 {
            return None;
        }
        let found = find_subslice(rest, b"-->");
        if found.is_none() {
            self.0 |= Self::NO_COMMENT_END;
        }
        found
    }

    fn find_ci(&mut self, flag: u8, rest: &[u8], needle: &[u8]) -> Option<usize> {
        if self.0 & flag != 0 {
            return None;
        }
        let found = find_ascii_ci(rest, needle);
        if found.is_none() {
            self.0 |= flag;
        }
        found
    }
}

/// Convert an HTML document or fragment to readable plain text.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut skip_until: Option<SkipKind> = None;
    let mut eof = EofCache::default();

    while i < bytes.len() {
        if let Some(kind) = skip_until {
            i = advance_skip(bytes, i, kind, &mut eof);
            skip_until = None;
            continue;
        }
        match bytes[i] {
            b'<' => {
                let (next_i, skip) = handle_tag(html, i, &mut out, &mut eof);
                i = next_i;
                skip_until = skip;
            }
            b'&' => {
                let (next_i, decoded) = decode_entity(html, i);
                out.push_str(&decoded);
                i = next_i;
            }
            _ => {
                let ch = html[i..].chars().next().unwrap_or(' ');
                out.push(if ch == '\r' { ' ' } else { ch });
                i += ch.len_utf8();
            }
        }
    }
    collapse_whitespace(&out)
}

fn advance_skip(bytes: &[u8], i: usize, kind: SkipKind, eof: &mut EofCache) -> usize {
    let end_tag = kind.end_tag();
    if let Some(pos) = eof.find_ci(kind.eof_flag(), &bytes[i..], end_tag) {
        return i + pos + end_tag.len();
    }
    // Recover from unclosed <head> if <body> appears; otherwise stop skipping
    // rather than dropping the rest of the message.
    if matches!(kind, SkipKind::Head)
        && let Some(pos) = eof.find_ci(EofCache::NO_BODY, &bytes[i..], b"<body")
    {
        return i + pos;
    }
    i
}

fn handle_tag(
    html: &str,
    start: usize,
    out: &mut String,
    eof: &mut EofCache,
) -> (usize, Option<SkipKind>) {
    let bytes = html.as_bytes();
    if bytes[start..].starts_with(b"<!--") {
        let next = eof
            .find_comment_end(&bytes[start + 4..])
            .map_or(start + 4, |p| start + 4 + p + 3);
        return (next, None);
    }
    let Some(first_after) = bytes.get(start + 1).copied() else {
        out.push('<');
        return (start + 1, None);
    };
    // Bare `<` (e.g. `a < b`) is literal text, not an HTML tag.
    if !first_after.is_ascii_alphabetic() && first_after != b'/' && first_after != b'!' {
        out.push('<');
        return (start + 1, None);
    }
    let Some(rel_end) = eof.find_gt(&bytes[start + 1..]) else {
        out.push('<');
        return (start + 1, None);
    };
    let tag_inner = &html[start + 1..start + 1 + rel_end];
    let next = start + 2 + rel_end;
    let trimmed = tag_inner.trim();
    let closing = trimmed.starts_with('/');
    let self_closing = trimmed.ends_with('/');
    let name_part = trimmed.trim_start_matches('/');
    let name_end = name_part
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(name_part.len());
    let name = name_part[..name_end].to_ascii_lowercase();

    if !closing && !self_closing && let Some(kind) = skip_body_marker(&name) {
        return (next, Some(kind));
    }
    emit_tag_break(&name, closing, out);
    (next, None)
}

fn skip_body_marker(tag: &str) -> Option<SkipKind> {
    match tag {
        "script" => Some(SkipKind::Script),
        "style" => Some(SkipKind::Style),
        "head" => Some(SkipKind::Head),
        _ => None,
    }
}

fn emit_tag_break(tag: &str, closing: bool, out: &mut String) {
    match tag {
        "br" | "hr" | "tr" | "div" | "p" | "blockquote" | "pre"
        | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "section" | "article" => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        "li" if !closing => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("- ");
        }
        "td" | "th" if closing => out.push(' '),
        _ => {}
    }
}

fn decode_entity(html: &str, start: usize) -> (usize, String) {
    let rest = &html[start + 1..];
    let limit = rest.len().min(12);
    let Some(semi) = memchr::memchr(b';', &rest.as_bytes()[..limit]) else {
        return (start + 1, "&".into());
    };
    let entity = &rest[..semi];
    let next = start + 1 + semi + 1;
    let decoded = if let Some(num) = entity.strip_prefix('#') {
        decode_numeric_entity(num)
    } else {
        decode_named_entity(entity)
    };
    match decoded {
        Some(s) => (next, s),
        None => (start + 1, "&".into()),
    }
}

fn decode_numeric_entity(num: &str) -> Option<String> {
    let cp = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        num.parse::<u32>().ok()?
    };
    char::from_u32(cp).map(|c| c.to_string())
}

fn decode_named_entity(name: &str) -> Option<String> {
    let s = match name {
        "amp" => "&",
        "lt" | "lsaquo" => "<",
        "gt" | "rsaquo" => ">",
        "quot" | "ldquo" | "rdquo" | "bdquo" => "\"",
        "apos" | "rsquo" | "lsquo" | "sbquo" => "'",
        "nbsp" => " ",
        "shy" | "zwj" | "zwnj" => "",
        "mdash" => "--",
        "ndash" => "-",
        "hellip" => "...",
        "copy" => "(c)",
        "reg" => "(R)",
        "trade" => "(TM)",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        "deg" => "\u{00B0}",
        "plusmn" => "\u{00B1}",
        "times" => "x",
        "divide" => "/",
        "rarr" => "->",
        "larr" => "<-",
        "harr" => "<->",
        "bull" | "middot" => "*",
        "laquo" => "<<",
        "raquo" => ">>",
        "eacute" => "\u{00E9}",
        "egrave" => "\u{00E8}",
        "aacute" => "\u{00E1}",
        "oacute" => "\u{00F3}",
        "uacute" => "\u{00FA}",
        "auml" => "\u{00E4}",
        "ouml" => "\u{00F6}",
        "uuml" => "\u{00FC}",
        "ntilde" => "\u{00F1}",
        "ccedil" => "\u{00E7}",
        "szlig" => "\u{00DF}",
        _ => return None,
    };
    Some(s.into())
}

fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_lines = 0u8;
    for raw_line in text.split('\n') {
        let mut line = String::new();
        let mut prev_space = false;
        for ch in raw_line.chars() {
            if ch.is_whitespace() {
                if !prev_space && !line.is_empty() {
                    line.push(' ');
                    prev_space = true;
                }
            } else {
                line.push(ch);
                prev_space = false;
            }
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            if !out.is_empty() && blank_lines < 1 {
                out.push('\n');
                blank_lines += 1;
            }
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed);
            blank_lines = 0;
        }
    }
    out
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut offset = 0;
    while offset + needle.len() <= haystack.len() {
        let rel = memchr::memchr(first, &haystack[offset..haystack.len() - rest.len()])?;
        let pos = offset + rel;
        if &haystack[pos + 1..pos + needle.len()] == rest {
            return Some(pos);
        }
        offset = pos + 1;
    }
    None
}

fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let (lo, hi) = (first.to_ascii_lowercase(), first.to_ascii_uppercase());
    let mut offset = 0;
    while offset + needle.len() <= haystack.len() {
        let search = &haystack[offset..haystack.len() - rest.len()];
        let rel = if lo == hi {
            memchr::memchr(first, search)?
        } else {
            memchr::memchr2(lo, hi, search)?
        };
        let pos = offset + rel;
        if haystack[pos + 1..pos + needle.len()].eq_ignore_ascii_case(rest) {
            return Some(pos);
        }
        offset = pos + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_tags_comments_entities_and_skips_blocks() {
        let html = "<html><head><title>Ignored</title></head><body>\
            <!-- comment --><p>Hello &amp; <b>world</b></p>\
            <style>.a { color: red; }</style>\
            <script>alert('<p>no</p>');</script>\
            <ul><li>One</li><li>Two</li></ul></body></html>";
        assert_eq!(html_to_text(html), "Hello & world\n- One\n- Two");
    }

    #[test]
    fn recovers_from_unclosed_head_at_body_and_handles_adversarial_unclosed_inputs() {
        assert_eq!(html_to_text("<HEAD><title>x<body><p>Kept</p></body>"), "Kept\n");
        assert_eq!(html_to_text("<head>only text"), "only text");
        assert_eq!(html_to_text("<foo<bar<baz"), "<foo<bar<baz");
        assert_eq!(html_to_text("<!--a<!--b"), "a b".replace(' ', ""));
        assert_eq!(html_to_text("<script>a<script>b"), "a b".replace(' ', ""));
        assert_eq!(html_to_text("<style>x<style>y"), "x y".replace(' ', ""));

        // Large adversarial inputs must finish linearly and match exact semantics.
        let unclosed_tags = "<a".repeat(20_000);
        assert_eq!(html_to_text(&unclosed_tags), unclosed_tags);
        let unclosed_comments = "<!--x".repeat(20_000);
        assert_eq!(html_to_text(&unclosed_comments), "x".repeat(20_000));
        let unclosed_scripts = "<script>x".repeat(10_000);
        assert_eq!(html_to_text(&unclosed_scripts), "x".repeat(10_000));
        let unclosed_heads = "<head>x".repeat(10_000);
        assert_eq!(html_to_text(&unclosed_heads), "x".repeat(10_000));
    }
}
