//! Lazy GNU pre-Lisp charset registry. Reading a MAP definition is separate
//! from realizing the encoder and decoder on first use.
use super::{Value, Vm, data};
#[path = "charset_map.rs"]
pub(super) mod map;

/// Byte limits run from the least to the most significant dimension.
/// A trimmed sparse space counts its indices from the first retained code.
#[derive(Clone, Copy, romacs_snapshot::Snapshot)]
pub(super) struct CodeSpace {
    pub bytes: [u8; 8],
    pub dimension: u8,
    pub min: u32,
    pub max: u32,
    linear: bool,
    index_offset: i32,
}

impl CodeSpace {
    pub fn new(bytes: [u8; 8], dimension: u8) -> Self {
        // A space has no gaps when every byte below the top spans 0..=255.
        let ranges = bytes.as_chunks::<2>().0;
        let linear = dimension > 0 && ranges[..usize::from(dimension) - 1].iter().all(|&pair| pair == [0, 255]);
        let limit = |end: usize| u32::from_le_bytes(std::array::from_fn(|i| ranges[i][end]));
        Self { bytes, dimension, linear, index_offset: 0, min: limit(0), max: limit(1) }
    }

    pub fn trim_start(&mut self, min: u32) {
        self.index_offset = self.code_index(min);
        self.min = min;
    }

    pub fn chars96(self) -> bool {
        self.bytes[1] - self.bytes[0] == 95
    }

    /// GNU `CODE_POINT_TO_INDEX`. The dense indices wrap as unsigned ints.
    pub fn code_index(self, code: u32) -> i32 {
        if self.linear { return code.wrapping_sub(self.min).cast_signed(); }
        let mut index = 0u32;
        let mut stride = 1u32;
        for (byte, &[lo, hi]) in code.to_le_bytes().iter().zip(self.bytes.as_chunks::<2>().0) {
            if !(lo..=hi).contains(byte) { return -1; }
            index = index.wrapping_add(u32::from(byte - lo).wrapping_mul(stride));
            stride = stride.wrapping_mul(u32::from(hi - lo) + 1);
        }
        index.wrapping_sub(self.index_offset.cast_unsigned()).cast_signed()
    }

    /// GNU `INDEX_TO_CODE_POINT`.
    pub fn code_point(self, index: u32) -> u32 {
        if self.linear { return index.wrapping_add(self.min); }
        let mut index = index.wrapping_add(self.index_offset.cast_unsigned());
        let mut code = 0;
        for (i, &[lo, hi]) in self.bytes.as_chunks::<2>().0.iter().enumerate() {
            let n = u32::from(hi - lo) + 1;
            let byte = if i == 3 { index } else { index % n };
            code |= u32::from(lo).wrapping_add(byte) << (8 * i);
            index /= n;
        }
        code
    }
}

impl Record {
    pub fn id(&self) -> usize {
        self.attrs[0].saved_index()
    }

    fn mule_info(&self) -> Option<(u8, u8)> {
        let id = self.mule_id?;
        Some((id, self.codes.dimension + if id < 160 { 1 } else { 2 }))
    }

    pub(super) fn tables(&self, entries: &[map::Entry]) -> Tables {
        let mut tables = Tables::default();
        for entry in entries {
            let from = self.codes.code_index(entry.from);
            let to = if entry.from == entry.to { from } else { self.codes.code_index(entry.to) };
            if from < 0 || to < 0 { continue; }
            for (index, c) in (from.cast_unsigned()..=to.cast_unsigned()).zip(entry.character..) {
                tables.encoder.entry(c).or_insert(index);
                tables.decoder.insert(index, c);
            }
        }
        tables
    }

    pub fn fast_map_has(&self, c: u32) -> bool {
        let (index, mask) = fast_map_bit(c);
        self.fast_map.get(index).is_some_and(|bits| bits & mask != 0)
    }

