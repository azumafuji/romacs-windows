//! What the matcher asks its host about syntax and categories (`\w`,
//! `\sC`, `\cC`, word and symbol boundaries).
//!
//! GNU: the `SYNTAX` macro (syntax.h) and `CHAR_HAS_CATEGORY` (category.h)
//! as regex-emacs.c reads them.

use crate::emacs_char;
use crate::syntax_class::SyntaxClass;

pub trait SyntaxLookup {
    /// Return the syntax class of character `c` in the current syntax table.
    fn char_syntax(&self, c: char) -> SyntaxClass;

    /// Return the syntax class at byte `input_pos` in the matcher input.
    ///
    /// String matching and compile-time fastmaps use the position-independent
    /// default.  Buffer matching overrides this to honor `syntax-table` text
    /// properties at the corresponding absolute buffer byte.
    fn char_syntax_at(&self, c: char, input_pos: usize) -> SyntaxClass {
        let _ = input_pos;
        self.char_syntax(c)
    }

    /// Syntax of a full Emacs character. Byte8 keys must never be reduced to
    /// their corresponding Latin-1 scalar before indexing a syntax table.
    fn emacs_char_syntax(&self, c: emacs_char::EmacsChar) -> SyntaxClass {
        c.as_rust_char().map_or_else(
            || crate::standard_syntax_class_for_code(c.code()),
            |c| self.char_syntax(c),
        )
    }

    /// Position-aware syntax retaining byte8/non-Unicode table keys.
    fn emacs_char_syntax_at(&self, c: emacs_char::EmacsChar, input_pos: usize) -> SyntaxClass {
        c.as_rust_char().map_or_else(
            || self.emacs_char_syntax(c),
            |c| self.char_syntax_at(c, input_pos),
        )
    }

    /// Return true if character `c` belongs to category `cat`.
    fn char_has_category(&self, c: char, cat: u8) -> bool;

    /// Whether [`Self::char_syntax_at`] can answer differently from
    /// [`Self::char_syntax`] somewhere (`syntax-table` text properties).
    fn position_dependent(&self) -> bool {
        true
    }

    /// The end of the stretch of input positions from `pos` over which
    /// [`Self::char_syntax_at`] answers [`Self::char_syntax`] for every
    /// character (no `syntax-table` property applies there), or `pos` itself
    /// when one may apply at `pos`.  `usize::MAX` means nowhere past `pos`.
    ///
    /// The default is exact for any lookup: a position-independent one is
    /// plain everywhere, and a position-dependent one that cannot say where
    /// its properties lie is treated as propertized at every position.
    fn plain_syntax_until(&self, pos: usize) -> usize {
        if self.position_dependent() {
            pos
        } else {
            usize::MAX
        }
    }
}

/// Default syntax lookup — uses GNU's standard syntax-table definitions.
/// This is used when no buffer-specific syntax table is available
/// (e.g. in unit tests or string-only matching).
pub struct DefaultSyntaxLookup;

impl SyntaxLookup for DefaultSyntaxLookup {
    fn char_syntax(&self, c: char) -> SyntaxClass {
        crate::standard_syntax_class_for_char(c)
    }

    fn char_has_category(&self, c: char, cat: u8) -> bool {
        default_char_has_category(c, cat)
    }

    fn position_dependent(&self) -> bool {
        false
    }
}

