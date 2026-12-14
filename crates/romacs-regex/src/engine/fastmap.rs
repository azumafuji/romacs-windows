//! The fastmap: the bytes a match can start with.
//!
//! GNU: `analyze_first` and `re_compile_fastmap` in regex-emacs.c.

use crate::emacs_char;
use crate::engine::class::{PosixClassCaseMode, posix_class_matches};
use crate::engine::opcode::{RegexOp, extract_number, jump_target, opcode_len};
use crate::engine::pattern::{CompiledPattern, FastmapStatus};
use crate::engine::scan::FoldedScans;
use crate::engine::syntax::SyntaxLookup;
use std::collections::HashSet;

/// Recompute the fastmap of an already-compiled pattern against a
/// (possibly buffer-local) syntax table.
///
/// GNU bakes `[[:word:]]` / `[[:space:]]` ASCII membership into the
/// charset bitmap with the buffer's syntax table at compile time and
/// keys the compiled-pattern cache by that table
/// (`search.c:compile_pattern`, `cp->syntax_table`).  Romacs defers
/// the class membership test to match time, so only the FASTMAP bakes
/// table content; the front-end cache calls this to rebuild the
/// fastmap for the active table before caching a `used_syntax` entry
/// under that table's key.
pub fn recompute_fastmap(pattern: &mut CompiledPattern, syntax: &dyn SyntaxLookup) {
    compile_fastmap(pattern, syntax);
}

/// Translated from GNU regex-emacs.c `re_compile_fastmap` /
/// `analyze_first`.
///
/// `syntax` is consulted only to bake the ASCII members of
/// syntax-table-dependent POSIX classes (`[[:word:]]`, `[[:space:]]`)
/// of a *leading* charset into the fastmap — the analog of GNU baking
/// them into the charset bitmap at compile time (regex-emacs.c:2081).
/// Patterns whose fastmap took that path are flagged `used_syntax` at
/// compile and must be cache-keyed by syntax table.
pub(crate) fn compile_fastmap(pattern: &mut CompiledPattern, syntax: &dyn SyntaxLookup) {
    // A cached skip set describes this exact map, including the active syntax
    // table. Leave it empty until a search actually needs the ASCII shortcut.
    pattern.sparse_ascii_fastmap.take();
    pattern.folded_scans = FoldedScans::default();
    let mut starts = FirstBytes {
        bytes: [false; 256],
        folded_literal: false,
    };
    pattern.fastmap_status = starts.walk(pattern, syntax);
    pattern.fastmap_translated = starts.bytes;
    if starts.folded_literal {
        starts.bytes[128..].fill(true);
    }
    pattern.fastmap = starts.bytes;
}

struct FirstBytes {
    bytes: [bool; 256],
    /// The byte-indexed map needs every non-ASCII lead if a leading
    /// multibyte literal folds. The translated map needs just its lead.
    folded_literal: bool,
}

impl FirstBytes {
    fn walk(&mut self, pattern: &CompiledPattern, syntax: &dyn SyntaxLookup) -> FastmapStatus {
        let code = &pattern.buffer;
        let mut status = FastmapStatus::Ready;
        let mut work = vec![0];
        let mut visited = HashSet::new();
        while let Some(mut pc) = work.pop() {
            while visited.insert(pc) {
                let Some(&byte) = code.get(pc) else {
                    status = FastmapStatus::Nullable;
                    break;
                };
                let Some(op) = RegexOp::from_byte(byte) else {
                    break;
                };
                let Some(len) = opcode_len(code, pc) else {
                    break;
                };
                if pc + len > code.len() {
                    break;
                }
                match op {
                    RegexOp::Succeed | RegexOp::PosixEnd => {
                        status = FastmapStatus::Nullable;
                        break;
                    }
                    // GNU analyze_first gives up when a leading syntax
                    // class may depend on the input's text properties.
                    RegexOp::SyntaxSpec | RegexOp::NotSyntaxSpec | RegexOp::SyntaxSpecSet => {
                        return FastmapStatus::Nullable;
                    }
                    RegexOp::Jump => {
                        pc = jump_target(code, pc);
                        continue;
                    }
                    op if op.branches() => work.push(jump_target(code, pc)),
                    // A positive lower bound forces the following SucceedN
                    // to enter its body. The skip edge cannot start a match.
                    RegexOp::SetNumberAt
                        if extract_number(code, pc + 1) == 5
                            && code.get(pc + 5) == Some(&(RegexOp::SucceedN as u8)) =>
                    {
                        pc += 5;
                    }
                    _ if self.consumes(pattern, syntax, op, pc, len) => break,
                    _ => {}
                }
                pc += len;
            }
        }
        status
    }

