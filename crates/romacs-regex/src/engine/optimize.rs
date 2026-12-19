//! Bytecode analyses and rewrites after compilation: the longest match a
//! pattern can make, whether a loop body excludes its continuation, and the
//! resolution of `on_failure_jump_smart`.
//!
//! GNU: the "Optimization routines" of regex-emacs.c (`skip_one_char`,
//! `mutually_exclusive_p`, and `re_match_2_internal`'s handling of
//! `on_failure_jump_smart`).

use crate::emacs_char;
use crate::engine::matcher::fail::FAIL_STACK_ENTRY_LIMIT;
use crate::engine::opcode::{RegexOp, jump_offset, jump_target, opcode_len, store_number};
use crate::engine::pattern::CompiledPattern;
use std::collections::HashSet;

/// Conservative upper bound, in characters, on the buffer text a single
/// match attempt of this pattern can consume, or `None` when no finite
/// bound is known (repetition, backreferences, repeat counters, or a
/// bound past the cap). Every jump in a
/// loop-free program points forward, so the program is a left-to-right
/// DAG and the sum of every consuming opcode bounds any path through it.
/// `exactn` counts bytes, which only overestimates its character count.
pub fn pattern_max_match_chars(pattern: &CompiledPattern) -> Option<usize> {
    max_match_chars(&pattern.buffer)
}

/// A prefix must end on an opcode boundary and no jump may bypass its end.
fn max_match_chars(bytecode: &[u8]) -> Option<usize> {
    const CAP: usize = 512;
    let mut pc = 0usize;
    let mut total = 0usize;
    while pc < bytecode.len() {
        let op = RegexOp::from_byte(*bytecode.get(pc)?)?;
        let next = pc + opcode_len(bytecode, pc)?;
        if next > bytecode.len() {
            return None;
        }
        match op {
            RegexOp::Exactn => total += *bytecode.get(pc + 1)? as usize,
            op if op.consumes() => total += 1,
            RegexOp::Duplicate | RegexOp::SucceedN | RegexOp::JumpN | RegexOp::SetNumberAt => {
                return None;
            }
            op if (op == RegexOp::Jump || op.is_split())
                && !(next..=bytecode.len()).contains(&jump_target(bytecode, pc)) =>
            {
                return None;
            }
            _ => {}
        }
        if total > CAP {
            return None;
        }
        pc = next;
    }
    Some(total)
}

impl CompiledPattern {
    /// A tighter lower byte bound for the rightmost match when the search
    /// starts and stops at point. Round down to a character boundary.
    /// A leading one-character star cannot extend the rightmost match.
    /// Starting after its iterations can match the same suffix with zero
    /// iterations. The original matcher still decides every retained start.
    ///
    /// For long rewind loops, `low_ascii_run_bound` must bound the length in
    /// characters of every run of codes 0..=32 in
    /// the searched text, or return `None` if no such bound is available.
    #[inline]
    pub fn backward_point_limit(
        &self,
        origin: usize,
        limit: usize,
        point: usize,
        low_ascii_run_bound: impl FnOnce() -> Option<usize>,
    ) -> Option<usize> {
        let [prefix @ .., op, _] = self.rewind_bytecode()? else {
            return None;
        };
        if *op != RegexOp::AtDot as u8 || origin != point || !self.buffer_sealed {
            return None;
        }
        let span = origin.checked_sub(limit)?;
        let start = after_leading_star(self, prefix);
        let chars = max_match_chars(&prefix[start..])?;
        // The acyclic suffix and the initial split push at most once per
        // opcode. Only a rewind loop pushes again per consumed character.
        // Even a skipped, unsuccessful start must not overflow the stack.
        let budget = (FAIL_STACK_ENTRY_LIMIT - 1).checked_sub(prefix.len())?;
        if start != 0
            && self.buffer[0] == RegexOp::OnFailureJump as u8
            && span > budget
            && (low_ascii_run_bound()? > budget || !self.star_matches_only_low_ascii())
        {
            return None;
        }
        let bytes = if self.target_multibyte() {
            chars * emacs_char::MAX_MULTIBYTE_LENGTH
        } else {
            chars
        };
        (bytes < span).then(|| point - bytes)
    }

