//! Editing the bytecode buffer while compiling: splicing bytes in and
//! keeping the charset side tables keyed, and storing or inserting jumps.
//!
//! GNU: `STORE_JUMP`, `INSERT_JUMP` and their two-argument forms, and
//! `store_op1` / `insert_op1` in regex-emacs.c.

use crate::engine::compile::RegexCompileError;
use crate::engine::dfa;
use crate::engine::linear;
use crate::engine::opcode::{RegexOp, jump_offset, store_number, store_number_u16};
use crate::engine::pattern::{CompiledPattern, FastmapStatus, MatchMode, RewindView, SyntaxUse};
use crate::engine::required::RequiredByte;
use crate::engine::scan::{FoldedScans, TextRepr};
use crate::engine::search::StartAnchor;
use rustc_hash::FxHashMap;

impl CompiledPattern {
    // Not a `Default`: an empty pattern is only a compiler starting point.
    pub(crate) fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(256),
            re_nsub: 0,
            fastmap: [false; 256],
            fastmap_translated: [false; 256],
            fastmap_status: FastmapStatus::Unbuilt,
            sparse_ascii_fastmap: std::cell::OnceCell::new(),
            syntax_lead: std::cell::OnceCell::new(),
            folded_scans: FoldedScans::default(),
            mode: MatchMode::First,
            source: TextRepr::Multibyte,
            target: TextRepr::Multibyte,
            syntax_use: SyntaxUse::None,
            uses_categories: false,
            translate: None,
            multibyte_charsets: FxHashMap::default(),
            charset_class_bits: FxHashMap::default(),
            pike_eligible: false,
            linear: linear::Linear::Ineligible,
            buffer_sealed: false,
            rewind: RewindView::Buffer,
            prefilter: std::cell::OnceCell::new(),
            backward_literal: std::cell::OnceCell::new(),
            required: RequiredByte::default(),
            start_anchor: StartAnchor::None,
            dfa: dfa::filter::DfaCell::default(),
        }
    }

    /// Splice `bytes` into the bytecode at `at`, keeping the
    /// opcode-position-keyed side tables consistent.
    ///
    /// `multibyte_charsets` and `charset_class_bits` are keyed by the byte
    /// position of each `Charset`/`CharsetNot` opcode.  GNU stores the
    /// charset range table inline in the bytecode, so moving the opcode also
    /// moves its range table; romacs keeps the range table in a side map, so
    /// every byte inserted *before* an already-emitted charset opcode must
    /// re-key that opcode's entry by the inserted byte count.  Failing to do
    /// so orphans the range table and the charset silently matches no
    /// non-ASCII character (the alternation/quantifier splices that insert an
    /// `on_failure_jump` ahead of a `[é]` are exactly this case).
    pub(crate) fn splice_bytecode(&mut self, at: usize, bytes: &[u8]) {
        let count = bytes.len();
        self.buffer.splice(at..at, bytes.iter().copied());
        if count != 0 {
            shift_charset_keys(&mut self.multibyte_charsets, at, count);
            shift_charset_keys(&mut self.charset_class_bits, at, count);
        }
    }

    /// Drop charset side-table keys for opcodes at or beyond `at`, mirroring a
    /// `buffer.truncate(at)`.
    pub(crate) fn truncate_charset_keys(&mut self, at: usize) {
        self.multibyte_charsets.retain(|&pos, _| pos < at);
        self.charset_class_bits.retain(|&pos, _| pos < at);
    }

    /// Copy the charset side-table entries for opcodes in `[from..from_end)`
    /// to the same relative positions starting at `to`.  Used by the greedy
    /// `P+` → `PP*` body duplication, which copies already-emitted body
    /// bytes to the end of the buffer.
    pub(crate) fn clone_charset_keys(&mut self, from: usize, from_end: usize, to: usize) {
        clone_charset_keys(&mut self.multibyte_charsets, from, from_end, to);
        clone_charset_keys(&mut self.charset_class_bits, from, from_end, to);
    }
}

/// Copy entries keyed in `[from..from_end)` to `pos - from + to`, keeping the
/// originals.
fn clone_charset_keys<V: Clone>(
    map: &mut FxHashMap<usize, V>,
    from: usize,
    from_end: usize,
    to: usize,
) {
    if map.is_empty() {
        return;
    }
    let cloned: Vec<(usize, V)> = map
        .iter()
        .filter(|&(&pos, _)| pos >= from && pos < from_end)
        .map(|(&pos, v)| (pos - from + to, v.clone()))
        .collect();
    for (pos, v) in cloned {
        map.insert(pos, v);
    }
}

/// Shift every key `>= at` in an opcode-position-keyed map by `delta` bytes.
fn shift_charset_keys<V>(map: &mut FxHashMap<usize, V>, at: usize, delta: usize) {
    if map.is_empty() || delta == 0 {
        return;
    }
    let moved: Vec<(usize, V)> = map
        .extract_if(|&pos, _| pos >= at)
        .map(|(pos, v)| (pos + delta, v))
        .collect();
    for (pos, v) in moved {
        map.insert(pos, v);
    }
}

pub(crate) fn store_jump_at(
    buffer: &mut [u8],
    op_pos: usize,
    op: RegexOp,
    target: usize,
) -> Result<(), RegexCompileError> {
    buffer[op_pos] = op as u8;
    let offset = jump_offset(op_pos, target).ok_or_else(RegexCompileError::too_big)?;
    store_number(buffer, op_pos + 1, offset);
    Ok(())
}

pub(super) fn append_jump(
    buf: &mut CompiledPattern,
    op: RegexOp,
    target: usize,
) -> Result<(), RegexCompileError> {
    let at = buf.buffer.len();
    buf.buffer.extend_from_slice(&[op as u8, 0, 0]);
    store_jump_at(&mut buf.buffer, at, op, target)
}

pub(crate) fn store_jump2_at(
    buffer: &mut [u8],
    op_pos: usize,
    op: RegexOp,
    target: usize,
    count: u16,
) -> Result<(), RegexCompileError> {
    store_jump_at(buffer, op_pos, op, target)?;
    store_number_u16(buffer, op_pos + 3, count);
    Ok(())
}

pub(crate) fn insert_jump(
    buf: &mut CompiledPattern,
    at: usize,
    op: RegexOp,
    target: usize,
) -> Result<(), RegexCompileError> {
    buf.splice_bytecode(at, &[op as u8, 0, 0]);
    store_jump_at(&mut buf.buffer, at, op, target)
}

pub(crate) fn insert_jump2(
    buf: &mut CompiledPattern,
    at: usize,
    op: RegexOp,
    target: usize,
    count: u16,
) -> Result<(), RegexCompileError> {
    buf.splice_bytecode(at, &[op as u8, 0, 0, 0, 0]);
    store_jump2_at(&mut buf.buffer, at, op, target, count)
}

pub(crate) fn insert_set_number_at(
    buf: &mut CompiledPattern,
    at: usize,
    target_counter_offset: usize,
    value: u16,
) -> Result<(), RegexCompileError> {
    buf.splice_bytecode(at, &[RegexOp::SetNumberAt as u8, 0, 0, 0, 0]);
    let offset = i16::try_from(target_counter_offset).map_err(|_| RegexCompileError::too_big())?;
    store_number(&mut buf.buffer, at + 1, offset);
    store_number_u16(&mut buf.buffer, at + 3, value);
    Ok(())
}