    pub(super) fn initialize_map(&mut self, entries: &[map::Entry]) {
        let Some(first) = entries.first() else { return };
        let mut min_char = i64::from(first.character);
        let mut max_char = min_char;
        let mut nonascii_min = 0x3f_ff_ff;
        for entry in entries {
            let from_index = self.codes.code_index(entry.from);
            let to_index = self.codes.code_index(entry.to);
            if from_index < 0 || to_index < 0 { continue; }
            let from_char = i64::from(entry.character);
            let to_char = from_char + i64::from(to_index - from_index);
            if to_char > max_char { max_char = to_char; }
            else if from_char < min_char { min_char = from_char; }
            if self.ascii_compatible {
                if from_char >= 128 { nonascii_min = nonascii_min.min(from_char); }
                else if to_char >= 128 { nonascii_min = 128; }
            }
            for c in from_char..=to_char.min(0x3f_ff_ff) {
                mark_fast_map(&mut self.fast_map, c);
            }
        }
        self.min_char = if self.ascii_compatible { nonascii_min } else { min_char };
        self.max_char = max_char;
    }
}

/// `CHARSET_FAST_MAP_REF` changes granularity at the BMP boundary.
fn fast_map_bit(c: u32) -> (usize, u8) {
    let c = c as usize;
    if c < 0x10000 { (c >> 10, 1 << ((c >> 7) & 7)) }
    else { ((c >> 15) + 62, 1 << ((c >> 12) & 7)) }
}

fn mark_fast_map(map: &mut [u8; 190], c: i64) {
    if let Ok(c) = u32::try_from(c) {
        let (index, mask) = fast_map_bit(c);
        map[index] |= mask;
    }
}

pub(super) fn offset_fast_map(min_char: i64, max_char: i64) -> [u8; 190] {
    let mut map = [0u8; 190];
    let mut c = (min_char >> 7) << 7;
    while c < 0x10000 && c <= max_char { mark_fast_map(&mut map, c); c += 128; }
    c = (c >> 12) << 12;
    while c <= max_char { mark_fast_map(&mut map, c); c += 4096; }
    map
}

#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct Registry {
    pub initialized: bool,
    pub records: Vec<Record>,
    pub bindings: Vec<(Value, usize)>,
    pub ids: Vec<usize>,
    pub iso: Vec<((i64, bool, i64), usize)>,
    pub mule: Vec<(u8, usize, u8)>,
    pub ordered: Vec<usize>,
    pub iso_list: Vec<usize>,
    pub mule_list: Vec<usize>,
    pub ordered_tick: u64,
    /// `Vcharset_non_preferred_head`: the id starting the tail that the last
    /// set-charset-priority left unprioritized; None is GNU's nil.
    pub non_preferred_head: Option<usize>,
    pub jis_roman: Option<usize>,
    pub jis_1978: Option<usize>,
    pub jis_0208: Option<usize>,
    pub ksc5601: Option<usize>,
    /// `Vchar_unify_table` ranges (MIN-CHAR MAX-CHAR charset id); the unify
    /// maps themselves load when a decoder first needs them, as in GNU.
    pub unify_ranges: Vec<(i64, i64, usize)>,
}

#[derive(romacs_snapshot::Snapshot)]
pub(super) struct Record {
    pub attrs: [Value; 10],
    pub codes: CodeSpace,
    pub offset: Option<u32>,
    pub iso_final: Option<u8>,
    pub iso_revision: Option<u8>,
    pub mule_id: Option<u8>,
    pub ascii_compatible: bool,
    pub supplementary: bool,
    pub invalid: u32,
    pub min_char: i64,
    pub max_char: i64,
    pub fast_map: [u8; 190],
    /// `CHARSET_UNIFIED_P`: set by unify-charset, never by definition.
    pub unified: bool,
    /// The encoder/deunifier and decoder `load_charset` builds from the map
    /// (MAP) or unify map (OFFSET) on first use; unify-charset clears it.
    pub tables: Option<std::sync::Arc<Tables>>,
}

/// GNU's per-charset mapping tables, holding code indexes, never Lisp values.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Tables {
    /// `load_charset` (charset, 2): character to index, the first entry wins.
    pub encoder: std::collections::BTreeMap<u32, u32>,
    /// `load_charset` (charset, 1): index to character, the last entry wins.
    pub decoder: std::collections::BTreeMap<u32, u32>,
}

/// `Send`, as a `Vm` moving to another thread needs its charset registry to be.
const _: fn() = || { fn send<T: Send>() {} send::<Registry>(); };

