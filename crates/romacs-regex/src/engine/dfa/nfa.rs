//! The NFA the existence DFA is built from: the consuming positions of the
//! pattern's rewind view, the per-character test each runs, and the epsilon
//! closure, whose line, buffer and point anchors run the matcher's own tests
//! at the real text position.
//!
//! GNU has no counterpart: its only engine is the backtracker.

use crate::emacs_char;
use crate::engine::class::posix_class_bits_read_syntax;
use crate::engine::opcode::{RegexOp, jump_target, opcode_len};
use crate::engine::pattern::CompiledPattern;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::collections::hash_map::Entry;

/// Why a pattern has no existence DFA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DfaIneligible {
    /// `\N`: not a regular language.
    Backreference,
    /// `\{n,m\}`: interval counters (not modelled in v1).
    IntervalCounter,
    /// A non-greedy loop over a nullable body: its cycle check reads GNU's
    /// per-iteration marker frames.
    NullableNonGreedyLoop,
    /// The bytecode was not sealed (a hand-assembled buffer).
    Unsealed,
    /// A keep-string jump of an unexpected shape: no rewind view.
    NoRewindView,
    /// More consuming positions than a DFA state can index.
    TooManyPositions,
    /// The start closure reaches the end of the pattern with no test on the
    /// way, so every candidate matches and the filter could never reject.
    MatchesEmptyEverywhere,
    /// An opcode the walk does not know (a malformed buffer).
    MalformedBytecode,
    /// The pattern reads the syntax or category tables (`\w`, `\sC`, `\cC`,
    /// `\b`, `\_<`, a table-reading `[[:class:]]`): its classes would hang on
    /// tables the host does not identify, so the matcher alone serves it.
    ReadsLookup,
}

/// Most consuming positions an NFA may have (position ids are `u16`).
const MAX_POSITIONS: usize = 4096;

/// A kernel item: where a thread resumes after consuming a character, packed
/// as `pc << 8 | lit_off`.  `lit_off == 0` is "run the closure from `pc`";
/// `lit_off > 0` is the `exactn` literal at `pc`, part way through.
pub type KernelItem = u32;

#[inline]
pub fn kernel_item(pc: u32, lit_off: u8) -> KernelItem {
    debug_assert!(pc <= u32::MAX >> 8);
    (pc << 8) | u32::from(lit_off)
}

#[inline]
const fn item_pc(item: KernelItem) -> usize {
    (item >> 8) as usize
}

#[inline]
const fn item_lit_off(item: KernelItem) -> usize {
    (item & 0xFF) as usize
}

/// The per-character test a consuming position runs: one of the matcher's
/// shared `match_*_at` helpers with its operands.  Positions with identical
/// operands share one predicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Predicate {
    /// One pattern character of the `exactn` literal at `pc`, `lit_off`
    /// bytes in (`Subject::literal_char`).
    Literal { pc: u32, lit_off: u8 },
    /// `.` (`Subject::any_char`).
    AnyChar,
    /// `[...]` / `[^...]` at `pc` (`Subject::charset`: bitmap, range table
    /// and class bits, the last two in side tables keyed by `pc`).
    Charset { pc: u32 },
}

/// One consuming position of the NFA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// The consuming opcode.
    pub pc: u32,
    /// Byte offset of the pattern character within an `exactn` literal.
    pub lit_off: u8,
    /// Index into [`Nfa::predicates`].
    pub predicate: u16,
    /// Where the thread resumes after the character is consumed.
    pub next: KernelItem,
}

/// The zero-width tests a pattern contains, which decide the facts a
/// character class must carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Assertions(u8);

impl Assertions {
    pub const BEG_LINE: Self = Self(1 << 0);
    pub const END_LINE: Self = Self(1 << 1);
    pub const BEG_BUF: Self = Self(1 << 2);
    pub const END_BUF: Self = Self(1 << 3);
    pub const AT_DOT: Self = Self(1 << 4);

