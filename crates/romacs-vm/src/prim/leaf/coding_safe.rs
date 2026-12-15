//! coding.c's safe-coding search: which coding systems can encode a text,
//! as `select-safe-coding-system` asks before writing or hashing.
use super::{Fault, HashSet, Kind, Leaf, Value, coding, substring_range};
use super::charset::charset_character;
use crate::coordinates::{ByteOffset, CharOffset};
use crate::text_access::TextRef;
use std::ops::Range;

mod region;

/// The same span in the store's byte and character coordinates.
struct BufferRange<'a> {
    text: TextRef<'a>,
    bytes: Range<ByteOffset>,
    chars: Range<usize>,
}

impl BufferRange<'_> {
    fn ascii(&self) -> bool {
        self.bytes.end.0 - self.bytes.start.0 == self.chars.len()
    }
}

/// Deduplicated binary DAG of translation char-tables (avoids exponential
/// expansion on shared sublists like 26-deep `(list xs xs)`).
pub(crate) enum DagNode {
    Table(Value),
    Pair(usize, usize),
}

pub(crate) struct TranslationDag {
    pub(crate) nodes: Vec<DagNode>,
    pub(crate) shared: Vec<bool>,
    pub(crate) root: Option<usize>,
}

impl TranslationDag {
    pub(crate) fn is_empty(&self) -> bool {
        self.root.is_none()
    }
}

fn push_dag_table(
    nodes: &mut Vec<DagNode>,
    refs: &mut Vec<u8>,
    val: Value,
) -> std::result::Result<usize, Fault> {
    nodes.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    refs.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    let id = nodes.len();
    nodes.push(DagNode::Table(val));
    refs.push(0);
    Ok(id)
}

fn combine_dag_children(
    nodes: &mut Vec<DagNode>,
    refs: &mut Vec<u8>,
    head: Option<usize>,
    tail: Option<usize>,
) -> std::result::Result<Option<usize>, Fault> {
    match (head, tail) {
        (Some(a), Some(b)) => {
            nodes.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
            refs.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
            refs[a] = refs[a].saturating_add(1);
            refs[b] = refs[b].saturating_add(1);
            let id = nodes.len();
            nodes.push(DagNode::Pair(a, b));
            refs.push(0);
            Ok(Some(id))
        }
        (Some(a), None) | (None, Some(a)) => Ok(Some(a)),
        (None, None) => Ok(None),
    }
}

/// Text a primitive scans: internal bytes and whether they are multibyte.
pub(crate) struct TextSpan { pub bytes: Vec<u8>, pub multibyte: bool }

