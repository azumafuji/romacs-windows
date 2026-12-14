//! RFC 5322 + MIME parsing via `mail-parser`, plus lightweight HTML-to-text conversion.

pub mod hit;
pub mod html;
pub mod html_doc;
pub mod msgid;
pub mod snippet;

use crate::mime::html::html_to_text;
pub use crate::mime::html_doc::{HtmlPrivacyPolicy, extract_html_document};
use crate::model::{AttachmentMeta, MAX_FTS_BODY_BYTES};
use base64::Engine as _;
use mail_parser::{
    Address, DateTime, HeaderName, Message, MessageParser, MessagePart, MimeHeaders,
    PartType,
};

/// Minimal parsed fields needed during Maildir indexing.
#[derive(Debug, Clone, Default)]
pub struct ParsedForIndex {
    /// Normalized `Message-ID` (empty if absent; caller synthesizes fallback).
    pub message_id: String,
    /// `In-Reply-To` message IDs.
    pub in_reply_to: Vec<String>,
    /// `References` message IDs.
    pub references: Vec<String>,
    /// Unix timestamp in seconds, if `Date` parsed.
    pub date: Option<i64>,
    /// Decoded `From` header.
    pub from_addr: String,
    /// Short sender display name for `threads.authors`.
    pub from_name: String,
    /// Decoded `To` header.
    pub to_addr: String,
    /// Decoded `Cc` header.
    pub cc_addr: String,
    /// Decoded `Subject` header.
    pub subject: String,
    /// Extracted plain text body (capped at `MAX_FTS_BODY_BYTES`) for FTS5.
    pub body_text: String,
    /// True if any attachment part is present.
    pub has_attach: bool,
    /// True if encrypted (`multipart/encrypted` or PGP message).
    pub encrypted: bool,
    /// True if signed (`multipart/signed` or PGP clearsigned).
    pub signed: bool,
    /// Bitmask of `Authentication-Results` failures (`dkim`/`spf`/`dmarc=fail`).
    pub auth_fail: u8,
}

/// Full parsed content for `show` and `part`.
#[derive(Debug, Clone)]
pub struct ParsedForShow {
    /// Decoded body text (`multipart/alternative` prefers plain; `multipart/mixed` keeps HTML + plain parts).
    pub body: String,
    /// True if encrypted.
    pub encrypted: bool,
    /// True if signed.
    pub signed: bool,
    /// True if the message has a non-empty HTML part (`extract_html_document` yields it).
    pub has_html: bool,
    /// Attachment metadata list (1-based `part` matches `extract_part`).
    pub attachments: Vec<AttachmentMeta>,
}

/// Extracted attachment content for `part`.
#[derive(Debug, Clone)]
pub struct ExtractedPart {
    /// Attachment filename.
    pub name: String,
    /// Decoded raw bytes.
    pub data: Vec<u8>,
}