    /// Consuming opcodes end this path. Zero-width tests fall through.
    fn consumes(
        &mut self,
        pattern: &CompiledPattern,
        syntax: &dyn SyntaxLookup,
        op: RegexOp,
        pc: usize,
        len: usize,
    ) -> bool {
        let code = &pattern.buffer;
        match op {
            RegexOp::Exactn => self.literal(pattern, &code[pc + 2..pc + len]),
            RegexOp::AnyChar => {
                let newline = usize::from(b'\n');
                self.bytes[..newline].fill(true);
                self.bytes[newline + 1..].fill(true);
            }
            RegexOp::Charset | RegexOp::CharsetNot => {
                self.charset(
                    pattern,
                    syntax,
                    pc,
                    &code[pc + 2..pc + len],
                    op == RegexOp::CharsetNot,
                );
            }
            RegexOp::CategorySpec | RegexOp::NotCategorySpec | RegexOp::Duplicate => {
                self.bytes.fill(true);
            }
            _ => return false,
        }
        true
    }

    fn literal(&mut self, pattern: &CompiledPattern, literal: &[u8]) {
        let Some(&first) = literal.first() else {
            return;
        };
        self.bytes[usize::from(first)] = true;
        if first.is_ascii() {
            if pattern.translate.is_some() {
                self.bytes[usize::from(first.to_ascii_uppercase())] = true;
                self.bytes[usize::from(first.to_ascii_lowercase())] = true;
            }
            return;
        }
        // Cover raw bytes across both directions of the representation
        // change, as in GNU analyze_first.
        if pattern.multibyte() {
            if emacs_char::is_raw_byte_lead(first) {
                let (code, _) = emacs_char::string_char(literal);
                if emacs_char::char_byte8_p(code) {
                    self.bytes[usize::from(emacs_char::char_to_byte8(code))] = true;
                }
            }
            self.folded_literal |= pattern.translate.is_some();
        } else {
            self.add_byte8(first);
            if pattern.translate.is_some() {
                self.bytes[128..].fill(true);
            }
        }
    }

    fn add_byte8(&mut self, byte: u8) {
        let lead = emacs_char::char_leading_code(emacs_char::byte8_to_char(byte));
        self.bytes[usize::from(lead)] = true;
    }

    fn charset(
        &mut self,
        pattern: &CompiledPattern,
        syntax: &dyn SyntaxLookup,
        pc: usize,
        bitmap: &[u8],
        negate: bool,
    ) {
        for byte in u8::MIN..=u8::MAX {
            let index = usize::from(byte);
            let member = bitmap
                .get(index / 8)
                .is_some_and(|bits| (bits >> (index % 8)) & 1 != 0);
            if member != negate {
                self.bytes[index] = true;
                if !byte.is_ascii() {
                    self.add_byte8(byte);
                }
            }
        }
        // Negated classes can match beyond the bitmap even if all 256
        // raw bytes have been excluded.
        if negate || pattern.multibyte_charsets.contains_key(&pc) {
            self.bytes[128..].fill(true);
        }
        if negate {
            return;
        }
        if let Some(&bits) = pattern.charset_class_bits.get(&pc) {
            // Bake the active syntax table into the leading map, including
            // translated partners. A class can also match multibyte text.
            for c in 0u8..0x80 {
                if posix_class_matches(
                    u32::from(c),
                    bits,
                    None,
                    syntax,
                    PosixClassCaseMode::Sensitive,
                ) {
                    self.bytes[usize::from(c)] = true;
                    if let Some(table) = &pattern.translate {
                        self.bytes[usize::from(table.translate_byte(c))] = true;
                    }
                }
            }
            self.bytes[128..].fill(true);
        }
    }
}
