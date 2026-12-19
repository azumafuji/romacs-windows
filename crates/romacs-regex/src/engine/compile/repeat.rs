//! Postfix operators (`*`, `+`, `?` and their non-greedy forms) and
//! intervals (`\{n,m\}`).
//!
//! GNU: `regex_compile`'s `handle_plus` and `handle_interval` cases and
//! `GET_INTERVAL_COUNT` in regex-emacs.c.

use crate::emacs_char;
use crate::engine::compile::RegexCompileError;
use crate::engine::compile::emit::{
    append_jump, insert_jump, insert_jump2, insert_set_number_at, store_jump2_at,
};
use crate::engine::opcode::RegexOp;
use crate::engine::optimize::simple_one_char_body;
use crate::engine::pattern::{CompiledPattern, MatchMode};

/// Split the final character out of a multi-character `exactn` atom.
///
/// GNU `regex-emacs.c` avoids building one `exactn` across a character
/// followed by a postfix or interval operator (see the `normal_char`
/// check for `*`, `+`, `?`, and `\{`). Since this Rust compiler may
/// already have coalesced adjacent literal characters, split lazily
/// before compiling the repeat so `ab\{0,1\}` repeats only `b`, not
/// the whole `ab`.
pub(crate) fn split_trailing_exactn_atom_if_needed(
    buf: &mut CompiledPattern,
    laststart: usize,
) -> usize {
    if buf.buffer.get(laststart).copied() != Some(RegexOp::Exactn as u8) {
        return laststart;
    }

    let count_pos = laststart + 1;
    let Some(&count_byte) = buf.buffer.get(count_pos) else {
        return laststart;
    };
    let count = count_byte as usize;
    let exact_start = count_pos + 1;
    let exact_end = exact_start + count;
    if exact_end > buf.buffer.len() {
        return laststart;
    }
    let exact_bytes = &buf.buffer[exact_start..exact_end];
    let last_char_start = if buf.multibyte() {
        let mut rel = 0;
        let mut previous = 0;
        let mut chars = 0;
        while rel < exact_bytes.len() {
            previous = rel;
            let (_, len) = emacs_char::string_char(&exact_bytes[rel..]);
            rel += len;
            chars += 1;
        }
        if chars > 1 { Some(previous) } else { None }
    } else if count > 1 {
        Some(count - 1)
    } else {
        None
    };

    let Some(split_start) = last_char_start else {
        return laststart;
    };

    // Split in place. The suffix is already at the right position once
    // we insert its opcode and length at the split.
    let Ok(prefix) = u8::try_from(split_start) else {
        return laststart;
    };
    let split_atom = exact_start + split_start;
    buf.buffer[count_pos] = prefix;
    buf.buffer.splice(
        split_atom..split_atom,
        [RegexOp::Exactn as u8, count_byte - prefix],
    );
    split_atom
}

/// Emit the effective postfix after merging adjacent repetition operators.
pub(super) fn compile_repetition(
    op: u8,
    greedy: bool,
    start: usize,
    buf: &mut CompiledPattern,
) -> Result<(), RegexCompileError> {
    match op {
        b'?' => optional(buf, start, greedy),
        b'*' | b'+' if greedy => greedy_loop(buf, start, op == b'*'),
        b'*' | b'+' => lazy_loop(buf, start, op == b'*'),
        _ => unreachable!("the parser passes only postfix operators"),
    }
}

fn greedy_loop(
    buf: &mut CompiledPattern,
    start: usize,
    zero_ok: bool,
) -> Result<(), RegexCompileError> {
    let end = buf.buffer.len();
    let simple = simple_one_char_body(buf, start, end);
    let branch = if simple {
        RegexOp::OnFailureJumpSmart
    } else if repeated_body_may_match_empty(&buf.buffer[start..end]) {
        RegexOp::OnFailureJumpLoop
    } else {
        RegexOp::OnFailureJump
    };
    let head = if !zero_ok && simple {
        // GNU turns P+ into PP* for one-character bodies. Duplicate the
        // character's side-table entries along with the opcode.
        buf.buffer.extend_from_within(start..end);
        buf.clone_charset_keys(start, end, end);
        end
    } else {
        start
    };
    // A non-simple P+ enters the body before its first split. Both star
    // forms enter the split first. Failure always skips the back edge.
    let split = if zero_ok || simple { head } else { end };
    insert_jump(buf, split, branch, buf.buffer.len() + 6)?;
    append_jump(buf, RegexOp::Jump, head)
}

fn lazy_loop(
    buf: &mut CompiledPattern,
    start: usize,
    zero_ok: bool,
) -> Result<(), RegexCompileError> {
    // GNU 1980-2006: P*? skips to the condition, P+? starts at the body.
    // Nullable bodies need a NoOp marker for the zero-progress check.
    let nullable = repeated_body_may_match_empty(&buf.buffer[start..]);
    let branch = if nullable {
        buf.buffer.push(RegexOp::NoOp as u8);
        RegexOp::OnFailureJumpNastyloop
    } else {
        RegexOp::OnFailureJump
    };
    let body = if zero_ok {
        insert_jump(buf, start, RegexOp::Jump, buf.buffer.len() + 3)?;
        start + 3
    } else {
        start
    };
    append_jump(buf, branch, body)
}

fn optional(
    buf: &mut CompiledPattern,
    start: usize,
    greedy: bool,
) -> Result<(), RegexCompileError> {
    if greedy {
        return insert_jump(buf, start, RegexOp::OnFailureJump, buf.buffer.len() + 3);
    }
    // GNU 2009-2015: ?? tries skipping the body first and keeps the
    // body as the failure continuation. The Pike VM excludes this shape.
    if !buf.posix() {
        buf.mode = MatchMode::LazyOptional;
    }
    insert_jump(buf, start, RegexOp::OnFailureJump, start + 6)?;
    insert_jump(buf, start + 3, RegexOp::Jump, buf.buffer.len() + 3)
}