    /// The standard case map cannot turn another code into space or a
    /// control. A host case table can, even from beyond the byte bitmap.
    fn star_matches_only_low_ascii(&self) -> bool {
        if self.translation().is_some_and(|tr| tr.table.is_some()) {
            return false;
        }
        let Some(set) = one_char_match_superset(self, 3) else { return false };
        !set.high && set.ascii >> 33 == 0
    }
}

/// The rewind view gives both greedy star forms the same three-byte split,
/// one consuming opcode and three-byte jump back to the split.
fn after_leading_star(pattern: &CompiledPattern, prefix: &[u8]) -> usize {
    if prefix.len() < 7 || prefix[0] != RegexOp::OnFailureJump as u8 {
        return 0;
    }
    let exit = jump_target(prefix, 0);
    if (7..=prefix.len()).contains(&exit)
        && prefix[exit - 3] == RegexOp::Jump as u8
        && jump_target(prefix, exit - 3) == 0
        && simple_one_char_body(pattern, 3, exit - 3)
    {
        exit
    } else {
        0
    }
}

/// Is `[start, end)` exactly one character-matching opcode?  GNU
/// `skip_one_char (laststart) == b` (regex-emacs.c:1928): the compiler
/// splits trailing multi-char `exactn`s before postfix operators, so a
/// simple body is a single `anychar` / one-char `exactn` / `charset` /
/// `syntaxspec` / `categoryspec`.
pub(crate) fn simple_one_char_body(buf: &CompiledPattern, start: usize, end: usize) -> bool {
    let bytecode = &buf.buffer;
    let Some(op) = bytecode.get(start).copied().and_then(RegexOp::from_byte) else {
        return false;
    };
    if !op.consumes() {
        return false;
    }
    if op == RegexOp::Exactn {
        // One character only (multibyte chars span several bytes).
        let count = match bytecode.get(start + 1) {
            Some(&count) => count as usize,
            None => return false,
        };
        let char_len = if buf.multibyte() && count > 0 && start + 2 + count <= bytecode.len() {
            emacs_char::string_char(&bytecode[start + 2..start + 2 + count]).1
        } else {
            1
        };
        if count != char_len {
            return false;
        }
    }
    opcode_len(bytecode, start) == Some(end - start)
}

/// Conservative superset of the characters a single char-matching opcode
/// can accept: an ASCII bitmask plus a "may match something >= 0x80 /
/// multibyte" flag.  `None` = unanalyzable (syntax/category/class-bit
/// dependent — GNU resolves those against the live syntax table at its
/// runtime rewrite; our rewrite happens at compile time, so anything
/// table-dependent must stay unanalyzable to keep bytecode
/// table-independent).
#[derive(Clone, Copy, Default)]
struct CharSuperset {
    ascii: u128,
    high: bool,
}

impl CharSuperset {
    fn add_char(&mut self, ch: u32) {
        if ch < 0x80 {
            self.ascii |= 1u128 << ch;
        } else {
            self.high = true;
        }
    }

    fn union(&mut self, other: CharSuperset) {
        self.ascii |= other.ascii;
        self.high |= other.high;
    }

    fn disjoint(&self, other: &CharSuperset) -> bool {
        (self.ascii & other.ascii) == 0 && !(self.high && other.high)
    }
}

