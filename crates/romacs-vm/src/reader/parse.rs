//! The reader's grammar: characters from its input kinds, tokens and forms.
//! It is orchestration (`crate::brand`): it holds plain data only (positions,
//! tokens, the indices of what it has read so far in `external_roots`), and
//! its raw work runs in leaves (`build`). So nothing it holds goes stale when
//! a stream's Lisp or `char-from-name` collects, and the compiler says so.
use super::build;
use crate::lstring::{BYTE8_OFFSET, MAX_5_BYTE_CHAR, MAX_CHAR};
use crate::brand::{Gc, Mx, Plain};
use crate::gc::RootFrame;
use crate::{Result, Vm};
use std::collections::BTreeMap;

#[path = "held.rs"]
mod held;
#[path = "escape.rs"]
mod escape;

trait CharacterCode {
    fn is_ascii_whitespace(&self) -> bool;
    fn is_ascii_alphanumeric(&self) -> bool;
    fn is_ascii_digit(&self) -> bool;
    fn to_digit(self, radix: u32) -> Option<u32>;
}
impl CharacterCode for u32 {
    fn is_ascii_whitespace(&self) -> bool {
        matches!(self, 9..=13 | 32)
    }
    fn is_ascii_alphanumeric(&self) -> bool {
        matches!(self, 48..=57 | 65..=90 | 97..=122)
    }
    fn is_ascii_digit(&self) -> bool {
        matches!(self, 48..=57)
    }
    fn to_digit(self, radix: u32) -> Option<u32> {
        char::from_u32(self).and_then(|c| c.to_digit(radix))
    }
}

pub(super) enum Input<'a> {
    /// GNU internal multibyte text: UTF-8 plus the 4- and 5-byte forms of
    /// characters above U+10FFFF and the 2-byte raw-byte forms.
    Host {
        text: &'a [u8],
        byte: usize,
    },
    String {
        root: usize,
        byte: usize,
        character: usize,
        end: usize,
        /// Lisp can mutate the string, invalidating the cached byte offset.
        cacheable: bool,
    },
    /// A buffer, read from its point, or a marker, from its position.
    Buffer {
        root: usize,
    },
    Function {
        root: usize,
    },
}
impl Input<'_> {
    fn start(&self, m: &mut Mx<'_, '_, Vm>) -> (usize, bool) {
        let stream = match self {
            Self::String { root, .. } | Self::Buffer { root } => Some(*root),
            _ => None,
        };
        m.leaf(stream, |vm, stream| {
            let unibyte = stream.is_some_and(|root| build::unibyte_source(vm, root));
            (vm.mutator.external_roots.len(), unibyte)
        })
    }
}
/// The key text a token's bytes hold: always UTF-8, as only
/// `symkey::push_char_bytes` writes them.
fn key_text(token: &[u8]) -> Result<&str> {
    std::str::from_utf8(token).map_err(|_| "reader token is not key text".into())
}
/// Bytes CODE occupies in GNU internal text.
fn host_width(code: u32) -> usize {
    crate::lstring::char_string(code, &mut [0; 5])
}

/// EOF from a function stream holds only until the current form ends.
#[derive(Clone, Copy)]
enum Lookahead {
    Empty,
    Character(u32),
    End,
}

impl Lookahead {
    fn clear_end(&mut self) {
        if matches!(self, Self::End) {
            *self = Self::Empty;
        }
    }
}

/// One read: orchestration over the VM. Lisp (a function stream, `\N{NAME}`
/// by name) runs only under GC, the permission; a read without one refuses it.
struct Reader<'a, 'r, 'm, 'b, 'g> {
    m: &'r mut Mx<'m, 'b, Vm>,
    gc: Option<Gc<'g, 'b>>,
    input: Input<'a>,
    unibyte: bool,
    /// Whether symbols may take a shorthand (`build::shorthands`): read at
    /// the start and again whenever Lisp has run.
    shorthands: bool,
    /// The symbol token being read, as key text's UTF-8 bytes
    /// (`symkey::push_char_bytes`), its buffer kept from one to the next.
    token: Vec<u8>,
    /// The string literal being read, its buffer kept from one to the next.
    literal: Vec<u32>,
    /// The roots of the elements read so far of each open list, innermost
    /// last: one stack rather than a vector per list.
    items: Vec<usize>,
    at: usize,
    lookahead: Lookahead,
    error: Option<String>,
    labels: BTreeMap<i64, usize>,
    /// The root of a `(CONDITION . DATA)` the read failed with, when known.
    signal: Option<usize>,
    /// Elements read, counted for the poll between them (`Reader::poll`).
    steps: crate::quit::Steps,
    /// `read-positioning-symbols`'s: where the stream starts, from which a
    /// symbol's position counts (lread.c `locate_syms`); None for a plain read.
    locate: Option<usize>,
    /// The string's or buffer's next characters, decoded in one leaf call
    /// rather than one each (`Chunk`).
    chunk: Chunk,
    #[cfg(test)]
    collect_subforms: bool,
}

