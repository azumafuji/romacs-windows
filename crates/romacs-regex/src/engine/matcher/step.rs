//! The per-character tests every engine shares (the backtracker, the Pike
//! VM and the DFA): reading a character, `anychar`, `exactn`, charsets,
//! syntax and category specs, and the word and symbol assertions.  One
//! implementation of each predicate is what keeps the Pike VM and the DFA
//! byte-exact with the backtracker on case folding, multibyte text,
//! charsets, syntax classes, categories and boundaries.
//!
//! GNU: `re_match_2_internal`'s character macros (`PREFETCH`,
//! `WORDCHAR_P`, `AT_WORD_BOUNDARY`) and `execute_charset` in
//! regex-emacs.c.

use crate::emacs_char;
use crate::engine::class::{
    PosixClassCaseMode, posix_class_matches, regex_char_to_unibyte, regex_scalar_char,
    regex_unibyte_to_char,
};
use crate::engine::opcode::{CHARSET_ASCII_CLASSES, RegexOp, extract_number_u16};
use crate::engine::pattern::CompiledPattern;
use crate::engine::syntax::SyntaxLookup;
use crate::engine::translate::re_tr;
use crate::syntax_class::SyntaxClass;

/// The immutable input to one match. Both VMs read the same text and
/// assertions, even when the linear VM walks the rewind view of the code.
#[derive(Clone, Copy)]
pub(crate) struct Subject<'a> {
    pub(crate) pattern: &'a CompiledPattern,
    pub(crate) text: &'a [u8],
    pub(crate) stop: usize,
    pub(crate) syntax: &'a dyn SyntaxLookup,
    pub(crate) point: usize,
}

