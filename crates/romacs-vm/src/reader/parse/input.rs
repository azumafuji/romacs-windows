//! Stream cursors and one-character lookahead. Only the reader can refill
//! a cursor or call Lisp. Scanning held text uses the input alone.
use super::{Reader, atom_start, build, delimiter, whitespace};
use crate::gc::RootFrame;
use crate::lstring::MAX_CHAR;
use crate::reader::chunk::{CHUNK_FIRST, Chunk, DIRECT_FIRST};
use crate::{Result, Vm};

pub(in crate::reader) enum Input<'a> {
    /// GNU internal multibyte text: UTF-8 plus the 4- and 5-byte forms of
    /// characters above U+10FFFF and the 2-byte raw-byte forms.
    Host {
        text: &'a [u8],
        byte: usize,
    },
    String {
        root: usize,
        chunk: Chunk,
        direct: usize,
        character: usize,
        end: usize,
        unibyte: bool,
        /// Lisp can mutate the string, invalidating the cached byte offset.
        cacheable: bool,
    },
    /// A buffer, read from its point, or a marker, from its position.
    Buffer {
        root: usize,
        unibyte: bool,
        chunk: Option<Chunk>,
    },
    Function {
        root: usize,
    },
}

impl Input<'_> {
    pub(in crate::reader) fn string(root: usize, byte: usize, range: std::ops::Range<usize>, unibyte: bool) -> Self {
        Self::String {
            root, chunk: Chunk::at(byte), direct: 0, character: range.start,
            end: range.end, unibyte, cacheable: true,
        }
    }

    /// GNU captures the source representation before a read can call Lisp.
    pub(super) fn unibyte(&self) -> bool {
        matches!(self, Self::String { unibyte: true, .. } | Self::Buffer { unibyte: true, .. })
    }

    /// Take one ASCII host character or an already decoded character.
    /// A string refill stops at END, so no held character can cross it.
    #[inline]
    fn take_held(&mut self) -> Option<u32> {
        match self {
            Self::Host { text, byte } => {
                let c = *text.get(*byte).filter(|c| c.is_ascii())?;
                *byte += 1;
                Some(u32::from(c))
            }
            Self::String { chunk, character, .. } => {
                let c = chunk.next()?;
                *character += 1;
                Some(c)
            }
            Self::Buffer { chunk, .. } => chunk.as_mut()?.next(),
            Self::Function { .. } => None,
        }
    }

    /// Bytes consumed on the host, characters on Lisp streams.
    fn run_held(&mut self, keep: &impl Fn(u32) -> bool, take: &mut impl FnMut(u32)) -> usize {
        match self {
            Self::Host { text, byte } => {
                let start = *byte;
                while let Some((c, width)) = text.get(*byte..).and_then(crate::lstring::decode_char) {
                    if !keep(c) { break; }
                    *byte += width;
                    take(c);
                }
                *byte - start
            }
            Self::String { chunk, character, .. } => {
                let n = chunk.run(keep, take);
                *character += n;
                n
            }
            Self::Buffer { chunk: Some(chunk), .. } => chunk.run(keep, take),
            _ => 0,
        }
    }

    /// Advance only when the entire plain atom and its delimiter are held.
    pub(super) fn plain_atom(&mut self, token: &mut Vec<u8>) -> Option<usize> {
        token.clear();
        match self {
            Self::Host { text, byte } => {
                let n = plain_atom(text[*byte..].iter().map(|&b| u32::from(b)), token)?;
                *byte += n;
                Some(n)
            }
            Self::String { chunk, character, .. } => {
                let n = plain_atom(chunk.codes(), token)?;
                chunk.advance_ascii(n);
                *character += n;
                Some(n)
            }
            Self::Buffer { chunk, .. } => {
                let chunk = chunk.as_mut()?;
                let n = plain_atom(chunk.codes(), token)?;
                chunk.advance_ascii(n);
                Some(n)
            }
            Self::Function { .. } => None,
        }
    }
}