use super::chunk::{CHUNK_FIRST, CHUNK_MAX, Chunk, DIRECT_FIRST};
/// The character at the start of BYTES of a Lisp string read as a stream,
/// and its width: a unibyte string's bytes above 127 are raw bytes.
pub(super) fn string_input_char(bytes: &[u8], multibyte: bool) -> Result<(u32, usize)> {
    if !multibyte {
        let c = u32::from(bytes[0]);
        return Ok((if c >= 128 { c + BYTE8_OFFSET } else { c }, 1));
    }
    let width = match bytes[0] {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        0xf8 => 5,
        _ => return Err("invalid string character".into()),
    };
    let bytes = bytes.get(..width).ok_or("truncated string character")?;
    Ok(crate::lstring::string_char(bytes))
}

impl Chunk {
    /// Short string reads avoid allocating a chunk. Longer ones refill
    /// up to the number of characters left in the caller's requested range.
    fn read_string(&mut self, m: &mut Mx<'_, '_, Vm>, root: usize, from: usize, left: usize) -> Result<(u32, u8)> {
        if self.direct < DIRECT_FIRST {
            self.direct += 1;
            let (c, width) = m.leaf((root, from), build::string_char)?;
            return Ok((c, build::width_u8(width)));
        }
        let count = self.want.clamp(CHUNK_FIRST, CHUNK_MAX).min(left);
        let chars = m.leaf((root, from, count), build::string_chars)?;
        self.refilled(chars, count);
        self.next().ok_or_else(|| "string stream changed length".into())
    }
}