impl Subject<'_> {
    #[inline]
    pub(crate) fn assertion(&self, op: RegexOp, d: usize) -> bool {
        match op {
            RegexOp::BegLine => d == 0 || self.text[d - 1] == b'\n',
            RegexOp::EndLine => d >= self.text.len() || self.text[d] == b'\n',
            RegexOp::BegBuf => d == 0,
            RegexOp::EndBuf => d == self.text.len(),
            RegexOp::AtDot => d == self.point,
            _ => evaluate_syntax_assertion(
                SyntaxAssertion::from_regex_op(op),
                self.text,
                d,
                self.stop,
                self.pattern.target_multibyte(),
                self.syntax,
            ),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "gate regex_probe word-class used about 10% more instructions with a plain #[inline] syntax test (perf, 2026-12-14)"
    )]
    #[inline(always)]
    pub(crate) fn spec(&self, op: RegexOp, code: &[u8], pc: usize, d: usize) -> Option<usize> {
        if d >= self.stop {
            return None;
        }
        let (ch, len) = re_text_char(self.text, d, self.pattern.target_multibyte())?;
        let hit = match op {
            RegexOp::CategorySpec | RegexOp::NotCategorySpec => {
                let member = self
                    .syntax
                    .char_has_category(regex_scalar_char(ch), code[pc + 1]);
                member != (op == RegexOp::NotCategorySpec)
            }
            RegexOp::SyntaxSpec | RegexOp::NotSyntaxSpec | RegexOp::SyntaxSpecSet => {
                let ch = emacs_char::EmacsChar::from_code_unchecked(ch);
                let class = self.syntax.emacs_char_syntax_at(ch, d) as u8;
                if op == RegexOp::SyntaxSpecSet {
                    (extract_number_u16(code, pc + 1) >> class) & 1 != 0
                } else {
                    (class == code[pc + 1]) != (op == RegexOp::NotSyntaxSpec)
                }
            }
            _ => return None,
        };
        hit.then_some(len)
    }

    /// `AnyChar` (`.`): match any character except newline.  Returns the byte
    /// length of the consumed char on success.  Mirrors the `AnyChar` arm.
    #[inline]
    pub(crate) fn any_char(&self, d: usize) -> Option<usize> {
        let text = self.text;
        let stop = self.stop;
        let target_multibyte = self.pattern.target_multibyte();
        let translate = self.pattern.translation();
        if d >= stop {
            return None;
        }
        let (buf_ch, buf_len) = re_text_char(text, d, target_multibyte)?;
        if re_tr(translate, buf_ch) == '\n' as u32 {
            return None;
        }
        Some(buf_len)
    }

    /// Match ONE character of an `Exactn` literal at literal byte offset
    /// `lit_off` against the input char at `d`.  Returns `(pattern_advance,
    /// text_advance)` on success.  Mirrors one iteration of the `Exactn` arm's
    /// inner loop, including the unibyte/multibyte + case-fold subtleties.
    #[inline]
    pub(crate) fn literal_char(
        &self,
        lit: &[u8],
        lit_off: usize,
        d: usize,
    ) -> Option<(usize, usize)> {
        let text = self.text;
        let stop = self.stop;
        let target_multibyte = self.pattern.target_multibyte();
        let pattern_multibyte = self.pattern.multibyte();
        let translate = self.pattern.translation();
        if d >= stop {
            return None;
        }
        // ASCII fast path — an ASCII literal byte is the same character in
        // every representation mix (pattern/text, unibyte/multibyte), always
        // one byte long on both sides; when the text byte's case translation
        // also stays ASCII the whole test is one translate + one compare.
        // Translations that leave ASCII (exotic case tables) fall through to
        // the full path below, which recomputes from scratch.
        let ascii_pat_byte = lit[lit_off];
        if ascii_pat_byte < 0x80
            && let Some(&text_byte) = text.get(d)
            && text_byte < 0x80
        {
            let translated = re_tr(translate, u32::from(text_byte));
            if translated < 0x80 {
                return (translated == u32::from(ascii_pat_byte)).then_some((1, 1));
            }
        }
        let (buf_ch, buf_len) = re_text_char(text, d, target_multibyte)?;
        if target_multibyte {
            let (pat_ch, pat_len) = if pattern_multibyte {
                emacs_char::string_char(&lit[lit_off..])
            } else {
                (regex_unibyte_to_char(lit[lit_off]), 1)
            };
            if re_tr(translate, buf_ch) != pat_ch {
                return None;
            }
            Some((pat_len, buf_len))
        } else {
            let (pat_byte, pat_advance) = if pattern_multibyte {
                let (pat_ch, pat_len) = emacs_char::string_char(&lit[lit_off..]);
                let byte = regex_char_to_unibyte(pat_ch)?;
                (byte, pat_len)
            } else {
                (lit[lit_off], 1)
            };
            let buf_byte = text[d];
            let translated = if buf_byte.is_ascii() {
                regex_char_to_unibyte(re_tr(translate, u32::from(buf_byte))).unwrap_or(buf_byte)
            } else {
                buf_byte
            };
            if translated != pat_byte {
                return None;
            }
            Some((pat_advance, 1))
        }
    }

    /// One ASCII byte normally needs only a translation and a bitmap
    /// test. Consult classes only when they could widen the bitmap.
    #[expect(
        clippy::inline_always,
        reason = "gate regex_probe string-lit used about 10% more instructions with a plain #[inline] bitmap test (perf, 2026-12-14)"
    )]
    #[inline(always)]
    pub(crate) fn charset(&self, pc: usize, d: usize) -> Option<usize> {
        if d >= self.stop {
            return None;
        }
        let byte = *self.text.get(d)?;
        if byte.is_ascii() {
            let code = re_tr(self.pattern.translation(), u32::from(byte));
            if code < 0x80 {
                let bytes = &self.pattern.buffer;
                let flags = bytes[pc + 1];
                let len = usize::from(flags & !CHARSET_ASCII_CLASSES);
                let idx = code as usize / 8;
                let hit = idx < len && (bytes[pc + 2 + idx] >> (code % 8)) & 1 != 0;
                let negate = bytes[pc] == RegexOp::CharsetNot as u8;
                let admitted = hit
                    || (flags & CHARSET_ASCII_CLASSES != 0
                        && self.class_matches(pc, d, u32::from(byte)));
                return (admitted != negate).then_some(1);
            }
        }
        self.charset_slow(pc, d)
    }

    /// POSIX classes test the input code before translation.
    #[inline(never)]
    fn class_matches(&self, pc: usize, d: usize, original: u32) -> bool {
        self.pattern
            .charset_class_bits
            .get(&pc)
            .is_some_and(|&bits| {
                let mode = PosixClassCaseMode::from_translation(self.pattern.translation());
                posix_class_matches(original, bits, Some(d), self.syntax, mode)
            })
    }

    /// Check wide codes and unusual case mappings.
    #[inline(never)]
    fn charset_slow(&self, charset_op_pos: usize, d: usize) -> Option<usize> {
        let pattern = self.pattern;
        let text = self.text;
        let target_multibyte = self.pattern.target_multibyte();
        let translate = self.pattern.translation();
        let bytecode = &pattern.buffer;
        let negate = bytecode[charset_op_pos] == RegexOp::CharsetNot as u8;
        let bitmap_len = bytecode[charset_op_pos + 1] as usize & 0x7F;
        let bitmap_start = charset_op_pos + 2;

        let (orig_ch, ch_len) = re_text_char(text, d, target_multibyte)?;
        let translated = if target_multibyte || !emacs_char::char_byte8_p(orig_ch) {
            re_tr(translate, orig_ch)
        } else {
            orig_ch
        };
        let class_hit = || self.class_matches(charset_op_pos, d, orig_ch);
        let in_set = if let Some(byte) = regex_char_to_unibyte(translated) {
            let c = usize::from(byte);
            let bitmap_hit =
                c / 8 < bitmap_len && (bytecode[bitmap_start + c / 8] >> (c % 8)) & 1 != 0;
            bitmap_hit || (byte.is_ascii() && class_hit())
        } else {
            // A unibyte translation that escapes the bitmap keeps the
            // original code for the range lookup, as in GNU execute_charset.
            let code = if target_multibyte {
                translated
            } else {
                orig_ch
            };
            pattern
                .multibyte_charsets
                .get(&charset_op_pos)
                .is_some_and(|ranges| ranges.iter().any(|&(lo, hi)| code >= lo && code <= hi))
                || class_hit()
        };
        (negate != in_set).then_some(ch_len)
    }
}