impl Leaf<'_> {
    /// `get_translation_table` (ATTRS, true) as `translate_char` applies it: its
    /// char-tables in order, none when translation is off. A nil own table
    /// leaves the standard value as it is; otherwise the own table (a symbol
    /// read through its `translation-table` property, or a list whose symbol
    /// elements are) comes first, then the standard one if a char-table.
    pub(crate) fn coding_encode_translation(&mut self, attrs: Value) -> std::result::Result<Vec<Value>, Fault> {
        let enabled = self.intern("enable-character-translation");
        if self.variable_value(enabled)?.unwrap_or(Value::NIL) == Value::NIL { return Ok(Vec::new()); }
        let standard = self.intern("standard-translation-table-for-encode");
        let standard = self.variable_value(standard)?.unwrap_or(Value::NIL);
        let own = self.vector_get(attrs, Value::expect_fixnum(7))?;
        let property = self.intern("translation-table");
        let table_of = |leaf: &mut Self, v: Value| -> std::result::Result<Value, Fault> {
            if leaf.kind(v) == Kind::Symbol && v != Value::NIL { leaf.vm.symbol_property(v, property).map_err(Fault::Error) } else { Ok(v) }
        };
        let mut tables = Vec::new();
        if own == Value::NIL {
            tables.push(standard);
        } else {
            if self.pair(own).is_some() {
                for v in self.coding_items(own)? { tables.push(table_of(self, v)?); }
            } else {
                tables.push(table_of(self, own)?);
            }
            if self.kind(standard) == Kind::CharTable { tables.push(standard); }
        }
        let mut out = Vec::new();
        for table in tables { self.translation_char_tables(table, &mut out)?; }
        Ok(out)
    }
    /// Build a deduplicated DAG of translation char-tables from TABLE.
    /// O(unique cons cells) memory & time, iterative with active-path cycle
    /// detection so shared DAGs never explode exponentially while true cycles
    /// still signal `circular-list`.
    pub(crate) fn translation_dag(&mut self, table: Value) -> std::result::Result<TranslationDag, Fault> {
        enum Frame { Enter(Value), Exit(u64, bool) }
        if self.kind(table) == Kind::CharTable {
            return Ok(TranslationDag { nodes: vec![DagNode::Table(table)], shared: vec![false], root: Some(0) });
        }
        if self.pair(table).is_none() {
            return Ok(TranslationDag { nodes: Vec::new(), shared: Vec::new(), root: None });
        }
        let (mut nodes, mut refs) = (Vec::new(), Vec::new());
        let mut stack = vec![Frame::Enter(table)];
        let mut results: Vec<Option<usize>> = Vec::new();
        let mut active: HashSet<u64> = HashSet::default();
        let mut built: crate::HashMap<u64, Option<usize>> = crate::HashMap::default();
        let mut steps = super::quit_poll::Steps::default();
        while let Some(frame) = stack.pop() {
            if steps.tick() { self.native_poll()?; }
            match frame {
                Frame::Enter(val) => {
                    if self.kind(val) == Kind::CharTable {
                        results.push(Some(push_dag_table(&mut nodes, &mut refs, val)?));
                    } else if let Some((car, cdr)) = self.pair(val) {
                        if let Some(&cached) = built.get(&val.0) {
                            results.push(cached);
                        } else if !active.insert(val.0) {
                            return Err(Fault::Circular(table));
                        } else {
                            let has_cdr = self.pair(cdr).is_some();
                            stack.try_reserve(3).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                            stack.push(Frame::Exit(val.0, has_cdr));
                            if has_cdr { stack.push(Frame::Enter(cdr)); }
                            stack.push(Frame::Enter(car));
                        }
                    } else {
                        results.push(None);
                    }
                }
                Frame::Exit(cell, has_cdr) => {
                    active.remove(&cell);
                    let tail = if has_cdr { results.pop().flatten() } else { None };
                    let head = results.pop().flatten();
                    let combined = combine_dag_children(&mut nodes, &mut refs, head, tail)?;
                    built.insert(cell, combined);
                    results.push(combined);
                }
            }
        }
        let shared = refs.into_iter().map(|r| r > 1).collect();
        Ok(TranslationDag { nodes, shared, root: results.pop().flatten() })
    }

    /// Apply a deduplicated [`TranslationDag`] to character `c` iteratively
    /// with per-character shared-node memoization (`O(shared nodes)`) and quit polling.
    pub(crate) fn apply_translation_dag(
        &mut self,
        dag: &TranslationDag,
        memo: &mut crate::HashMap<(usize, u32), u32>,
        mut c: u32,
    ) -> std::result::Result<u32, Fault> {
        enum Eval { Enter(usize), Leave(usize, u32) }
        let Some(root) = dag.root else { return Ok(c) };
        if let DagNode::Table(tbl) = dag.nodes[root] {
            return self.translate_one_table(tbl, c);
        }
        memo.clear();
        let mut stack = vec![Eval::Enter(root)];
        let mut steps = super::quit_poll::Steps::default();
        while let Some(frame) = stack.pop() {
            if steps.tick() { self.native_poll()?; }
            match frame {
                Eval::Leave(node, orig) => {
                    memo.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                    memo.insert((node, orig), c);
                }
                Eval::Enter(node) => {
                    let is_shared = dag.shared[node];
                    if is_shared && let Some(&mapped) = memo.get(&(node, c)) {
                        c = mapped;
                        continue;
                    }
                    match dag.nodes[node] {
                        DagNode::Table(tbl) => {
                            let next = self.translate_one_table(tbl, c)?;
                            if is_shared {
                                memo.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                                memo.insert((node, c), next);
                            }
                            c = next;
                        }
                        DagNode::Pair(a, b) => {
                            stack.try_reserve(3).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                            if is_shared { stack.push(Eval::Leave(node, c)); }
                            stack.push(Eval::Enter(b));
                            stack.push(Eval::Enter(a));
                        }
                    }
                }
            }
        }
        Ok(c)
    }

    fn translate_one_table(&self, table: Value, c: u32) -> std::result::Result<u32, Fault> {
        let to = self.vm.char_table_get(table, c as usize).map_err(Fault::Error)?;
        Ok(charset_character(to).unwrap_or(c))
    }

    /// `translate_char`'s walk: a char-table, or the tables of each element
    /// of a list; anything else translates nothing. Iterative with active-path
    /// cycle detection so shared DAG sublists like `(list xs xs)` apply `xs`
    /// twice (matching GNU) while true cycles signal `circular-list`.
    pub(crate) fn translation_char_tables(&mut self, table: Value, out: &mut Vec<Value>) -> std::result::Result<(), Fault> {
        enum Frame { Visit(Value), Leave(u64) }
        let mut stack = vec![Frame::Visit(table)];
        let mut active = HashSet::default();
        let mut steps = super::quit_poll::Steps::default();
        while let Some(frame) = stack.pop() {
            if steps.tick() { self.native_poll()?; }
            match frame {
                Frame::Leave(cell) => { active.remove(&cell); }
                Frame::Visit(val) => {
                    if self.kind(val) == Kind::CharTable {
                        out.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                        out.push(val);
                        continue;
                    }
                    let Some((car, cdr)) = self.pair(val) else { continue };
                    if !active.insert(val.0) { return Err(Fault::Circular(table)); }
                    stack.try_reserve(3).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                    stack.push(Frame::Leave(val.0));
                    if self.pair(cdr).is_some() { stack.push(Frame::Visit(cdr)); }
                    stack.push(Frame::Visit(car));
                }
            }
        }
        Ok(())
    }

    /// A string START's text, or the current buffer's from START to END, as
    /// internal bytes; END before START is out of range unless SWAP
    /// (`validate_region`'s order).
    pub(crate) fn text_span(&mut self, start: Value, end: Value, swap: bool) -> std::result::Result<TextSpan, Fault> {
        if let Some(view) = self.vm.str_view(start) {
            return Ok(TextSpan { bytes: view.bytes().to_vec(), multibyte: view.multibyte });
        }
        let span = self.buffer_byte_range(start, end, swap)?;
        Ok(TextSpan {
            bytes: span.text.internal_bytes(span.bytes).map_err(Fault::Error)?.into_owned(),
            multibyte: span.text.multibyte(),
        })
    }

    /// `validate_region` swaps endpoints and names the buffer in errors.
    /// The coding search keeps the original order and reports only positions.
    fn buffer_byte_range(&mut self, start: Value, end: Value, swap: bool) -> Result<BufferRange<'_>, Fault> {
        let (s, e) = (self.vm.text_property_position(start)?, self.vm.text_property_position(end)?);
        let (s, e) = if swap { (s.min(e), s.max(e)) } else { (s, e) };
        let buffer = if swap { Some(self.current_buffer()?) } else { None };
        let out_of_range = || buffer.map_or_else(|| Fault::Range(start, end), |b| Fault::Range3(b, start, end));
        if s > e { return Err(out_of_range()); }
        let text = self.vm.current_text().map_err(Fault::Error)?;
        let offset = |pos| usize::try_from(pos).ok().and_then(|n| n.checked_sub(1)).ok_or_else(out_of_range);
        let chars = offset(s)?..offset(e)?;
        if chars.end > text.len_chars() { return Err(out_of_range()); }
        let from = text.byte_of_char(CharOffset(chars.start)).map_err(Fault::Error)?;
        let to = text.byte_of_char(CharOffset(chars.end)).map_err(Fault::Error)?;
        Ok(BufferRange { text, bytes: from..to, chars })
    }

    /// `Ffind_operation_coding_system` up to calling a function entry: the
    /// answer, or Err with the function to call with the argument list.
    pub(crate) fn find_operation_coding(&mut self, args: &[Value]) -> std::result::Result<std::result::Result<Value, Value>, Fault> {
        self.coding_init()?;
        if args.len() < 2 { return Err(Fault::Error("Too few arguments".into())); }
        let operation = args[0];
        let target_idx = self.intern("target-idx");
        let index = if self.kind(operation) == Kind::Symbol {
            self.vm.symbol_property(operation, target_idx).map_err(Fault::Error)?.index_value()
        } else { None };
        let Some(index) = index else { return Err(Fault::Error("Invalid first argument".into())) };
        let name = self.symbol_name(operation)?;
        if index >= args.len() - 1 {
            return Err(Fault::Error(format!("Too few arguments for operation ‘{name}’")));
        }
        let (insert, network) = (self.intern("insert-file-contents"), self.intern("open-network-stream"));
        let mut target = args[index + 1];
        let string = |leaf: &Self, v: Value| leaf.vm.str_view(v).is_some();
        let valid = string(self, target)
            || (operation == insert && self.pair(target).is_some_and(|(file, buffer)| string(self, file) && matches!(self.kind(buffer), Kind::Buffer | Kind::ByteBuffer)))
            || (operation == network && (target.integer_value().is_some() || target == Value::TRUE));
        if !valid { return Err(Fault::Error(format!("Invalid argument {} of operation ‘{name}’", index + 1))); }
        if let Some((file, _)) = self.pair(target) { target = file; }
        let alist = if operation == insert || operation == self.intern("write-region") { "file-coding-system-alist" }
            else if operation == network { "network-coding-system-alist" } else { "process-coding-system-alist" };
        let alist = self.intern(alist);
        let mut chain = self.variable_value(alist)?.unwrap_or(Value::NIL);
        while let Some((element, rest)) = self.pair(chain) {
            chain = rest;
            let Some((key, val)) = self.pair(element) else { continue };
            // fast_string_match: no match data, no case folding.
            let hit = if string(self, target) {
                string(self, key) && self.vm.string_match_no_data(key, target, crate::regexp::Translation::None, None)?.is_some()
            } else {
                target.integer_value().is_some() && key == target
            };
            if !hit { continue; }
            if self.pair(val).is_some() { return Ok(Ok(val)); }
            if self.kind(val) != Kind::Symbol { return Ok(Ok(Value::NIL)); }
            if self.coding_p(val)? != Value::NIL { return Ok(Ok(self.cons(val, val))); }
            if val != Value::NIL && self.fboundp(val) { return Ok(Err(val)); }
            return Ok(Ok(Value::NIL));
        }
        Ok(Ok(Value::NIL))
    }
    /// What a file-coding-system-alist function's VAL means: a pair, a
    /// coding system as (VAL . VAL), else nil.
    pub(crate) fn operation_coding_pair(&mut self, val: Value) -> super::super::Out {
        if self.pair(val).is_some() { return Ok(val); }
        if self.kind(val) == Kind::Symbol && self.coding_p(val)? != Value::NIL { return Ok(self.cons(val, val)); }
        Ok(Value::NIL)
    }
    /// Streaming process-output decode carrying incomplete trailing bytes and
    /// UTF-16 decoder state across reads.
    pub(super) fn coding_decode_bytes_stream(
        &mut self,
        bytes: &[u8],
        coding: Value,
        state: crate::subprocess::StreamDecodeState,
        last: bool,
    ) -> std::result::Result<(Value, StreamPass), Fault> {
        self.check_symbol(coding)?;
        let system = self.string_coding(coding, Value::NIL)?;
        let sp = StreamPass { state, last, carryover: 0 };
        if self.coding_ascii_copy(system, bytes, false)? {
            let last_var = self.intern("last-coding-system-used");
            self.store_variable(last_var, coding)?;
            return Ok((self.make_string(bytes.to_vec(), true), sp));
        }
        let source = crate::lstring::StrView { bytes, chars: bytes.len(), multibyte: false };
        self.coding_converted_stream(system, source, sp)
    }
}

