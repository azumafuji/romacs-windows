//! POSIX character classes (`[[:alpha:]]` and the rest): parsing, the
//! per-charset class bits, and class membership.
//!
//! GNU: `re_wctype_parse`, `re_iswctype`, `re_wctype_to_bit` and the
//! `ISALPHA`-style macros in regex-emacs.c.

use crate::emacs_char;
use crate::engine::compile::RegexCompileError;
use crate::engine::syntax::SyntaxLookup;
use crate::engine::translate::CaseTranslation;
use crate::syntax_class::SyntaxClass;

const CHARSET_CLASS_BIT_ALNUM: u32 = 1 << 0;
const CHARSET_CLASS_BIT_ALPHA: u32 = 1 << 1;
const CHARSET_CLASS_BIT_BLANK: u32 = 1 << 2;
const CHARSET_CLASS_BIT_CNTRL: u32 = 1 << 3;
const CHARSET_CLASS_BIT_DIGIT: u32 = 1 << 4;
const CHARSET_CLASS_BIT_GRAPH: u32 = 1 << 5;
const CHARSET_CLASS_BIT_LOWER: u32 = 1 << 6;
const CHARSET_CLASS_BIT_PRINT: u32 = 1 << 7;
const CHARSET_CLASS_BIT_PUNCT: u32 = 1 << 8;
pub(crate) const CHARSET_CLASS_BIT_SPACE: u32 = 1 << 9;
const CHARSET_CLASS_BIT_UPPER: u32 = 1 << 10;
const CHARSET_CLASS_BIT_XDIGIT: u32 = 1 << 11;
const CHARSET_CLASS_BIT_ASCII: u32 = 1 << 12;
pub(crate) const CHARSET_CLASS_BIT_WORD: u32 = 1 << 13;
const CHARSET_CLASS_BIT_NONASCII: u32 = 1 << 14;
const CHARSET_CLASS_BIT_UNIBYTE: u32 = 1 << 15;
const CHARSET_CLASS_BIT_MULTIBYTE: u32 = 1 << 16;

/// POSIX named character class kind, returned by `parse_posix_char_class`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum PosixCharClassKind {
    Word = CHARSET_CLASS_BIT_WORD,
    Alnum = CHARSET_CLASS_BIT_ALNUM,
    Alpha = CHARSET_CLASS_BIT_ALPHA,
    Space = CHARSET_CLASS_BIT_SPACE,
    Digit = CHARSET_CLASS_BIT_DIGIT,
    Blank = CHARSET_CLASS_BIT_BLANK,
    Upper = CHARSET_CLASS_BIT_UPPER,
    Lower = CHARSET_CLASS_BIT_LOWER,
    Punct = CHARSET_CLASS_BIT_PUNCT,
    Ascii = CHARSET_CLASS_BIT_ASCII,
    Graph = CHARSET_CLASS_BIT_GRAPH,
    Print = CHARSET_CLASS_BIT_PRINT,
    Cntrl = CHARSET_CLASS_BIT_CNTRL,
    Xdigit = CHARSET_CLASS_BIT_XDIGIT,
    Unibyte = CHARSET_CLASS_BIT_UNIBYTE,
    NonAscii = CHARSET_CLASS_BIT_NONASCII,
    Multibyte = CHARSET_CLASS_BIT_MULTIBYTE,
}

impl PosixCharClassKind {
    fn parse(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"word" => Self::Word,
            b"alnum" => Self::Alnum,
            b"alpha" => Self::Alpha,
            b"space" => Self::Space,
            b"digit" => Self::Digit,
            b"blank" => Self::Blank,
            b"upper" => Self::Upper,
            b"lower" => Self::Lower,
            b"punct" => Self::Punct,
            b"ascii" => Self::Ascii,
            b"graph" => Self::Graph,
            b"print" => Self::Print,
            b"cntrl" => Self::Cntrl,
            b"xdigit" => Self::Xdigit,
            b"unibyte" => Self::Unibyte,
            b"nonascii" => Self::NonAscii,
            b"multibyte" => Self::Multibyte,
            _ => return None,
        })
    }
}

/// A missing `:]` leaves the initial `[` literal. Only a complete class
/// can have an invalid name.
pub(crate) fn parse_posix_char_class(
    bytes: &[u8],
) -> Result<Option<(PosixCharClassKind, usize)>, RegexCompileError> {
    let Some(rest) = bytes.strip_prefix(b"[:") else {
        return Ok(None);
    };
    let Some(end) = rest.windows(2).position(|pair| pair == b":]") else {
        return Ok(None);
    };
    let kind = PosixCharClassKind::parse(&rest[..end]).ok_or_else(|| RegexCompileError {
        message: "Invalid character class name".to_owned(),
    })?;
    Ok(Some((kind, end + 4)))
}

fn unicode_blank_char(c: char) -> bool {
    matches!(
        c,
        '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn unicode_line_or_paragraph_separator(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}')
}

fn unicode_graphic_char(c: char) -> bool {
    !unicode_blank_char(c) && !unicode_line_or_paragraph_separator(c) && !c.is_control()
}