/// Extract a normalized lowercase email address from `"Name <addr>"` or `"addr"`.
#[must_use]
pub fn normalize_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let (Some(lt), Some(gt)) = (trimmed.rfind('<'), trimmed.rfind('>')) {
        if lt < gt { &trimmed[lt + 1..gt] } else { trimmed }
    } else {
        trimmed
    };
    let clean = candidate.trim().trim_matches('"').trim();
    if clean.contains('@') && !clean.contains(char::is_whitespace) {
        Some(clean.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parse an RFC 5322 message for indexing.
#[must_use]
pub fn parse_for_index(raw: &[u8]) -> ParsedForIndex {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return empty_index();
    };
    let message_id = msg.message_id().map(str::trim).unwrap_or_default().to_owned();
    let (in_reply_to, references) = thread_ids(&msg);
    let date = msg.date().map(DateTime::to_timestamp);
    let from_addr = format_address(msg.from());
    let from_name = extract_display_name(msg.from());
    let to_addr = format_address(msg.to());
    let cc_addr = format_address(msg.cc());
    let subject = repair_if_split_utf8(
        msg.subject().unwrap_or_default(),
        msg.header_raw(HeaderName::Subject),
    );
    let body_full = extract_body_text(&msg);
    let (encrypted, signed) = detect_crypto(&msg, &body_full);
    let has_attach = real_attachments(&msg).next().is_some();
    let body_text = truncate_utf8(body_full, MAX_FTS_BODY_BYTES);
    let auth_fail = extract_auth_fail(&msg);

    ParsedForIndex {
        message_id,
        in_reply_to,
        references,
        date,
        from_addr,
        from_name,
        to_addr,
        cc_addr,
        subject,
        body_text,
        has_attach,
        encrypted,
        signed,
        auth_fail,
    }
}

/// Parse an RFC 5322 message for `show`.
#[must_use]
pub fn parse_for_show(raw: &[u8]) -> ParsedForShow {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return ParsedForShow {
            body: String::new(),
            encrypted: false,
            signed: false,
            has_html: false,
            attachments: Vec::new(),
        };
    };
    let body = extract_body_text(&msg);
    let (encrypted, signed) = detect_crypto(&msg, &body);
    let attachments = real_attachments(&msg)
        .enumerate()
        .map(|(idx, part)| AttachmentMeta {
            part: idx + 1,
            name: attachment_name(part, idx + 1),
            mime_type: part_mime_type(part),
            size: part.contents().len(),
        })
        .collect();
    ParsedForShow {
        body,
        encrypted,
        signed,
        has_html: html_doc::html_parts(&msg).next().is_some(),
        attachments,
    }
}

/// Extract the decoded bytes of a 1-based attachment `part_no`.
#[must_use]
pub fn extract_part(raw: &[u8], part_no: usize) -> Option<ExtractedPart> {
    if part_no == 0 {
        return None;
    }
    let msg = MessageParser::default().parse(raw)?;
    let part = real_attachments(&msg).nth(part_no - 1)?;
    Some(ExtractedPart {
        name: attachment_name(part, part_no),
        data: part.contents().to_vec(),
    })
}

fn extract_auth_fail(msg: &Message<'_>) -> u8 {
    let mut flags = 0u8;
    for (name, val) in msg.headers_raw() {
        if !name.eq_ignore_ascii_case("authentication-results") {
            continue;
        }
        for tok in val
            .to_ascii_lowercase()
            .split(|c: char| c.is_whitespace() || matches!(c, ';' | '(' | ')' | ','))
        {
            match tok {
                "dkim=fail" => flags |= crate::spam::AUTH_FAIL_DKIM,
                "spf=fail" => flags |= crate::spam::AUTH_FAIL_SPF,
                "dmarc=fail" => flags |= crate::spam::AUTH_FAIL_DMARC,
                _ => {}
            }
        }
    }
    flags
}

fn extract_body_text(msg: &Message<'_>) -> String {
    let mut chunks = Vec::new();
    for part in msg.text_bodies() {
        let piece = match &part.body {
            PartType::Text(text) => text.as_ref().to_owned(),
            PartType::Html(html) => html_to_text(html.as_ref()),
            _ => continue,
        };
        if !piece.trim().is_empty() {
            chunks.push(piece);
        }
    }
    if chunks.is_empty() {
        for part in msg.html_bodies() {
            if let PartType::Html(html) = &part.body {
                let piece = html_to_text(html.as_ref());
                if !piece.trim().is_empty() {
                    chunks.push(piece);
                }
            }
        }
    }
    chunks.join("\n")
}

fn real_attachments<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = &'a MessagePart<'a>> {
    msg.attachments().filter(|part| {
        let mt = part_mime_type(part);
        !matches!(
            mt.as_str(),
            "application/pgp-signature"
                | "application/pgp-encrypted"
                | "application/pkcs7-signature"
        )
    })
}