/// Streaming state threaded through `coding::Pass` during process output decoding.
#[derive(Clone, Copy)]
pub(super) struct StreamPass {
    pub(super) state: crate::subprocess::StreamDecodeState,
    pub(super) last: bool,
    pub(super) carryover: usize,
}

/// Whether C starts a 2-byte Shift-JIS or Big5 character.
pub(super) fn is_double_lead(c: u8, sjis: bool, has_kanji2: bool) -> bool {
    if sjis {
        matches!(c, 0x81..=0x9F | 0xE0..=0xEF) || (has_kanji2 && (0xF0..=0xFC).contains(&c))
    } else {
        (0xA1..=0xFE).contains(&c)
    }
}

/// The length of an incomplete UTF-8 sequence ending BYTES.
pub(super) fn incomplete_utf8_tail(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(4) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xc0 == 0x80 { continue; }
        let need = if byte >= 0xf0 { 4 } else if byte >= 0xe0 { 3 } else if byte >= 0xc0 { 2 } else { 1 };
        return if need > back { back } else { 0 };
    }
    0
}

/// Decode UTF-16 byte tokens, persisting BOM and surrogate state when STREAM is Some.
pub(super) fn decode_utf16_tokens(
    tokens: &[coding::CodingToken],
    big: bool,
    bom: bool,
    pass: &mut coding::Pass,
) -> Vec<coding::CodingToken> {
    let unit = |a: u8, b: u8| if big { u32::from(a) << 8 | u32::from(b) } else { u32::from(b) << 8 | u32::from(a) };
    let mut at = 0;
    let check_bom = bom && pass.stream.as_ref().is_none_or(|s| !s.state.utf16_bom_checked);
    if check_bom {
        if let Some(s) = pass.stream.as_mut() {
            if !s.last && tokens.len() < 2 { s.carryover = tokens.len(); return Vec::new(); }
            s.state.utf16_bom_checked = true;
        }
        if let [coding::CodingToken::Byte(a), coding::CodingToken::Byte(b), ..] = tokens && unit(*a, *b) == 0xFEFF { at = 2; }
    }
    let mut surrogate = pass.stream.as_ref().map_or(0, |s| s.state.utf16_surrogate);
    let mut out = Vec::with_capacity(tokens.len() / 2);
    let mut look = at + coding::CHUNK;
    while at < tokens.len() {
        // A stopped pass is thrown away whole (`Conversion::Stopped`).
        if at >= look { look += coding::CHUNK; if !pass.check() { return out; } }
        let coding::CodingToken::Byte(c1) = tokens[at] else { out.push(tokens[at]); at += 1; continue; };
        let Some(&second) = tokens.get(at + 1) else {
            if let Some(s) = pass.stream.as_mut().filter(|s| !s.last) { s.carryover = 1; } else { out.push(coding::CodingToken::Byte(c1)); }
            break;
        };
        at += 2;
        let coding::CodingToken::Byte(c2) = second else { out.extend([coding::CodingToken::Byte(c1), second]); continue; };
        let c = unit(c1, c2);
        if surrogate != 0 {
            if (0xDC00..=0xDFFF).contains(&c) {
                out.push(coding::CodingToken::Character(0x10000 + (((surrogate - 0xD800) << 10) | (c - 0xDC00))));
                surrogate = 0;
            } else {
                let (a, b) = if big { (surrogate >> 8, surrogate & 0xff) } else { (surrogate & 0xff, surrogate >> 8) };
                out.extend([coding::CodingToken::decoded(a), coding::CodingToken::decoded(b)]);
                if (0xD800..=0xDBFF).contains(&c) { surrogate = c; } else { out.push(coding::CodingToken::decoded(c)); }
            }
        } else if (0xD800..=0xDBFF).contains(&c) { surrogate = c; } else { out.push(coding::CodingToken::decoded(c)); }
    }
    if let Some(s) = pass.stream.as_mut() { s.state.utf16_surrogate = if s.last { 0 } else { surrogate }; }
    out
}

