//! GNU `re_match_2_internal`. The backtracker owns the current instruction
//! and input positions. Choice points and their register and counter deltas
//! live in reusable scratch shared by all candidates of a search.

use super::fail::{
    FAIL_STACK_ENTRY_LIMIT, FailFrame, FailUndo, FailureInput, FailureOrigin, FailureResume,
    MatchScratch, PARITY_POP_BUDGET, check_infinite_loop, get_counter, note_search_work,
    set_counter, set_matcher_overflow,
};
use super::route::set_pike_fallback;
use super::step::Subject;
use crate::engine::opcode::{RegexOp, extract_number_u16, relative_target};
use crate::engine::pattern::{MatchRegisters, register_position};
use crate::engine::translate::re_tr;

/// The host samples its probe once per 32 polls, so a quit waits at
/// most 2,048 iterations of a tight loop.
const QUIT_STRIDE: u32 = 64;

/// Count retries, keeping the straight-line dispatch path free of budget
/// checks. An eligible pattern can switch to Pike after 8,000 retries.
/// A second run checking GNU stack overflow has its own, larger limit.
#[derive(Clone, Copy)]
pub(crate) enum Budget {
    Pike,
    Parity,
    Unlimited,
}

struct Backtracker<'a, 's, const SEALED: bool> {
    subject: &'a Subject<'a>,
    scratch: &'s mut MatchScratch,
    code: &'a [u8],
    pc: usize,
    d: usize,
    segment_start: usize,
    best: Option<usize>,
    touched_horizon: bool,
    budget: Budget,
    retries_left: u64,
    quit_left: u32,
}

impl Subject<'_> {
    pub(crate) fn run(
        &self,
        scratch: &mut MatchScratch,
        pos: usize,
        budget: Budget,
        regs: &mut MatchRegisters,
    ) -> Option<usize> {
        scratch.begin(self.pattern.re_nsub, self.pattern.posix());
        if self.pattern.buffer_sealed {
            Backtracker::<true>::run(self, scratch, budget, pos, regs)
        } else {
            Backtracker::<false>::run(self, scratch, budget, pos, regs)
        }
    }

    /// The number of bytes compared before a mismatch, or `None` when a
    /// character comparison is needed. With a common encoding and no
    /// translation, equal strings can be accepted as a whole.
    #[inline]
    fn literal_prefix(&self, literal: &[u8], d: usize) -> Option<usize> {
        let end = d + literal.len();
        if end > self.stop {
            return None;
        }
        let window = self.text.get(d..end)?;
        let translation = self.pattern.translation();
        if translation.is_none() && self.pattern.multibyte() == self.pattern.target_multibyte() {
            let Some(at) = window.iter().zip(literal).position(|(a, b)| a != b) else {
                return Some(literal.len());
            };
            // The common prefix is identical, so scan it just once.
            return (window[..=at].is_ascii() && literal[at].is_ascii()).then_some(at);
        }
        for (i, (&input, &expected)) in window.iter().zip(literal).enumerate() {
            if !input.is_ascii() || !expected.is_ascii() {
                return None;
            }
            let ch = re_tr(translation, u32::from(input));
            if ch >= 0x80 {
                return None;
            }
            if ch != u32::from(expected) {
                return Some(i);
            }
        }
        Some(literal.len())
    }

    #[inline]
    fn literal_chars(&self, literal: &[u8], d: &mut usize) -> bool {
        let mut offset = 0;
        while offset < literal.len() {
            let Some((pattern_len, input_len)) = self.literal_char(literal, offset, *d) else {
                return false;
            };
            offset += pattern_len;
            *d += input_len;
        }
        true
    }
}

impl<'a, 's, const SEALED: bool> Backtracker<'a, 's, SEALED> {
    #[inline]
    fn new(
        subject: &'a Subject<'a>,
        scratch: &'s mut MatchScratch,
        budget: Budget,
        pos: usize,
    ) -> Self {
        Self {
            subject,
            scratch,
            code: &subject.pattern.buffer,
            pc: 0,
            d: pos,
            segment_start: pos,
            best: None,
            touched_horizon: false,
            budget,
            retries_left: match budget {
                Budget::Pike => 8_000,
                Budget::Parity => PARITY_POP_BUDGET,
                Budget::Unlimited => u64::MAX,
            },
            quit_left: 1,
        }
    }