    pub const fn empty() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for Assertions {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for Assertions {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// The NFA of one pattern: its consuming positions and their tests, walked
/// over the rewind view.
#[derive(Debug)]
pub struct Nfa {
    /// The rewind view (keep-string loops rewritten; same length and opcode
    /// positions as `CompiledPattern::buffer`, whose side tables it shares).
    pub bytecode: Box<[u8]>,
    pub positions: Vec<Position>,
    pub predicates: Vec<Predicate>,
    /// `kernel_item(pc, lit_off)` of each position, to its index.
    position_of: FxHashMap<KernelItem, u16>,
    pub assertions: Assertions,
    /// Opcodes that push onto the backtracker's fail stack (the overflow
    /// bound, [`crate::engine::matcher::fail::fail_stack_may_overflow`]).
    pub push_sites: usize,
}

/// Decide whether `pattern` can have an existence DFA.
pub fn dfa_eligibility(pattern: &CompiledPattern) -> Result<(), DfaIneligible> {
    if !pattern.buffer_sealed {
        return Err(DfaIneligible::Unsealed);
    }
    if pattern.reads_lookup() {
        return Err(DfaIneligible::ReadsLookup);
    }
    let bytecode = &pattern.buffer;
    let mut pc = 0usize;
    while pc < bytecode.len() {
        match RegexOp::from_byte(bytecode[pc]) {
            Some(RegexOp::Duplicate) => return Err(DfaIneligible::Backreference),
            Some(RegexOp::SucceedN | RegexOp::JumpN | RegexOp::SetNumberAt) => {
                return Err(DfaIneligible::IntervalCounter);
            }
            Some(RegexOp::OnFailureJumpNastyloop) => {
                return Err(DfaIneligible::NullableNonGreedyLoop);
            }
            Some(_) => {}
            None => return Err(DfaIneligible::MalformedBytecode),
        }
        pc += opcode_len(bytecode, pc).ok_or(DfaIneligible::MalformedBytecode)?;
    }
    if pattern.rewind_bytecode().is_none() {
        return Err(DfaIneligible::NoRewindView);
    }
    Ok(())
}

fn kernel_pc(pc: usize) -> Result<u32, DfaIneligible> {
    u32::try_from(pc).map_err(|_| DfaIneligible::TooManyPositions)
}

/// A charset is specific to its opcode. All dots share one predicate,
/// and occurrences of the same literal character share another.
#[derive(Default)]
struct Predicates {
    any_char: Option<u16>,
    literals: FxHashMap<SmallVec<[u8; 8]>, u16>,
}

impl Nfa {
    /// Build the NFA of an eligible pattern (see [`dfa_eligibility`]).
    pub fn build(pattern: &CompiledPattern) -> Result<Self, DfaIneligible> {
        dfa_eligibility(pattern)?;
        let code = pattern
            .rewind_bytecode()
            .ok_or(DfaIneligible::NoRewindView)?;
        // The high 24 bits of a kernel item hold a bytecode position,
        // including the resume position just after the last instruction.
        if code.len() > (u32::MAX >> 8) as usize {
            return Err(DfaIneligible::TooManyPositions);
        }
        let mut nfa = Nfa {
            positions: Vec::new(),
            predicates: Vec::new(),
            position_of: FxHashMap::default(),
            assertions: Assertions::empty(),
            push_sites: crate::engine::matcher::fail::fail_stack_push_sites(&pattern.buffer),
            bytecode: code.into(),
        };
        let mut predicates = Predicates::default();
        let mut pc = 0;
        while pc < code.len() {
            let op = RegexOp::from_byte(code[pc]).ok_or(DfaIneligible::MalformedBytecode)?;
            let len = opcode_len(code, pc).ok_or(DfaIneligible::MalformedBytecode)?;
            let at = kernel_pc(pc)?;
            let next = kernel_item(kernel_pc(pc + len)?, 0);
            match op {
                RegexOp::Exactn => nfa.literal(
                    &mut predicates,
                    at,
                    &code[pc + 2..pc + len],
                    pattern.multibyte(),
                    next,
                )?,
                RegexOp::AnyChar | RegexOp::Charset | RegexOp::CharsetNot => {
                    let id = nfa.single(&mut predicates, pattern, op, at)?;
                    nfa.push_position(at, 0, id, next)?;
                }
                _ => nfa.assertion(op)?,
            }
            pc += len;
        }
        if nfa.start_matches_unconditionally() {
            return Err(DfaIneligible::MatchesEmptyEverywhere);
        }
        Ok(nfa)
    }

    fn single(
        &mut self,
        predicates: &mut Predicates,
        pattern: &CompiledPattern,
        op: RegexOp,
        pc: u32,
    ) -> Result<u16, DfaIneligible> {
        if op == RegexOp::AnyChar {
            if let Some(id) = predicates.any_char {
                return Ok(id);
            }
            let id = self.predicate(Predicate::AnyChar)?;
            predicates.any_char = Some(id);
            return Ok(id);
        }
        if pattern
            .charset_class_bits
            .get(&(pc as usize))
            .is_some_and(|&bits| posix_class_bits_read_syntax(bits))
        {
            return Err(DfaIneligible::ReadsLookup);
        }
        self.predicate(Predicate::Charset { pc })
    }

    fn assertion(&mut self, op: RegexOp) -> Result<(), DfaIneligible> {
        self.assertions |= match op {
            RegexOp::BegLine => Assertions::BEG_LINE,
            RegexOp::EndLine => Assertions::END_LINE,
            RegexOp::BegBuf => Assertions::BEG_BUF,
            RegexOp::EndBuf => Assertions::END_BUF,
            RegexOp::AtDot => Assertions::AT_DOT,
            RegexOp::SyntaxSpec
            | RegexOp::NotSyntaxSpec
            | RegexOp::SyntaxSpecSet
            | RegexOp::CategorySpec
            | RegexOp::NotCategorySpec
            | RegexOp::WordBound
            | RegexOp::NotWordBound
            | RegexOp::WordBeg
            | RegexOp::WordEnd
            | RegexOp::SymBeg
            | RegexOp::SymEnd => return Err(DfaIneligible::ReadsLookup),
            _ => Assertions::empty(),
        };
        Ok(())
    }

    /// The literal count and all offsets in it occupy a single byte.
    /// Walk it once, recording the next offset as each character ends.
    fn literal(
        &mut self,
        predicates: &mut Predicates,
        pc: u32,
        literal: &[u8],
        multibyte: bool,
        next: KernelItem,
    ) -> Result<(), DfaIneligible> {
        let mut lit_off = 0;
        while usize::from(lit_off) < literal.len() {
            let start = usize::from(lit_off);
            let width = if multibyte {
                emacs_char::string_char(&literal[start..]).1.max(1)
            } else {
                1
            };
            let end = (start + width).min(literal.len());
            let bytes = SmallVec::from_slice(&literal[start..end]);
            let id = match predicates.literals.entry(bytes) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    *entry.insert(self.predicate(Predicate::Literal { pc, lit_off })?)
                }
            };
            let after = u8::try_from(end).map_err(|_| DfaIneligible::MalformedBytecode)?;
            let resume = if end == literal.len() {
                next
            } else {
                kernel_item(pc, after)
            };
            self.push_position(pc, lit_off, id, resume)?;
            lit_off = after;
        }
        Ok(())
    }

    fn predicate(&mut self, predicate: Predicate) -> Result<u16, DfaIneligible> {
        let id =
            u16::try_from(self.predicates.len()).map_err(|_| DfaIneligible::TooManyPositions)?;
        self.predicates.push(predicate);
        Ok(id)
    }

    fn push_position(
        &mut self,
        pc: u32,
        lit_off: u8,
        predicate: u16,
        next: KernelItem,
    ) -> Result<(), DfaIneligible> {
        if self.positions.len() >= MAX_POSITIONS {
            return Err(DfaIneligible::TooManyPositions);
        }
        let id =
            u16::try_from(self.positions.len()).map_err(|_| DfaIneligible::TooManyPositions)?;
        self.positions.push(Position {
            pc,
            lit_off,
            predicate,
            next,
        });
        self.position_of.insert(kernel_item(pc, lit_off), id);
        Ok(())
    }

    /// The position a kernel item names directly, if it is a consuming one.
    #[inline]
    pub fn position_at(&self, item: KernelItem) -> Option<u16> {
        self.position_of.get(&item).copied()
    }

    /// Whether the start closure reaches the end of the pattern through
    /// opcodes that test nothing (no assertion on the way).
    fn start_matches_unconditionally(&self) -> bool {
        let mut seen = vec![false; self.bytecode.len() + 1];
        let mut stack = vec![0usize];
        while let Some(pc) = stack.pop() {
            if pc >= self.bytecode.len() {
                return true;
            }
            if std::mem::replace(&mut seen[pc], true) {
                continue;
            }
            match self.epsilon(pc) {
                Epsilon::Accept => return true,
                Epsilon::Next(next) => stack.push(next),
                Epsilon::Split(a, b) => {
                    stack.push(a);
                    stack.push(b);
                }
                Epsilon::Test(..) | Epsilon::Consume => {}
            }
        }
        false
    }

    /// What the opcode at `pc` does in the epsilon closure.
    #[inline]
    fn epsilon(&self, pc: usize) -> Epsilon {
        let bytecode = &*self.bytecode;
        match RegexOp::from_byte(bytecode[pc]) {
            Some(RegexOp::NoOp) => Epsilon::Next(pc + 1),
            Some(RegexOp::StartMemory | RegexOp::StopMemory) => Epsilon::Next(pc + 2),
            Some(RegexOp::Jump) => Epsilon::Next(jump_target(bytecode, pc)),
            Some(
                RegexOp::OnFailureJump
                | RegexOp::OnFailureKeepStringJump
                | RegexOp::OnFailureJumpLoop
                | RegexOp::OnFailureJumpNastyloop
                | RegexOp::OnFailureJumpSmart,
            ) => Epsilon::Split(pc + 3, jump_target(bytecode, pc)),
            Some(RegexOp::Succeed | RegexOp::PosixEnd) => Epsilon::Accept,
            Some(RegexOp::BegLine) => Epsilon::Test(Anchor::BegLine, pc + 1),
            Some(RegexOp::EndLine) => Epsilon::Test(Anchor::EndLine, pc + 1),
            Some(RegexOp::BegBuf) => Epsilon::Test(Anchor::BegBuf, pc + 1),
            Some(RegexOp::EndBuf) => Epsilon::Test(Anchor::EndBuf, pc + 1),
            Some(RegexOp::AtDot) => Epsilon::Test(Anchor::AtDot, pc + 1),
            // Consuming opcodes (and, unreachable for an eligible pattern,
            // backreferences, counters and syntax assertions) end the closure
            // here.
            _ => Epsilon::Consume,
        }
    }

    /// The epsilon closure of `items` at the text position `at`: the
    /// consuming positions it reaches, appended to `out` (unsorted, no
    /// duplicates), and whether it reaches the end of the pattern (a match
    /// ending at `at`).  Zero-width assertions are the matcher's own tests at
    /// the real position, so the closure is exactly the set of configurations
    /// the backtracker can reach from `items` at `at` without consuming.
    pub fn closure(
        &self,
        items: &[KernelItem],
        at: &Place<'_>,
        scratch: &mut ClosureScratch,
        out: &mut Vec<u16>,
    ) -> bool {
        scratch.begin(self.bytecode.len() + 1);
        let mut accept = false;
        for &item in items {
            if item_lit_off(item) != 0 {
                // Part way through a literal: the thread waits on the literal's
                // next character, with nothing to close over.
                if let Some(position) = self.position_at(item)
                    && scratch.first_visit_position(position)
                {
                    out.push(position);
                }
                continue;
            }
            scratch.stack.push(item_pc(item));
            while let Some(pc) = scratch.stack.pop() {
                if !scratch.first_visit(pc) {
                    continue;
                }
                if pc >= self.bytecode.len() {
                    accept = true;
                    continue;
                }
                match self.epsilon(pc) {
                    Epsilon::Accept => accept = true,
                    Epsilon::Next(next) => scratch.stack.push(next),
                    Epsilon::Split(a, b) => {
                        scratch.stack.push(a);
                        scratch.stack.push(b);
                    }
                    Epsilon::Test(anchor, next) => {
                        if at.holds(anchor) {
                            scratch.stack.push(next);
                        }
                    }
                    Epsilon::Consume => {
                        if let Ok(pc) = kernel_pc(pc)
                            && let Some(position) = self.position_at(kernel_item(pc, 0))
                            && scratch.first_visit_position(position)
                        {
                            out.push(position);
                        }
                    }
                }
            }
        }
        accept
    }
}

/// One opcode's role in the epsilon closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Epsilon {
    Next(usize),
    Split(usize, usize),
    /// A zero-width anchor, then `next` when it holds.
    Test(Anchor, usize),
    Accept,
    Consume,
}