impl Registry {
    pub fn native_record(&self, name: Value) -> Option<&Record> {
        let id = self.records[self.lookup(name)?].id();
        Some(&self.records[self.ids[id]])
    }
    pub fn publish_iso(&mut self, key: (i64, bool, i64), id: usize) {
        if let Some(entry) = self.iso.iter_mut().find(|(k,_)| *k == key) { entry.1 = id; }
        else { self.iso.push((key, id)); }
        let find = |key| self.iso.iter().find(|(k,_)| *k == key).map(|(_,id)| *id);
        if find((1, false, 74)) == Some(id) { self.jis_roman = Some(id); }
        else if find((2, false, 64)) == Some(id) { self.jis_1978 = Some(id); }
        else if find((2, false, 66)) == Some(id) { self.jis_0208 = Some(id); }
        else if find((2, false, 67)) == Some(id) { self.ksc5601 = Some(id); }
    }
    pub fn trace(&self, pending: &mut Vec<Value>) {
        for (i, record) in self.records.iter().enumerate() {
            if self.ids.contains(&i) || self.bindings.iter().any(|(_,j)| *j == i) {
                pending.extend_from_slice(&record.attrs);
            }
        }
        pending.extend(self.bindings.iter().map(|(name, _)| *name));
    }
    pub fn rewrite(&mut self, rewrite: &impl Fn(&mut Value)) {
        for (i, record) in self.records.iter_mut().enumerate() {
            if self.ids.contains(&i) || self.bindings.iter().any(|(_,j)| *j == i) {
                for value in &mut record.attrs { rewrite(value); }
            } else { record.attrs = [Value::NIL; 10]; }
        }
        for (name, _) in &mut self.bindings {
            rewrite(name);
        }
    }
    pub fn lookup(&self, name: Value) -> Option<usize> {
        self.bindings
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, index)| *index)
    }

    pub fn bind(&mut self, name: Value, index: usize) {
        if let Some(binding) = self.bindings.iter_mut().find(|(key, _)| *key == name) {
            binding.1 = index;
        } else {
            self.bindings.push((name, index));
        }
    }

    /// Attribute identity follows bindings, while native metadata follows ID.
    /// Keep a replaced slot only while an alias still references its attrs.
    pub fn install(&mut self, mut record: Record) -> (usize, bool) {
        let name = record.attrs[1];
        let old = self.lookup(name);
        let id = old.map_or(self.ids.len(), |i| self.records[i].id());
        record.attrs[0] = Value::expect_fixnum(id);
        let reusable = old.filter(|old| self.bindings.iter().filter(|(_, i)| i == old).count() == 1)
            .or_else(|| (0..self.records.len()).find(|i| !self.ids.contains(i) && !self.bindings.iter().any(|(_, j)| j == i)));
        let index = if let Some(i) = reusable {
            self.records[i] = record;
            i
        } else {
            self.records.push(record);
            self.records.len() - 1
        };
        self.bind(name, index);
        if old.is_none() { self.ids.push(index); } else { self.ids[id] = index; }
        (id, old.is_none())
    }

    fn publish(&mut self, id: usize, new: bool) {
        let record = &self.records[self.ids[id]];
        let (codes, iso_final, mule, supplementary) = (record.codes, record.iso_final, record.mule_info(), record.supplementary);
        if let Some(final_char) = iso_final {
            self.publish_iso((codes.dimension.into(), codes.chars96(), final_char.into()), id);
            if new { self.iso_list.push(id); }
        }
        if let Some((lead, width)) = mule {
            if let Some(entry) = self.mule.iter_mut().find(|(key, _, _)| *key == lead) {
                *entry = (lead, id, width);
            } else {
                self.mule.push((lead, id, width));
            }
            if new { self.mule_list.push(id); }
        }
        if new {
            let position = if supplementary { self.ordered.len() } else {
                self.ordered.iter().position(|&id| self.records[self.ids[id]].supplementary).unwrap_or(self.ordered.len())
            };
            self.ordered.insert(position, id);
            self.ordered_tick += 1;
        }
    }
}

impl Vm {
    pub(super) fn prepend_charset_name(&mut self, name: Value) {
        let list_slot = self.slot("charset-list");
        let names = self.alloc_cons(name, self.var(list_slot));
        self.set_var(list_slot, names);
    }

    pub(super) fn publish_charset(&mut self, id: usize, new: bool) {
        self.charsets.publish(id, new);
        if new {
            let name = self.charsets.records[self.charsets.ids[id]].attrs[1];
            self.prepend_charset_name(name);
        }
    }