/// GNU's non-greedy `*?` / `+?` loops use the "repeat until fail"
/// layout from `src/regex-emacs.c:1980-2006`, not the eager
/// `on_failure_keep_string_jump` prefix form used for some greedy
/// optimizations. We only need to know whether the repeated body
/// could match the empty string in order to pick between
/// `on_failure_jump` and `on_failure_jump_nastyloop`.
///
/// A full `analyze_first` port would be ideal, but a conservative
/// first-opcode check is sufficient here: return `false` only for
/// obviously consuming atoms. Everything else falls back to the
/// nastyloop opcode, which is slower but semantics-safe.
fn repeated_body_may_match_empty(body: &[u8]) -> bool {
    !body
        .first()
        .copied()
        .and_then(RegexOp::from_byte)
        .is_some_and(RegexOp::consumes)
}

/// Read one count of an interval and the character after it, as GNU's
/// `GET_INTERVAL_COUNT` (regex-emacs.c): the pattern ending before that
/// character is "Unmatched \\{", and a count over `RE_DUP_MAX` is invalid
/// as soon as its digit is read.  No digits is `None`.
fn interval_count(pattern: &[u8], p: &mut usize) -> Result<(Option<u16>, u8), RegexCompileError> {
    let mut count: Option<u16> = None;
    loop {
        let &c = pattern
            .get(*p)
            .ok_or_else(|| RegexCompileError::new("Unmatched \\{"))?;
        *p += 1;
        if !c.is_ascii_digit() {
            return Ok((count, c));
        }
        let next = count
            .unwrap_or(0)
            .checked_mul(10)
            .and_then(|n| n.checked_add(u16::from(c - b'0')))
            .ok_or_else(|| RegexCompileError::new("Invalid content of \\{\\}"))?;
        count = Some(next);
    }
}

/// Parse the interval after `\{`, leaving `p` past its `\}`.
/// Returns (min, max) where max=None means unbounded.
///
/// GNU's `handle_interval` in regex-emacs.c, with its order of errors: a
/// missing lower bound is 0 and a missing upper bound after the comma is
/// unbounded; bounds that descend, or a character other than the closing
/// backslash, are "Invalid content of \\{\\}"; the pattern ending after
/// that backslash is "Trailing backslash".
pub(crate) fn parse_interval(
    pattern: &[u8],
    p: &mut usize,
) -> Result<(u16, Option<u16>), RegexCompileError> {
    let (lower, after_lower) = interval_count(pattern, p)?;
    let min = lower.unwrap_or(0);
    let (max, close) = if after_lower == b',' {
        interval_count(pattern, p)?
    } else {
        (Some(min), after_lower)
    };
    if max.is_some_and(|max| max < min) || close != b'\\' {
        return Err(RegexCompileError::new("Invalid content of \\{\\}"));
    }
    match pattern.get(*p) {
        None => Err(RegexCompileError::new("Trailing backslash")),
        Some(b'}') => {
            *p += 1;
            Ok((min, max))
        }
        Some(_) => Err(RegexCompileError::new("Invalid content of \\{\\}")),
    }
}

/// Compile an interval \{n,m\} into GNU's counted interval bytecode.
///
/// This mirrors `src/regex-emacs.c`'s interval layout:
///
/// ```text
/// set_number_at <jump_n count> <upper>
/// set_number_at <succeed_n count> <lower>
/// succeed_n     <after jump_n>   <lower>
/// <body>
/// jump_n        <succeed_n>      <upper - 1>
/// ```
///
/// GNU uses `on_failure_jump_loop` instead of `succeed_n` for a zero
/// lower bound and omits the upper-bound `jump_n` when no finite upper
/// bound exists.  Keeping this counted shape matters for large intervals
/// such as CC Mode's `[[:alnum:]]\\{,1000\\}`: expanding the body into
/// hundreds of optional copies creates backtracking behavior GNU avoids.
pub(crate) fn compile_interval(
    min: u16,
    max: Option<u16>,
    laststart: usize,
    buf: &mut CompiledPattern,
) -> Result<(), RegexCompileError> {
    if max == Some(0) {
        buf.buffer.truncate(laststart);
        buf.truncate_charset_keys(laststart);
        return Ok(());
    }
    if min == 1 && max == Some(1) {
        return Ok(());
    }
    let tail_len = match max {
        None => 3,
        Some(1) => 0,
        Some(_) => 5,
    };
    let exit = buf.buffer.len() + tail_len;
    let head = if min == 0 {
        insert_jump(buf, laststart, RegexOp::OnFailureJumpLoop, exit + 3)?;
        laststart
    } else {
        insert_jump2(buf, laststart, RegexOp::SucceedN, exit + 5, min)?;
        insert_set_number_at(buf, laststart, 5, min)?;
        laststart + 5
    };
    match max {
        None => append_jump(buf, RegexOp::Jump, head),
        Some(1) => Ok(()),
        Some(limit) => {
            let at = buf.buffer.len();
            buf.buffer
                .extend_from_slice(&[RegexOp::JumpN as u8, 0, 0, 0, 0]);
            store_jump2_at(&mut buf.buffer, at, RegexOp::JumpN, head, limit - 1)?;
            insert_set_number_at(buf, laststart, at + 5 - laststart, limit - 1)
        }
    }
}