/// coding.c `encode_coding_utf_16`'s units for TOKENS, after a BOM when
/// FORM says so, FORM being (BIG, DEFAULT, BOM): each character as one
/// unit or a surrogate pair, a raw byte or another non-Unicode character
/// as DEFAULT, and a line end in MODE as characters. PASS is asked once a
/// chunk; a stopped pass is thrown away whole.
pub(super) fn encode_utf16_tokens(tokens: &[coding::CodingToken], (big, default, bom): (bool, u32, bool), mode: usize,
                                  bytes: &mut Vec<u8>, pass: &mut coding::Pass) {
    let mut emit = |u: u32| {
        let [_, _, high, low] = u.to_be_bytes();
        bytes.extend(if big { [high, low] } else { [low, high] });
    };
    if bom { emit(0xFEFF); }
    for chunk in tokens.chunks(coding::CHUNK) {
        for &token in chunk {
            let c = match token {
                coding::CodingToken::Byte(b) if b < 128 => u32::from(b),
                coding::CodingToken::Byte(_) => default,
                coding::CodingToken::Character(c) if c > 0x10_FF_FF => default,
                coding::CodingToken::Character(c) => c,
            };
            if c == u32::from(b'\n') && mode != 0 {
                emit(u32::from(b'\r'));
                if mode == 2 { continue; }
            }
            if c < 0x10000 { emit(c); } else {
                let c = c - 0x10000;
                emit((c >> 10) + 0xD800);
                emit((c & 0x3FF) + 0xDC00);
            }
        }
        if !pass.check() { return; }
    }
}

