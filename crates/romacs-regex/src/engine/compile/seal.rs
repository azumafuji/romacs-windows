//! Facts proved about a compiled buffer once it is complete: that it is
//! safe for the matcher's unchecked dispatch (the seal), its rewind view,
//! and whether the Pike VM may run it.
//!
//! GNU has no counterpart: its matcher trusts the compiler.

use crate::engine::opcode::{RegexOp, jump_offset, jump_target, opcode_len, store_number};
use crate::engine::pattern::{CompiledPattern, MatchMode, RewindView};

/// Prove the compiled buffer safe for the backtracker's SEALED (unchecked)
/// dispatch: a linear decode must consume the buffer exactly, every opcode
/// byte must name a real [`RegexOp`], every operand span stays in-bounds
/// (via [`opcode_len`]), charsets carry no in-buffer range table (romacs
/// stores multibyte ranges in side maps; the matcher's `pc` advance would
/// walk into an in-buffer table), and every jump target and counter
/// position lands on an op boundary / in-bounds. Runtime `pc` values are
/// closed over {linear advances, validated jump targets, fail-frame
/// resumes derived from those}, so a sealed loop's fetches never leave the
/// buffer.
pub(crate) fn validate_sealed_buffer(pattern: &CompiledPattern) -> bool {
    let bytecode = &pattern.buffer;
    // Pass 1: the linear decode must end exactly at a terminal op.
    let mut is_boundary = vec![false; bytecode.len()];
    let mut pc = 0;
    let mut last = None;
    while pc < bytecode.len() {
        let Some(len) = opcode_len(bytecode, pc) else {
            return false;
        };
        last = RegexOp::from_byte(bytecode[pc]);
        is_boundary[pc] = true;
        pc += len;
    }
    if pc != bytecode.len() || !matches!(last, Some(RegexOp::Succeed | RegexOp::PosixEnd)) {
        return false;
    }

    // Pass 2: resuming at the one-past-end position would be unsafe. A
    // counter points at an operand instead and needs two readable bytes.
    pc = 0;
    while pc < bytecode.len() {
        let Some(op) = RegexOp::from_byte(bytecode[pc]) else {
            return false;
        };
        // The retry marker for a nullable lazy loop uses the preceding
        // no-op as its identity. It must itself be an instruction.
        if op == RegexOp::OnFailureJumpNastyloop
            && (pc == 0 || !is_boundary[pc - 1] || bytecode[pc - 1] != RegexOp::NoOp as u8)
        {
            return false;
        }
        if op == RegexOp::SetNumberAt {
            if jump_target(bytecode, pc) > bytecode.len() - 2 {
                return false;
            }
        } else if (op == RegexOp::Jump || op.branches())
            && is_boundary.get(jump_target(bytecode, pc)) != Some(&true)
        {
            return false;
        }
        pc += opcode_len(bytecode, pc).expect("pass 1 validated operand spans");
    }
    true
}

/// Build the [`RewindView`]: de-optimize every keep-string smart loop
/// (`OnFailureKeepStringJump` whose jump-back targets the loop body) into the
/// equivalent rewind loop (`OnFailureJump` whose jump-back targets the split).
///
/// Every `OnFailureKeepStringJump` the compiler emits comes from
/// `resolve_smart_jumps`, so each must have the smart-loop shape; one that
/// does not makes the view [`RewindView::Unavailable`].
pub(crate) fn build_rewind_view(orig: &[u8]) -> RewindView {
    rewrite_keep_string_loops(orig).unwrap_or(RewindView::Unavailable)
}

fn rewrite_keep_string_loops(orig: &[u8]) -> Option<RewindView> {
    let mut rewritten: Option<Vec<u8>> = None;
    let mut pc = 0usize;
    while pc < orig.len() {
        let op = RegexOp::from_byte(orig[pc])?;
        if op == RegexOp::OnFailureKeepStringJump {
            // Expected smart keep-string loop shape (after `resolve_smart_jumps`):
            //   pc:      OnFailureKeepStringJump  → p2 (LEXIT)
            //   pc+3:    <one-char body>
            //   p2 - 3:  Jump                     → pc + 3 (body start)
            //   p2:      <continuation>
            let p2 = jump_target(orig, pc);
            if p2 < pc + 6 || p2 > orig.len() {
                return None;
            }
            let jump_at = p2 - 3;
            if orig.get(jump_at).copied() != Some(RegexOp::Jump as u8) {
                return None;
            }
            let jtarget = jump_target(orig, jump_at);
            if jtarget != pc + 3 {
                return None;
            }
            // Rewrite: OFKSJ → OnFailureJump (same offset to LEXIT), and
            // retarget the jump-back from the body (pc+3) to the split (pc).
            let out = rewritten.get_or_insert_with(|| orig.to_vec());
            out[pc] = RegexOp::OnFailureJump as u8;
            store_number(out, jump_at + 1, jump_offset(jump_at, pc)?);
        }
        pc += opcode_len(orig, pc)?;
    }
    Some(match rewritten {
        None => RewindView::Buffer,
        Some(code) => RewindView::Rewritten(code.into_boxed_slice()),
    })
}

