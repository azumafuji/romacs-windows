//! A multibyte string's character/byte conversions, both ways, through its
//! two cursors (GNU's `string_char_to_byte` and `string_byte_to_char`): a
//! conversion starts from the nearest of the cursors, the start and the
//! end, and leaves its cursor there, so lookups at nearby offsets, as a walk
//! of the string's property runs makes, cost the characters stepped. A
//! distant seek keeps the last lookup even if it started from there.
//! Otherwise two readers inside the same half can evict each other.
//! Nearby steps advance their own cursor to retain interleaved walks.
use super::LispString;
use crate::coordinates::CharOffset;

impl LispString {
    #[inline]
    fn nearest_cursor(&self, target: usize) -> (usize, usize, usize) {
        let a = self.cursors[0].get();
        let z = self.cursors[1].get();
        let near = usize::from(target.abs_diff(z.0) < target.abs_diff(a.0));
        let (mut character, mut byte) = self.cursors[near].get();
        let mut slot = near;
        if target < target.abs_diff(character) {
            (character, byte, slot) = (0, 0, 1 - near);
        }
        if self.chars - target < target.abs_diff(character) {
            (character, byte, slot) = (self.chars, self.bytes.len(), 1 - near);
        }
        (character, byte, slot)
    }

    fn remember_offset(&self, slot: usize, distance: usize, offset: (usize, usize)) {
        // Preserve the other walk for strides local to this cursor.
        // Endpoints are always available, so never save one over a reader.
        let previous = self.cursors[0].get();
        let other = self.cursors[1].get();
        if slot == 1 || other.0 == 0 || other.0 == self.chars
            || distance > previous.0.abs_diff(other.0) / 2
        {
            self.cursors[1].set(previous);
        }
        self.cursors[0].set(offset);
    }

    /// Characters the next lookup would step, without moving either cursor.
    pub(crate) fn cursor_distance(&self, c: CharOffset) -> usize {
        if c.0 >= self.chars || !self.is_multibyte() || self.is_ascii() { return 0; }
        c.0.abs_diff(self.nearest_cursor(c.0).0)
    }

    pub(crate) fn byte_offset(&self, c: CharOffset) -> Option<usize> {
        let target = c.0;
        if target > self.chars {
            return None;
        }
        if !self.is_multibyte() || self.is_ascii() || target == 0 {
            return Some(target);
        }
        // The ends are known without a walk, and leave both cursors where
        // they are: a read at the start between reads in the middle does
        // not send the middle's cursor back to the start.
        if target == self.chars {
            return Some(self.bytes.len());
        }
        let (mut character, mut byte, slot) = self.nearest_cursor(target);
        let distance = target.abs_diff(character);
        #[cfg(test)]
        self.scanned
            .set(self.scanned.get() + target.abs_diff(character));
        let bytes = &self.bytes;
        while character < target {
            byte += 1;
            while byte < bytes.len() && bytes[byte] & 0xc0 == 0x80 {
                byte += 1;
            }
            character += 1;
        }
        while character > target {
            byte -= 1;
            while bytes[byte] & 0xc0 == 0x80 {
                byte -= 1;
            }
            character -= 1;
        }
        self.remember_offset(slot, distance, (target, byte));
        Some(byte)
    }

    /// The character that begins at byte B (the length for the end): None
    /// past the end or inside a character. Counted from the cursor nearest
    /// B by bytes, the start or the end, and kept as that cursor, as
    /// `byte_offset` keeps the one it starts from.
    pub(crate) fn char_of_byte(&self, b: usize) -> Option<usize> {
        let bytes = &self.bytes;
        if b > bytes.len() {
            return None;
        }
        if !self.is_multibyte() || self.is_ascii() || b == 0 {
            return Some(b);
        }
        if b == bytes.len() {
            return Some(self.chars);
        }
        if bytes.get(b).is_some_and(|&byte| byte & 0xc0 == 0x80) {
            return None;
        }
        let a = self.cursors[0].get();
        let z = self.cursors[1].get();
        let near = usize::from(b.abs_diff(z.1) < b.abs_diff(a.1));
        let (mut character, mut byte) = self.cursors[near].get();
        let mut slot = near;
        if b < b.abs_diff(byte) {
            (character, byte, slot) = (0, 0, 1 - near);
        }
        if bytes.len() - b < b.abs_diff(byte) {
            (character, byte, slot) = (self.chars, bytes.len(), 1 - near);
        }
        #[cfg(test)]
        self.scanned.set(self.scanned.get() + b.abs_diff(byte));
        let initial = character;
        let leads = |from: usize, to: usize| bytes[from..to].iter().filter(|&&byte| byte & 0xc0 != 0x80).count();
        let character = if byte <= b { character + leads(byte, b) } else { character - leads(b, byte) };
        self.remember_offset(slot, character.abs_diff(initial), (character, b));
        Some(character)
    }
}