fn unicode_printable_char(c: char) -> bool {
    !c.is_control()
}

/// Emacs character code for a unibyte byte (raw bytes 0x80..=0xFF map to
/// the byte8 range). Mirrors GNU `RE_CHAR_TO_MULTIBYTE`.
pub(crate) fn regex_unibyte_to_char(byte: u8) -> u32 {
    if byte < 0x80 {
        u32::from(byte)
    } else {
        emacs_char::unibyte_to_char(byte)
    }
}

/// Rust scalar used by Unicode predicates and the
/// existing standalone category matcher. Syntax and word-boundary table reads
/// instead retain the full `EmacsChar`.
pub(crate) fn regex_scalar_char(code: u32) -> char {
    if emacs_char::char_byte8_p(code) {
        char::from(emacs_char::char_to_byte8(code))
    } else {
        char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
    }
}

/// Unibyte byte for an Emacs character code, if one exists.
/// Mirrors GNU `RE_CHAR_TO_UNIBYTE`.
pub(crate) fn regex_char_to_unibyte(code: u32) -> Option<u8> {
    if code < 0x80 || emacs_char::char_byte8_p(code) {
        Some(emacs_char::char_to_byte8(code))
    } else {
        None
    }
}

/// GNU's ISGRAPH, which reads the code: a raw byte, a surrogate or a code
/// beyond Unicode has no category, so is not graphic.
fn gnu_graphic(code: u32) -> bool {
    if code < 0x100 {
        code > 0x20 && !(0x7f..=0xa0).contains(&code)
    } else {
        char::from_u32(code).is_some_and(unicode_graphic_char)
    }
}

/// GNU's ISPRINT, as [`gnu_graphic`] reads the code.
fn gnu_printable(code: u32) -> bool {
    if code < 0x100 {
        code >= 0x20 && !(0x7f..=0x9f).contains(&code)
    } else {
        char::from_u32(code).is_some_and(unicode_printable_char)
    }
}

/// GNU `alphabeticp` (character.c): Lu, Ll, Lt, Lm, Lo, Mn, Mc, Me, Nl
/// (UTS #18).  Codes beyond Unicode have no category.
fn gnu_alphabetic_char(code: u32) -> bool {
    use unicode_general_category::GeneralCategory as G;
    char::from_u32(code).is_some_and(|c| {
        matches!(
            unicode_general_category::get_general_category(c),
            G::UppercaseLetter
                | G::LowercaseLetter
                | G::TitlecaseLetter
                | G::ModifierLetter
                | G::OtherLetter
                | G::NonspacingMark
                | G::SpacingMark
                | G::EnclosingMark
                | G::LetterNumber
        )
    })
}

/// GNU `alphanumericp` (character.c): [`gnu_alphabetic_char`] and Nd.
fn gnu_alphanumeric_char(code: u32) -> bool {
    gnu_alphabetic_char(code)
        || char::from_u32(code).is_some_and(|c| {
            unicode_general_category::get_general_category(c)
                == unicode_general_category::GeneralCategory::DecimalNumber
        })
}

/// Runtime POSIX character-class membership for charset `class_bits`.
///
/// Mirrors GNU `re_iswctype` (regex-emacs.c) as consulted by
/// `execute_charset` for the range-table class bits.  The syntax-table
/// dependent classes are `word` and `space` (GNU regex-emacs.c:151
/// `ISSPACE` / `ISWORD` route through `SYNTAX (c)`); everything else is
/// a fixed predicate.  Shared by the matcher (per-character class test)
/// and `compile_fastmap` (baking the ASCII members of a leading class
/// into the fastmap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PosixClassCaseMode {
    Sensitive,
    Folded,
}

impl PosixClassCaseMode {
    pub(crate) fn from_translation(translate: Option<&CaseTranslation>) -> Self {
        match translate {
            Some(_) => Self::Folded,
            None => Self::Sensitive,
        }
    }

    fn matches_lower(self, ch: char) -> bool {
        match self {
            Self::Sensitive => ch.is_lowercase(),
            Self::Folded => ch.is_lowercase() || ch.is_uppercase(),
        }
    }

    fn matches_upper(self, ch: char) -> bool {
        match self {
            Self::Sensitive => ch.is_uppercase(),
            Self::Folded => ch.is_uppercase() || ch.is_lowercase(),
        }
    }
}

/// Whether [`posix_class_matches`] can read the syntax table for class bits
/// `bits`: `[:space:]` and `[:word:]` always, `[:punct:]` for non-ASCII.
pub(crate) fn posix_class_bits_read_syntax(bits: u32) -> bool {
    bits & (CHARSET_CLASS_BIT_SPACE | CHARSET_CLASS_BIT_WORD | CHARSET_CLASS_BIT_PUNCT) != 0
}