    fn run(
        subject: &'a Subject<'a>,
        scratch: &'s mut MatchScratch,
        budget: Budget,
        pos: usize,
        regs: &mut MatchRegisters,
    ) -> Option<usize> {
        let mut engine = Self::new(subject, scratch, budget, pos);
        loop {
            let op = engine.op()?;
            let matched = match op {
                RegexOp::NoOp => {
                    engine.skip_padding();
                    true
                }
                RegexOp::Succeed | RegexOp::PosixEnd if engine.finish(op) => break,
                RegexOp::Succeed | RegexOp::PosixEnd => false,
                RegexOp::Exactn => engine.literal()?,
                RegexOp::AnyChar | RegexOp::Charset | RegexOp::CharsetNot => {
                    engine.character(op)?
                }
                RegexOp::Duplicate => engine.duplicate(),
                RegexOp::StartMemory | RegexOp::StopMemory => {
                    engine.capture(op)?;
                    true
                }
                RegexOp::Jump
                | RegexOp::OnFailureJump
                | RegexOp::OnFailureJumpSmart
                | RegexOp::OnFailureKeepStringJump
                | RegexOp::OnFailureJumpLoop
                | RegexOp::OnFailureJumpNastyloop => {
                    engine.branch(op)?;
                    true
                }
                RegexOp::SucceedN | RegexOp::JumpN | RegexOp::SetNumberAt => {
                    engine.interval(op)?;
                    true
                }
                RegexOp::SyntaxSpec
                | RegexOp::NotSyntaxSpec
                | RegexOp::SyntaxSpecSet
                | RegexOp::CategorySpec
                | RegexOp::NotCategorySpec => engine.spec(op)?,
                _ => {
                    engine.pc += 1;
                    engine.subject.assertion(op, engine.d)
                }
            };
            if !matched && !engine.retry()? {
                break;
            }
        }
        engine.publish(pos, regs)
    }

    #[inline]
    fn byte(&self, at: usize) -> u8 {
        let code = self.code;
        if SEALED {
            debug_assert!(at < code.len());
            // UNSAFE(dispatch): avoid rechecking the sealed program per operand.
            // SAFETY: validate_sealed_buffer proves operand spans, terminal
            // instruction and jump targets. Linear advances and saved resumes
            // stay on those boundaries. Loop peeks only follow a validated
            // split or look back to a checked target of a jump.
            unsafe { *code.get_unchecked(at) }
        } else {
            code[at]
        }
    }

    #[inline]
    fn op(&self) -> Option<RegexOp> {
        if !SEALED && self.pc >= self.code.len() {
            return Some(RegexOp::PosixEnd);
        }
        let op = RegexOp::from_byte(self.byte(self.pc));
        if SEALED {
            debug_assert!(op.is_some());
            // UNSAFE(dispatch): omit a redundant opcode test in every iteration.
            // SAFETY: validate_sealed_buffer decodes every reachable boundary
            // with RegexOp::from_byte. Linear, branch and retry successors
            // are always boundaries of the same immutable bytecode.
            Some(unsafe { op.unwrap_unchecked() })
        } else {
            op
        }
    }

    #[inline]
    fn target(&self, at: usize) -> usize {
        relative_target(
            at,
            i16::from_le_bytes([self.byte(at + 1), self.byte(at + 2)]),
        )
    }

    #[inline]
    fn poll(&mut self) -> Option<()> {
        self.quit_left -= 1;
        if self.quit_left == 0 {
            self.quit_left = QUIT_STRIDE;
            if crate::host::quit_pending() {
                return None;
            }
        }
        Some(())
    }