fn detect_crypto(msg: &Message<'_>, body: &str) -> (bool, bool) {
    let mut encrypted = body.contains("-----BEGIN PGP MESSAGE-----");
    let mut signed = body.contains("-----BEGIN PGP SIGNED MESSAGE-----");
    for part in &msg.parts {
        let mt = part_mime_type(part);
        if mt == "multipart/encrypted" || mt == "application/pgp-encrypted" {
            encrypted = true;
        }
        if mt == "multipart/signed"
            || mt == "application/pgp-signature"
            || mt == "application/pkcs7-signature"
        {
            signed = true;
        }
    }
    (encrypted, signed)
}

fn part_mime_type(part: &MessagePart<'_>) -> String {
    let Some(ct) = part.content_type() else {
        return "application/octet-stream".into();
    };
    match ct.subtype() {
        Some(sub) => format!("{}/{}", ct.ctype().to_ascii_lowercase(), sub.to_ascii_lowercase()),
        None => ct.ctype().to_ascii_lowercase(),
    }
}

fn attachment_name(part: &MessagePart<'_>, part_no: usize) -> String {
    part.attachment_name()
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("attachment-{part_no}"), str::to_owned)
}

/// The snippet (`snippet::snippet`) of the message whose first bytes are
/// `head`; a cut multipart or encoded body still yields its first lines.
#[must_use]
pub fn parse_snippet(head: &[u8]) -> String {
    MessageParser::default()
        .parse(head)
        .map(|msg| snippet::snippet(&extract_body_text(&msg)))
        .unwrap_or_default()
}

/// The text of a message whose start is `head`: its plain parts, else
/// its HTML as text.
#[must_use]
pub fn parse_body(head: &[u8]) -> String {
    MessageParser::default().parse(head).map(|msg| extract_body_text(&msg)).unwrap_or_default()
}

/// `In-Reply-To` and `References` ids of `msg`, read from the raw text of
/// every such header (`msgid`), bytes that are not UTF-8 replaced.  Ids that
/// are the message's own From, To or Cc addresses are dropped.
fn thread_ids(msg: &Message<'_>) -> (Vec<String>, Vec<String>) {
    let raw = |name: HeaderName<'static>| {
        msg.headers()
            .iter()
            .filter(|h| h.name == name)
            .filter_map(|h| msg.raw_message.get(h.offset_start as usize..h.offset_end as usize))
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let addresses: Vec<String> = [msg.from(), msg.to(), msg.cc()]
        .into_iter()
        .flatten()
        .flat_map(Address::iter)
        .filter_map(|a| a.address().map(str::to_owned))
        .collect();
    (
        msgid::without_addresses(msgid::in_reply_to(&raw(HeaderName::InReplyTo)), &addresses),
        msgid::without_addresses(msgid::references(&raw(HeaderName::References)), &addresses),
    )
}

/// Thread ids from the header block at the start of `raw`, for re-reading
/// stored messages without parsing their bodies.
#[must_use]
pub fn parse_thread_ids(raw: &[u8]) -> (Vec<String>, Vec<String>) {
    MessageParser::default()
        .parse_headers(raw)
        .map_or_else(|| (Vec::new(), Vec::new()), |msg| thread_ids(&msg))
}

fn format_address(addr: Option<&Address<'_>>) -> String {
    let Some(addr) = addr else {
        return String::new();
    };
    let formatted: Vec<String> = addr
        .iter()
        .filter_map(|a| match (a.name(), a.address()) {
            (Some(name), Some(email)) if !name.is_empty() => Some(format!("{name} <{email}>")),
            (_, Some(email)) => Some(email.to_owned()),
            (Some(name), None) if !name.is_empty() => Some(name.to_owned()),
            _ => None,
        })
        .collect();
    formatted.join(", ")
}