/// `Reader::atoms_held`'s scan of CODES: ASCII whitespace, then a plain
/// atom's characters, copied to TOKEN, up to a held delimiter. How many
/// characters both take, or None when CODES hold no plain atom whole.
fn plain_atom(mut codes: impl Iterator<Item = u32>, token: &mut Vec<u8>) -> Option<usize> {
    let mut count = 0;
    let mut c = codes.next()?;
    while whitespace(c) {
        count += 1;
        c = codes.next()?;
    }
    if c >= 128 || c == 92 || !atom_start(c) {
        return None;
    }
    loop {
        token.push(u8::try_from(c).ok()?);
        count += 1;
        c = codes.next()?;
        if c >= 128 || c == 92 {
            return None;
        }
        if delimiter(c) {
            return Some(count);
        }
    }
}

/// Bytes CODE occupies in GNU internal text.
fn host_width(code: u32) -> usize {
    crate::lstring::char_string(code, &mut [0; 5])
}

/// EOF from a function stream holds only until the current form ends.
#[derive(Clone, Copy)]
pub(super) enum Lookahead {
    Empty,
    Character(u32),
    End,
}

impl Lookahead {
    pub(super) fn clear_end(&mut self) {
        if matches!(self, Self::End) {
            *self = Self::Empty;
        }
    }
}

