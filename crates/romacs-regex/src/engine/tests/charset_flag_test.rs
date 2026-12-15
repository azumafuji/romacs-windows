//! The charset header's [`CHARSET_ASCII_CLASSES`] flag: set exactly on the
//! charsets whose classes may widen their ASCII bitmap, and an unflagged
//! charset's bitmap miss answers what the class lookup it skips would.

use crate::engine::class::{PosixClassCaseMode, class_bits_widen_ascii_bitmap, posix_class_matches};
use crate::engine::compile::regex_compile;
use crate::engine::matcher::step::Subject;
use crate::engine::opcode::{CHARSET_ASCII_CLASSES, RegexOp, opcode_len};
use crate::engine::pattern::CompiledPattern;
use crate::engine::syntax::{DefaultSyntaxLookup, SyntaxLookup};
use crate::syntax_class::SyntaxClass;

const CLASSES: [&str; 17] = [
    "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space", "upper",
    "xdigit", "ascii", "word", "nonascii", "unibyte", "multibyte",
];

/// A table unlike the standard one: `a` is whitespace, space punctuation,
/// `_` and `-` word constituents.
struct Odd;
impl SyntaxLookup for Odd {
    fn char_syntax(&self, c: char) -> SyntaxClass {
        match c {
            'a' => SyntaxClass::Whitespace,
            ' ' => SyntaxClass::Punctuation,
            '_' | '-' => SyntaxClass::Word,
            _ => DefaultSyntaxLookup.char_syntax(c),
        }
    }
    fn char_has_category(&self, c: char, cat: u8) -> bool {
        DefaultSyntaxLookup.char_has_category(c, cat)
    }
}

fn charsets(pattern: &CompiledPattern) -> Vec<usize> {
    let code = &pattern.buffer;
    let mut out = Vec::new();
    let mut pc = 0;
    while pc < code.len() {
        if matches!(RegexOp::from_byte(code[pc]), Some(RegexOp::Charset | RegexOp::CharsetNot)) {
            out.push(pc);
        }
        pc += opcode_len(code, pc).expect("compiled bytecode decodes");
    }
    out
}

fn sources() -> Vec<String> {
    let mut sources: Vec<String> = CLASSES
        .iter()
        .flat_map(|class| {
            [
                format!("[[:{class}:]]"),
                format!("[^[:{class}:]]"),
                format!("x[-_[:{class}:]]+y"),
                format!("\\(?:[[:{class}:]a]\\)\\{{2,3\\}}"),
                format!("[[:{class}:]]*[[:{class}:]]"),
            ]
        })
        .collect();
    sources.extend(["[^\n]+", "[ \t]*#", "[a-z]+[[:space:]]", "[[:word:][:digit:]]\\|[^x]"].map(String::from));
    sources
}

#[test]
fn the_flag_marks_exactly_the_widening_charsets() {
    for source in sources() {
        for fold in [false, true] {
            let pattern = regex_compile(&source, false, fold).expect("compiles");
            for pc in charsets(&pattern) {
                let bits = pattern.charset_class_bits.get(&pc).copied().unwrap_or(0);
                let flagged = pattern.buffer[pc + 1] & CHARSET_ASCII_CLASSES != 0;
                assert_eq!(flagged, class_bits_widen_ascii_bitmap(bits, fold), "{source:?} fold={fold} at {pc}");
            }
        }
    }
}

/// The test before the flag: the bitmap, then the classes on a miss.
fn unflagged_answer(pattern: &CompiledPattern, pc: usize, byte: u8, syntax: &dyn SyntaxLookup) -> bool {
    let c = pattern.translate.as_ref().map_or(u32::from(byte), |t| t.translate(u32::from(byte))) as usize;
    let bitmap = &pattern.buffer[pc + 2..pc + 2 + usize::from(pattern.buffer[pc + 1] & !CHARSET_ASCII_CLASSES)];
    let hit = bitmap.get(c / 8).is_some_and(|bits| bits >> (c % 8) & 1 != 0)
        || pattern.charset_class_bits.get(&pc).is_some_and(|&bits| {
            let mode = PosixClassCaseMode::from_translation(pattern.translate.as_ref());
            posix_class_matches(u32::from(byte), bits, Some(0), syntax, mode)
        });
    hit != (pattern.buffer[pc] == RegexOp::CharsetNot as u8)
}

#[test]
fn an_ascii_byte_matches_as_without_the_flag() {
    for source in sources() {
        for fold in [false, true] {
            let pattern = regex_compile(&source, false, fold).expect("compiles");
            for syntax in [&DefaultSyntaxLookup as &dyn SyntaxLookup, &Odd] {
                for pc in charsets(&pattern) {
                    for byte in 0u8..0x80 {
                        if pattern.translate.as_ref().is_some_and(|t| t.translate(u32::from(byte)) >= 0x80) {
                            continue;
                        }
                        let text = [byte];
                        let subject = Subject { pattern: &pattern, text: &text, stop: 1, syntax, point: 0 };
                        let got = subject.charset(pc, 0);
                        assert_eq!(got.is_some(), unflagged_answer(&pattern, pc, byte, syntax),
                                   "{source:?} fold={fold} byte={byte:#x}");
                    }
                }
            }
        }
    }
}