    #[inline]
    fn touch(&mut self, d: usize) {
        if self.scratch.horizon && d >= self.subject.stop {
            self.touched_horizon = true;
        }
    }

    /// A POSIX match ending before the bound can still be improved.
    /// Keep the first set of captures on a tie.
    #[inline]
    fn finish(&mut self, op: RegexOp) -> bool {
        self.touch(self.d);
        if self.d > self.subject.stop {
            return false;
        }
        if op == RegexOp::PosixEnd && self.subject.pattern.posix() && self.d < self.subject.stop {
            if !self.scratch.frames.is_empty() {
                if self.best.is_none_or(|end| self.d > end) {
                    self.best = Some(self.d);
                    self.scratch.save_best();
                }
                return false;
            }
            if let Some(end) = self.best
                && end >= self.d
            {
                self.d = end;
                self.scratch.restore_best();
            }
        }
        true
    }

    fn publish(&mut self, pos: usize, regs: &mut MatchRegisters) -> Option<usize> {
        self.touch(self.d);
        if self.touched_horizon {
            self.scratch.hit_horizon = true;
            return None;
        }
        regs.start.clear();
        regs.end.clear();
        regs.start.push(register_position(pos));
        regs.end.push(register_position(self.d));
        for (start, end) in self
            .scratch
            .regstart
            .iter()
            .zip(&self.scratch.regend)
            .skip(1)
        {
            regs.start.push(start.map_or(-1, register_position));
            regs.end.push(end.map_or(-1, register_position));
        }
        Some(self.d)
    }

    /// A spent budget aborts this attempt even if there is a saved POSIX
    /// result. Exhausting the alternatives normally can commit that result.
    #[inline]
    fn retry(&mut self) -> Option<bool> {
        self.touch(self.d);
        let forward = self.d.saturating_sub(self.segment_start) as u64;
        self.scratch.work = self
            .scratch
            .work
            .saturating_add(forward.saturating_add(1));
        if self.retries_left == 0 {
            match self.budget {
                Budget::Pike => set_pike_fallback(),
                Budget::Parity | Budget::Unlimited => self.scratch.parity_abandoned = true,
            }
            return None;
        }
        self.retries_left -= 1;
        if let Some((pc, d)) = self.scratch.backtrack(self.d) {
            self.pc = pc;
            self.d = d;
            self.segment_start = d;
            return Some(true);
        }
        let Some(end) = self.best else {
            self.scratch.hit_horizon = self.touched_horizon;
            if !self.touched_horizon {
                note_search_work(self.scratch);
            }
            return None;
        };
        self.d = end;
        self.scratch.restore_best();
        Some(false)
    }

    #[inline]
    fn require_space(&mut self) -> Option<()> {
        let depth = self.scratch.frames.len() + self.scratch.undo.len();
        if depth >= FAIL_STACK_ENTRY_LIMIT {
            if self.touched_horizon {
                self.scratch.hit_horizon = true;
            } else {
                set_matcher_overflow();
            }
            return None;
        }
        #[cfg(test)]
        super::route::note_fail_stack_push(depth + 1, self.d);
        Some(())
    }

    #[inline]
    fn push(&mut self, origin: usize, resume: usize, input: FailureInput) -> Option<()> {
        self.require_space()?;
        self.scratch.frames.push(FailFrame {
            undo_mark: self.scratch.undo.len(),
            origin: FailureOrigin(origin),
            resume: FailureResume(resume),
            input,
        });
        Some(())
    }

    #[inline]
    fn save(&mut self, delta: FailUndo) -> Option<()> {
        self.require_space()?;
        self.scratch.undo.push(delta);
        Some(())
    }

    #[inline]
    fn split_loop(&mut self, at: usize, exit: usize) -> Option<()> {
        if check_infinite_loop(&self.scratch.frames, FailureOrigin(at), self.d) {
            self.pc = exit;
            Some(())
        } else {
            self.push(at, exit, FailureInput::Restore(self.d))
        }
    }

