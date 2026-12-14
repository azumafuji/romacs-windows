//! Message-ID lists from raw `In-Reply-To` / `References` header text.
//!
//! Mailers put free text in these headers: `Name's message of "Wed, ..."`,
//! `<id> (message from Name <addr> on ...)`.  Splitting that on whitespace
//! makes ids out of words (`message`, `of`) and addresses shared by
//! thousands of messages, which threading then merges.  Only `<...>` ids
//! outside comments and quoted strings count here.

/// Message ids in a `References` value: every `<local@domain>` outside
/// comments and quoted strings.  A value with no brackets that is a single
/// `local@domain` token counts as that id.
#[must_use]
pub fn references(raw: &str) -> Vec<String> {
    let (ids, rest) = bracketed(raw);
    if ids.is_empty() { bare(&rest) } else { ids }
}

/// Message ids in an `In-Reply-To` value.  As notmuch reads it, every
/// `<...>` counts, prose around it (`<id>; from ...`, `Your message of
/// "..." <id>`) aside; but an address the prose names (`Name <addr>'s
/// message`, `Message from Name <addr> of "..." <id>`) is the parent's
/// author, not an id, though notmuch takes it as one.
#[must_use]
pub fn in_reply_to(raw: &str) -> Vec<String> {
    references(raw)
}

/// `ids` without those that are addresses of `addresses` (the message's
/// own From, To and Cc): there they name the parent's author, and as an
/// id they would merge every thread that author is quoted in.
#[must_use]
pub fn without_addresses(ids: Vec<String>, addresses: &[String]) -> Vec<String> {
    ids.into_iter().filter(|id| !addresses.iter().any(|a| a.eq_ignore_ascii_case(id))).collect()
}

/// Whether `token` can be a stored message id: `local@` with an optional
/// domain (some mailers leave it empty) and no blanks or delimiters.
#[must_use]
pub fn plausible(token: &str) -> bool {
    match token.split_once('@') {
        Some((local, _)) => {
            !local.is_empty() && !token.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '(' | ')'))
        }
        None => false,
    }
}

fn bare(rest: &str) -> Vec<String> {
    let token = rest.trim();
    let domain = token.split_once('@').is_some_and(|(_, d)| !d.is_empty());
    if domain && plausible(token) { vec![token.to_owned()] } else { Vec::new() }
}

/// The `<...>` ids of `raw` and the text outside them, comments and quoted
/// strings dropped.  A nested `<` restarts the id (`<<id>>`).  An address
/// prose names is no id: one a phrase owns (`<addr>'s`), or one after the
/// word `from` since the last id (`Message from Name <addr> of ...`).
fn bracketed(raw: &str) -> (Vec<String>, String) {
    let chars: Vec<char> = raw.chars().collect();
    let mut ids = Vec::new();
    let mut rest = String::new();
    let mut prose = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut id: Option<String> = None;
    for (i, &c) in chars.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if (quoted || depth > 0) && c == '\\' {
            escaped = true;
            continue;
        }
        if quoted {
            quoted = c != '"';
            prose.push(c);
            continue;
        }
        if depth > 0 {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            continue;
        }
        match (c, id.as_mut()) {
            ('>', Some(_)) => {
                let token = id.take().unwrap_or_default();
                let owned = matches!(chars.get(i + 1), Some('\'' | '\u{2019}'))
                    && matches!(chars.get(i + 2), Some('s' | 'S'));
                let named = prose.split(|c: char| !c.is_alphanumeric()).any(|w| w.eq_ignore_ascii_case("from"));
                if plausible(&token) && !owned && !named {
                    ids.push(token);
                }
                prose.clear();
            }
            ('<', Some(buf)) => buf.clear(),
            (c, Some(buf)) if !c.is_whitespace() => buf.push(c),
            ('<', None) => id = Some(String::new()),
            ('"', None) => quoted = true,
            ('(', None) => depth = 1,
            (_, Some(_)) | (',', None) => {}
            (c, None) => {
                rest.push(c);
                prose.push(c);
            }
        }
    }
    (ids, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_lists() {
        assert_eq!(references("<a@x.example.org> <b@y.example.org>"), ["a@x.example.org", "b@y.example.org"]);
        assert_eq!(references("<a@x.example.org>\r\n\t<b@y.example.org>"), ["a@x.example.org", "b@y.example.org"]);
        assert_eq!(in_reply_to(" <a@x.example.org> "), ["a@x.example.org"]);
        assert_eq!(in_reply_to("a@x.example.org"), ["a@x.example.org"]);
        assert_eq!(in_reply_to("<a@x.example.org>, <b@x.example.org>"), ["a@x.example.org", "b@x.example.org"]);
    }

    #[test]
    fn free_text_is_not_ids() {
        assert!(in_reply_to("Ann Example's message of \"Wed, 24 Jul 2024 19:45:23 +0300\"").is_empty());
        assert!(in_reply_to("Ann Example <ann@example.org>'s message of \"Wed, 24 Jul 2024\"").is_empty());
        assert!(in_reply_to("Ann Example <ann@example.org>’s message").is_empty());
        assert!(references("message of Wed").is_empty());
        assert_eq!(
            references("<a@x.example.org> (message from Ann Example <ann@example.org> on Tue,\r\n\t28 Nov 2017)"),
            ["a@x.example.org"]
        );
        assert_eq!(
            in_reply_to("<a@x.example.org> (Ann Example's message of \"Mon, 01 Apr 2019\")"),
            ["a@x.example.org"]
        );
        assert!(references("<no-at-sign> <>").is_empty());
    }

    #[test]
    fn ids_notmuch_keeps() {
        assert_eq!(in_reply_to("<a@x.example.org>; from Ann on Wed"), ["a@x.example.org"]);
        assert_eq!(
            in_reply_to("Message from Ann Example <ann@example.org>\r\n\tof \"Wed, 21 Mar 2007.\" <a@x.example.org>"),
            ["a@x.example.org"]
        );
        assert_eq!(
            in_reply_to("\"Message from Ann Example\" <ann@example.org> \"of Thu.\" <a@x.example.org>"),
            ["a@x.example.org"]
        );
        assert_eq!(in_reply_to("<a@x.example.org>, from <list@example.org>"), ["a@x.example.org"]);
        assert_eq!(in_reply_to("Your message of \"Wed, 24 Jul\" <a@x.example.org>"), ["a@x.example.org"]);
        assert_eq!(references("<local@> <b@y.example.org>"), ["local@", "b@y.example.org"]);
        assert_eq!(references("<<a@x.example.org>>"), ["a@x.example.org"]);
        assert!(in_reply_to("local@").is_empty());
        let to = vec!["ann@example.org".to_owned()];
        assert_eq!(
            without_addresses(in_reply_to("<a@x.example.org> <Ann@Example.org>"), &to),
            ["a@x.example.org"]
        );
    }

    #[test]
    fn plausible_ids() {
        assert!(plausible("a.b@x"));
        assert!(!plausible("message"));
        assert!(!plausible("@x"));
        assert!(plausible("a@"));
        assert!(!plausible("a@x\"y"));
    }
}