/// Return whether character `c` belongs to the GNU regex category
/// `cat` (`\cX`).
///
/// GNU's category mechanism (`src/category.c`) gives each character
/// a 128-bit set of category memberships, populated at startup
/// time from `lisp/international/characters.el`. We don't ship the
/// full table; instead we hardcode the most common categories using
/// Unicode block ranges. The category mnemonics here are taken
/// directly from `lisp/international/characters.el` (the GNU
/// `(define-category ?X "...")` lines starting at line 37).
///
/// Audit finding #6 in `drafts/regex-search-audit.md` flagged that
/// only `\c|` worked. This implementation covers the categories the
/// CJK font-lock and bidi paths actually use.
#[must_use]
pub fn default_char_has_category(c: char, cat: u8) -> bool {
    let cp = c as u32;
    match cat {
        // |  -- "line breakable". GNU's `characters.el` adds this
        // for most CJK and fullwidth ranges; we use the practical
        // shortcut of "any non-ASCII char" which is what romacs
        // historically returned.
        b'|' => !c.is_ascii(),

        // a  -- ASCII. GNU `lisp/international/characters.el` assigns
        // category `a` to codepoints 32..127, not ASCII controls.
        b'a' => (0x20..=0x7f).contains(&cp),

        // A  -- 2-byte alnum. GNU populates this from CJK Latin /
        // fullwidth ASCII ranges. The practical shortcut is the
        // fullwidth ASCII alphanumeric block.
        b'A' => matches!(cp, 0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A),

        // l  -- Latin (a-z, A-Z and Latin-1/Extended letters).
        // r  -- Roman (Japanese context, same effective range).
        b'l' | b'r' => {
            c.is_ascii_alphabetic()
                || matches!(cp, 0x00C0..=0x00FF | 0x0100..=0x024F | 0x1E00..=0x1EFF)
        }

        // Greek and Coptic. The two-byte Greek category shares the range.
        b'g' | b'G' => matches!(cp, 0x0370..=0x03FF | 0x1F00..=0x1FFF),

        // y  -- Cyrillic.
        b'y' | b'Y' => matches!(cp, 0x0400..=0x052F),

        // b  -- Arabic.
        b'b' => matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF),

        // w  -- Hebrew.
        b'w' => matches!(cp, 0x0590..=0x05FF | 0xFB1D..=0xFB4F),

        // t  -- Thai.
        b't' => matches!(cp, 0x0E00..=0x0E7F),

        // o  -- Lao.
        b'o' => matches!(cp, 0x0E80..=0x0EFF),

        // q  -- Tibetan.
        b'q' => matches!(cp, 0x0F00..=0x0FFF),

        // i  -- Indian (Devanagari + related). GNU's actual table
        // covers more scripts; this is the most common one.
        b'i' => matches!(cp, 0x0900..=0x097F),

        // I  -- Indian glyphs (broader Indic blocks).
        b'I' => matches!(cp, 0x0900..=0x0DFF),

        // e  -- Ethiopic (Ge'ez).
        b'e' => matches!(cp, 0x1200..=0x137F),

        // v  -- Vietnamese (Latin Extended Additional).
        b'v' => matches!(cp, 0x1E00..=0x1EFF),

        // Base characters and combining marks.
        b'.' if c.is_ascii() => c.is_ascii_graphic() || c == ' ',
        b'.' | b'^' => {
            let mark = matches!(cp, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F);
            mark == (cat == b'^')
        }

        // Treat Hebrew and Arabic as strongly right-to-left.
        b'R' | b'L' => {
            let rtl =
                matches!(cp, 0x0590..=0x05FF | 0x0600..=0x06FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF);
            rtl == (cat == b'R')
        }
        // 6  -- digit (numeric).
        b'6' => c.is_numeric(),

        _ => east_asian_category(cp, cat),
    }
}

fn east_asian_category(cp: u32, cat: u8) -> bool {
    match cat {
        // h  -- Korean (Hangul Syllables + Jamo).
        // N  -- 2-byte Korean (same range here).
        b'h' | b'N' => {
            matches!(cp, 0x1100..=0x11FF | 0xAC00..=0xD7A3 | 0xA960..=0xA97F | 0xD7B0..=0xD7FF)
        }

        // c  -- Chinese / Han ideographs (broad).
        // C  -- 2-byte han (slightly narrower set).
        b'c' | b'C' => matches!(
            cp,
            0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0x20000..=0x2FFFF
                | 0x30000..=0x323AF
        ),

        // H  -- Hiragana (Japanese).
        b'H' => matches!(cp, 0x3040..=0x309F | 0x1B000..=0x1B16F),

        // K  -- Katakana (Japanese).
        b'K' => matches!(
            cp,
            0x3099..=0x309C | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0x1AFF0..=0x1B16F
        ),

        // k  -- Katakana (lowercase mnemonic, same coverage).
        b'k' => matches!(cp, 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F),

        // j  -- Japanese (Hiragana + Katakana + half-width Katakana
        // + CJK punctuation + fullwidth ASCII).
        b'j' => matches!(
            cp,
            0x3000..=0x303F
                | 0x3040..=0x309F
                | 0x30A0..=0x30FF
                | 0xFF00..=0xFFEF
        ),

        // Categories we don't recognize fall through as "no
        // membership" — same as GNU's behavior for an unset bit.
        _ => false,
    }
}