    /// Syntax fusion keeps opcode offsets stable by padding a shorter
    /// replacement with consecutive no-ops.
    #[inline]
    fn skip_padding(&mut self) {
        self.pc += 1;
        while SEALED && self.byte(self.pc) == RegexOp::NoOp as u8 {
            self.pc += 1;
        }
    }

    #[inline]
    fn branch(&mut self, op: RegexOp) -> Option<()> {
        if op == RegexOp::Jump {
            // Alternation exits can lead straight to the next arm's
            // exit or a loop back edge. Poll once per jump as usual.
            loop {
                self.poll()?;
                self.pc = self.target(self.pc);
                if !SEALED || self.byte(self.pc) != RegexOp::Jump as u8 {
                    return Some(());
                }
            }
        }
        let at = self.pc;
        let exit = self.target(at);
        self.pc += 3;
        let input = match op {
            RegexOp::OnFailureKeepStringJump => FailureInput::KeepCurrent,
            RegexOp::OnFailureJumpLoop => return self.split_loop(at, exit),
            RegexOp::OnFailureJumpNastyloop => {
                debug_assert_eq!(self.code[at - 1], RegexOp::NoOp as u8);
                if check_infinite_loop(&self.scratch.frames, FailureOrigin(at - 1), self.d) {
                    return Some(());
                }
                FailureInput::NastyloopRetry(self.d)
            }
            _ => FailureInput::Restore(self.d),
        };
        self.push(at, exit, input)
    }

    fn interval(&mut self, op: RegexOp) -> Option<()> {
        let at = self.pc;
        let code = self.code;
        self.pc += 5;
        let pos = if op == RegexOp::SetNumberAt {
            self.target(at)
        } else {
            at + 3
        };
        let val = get_counter(&self.scratch.counters, code, pos);
        let new = if op == RegexOp::SetNumberAt {
            extract_number_u16(code, at + 3)
        } else if val != 0 {
            if op == RegexOp::JumpN {
                self.pc = self.target(at);
            }
            val - 1
        } else if op == RegexOp::SucceedN {
            return self.split_loop(at, self.target(at));
        } else {
            return Some(());
        };
        self.save(FailUndo::Counter { pos, val })?;
        set_counter(&mut self.scratch.counters, pos, new);
        Some(())
    }

    #[inline]
    fn group(&mut self) -> usize {
        let idx = usize::from(self.byte(self.pc + 1));
        self.pc += 2;
        idx
    }

    #[inline]
    fn capture(&mut self, op: RegexOp) -> Option<()> {
        let idx = self.group();
        if idx < self.scratch.regstart.len() {
            if op == RegexOp::StartMemory {
                self.save(FailUndo::Reg {
                    idx,
                    start: self.scratch.regstart[idx],
                    end: self.scratch.regend[idx],
                })?;
                self.scratch.regstart[idx] = Some(self.d);
            } else {
                self.scratch.regend[idx] = Some(self.d);
            }
        }
        Some(())
    }

    fn duplicate(&mut self) -> bool {
        let idx = self.group();
        let Some(&Some(start)) = self.scratch.regstart.get(idx) else {
            return false;
        };
        let Some(&Some(end)) = self.scratch.regend.get(idx) else {
            return false;
        };
        let text = self.subject.text;
        let Some(captured) = text.get(start..end) else {
            return false;
        };
        let next = self.d + captured.len();
        if next > self.subject.stop {
            self.touch(next);
            return false;
        }
        let Some(window) = text.get(self.d..next) else {
            return false;
        };
        let tr = |&b: &u8| re_tr(self.subject.pattern.translation(), u32::from(b));
        if captured.iter().map(tr).ne(window.iter().map(tr)) {
            return false;
        }
        self.d = next;
        true
    }

    #[inline]
    fn spec(&mut self, op: RegexOp) -> Option<bool> {
        let subject = self.subject;
        let code = self.code;
        let at = self.pc;
        let next = at + if op == RegexOp::SyntaxSpecSet { 3 } else { 2 };
        let Some(len) = subject.spec(op, code, at, self.d) else {
            return Some(false);
        };
        self.d += len;
        self.repeat(next, |d| {
            let Some(len) = subject.spec(op, code, at, *d) else {
                return false;
            };
            *d += len;
            true
        })
    }

