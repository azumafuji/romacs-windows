//! Keep markers, overlays and property runs aligned when the byte width changes.
use crate::{bytes, coordinates::ByteOffset, data, text::Text, Result, Value};

/// A string's properties at BASE in the destination buffer's encoding.
pub(super) fn append_properties(
    into: &mut data::StringProperties,
    base: usize,
    string: &data::LispString,
    multibyte: bool,
) {
    let source = &string.properties;
    if source.is_empty() { return; }
    let text = string.bytes();
    if string.is_multibyte() == multibyte || text.is_ascii() {
        into.append_at(base, source);
        return;
    }
    let mut runs = Vec::new();
    for (range, set) in source.runs().iter(0..text.len()) {
        let bytes = &text[range];
        let width = if multibyte {
            // A non-ASCII octet expands to a two-byte raw character.
            bytes.len() + bytes.iter().filter(|&&b| b >= 128).count()
        } else {
            // Each character contributes just its low byte.
            bytes.iter().filter(|&&b| b & 0xC0 != 0x80).count()
        };
        if width > 0 { runs.push((width, set.clone())); }
    }
    into.append_runs_at(base, romacs_store::Runs::from_runs(runs), source.has_uninterned_key());
}

/// B decoded to a multibyte buffer, advancing its markers, pins and OVERLAYS
/// past any character a raw byte's expansion leaves them inside.
pub(super) fn multibyte_storage(b: &bytes::ByteBuffer, overlays: &mut [(Value, usize, usize)]) -> Result<crate::annotations::AnnotatedBuffer> {
    // VM2-IFC-HELD1: insert-file-contents holds its text buffer.
    if b.held.is_some() {
        return Err("cannot decode buffer while insert-file-contents decides its coding".into());
    }
    let (text, grown) = Text::decode_binary(b)?;
    let mut a: crate::annotations::AnnotatedBuffer = text.into();
    let len = a.len_bytes();
    let map = |i: usize| i + grown.partition_point(|&g| g < i);
    let character = |i: usize| {
        (map(i)..=len).find(|&at| a.boundary(ByteOffset(at)).is_ok()).unwrap_or(len)
    };
    for (_, start, end) in overlays { (*start, *end) = (character(*start), character(*end)); }
    let moved: Vec<_> = {
        let markers = b.store().markers();
        markers
            .in_range(0, b.len_bytes())
            .into_iter()
            .filter_map(|id| Some((id, character(markers.resolve(id)?), markers.bias(id)?)))
            .collect()
    };
    for (id, at, bias) in moved {
        crate::text::apply_store_marker(a.store_mut(), id, Some((at, bias)))?;
    }
    a.state = b.state.clone();
    a.per_buffer = b.per_buffer.clone();
    a.case_tables = b.case_tables;
    a.local_keymap = b.local_keymap;
    Ok(a)
}

/// Encode the same text and per-buffer state, moving marker and overlay
/// positions back one byte per preceding raw-byte character.
pub(super) fn unibyte_storage(
    t: &crate::annotations::AnnotatedBuffer,
    overlays: &mut [(Value, usize, usize)],
) -> Result<bytes::ByteBuffer> {
    // ledger/divergences VM2-INDIRECT1.
    if t.base != Value::NIL || !t.indirect.is_empty() {
        return Err("VM2 cannot make a buffer sharing its text unibyte".into());
    }
    let mut b = t.binary();
    b.state = t.state.clone();
    b.per_buffer = t.per_buffer.clone();
    b.case_tables = t.case_tables;
    b.local_keymap = t.local_keymap;
    let markers = t.store().markers();
    if !markers.is_empty() || !overlays.is_empty() {
        let raw_bytes = t.raw_byte_offsets();
        let compact = |at: usize| at - raw_bytes.partition_point(|&p| (p as usize) < at);
        for (_, start, end) in overlays {
            (*start, *end) = (compact(*start), compact(*end));
        }
        for id in markers.in_range(0, t.len_bytes()) {
            if let (Some(pos), Some(bias)) = (markers.resolve(id), markers.bias(id)) {
                crate::text::apply_store_marker(b.store_mut(), id, Some((compact(pos), bias)))?;
            }
        }
    }
    Ok(b)
}