/// Whether the classes BITS of a charset may admit an ASCII character its
/// bitmap lacks, so that a bitmap miss must still ask
/// [`posix_class_matches`].  `[:space:]` and `[:word:]` read the syntax
/// table at match time; under a case translation, `[:lower:]`/`[:upper:]`
/// accept the other case and the bitmap holds only translated members.
/// Every other class's ASCII members are exactly the bits
/// `apply_posix_class` set, so with no translation the bitmap alone decides.
pub(crate) fn class_bits_widen_ascii_bitmap(bits: u32, folded: bool) -> bool {
    bits != 0 && (folded || bits & (CHARSET_CLASS_BIT_SPACE | CHARSET_CLASS_BIT_WORD) != 0)
}

/// Whether a character in one of the classes BITS can be a newline:
/// every class but those that hold only graphic, blank or non-ASCII
/// characters, which never do, may.
pub(crate) fn posix_class_bits_may_match_newline(bits: u32) -> bool {
    const NEVER: u32 = CHARSET_CLASS_BIT_ALNUM
        | CHARSET_CLASS_BIT_ALPHA
        | CHARSET_CLASS_BIT_BLANK
        | CHARSET_CLASS_BIT_DIGIT
        | CHARSET_CLASS_BIT_GRAPH
        | CHARSET_CLASS_BIT_LOWER
        | CHARSET_CLASS_BIT_PRINT
        | CHARSET_CLASS_BIT_UPPER
        | CHARSET_CLASS_BIT_XDIGIT
        | CHARSET_CLASS_BIT_NONASCII
        | CHARSET_CLASS_BIT_MULTIBYTE;
    bits & !NEVER != 0
}

/// GNU `re_wctype`: the class bit of an ISO C class NAME, for a host that
/// tests characters against classes outside a pattern (`skip-chars-forward`).
#[must_use]
pub fn char_class_bit(name: &str) -> Option<u32> {
    PosixCharClassKind::parse(name.as_bytes()).map(|kind| kind as u32)
}

/// GNU `re_iswctype` over a set of class bits: the predicate a pattern's
/// bracket expression uses, reading SYNTAX's table, not its text properties.
pub fn char_in_classes(code: u32, bits: u32, syntax: &dyn SyntaxLookup) -> bool {
    posix_class_matches(code, bits, None, syntax, PosixClassCaseMode::Sensitive)
}

pub(crate) fn posix_class_matches(
    code: u32,
    bits: u32,
    input_pos: Option<usize>,
    syntax: &dyn SyntaxLookup,
    case_mode: PosixClassCaseMode,
) -> bool {
    let byte = regex_char_to_unibyte(code);
    let ch = regex_scalar_char(code);
    let emacs_ch = emacs_char::EmacsChar::from_code_unchecked(code);
    let char_syntax = || {
        input_pos.map_or_else(
            || syntax.emacs_char_syntax(emacs_ch),
            |position| syntax.emacs_char_syntax_at(emacs_ch, position),
        )
    };
    let is_real_ascii = code < 0x80;

    (bits & CHARSET_CLASS_BIT_ALNUM != 0
        && if is_real_ascii {
            ch.is_ascii_alphanumeric()
        } else {
            gnu_alphanumeric_char(code)
        })
        || (bits & CHARSET_CLASS_BIT_ALPHA != 0
            && if is_real_ascii {
                ch.is_ascii_alphabetic()
            } else {
                gnu_alphabetic_char(code)
            })
        || (bits & CHARSET_CLASS_BIT_BLANK != 0
            && if is_real_ascii {
                matches!(code, 0x20 | 0x09)
            } else {
                unicode_blank_char(ch)
            })
        || (bits & CHARSET_CLASS_BIT_CNTRL != 0 && code < 0x20)
        || (bits & CHARSET_CLASS_BIT_DIGIT != 0 && is_real_ascii && ch.is_ascii_digit())
        || (bits & CHARSET_CLASS_BIT_GRAPH != 0 && gnu_graphic(code))
        || (bits & CHARSET_CLASS_BIT_LOWER != 0 && case_mode.matches_lower(ch))
        || (bits & CHARSET_CLASS_BIT_PRINT != 0 && gnu_printable(code))
        || (bits & CHARSET_CLASS_BIT_PUNCT != 0
            && if is_real_ascii {
                ch.is_ascii_punctuation()
            } else {
                char_syntax() != SyntaxClass::Word
            })
        || (bits & CHARSET_CLASS_BIT_SPACE != 0 && char_syntax() == SyntaxClass::Whitespace)
        || (bits & CHARSET_CLASS_BIT_UPPER != 0 && case_mode.matches_upper(ch))
        || (bits & CHARSET_CLASS_BIT_XDIGIT != 0 && is_real_ascii && ch.is_ascii_hexdigit())
        || (bits & CHARSET_CLASS_BIT_ASCII != 0 && is_real_ascii)
        || (bits & CHARSET_CLASS_BIT_WORD != 0 && char_syntax() == SyntaxClass::Word)
        || (bits & CHARSET_CLASS_BIT_NONASCII != 0 && !is_real_ascii)
        || (bits & CHARSET_CLASS_BIT_UNIBYTE != 0 && byte.is_some())
        || (bits & CHARSET_CLASS_BIT_MULTIBYTE != 0 && byte.is_none())
}