fn extract_display_name(addr: Option<&Address<'_>>) -> String {
    let Some(first) = addr.and_then(Address::first) else {
        return "Unknown".into();
    };
    if let Some(name) = first.name().filter(|n| !n.trim().is_empty()) {
        return name.trim().to_owned();
    }
    if let Some(email) = first.address().filter(|e| !e.trim().is_empty()) {
        return email.split('@').next().unwrap_or(email).trim().to_owned();
    }
    "Unknown".into()
}

fn empty_index() -> ParsedForIndex {
    ParsedForIndex {
        message_id: String::new(),
        in_reply_to: Vec::new(),
        references: Vec::new(),
        date: None,
        from_addr: String::new(),
        from_name: "Unknown".into(),
        to_addr: String::new(),
        cc_addr: String::new(),
        subject: String::new(),
        body_text: String::new(),
        has_attach: false,
        encrypted: false,
        signed: false,
        auth_fail: 0,
    }
}

fn truncate_utf8(mut s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    s.truncate(idx);
    s
}

/// Repair adjacent `=?UTF-8?Q/B?...?=` encoded words that split a multibyte UTF-8 codepoint
/// (e.g. Greek subjects from older mailers); only runs when `mail-parser` emitted U+FFFD.
fn repair_if_split_utf8(decoded: &str, raw: Option<&str>) -> String {
    if !decoded.contains('\u{FFFD}') {
        return decoded.to_owned();
    }
    let Some(raw) = raw.filter(|r| r.contains("=?")) else {
        return decoded.to_owned();
    };
    let repaired = coalesce_utf8_rfc2047(raw);
    if repaired.contains('\u{FFFD}') {
        decoded.to_owned()
    } else {
        repaired
    }
}

fn coalesce_utf8_rfc2047(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_utf8: Vec<u8> = Vec::new();
    let mut rest = raw;

    while let Some(pos) = rest.find("=?") {
        let prefix = &rest[..pos];
        let only_ws = prefix.chars().all(char::is_whitespace);
        if let Some((bytes, consumed)) = decode_utf8_encoded_word(&rest[pos..]) {
            if !pending_utf8.is_empty() && !only_ws {
                out.push_str(&String::from_utf8_lossy(&pending_utf8));
                pending_utf8.clear();
                out.push_str(prefix);
            } else if pending_utf8.is_empty() {
                out.push_str(prefix);
            }
            pending_utf8.extend_from_slice(&bytes);
            rest = &rest[pos + consumed..];
        } else {
            flush_utf8(&mut pending_utf8, &mut out);
            out.push_str(prefix);
            out.push_str("=?");
            rest = &rest[pos + 2..];
        }
    }
    flush_utf8(&mut pending_utf8, &mut out);
    out.push_str(rest);
    out.trim().to_owned()
}

fn flush_utf8(pending: &mut Vec<u8>, out: &mut String) {
    if !pending.is_empty() {
        out.push_str(&String::from_utf8_lossy(pending));
        pending.clear();
    }
}

fn decode_utf8_encoded_word(s: &str) -> Option<(Vec<u8>, usize)> {
    let after = s.strip_prefix("=?")?;
    let q1 = after.find('?')?;
    let charset = after[..q1].split('*').next().unwrap_or("");
    if !charset.eq_ignore_ascii_case("utf-8") && !charset.eq_ignore_ascii_case("utf8") {
        return None;
    }
    let after_q1 = &after[q1 + 1..];
    let q2 = after_q1.find('?')?;
    let enc = &after_q1[..q2];
    let after_q2 = &after_q1[q2 + 1..];
    let end = after_q2.find("?=")?;
    let payload = &after_q2[..end];
    let bytes = match enc.to_ascii_uppercase().as_str() {
        "B" => base64::engine::general_purpose::STANDARD
            .decode(payload.as_bytes())
            .ok()?,
        "Q" => decode_q_word(payload.as_bytes()),
        _ => return None,
    };
    Some((bytes, 2 + q1 + 1 + q2 + 1 + end + 2))
}

fn decode_q_word(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'='
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Decode percent escapes in Content-IDs and notmuch tokens, keeping malformed escapes.
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