impl Reader<'_, '_, '_, '_, '_> {
    /// FRAME's function called on the rest of it (a stream's function, or
    /// `char-from-name`), and the frame dropped: its unsigned character code, if any.
    /// A read without the permission refuses: it reads Romacs's own text.
    pub(super) fn call(&mut self, frame: RootFrame) -> Result<Option<u32>> {
        // Lisp may move the stream or change its text: leave the position
        // where the read has reached, and read on afresh after.
        self.commit_buffer()?;
        if let Input::String { chunk, cacheable, .. } = &mut self.input {
            *chunk = Chunk::at(chunk.byte);
            *cacheable = false;
        }
        let called = match self.gc.as_mut() {
            Some(gc) => crate::threaded::call_frame(self.m, gc.by_ref(), &frame, (), |_, (), value| value.map(crate::Value::integer_value)),
            None => Err("this read calls no Lisp: no function stream, and no `\\N{NAME}' by name".into()),
        };
        self.m.leaf(frame, Vm::drop_frame);
        self.shorthands = self.m.leaf((), build::shorthands);
        Ok(called?.and_then(|code| u32::try_from(code).ok()))
    }
    /// Scan runs in place, falling back to `next` at each refill.
    /// Leave the first character KEEP refuses as the lookahead.
    pub(super) fn run(&mut self, keep: impl Fn(u32) -> bool, mut take: impl FnMut(u32)) {
        loop {
            if matches!(self.lookahead, Lookahead::Empty) && self.error.is_none() {
                self.at += self.input.run_held(&keep, &mut take);
            }
            match self.peek() {
                Some(c) if keep(c) && self.next().is_ok() => take(c),
                _ => return,
            }
        }
    }

    #[inline]
    pub(super) fn get(&mut self) -> Result<Option<u32>> {
        match self.input.take_held() {
            Some(c) => Ok(Some(c)),
            None => self.get_slow(),
        }
    }

    /// Only reached with no held character. Short string reads bypass
    /// allocation. A buffer's first refill also resolves its point or marker.
    #[inline(never)]
    fn get_slow(&mut self) -> Result<Option<u32>> {
        match &mut self.input {
            Input::Host { text, byte } => {
                if *byte >= text.len() { return Ok(None); }
                let (c, width) = crate::lstring::decode_char(&text[*byte..]).ok_or("invalid source character")?;
                *byte += width;
                Ok(Some(c))
            }
            Input::String { root, chunk, character, end, direct, .. } => {
                if *character >= *end { return Ok(None); }
                let c = if *direct < DIRECT_FIRST {
                    *direct += 1;
                    let (c, width) = self.m.leaf((*root, chunk.byte), build::string_char)?;
                    chunk.byte += width;
                    c
                } else {
                    let n = chunk.want.min(*end - *character);
                    let chars = self.m.leaf((*root, chunk.byte, n), build::string_chars)?;
                    chunk.refilled(chars, n);
                    chunk.next().ok_or("string stream changed length")?
                };
                *character += 1;
                Ok(Some(c))
            }
            Input::Function { root } => {
                let frame = self.m.leaf((*root, None), build::stream_call)?;
                Ok(self.call(frame)?.filter(|&code| code <= MAX_CHAR))
            }
            Input::Buffer { root, chunk, .. } => {
                let at = chunk.as_ref().map(|c| c.byte);
                let n = chunk.as_ref().map_or(CHUNK_FIRST, |c| c.want);
                let (byte, chars) = self.m.leaf((*root, at, n), build::buffer_chars)?;
                let cursor = chunk.get_or_insert_with(|| Chunk::at(byte));
                cursor.refilled(chars, n);
                Ok(cursor.next())
            }
        }
    }

    /// Publish the consumed bytes to point or the marker. The next buffer
    /// read must start there, even if a callback moves the stream.
    #[inline]
    pub(super) fn commit_buffer(&mut self) -> Result<()> {
        if let Input::Buffer { root, chunk, .. } = &mut self.input
            && let Some(cursor) = chunk {
            self.m.leaf((*root, cursor.byte), build::buffer_commit)?;
            *chunk = None;
        }
        Ok(())
    }

    pub(super) fn unget(&mut self, c: u32) -> Result<()> {
        match &mut self.input {
            Input::Host { byte, .. } => *byte -= host_width(c),
            Input::String { root, chunk, character, .. } => {
                if !chunk.back() {
                    chunk.byte -= self.m.leaf((*root, c), build::string_width)?;
                }
                *character -= 1;
            }
            Input::Function { root } => {
                let frame = self.m.leaf((*root, Some(c)), build::stream_call)?;
                self.call(frame)?;
            }
            // Every buffer character, including a refill's first, comes
            // from Chunk::next. Unread precedes any call that drops it.
            Input::Buffer { chunk, .. } => {
                if !chunk.as_mut().is_some_and(Chunk::back) {
                    return Err("reader unread before buffer start".into());
                }
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn peek(&mut self) -> Option<u32> {
        if matches!(self.lookahead, Lookahead::Empty) && self.error.is_none() {
            self.lookahead = self.read_ahead();
        }
        match self.lookahead {
            Lookahead::Character(c) => Some(c),
            _ => None,
        }
    }

    /// Keep a stream error until the reader consumes it or finishes the form.
    #[inline(never)]
    fn read_ahead(&mut self) -> Lookahead {
        match self.get() {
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
    pub(super) fn next(&mut self) -> Result<u32> {
        let Some(c) = self.peek() else {
            return Err(self.missing_character());
        };
        self.lookahead = Lookahead::Empty;
        self.at += match self.input {
            Input::Host { .. } if c >= 128 => host_width(c),
            _ => 1,
        };
        Ok(c)
    }

    #[cold]
    fn missing_character(&mut self) -> String {
        self.lookahead.clear_end();
        self.error.clone().unwrap_or_else(|| "end-of-file reading Lisp".into())
    }

    pub(super) fn unread_lookahead(&mut self) -> Result<()> {
        if let Lookahead::Character(c) = self.lookahead {
            self.lookahead = Lookahead::Empty;
            self.unget(c)?;
        }
        Ok(())
    }
    pub(super) fn finish(&mut self) -> Result<()> {
        self.unread_lookahead()?;
        if let Some(e) = self.error.take() {
            Err(e)
        } else {
            Ok(())
        }
    }
    pub(super) fn locate_error(&mut self, initial_byte: usize, message: String) -> String {
        let bytes = match &self.input {
            Input::Host { .. } => Some(self.at),
            Input::String { chunk, root, .. } => {
                let pending = match self.lookahead {
                    Lookahead::Character(code) => self.m.leaf((*root, code), build::string_width).unwrap_or(1),
                    _ => 0,
                };
                Some(chunk.byte - initial_byte - pending)
            }
            _ => None,
        };
        if let Some(bytes) = bytes { format!("{message} at byte {bytes}") } else { message }
    }
}