impl Reader<'_, '_, '_, '_, '_> {
    /// FRAME's function called on the rest of it (a stream's function, or
    /// `char-from-name`), and the frame dropped: its unsigned character code, if any.
    /// A read without the permission refuses: it reads Romacs's own text.
    fn call(&mut self, frame: RootFrame) -> Result<Option<u32>> {
        // Lisp may move the stream or change its text: leave the position
        // where the read has reached, and read on afresh after.
        self.commit()?;
        let called = match self.gc.as_mut() {
            Some(gc) => crate::threaded::call_frame(self.m, gc.by_ref(), &frame, (), |_, (), value| value.map(crate::Value::integer_value)),
            None => Err("this read calls no Lisp: no function stream, and no `\\N{NAME}' by name".into()),
        };
        self.m.leaf(frame, Vm::drop_frame);
        self.shorthands = self.m.leaf((), build::shorthands);
        if let Input::String { cacheable, .. } = &mut self.input {
            *cacheable = false;
        }
        Ok(called?.and_then(|code| u32::try_from(code).ok()))
    }
    /// The characters while KEEP holds, each given to TAKE: what
    /// `while peek().is_some_and(keep) { take(next()) }` does, but taken
    /// straight from host text or the chunk read ahead (`run_held`), with
    /// `next` only at the chunk's edge. Leaves the first character KEEP
    /// refuses as the lookahead.
    fn run(&mut self, keep: impl Fn(u32) -> bool, mut take: impl FnMut(u32)) {
        loop {
            self.run_held(&keep, &mut take);
            match self.peek() {
                Some(c) if keep(c) && self.next().is_ok() => take(c),
                _ => return,
            }
        }
    }
    #[inline]
    fn get(&mut self) -> Result<Option<u32>> {
        match self.take_held() {
            Some(c) => Ok(Some(c)),
            None => self.get_slow(),
        }
    }
    /// `get` at the chunk's edge, a host's non-ASCII character, or from a
    /// function stream.
    #[inline(never)]
    fn get_slow(&mut self) -> Result<Option<u32>> {
        match &mut self.input {
            Input::Host { text, byte } => {
                if *byte >= text.len() {
                    return Ok(None);
                }
                let (c, width) = crate::lstring::decode_char(&text[*byte..]).ok_or("invalid source character")?;
                *byte += width;
                Ok(Some(c))
            }
            Input::String { root, byte, character, end, .. } => {
                if *character >= *end {
                    return Ok(None);
                }
                let (c, width) = self.chunk.read_string(self.m, *root, *byte, *end - *character)?;
                *character += 1;
                *byte += usize::from(width);
                Ok(Some(c))
            }
            Input::Function { root } => {
                let frame = self.m.leaf((*root, None), build::stream_call)?;
                Ok(self.call(frame)?.filter(|&code| code <= MAX_CHAR))
            }
            Input::Buffer { root } => {
                let root = *root;
                let at = match self.chunk.at {
                    Some(at) => at,
                    None => self.m.leaf(root, build::buffer_start)?,
                };
                if self.chunk.taken == self.chunk.chars.len() {
                    let n = self.chunk.want.clamp(CHUNK_FIRST, CHUNK_MAX);
                    let chars = self.m.leaf((root, at, n), build::buffer_chars)?;
                    self.chunk.refilled(chars, n);
                }
                let Some((c, width)) = self.chunk.next() else {
                    self.chunk.at = Some(at);
                    return Ok(None);
                };
                self.chunk.at = Some(at + usize::from(width));
                Ok(Some(c))
            }
        }
    }
    /// A buffer stream's position left in the buffer (its point, or the
    /// marker) at what the read has taken, and the characters read ahead
    /// dropped; nothing for another stream.
    fn commit(&mut self) -> Result<()> {
        if let (Input::Buffer { root }, Some(at)) = (&self.input, self.chunk.at) {
            self.m.leaf((*root, at), build::buffer_commit)?;
        }
        self.chunk.at = None;
        self.chunk.drop_ahead();
        Ok(())
    }
    fn unget(&mut self, c: u32) -> Result<()> {
        match &mut self.input {
            Input::Host { byte, .. } => *byte -= host_width(c),
            Input::String { root, byte, character, .. } => {
                let width = match self.chunk.back() {
                    Some(width) => usize::from(width),
                    None => self.m.leaf((*root, c), build::string_width)?,
                };
                *character -= 1;
                *byte -= width;
            }
            Input::Function { root } => {
                let frame = self.m.leaf((*root, Some(c)), build::stream_call)?;
                self.call(frame)?;
            }
            Input::Buffer { root } => {
                let root = *root;
                if let (Some(at), Some(width)) = (self.chunk.at, self.chunk.back()) {
                    self.chunk.at = Some(at - usize::from(width));
                } else {
                    self.commit()?;
                    self.m.leaf((root, c), build::buffer_unget)?;
                }
            }
        }
        Ok(())
    }
    #[inline]
    fn peek(&mut self) -> Option<u32> {
        if matches!(self.lookahead, Lookahead::Empty) && self.error.is_none() {
            self.lookahead = match self.take_held() {
                Some(c) => Lookahead::Character(c),
                None => self.peek_slow(),
            };
        }
        match self.lookahead {
            Lookahead::Character(c) => Some(c),
            _ => None,
        }
    }
    /// `peek` when nothing is held: the lookahead from `get_slow`, or the end
    /// or error it meets.
    #[inline(never)]
    fn peek_slow(&mut self) -> Lookahead {
        match self.get_slow() {
            Ok(Some(c)) => Lookahead::Character(c),
            Ok(None) => Lookahead::End,
            Err(e) => {
                self.signal = self.m.leaf((), build::pending_signal);
                self.error = Some(e);
                Lookahead::Empty
            }
        }
    }
    #[inline]
    fn next(&mut self) -> Result<u32> {
        let Some(c) = self.peek() else {
            self.lookahead.clear_end();
            return Err(self.error.clone().unwrap_or_else(|| "end-of-file reading Lisp".into()));
        };
        self.lookahead = Lookahead::Empty;
        self.at += match self.input {
            Input::Host { .. } if c >= 128 => host_width(c),
            _ => 1,
        };
        Ok(c)
    }
    fn unread_lookahead(&mut self) -> Result<()> {
        if let Lookahead::Character(c) = self.lookahead {
            self.lookahead = Lookahead::Empty;
            self.unget(c)?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        self.unread_lookahead()?;
        if let Some(e) = self.error.take() {
            Err(e)
        } else {
            Ok(())
        }
    }
    /// Whitespace and comments, each comment through its newline.
    #[inline]
    fn space(&mut self) {
        if self.peek().is_some_and(|c| c == 59 || c.is_ascii_whitespace()) {
            self.space_run();
        }
    }
    #[inline(never)]
    fn space_run(&mut self) {
        loop {
            self.run(|c| c.is_ascii_whitespace(), |_| {});
            if self.peek() != Some(59) {
                break;
            }
            self.run(|c| c != 10, |_| {});
            if self.peek().is_none() || self.next().is_err() {
                break;
            }
        }
    }
    /// lread.c `#:' / `#_': what makes the following name empty.
    fn empty_symbol_follows(c: u32) -> bool {
        c <= 32 || c == 0xa0 || b"\"';#()[]`,".iter().any(|&b| u32::from(b) == c)
    }
    /// A symbol token from FIRST up to a delimiter, backslash escapes
    /// taken literally, left in `self.token`; true when any character was
    /// escaped.
    fn symbol_token(&mut self, first: u32) -> Result<bool> {
        // Raw-byte and non-Unicode characters keep their codes (symkey.rs).
        let mut token = std::mem::take(&mut self.token);
        token.clear();
        let mut escaped = first == 92;
        crate::symkey::push_char_bytes(&mut token, if escaped { self.next()? } else { first });
        loop {
            self.run(|c| c != 92 && !Self::delimiter(c), |c| crate::symkey::push_char_bytes(&mut token, c));
            if self.peek() != Some(92) {
                break;
            }
            self.next()?;
            escaped = true;
            crate::symkey::push_char_bytes(&mut token, self.next()?);
        }
        // A function stream is given the delimiter back at once, as GNU's
        // read unreads it (its calls are seen). Another stream keeps it as
        // the lookahead, which the next peek takes and `finish` gives back.
        if matches!(self.input, Input::Function { .. }) {
            self.unread_lookahead()?;
        }
        if self.unibyte && !token.is_ascii() {
            token = crate::symkey::unibyte_key(key_text(&token)?).into_bytes();
        }
        self.token = token;
        Ok(escaped)
    }
    /// The atom (a symbol or number) starting at FIRST, rooted.
    fn atom(&mut self, first: u32) -> Result<usize> {
        let start = self.at - 1;
        let escaped = self.symbol_token(first)?;
        let name = key_text(&self.token)?;
        let atom = self.m.leaf((name, escaped, self.shorthands), build::atom);
        self.built(atom).and_then(|atom| self.located(atom, start))
    }
    /// The atom rooted at ROOT, read at START: a symbol, with its position
    /// while positioning symbols.
    fn located(&mut self, root: usize, start: usize) -> Result<usize> {
        let Some(base) = self.locate else { return Ok(root) };
        self.m.leaf((root, base + start), build::position_symbol)
    }
    /// What F reads with no symbol positioned: GNU's reader positions none
    /// inside a record, a char-table or a propertized string.
    fn unlocated(&mut self, f: impl FnOnce(&mut Self) -> Result<usize>) -> Result<usize> {
        let locate = self.locate.take();
        let read = f(self);
        self.locate = locate;
        read
    }
    /// Whether C, read at a form's start, begins an atom (`form_inner`'s
    /// last arm): no other syntax starts with it.
    fn atom_start(c: u32) -> bool {
        !Self::delimiter(c) && !matches!(c, 35 | 46 | 63)
    }
    fn delimiter(c: u32) -> bool {
        // Whitespace (9-13, 32) and ( ) [ ] " ; ' ` , as bits.
        const DELIMITERS: u128 = {
            let mut bits = 0u128;
            let codes = [9, 10, 11, 12, 13, 32, 40, 41, 91, 93, 34, 59, 39, 96, 44];
            let mut i = 0;
            while i < codes.len() {
                bits |= 1 << codes[i];
                i += 1;
            }
            bits
        };
        c < 128 && DELIMITERS >> c & 1 == 1
    }
    /// lread.c `read_char_literal`: what may follow `?C`.
    fn char_literal_follows(c: u32) -> bool {
        c <= 32 || b"\"';()[]#?`,.".iter().any(|&b| u32::from(b) == c)
    }
    fn dot_follows(next: Option<u32>) -> bool {
        next.is_none_or(|c| {
            c <= 32 || c == 160 || [34, 39, 59, 40, 91, 35, 63, 96, 44].contains(&c)
        })
    }
    fn dot_token(&mut self) -> bool {
        if self.peek() != Some(46) {
            return false;
        }
        let next = self.get();
        match next {
            Ok(c) => {
                if let Some(c) = c
                    && let Err(e) = self.unget(c) {
                    self.error = Some(e);
                }
                Self::dot_follows(c)
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
    /// A failure's text, its GNU condition (rooted, when known) recorded as
    /// terminal: no subsequent parse or callback runs.
    fn fail(&mut self, (text, signal): (String, Option<usize>)) -> String {
        if signal.is_some() {
            self.signal = signal;
        }
        text
    }
    fn syntax(&mut self, datum: &str) -> String {
        let failure = self.m.leaf(datum, build::syntax);
        self.fail(failure)
    }
    /// What a leaf built: its root, or its failure recorded.
    fn built(&mut self, built: build::Built) -> Result<usize> {
        built.map_err(|failure| self.fail(failure))
    }
    /// GNU lread.c `read_bool_vector`: `#&LENGTH"BYTES"`, a unibyte string of
    /// exactly ceil(LENGTH/8) bytes (or one more, as Emacs 19 printed it).
    fn bool_vector(&mut self, depth: usize) -> Result<usize> {
        let mut length: usize = 0;
        loop {
            match self.peek() {
                Some(c @ 48..=57) => {
                    self.next()?;
                    length = length.checked_mul(10).and_then(|n| n.checked_add((c - 48) as usize))
                        .filter(|&n| n <= isize::MAX as usize / 8).ok_or_else(|| self.syntax("#&"))?;
                }
                Some(34) => break,
                _ => { self.next()?; return Err(self.syntax("#&")); }
            }
        }
        let string = self.form_inner(depth + 1)?;
        let built = self.m.leaf((length, string), build::bool_vector);
        self.built(built)
    }
    /// GNU lread.c:3852 `#s(...)`: a record, or, when the first element is
    /// the symbol `hash-table`, a table built by `hash_table_from_plist`
    /// (lread.c:3153, dispatched at :3770-3780). `#s` must be followed
    /// directly by `(`; `#s()` and a dotted `#s(... . x)` are invalid syntax.
    fn aggregate(&mut self, end: u32, depth: usize) -> Result<Vec<usize>> {
        let mut roots = Vec::new();
        loop {
            self.space();
            if self.peek() == Some(end) {
                self.next()?;
                return Ok(roots);
            }
            if self.steps.tick() { self.poll()?; }
            roots.push(self.form(depth + 1)?);
        }
    }
    /// GNU's `maybe_quit` between a list's or a vector's elements, for a read
    /// under the permission (Lisp's `read` and the loader): a quit fails the
    /// read with its escape, and what was read of the form is dropped. It
    /// leaves the symbols already interned, as a GNU read that fails partway
    /// does, and publishes nothing else; a stream read so far stays read, as
    /// at any other failure. A read of Romacs's own text, without the
    /// permission, never stops.
    fn poll(&mut self) -> Result<()> {
        if self.gc.is_none() || !self.m.leaf((), |vm, ()| vm.inside_quit_scope(Vm::native_poll_text).is_err()) { return Ok(()); }
        self.signal = self.m.leaf((), build::pending_signal);
        Err("Quit".into())
    }
    fn table(&mut self, depth: usize) -> Result<usize> {
        let sub = self.peek() == Some(94);
        if sub {
            self.next()?;
        }
        let prefix = if sub { "#^^" } else { "#^" };
        match self.peek() {
            Some(91) => { self.next()?; }
            other => {
                self.unread_lookahead()?;
                let suffix = other.and_then(char::from_u32).map(String::from).unwrap_or_default();
                return Err(self.syntax(&format!("{prefix}{suffix}")));
            }
        }
        let roots = self.aggregate(93, depth)?;
        let built = self.m.leaf((sub, roots), build::char_table);
        self.built(built)
    }
    fn property_string(&mut self, depth: usize) -> Result<usize> {
        let roots = self.aggregate(41, depth)?;
        let built = self.m.leaf(roots.as_slice(), build::property_string);
        self.built(built)
    }
    fn record(&mut self, depth: usize) -> Result<usize> {
        match self.peek() {
            Some(40) => {
                self.next()?;
            }
            // invalid_syntax_with_buffer: the datum is what was buffered,
            // `#s' plus the offending character when there is one.
            other => {
                let datum = format!(
                    "#s{}",
                    other
                        .and_then(char::from_u32)
                        .map(String::from)
                        .unwrap_or_default()
                );
                self.unread_lookahead()?;
                return Err(self.syntax(&datum));
            }
        }
        let mut items = vec![];
        loop {
            self.space();
            if self.peek() == Some(41) {
                self.next()?;
                break;
            }
            // A dot token here reaches `form_inner`'s dot arm and is refused.
            items.push(self.form(depth + 1)?);
        }
        let built = self.m.leaf(items.as_slice(), build::record);
        self.built(built)
    }
    /// GNU lread.c:2942 `read_integer`: scan all ASCII alphanumerics,
    /// poisoning the entire integer on an out-of-base digit. Punctuation is
    /// left unread, even when it is not an ordinary Lisp token delimiter.
    fn radix_integer(&mut self, radix: u32) -> Result<usize> {
        let mut token = String::new();
        if matches!(self.peek(), Some(43 | 45)) {
            token.push(char::from_u32(self.next()?).unwrap());
        }
        let mut digits = 0;
        let mut valid = true;
        while let Some(c) = self.peek().filter(CharacterCode::is_ascii_alphanumeric) {
            self.next()?;
            digits += 1;
            valid &= c.to_digit(radix).is_some();
            token.push(char::from_u32(c).unwrap());
        }
        self.unread_lookahead()?;
        if digits == 0 || !valid {
            return Err(self.syntax(&format!("integer, radix {radix}")));
        }
        self.m.leaf((token.as_str(), radix), build::radix_integer)
    }
    fn numbered_dispatch(&mut self, first: u32, depth: usize) -> Result<usize> {
        let mut number = i64::from(first - 48);
        let mut prefix = format!("#{}", char::from_u32(first).unwrap());
        while let Some(c) = self.peek().filter(CharacterCode::is_ascii_digit) {
            self.next()?;
            prefix.push(char::from_u32(c).unwrap());
            number = number
                .checked_mul(10)
                .and_then(|n| n.checked_add(i64::from(c - 48)))
                .ok_or_else(|| self.syntax(&prefix))?;
        }
        match self.next()? {
            114 | 82 => {
                let Some(radix) = u32::try_from(number).ok().filter(|n| (2..=36).contains(n)) else {
                    return Err(self.syntax(&format!("integer, radix {number}")));
                };
                self.radix_integer(radix)
            }
            61 => {
                let slot = self.m.leaf((), build::label);
                self.labels.insert(number, slot);
                let value = self.form(depth + 1)?;
                let built = self.m.leaf((slot, value), build::labelled);
                self.built(built)
            }
            35 => match self.labels.get(&number).copied() {
                Some(slot) => Ok(self.m.leaf(slot, build::reference)),
                None => Err(self.syntax("undefined numbered reference")),
            },
            _ => Err(self.syntax("#")),
        }
    }
    /// `(HEAD FORM)` of the form that follows: a quote, backquote, comma or `#`'.
    fn prefix(&mut self, head: crate::Known, depth: usize) -> Result<usize> {
        let value = self.form(depth + 1)?;
        Ok(self.m.leaf(value, move |vm, value| build::prefixed(vm, head, value)))
    }
    /// lread.c `read_char_escape`'s `\N{NAME}`, NAME read as GNU does
    /// (whitespace runs fold to one space, no non-ASCII). `U+XXXX` is
    /// decoded here; any other NAME is GNU's Lisp `char-from-name` with
    /// IGNORE-CASE, called as a function stream is.
    fn character_name(&mut self) -> Result<u32> {
        if self.next()? != 123 {
            return Err("Expected opening brace after \\N".into());
        }
        let mut name = String::new();
        loop {
            let c = self.next()?;
            if c == 125 { break; }
            let Some(c) = char::from_u32(c).filter(char::is_ascii) else {
                return Err(format!("Invalid character U+{c:04X} in character name"));
            };
            if c.is_ascii_whitespace() {
                if name.ends_with(' ') { continue; }
                name.push(' ');
            } else {
                name.push(c);
            }
            if name.len() >= 200 { return Err("Character name too long".into()); }
        }
        if name.is_empty() { return Err("Empty character name".into()); }
        let code = if let Some(hex) = name.strip_prefix("U+") {
            u32::from_str_radix(hex, 16).ok().filter(|_| !hex.starts_with('+'))
        } else {
            let frame = self.m.leaf(name.as_str(), build::name_call);
            self.call(frame)?
        };
        code.filter(|&code| char::from_u32(code).is_some()).ok_or_else(|| format!("\\N{{{name}}}"))
    }
    /// The token loop: a list's elements while they are plain atoms held
    /// in hand, each with the whitespace before it, read without a
    /// character's `peek` and `next` and rooted onto `items`. A plain atom
    /// is ASCII with no backslash, begins as an atom does (`atom_start`) and
    /// ends at a delimiter that is held too. Stops at anything else, which
    /// the list's own loop reads; each element polls as that loop's do.
    fn atoms_held(&mut self) -> Result<()> {
        if self.error.is_some() || self.locate.is_some() {
            return Ok(());
        }
        // A whitespace lookahead (an atom's delimiter) is taken, as `next`
        // would take it; any other stops the loop.
        match self.lookahead {
            Lookahead::Empty => {}
            Lookahead::Character(c) if c.is_ascii_whitespace() => {
                self.lookahead = Lookahead::Empty;
                self.at += 1;
            }
            _ => return Ok(()),
        }
        if !self.held().is_some_and(|c| c < 128 && (c.is_ascii_whitespace() || Self::atom_start(c))) {
            return Ok(());
        }
        while self.take_plain_atom() {
            if self.steps.tick() { self.poll()?; }
            let name = key_text(&self.token)?;
            let atom = self.m.leaf((name, false, self.shorthands), build::atom);
            let atom = self.built(atom)?;
            self.items.push(atom);
        }
        Ok(())
    }
    /// The next form, rooted: its index in `external_roots`.
    fn form(&mut self, depth: usize) -> Result<usize> {
        #[cfg(test)]
        if self.collect_subforms {
            self.m.leaf((), |vm, ()| { vm.byte_string(b"unreachable reader stress allocation"); });
        }
        let root = self.form_inner(depth)?;
        if depth > 0 {
            self.lookahead.clear_end();
        }
        #[cfg(test)]
        if self.collect_subforms && let Some(gc) = self.gc.as_mut() {
            crate::threaded::collect_now(self.m, gc.by_ref());
        }
        Ok(root)
    }
    fn form_inner(&mut self, depth: usize) -> Result<usize> {
        if depth > 256 {
            return Err("reader nesting limit exceeded".into());
        }
        self.space();
        let opening = self.next()?;
        match opening {
            40 => self.sequence(false, depth),
            91 => self.sequence(true, depth),
            41 | 93 => Err(self.syntax(&char::from_u32(opening).unwrap().to_string())),
            // A dot token where no list can take it: top level, a tail
            // position, a list start, a vector, a record (lread.c:4140).
            46 if Self::dot_follows(self.peek()) => {
                self.unread_lookahead()?;
                Err(self.syntax("."))
            },
            39 => self.prefix(crate::Known::Quote, depth),
            96 => self.prefix(crate::Known::Backquote, depth),
            44 => {
                let splice = self.peek() == Some(64);
                if splice {
                    self.next()?;
                }
                self.prefix(if splice { crate::Known::CommaAt } else { crate::Known::Comma }, depth)
            }
            35 => self.hash_form(depth),
            63 => self.character_literal(),
            34 => self.string_form(),
            first => self.atom(first),
        }
    }

    /// A list, or a vector when VECTOR, its opening read.
    fn sequence(&mut self, vector: bool, depth: usize) -> Result<usize> {
        let end = if vector { 93 } else { 41 };
        let base = self.items.len();
        let mut tail = None;
        let inline = depth < 256;
        // A stress read must reach the collection in each nested form.
        #[cfg(test)]
        let inline = inline && !self.collect_subforms;
        if inline { self.atoms_held()?; }
        loop {
            self.space();
            if self.peek() == Some(end) {
                self.next()?;
                break;
            }
            // lread.c:4134-4140: only an RE_list (a list with an
            // element) takes the dot; at a list start or in a vector
            // it reaches `form_inner`'s dot arm and is refused.
            if !vector && self.items.len() > base && self.dot_token() {
                self.next()?;
                // A closer where the tail belongs reaches read0's
                // `)`/`]` case with RE_list_dot on top: its default
                // arm signals the closer itself (lread.c:3789,3827).
                self.space();
                if let Some(closer @ (41 | 93)) = self.peek() {
                    self.next()?;
                    return Err(self.syntax(&char::from_u32(closer).unwrap().to_string()));
                }
                let root = self.form(depth + 1)?;
                self.space();
                if self.next()? != end {
                    return Err("dotted list requires one tail".into());
                }
                tail = Some(root);
                break;
            }
            if self.steps.tick() { self.poll()?; }
            // An atom element is read here, without a nested form's
            // dispatch (`atom_start`), as `form` would read it.
            let item = match self.peek() {
                Some(c) if inline && Self::atom_start(c) => {
                    self.next()?;
                    let atom = self.atom(c)?;
                    self.lookahead.clear_end();
                    self.items.push(atom);
                    self.atoms_held()?;
                    continue;
                }
                _ => self.form(depth + 1)?,
            };
            self.items.push(item);
        }
        let list = self.m.leaf((vector, &self.items[base..], tail), build::sequence);
        self.items.truncate(base);
        Ok(list)
    }
    /// A form after `#`.
    fn hash_form(&mut self, depth: usize) -> Result<usize> {
        match self.next()? {
        39 => self.prefix(crate::Known::Function, depth),
        115 => self.unlocated(|r| r.record(depth)),
        94 => self.unlocated(|r| r.table(depth)),
        40 => self.unlocated(|r| r.property_string(depth)),
        38 => self.bool_vector(depth),
        98 | 66 => self.radix_integer(2),
        111 | 79 => self.radix_integer(8),
        120 | 88 => self.radix_integer(16),
        c @ 48..=57 => self.numbered_dispatch(c, depth),
        // ## -- the interned symbol whose name is empty.
        35 => { let symbol = self.m.leaf(("", true), build::symbol); self.built(symbol) }
        // #:X uninterned, #_X without shorthand: a
        // symbol whatever the token looks like; nothing after it is
        // the empty name.
        dispatch @ (58 | 95) => {
            let (uninterned, start) = (dispatch == 58, self.at);
            match self.peek() {
                Some(c) if !Self::empty_symbol_follows(c) => { let first = self.next()?; self.symbol_token(first)?; }
                _ => self.token.clear(),
            }
            let name = key_text(&self.token)?;
            let symbol = self.m.leaf((name, !uninterned), build::symbol);
            self.built(symbol).and_then(|symbol| self.located(symbol, start))
        }
        // #! starts an executable file's first line: skip it.
        33 => {
            while self.peek().is_some_and(|c| c != 10) { self.next()?; }
            self.form_inner(depth)
        }
        _ => Err("unsupported # reader syntax".into()),
    }
    }
    /// A string literal, its opening quote read.
    fn string_form(&mut self) -> Result<usize> {
        let mut s = std::mem::take(&mut self.literal);
        s.clear();

        let mut unicode = false;
        let mut push = |c| {
            unicode |= (128..=MAX_5_BYTE_CHAR).contains(&c);
            s.push(c);
        };
        loop {
            self.run(|c| c != 34 && c != 92, &mut push);
            match self.next()? {
                34 => break,
                92 if matches!(self.peek(), Some(10 | 32)) => {
                    self.next()?;
                }
                92 if self.peek() == Some(115) => {
                    self.next()?;
                    push(32);
                }
                92 => push(escape::string(self.escape()?)?),
                c => push(c),
            }
        }
        // GNU read_string_literal: multibyte only for a character
        // above 127 that is not a raw byte, whatever the source.
        let string = self.m.leaf((s.as_slice(), unicode), build::string_literal);
        self.literal = s;
        Ok(string)
    }
    fn character_literal(&mut self) -> Result<usize> {
        if matches!(self.peek(), Some(9 | 32)) {
            let c = self.next()?;
            return self.m.leaf(i64::from(c), build::integer);
        }
        let n = if self.peek() == Some(92) {
            self.next()?;
            self.escape()?
        } else {
            self.next()?
        };
        let following = self.peek();
        self.unread_lookahead()?;
        if following.is_some_and(|c| !Self::char_literal_follows(c)) {
            return Err("invalid character literal".into());
        }
        self.m.leaf(i64::from(escape::character(n)), build::integer)
    }

    fn locate_error(&mut self, initial_byte: usize, message: String) -> String {
        let bytes = match self.input {
            Input::Host { .. } => Some(self.at),
            Input::String { byte, root, .. } => {
                let pending = match self.lookahead {
                    Lookahead::Character(code) => self.m.leaf((root, code), build::string_width).unwrap_or(1),
                    _ => 0,
                };
                Some(byte - initial_byte - pending)
            }
            _ => None,
        };
        if let Some(bytes) = bytes { format!("{message} at byte {bytes}") } else { message }
    }
}

impl<'a, 'r, 'm, 'b, 'g> Reader<'a, 'r, 'm, 'b, 'g> {
    fn begin(m: &'r mut Mx<'m, 'b, Vm>, gc: Option<Gc<'g, 'b>>, input: Input<'a>, locate: Option<usize>) -> (Self, usize) {
        let (mark, unibyte) = input.start(m);
        let shorthands = m.leaf((), build::shorthands);
        let reader = Self {
            m,
            gc,
            input,
            locate,
            unibyte,
            shorthands,
            token: Vec::new(),
            items: Vec::new(),
            literal: Vec::new(),
            at: 0,
            lookahead: Lookahead::Empty,
            error: None,
            labels: BTreeMap::new(),
            signal: None,
            steps: crate::quit::Steps::default(),
            chunk: Chunk::default(),
            #[cfg(test)]
            collect_subforms: false,
        };
        (reader, mark)
    }
}

/// One read of INPUT, under GC when it may call Lisp: THEN gets what it read
/// (`super::Read`) at once, in a leaf, the read's roots already released, as
/// a request's value goes straight to its leaf, with where the form began
/// past whitespace and comments, which a read that failed has too.
pub(super) fn read_input<'b, B: Plain, R: Plain>(m: &mut Mx<'_, 'b, Vm>, gc: Option<Gc<'_, 'b>>, (input, locate): (Input<'_>, Option<usize>), b: B,
    then: impl FnOnce(&mut Vm, B, super::Read, usize) -> R + Copy + 'static) -> R {
    let initial_byte = match &input { Input::String { byte, .. } => *byte, _ => 0 };
    let (mut reader, mark) = Reader::begin(m, gc, input, locate);
    reader.space();
    let begin = reader.at;
    let result = if reader.peek().is_none() {
        Ok(None)
    } else {
        reader.form(0).map(|root| Some((root, begin, reader.at)))
    };
    let result = result.and_then(|r| {
        reader.finish()?;
        Ok(r)
    });
    let result = result.map_err(|message| reader.locate_error(initial_byte, message));
    // A buffer stream is left where the read reached, whatever its outcome.
    let result = match (reader.commit(), result) {
        (Err(e), Ok(_)) => Err(e),
        (_, result) => result,
    };
    // Where a string stream's read stopped, for the next read from there
    // (`read-from-string` with a start), unless Lisp may have changed it.
    let reached = match reader.input {
        Input::String { root, byte, character, cacheable: true, .. } => Some((root, character, byte)),
        _ => None,
    };
    reader.m.leaf(((result, begin), reader.signal, (mark, reached), b), move |vm, ((result, begin), signal, (mark, reached), b)| {
        if let Some((root, character, byte)) = reached {
            vm.note_string_offset(vm.mutator.external_roots[root], character, byte);
        }
        let read = match result {
            Ok(found) => Ok(found.map(|(root, begin, end)| (vm.mutator.external_roots[root], begin, end))),
            Err(message) => {
                let signal = signal.and_then(|root| vm.cons_pair(vm.mutator.external_roots[root]).ok());
                Err((message, signal.or_else(|| vm.pending_eval_escape())))
            }
        };
        vm.mutator.external_roots.truncate(mark);
        then(vm, b, read, begin)
    })
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