    pub(super) fn ensure_charsets(&mut self) {
        if self.charsets.initialized { return; }
        self.charsets.initialized = true;
        let list_slot = self.slot("charset-list");
        self.declare_special_name("charset-list");
        self.set_var(list_slot, Value::NIL);
        // GNU charset.c:2436, the five pre-Lisp OFFSET definitions. No maps.
        for (name, dimension, space, offset) in [
            ("ascii",      1, [  0, 127,   0,   0, 0,  0, 0, 0], 0),
            ("iso-8859-1", 1, [  0, 255,   0,   0, 0,  0, 0, 0], 0),
            ("unicode",    3, [  0, 255,   0, 255, 0, 16, 0, 0], 0),
            ("emacs",      3, [  0, 255,   0, 255, 0, 63, 0, 0], 0),
            ("eight-bit",  1, [128, 255,   0,   0, 0,  0, 0, 0], 4_194_176),
        ] {
            let mut codes = CodeSpace::new(space, dimension);
            if name == "emacs" { codes.max = 0x3f_ff_7f; }
            let record = self.builtin_charset(name, codes, offset);
            let (id, new) = self.charsets.install(record);
            self.publish_charset(id, new);
        }
    }

    fn builtin_charset(&mut self, name: &str, codes: CodeSpace, offset: u32) -> Record {
        let iso_final = (name == "ascii").then_some(b'B');
        let mule_id = (name == "ascii").then_some(0);
        let iso_revision = (!matches!(name, "ascii" | "iso-8859-1")).then_some(0);
        let supplementary = matches!(name, "emacs" | "eight-bit");
        let ascii_compatible = name != "eight-bit";
        let name = self.intern(name);
        let space = self.allocate_object(data::Object::Vector(codes.bytes.into_iter().map(Value::expect_fixnum).collect()));
        let mut attrs = [Value::NIL; 10];
        attrs[1] = name;
        for (key, value) in [
            (":name", name),
            (":dimension", Value::expect_fixnum(codes.dimension)),
            (":code-space", space),
            (":iso-final-char", iso_final.map_or(Value::NIL, Value::expect_fixnum)),
            (":emacs-mule-id", mule_id.map_or(Value::NIL, Value::expect_fixnum)),
            (":ascii-compatible-p", Value::from_bool(ascii_compatible)),
            (":code-offset", Value::expect_fixnum(offset)),
        ].into_iter().rev() {
            let key = self.intern(key);
            let tail = self.alloc_cons(value, attrs[2]);
            attrs[2] = self.alloc_cons(key, tail);
        }
        let min_char = i64::from(offset);
        let max_char = min_char + i64::from(codes.max - codes.min);
        Record {
            attrs, codes, offset: Some(offset), iso_final, iso_revision, mule_id,
            ascii_compatible, supplementary, invalid: if codes.min > 0 { 0 } else { codes.max + 1 },
            min_char, max_char, fast_map: offset_fast_map(min_char, max_char), unified: false, tables: None,
        }
    }
}

/// `map_char_table_for_charset` over a mapping TABLE's characters: maximal
/// runs of succeeding characters, keeping only those whose CODE lies in
/// FROM..TO when the walk is PARTIAL.
pub(crate) fn char_runs(chars: impl Iterator<Item = u32>, partial: bool, from: u32, to: u32, code: impl Fn(u32) -> Option<u32>) -> Vec<(u32, u32)> {
    let mut runs = Vec::new();
    let mut open: Option<(u32, u32)> = None;
    for c in chars {
        if partial && !code(c).is_some_and(|code| from <= code && code <= to) {
            runs.extend(open.take());
            continue;
        }
        open = match open {
            Some((start, end)) if end + 1 == c => Some((start, c)),
            other => { runs.extend(other); Some((c, c)) }
        };
    }
    runs.extend(open);
    runs
}