/// Match superset of the one char-matching opcode at `pos`.
fn one_char_match_superset(buf: &CompiledPattern, pos: usize) -> Option<CharSuperset> {
    let bytecode = &buf.buffer;
    let op = RegexOp::from_byte(*bytecode.get(pos)?)?;
    let mut set = CharSuperset::default();
    match op {
        RegexOp::Exactn => {
            let count = *bytecode.get(pos + 1)? as usize;
            if count == 0 || pos + 2 + count > bytecode.len() {
                return None;
            }
            // Pattern literals are stored translated (case-canonical);
            // the same holds for the sets compared against, so both
            // sides of the exclusivity test are in canonical space
            // (GNU compares RE_STRING_CHAR of the stored bytes too).
            if buf.multibyte() {
                let (ch, _) = emacs_char::string_char(&bytecode[pos + 2..pos + 2 + count]);
                set.add_char(ch);
            } else {
                set.add_char(u32::from(bytecode[pos + 2]));
            }
        }
        RegexOp::AnyChar => {
            // Everything except newline (u128 bits 0..=127 = ASCII).
            set.ascii = !(1u128 << b'\n');
            set.high = true;
        }
        RegexOp::Charset | RegexOp::CharsetNot => {
            return charset_superset(buf, pos, op == RegexOp::CharsetNot);
        }
        // Syntax and category tests depend on runtime tables.
        _ => return None,
    }
    Some(set)
}

/// The first 16 bitmap bytes already have the bit order of the ASCII
/// mask. Unset trailing bytes represent characters outside the set.
fn charset_superset(buf: &CompiledPattern, pos: usize, negate: bool) -> Option<CharSuperset> {
    let len = usize::from(*buf.buffer.get(pos + 1)? & 0x7f);
    let bitmap = buf.buffer.get(pos + 2..pos + 2 + len)?;
    let mut ascii = [0; 16];
    let count = ascii.len().min(len);
    ascii[..count].copy_from_slice(&bitmap[..count]);
    let ascii = u128::from_le_bytes(ascii);
    // Class bits and ranges only remove characters from a negated set.
    if negate {
        return Some(CharSuperset {
            ascii: !ascii,
            high: true,
        });
    }
    if buf.charset_class_bits.contains_key(&pos) {
        return None;
    }
    let mut set = CharSuperset {
        ascii,
        high: bitmap[count..].iter().any(|&b| b != 0),
    };
    if let Some(ranges) = buf.multibyte_charsets.get(&pos) {
        for &(lo, hi) in ranges {
            for c in lo..=hi.min(0x7f) {
                set.add_char(c);
            }
            set.high |= hi >= 0x80;
        }
    }
    Some(set)
}

/// Superset of the first characters matchable by the continuation
/// starting at `from` — a worklist walk in the style of GNU
/// `forall_firstchar` as used by `mutually_exclusive_p`
/// (regex-emacs.c:4025-4035).  Returns `None` when any reachable path is
/// unanalyzable or may accept the empty string (reaching `succeed` /
/// end-of-pattern), in which case the loop must stay backtrack-safe.
fn continuation_first_superset(buf: &CompiledPattern, from: usize) -> Option<CharSuperset> {
    let bytecode = &buf.buffer;
    let mut set = CharSuperset::default();
    let mut worklist: Vec<usize> = vec![from];
    let mut visited: HashSet<usize> = HashSet::new();

    while let Some(mut pc) = worklist.pop() {
        while visited.insert(pc) {
            // A possible success, including falling off the end, rules
            // out exclusivity. An immediately terminal Succeed is handled
            // separately by unconstrained_terminal_success.
            let op = RegexOp::from_byte(*bytecode.get(pc)?)?;
            match op {
                RegexOp::Exactn | RegexOp::AnyChar | RegexOp::Charset | RegexOp::CharsetNot => {
                    set.union(one_char_match_superset(buf, pc)?);
                    break;
                }
                // GNU mutually_exclusive_one treats endline as a newline.
                RegexOp::EndLine => {
                    set.add_char(u32::from(b'\n'));
                    break;
                }
                // If the body matched a character we were not at the end.
                RegexOp::EndBuf => break,
                RegexOp::Jump => {
                    pc = jump_target(bytecode, pc);
                    continue;
                }
                op if op.branches() => worklist.push(jump_target(bytecode, pc)),
                RegexOp::StartMemory
                | RegexOp::StopMemory
                | RegexOp::NoOp
                | RegexOp::SetNumberAt => {}
                op if op.is_assertion() => {}
                _ => return None,
            }
            pc += opcode_len(bytecode, pc)?;
        }
    }
    Some(set)
}