/// Visit multibyte characters and return their width
/// in GNU internal bytes. A high raw octet occupies two internal bytes.
fn visit_slice(slice: romacs_store::Slice<'_>, skip_ascii: bool, mut emit: impl FnMut(u32)) -> usize {
    use romacs_store::Slice;
    let bytes = slice.as_bytes();
    if skip_ascii && bytes.is_ascii() { return bytes.len(); }
    let mut width = bytes.len();
    match slice {
        Slice::Utf8(s) => s.chars().map(u32::from).for_each(emit),
        Slice::Raw(raw) => {
            for &byte in raw {
                width += usize::from(byte >= 0x80);
                emit(coding::CodingToken::Byte(byte).character());
            }
        }
        Slice::Verbatim(internal) => crate::lstring::chars_of(internal, true).for_each(emit),
    }
    width
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use crate::prim::leaf::coding::CodingToken;

    fn bytes(raw: &[u8]) -> Vec<CodingToken> {
        raw.iter().copied().map(CodingToken::Byte).collect()
    }

    #[test]
    fn coding_slices_keep_raw_width_separate_from_character_count() {
        use romacs_store::Slice;
        let mut codes = Vec::new();
        assert_eq!(visit_slice(Slice::Utf8("abc"), true, |c| codes.push(c)), 3);
        assert!(codes.is_empty());
        assert_eq!(visit_slice(Slice::Utf8("日"), true, |c| codes.push(c)), 3);
        assert_eq!(visit_slice(Slice::Raw(&[65, 0xFF]), true, |c| codes.push(c)), 3);
        assert_eq!(visit_slice(Slice::Verbatim(&[0xED, 0xA0, 0x80]), true, |c| codes.push(c)), 3);
        assert_eq!(codes, [u32::from('日'), 65, 0x3F_FFFF, 0xD800]);
    }

    #[test]
    fn substring_indices_count_from_the_end_and_check_both_types() {
        let fix = Value::expect_fixnum;
        let range = |start, end| substring_range(Value::NIL, start, end, 5);
        assert!(matches!(range(fix(-3), fix(-1)), Ok(r) if r == (2..4)));
        assert!(matches!(range(fix(-5), Value::NIL), Ok(r) if r == (0..5)));
        assert!(matches!(range(fix(-6), fix(2)), Err(Fault::Range3(..))));
        assert!(matches!(range(fix(-6), Value::TRUE), Err(Fault::Wrong("integerp", _))));
        assert!(matches!(range(fix(3), fix(2)), Err(Fault::Range3(..))));
    }

    #[test]
    fn utf16_stream_preserves_bom_surrogates_and_odd_bytes() {
        // Split BOM (FF | FE), mid-stream literal U+FEFF, split surrogate pair (U+1F600 = D83D DE00) on odd byte.
        let mut st = crate::subprocess::StreamDecodeState::default();
        let mut pass = coding::Pass::new(crate::quit::NativeStop::never());
        pass.stream = Some(StreamPass { state: st, last: false, carryover: 0 });
        let out1 = decode_utf16_tokens(&bytes(&[0xFF]), false, true, &mut pass);
        assert!(out1.is_empty() && pass.stream.unwrap().carryover == 1);
        st = pass.stream.unwrap().state;

        pass.stream = Some(StreamPass { state: st, last: false, carryover: 0 });
        let out2 = decode_utf16_tokens(&bytes(&[0xFF, 0xFE, 0xFF, 0xFE, 0x3D, 0xD8, 0x00]), false, true, &mut pass);
        assert_eq!(out2.len(), 1);
        assert!(matches!(out2[0], CodingToken::Character(0xFEFF)));
        assert_eq!(pass.stream.unwrap().carryover, 1);
        st = pass.stream.unwrap().state;

        pass.stream = Some(StreamPass { state: st, last: true, carryover: 0 });
        let out3 = decode_utf16_tokens(&bytes(&[0x00, 0xDE]), false, true, &mut pass);
        assert_eq!(out3.len(), 1);
        assert!(matches!(out3[0], CodingToken::Character(0x1F600)));
        assert_eq!(pass.stream.unwrap().state.utf16_surrogate, 0);
    }

    /// Both UTF-16 loops after tokenization ask their pass once a chunk: a
    /// press stops each after its first, and the pass says so.
    #[test]
    fn utf16_loops_stop_at_a_press() {
        use crate::quit::{NativeStop, QuitSignal};
        let signal = std::sync::Arc::new(QuitSignal::new());
        signal.set_busy(true);
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let tokens = bytes(&[b'a', 0].repeat(4 * coding::CHUNK));
        let mut pass = coding::Pass::new(NativeStop::with_test_signal(signal.clone()));
        let decoded = decode_utf16_tokens(&tokens, false, false, &mut pass);
        assert_eq!((decoded.len(), pass.check()), (coding::CHUNK / 2, false));
        let mut pass = coding::Pass::new(NativeStop::with_test_signal(signal));
        let mut encoded = Vec::new();
        encode_utf16_tokens(&tokens, (false, 32, false), 0, &mut encoded, &mut pass);
        assert_eq!((encoded.len(), pass.check()), (2 * coding::CHUNK, false));
    }

    #[test]
    fn double_lead_identifies_sjis_and_big5_boundaries() {
        assert!(is_double_lead(0x81, true, false));
        assert!(!is_double_lead(0xA1, true, false));
        assert!(!is_double_lead(0xF0, true, false));
        assert!(is_double_lead(0xF0, true, true));
        assert!(is_double_lead(0xA4, false, false));
        assert!(!is_double_lead(0x41, false, false));
    }
}
