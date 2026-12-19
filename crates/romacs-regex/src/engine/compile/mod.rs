//! The compiler: a pattern string to bytecode.
//!
//! GNU: `regex_compile` in regex-emacs.c, with its subroutines
//! `at_begline_loc_p` and `at_endline_loc_p`.  Bracket expressions,
//! repetition and buffer editing live in the submodules.

pub(crate) mod charset;
pub(crate) mod emit;
pub(crate) mod repeat;
pub(crate) mod seal;

use crate::case_table::EmacsText;
use crate::engine::class::regex_char_to_unibyte;
use crate::engine::compile::charset::{compile_charset, flag_ascii_class_charsets};
use crate::engine::compile::repeat::{
    compile_interval, compile_repetition, parse_interval, split_trailing_exactn_atom_if_needed,
};
use crate::engine::compile::seal::{
    build_rewind_view, compute_pike_eligible, validate_sealed_buffer,
};
use crate::engine::fastmap::compile_fastmap;
use crate::engine::fusion::fuse_syntaxspec_alternations;
use crate::engine::linear;
use crate::engine::opcode::RegexOp;
use crate::engine::optimize::resolve_smart_jumps;
use crate::engine::pattern::{CompiledPattern, MatchMode, RewindView};
use crate::engine::search::{anchor_alt_enabled, start_anchor};
use crate::engine::syntax::DefaultSyntaxLookup;
use crate::engine::translate::CaseTranslation;
use crate::syntax_class::SyntaxClass;
use crate::{case_table, emacs_char};

/// Error from regex compilation.
#[derive(Debug, Clone)]
pub struct RegexCompileError {
    pub message: String,
}

impl std::fmt::Display for RegexCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl RegexCompileError {
    fn new(message: &str) -> Self {
        Self {
            message: message.to_owned(),
        }
    }

    fn too_big() -> Self {
        Self::new("Regular expression too big")
    }

    fn invalid() -> Self {
        Self::new("Invalid regular expression")
    }
}

/// Compile an Emacs regex pattern into bytecode.
///
/// This is the main entry point, equivalent to GNU's `regex_compile()`.
///
/// # Arguments
/// * `pattern` - The Emacs regex pattern string
/// * `posix` - If true, use POSIX backtracking semantics
/// * `case_fold` - If true, compile for case-insensitive matching
///
/// # Returns
/// A `CompiledPattern` with bytecode ready for the matcher.
///
/// # Errors
/// Returns the GNU diagnostic for invalid syntax or an unrepresentable operand.
pub fn regex_compile(
    pattern: &str,
    posix: bool,
    case_fold: bool,
) -> Result<CompiledPattern, RegexCompileError> {
    // A Rust string is multibyte text, as `LispString::from_utf8` made it.
    regex_compile_lisp(
        &case_table::EmacsStr::multibyte(pattern.as_bytes()),
        posix,
        case_fold,
    )
}

/// Compile a pattern given as Lisp-string text: internal-representation
/// bytes plus their multibyteness ([`EmacsText`]).
///
/// # Errors
/// Returns the GNU diagnostic for invalid syntax or an unrepresentable operand.
pub fn regex_compile_lisp(
    pattern: &(impl EmacsText + ?Sized),
    posix: bool,
    case_fold: bool,
) -> Result<CompiledPattern, RegexCompileError> {
    let translation = case_fold.then(CaseTranslation::standard);
    regex_compile_lisp_with_translation(pattern, posix, translation)
}

