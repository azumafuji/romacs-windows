//! Search borrowed subjects in byte coordinates. Convert only positions
//! the caller will return to Lisp or publish as match data.
use super::{Fault, SearchResult, chunked, fixnum};
use crate::{Primitive, Value, coordinates::{ByteOffset, CharOffset, text_count}, lstring::StrView, text_access::TextRef};
use romacs_regex::{self as regex, CompiledPattern, MatchRegisters, SyntaxLookup};

#[derive(Clone, Copy)]
pub(super) enum Subject {
    String(Value),
    Buffer(usize),
    Literal(usize),
}

pub(super) struct BufferSearch {
    pub(super) looking: bool,
    count: i64,
    pub(super) limit: usize,
}

pub(super) enum Outcome {
    Looking(bool),
    Found(usize, Option<usize>),
    Missing,
    Overflow,
}

/// Internal multibyte text starts each character with a non-continuation byte.
fn characters_in(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b & 0xc0 != 0x80).count()
}

/// Count from the nearest known offset: the start, the end or the
/// previous conversion. A match near the last costs the distance from it.
pub(super) fn string_positions(view: StrView<'_>, mut last: (usize, usize)) -> impl FnMut(usize) -> usize {
    let end = (view.bytes.len(), view.chars);
    move |byte| {
        if !view.multibyte || end.0 == end.1 { return byte; }
        let byte = byte.min(end.0);
        let (at, chars) = [(0, 0), end, last].into_iter().min_by_key(|&(at, _)| at.abs_diff(byte)).unwrap_or(last);
        let counted = if byte >= at {
            chars + characters_in(&view.bytes[at..byte])
        } else {
            chars - characters_in(&view.bytes[byte..at])
        };
        last = (byte, counted);
        counted
    }
}

pub(super) fn string_start(string: Value, start: Value, chars: usize) -> SearchResult<usize> {
    if start == Value::NIL { return Ok(0); }
    string_offset(fixnum(start)?, chars).ok_or_else(|| Fault::Signal("args-out-of-range", vec![string, start]))
}

/// Both `string-match` and `match-string` count negative offsets from the end.
pub(super) fn string_offset(position: i64, chars: usize) -> Option<usize> {
    let at = if position < 0 { text_count(chars) + position } else { position };
    usize::try_from(at).ok().filter(|&at| at <= chars)
}

/// Convert participating captures in place. The engine's -1 is distinct
/// from a signed end supplied later by `set-match-data`.
fn place_registers(registers: &mut MatchRegisters, mut at: impl FnMut(usize) -> usize) {
    for offset in registers.start.iter_mut().chain(&mut registers.end) {
        if let Ok(byte) = usize::try_from(*offset) {
            *offset = text_count(at(byte));
        }
    }
}

pub(super) fn check_overflow() -> SearchResult<()> {
    if regex::take_matcher_overflow() { Err(Fault::overflow()) } else { Ok(()) }
}

/// GNU `at_dot` compares text pointers. A standalone string can never
/// contain the buffer's point.
pub(super) fn find(pattern: &CompiledPattern, syntax: &dyn SyntaxLookup, bytes: &[u8], from: usize)
    -> Option<(usize, MatchRegisters)> {
    regex::re_search(pattern, bytes, from, (bytes.len() - from).cast_signed(), syntax, usize::MAX)
}

pub(super) fn string_match(pattern: &CompiledPattern, syntax: &dyn SyntaxLookup, view: StrView<'_>,
                           origin: (usize, usize), save: bool) -> Option<(usize, MatchRegisters)> {
    let (at, mut registers) = find(pattern, syntax, view.bytes, origin.0)?;
    let mut position = string_positions(view, origin);
    if save && view.multibyte && view.chars != view.bytes.len() {
        place_registers(&mut registers, &mut position);
    }
    Some((position(at), registers))
}

pub(super) fn repeat_count(p: Primitive, repeat: Value) -> SearchResult<i64> {
    let count = if p == Primitive::LookingAt || repeat == Value::NIL { 1 } else { fixnum(repeat)? };
    Ok(if matches!(p, Primitive::ReSearchBackward | Primitive::SearchBackward) { -count } else { count })
}

pub(super) fn fast_reject(text: TextRef<'_>, pattern: &CompiledPattern) -> bool {
    let point = text.point().0;
    let first = if point >= text.accessible().end.0 { None } else {
        match text {
            TextRef::Multibyte(b) => b.byte_at(point),
            TextRef::Unibyte(b) => b.byte_at(point),
        }
    };
    pattern.fastmap_rejects_first_byte(first)
}

fn buffer_position(text: TextRef<'_>, byte: usize) -> SearchResult<usize> {
    #[cfg(test)]
    if text.multibyte() { super::note(&super::CONVERTED, 1); }
    Ok(text.char_of_byte(ByteOffset(byte))?.0 + 1)
}

/// Pay for one store position lookup per match. The rest of the
/// registers lie close together, so count within the matched text.
fn place_buffer_registers(text: TextRef<'_>, registers: &mut MatchRegisters) -> SearchResult<()> {
    let mut offsets = registers.start.iter().chain(&registers.end).filter_map(|&offset| usize::try_from(offset).ok());
    let Some(first) = offsets.next() else { return Ok(()) };
    let (first, last) = offsets.fold((first, first), |(lo, hi), byte| (lo.min(byte), hi.max(byte)));
    let base = buffer_position(text, first)?;
    if text.multibyte() {
        let bytes = text.store_text().bytes(first..last);
        place_registers(registers, |byte| base + characters_in(&bytes[..byte - first]));
    } else {
        place_registers(registers, |byte| base + (byte - first));
    }
    Ok(())
}

impl BufferSearch {
    /// Check the side of point before clipping to the accessible text.
    pub(super) fn new(text: TextRef<'_>, p: Primitive, count: i64, bound: Option<i64>) -> SearchResult<Self> {
        let visible = text.accessible();
        let limit = if let Some(bound) = bound {
            let point = text_count(buffer_position(text, text.point().0)?);
            if if count > 0 { bound < point } else { bound > point } {
                return Err(Fault::Text("error", "Invalid search bound (wrong side of point)".into()));
            }
            let offset = CharOffset::clipped(bound, text.len_chars());
            #[cfg(test)]
            if text.multibyte() { super::note(&super::CONVERTED, 1); }
            text.byte_of_char(offset)?.clamp(visible.start, visible.end)
        } else if count > 0 { visible.end } else { visible.start };
        Ok(Self { looking: p == Primitive::LookingAt, count, limit: limit.0 })
    }

    pub(super) fn run(&self, text: TextRef<'_>, query: chunked::Query<'_>, save: bool)
        -> SearchResult<(Outcome, Option<MatchRegisters>)> {
        let mut search = chunked::ChunkSearch::new(text);
        let (matched, point) = search.run_repeat(query, self.looking, self.count, self.limit);
        let mut registers = matched.filter(|_| save);
        if let Some(regs) = &mut registers { place_buffer_registers(text, regs)?; }
        let outcome = match point {
            _ if search.overflow => Outcome::Overflow,
            _ if self.looking => Outcome::Looking(point.is_some()),
            None => Outcome::Missing,
            Some(point) => {
                let at = if let Some(regs) = &registers {
                    let end = if self.count > 0 { regs.end[0] } else { regs.start[0] };
                    usize::try_from(end).ok()
                } else {
                    Some(buffer_position(text, point)?)
                };
                Outcome::Found(point, at)
            }
        };
        Ok((outcome, registers))
    }
}