/// The zero-width tests an eligible pattern may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    BegLine,
    EndLine,
    BegBuf,
    EndBuf,
    AtDot,
}

/// A text position the closure evaluates anchors at: the matcher's view
/// (`text`, `d`, point).
pub struct Place<'a> {
    pub text: &'a [u8],
    pub d: usize,
    pub point: usize,
}

impl Place<'_> {
    /// The backtracker's test for `anchor` at this position (`re_match_loop`'s
    /// arms, verbatim).
    #[inline]
    fn holds(&self, anchor: Anchor) -> bool {
        let (text, d) = (self.text, self.d);
        match anchor {
            Anchor::BegLine => d == 0 || text[d - 1] == b'\n',
            Anchor::EndLine => d >= text.len() || text[d] == b'\n',
            Anchor::BegBuf => d == 0,
            Anchor::EndBuf => d == text.len(),
            Anchor::AtDot => d == self.point,
        }
    }
}

/// Reusable closure state: a generation-stamped `seen` set over opcode
/// positions and consuming positions, and the DFS stack.
#[derive(Default, Debug)]
pub struct ClosureScratch {
    seen_pc: Vec<u32>,
    seen_position: Vec<u32>,
    generation: u32,
    stack: Vec<usize>,
}

impl ClosureScratch {
    fn begin(&mut self, pcs: usize) {
        if self.seen_pc.len() < pcs {
            self.seen_pc.resize(pcs, 0);
        }
        if self.seen_position.len() < MAX_POSITIONS {
            self.seen_position.resize(MAX_POSITIONS, 0);
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen_pc.fill(0);
            self.seen_position.fill(0);
            self.generation = 1;
        }
        self.stack.clear();
    }

    #[inline]
    fn first_visit(&mut self, pc: usize) -> bool {
        let slot = &mut self.seen_pc[pc];
        let first = *slot != self.generation;
        *slot = self.generation;
        first
    }

    #[inline]
    fn first_visit_position(&mut self, position: u16) -> bool {
        let slot = &mut self.seen_position[position as usize];
        let first = *slot != self.generation;
        *slot = self.generation;
        first
    }
}