/// Compile Lisp text with the supplied case translation, if any.
///
/// # Errors
/// Returns the GNU diagnostic for invalid syntax or an unrepresentable operand.
pub fn regex_compile_lisp_with_translation(
    pattern: &(impl EmacsText + ?Sized),
    posix: bool,
    translation: Option<CaseTranslation>,
) -> Result<CompiledPattern, RegexCompileError> {
    let mut buf = CompiledPattern::new();
    if posix {
        buf.mode = MatchMode::Posix;
    }
    buf.source = crate::engine::scan::TextRepr::of(pattern.is_multibyte());
    buf.target = buf.source;
    buf.translate = translation;

    Compiler {
        bytes: pattern.emacs_bytes(),
        pos: 0,
        buf: &mut buf,
        stack: Vec::new(),
        alternative: Alternative::default(),
        last: None,
    }
    .compile()?;

    // Jumps to the old end now land on the terminal opcode. A POSIX
    // pattern keeps exploring alternatives for a longer match.
    buf.buffer.push(if posix {
        RegexOp::PosixEnd
    } else {
        RegexOp::Succeed
    } as u8);

    // Resolve on_failure_jump_smart loops (GNU does this lazily at first
    // execution; our bytecode is immutable and shared after this point).
    resolve_smart_jumps(&mut buf);

    // Fuse alternations of single positive syntax-class branches
    // (`\w\|\s_` and friends) into one `SyntaxSpecSet` op.  Runs after
    // smart-jump resolution so it sees final `on_failure_jump`s, and before
    // fastmap population so the fastmap walk observes the fused op.
    fuse_syntaxspec_alternations(&mut buf);
    flag_ascii_class_charsets(&mut buf);

    // Populate the fastmap for search-time position skipping.  The
    // standard syntax table stands in for `[[:word:]]`/`[[:space:]]`
    // ASCII baking here; callers searching under a buffer-local table
    // rebake via `recompute_fastmap` and key their cache by table
    // (GNU `search.c:compile_pattern` + `used_syntax`).
    compile_fastmap(&mut buf, &DefaultSyntaxLookup);

    // The multi-literal SIMD prefilter (AUGMENTS the fastmap; the
    // backtracker still verifies every candidate) is built at the first
    // search that can use it (`CompiledPattern::literal_prefilter`). It
    // depends only on the bytecode's required-literal structure, which is
    // syntax-table independent, so it survives `recompute_fastmap` cloning.

    // The rewind view of any keep-string loops, then whether the
    // non-backtracking Pike VM can simulate this bytecode byte-exactly (see
    // `compute_pike_eligible`); it runs on the view, so a keep-string jump of
    // an unexpected shape fails closed (ineligible).
    buf.rewind = build_rewind_view(&buf.buffer);
    buf.pike_eligible = buf.rewind != RewindView::Unavailable && compute_pike_eligible(&buf);
    buf.linear = match buf.rewind_bytecode() {
        Some(rewind) => linear::classify(&buf, rewind),
        None => linear::Linear::Ineligible,
    };

    // Seal: prove the buffer safe for unchecked backtracker dispatch. Runs
    // LAST — after every post-compile rewrite (fusion, splices) — so the
    // validated bytes are exactly what the matcher executes. A compiler bug
    // fails closed to the checked loop (and loudly in debug builds).
    buf.buffer_sealed = validate_sealed_buffer(&buf);
    debug_assert!(
        buf.buffer_sealed,
        "regex compiler produced an unsealable buffer for this pattern"
    );

    // Anchors behind alternations (P3.3 Stage 0), for the search's
    // line-start scan; opt-in until measured.
    if anchor_alt_enabled() {
        buf.start_anchor = start_anchor(&buf.buffer);
    }

    Ok(buf)
}

/// GNU's `begalt` and `fixup_alt_jump`, both opcode positions.
#[derive(Default)]
struct Alternative {
    start: usize,
    exit: Option<usize>,
}

/// Opening a group suspends the enclosing alternative. A shy group has
/// no register but still supplies an atom for postfix operators.
struct OpenGroup {
    outer: Alternative,
    number: Option<usize>,
    start: usize,
}

/// The atom available for a postfix. A literal run can grow. A closed
/// group, even one containing just an Exactn, must be repeated whole.
enum Atom {
    Literal(usize),
    Group(usize),
    Other(usize),
}

struct Compiler<'a> {
    bytes: &'a [u8],
    pos: usize,
    buf: &'a mut CompiledPattern,
    stack: Vec<OpenGroup>,
    alternative: Alternative,
    last: Option<Atom>,
}