    #[inline]
    fn literal(&mut self) -> Option<bool> {
        let subject = self.subject;
        let start = self.pc + 2;
        let next = start + usize::from(self.byte(self.pc + 1));
        let literal = &self.code[start..next];
        // The first attempt exposes the partial advance to keep-string
        // frames. Subsequent fused iterations commit only complete literals.
        let ascii = if self.d < subject.stop
            && let Some(&byte) = subject.text.get(self.d)
            && let Some(&expected) = literal.first()
            && byte.is_ascii()
        {
            // The compiler re-encodes each translated literal. Only an
            // ASCII leading byte can stand for this ASCII character.
            let ch = re_tr(subject.pattern.translation(), u32::from(byte));
            if ch < 0x80 && ch != u32::from(expected) {
                return Some(false);
            }
            ch < 0x80 && literal.len() == 1
        } else {
            false
        };
        if ascii {
            self.d += 1;
        } else if let Some(bytes) = subject.literal_prefix(literal, self.d) {
            self.d += bytes;
            if bytes != literal.len() {
                return Some(false);
            }
        } else if !subject.literal_chars(literal, &mut self.d) {
            return Some(false);
        }
        self.repeat(next, |d| subject.literal_chars(literal, d))
    }

    #[inline]
    fn character(&mut self, op: RegexOp) -> Option<bool> {
        let subject = self.subject;
        let at = self.pc;
        if op == RegexOp::AnyChar {
            self.consume(at + 1, |d| subject.any_char(d))
        } else {
            let bitmap_len = usize::from(self.byte(at + 1) & 0x7f);
            let Some(len) = subject.charset(at, self.d) else {
                return Some(false);
            };
            self.d += len;
            self.repeat(at + 2 + bitmap_len, |d| {
                let Some(len) = subject.charset(at, *d) else {
                    return false;
                };
                *d += len;
                true
            })
        }
    }

    #[inline]
    fn consume(&mut self, next: usize, step: impl Fn(usize) -> Option<usize>) -> Option<bool> {
        let Some(len) = step(self.d) else {
            return Some(false);
        };
        self.d += len;
        self.repeat(next, |d| {
            let Some(len) = step(*d) else {
                return false;
            };
            *d += len;
            true
        })
    }

    /// Fuse a greedy one-atom loop, retaining the failure point before
    /// each retry unless a keep-string frame already guards the loop.
    #[inline]
    fn repeat(&mut self, next: usize, step: impl Fn(&mut usize) -> bool) -> Option<bool> {
        let at = self.pc;
        self.pc = next;
        let Some(shape) = self.loop_shape(at, next) else {
            return Some(true);
        };
        loop {
            if let Loop::Rewind { origin, exit } = shape {
                self.push(origin, exit, FailureInput::Restore(self.d))?;
            }
            self.poll()?;
            let mut d = self.d;
            if !step(&mut d) {
                self.touch(d);
                return Some(false);
            }
            self.d = d;
        }
    }

    #[inline]
    fn loop_shape(&self, at: usize, next: usize) -> Option<Loop> {
        if !SEALED {
            return None;
        }
        let split = RegexOp::OnFailureJump as u8;
        let jump = RegexOp::Jump as u8;
        let origin = match self.byte(next) {
            b if b == split && self.byte(next + 3) == jump && self.target(next + 3) == at => next,
            b if b == jump => {
                let target = self.target(next);
                if target == at {
                    return Some(Loop::Keep);
                }
                if at.checked_sub(3) != Some(target) || self.byte(target) != split {
                    return None;
                }
                target
            }
            _ => return None,
        };
        Some(Loop::Rewind {
            origin,
            exit: self.target(origin),
        })
    }
}

enum Loop {
    Keep,
    Rewind { origin: usize, exit: usize },
}
