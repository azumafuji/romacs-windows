//! Buffer names, including raw bytes, at the Lisp and display boundaries.
use crate::{data::{self, Object}, lstring};

/// GNU buffer names are Lisp strings, raw bytes included; the model keys
/// buffers by a Rust string, so a raw-byte character of byte B stands in a
/// name as the character U+10FF00+B, which no real name uses
/// (ledger/divergences VM2-BUFNAME-RAW1). `buffer_name_text` and
/// `buffer_name_value` convert at the Lisp boundary; `buffer_name_shown`
/// gives the text GNU shows for it (`\NNN`).
const RAW_NAME_BASE: u32 = 0x10_ff_00;

/// F of the key text of the slot registering the buffer named NAME,
/// `#:vm2-buffer:NAME`, built in one string the thread reuses (F may build
/// another).
pub(super) fn with_buffer_key<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    thread_local! { static KEY: std::cell::Cell<String> = const { std::cell::Cell::new(String::new()) }; }
    let mut key = KEY.take();
    key.clear();
    key.push_str("#:vm2-buffer:");
    key.push_str(name);
    let result = f(&key);
    KEY.set(key);
    result
}

pub(crate) fn buffer_name_from_view(view: &lstring::StrView<'_>) -> String {
    if let Some(text) = view.as_str() {
        return text.to_owned();
    }
    view.chars().map(|code| {
        let raw = if code > lstring::MAX_5_BYTE_CHAR { Some(code - lstring::BYTE8_OFFSET) }
            else if !view.is_multibyte() && code >= 0x80 { Some(code) } else { None };
        match raw {
            Some(byte) => char::from_u32(RAW_NAME_BASE + byte).expect("raw name placeholder"),
            None => char::from_u32(code).unwrap_or('\u{fffd}'),
        }
    }).collect()
}

/// Whether NAME holds a raw-byte placeholder.
fn buffer_name_has_raw(name: &str) -> bool {
    name.chars().any(|c| u32::from(c) >= RAW_NAME_BASE + 0x80)
}

/// A model name character in Lisp's character space.
pub(crate) fn buffer_name_code(c: char) -> u32 {
    let code = u32::from(c);
    if code >= RAW_NAME_BASE + 0x80 { code - RAW_NAME_BASE + lstring::BYTE8_OFFSET } else { code }
}

/// NAME encoded for a matcher that reads GNU internal bytes.
pub(crate) fn buffer_name_bytes(name: &str) -> std::borrow::Cow<'_, [u8]> {
    if !buffer_name_has_raw(name) {
        return std::borrow::Cow::Borrowed(name.as_bytes());
    }
    let mut bytes = Vec::with_capacity(name.len());
    for code in name.chars().map(buffer_name_code) {
        let mut encoded = [0; 5];
        let n = lstring::char_string(code, &mut encoded);
        bytes.extend_from_slice(&encoded[..n]);
    }
    std::borrow::Cow::Owned(bytes)
}

/// A buffer name ready to enter Lisp's heap.
pub(crate) fn buffer_name_object(name: &str) -> Object {
    match buffer_name_bytes(name) {
        std::borrow::Cow::Borrowed(_) => Object::String(Box::new(data::LispString::new(name))),
        std::borrow::Cow::Owned(bytes) => data::string_object(data::LispString::from_bytes(bytes, true)),
    }
}

/// The text GNU displays for the name: a raw byte as `\NNN`.
pub(crate) fn buffer_name_shown(name: &str) -> std::borrow::Cow<'_, str> {
    if !buffer_name_has_raw(name) {
        return std::borrow::Cow::Borrowed(name);
    }
    std::borrow::Cow::Owned(name.chars().map(|c| match u32::from(c) {
        code if code >= RAW_NAME_BASE + 0x80 => format!("\\{:03o}", code - RAW_NAME_BASE),
        _ => c.to_string(),
    }).collect())
}
