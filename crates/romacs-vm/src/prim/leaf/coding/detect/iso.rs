//! ISO-2022 escape, shift, composition and designation detection.
use super::super::category::{
    CATEGORY_ISO_7, CATEGORY_ISO_7_ELSE, CATEGORY_ISO_7_TIGHT, CATEGORY_ISO_8_1, CATEGORY_ISO_8_2, CATEGORY_ISO_8_ELSE,
};
use super::{DetectInfo, IsoContext, MASK_ISO, MASK_ISO_7_ELSE, MASK_ISO_7BIT, MASK_ISO_8_ELSE, MASK_ISO_8BIT};
use crate::prim::leaf::coding_mule::SINGLE_SHIFT;
use std::slice::Iter;

const ISO_FLAG_LATIN_EXTRA: i64 = 0x1000;
const MAX_COMPOSITION_COMPONENTS: i64 = 16;

impl IsoContext {
    fn flags(&self, category: usize) -> i64 {
        self.systems[category].as_ref().map_or(0, |(_, f)| *f)
    }
    /// `SAFE_CHARSET_P`.
    fn safe(&self, category: usize, id: usize) -> bool {
        self.systems[category].as_ref().is_some_and(|(safe, _)| safe.get(id).is_some_and(|&r| r != 255))
    }

    fn charset(&self, dimension: i64, chars96: bool, final_char: u8) -> Option<usize> {
        self.iso.iter().find(|(k, _)| *k == (dimension, chars96, i64::from(final_char))).map(|(_, id)| *id)
    }
}

/// coding.c `detect_coding_iso_2022` over BYTES from `HEAD_ASCII`.
pub(super) fn detect_iso_2022(bytes: &[u8], head_ascii: usize, cx: &IsoContext, info: &mut DetectInfo) -> bool {
    info.checked |= MASK_ISO;
    let mut scan = IsoScan { single_shifting: false, composition_count: -1, rejected: 0, found: 0 };
    let mut input = bytes[head_ascii..].iter();
    while scan.rejected != MASK_ISO {
        let Some(&c) = input.next() else { break };
        match c {
            0x1B | 0x0E | 0x0F | 0x8E | 0x8F if cx.inhibit_ied => (),
            0x1B => scan.escape(&mut input, cx),
            0x0E | 0x0F => {
                scan.single_shifting = false;
                scan.rejected |= MASK_ISO_7BIT | MASK_ISO_8BIT;
            }
            0x00..=0x7F => {
                scan.add_components(1);
                scan.single_shifting = false;
            }
            0x80..=0x9F => scan.control(c, cx),
            0xA0..=0xFF => scan.high_run(&mut input),
        }
    }
    info.rejected |= scan.rejected;
    info.found |= scan.found & !scan.rejected;
    scan.rejected != MASK_ISO
}

struct IsoScan {
    single_shifting: bool,
    composition_count: i64,
    rejected: u32,
    found: u32,
}

impl IsoScan {
    fn add_components(&mut self, count: i64) {
        if self.composition_count >= 0 {
            self.composition_count += count;
        }
    }

    fn escape(&mut self, input: &mut Iter<'_, u8>, cx: &IsoContext) {
        self.single_shifting = false;
        match input.next() {
            Some(b'N' | b'O') => {
                self.single_shifting = true;
                self.rejected |= MASK_ISO_7BIT | MASK_ISO_8BIT;
            }
            Some(b'1') => {
                if (0..=MAX_COMPOSITION_COMPONENTS).contains(&self.composition_count) {
                    self.composition_count = -1;
                    self.found |= MASK_ISO;
                }
            }
            Some(b'0' | b'2'..=b'4') => self.composition_count = 0,
            Some(&c) => self.designation(c, input, cx),
            None => (),
        }
    }

    fn designation(&mut self, first: u8, input: &mut Iter<'_, u8>, cx: &IsoContext) {
        let (dimension, reg) = if first == b'$' {
            let Some(&reg) = input.next() else { return };
            (2, reg)
        } else {
            (1, first)
        };
        let id = match reg {
            b'@'..=b'B' if dimension == 2 => cx.charset(2, false, reg),
            b'('..=b'/' => {
                let Some(&last) = input.next() else { return };
                if last >= 0x80 {
                    self.rejected |= MASK_ISO_7BIT | MASK_ISO_7_ELSE;
                }
                if !(b' '..0x80).contains(&last) {
                    return;
                }
                cx.charset(dimension, reg >= b',', last)
            }
            _ => {
                if reg >= 0x80 {
                    self.rejected |= MASK_ISO_7BIT | MASK_ISO_7_ELSE;
                }
                return;
            }
        };
        let Some(id) = id else { return };
        self.rejected |= MASK_ISO_8BIT;
        for category in [CATEGORY_ISO_7, CATEGORY_ISO_7_TIGHT, CATEGORY_ISO_7_ELSE, CATEGORY_ISO_8_ELSE] {
            if cx.safe(category, id) {
                self.found |= 1 << category;
            } else {
                self.rejected |= 1 << category;
            }
        }
    }

    fn control(&mut self, c: u8, cx: &IsoContext) {
        self.rejected |= MASK_ISO_7BIT | MASK_ISO_7_ELSE;
        if c == 0x9B {
            self.single_shifting = false;
            self.found |= MASK_ISO_8_ELSE;
        } else if c == 0x8E || c == 0x8F {
            self.single_shifting = false;
            for category in [CATEGORY_ISO_8_1, CATEGORY_ISO_8_2] {
                if cx.flags(category) & SINGLE_SHIFT != 0 {
                    self.found |= 1 << category;
                    self.single_shifting = true;
                }
            }
            if self.single_shifting {
                return;
            }
        }
        if !cx.latin_extra.as_ref().is_some_and(|table| table[usize::from(c)]) {
            self.rejected = MASK_ISO;
            return;
        }
        if cx.flags(CATEGORY_ISO_8_1) & ISO_FLAG_LATIN_EXTRA != 0 {
            self.found |= 1 << CATEGORY_ISO_8_1;
        } else {
            self.rejected |= 1 << CATEGORY_ISO_8_1;
        }
        self.rejected |= 1 << CATEGORY_ISO_8_2;
    }

    // An even run of 0xA0..0xFF codes may be ISO-8-2. An odd tail at EOF
    // may still be followed by the other byte in the next block.
    fn high_run(&mut self, input: &mut Iter<'_, u8>) {
        self.rejected |= MASK_ISO_7BIT | MASK_ISO_7_ELSE;
        self.found |= 1 << CATEGORY_ISO_8_1;
        if self.single_shifting || self.rejected & (1 << CATEGORY_ISO_8_2) != 0 {
            return;
        }
        let mut len = 1;
        while input.as_slice().first().is_some_and(|&c| c >= 0xA0) {
            input.next();
            len += 1;
        }
        if len & 1 == 1 && input.len() != 0 {
            self.rejected |= 1 << CATEGORY_ISO_8_2;
            self.add_components(len);
        } else {
            self.found |= 1 << CATEGORY_ISO_8_2;
            self.add_components(len / 2);
        }
    }
}