/// Decode the Emacs character at `pos` (mirrors the `text_char` closure).
#[inline]
pub fn re_text_char(text: &[u8], pos: usize, target_multibyte: bool) -> Option<(u32, usize)> {
    if pos >= text.len() {
        return None;
    }
    if target_multibyte {
        Some(emacs_char::string_char(&text[pos..]))
    } else {
        Some((regex_unibyte_to_char(text[pos]), 1))
    }
}

/// Start byte of the character before `pos` (mirrors `prev_char_start`).
#[inline]
pub(crate) fn re_prev_char_start(text: &[u8], pos: usize, target_multibyte: bool) -> Option<usize> {
    if pos == 0 {
        return None;
    }
    if !target_multibyte {
        return Some(pos - 1);
    }
    let mut p = pos - 1;
    while p > 0 && (text[p] & 0xC0) == 0x80 {
        p -= 1;
    }
    Some(p)
}

/// Character and syntax class at `pos`.  Keeping the character lets GNU word
/// boundaries distinguish adjacent word constituents from different scripts.
#[inline]
fn re_char_and_syntax(
    text: &[u8],
    pos: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> Option<(emacs_char::EmacsChar, SyntaxClass)> {
    re_text_char(text, pos, target_multibyte).map(|(c, _)| {
        let c = emacs_char::EmacsChar::from_code_unchecked(c);
        (c, syntax.emacs_char_syntax_at(c, pos))
    })
}

/// Is the char at `pos` a word OR symbol constituent?  (`false` past the ends.)
#[inline]
fn re_char_is_symbol(
    text: &[u8],
    pos: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    re_text_char(text, pos, target_multibyte).is_some_and(|(c, _)| {
        let s = syntax.emacs_char_syntax_at(emacs_char::EmacsChar::from_code_unchecked(c), pos);
        s == SyntaxClass::Word || s == SyntaxClass::Symbol
    })
}

/// `\b` word boundary (mirrors GNU `regex-emacs.c` `case wordbound`).
#[inline]
fn assert_word_boundary(
    text: &[u8],
    d: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    // GNU Case 1 (regex-emacs.c:4972-4974): a position at the beginning or end
    // of the searched region is *unconditionally* a word boundary — `\b`
    // succeeds and `\B` fails there, regardless of the adjacent character's
    // word syntax.  The previous neighbour-only computation treated the missing
    // edge character as non-word, so `\b` wrongly failed (and `\B` matched) at
    // the edges of a string / accessible buffer region whenever the adjacent
    // character was not a word constituent (e.g. `\b` on "." or the empty
    // string).  `d == 0` is AT_STRINGS_BEG and `d == text.len()` is
    // AT_STRINGS_END (the same edges `BegBuf` / `EndBuf` use).
    if d == 0 || d == text.len() {
        return true;
    }
    let previous = re_prev_char_start(text, d, target_multibyte)
        .and_then(|p| re_char_and_syntax(text, p, target_multibyte, syntax));
    let current = re_char_and_syntax(text, d, target_multibyte, syntax);
    match (previous, current) {
        (Some((_, previous)), Some((_, current))) => {
            (previous == SyntaxClass::Word) != (current == SyntaxClass::Word)
        }
        _ => false,
    }
}

/// `\<` word beginning.
#[inline]
fn assert_word_beg(
    text: &[u8],
    d: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    let Some((_, SyntaxClass::Word)) = re_char_and_syntax(text, d, target_multibyte, syntax) else {
        return false;
    };
    re_prev_char_start(text, d, target_multibyte)
        .and_then(|p| re_char_and_syntax(text, p, target_multibyte, syntax))
        .is_none_or(|(_, class)| class != SyntaxClass::Word)
}

/// `\>` word end.
#[inline]
fn assert_word_end(
    text: &[u8],
    d: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    let Some(previous) = re_prev_char_start(text, d, target_multibyte)
        .and_then(|p| re_char_and_syntax(text, p, target_multibyte, syntax))
    else {
        return false;
    };
    let (_, SyntaxClass::Word) = previous else {
        return false;
    };
    re_char_and_syntax(text, d, target_multibyte, syntax)
        .is_none_or(|(_, class)| class != SyntaxClass::Word)
}

/// `\_<` symbol beginning.
#[inline]
fn assert_sym_beg(
    text: &[u8],
    d: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    let prev_sym = re_prev_char_start(text, d, target_multibyte)
        .is_some_and(|p| re_char_is_symbol(text, p, target_multibyte, syntax));
    let curr_sym = re_char_is_symbol(text, d, target_multibyte, syntax);
    !prev_sym && curr_sym
}

/// `\_>` symbol end.
#[inline]
fn assert_sym_end(
    text: &[u8],
    d: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    let prev_sym = re_prev_char_start(text, d, target_multibyte)
        .is_some_and(|p| re_char_is_symbol(text, p, target_multibyte, syntax));
    let curr_sym = re_char_is_symbol(text, d, target_multibyte, syntax);
    prev_sym && !curr_sym
}

/// Zero-width syntax assertions and their GNU match-limit protocol.
///
/// GNU's `wordbeg` and `symbeg` opcodes use the ordinary `PREFETCH`, so
/// inspecting the current character fails when `d == stop`.  Boundaries and
/// end assertions use `PREFETCH_NOLIMIT` (or only inspect the previous
/// character).  Keeping that distinction in one exhaustive enum evaluator
/// prevents the backtracking and Pike engines from choosing independently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyntaxAssertion {
    WordBoundary,
    NotWordBoundary,
    WordBeginning,
    WordEnd,
    SymbolBeginning,
    SymbolEnd,
}