impl Compiler<'_> {
    fn compile(&mut self) -> Result<(), RegexCompileError> {
        while let Some(&c) = self.bytes.get(self.pos) {
            self.pos += 1;
            match c {
                b'^' if self.pos == 1 || at_begline_loc_p(self.bytes, self.pos) => {
                    self.anchor(RegexOp::BegLine);
                }
                b'$' if self.pos == self.bytes.len() || at_endline_loc_p(self.bytes, self.pos) => {
                    self.emit(RegexOp::EndLine);
                }
                b'.' => self.emit(RegexOp::AnyChar),
                b'*' | b'+' | b'?' if self.last.is_some() => self.repeat(c)?,
                b'[' => {
                    self.last = Some(Atom::Other(self.buf.buffer.len()));
                    compile_charset(self.bytes, &mut self.pos, self.buf)?;
                }
                b'\\' => self.escape()?,
                _ => self.literal(c),
            }
        }
        if !self.stack.is_empty() {
            return Err(RegexCompileError::new("Unmatched ( or \\("));
        }
        self.fix_exit()
    }

    fn take(&mut self, message: &str) -> Result<u8, RegexCompileError> {
        let &byte = self
            .bytes
            .get(self.pos)
            .ok_or_else(|| RegexCompileError::new(message))?;
        self.pos += 1;
        Ok(byte)
    }

    fn emit(&mut self, op: RegexOp) {
        self.last = Some(Atom::Other(self.buf.buffer.len()));
        self.buf.buffer.push(op as u8);
    }

    // GNU gives ^ and \` no preceding atom. A following postfix is literal.
    fn anchor(&mut self, op: RegexOp) {
        self.last = None;
        self.buf.buffer.push(op as u8);
    }

    fn escape(&mut self) -> Result<(), RegexCompileError> {
        let c = self.take("Trailing backslash")?;
        match c {
            b'(' => self.open_group()?,
            b')' => self.close_group()?,
            b'|' => self.alternate()?,
            b'`' => self.anchor(RegexOp::BegBuf),
            b'\'' => self.emit(RegexOp::EndBuf),
            b'=' => self.emit(RegexOp::AtDot),
            b'b' | b'B' | b'<' | b'>' | b'_' | b'w' | b'W' | b's' | b'S' => self.syntax(c)?,
            b'c' | b'C' => {
                let (op, error) = if c == b'c' {
                    (RegexOp::CategorySpec, "\\c requires category character")
                } else {
                    (RegexOp::NotCategorySpec, "\\C requires category character")
                };
                let category = self.take(error)?;
                self.buf.uses_categories = true;
                self.emit(op);
                self.buf.buffer.push(category);
            }
            b'1'..=b'9' => {
                let group = c - b'0';
                if usize::from(group) > self.buf.re_nsub || self.is_open(usize::from(group)) {
                    return Err(RegexCompileError::new("Invalid back reference"));
                }
                self.emit(RegexOp::Duplicate);
                self.buf.buffer.push(group);
            }
            b'{' => self.interval()?,
            _ => self.literal(c),
        }
        Ok(())
    }

    fn syntax(&mut self, c: u8) -> Result<(), RegexCompileError> {
        const PREMATURE: &str = "Premature end of regular expression";
        self.buf.note_syntax();
        match c {
            b'b' => self.emit(RegexOp::WordBound),
            b'B' => self.emit(RegexOp::NotWordBound),
            b'<' => self.emit(RegexOp::WordBeg),
            b'>' => self.emit(RegexOp::WordEnd),
            b'_' => match self.take(PREMATURE)? {
                b'<' => self.emit(RegexOp::SymBeg),
                b'>' => self.emit(RegexOp::SymEnd),
                _ => return Err(RegexCompileError::invalid()),
            },
            b'w' | b'W' | b's' | b'S' => {
                let class = if matches!(c, b'w' | b'W') {
                    u8::from(SyntaxClass::Word)
                } else {
                    syntax_spec_code(self.take(PREMATURE)?)
                };
                self.emit(if c.is_ascii_lowercase() {
                    RegexOp::SyntaxSpec
                } else {
                    RegexOp::NotSyntaxSpec
                });
                self.buf.buffer.push(class);
            }
            _ => unreachable!("syntax escape"),
        }
        Ok(())
    }

    fn is_open(&self, n: usize) -> bool {
        self.stack.iter().any(|entry| entry.number == Some(n))
    }

    fn group_number(&mut self) -> Result<Option<usize>, RegexCompileError> {
        if self.bytes.get(self.pos) != Some(&b'?') {
            // Auto-numbering continues after the highest explicit group.
            return Ok(Some(self.buf.re_nsub + 1));
        }
        self.pos += 1;
        if self.bytes.get(self.pos) == Some(&b':') {
            self.pos += 1;
            return Ok(None);
        }
        if self.bytes.get(self.pos) == Some(&b'0') {
            return Err(RegexCompileError::invalid());
        }
        // GNU regnum_t is signed int. Detect overflow as its digit is read.
        let mut n = 0i32;
        while let Some(&digit @ b'0'..=b'9') = self.bytes.get(self.pos) {
            self.pos += 1;
            n = n
                .checked_mul(10)
                .and_then(|v| v.checked_add(i32::from(digit - b'0')))
                .ok_or_else(RegexCompileError::too_big)?;
        }
        let number = usize::try_from(n).map_err(|_| RegexCompileError::too_big())?;
        if number == 0
            || self.bytes.get(self.pos) != Some(&b':')
            || (number <= self.buf.re_nsub && self.is_open(number))
        {
            return Err(RegexCompileError::invalid());
        }
        self.pos += 1;
        Ok(Some(number))
    }

    fn open_group(&mut self) -> Result<(), RegexCompileError> {
        let number = self.group_number()?;
        self.stack.push(OpenGroup {
            outer: std::mem::take(&mut self.alternative),
            number,
            start: self.buf.buffer.len(),
        });
        if let Some(n) = number {
            self.buf.re_nsub = self.buf.re_nsub.max(n);
            self.capture(RegexOp::StartMemory, n);
        }
        self.alternative.start = self.buf.buffer.len();
        self.last = None;
        Ok(())
    }

    fn close_group(&mut self) -> Result<(), RegexCompileError> {
        let group = self
            .stack
            .pop()
            .ok_or_else(|| RegexCompileError::new("Unmatched ) or \\)"))?;
        self.fix_exit()?;
        if let Some(n) = group.number {
            self.capture(RegexOp::StopMemory, n);
        }
        self.alternative = group.outer;
        self.last = Some(Atom::Group(group.start));
        Ok(())
    }

    // GNU MAX_REGNUM: groups beyond 255 count but have no capture opcodes.
    fn capture(&mut self, op: RegexOp, group: usize) {
        if let Ok(number) = u8::try_from(group) {
            self.buf.buffer.extend_from_slice(&[op as u8, number]);
        }
    }

    fn fix_exit(&mut self) -> Result<(), RegexCompileError> {
        if let Some(at) = self.alternative.exit.take() {
            let end = self.buf.buffer.len();
            emit::store_jump_at(&mut self.buf.buffer, at, RegexOp::Jump, end)?;
        }
        Ok(())
    }

    fn alternate(&mut self) -> Result<(), RegexCompileError> {
        // Failure tries the next arm. Chain the previous arm's exit to
        // this arm's exit, as in GNU's FIXUP_ALT_JUMP.
        let next = self.buf.buffer.len() + 6;
        emit::insert_jump(
            self.buf,
            self.alternative.start,
            RegexOp::OnFailureJump,
            next,
        )?;
        self.fix_exit()?;
        self.alternative.exit = Some(self.buf.buffer.len());
        self.buf
            .buffer
            .extend_from_slice(&[RegexOp::Jump as u8, 0, 0]);
        self.alternative.start = next;
        self.last = None;
        Ok(())
    }

    fn postfix_start(&mut self) -> Option<usize> {
        Some(match self.last.take()? {
            Atom::Group(start) => start,
            Atom::Literal(start) | Atom::Other(start) => {
                split_trailing_exactn_atom_if_needed(self.buf, start)
            }
        })
    }

    fn repeat(&mut self, first: u8) -> Result<(), RegexCompileError> {
        let Some(start) = self.postfix_start() else {
            return Ok(());
        };
        // GNU collapses adjacent operators, with any trailing ? marking
        // the resulting quantifier non-greedy. Intervals stay separate.
        let mut zero = first != b'+';
        let mut many = first != b'?';
        let mut greedy = true;
        while let Some(&c @ (b'*' | b'+' | b'?')) = self.bytes.get(self.pos) {
            self.pos += 1;
            if c == b'?' {
                greedy = false;
            } else {
                zero |= c == b'*';
                many = true;
            }
        }
        let op = match (zero, many) {
            (true, true) => b'*',
            (true, false) => b'?',
            (false, _) => b'+',
        };
        compile_repetition(op, greedy, start, self.buf)
    }

    fn interval(&mut self) -> Result<(), RegexCompileError> {
        let after_brace = self.pos;
        let (min, max) = parse_interval(self.bytes, &mut self.pos)?;
        let Some(start) = self.postfix_start() else {
            // GNU unfetch_interval: validate first, then treat the opening
            // brace as literal if there was no preceding atom.
            self.pos = after_brace;
            self.literal(b'{');
            return Ok(());
        };
        compile_interval(min, max, start, self.buf)?;
        self.last = Some(Atom::Other(start));
        Ok(())
    }

    fn literal(&mut self, first: u8) {
        let mut encoded = [0; emacs_char::MAX_MULTIBYTE_LENGTH];
        let count = if self.buf.multibyte() {
            let (c, len) = emacs_char::string_char(&self.bytes[self.pos - 1..]);
            self.pos += len - 1;
            let translated = self
                .buf
                .translate
                .as_ref()
                .map_or(c, |table| table.translate(c));
            emacs_char::encode_char(translated, &mut encoded)
        } else {
            // Unibyte high bytes name opaque raw bytes. Only ASCII is folded.
            encoded[0] = if first.is_ascii()
                && let Some(table) = self.buf.translate.as_ref()
            {
                regex_char_to_unibyte(table.translate(u32::from(first))).unwrap_or(first)
            } else {
                first
            };
            1
        };
        let code = &mut self.buf.buffer;
        if let Some(Atom::Literal(at)) = self.last
            && let Some(total) = code[at + 1].checked_add(count)
        {
            code[at + 1] = total;
        } else {
            self.last = Some(Atom::Literal(code.len()));
            code.extend_from_slice(&[RegexOp::Exactn as u8, count]);
        }
        code.extend_from_slice(&encoded[..usize::from(count)]);
    }
}

