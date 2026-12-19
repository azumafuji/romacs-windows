//! A message's HTML as one hardened document for a browser view: `cid:`
//! media inlined as `data:` URIs, refresh/CSP metas, `<base>` and (unless
//! allowed) scripts stripped, and a strict Content-Security-Policy first.

use super::{part_mime_type, percent_decode};
use base64::Engine as _;
use mail_parser::{Message, MessageParser, MimeHeaders, PartType};
use std::collections::HashMap;

/// Largest single `cid:` part inlined, in decoded bytes.
const MAX_CID_PART_BYTES: usize = 8 << 20;
/// Largest sum of inlined `cid:` parts, in decoded bytes.
const MAX_CID_TOTAL_BYTES: usize = 16 << 20;
/// Largest total `data:` URI bytes inserted across all `cid:` replacements.
const MAX_CID_EXPANDED_BYTES: usize = 24 << 20;

/// What the rendered HTML may do.  `Default` is the safe policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HtmlPrivacyPolicy {
    /// Run the message's scripts (and inline SVG parts).
    pub allow_scripts: bool,
    /// Load remote images, styles, fonts and media (tracking pixels).
    pub allow_remote_media: bool,
    /// Forbid form submission.
    pub block_forms: bool,
}

impl Default for HtmlPrivacyPolicy {
    fn default() -> Self {
        Self {
            allow_scripts: false,
            allow_remote_media: false,
            block_forms: true,
        }
    }
}

/// The message's non-empty HTML parts.
pub(super) fn html_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = &'a str> {
    msg.html_bodies().filter_map(|part| match &part.body {
        PartType::Html(html) if !html.trim().is_empty() => Some(html.as_ref()),
        _ => None,
    })
}

/// The hardened HTML document of message `raw` under `policy`, or `None`
/// when it has no HTML part.
#[must_use]
pub fn extract_html_document(raw: &[u8], policy: HtmlPrivacyPolicy) -> Option<String> {
    let msg = MessageParser::default().parse(raw)?;
    let html = html_parts(&msg).collect::<Vec<_>>().join("\n");
    if html.is_empty() {
        return None;
    }
    let hardened = harden(&html, policy);
    let inlined = rewrite_cids(&hardened, &cid_media(&msg, policy));
    Some(inject_preamble(&inlined, &preamble(policy)))
}

/// `data:` URIs of the inline media parts, keyed by normalized Content-ID.
fn cid_media(msg: &Message<'_>, policy: HtmlPrivacyPolicy) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut total = 0;
    for part in &msg.parts {
        let Some(cid) = part.content_id().map(cid_key).filter(|c| !c.is_empty()) else {
            continue;
        };
        let mime = part_mime_type(part);
        let data = part.contents();
        let fits = data.len() <= MAX_CID_PART_BYTES && total + data.len() <= MAX_CID_TOTAL_BYTES;
        if fits && inline_media_allowed(&mime, policy) && !map.contains_key(&cid) {
            total += data.len();
            map.insert(cid, data_uri(&mime, data));
        }
    }
    map
}

fn inline_media_allowed(mime: &str, policy: HtmlPrivacyPolicy) -> bool {
    let Some((kind, sub)) = mime.split_once('/') else {
        return false;
    };
    let token = !sub.is_empty()
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'));
    let media = matches!(kind, "image" | "audio" | "video");
    token && media && (policy.allow_scripts || mime != "image/svg+xml")
}

fn data_uri(mime: &str, data: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    format!("data:{mime};base64,{b64}")
}

/// A Content-ID as looked up: trimmed, angle brackets dropped, lowercase.
fn cid_key(id: &str) -> String {
    let id = id.trim();
    let id = id.strip_prefix('<').unwrap_or(id);
    let id = id.strip_suffix('>').unwrap_or(id);
    id.trim().to_ascii_lowercase()
}

/// `html` with each `cid:` URL that opens an attribute value or `url(...)`
/// replaced by its part's `data:` URI; unknown ids and references past the
/// expansion budget are left for CSP to block.
fn rewrite_cids(html: &str, media: &HashMap<String, String>) -> String {
    rewrite_cids_capped(html, media, MAX_CID_EXPANDED_BYTES)
}