/// GNU `mutually_exclusive_p` (regex-emacs.c:4025): true if "the loop
/// body at `body_start` matches something" implies "the continuation at
/// `cont` fails".  Conservative: only provable byte-set disjointness
/// counts, so a `false` merely keeps the safe backtracking loop.
fn mutually_exclusive_p(buf: &CompiledPattern, body_start: usize, cont: usize) -> bool {
    let Some(body) = one_char_match_superset(buf, body_start) else {
        return false;
    };
    let Some(cont_set) = continuation_first_superset(buf, cont) else {
        return false;
    };
    body.disjoint(&cont_set)
}

/// GNU `mutually_exclusive_one`'s `case succeed` (regex-emacs.c:3938-3951),
/// in its narrowest form: the loop exit at `cont` reaches the pattern's
/// final non-POSIX `Succeed` with nothing but `NoOp`s on the way.
///
/// GNU's argument: when N and N+1 iterations of the one-char body both
/// match, the `succeed` after N+1 always wins (the greedy path reaches it
/// first and `succeed` ends the whole match), so the `succeed` after N
/// may be treated as a failure and the loop needs no per-iteration
/// failure point.  It holds only while the path from the loop exit to
/// `succeed` is *unconstrained* — no operator that could reject the
/// longer run.  GNU tracks that with `data->unconstrained`; here only the
/// trivially unconstrained path qualifies.  Assertions, captures, jumps,
/// alternation, `PosixEnd` and every other continuation keep the
/// existing analysis (and, failing it, the backtracking loop).
///
/// The body must be the verified one-character shape
/// ([`simple_one_char_body`]) and analyzable by
/// [`one_char_match_superset`]: a single opcode that either matches one
/// character or fails without consuming, so the keep-string exit resumes
/// at the same string position the per-iteration frame would have
/// restored.  Matching predicates, case translation, ranges, stops,
/// registers and quit polling are untouched — only the frame protocol of
/// this one loop changes, exactly as in GNU's rewrite.
fn unconstrained_terminal_success(
    buf: &CompiledPattern,
    body_start: usize,
    body_end: usize,
    cont: usize,
) -> bool {
    if buf.posix()
        || !simple_one_char_body(buf, body_start, body_end)
        || one_char_match_superset(buf, body_start).is_none()
    {
        return false;
    }
    let bytecode = &buf.buffer;
    let mut pc = cont;
    while bytecode.get(pc) == Some(&(RegexOp::NoOp as u8)) {
        pc += 1;
    }
    // The compiler emits exactly one `Succeed`, as the last byte of a
    // non-POSIX pattern (see `regex_compile_lisp_with_translation`).
    pc + 1 == bytecode.len() && bytecode[pc] == RegexOp::Succeed as u8
}