/// Walk the compiled bytecode and decide whether the Pike VM (see
/// [`linear::run_anchored`](crate::engine::linear::run_anchored)) can simulate it byte-exactly.
///
/// The Pike VM reproduces Emacs's leftmost-greedy NFA semantics by
/// exploring the SAME bytecode the backtracker does, in the SAME priority
/// order, but linearly.  These force a fall back to the backtracker:
///   * `Duplicate` — a backreference is not a regular-language construct.
///   * `SucceedN` / `JumpN` / `SetNumberAt` — `\{n,m\}` interval counters
///     carry mutable per-position state that would break the Pike VM's
///     `(pc)`-keyed thread dedup; conservatively excluded in Stage 1.
///   * `OnFailureJumpNastyloop` — a non-greedy quantifier over a NULLABLE
///     body (`\(?:a\|\)*?`).  The backtracker's cycle check for it walks
///     GNU's per-iteration marker frames, whose zero-progress ordering the
///     Pike VM's `seen` dedup does not model, so it is excluded.
///     (Non-greedy quantifiers over NON-nullable bodies use
///     `OnFailureJump` and stay eligible.)
///   * A non-greedy `??` (`MatchMode::LazyOptional`) — it compiles to GNU's
///     skip-first `on_failure_jump` + `jump` shape (an earlier emit used a
///     keep-string jump); the Pike VM's priority order has not been
///     validated on it, so it stays excluded.
///   * POSIX-longest mode (`MatchMode::Posix`) — the Pike VM produces
///     leftmost-greedy captures, not POSIX-longest, so it must not run
///     for a POSIX pattern.
///   * A **capture group inside a zero-consume (epsilon) cycle**, e.g.
///     `\(a*\)*` or `\(.??\B\)+?`.  When a `*` / `+` body can iterate
///     without consuming a character, GNU's `check_infinite_loop` takes
///     exactly ONE zero-progress iteration and KEEPS that iteration's
///     captures before forcing the loop exit; the Pike VM's `seen`-set
///     prunes the zero-progress path entirely, losing those captures.
///     Reproducing GNU's empty-loop capture semantics byte-exactly is out
///     of scope for Stage 1.  Crucially this is checked PRECISELY (an
///     actual epsilon cycle through a `StartMemory`/`StopMemory`), NOT by
///     excluding `OnFailureJumpLoop` wholesale — that op is emitted
///     conservatively for many NON-nullable bodies (e.g. the fontlock
///     `\(?:\w\|\s_\|\\.\)+`), which the Pike VM handles correctly as a
///     plain split.
///
/// Every other op the compiler can emit (literals, `.`, charsets,
/// `* + ?` and their non-greedy forms, alternation, groups, anchors,
/// boundaries, `\w \W \sC \SC` and the fused `SyntaxSpecSet`, categories,
/// `\=`) is handled by the Pike VM.  Unknown/malformed bytes make the
/// pattern ineligible (fail closed).
pub(crate) fn compute_pike_eligible(buf: &CompiledPattern) -> bool {
    if buf.mode != MatchMode::First {
        return false;
    }
    let bytecode = &buf.buffer;
    let mut pc = 0usize;
    while pc < bytecode.len() {
        let Some(op) = RegexOp::from_byte(bytecode[pc]) else {
            return false;
        };
        match op {
            RegexOp::Duplicate
            | RegexOp::SucceedN
            | RegexOp::JumpN
            | RegexOp::SetNumberAt
            // A non-greedy quantifier whose body can match empty (`a*?`/`+?`
            // with a nullable body) compiles to `OnFailureJumpNastyloop`,
            // whose cycle check reads GNU's per-iteration marker frames
            // (`goto_fail_nastyloop`); the Pike VM does not model that
            // zero-progress ordering, so fall back conservatively.
            | RegexOp::OnFailureJumpNastyloop => return false,
            _ => {}
        }
        let Some(len) = opcode_len(bytecode, pc) else {
            return false;
        };
        pc += len;
    }
    // Precise empty-loop-with-capture check (see doc above).
    !has_capturing_epsilon_cycle(bytecode)
}

/// True if some `StartMemory` / `StopMemory` op lies on a zero-consume
/// (epsilon-only) cycle — the precise condition under which GNU's
/// empty-loop capture semantics diverge from the Pike VM.
fn has_capturing_epsilon_cycle(bytecode: &[u8]) -> bool {
    let mut pc = 0usize;
    while pc < bytecode.len() {
        let Some(op) = RegexOp::from_byte(bytecode[pc]) else {
            return false;
        };
        if matches!(op, RegexOp::StartMemory | RegexOp::StopMemory)
            && crate::engine::linear::on_epsilon_cycle(bytecode, pc, None)
        {
            return true;
        }
        let Some(len) = opcode_len(bytecode, pc) else {
            return false;
        };
        pc += len;
    }
    false
}