#[cfg(test)]
mod definition_tests {
    use super::*;
    fn define(vm: &mut Vm, name: &str, offset: i64, final_char: &str, mule: &str, supplementary: &str) {
        vm.eval_source(&format!("(define-charset-internal '{name} nil [0 100 0 0 0 0 0 0] nil nil {final_char} nil {mule} nil {supplementary} nil {offset} nil nil nil nil nil)")).unwrap();
    }
    #[test]
    fn decode_char_checks_integral_floats_and_both_cons_forms() {
        let mut vm = Vm::new();
        let codes = "(list (decode-char 'ascii 65.0) (decode-char 'ascii 4294967295.0)
                           (decode-char 'ascii '(0 . 65)) (decode-char 'ascii '(0 0 . 65))
                           (decode-char 'ascii '(0 65 . -2)))";
        assert_eq!(vm.eval_source(codes).unwrap().display().unwrap(), "(65 nil 65 65 65)");
        for code in ["65.5", "-1.0", "4294967296.0", "'(0 65536 . 65)", "'(1 0 . 65)"] {
            let form = format!("(condition-case e (decode-char 'ascii {code}) (error (car e)))");
            assert_eq!(vm.eval_source(&form).unwrap().display().unwrap(), "error", "{code}");
        }
    }

    #[test]
    fn inferred_empty_dimension_has_only_code_zero() {
        let mut vm = Vm::new();
        let form = "(progn
                    (define-charset-internal 'single nil [0 0 0 0 0 0 0 0] nil nil nil nil nil
                                             nil nil nil 42 nil nil nil nil nil)
                    (list (decode-char 'single 0) (decode-char 'single 1)))";
        assert_eq!(vm.eval_source(form).unwrap().display().unwrap(), "(42 nil)");
    }

    #[test]
    fn subset_bounds_use_nonnegative_fixnums_without_u32_truncation() {
        for (bound, expected) in [("0.0", "(wrong-type-argument wholenump 0.0)"), ("'(0 . 0)", "(wrong-type-argument wholenump (0 . 0))"), ("-1", "(wrong-type-argument wholenump -1)")] {
            let mut vm = Vm::new();
            let source = format!("(condition-case e (define-charset-internal 'invalid-subset nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil nil (list 'ascii {bound} 255 0) nil nil nil) (error e))");
            assert_eq!(vm.eval_source(&source).unwrap().display().unwrap(), expected);
            let name = vm.intern("invalid-subset");
            assert!(vm.charsets.lookup(name).is_none());
        }
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'large-subset nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil nil '(ascii 0 4294967296 0) nil nil nil)").unwrap();
    }
    #[test]
    fn odd_map_retains_identity_but_does_not_publish_lists() {
        let mut vm = Vm::new();
        let result = vm.eval_source("(condition-case e (define-charset-internal 'odd-map nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil [65 256 66] nil nil nil nil) (error e))").unwrap();
        assert_eq!(result.display().unwrap(), "(error \"Invalid format operation %V\")");
        let name = vm.intern("odd-map");
        assert!(vm.charsets.lookup(name).is_some());
        assert_eq!(vm.charsets.ordered.len(), 5);
    }
    #[test]
    fn relative_map_search_uses_lisp_default_directory() {
        let mut vm = Vm::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let source = format!("(let ((default-directory {:?}) (charset-map-path '(\"etc/charsets\"))) (define-charset-internal 'relative-map nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil \"8859-2\" nil nil nil nil))", root.to_str().unwrap());
        vm.eval_source(&source).unwrap();
        let name = vm.intern("relative-map");
        assert_eq!(vm.charsets.native_record(name).unwrap().max_char, 733);
    }
    #[test]
    fn superset_definition_copies_ids_offsets_bounds_and_union_fastmap() {
        let mut vm = Vm::new();
        define(&mut vm, "sup-parent", 70000, "nil", "nil", "nil");
        vm.eval_source("(define-charset-internal 'sup-child nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil nil nil '(ascii (sup-parent . -128)) nil nil)").unwrap();
        let parent = vm.intern("sup-parent");
        let child = vm.intern("sup-child");
        let p = vm.charsets.native_record(parent).unwrap();
        let c = vm.charsets.native_record(child).unwrap();
        assert_eq!((c.min_char, c.max_char), (0, 70100));
        let mut expected = p.fast_map;
        for (out, input) in expected.iter_mut().zip(vm.charsets.records[0].fast_map) { *out |= input; }
        assert_eq!(c.fast_map, expected, "SUPERSET merges every parent's fastmap");
        assert_eq!(vm.display(c.attrs[7]).unwrap(), "((0 . 0) (5 . -128))");
        assert_eq!(c.attrs[3], Value::NIL);
        assert_eq!(c.attrs[6], Value::NIL);
    }
    #[test]
    fn subset_definition_keeps_parent_id_bounds_offset_and_fastmap() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'parent-map nil [0 255 0 0 0 0 0 0] nil nil nil nil nil t nil nil nil \"8859-2\" nil nil nil nil)").unwrap();
        vm.eval_source("(define-charset-internal 'right-map nil [32 127 0 0 0 0 0 0] nil nil 66 nil 130 nil nil nil nil nil '(parent-map 160 255 -128) nil nil nil)").unwrap();
        let parent = vm.intern("parent-map");
        let child = vm.intern("right-map");
        let p = vm.charsets.native_record(parent).unwrap();
        let c = vm.charsets.native_record(child).unwrap();
        assert_eq!((c.min_char, c.max_char), (p.min_char, p.max_char));
        assert_eq!(c.fast_map, p.fast_map);
        let subset = c.attrs[6];
        assert_eq!(vm.display(subset).unwrap(), "[5 160 255 -128]");
        assert_eq!(c.attrs[3], Value::NIL);
    }
    #[test]
    fn map_definition_reads_pinned_file_and_preserves_attributes() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'map-probe nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil \"8859-2\" nil nil nil '(:probe yes))").unwrap();
        let name = vm.intern("map-probe");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.min_char, r.max_char), (0, 733));
        assert_eq!(r.offset, None);
        assert_ne!(r.attrs[3], Value::NIL, "MAP retains original mapping object");
        assert_eq!(vm.eval_source("(charset-plist 'map-probe)").unwrap().display().unwrap(), "(:probe yes)");
    }
    #[test]
    fn map_vector_wraps_fixnum_codes_to_unsigned() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'wrapped-map nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil [4294967296 500 (4294967297 . 4294967299) 700] nil nil nil nil)").unwrap();
        let name = vm.intern("wrapped-map");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.min_char, r.max_char), (500, 702));
    }
    #[test]
    fn map_trimmed_sparse_range_subtracts_index_offset() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'trimmed-map nil [1 2 3 4 0 0 0 0] 770 1026 nil nil nil nil nil nil nil [(770 . 1026) 700] nil nil nil nil)").unwrap();
        let name = vm.intern("trimmed-map");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!(r.codes.code_index(770), 0);
        assert_eq!(r.codes.code_index(1025), 1);
        assert_eq!(r.codes.code_index(1026), 2);
        assert_eq!((r.min_char, r.max_char), (700, 702));
    }
    #[test]
    fn map_sparse_ranges_use_dense_index_not_code_difference() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'map-sparse nil [1 2 3 4 0 0 0 0] nil nil nil nil nil nil nil nil nil [(769 . 1026) 500] nil nil nil nil)").unwrap();
        let name = vm.intern("map-sparse");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.min_char, r.max_char), (500, 503), "range is four dense charset indices");
        assert_eq!(r.fast_map[0], 1 << 3, "MAP fastmap marks actual mapped range only");
    }
    #[test]
    fn map_missing_file_publishes_identity_before_error_not_lists() {
        let mut vm = Vm::new();
        let value = vm.eval_source("(condition-case e (define-charset-internal 'missing-map nil [0 255 0 0 0 0 0 0] nil nil 75 nil 129 nil nil nil nil \"romacs-no-such-map\" nil nil nil '(:saved yes)) (error e))").unwrap();
        assert_eq!(value.display().unwrap(), "(file-missing \"Loading charset map\" \"No such file or directory\" \"romacs-no-such-map\")");
        let name = vm.intern("missing-map");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.min_char, r.max_char), (0, 0));
        assert_eq!(vm.charsets.ids.len(), 6);
        assert_eq!(vm.charsets.ordered, [0, 1, 2, 3, 4]);
        assert_eq!(vm.charsets.iso_list, [0]);
        assert_eq!(vm.charsets.mule_list, [0]);
        assert_eq!(vm.eval_source("(charset-plist 'missing-map)").unwrap().display().unwrap(), "(:saved yes)");
    }
    #[test]
    fn map_rejects_invalid_character_but_ignores_outside_code_ranges() {
        let mut vm = Vm::new();
        let value = vm.eval_source("(condition-case e (define-charset-internal 'bad-map nil [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil nil [65 -1] nil nil nil nil) (error e))").unwrap();
        assert_eq!(value.display().unwrap(), "(wrong-type-argument wholenump -1)");
        vm.eval_source("(define-charset-internal 'filtered-map nil [0 255 0 0 0 0 0 0] 66 70 nil nil nil nil nil nil nil [1 256 (70 . 66) 300 256 400 80 4194304 66 500] nil nil nil nil)").unwrap();
        let name = vm.intern("filtered-map");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.min_char, r.max_char), (500, 500));
    }
    #[test]
    fn offset_fastmap_initial_bounds_and_seed_state() {
        let mut vm = Vm::new();
        assert!(!vm.charsets.initialized);
        assert!(vm.charsets.records.is_empty());
        define(&mut vm, "offset-native", 5000, "nil", "nil", "nil");
        let name = vm.intern("offset-native");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.codes.min, r.codes.max, r.min_char, r.max_char), (0, 100, 5000, 5100));
        assert_ne!(r.fast_map[4] & 1, 0, "OFFSET second-loop rounded-down fastmap bit");
        assert_ne!(r.fast_map[4] & 128, 0, "OFFSET first-loop fastmap bit");
        assert_eq!(vm.charsets.records[0].fast_map[0], 1);
        assert_eq!(vm.charsets.iso_list, [0]);
        assert_eq!(vm.charsets.mule, [(0, 0, 2)]);
        assert_eq!(vm.charsets.ordered, [0, 1, 2, 5, 3, 4]);
        assert_eq!(vm.charsets.ordered_tick, 6);
    }
    #[test]
    fn offset_sparse_min_max_index_normalization() {
        let mut vm = Vm::new();
        vm.eval_source("(define-charset-internal 'sparse nil [1 2 3 4 0 0 0 0] 770 1025 nil nil nil nil nil nil 1024 nil nil nil [9] nil)").unwrap();
        let name = vm.intern("sparse");
        let r = vm.charsets.native_record(name).unwrap();
        assert_eq!((r.codes.dimension, r.codes.min, r.codes.max, r.codes.index_offset), (2, 770, 1025, 1));
        assert_eq!((r.min_char, r.max_char, r.invalid, r.codes.linear), (1024, 1025, 0, false));
        assert_ne!(r.attrs[8], Value::NIL, "unify-map attribute slot");
        assert_eq!(r.attrs[9], Value::NIL, "no deunifier realization");
        let records = vm.charsets.records.len();
        for n in 0..16 { define(&mut vm, "sparse", 5000+n, "nil", "nil", "nil"); }
        assert_eq!(vm.charsets.records.len(), records, "unshared redefinitions reuse retired attrs");
        assert_eq!(vm.charsets.ids.len(), 6, "redefinition preserves ID");
    }
    #[test]
    fn offset_publication_ids_aliases_and_final_iso_mule_state() {
        let mut vm = Vm::new();
        define(&mut vm, "offset-native", 5000, "74", "129", "nil");
        vm.eval_source("(define-charset-alias 'offset-old 'offset-native)").unwrap();
        let old = vm.intern("offset-old");
        let original = vm.charsets.lookup(old).unwrap();
        define(&mut vm, "offset-native", 70000, "66", "160", "t");
        assert_eq!(vm.charsets.lookup(old), Some(original), "alias retains old attrs");
        let r = vm.charsets.native_record(old).unwrap();
        assert_eq!((r.attrs[0].integer_value(), r.offset, r.min_char, r.max_char), (Some(5), Some(70000), 70000, 70100), "alias ID resolves new native record");
        assert_eq!(vm.charsets.ids.len(), 6);
        assert_eq!(vm.charsets.iso_list, [0, 5]);
        assert_eq!(vm.charsets.mule_list, [0, 5]);
        assert_eq!(vm.charsets.jis_roman, Some(5));
        assert!(vm.charsets.iso.contains(&((1, false, 66), 5)));
        assert!(vm.charsets.mule.contains(&(129, 5, 2)));
        assert!(vm.charsets.mule.contains(&(160, 5, 3)));
        assert_eq!(vm.charsets.ordered_tick, 6);
        let before = (vm.charsets.records.len(), vm.charsets.iso.clone(), vm.charsets.mule.clone(), vm.charsets.ordered.clone());
        assert!(vm.eval_source("(define-charset-internal 'offset-native nil [0 100 0 0 0 0 0 0] nil nil 75 nil 161 nil nil nil 9000 nil nil nil 7 nil)").is_err());
        assert_eq!(before, (vm.charsets.records.len(), vm.charsets.iso.clone(), vm.charsets.mule.clone(), vm.charsets.ordered.clone()), "late failure must not publish");
        assert_ne!(vm.charsets.native_record(old).unwrap().fast_map[(70000 >> 15) + 62], 0);
    }
}