/// Resolve every `on_failure_jump_smart` in freshly-compiled bytecode.
///
/// GNU performs this rewrite lazily on first execution
/// (regex-emacs.c:4864-4906, discarding `const` and making `re_match`
/// non-reentrant); romacs shares compiled patterns via a cache, so the
/// rewrite happens once here, immediately after compilation — same
/// resulting bytecode, no runtime mutation:
///
/// - exclusive loop (`mutually_exclusive_p`, or GNU's `unconstrained`
///   terminal-`succeed` case, `unconstrained_terminal_success`): the opcode
///   becomes
///   `on_failure_keep_string_jump` and the trailing jump is retargeted
///   from the opcode to the loop body (GNU `STORE_NUMBER (p2 - 2,
///   mcnt + 3)`), so ONE failure point is pushed for the whole loop and
///   iterations do not save/restore the string position;
/// - otherwise it becomes a plain `on_failure_jump`.
pub(crate) fn resolve_smart_jumps(buf: &mut CompiledPattern) {
    let mut pc = 0;
    let mut prev_start: Option<usize> = None;
    while pc < buf.buffer.len() {
        let Some(len) = opcode_len(&buf.buffer, pc) else {
            return;
        };
        if buf.buffer[pc] == RegexOp::OnFailureJumpSmart as u8 {
            resolve_one_smart_jump(buf, pc, prev_start);
        }
        prev_start = Some(pc);
        pc += len;
    }
}

fn resolve_one_smart_jump(buf: &mut CompiledPattern, p3: usize, prev_start: Option<usize>) {
    // Expected shape (emitted by `compile_repetition`):
    //   p3: on_failure_jump_smart <offset -> p2>
    //   p3+3: <one-char body>
    //   p2-3: jump <offset -> p3>
    //   p2: continuation
    // Default to the safe plain loop; upgrade if the shape checks out
    // and the body excludes the continuation.
    buf.buffer[p3] = RegexOp::OnFailureJump as u8;
    if p3 + 3 > buf.buffer.len() {
        return;
    }
    let p2 = jump_target(&buf.buffer, p3);
    if p2 < p3 + 6 || p2 > buf.buffer.len() {
        return;
    }
    let jump_at = p2 - 3;
    if buf.buffer[jump_at] != RegexOp::Jump as u8 {
        return;
    }
    if jump_target(&buf.buffer, jump_at) != p3 {
        return;
    }
    if mutually_exclusive_p(buf, p3 + 3, p2)
        || unconstrained_terminal_success(buf, p3 + 3, jump_at, p2)
    {
        let Some(back) = jump_offset(jump_at, p3 + 3) else {
            return;
        };
        buf.buffer[p3] = RegexOp::OnFailureKeepStringJump as u8;
        store_number(&mut buf.buffer, jump_at + 1, back);
        return;
    }
    // Non-exclusive loop: keep-string is off the table, so a PP*-duplicated
    // body only costs an extra dispatch and loop-head execution per loop
    // entry.  When the op right before the loop is a verified identical copy
    // of the body (`P; OFJ exit; P'; Jump OFJ` — PP* by construction, or a
    // literal `PP*` which is semantically the same `P+`), demote it in place
    // to the body-first plus shape the matcher fuses at per-iteration-frame
    // cost with no loop-entry overhead:
    //   P; OFJ exit; Jump P; <dead NoOps>
    // The dead NoOps keep the buffer length and every other offset stable;
    // the OFJ keeps its exit target.  `prev_start` comes from the resolver's
    // linear walk, so `P` is a real opcode boundary.
    let body_start = p3 + 3;
    let plen = jump_at - body_start;
    let Some(first_p) = prev_start else {
        return;
    };
    if first_p + plen != p3
        || buf.buffer[first_p..p3] != buf.buffer[body_start..jump_at]
        || buf.multibyte_charsets.get(&first_p) != buf.multibyte_charsets.get(&body_start)
        || buf.charset_class_bits.get(&first_p) != buf.charset_class_bits.get(&body_start)
    {
        return;
    }
    let Some(back) = jump_offset(body_start, first_p) else {
        return;
    };
    buf.buffer[body_start] = RegexOp::Jump as u8;
    store_number(&mut buf.buffer, body_start + 1, back);
    for byte in &mut buf.buffer[body_start + 3..p2] {
        *byte = RegexOp::NoOp as u8;
    }
    // The demoted copy's charset side entries are dead with it.
    buf.multibyte_charsets.remove(&body_start);
    buf.charset_class_bits.remove(&body_start);
}