/// GNU `regex-emacs.c:2765` context check for `^`.
///
/// `p` points just after the `^` byte in `pattern`.  GNU treats `^` as a
/// beginning-of-line assertion only at pattern start, after an alternative
/// (`\|`), or after an opening group (`\(` / `\(?:` / `\(?N:`).  Everywhere
/// else it is a literal character.
fn at_begline_loc_p(pattern: &[u8], p: usize) -> bool {
    if p < 2 {
        return false;
    }

    let mut prev = p - 2;
    match pattern[prev] {
        b'(' | b'|' => {}
        b':' => {
            while prev > 0 && pattern[prev - 1].is_ascii_digit() {
                prev -= 1;
            }
            if !(prev > 1 && pattern[prev - 1] == b'?' && pattern[prev - 2] == b'(') {
                return false;
            }
            prev -= 2;
        }
        _ => return false,
    }

    let slash_end = prev;
    while prev > 0 && pattern[prev - 1] == b'\\' {
        prev -= 1;
    }
    ((slash_end - prev) & 1) != 0
}

/// GNU `regex-emacs.c:2801` context check for `$`.
///
/// `p` points just after the `$` byte in `pattern`.  `$` is an end-of-line
/// assertion only at pattern end, before a closing group (`\)`) or before an
/// alternative (`\|`).
fn at_endline_loc_p(pattern: &[u8], p: usize) -> bool {
    p + 1 < pattern.len() && pattern[p] == b'\\' && matches!(pattern[p + 1], b')' | b'|')
}

fn syntax_spec_code(c: u8) -> u8 {
    SyntaxClass::from_syntax_spec_byte(c).map_or(0o377, u8::from)
}
