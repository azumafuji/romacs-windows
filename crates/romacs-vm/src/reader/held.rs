//! Scans of characters already in the source or a decoded chunk.
//! These loops neither refill the stream nor enter Lisp.
use super::{CharacterCode, Input, Lookahead, Reader};

/// `Reader::atoms_held`'s scan of CODES: ASCII whitespace, then a plain
/// atom's characters, copied to TOKEN, up to a held delimiter. How many
/// characters both take, or None when CODES hold no plain atom whole.
fn plain_atom(mut codes: impl Iterator<Item = u32>, token: &mut Vec<u8>) -> Option<usize> {
    let mut count = 0;
    let mut c = codes.next()?;
    while c < 128 && c.is_ascii_whitespace() {
        count += 1;
        c = codes.next()?;
    }
    if c >= 128 || c == 92 || !Reader::atom_start(c) {
        return None;
    }
    loop {
        token.push(u8::try_from(c).ok()?);
        count += 1;
        c = codes.next()?;
        if c >= 128 || c == 92 {
            return None;
        }
        if Reader::delimiter(c) {
            return Some(count);
        }
    }
}

impl Reader<'_, '_, '_, '_, '_> {
    /// `run`'s characters held in hand: decoded in place from host text, or
    /// taken from the chunk. Each moves the position as `get` and `next`
    /// would. Nothing while a lookahead or an error is pending, or from a
    /// function stream.
    pub(super) fn run_held(&mut self, keep: &impl Fn(u32) -> bool, take: &mut impl FnMut(u32)) {
        if !matches!(self.lookahead, Lookahead::Empty) || self.error.is_some() {
            return;
        }
        let Self { input, chunk, at, .. } = self;
        match input {
            Input::Host { text, byte } => {
                while let Some((c, width)) = text.get(*byte..).and_then(crate::lstring::decode_char) {
                    if !keep(c) {
                        break;
                    }
                    *byte += width;
                    *at += width;
                    take(c);
                }
            }
            Input::String { byte, character, end, .. } => {
                while *character < *end && let Some(&(c, width)) = chunk.chars.get(chunk.taken) {
                    if !keep(c) {
                        break;
                    }
                    chunk.taken += 1;
                    *character += 1;
                    *byte += usize::from(width);
                    *at += 1;
                    take(c);
                }
            }
            Input::Buffer { .. } => {
                let Some(mut byte) = chunk.at else { return };
                while let Some(&(c, width)) = chunk.chars.get(chunk.taken) {
                    if !keep(c) {
                        break;
                    }
                    chunk.taken += 1;
                    byte += usize::from(width);
                    *at += 1;
                    take(c);
                }
                chunk.at = Some(byte);
            }
            Input::Function { .. } => {}
        }
    }
    /// The next character, when host text holds it as ASCII or the chunk
    /// holds it: taken, the position moved as `get` moves it.
    #[inline]
    pub(super) fn take_held(&mut self) -> Option<u32> {
        let Self { input, chunk, .. } = self;
        match input {
            Input::Host { text, byte } => {
                let c = *text.get(*byte).filter(|c| c.is_ascii())?;
                *byte += 1;
                Some(u32::from(c))
            }
            Input::String { byte, character, end, .. } => {
                if *character >= *end {
                    return None;
                }
                let (c, width) = chunk.next()?;
                *character += 1;
                *byte += usize::from(width);
                Some(c)
            }
            Input::Buffer { .. } => {
                let at = chunk.at?;
                let (c, width) = chunk.next()?;
                chunk.at = Some(at + usize::from(width));
                Some(c)
            }
            Input::Function { .. } => None,
        }
    }
    /// The next character when host text or the chunk holds it, not taken.
    #[inline]
    pub(super) fn held(&self) -> Option<u32> {
        match &self.input {
            Input::Host { text, byte } => text.get(*byte).map(|&c| u32::from(c)),
            Input::String { character, end, .. } if character < end => self.chunk.chars.get(self.chunk.taken).map(|&(c, _)| c),
            Input::Buffer { .. } if self.chunk.at.is_some() => self.chunk.chars.get(self.chunk.taken).map(|&(c, _)| c),
            _ => None,
        }
    }
    /// Scan one complete plain atom, advancing only on success.
    pub(super) fn take_plain_atom(&mut self) -> bool {
        let Self { input, chunk, token, .. } = self;
        token.clear();
        // Whitespace and the token, both ASCII so one byte each.
        let taken = match input {
            Input::Host { text, byte } => plain_atom(text[*byte..].iter().map(|&b| u32::from(b)), token),
            Input::String { character, end, .. } => {
                let held = &chunk.chars[chunk.taken..];
                plain_atom(held[..held.len().min(*end - *character)].iter().map(|&(c, _)| c), token)
            }
            Input::Buffer { .. } if chunk.at.is_some() => plain_atom(chunk.chars[chunk.taken..].iter().map(|&(c, _)| c), token),
            _ => None,
        };
        let Some(taken) = taken else { return false };
        match &mut self.input {
            Input::Host { byte, .. } => *byte += taken,
            Input::String { byte, character, .. } => {
                *byte += taken;
                *character += taken;
                self.chunk.taken += taken;
            }
            Input::Buffer { .. } => {
                self.chunk.at = self.chunk.at.map(|at| at + taken);
                self.chunk.taken += taken;
            }
            Input::Function { .. } => unreachable!(),
        }
        self.at += taken;
        true
    }
}