impl SyntaxAssertion {
    pub(crate) fn from_regex_op(op: RegexOp) -> Self {
        match op {
            RegexOp::WordBound => Self::WordBoundary,
            RegexOp::NotWordBound => Self::NotWordBoundary,
            RegexOp::WordBeg => Self::WordBeginning,
            RegexOp::WordEnd => Self::WordEnd,
            RegexOp::SymBeg => Self::SymbolBeginning,
            RegexOp::SymEnd => Self::SymbolEnd,
            _ => unreachable!("{op:?} is not a zero-width syntax assertion"),
        }
    }
}

#[inline]
pub(crate) fn evaluate_syntax_assertion(
    assertion: SyntaxAssertion,
    text: &[u8],
    d: usize,
    stop: usize,
    target_multibyte: bool,
    syntax: &dyn SyntaxLookup,
) -> bool {
    match assertion {
        SyntaxAssertion::WordBoundary => assert_word_boundary(text, d, target_multibyte, syntax),
        SyntaxAssertion::NotWordBoundary => {
            !assert_word_boundary(text, d, target_multibyte, syntax)
        }
        SyntaxAssertion::WordBeginning => {
            d < stop && assert_word_beg(text, d, target_multibyte, syntax)
        }
        SyntaxAssertion::WordEnd => assert_word_end(text, d, target_multibyte, syntax),
        SyntaxAssertion::SymbolBeginning => {
            d < stop && assert_sym_beg(text, d, target_multibyte, syntax)
        }
        SyntaxAssertion::SymbolEnd => assert_sym_end(text, d, target_multibyte, syntax),
    }
}