fn rewrite_cids_capped(html: &str, media: &HashMap<String, String>, max_inserted: usize) -> String {
    if media.is_empty() {
        return html.to_owned();
    }
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    let mut inserted = 0usize;
    for (pos, _) in lower.match_indices("cid:") {
        if pos < last || !opens_url(lower.as_bytes(), pos) {
            continue;
        }
        let end = url_end(lower.as_bytes(), pos + 4);
        if let Some(uri) = media.get(&cid_key(&percent_decode(&html[pos + 4..end]))) {
            if inserted.saturating_add(uri.len()) > max_inserted {
                continue;
            }
            inserted += uri.len();
            out.push_str(&html[last..pos]);
            out.push_str(uri);
            last = end;
        }
    }
    out.push_str(&html[last..]);
    out
}

/// Whether the text before `pos` opens a URL: a quote, `=` or `(`.
fn opens_url(bytes: &[u8], pos: usize) -> bool {
    bytes[..pos]
        .iter()
        .rev()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| matches!(b, b'"' | b'\'' | b'=' | b'('))
}

fn url_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|b| {
            b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'(' | b')' | b'<' | b'>')
        })
        .map_or(bytes.len(), |p| from + p)
}

/// `html` stripped, until nothing more strips, of `<base>`, every
/// `<meta>`, every `<link>` when remote media is blocked (prevents
/// preconnect/dns-prefetch leaks outside CSP), and unless allowed,
/// `<script>` blocks.
fn harden(html: &str, policy: HtmlPrivacyPolicy) -> String {
    let mut cur = html.to_owned();
    loop {
        let mut next = strip_tags(&strip_tags(&cur, "base", false), "meta", false);
        if !policy.allow_remote_media {
            next = strip_tags(&next, "link", false);
        }
        if !policy.allow_scripts {
            next = strip_tags(&next, "script", true);
        }
        if next == cur {
            return cur;
        }
        cur = next;
    }
}

/// `html` without each `<name ...>` tag, through its `</name ...>` (or
/// the end) when `block`.
fn strip_tags(html: &str, name: &str, block: bool) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(html.len());
    let (mut last, mut from) = (0, 0);
    while let Some(start) = find_tag(bytes, from, name) {
        let mut end = tag_end(bytes, start);
        if block {
            let close = format!("/{name}");
            end = find_tag(bytes, end, &close).map_or(bytes.len(), |c| tag_end(bytes, c));
        }
        from = end;
        out.push_str(&html[last..start]);
        last = end;
    }
    out.push_str(&html[last..]);
    out
}

/// Offset of the next `<name` at or after `from` that ends its tag name.
fn find_tag(lower: &[u8], from: usize, name: &str) -> Option<usize> {
    let pat = format!("<{name}");
    let mut at = from;
    while let Some(p) = memchr::memmem::find(&lower[at..], pat.as_bytes()) {
        let start = at + p;
        let after = lower.get(start + pat.len()).copied();
        if after.is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>')) {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

/// Offset just past the `>` closing the tag at `start`, following HTML5
/// attribute-value quoting (`=` starts a value; quotes inside attribute
/// names or unquoted values do not open a quoted value), or `bytes.len()`.
fn tag_end(bytes: &[u8], start: usize) -> usize {
    #[derive(Clone, Copy)]
    enum State {
        Name,
        AfterEq,
        Unquoted,
        Quoted(u8),
    }
    let mut state = State::Name;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        state = match (state, b) {
            (State::Quoted(q), c) if c == q => State::Name,
            (State::Quoted(q), _) => State::Quoted(q),
            (_, b'>') => return i + 1,
            (State::AfterEq, b'"' | b'\'') => State::Quoted(b),
            (State::Unquoted, c) if c.is_ascii_whitespace() => State::Name,
            (State::AfterEq, c) if !c.is_ascii_whitespace() => State::Unquoted,
            (State::Name, b'=') => State::AfterEq,
            (s, _) => s,
        };
    }
    bytes.len()
}

/// The Content-Security-Policy `policy` gives.
fn csp(policy: HtmlPrivacyPolicy) -> String {
    let remote = if policy.allow_remote_media {
        " https: http:"
    } else {
        ""
    };
    let script = if policy.allow_scripts {
        format!("'unsafe-inline' data:{remote}")
    } else {
        "'none'".to_owned()
    };
    let mut csp = format!(
        "default-src 'none'; object-src 'none'; frame-src 'none'; connect-src 'none'; \
         base-uri 'none'; img-src data:{remote}; style-src 'unsafe-inline' data:{remote}; \
         font-src data:{remote}; media-src data:{remote}; script-src {script}"
    );
    if policy.block_forms {
        csp.push_str("; form-action 'none'");
    }
    csp
}

fn preamble(policy: HtmlPrivacyPolicy) -> String {
    format!(
        "<meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
        csp(policy)
    )
}

/// `html` with `preamble` before any of its content, so a CSP in it covers
/// everything: after a leading plain `<!doctype ...>`, else first (a meta
/// first opens the head, later `<html>`/`<head>` tags merge into it), and a
/// fragment wrapped in a document.  Never "after `<head>`": a `<head>` in a
/// comment or attribute would put the policy in the body.
fn inject_preamble(html: &str, preamble: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let lead = lower.len()
        - lower
            .trim_start_matches(|c: char| c.is_ascii_whitespace())
            .len();
    let doctype_end = lower[lead..]
        .starts_with("<!doctype")
        .then(|| lower[lead..].find('>').map(|p| lead + p + 1))
        .flatten()
        .filter(|&end| !lower[lead..end].contains(['"', '\'']));
    if let Some(end) = doctype_end {
        return format!("{}{preamble}{}", &html[..end], &html[end..]);
    }
    let document = ["html", "head", "body"]
        .iter()
        .any(|t| find_tag(lower.as_bytes(), 0, t).is_some());
    if document {
        return format!("{preamble}{html}");
    }
    format!("<!doctype html><html><head>{preamble}</head><body>{html}</body></html>")
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRICT_CSP: &str = "default-src 'none'; object-src 'none'; frame-src 'none'; \
        connect-src 'none'; base-uri 'none'; img-src data:; style-src 'unsafe-inline' data:; \
        font-src data:; media-src data:; script-src 'none'; form-action 'none'";

    fn html_mail(html: &str) -> String {
        format!(
            "From: a@example.test\r\nSubject: s\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n"
        )
    }

    fn related_mail(html: &str, cid: &str, mime: &str, b64: &str) -> String {
        format!(
            "From: a@example.test\r\nSubject: s\r\n\
             Content-Type: multipart/related; boundary=\"r\"\r\n\r\n\
             --r\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n\
             --r\r\nContent-Type: {mime}\r\nContent-ID: {cid}\r\n\
             Content-Disposition: inline\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--r--\r\n"
        )
    }

    fn doc(raw: &str) -> String {
        extract_html_document(raw.as_bytes(), HtmlPrivacyPolicy::default()).expect("html document")
    }

    fn csp_of(out: &str) -> &str {
        let start = out
            .find("Content-Security-Policy\" content=\"")
            .expect("csp meta")
            + 34;
        let end = start + out[start..].find('"').expect("csp end");
        &out[start..end]
    }

    #[test]
    fn plain_only_message_has_no_html() {
        let raw = "From: a@example.test\r\nSubject: s\r\n\r\nJust text.\r\n";
        assert_eq!(
            extract_html_document(raw.as_bytes(), HtmlPrivacyPolicy::default()),
            None
        );
        assert_eq!(
            extract_html_document(b"", HtmlPrivacyPolicy::default()),
            None
        );
        assert_eq!(
            extract_html_document(html_mail("  ").as_bytes(), HtmlPrivacyPolicy::default()),
            None
        );
    }

    #[test]
    fn alternative_message_yields_its_html_part() {
        let raw = "From: a@example.test\r\nSubject: s\r\n\
                   Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
                   --b\r\nContent-Type: text/plain\r\n\r\nplain words\r\n\
                   --b\r\nContent-Type: text/html\r\n\r\n<p>rich <b>words</b></p>\r\n--b--\r\n";
        let out = doc(raw);
        assert!(out.contains("<p>rich <b>words</b></p>"));
        assert!(!out.contains("plain words"));
    }

    #[test]
    fn fragment_is_wrapped_with_strict_defaults() {
        let out = doc(&html_mail("<p>hi</p>"));
        assert!(out.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
        assert!(out.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
        assert!(
            out.contains("</head><body><p>hi</p>") && out.ends_with("</body></html>"),
            "{out}"
        );
        assert_eq!(csp_of(&out), STRICT_CSP);
    }

    #[test]
    fn document_gets_preamble_before_any_content() {
        let out = doc(&html_mail(
            "<!DOCTYPE html><html><head><title>t</title></head><body>x</body></html>",
        ));
        assert!(out.starts_with("<!DOCTYPE html><meta charset=\"utf-8\">"));
        let tricky = doc(&html_mail(
            "<!-- <head> --><html><body><img src=\"https://t.example/p\"></body></html>",
        ));
        assert!(tricky.starts_with("<meta charset=\"utf-8\">"));
        assert!(
            tricky.find("Content-Security-Policy").expect("csp")
                < tricky.find("<!--").expect("comment")
        );
    }

    #[test]
    fn quoted_doctype_falls_back_to_leading_preamble() {
        let out = doc(&html_mail(
            "<!DOCTYPE html \"a>b\"><html><body>x</body></html>",
        ));
        assert!(out.starts_with("<meta charset=\"utf-8\">"));
    }

    #[test]
    fn hostile_metas_base_and_scripts_are_stripped() {
        let html = "<html><head>\
            <META HTTP-EQUIV='Content-Security-Policy' CONTENT=\"default-src *\">\
            <meta\n  http-equiv=refresh content=\"0;url=https://evil.example/\">\
            <meta http-equiv=\"&#114;efresh\" content=\"0\">\
            <BASE href=\"https://evil.example/\"><base\nhref=x>\
            <ScRiPt src=\"https://evil.example/a.js\"></sCrIpT>\
            <script>alert(1)</script >\
            <meta name=\"viewport\" content=\"width=device-width\">\
            </head><body>kept<script>tail";
        let out = doc(&html_mail(html));
        let lower = out.to_ascii_lowercase();
        assert_eq!(
            lower.matches("http-equiv").count(),
            1,
            "only our CSP meta: {out}"
        );
        assert!(
            !lower.contains("refresh") && !lower.contains("<base") && !lower.contains("<script")
        );
        assert!(!lower.contains("evil.example") && !lower.contains("alert"));
        assert_eq!(
            lower.matches("<meta").count(),
            3,
            "only our preamble's metas: {out}"
        );
        assert!(out.contains("kept"));
    }

    #[test]
    fn stripping_repeats_until_no_tag_reforms() {
        let out = doc(&html_mail(
            "<p><me<base>ta http-equiv=refresh content=0><scr<script></script>ipt>x</p>",
        ));
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("refresh"), "{out}");
        assert!(!lower.contains("<script"), "{out}");
    }

    #[test]
    fn quotes_inside_attribute_names_hide_no_meta() {
        for html in [
            "<meta a\"b=\"x>\" http-equiv=refresh content=\"0;url=https://evil.example/\">",
            "<meta a\"><meta b=\"x\" c=\">\" http-equiv=refresh content=0>",
            "<meta a=foo=bar\"baz>",
            "<meta /=\"=\">\" http-equiv=refresh>",
        ] {
            let out = doc(&html_mail(&format!("<html><body>{html}<p>after</p>")));
            assert_eq!(
                out.to_ascii_lowercase().matches("<meta").count(),
                3,
                "{out}"
            );
            assert!(out.contains("<p>after</p>"), "{out}");
        }
    }

    #[test]
    fn scripts_survive_when_allowed() {
        let raw = html_mail("<p>x</p><script>run()</script>");
        let policy = HtmlPrivacyPolicy {
            allow_scripts: true,
            ..HtmlPrivacyPolicy::default()
        };
        let out = extract_html_document(raw.as_bytes(), policy).expect("doc");
        assert!(out.contains("<script>run()</script>"));
        assert!(csp_of(&out).contains("script-src 'unsafe-inline' data:; form-action 'none'"));
    }

    #[test]
    fn csp_follows_each_policy_flag() {
        let remote = HtmlPrivacyPolicy {
            allow_remote_media: true,
            ..HtmlPrivacyPolicy::default()
        };
        let r = csp(remote);
        assert!(
            r.contains("img-src data: https: http:; style-src 'unsafe-inline' data: https: http:")
        );
        assert!(r.contains("font-src data: https: http:; media-src data: https: http:"));
        assert!(r.contains("script-src 'none'"));
        let both = HtmlPrivacyPolicy {
            allow_scripts: true,
            ..remote
        };
        assert!(csp(both).contains("script-src 'unsafe-inline' data: https: http:"));
        let forms = HtmlPrivacyPolicy {
            block_forms: false,
            ..HtmlPrivacyPolicy::default()
        };
        assert!(!csp(forms).contains("form-action"));
        assert_eq!(csp(HtmlPrivacyPolicy::default()), STRICT_CSP);
    }

    #[test]
    fn cid_images_are_inlined_case_insensitively() {
        let html = "<img src=\"CID:Logo%40Example.Test\"><img src='cid:logo@example.test'>\
                    <div style=\"background: url(cid:logo@example.test)\"></div>\
                    <div style='background:url(\"cid:logo@example.test\")'></div>\
                    <img src=\"cid:missing@x\"><p>acid:logo@example.test</p>";
        let out = doc(&related_mail(
            html,
            "<LOGO@example.test>",
            "image/png",
            "iVBORw0K",
        ));
        assert_eq!(
            out.matches("data:image/png;base64,iVBORw0K").count(),
            4,
            "{out}"
        );
        assert!(out.contains("src=\"cid:missing@x\"") && out.contains("acid:logo@example.test"));
    }

    #[test]
    fn svg_cid_needs_scripts() {
        let raw = related_mail(
            "<img src=\"cid:pic\">",
            "<pic>",
            "image/svg+xml",
            "PHN2Zy8+",
        );
        assert!(doc(&raw).contains("src=\"cid:pic\""));
        let policy = HtmlPrivacyPolicy {
            allow_scripts: true,
            ..HtmlPrivacyPolicy::default()
        };
        let out = extract_html_document(raw.as_bytes(), policy).expect("doc");
        assert!(out.contains("data:image/svg+xml;base64,PHN2Zy8+"));
    }

    #[test]
    fn non_media_cid_parts_are_not_inlined() {
        let raw = related_mail(
            "<a href=\"cid:f\">f</a>",
            "<f>",
            "text/javascript",
            "YWxlcnQoMSk=",
        );
        assert!(doc(&raw).contains("href=\"cid:f\""));
    }

    #[test]
    fn percent_decode_keeps_bad_escapes() {
        assert_eq!(percent_decode("a%40b%zz%4"), "a@b%zz%4");
        assert_eq!(cid_key(" <A@B> "), "a@b");
    }

    #[test]
    fn link_hints_are_stripped_when_remote_media_blocked() {
        let html = "<html><head>\
            <link rel=\"preconnect\" href=\"https://track.example/\">\
            <LINK rel=dns-prefetch href=\"//track.example\">\
            <li<base>nk rel=\"preload\" href=\"https://track.example/a.css\">\
            </head><body>ok</body></html>";
        let blocked = doc(&html_mail(html));
        assert!(!blocked.to_ascii_lowercase().contains("<link"));
        assert!(!blocked.contains("track.example"));
        let allowed = extract_html_document(
            html_mail(html).as_bytes(),
            HtmlPrivacyPolicy {
                allow_remote_media: true,
                ..HtmlPrivacyPolicy::default()
            },
        )
        .expect("doc");
        assert!(allowed.contains("https://track.example/"));
    }

    #[test]
    fn cid_expansion_is_capped_across_repeated_references() {
        let mut media = HashMap::new();
        media.insert("big".to_owned(), "data:image/png;base64,AAAAAAAAAA".to_owned());
        let html = "<img src=\"cid:big\"><img src=\"cid:big\"><img src=\"cid:big\">";
        let out = rewrite_cids_capped(html, &media, 70);
        assert_eq!(out.matches("data:image/png;base64,AAAAAAAAAA").count(), 2);
        assert_eq!(out.matches("cid:big").count(), 1);
    }
}
